use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use crate::backend::{
    PalActiveBackend, PalBackendStatus, PalDriveMode, PalError, PalFrameSource, PalHardwareConfig,
    PalSampleFormat, PalSourceFactory, PalStreamFormat,
};
use crate::linux_pulse_codec::{PulseRxEvent, RxFrameDecoder, encode_f32_to_pulse_bytes};
use crate::linux_pulse_connect::{connect_pulse_unix_socket, load_pulse_cookie};
use crate::linux_pulse_proto::{
    NegotiatedPulseStream, PSTREAM_HEADER_BYTES, build_cork_frame, build_delete_stream_frame,
    negotiate_playback_stream, write_pstream_header,
};
use crate::linux_sys::{
    EAGAIN, EINTR, EWOULDBLOCK, EventFd, FdGuard, POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT,
    PollFd, last_errno, poll_fds,
};

pub const CMD_RUN: u8 = 0;
pub const CMD_PAUSE: u8 = 1;
pub const CMD_STOP: u8 = 2;

pub const STATUS_RUNNING: u8 = 0;
pub const STATUS_PAUSED: u8 = 1;
pub const STATUS_DISCONNECTED: u8 = 2;
pub const STATUS_CLOSED: u8 = 3;

const INIT_PENDING: u8 = 0;
const INIT_OK: u8 = 1;
const INIT_ERR_BACKEND_UNAVAILABLE: u8 = 2;
const INIT_ERR_DEVICE_IN_USE: u8 = 3;
const INIT_ERR_DEVICE_NOT_FOUND: u8 = 4;
const INIT_ERR_DEVICE_UNAVAILABLE: u8 = 5;
const INIT_ERR_EXCLUSIVE_UNAVAILABLE: u8 = 6;
const INIT_ERR_INVALID_CONFIG: u8 = 7;
const INIT_ERR_QUOTA_EXCEEDED: u8 = 8;
const INIT_ERR_STREAM_DISCONNECTED: u8 = 9;
const INIT_ERR_UNSUPPORTED_FORMAT: u8 = 10;

const SAMPLE_FMT_F32: u8 = 0;
const SAMPLE_FMT_I16: u8 = 1;
const SAMPLE_FMT_I24: u8 = 2;
const SAMPLE_FMT_I32: u8 = 3;

const BACKEND_PULSE: u8 = 0;
const BACKEND_ALSA_LIB: u8 = 1;
const BACKEND_ALSA_IOCTL: u8 = 2;

const CHUNK_MAX_FRAMES: usize = 1_024;
const WATCHDOG_TIMEOUT_MS: i32 = 100;

/// メインスレッドと Linux オーディオ専用ワーカースレッド間の共有状態です。
pub struct LinuxSharedState {
    init_code: AtomicU8,
    init_rate: AtomicU32,
    init_channels: AtomicU16,
    init_sample_fmt: AtomicU8,
    init_backend: AtomicU8,
    pub desired_command: AtomicU8,
    pub worker_status: AtomicU8,
    pub rendered_frames: AtomicU64,
    pub init_efd: EventFd,
    pub control_efd: EventFd,
    pub ack_efd: EventFd,
}

impl LinuxSharedState {
    /// 制御・同期起床用 `eventfd` を含む共有状態を構築します。
    pub fn create() -> Result<Self, PalError> {
        let init_efd = EventFd::create()?;
        let control_efd = EventFd::create()?;
        let ack_efd = EventFd::create()?;
        Ok(Self {
            init_code: AtomicU8::new(INIT_PENDING),
            init_rate: AtomicU32::new(0),
            init_channels: AtomicU16::new(0),
            init_sample_fmt: AtomicU8::new(SAMPLE_FMT_F32),
            init_backend: AtomicU8::new(BACKEND_PULSE),
            desired_command: AtomicU8::new(CMD_RUN),
            worker_status: AtomicU8::new(STATUS_RUNNING),
            rendered_frames: AtomicU64::new(0),
            init_efd,
            control_efd,
            ack_efd,
        })
    }

    pub fn publish_init_ok(&self, fmt: PalStreamFormat, backend: PalActiveBackend) {
        let code = match fmt.sample_format() {
            PalSampleFormat::F32 => SAMPLE_FMT_F32,
            PalSampleFormat::I16 => SAMPLE_FMT_I16,
            PalSampleFormat::I24 => SAMPLE_FMT_I24,
            PalSampleFormat::I32 => SAMPLE_FMT_I32,
        };
        let backend_code = match backend {
            PalActiveBackend::AlsaLib => BACKEND_ALSA_LIB,
            PalActiveBackend::AlsaIoctl => BACKEND_ALSA_IOCTL,
            _ => BACKEND_PULSE,
        };
        self.init_rate.store(fmt.sample_rate(), Ordering::Relaxed);
        self.init_channels.store(fmt.channels(), Ordering::Relaxed);
        self.init_sample_fmt.store(code, Ordering::Relaxed);
        self.init_backend.store(backend_code, Ordering::Relaxed);
        self.init_code.store(INIT_OK, Ordering::Release);
        self.init_efd.signal();
    }

    pub fn publish_init_err(&self, err: PalError) {
        let code = match err {
            PalError::BackendUnavailable => INIT_ERR_BACKEND_UNAVAILABLE,
            PalError::DeviceInUse => INIT_ERR_DEVICE_IN_USE,
            PalError::DeviceNotFound => INIT_ERR_DEVICE_NOT_FOUND,
            PalError::DeviceUnavailable => INIT_ERR_DEVICE_UNAVAILABLE,
            PalError::ExclusiveModeUnavailable => INIT_ERR_EXCLUSIVE_UNAVAILABLE,
            PalError::InvalidConfig => INIT_ERR_INVALID_CONFIG,
            PalError::QuotaExceeded => INIT_ERR_QUOTA_EXCEEDED,
            PalError::StreamDisconnected => INIT_ERR_STREAM_DISCONNECTED,
            PalError::UnsupportedFormat => INIT_ERR_UNSUPPORTED_FORMAT,
        };
        self.worker_status
            .store(STATUS_DISCONNECTED, Ordering::Release);
        self.init_code.store(code, Ordering::Release);
        self.init_efd.signal();
    }

    /// ワーカースレッドのハンドシェイク完了を同期待機します。
    pub fn wait_init_result(&self) -> Result<(PalStreamFormat, PalActiveBackend), PalError> {
        loop {
            let code = self.init_code.load(Ordering::Acquire);
            if code != INIT_PENDING {
                return match code {
                    INIT_OK => {
                        let sample_fmt = match self.init_sample_fmt.load(Ordering::Relaxed) {
                            SAMPLE_FMT_I16 => PalSampleFormat::I16,
                            SAMPLE_FMT_I24 => PalSampleFormat::I24,
                            SAMPLE_FMT_I32 => PalSampleFormat::I32,
                            _ => PalSampleFormat::F32,
                        };
                        let active_backend = match self.init_backend.load(Ordering::Relaxed) {
                            BACKEND_ALSA_LIB => PalActiveBackend::AlsaLib,
                            BACKEND_ALSA_IOCTL => PalActiveBackend::AlsaIoctl,
                            _ => PalActiveBackend::PulseSocket,
                        };
                        Ok((
                            PalStreamFormat::new(
                                self.init_rate.load(Ordering::Relaxed),
                                self.init_channels.load(Ordering::Relaxed),
                                sample_fmt,
                            ),
                            active_backend,
                        ))
                    }
                    INIT_ERR_BACKEND_UNAVAILABLE => Err(PalError::BackendUnavailable),
                    INIT_ERR_DEVICE_IN_USE => Err(PalError::DeviceInUse),
                    INIT_ERR_DEVICE_NOT_FOUND => Err(PalError::DeviceNotFound),
                    INIT_ERR_EXCLUSIVE_UNAVAILABLE => Err(PalError::ExclusiveModeUnavailable),
                    INIT_ERR_INVALID_CONFIG => Err(PalError::InvalidConfig),
                    INIT_ERR_QUOTA_EXCEEDED => Err(PalError::QuotaExceeded),
                    INIT_ERR_STREAM_DISCONNECTED => Err(PalError::StreamDisconnected),
                    INIT_ERR_UNSUPPORTED_FORMAT => Err(PalError::UnsupportedFormat),
                    _ => Err(PalError::DeviceUnavailable),
                };
            }
            let _ = self.init_efd.wait(WATCHDOG_TIMEOUT_MS);
        }
    }

    /// 現在のワーカー状態を `PalBackendStatus` として返します。
    pub fn status(&self) -> PalBackendStatus {
        match self.worker_status.load(Ordering::Acquire) {
            STATUS_PAUSED => PalBackendStatus::Paused,
            STATUS_DISCONNECTED => PalBackendStatus::Disconnected,
            STATUS_CLOSED => PalBackendStatus::Closed,
            _ => PalBackendStatus::Running,
        }
    }
}

/// ワーカースレッドへ引き渡す起動ペイロードです。
pub struct LinuxWorkerPayload {
    pub shared: Arc<LinuxSharedState>,
    pub config: PalHardwareConfig,
    pub build_source: PalSourceFactory,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum TxKind {
    None,
    Pcm { frames: u64, payload_bytes: usize },
    Control,
}

struct PulseSession {
    sock: FdGuard,
    stream: NegotiatedPulseStream,
    drive_mode: PalDriveMode,
    poll_ms: i32,
    source: Box<dyn PalFrameSource>,
    decoder: RxFrameDecoder,
    scratch_f32: Vec<f32>,
    tx_buf: Vec<u8>,
    tx_pos: usize,
    tx_len: usize,
    tx_kind: TxKind,
    requested_bytes: usize,
    corked: bool,
    pending_cork: Option<bool>,
}

fn compute_poll_ms(actual_tlength_bytes: u32, frame_bytes: usize, sample_rate: u32) -> i32 {
    if frame_bytes == 0 || sample_rate == 0 {
        return 5;
    }
    let frames = (actual_tlength_bytes as u64) / (frame_bytes as u64);
    let dur_ms = frames.saturating_mul(1_000) / (sample_rate as u64);
    let quarter = dur_ms / 4;
    quarter.clamp(1, 10) as i32
}

impl PulseSession {
    fn drain_rx(&mut self) -> bool {
        let target_stream = self.stream.stream_index;
        let mut killed = false;
        let mut added = 0usize;
        let ok = self
            .decoder
            .drain_socket(&self.sock, target_stream, |ev| match ev {
                PulseRxEvent::RequestBytes(bytes) => {
                    added = added.saturating_add(bytes);
                }
                PulseRxEvent::StreamKilled => {
                    killed = true;
                }
            });
        if added > 0 {
            self.requested_bytes = self.requested_bytes.saturating_add(added);
        }
        ok && !killed
    }

    fn flush_tx(&mut self, shared: &LinuxSharedState) -> bool {
        while self.tx_pos < self.tx_len {
            let Some(rest) = self.tx_buf.get(self.tx_pos..self.tx_len) else {
                return false;
            };
            let n = self.sock.send_nonblocking(rest);
            if n < 0 {
                let err = last_errno();
                if err == EINTR {
                    continue;
                }
                if err == EAGAIN || err == EWOULDBLOCK {
                    return true;
                }
                return false;
            }
            if n == 0 {
                return false;
            }
            self.tx_pos = self.tx_pos.saturating_add(n as usize);
        }

        if self.tx_pos >= self.tx_len && self.tx_len > 0 {
            if let TxKind::Pcm {
                frames,
                payload_bytes,
            } = self.tx_kind
            {
                self.requested_bytes = self.requested_bytes.saturating_sub(payload_bytes);
                shared.rendered_frames.fetch_add(frames, Ordering::Release);
            }
            self.tx_pos = 0;
            self.tx_len = 0;
            self.tx_kind = TxKind::None;
        }
        true
    }

    fn has_pending_tx(&self) -> bool {
        self.tx_pos < self.tx_len
    }

    fn enqueue_control_cork(&mut self, cork: bool) -> bool {
        let tag = self.stream.next_tag_id;
        self.stream.next_tag_id = self.stream.next_tag_id.saturating_add(1);
        let frame = build_cork_frame(tag, self.stream.stream_index, cork);
        let Some(dst) = self.tx_buf.get_mut(..frame.len()) else {
            return false;
        };
        dst.copy_from_slice(&frame);
        self.tx_pos = 0;
        self.tx_len = frame.len();
        self.tx_kind = TxKind::Control;
        self.corked = cork;
        true
    }

    fn enqueue_pcm_chunk(&mut self) -> bool {
        let frame_bytes = self.stream.frame_bytes;
        if frame_bytes == 0 || self.requested_bytes < frame_bytes {
            return false;
        }
        let max_req_frames = self.requested_bytes / frame_bytes;
        let frames = max_req_frames.min(CHUNK_MAX_FRAMES);
        if frames == 0 {
            return false;
        }
        let ch = self.stream.stream_format.channels() as usize;
        let sample_len = match frames.checked_mul(ch) {
            Some(v) => v,
            None => return false,
        };
        let payload_len = match frames.checked_mul(frame_bytes) {
            Some(v) => v,
            None => return false,
        };
        let total_len = match PSTREAM_HEADER_BYTES.checked_add(payload_len) {
            Some(v) => v,
            None => return false,
        };
        let Some(f32_slice) = self.scratch_f32.get_mut(..sample_len) else {
            return false;
        };
        self.source.render_frames_f32(f32_slice);

        if !write_pstream_header(
            &mut self.tx_buf,
            payload_len as u32,
            self.stream.stream_index,
        ) {
            return false;
        }
        let Some(payload_dst) = self.tx_buf.get_mut(PSTREAM_HEADER_BYTES..total_len) else {
            return false;
        };
        encode_f32_to_pulse_bytes(self.stream.encoding, f32_slice, payload_dst);
        self.tx_pos = 0;
        self.tx_len = total_len;
        self.tx_kind = TxKind::Pcm {
            frames: frames as u64,
            payload_bytes: payload_len,
        };
        true
    }

    fn send_delete_best_effort(&mut self) {
        if self.has_pending_tx() {
            return;
        }
        let tag = self.stream.next_tag_id;
        self.stream.next_tag_id = self.stream.next_tag_id.saturating_add(1);
        let frame = build_delete_stream_frame(tag, self.stream.stream_index);
        let _ = self.sock.send_nonblocking(&frame);
    }

    fn mark_disconnected(&self, shared: &LinuxSharedState) {
        shared
            .worker_status
            .store(STATUS_DISCONNECTED, Ordering::Release);
        shared.ack_efd.signal();
    }

    fn wait_next_cycle(&mut self, shared: &LinuxSharedState, want_pcm_tx: bool) -> bool {
        match self.drive_mode {
            PalDriveMode::EventAsync => {
                let mut sock_events = POLLIN;
                if self.has_pending_tx() || self.pending_cork.is_some() || want_pcm_tx {
                    sock_events |= POLLOUT;
                }
                let mut pfds = [
                    PollFd {
                        fd: shared.control_efd.raw(),
                        events: POLLIN,
                        revents: 0,
                    },
                    PollFd {
                        fd: self.sock.raw(),
                        events: sock_events,
                        revents: 0,
                    },
                ];
                let rc = poll_fds(&mut pfds, WATCHDOG_TIMEOUT_MS);
                if rc < 0 {
                    return last_errno() == EINTR;
                }
                if let Some(ctl) = pfds.first()
                    && (ctl.revents & POLLIN) != 0
                {
                    shared.control_efd.drain();
                }
                if let Some(sp) = pfds.get(1)
                    && (sp.revents & (POLLERR | POLLHUP | POLLNVAL)) != 0
                    && (sp.revents & POLLIN) == 0
                {
                    return false;
                }
                true
            }
            PalDriveMode::Polling => {
                let _ = shared.control_efd.wait(self.poll_ms);
                true
            }
        }
    }

    fn run_loop(&mut self, shared: &LinuxSharedState) {
        loop {
            if !self.drain_rx() {
                self.mark_disconnected(shared);
                break;
            }
            if !self.flush_tx(shared) {
                self.mark_disconnected(shared);
                break;
            }

            let cmd = shared.desired_command.load(Ordering::Acquire);
            if cmd == CMD_STOP {
                self.send_delete_best_effort();
                shared.worker_status.store(STATUS_CLOSED, Ordering::Release);
                shared.ack_efd.signal();
                break;
            }

            if cmd == CMD_PAUSE {
                if !self.corked && self.pending_cork != Some(true) {
                    self.pending_cork = Some(true);
                }
            } else if cmd == CMD_RUN && self.corked && self.pending_cork != Some(false) {
                self.pending_cork = Some(false);
            }

            if !self.has_pending_tx()
                && let Some(cork) = self.pending_cork.take()
            {
                if !self.enqueue_control_cork(cork) || !self.flush_tx(shared) {
                    self.mark_disconnected(shared);
                    break;
                }
                let next_status = if cork { STATUS_PAUSED } else { STATUS_RUNNING };
                shared.worker_status.store(next_status, Ordering::Release);
                shared.ack_efd.signal();
            } else if cmd == CMD_PAUSE && self.corked {
                shared.worker_status.store(STATUS_PAUSED, Ordering::Release);
                shared.ack_efd.signal();
            } else if cmd == CMD_RUN && !self.corked {
                shared
                    .worker_status
                    .store(STATUS_RUNNING, Ordering::Release);
            }

            if cmd == CMD_RUN && !self.corked && !self.has_pending_tx() {
                let mut sent_chunks = 0usize;
                while sent_chunks < 4 && self.requested_bytes >= self.stream.frame_bytes {
                    if !self.enqueue_pcm_chunk() {
                        break;
                    }
                    if !self.flush_tx(shared) {
                        self.mark_disconnected(shared);
                        return;
                    }
                    if self.has_pending_tx() {
                        break;
                    }
                    sent_chunks = sent_chunks.saturating_add(1);
                }
            }

            let cur_cmd = shared.desired_command.load(Ordering::Acquire);
            if cur_cmd == CMD_STOP {
                continue;
            }
            let want_pcm_tx = cur_cmd == CMD_RUN
                && !self.corked
                && self.requested_bytes >= self.stream.frame_bytes;
            if !self.wait_next_cycle(shared, want_pcm_tx) {
                self.mark_disconnected(shared);
                break;
            }
        }
    }
}

/// PulseAudio サーバへ接続しストリームをネゴシエーションします（`PalSourceFactory` 未消費）。
pub fn connect_and_negotiate_pulse(
    config: &PalHardwareConfig,
) -> Result<(FdGuard, NegotiatedPulseStream), PalError> {
    let sock = connect_pulse_unix_socket()?;
    let cookie = load_pulse_cookie();
    let stream = negotiate_playback_stream(&sock, &cookie, config)?;
    Ok((sock, stream))
}

/// 既にネゴシエーション済みの PulseAudio ストリームでワーカースレッドループを実行します。
pub fn run_pulse_worker_session(
    shared: &LinuxSharedState,
    config: &PalHardwareConfig,
    sock: FdGuard,
    stream: NegotiatedPulseStream,
    source: Box<dyn PalFrameSource>,
) {
    let ch = stream.stream_format.channels() as usize;
    let Some(scratch_len) = CHUNK_MAX_FRAMES.checked_mul(ch) else {
        shared.publish_init_err(PalError::QuotaExceeded);
        return;
    };
    let Some(payload_cap) = CHUNK_MAX_FRAMES.checked_mul(stream.frame_bytes) else {
        shared.publish_init_err(PalError::QuotaExceeded);
        return;
    };
    let Some(tx_cap) = PSTREAM_HEADER_BYTES.checked_add(payload_cap) else {
        shared.publish_init_err(PalError::QuotaExceeded);
        return;
    };
    let poll_ms = compute_poll_ms(
        stream.actual_tlength_bytes,
        stream.frame_bytes,
        stream.stream_format.sample_rate(),
    );

    shared.publish_init_ok(stream.stream_format, PalActiveBackend::PulseSocket);

    let mut session = PulseSession {
        sock,
        stream,
        drive_mode: config.linux_drive_mode(),
        poll_ms,
        source,
        decoder: RxFrameDecoder::new(),
        scratch_f32: vec![f32::from_bits(0); scratch_len],
        tx_buf: vec![0u8; tx_cap.max(64)],
        tx_pos: 0,
        tx_len: 0,
        tx_kind: TxKind::None,
        requested_bytes: stream.requested_bytes,
        corked: false,
        pending_cork: None,
    };
    session.run_loop(shared);
}
