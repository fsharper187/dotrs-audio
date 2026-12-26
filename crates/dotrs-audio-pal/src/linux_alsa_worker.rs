use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_long;
use core::sync::atomic::Ordering;

use crate::backend::{
    PalActiveBackend, PalDriveMode, PalError, PalFrameSource, PalHardwareConfig, PalStreamFormat,
};
use crate::linux_alsa_dl::{AlsaDlDevice, open_alsa_dl_device};
use crate::linux_alsa_ioctl::{AlsaIoctlDevice, open_alsa_ioctl_device};
use crate::linux_pulse_codec::encode_f32_to_le_pcm;
use crate::linux_pulse_worker::{
    CMD_PAUSE, CMD_RUN, CMD_STOP, LinuxSharedState, STATUS_CLOSED, STATUS_DISCONNECTED,
    STATUS_PAUSED, STATUS_RUNNING,
};
use crate::linux_sys::{
    EAGAIN, EBADFD, EINTR, EIO, ENODEV, EPIPE, ESTRPIPE, EWOULDBLOCK, POLLERR, POLLHUP, POLLIN,
    POLLNVAL, POLLOUT, PollFd, last_errno, poll_fds,
};

const MAX_CHUNK_FRAMES: usize = 1_024;
const WATCHDOG_TIMEOUT_MS: i32 = 100;

/// Tier 1（`libasound.so.2`）または Tier 2（`/dev/snd` `ioctl`）を統一的に扱う ALSA バックエンドです。
pub enum AlsaBackend {
    Dl(AlsaDlDevice),
    Ioctl(AlsaIoctlDevice),
}

impl AlsaBackend {
    /// 実効バックエンド種別を返します。
    pub const fn active_backend(&self) -> PalActiveBackend {
        match self {
            Self::Dl(_) => PalActiveBackend::AlsaLib,
            Self::Ioctl(_) => PalActiveBackend::AlsaIoctl,
        }
    }

    /// 確定ストリーム形式を返します。
    pub const fn stream_format(&self) -> PalStreamFormat {
        match self {
            Self::Dl(d) => d.stream_format,
            Self::Ioctl(d) => d.stream_format,
        }
    }

    /// 1 フレームあたりのバイト数を返します。
    pub const fn frame_bytes(&self) -> usize {
        match self {
            Self::Dl(d) => d.frame_bytes,
            Self::Ioctl(d) => d.frame_bytes,
        }
    }

    /// 確定ピリオド長（フレーム）を返します。
    pub const fn period_frames(&self) -> usize {
        match self {
            Self::Dl(d) => d.period_frames,
            Self::Ioctl(d) => d.period_frames,
        }
    }

    fn writei(&self, bytes: &[u8], frames: usize) -> c_long {
        match self {
            Self::Dl(d) => d.writei(bytes, frames),
            Self::Ioctl(d) => d.writei(bytes, frames),
        }
    }

    fn avail_frames_hint(&self, max_chunk: usize) -> Result<usize, c_long> {
        match self {
            Self::Dl(d) => {
                let avail = d.avail_update();
                if avail < 0 {
                    Err(avail)
                } else {
                    Ok((avail as usize).min(max_chunk))
                }
            }
            Self::Ioctl(d) => Ok(d.period_frames.min(max_chunk)),
        }
    }

    fn prepare(&self) -> bool {
        match self {
            Self::Dl(d) => d.prepare() >= 0,
            Self::Ioctl(d) => d.prepare() >= 0,
        }
    }

    fn start_if_needed(&self, started: &mut bool) -> bool {
        if *started {
            return true;
        }
        let rc = match self {
            Self::Dl(d) => d.start(),
            Self::Ioctl(d) => d.start(),
        };
        if rc >= 0 || rc == -EBADFD {
            *started = true;
            return true;
        }
        if rc == -EPIPE || rc == -ESTRPIPE {
            return self.recover_error(rc as c_long);
        }
        false
    }

    fn recover_error(&self, err: c_long) -> bool {
        let code = err as i32;
        if code == -ENODEV || code == -EIO {
            return false;
        }
        match self {
            Self::Dl(d) => {
                if d.recover(code) >= 0 {
                    return true;
                }
                d.prepare() >= 0
            }
            Self::Ioctl(d) => {
                if code == -ESTRPIPE && d.resume_hw() >= 0 {
                    return true;
                }
                if code == -EPIPE || code == -ESTRPIPE || code == -EBADFD {
                    return d.prepare() >= 0;
                }
                false
            }
        }
    }

    fn pause_hw(&self) -> bool {
        let rc = match self {
            Self::Dl(d) => d.pause(true),
            Self::Ioctl(d) => d.pause(true),
        };
        if rc >= 0 {
            return true;
        }
        // 一時停止非対応デバイスでは drop で安全停止する
        let drop_rc = match self {
            Self::Dl(d) => d.drop_stream(),
            Self::Ioctl(d) => d.drop_stream(),
        };
        drop_rc >= 0
    }

    fn resume_hw(&self, paused_with_hw: bool) -> bool {
        if paused_with_hw {
            let rc = match self {
                Self::Dl(d) => d.pause(false),
                Self::Ioctl(d) => d.pause(false),
            };
            if rc >= 0 {
                return true;
            }
        }
        self.prepare()
    }

    fn is_dl_prepared_or_not_running(&self) -> bool {
        match self {
            Self::Dl(d) => d.is_prepared() || !d.is_running(),
            Self::Ioctl(_) => true,
        }
    }
}

/// ALSA 2 段解決（Tier 1 `libasound.so.2` → 不在/失敗時 Tier 2 `/dev/snd` `ioctl`）を実行します。
pub fn open_alsa_backend(config: &PalHardwareConfig) -> Result<AlsaBackend, PalError> {
    match open_alsa_dl_device(config) {
        Ok(dl) => Ok(AlsaBackend::Dl(dl)),
        Err(PalError::QuotaExceeded) => Err(PalError::QuotaExceeded),
        Err(dl_err) => match open_alsa_ioctl_device(config) {
            Ok(ioctl) => Ok(AlsaBackend::Ioctl(ioctl)),
            Err(PalError::QuotaExceeded) => Err(PalError::QuotaExceeded),
            Err(ioctl_err) => {
                if dl_err == PalError::UnsupportedFormat || ioctl_err == PalError::UnsupportedFormat
                {
                    Err(PalError::UnsupportedFormat)
                } else {
                    Err(PalError::DeviceUnavailable)
                }
            }
        },
    }
}

fn compute_poll_ms(period_frames: usize, sample_rate: u32) -> i32 {
    if period_frames == 0 || sample_rate == 0 {
        return 5;
    }
    let period_ms = (period_frames as u64).saturating_mul(1_000) / (sample_rate as u64);
    (period_ms / 2).clamp(1, 10) as i32
}

struct AlsaWorkerSession {
    backend: AlsaBackend,
    drive_mode: PalDriveMode,
    poll_ms: i32,
    source: Box<dyn PalFrameSource>,
    scratch_f32: Vec<f32>,
    pcm_buf: Vec<u8>,
    pending_start_frame: usize,
    pending_frames: usize,
    chunk_max_frames: usize,
    started: bool,
    paused: bool,
    paused_with_hw: bool,
    poll_buf: Vec<PollFd>,
}

impl AlsaWorkerSession {
    fn mark_disconnected(&self, shared: &LinuxSharedState) {
        shared
            .worker_status
            .store(STATUS_DISCONNECTED, Ordering::Release);
        shared.ack_efd.signal();
    }

    fn flush_pending(&mut self, shared: &LinuxSharedState) -> Result<bool, ()> {
        let frame_bytes = self.backend.frame_bytes();
        while self.pending_frames > 0 {
            let start_byte = self.pending_start_frame.saturating_mul(frame_bytes);
            let total_bytes = self.pending_frames.saturating_mul(frame_bytes);
            let end_byte = start_byte.saturating_add(total_bytes);
            let Some(slice) = self.pcm_buf.get(start_byte..end_byte) else {
                return Err(());
            };
            let wrote = self.backend.writei(slice, self.pending_frames);
            if wrote < 0 {
                let code = wrote as i32;
                if code == -EINTR {
                    continue;
                }
                if code == -EAGAIN || code == -EWOULDBLOCK {
                    return Ok(false);
                }
                if self.backend.recover_error(wrote) {
                    self.started = false;
                    return Ok(false);
                }
                return Err(());
            }
            if wrote == 0 {
                return Ok(false);
            }
            let done = (wrote as usize).min(self.pending_frames);
            self.pending_start_frame = self.pending_start_frame.saturating_add(done);
            self.pending_frames = self.pending_frames.saturating_sub(done);
            shared
                .rendered_frames
                .fetch_add(done as u64, Ordering::Release);
            if self.pending_frames == 0 {
                self.pending_start_frame = 0;
            }
        }
        Ok(true)
    }

    fn refill_and_write(&mut self, shared: &LinuxSharedState) -> bool {
        match self.flush_pending(shared) {
            Ok(true) => {}
            Ok(false) => return true,
            Err(()) => return false,
        }

        let mut attempts = 0usize;
        while attempts < 2 {
            let frames = match self.backend.avail_frames_hint(self.chunk_max_frames) {
                Ok(n) => n,
                Err(err) => {
                    if self.backend.recover_error(err) {
                        self.started = false;
                        return true;
                    }
                    return false;
                }
            };
            if frames == 0 {
                break;
            }
            let fmt = self.backend.stream_format();
            let ch = fmt.channels() as usize;
            let frame_bytes = self.backend.frame_bytes();
            let sample_len = match frames.checked_mul(ch) {
                Some(v) => v,
                None => return false,
            };
            let byte_len = match frames.checked_mul(frame_bytes) {
                Some(v) => v,
                None => return false,
            };
            let (Some(f32_slice), Some(byte_slice)) = (
                self.scratch_f32.get_mut(..sample_len),
                self.pcm_buf.get_mut(..byte_len),
            ) else {
                return false;
            };
            self.source.render_frames_f32(f32_slice);
            encode_f32_to_le_pcm(fmt.sample_format(), f32_slice, byte_slice);
            self.pending_start_frame = 0;
            self.pending_frames = frames;

            match self.flush_pending(shared) {
                Ok(true) => {
                    attempts = attempts.saturating_add(1);
                }
                Ok(false) => break,
                Err(()) => return false,
            }
        }

        if !self.started && self.backend.is_dl_prepared_or_not_running() {
            if !self.backend.start_if_needed(&mut self.started) {
                return false;
            }
        }
        true
    }

    fn wait_event_async(&mut self, shared: &LinuxSharedState) -> bool {
        self.poll_buf.clear();
        self.poll_buf.push(PollFd {
            fd: shared.control_efd.raw(),
            events: POLLIN,
            revents: 0,
        });

        match &self.backend {
            AlsaBackend::Dl(dl) => {
                let alsa_count = dl.poll_descriptor_count();
                if alsa_count > 0 {
                    let start = self.poll_buf.len();
                    self.poll_buf.resize(
                        start.saturating_add(alsa_count),
                        PollFd {
                            fd: -1,
                            events: 0,
                            revents: 0,
                        },
                    );
                    if let Some(dst) = self.poll_buf.get_mut(start..) {
                        let filled = dl.fill_poll_descriptors(dst);
                        self.poll_buf.truncate(start.saturating_add(filled));
                    }
                }
            }
            AlsaBackend::Ioctl(ioctl) => {
                self.poll_buf.push(PollFd {
                    fd: ioctl.raw_fd(),
                    events: POLLOUT,
                    revents: 0,
                });
            }
        }

        let rc = poll_fds(&mut self.poll_buf, WATCHDOG_TIMEOUT_MS);
        if rc < 0 {
            return last_errno() == EINTR;
        }
        if let Some(ctl) = self.poll_buf.first()
            && (ctl.revents & POLLIN) != 0
        {
            shared.control_efd.drain();
        }
        match &self.backend {
            AlsaBackend::Dl(dl) => {
                if let Some(alsa_slice) = self.poll_buf.get_mut(1..)
                    && !alsa_slice.is_empty()
                {
                    if let Some(revents) = dl.decode_revents(alsa_slice) {
                        if (revents as i16 & POLLNVAL) != 0 {
                            return false;
                        }
                    } else if alsa_slice
                        .iter()
                        .any(|p| (p.revents & (POLLERR | POLLHUP | POLLNVAL)) != 0)
                    {
                        return true;
                    }
                }
            }
            AlsaBackend::Ioctl(_) => {
                if let Some(p) = self.poll_buf.get(1)
                    && (p.revents & (POLLNVAL | POLLHUP)) != 0
                {
                    return false;
                }
            }
        }
        true
    }

    fn run_loop(&mut self, shared: &LinuxSharedState) {
        // 初回 1 ピリオド分を事前書き込みし、未始動状態なら start する
        if !self.refill_and_write(shared) {
            self.mark_disconnected(shared);
            return;
        }

        loop {
            let cmd = shared.desired_command.load(Ordering::Acquire);
            if cmd == CMD_STOP {
                shared.worker_status.store(STATUS_CLOSED, Ordering::Release);
                shared.ack_efd.signal();
                break;
            }

            if cmd == CMD_PAUSE {
                if !self.paused {
                    let ok = self.backend.pause_hw();
                    if !ok {
                        self.mark_disconnected(shared);
                        break;
                    }
                    self.paused = true;
                    self.paused_with_hw = true;
                    self.started = false;
                }
                shared.worker_status.store(STATUS_PAUSED, Ordering::Release);
                shared.ack_efd.signal();
                let _ = shared.control_efd.wait(WATCHDOG_TIMEOUT_MS);
                continue;
            }

            if self.paused {
                if !self.backend.resume_hw(self.paused_with_hw) {
                    self.mark_disconnected(shared);
                    break;
                }
                self.paused = false;
                self.paused_with_hw = false;
                self.started = false;
                self.pending_start_frame = 0;
                self.pending_frames = 0;
                shared
                    .worker_status
                    .store(STATUS_RUNNING, Ordering::Release);
                shared.ack_efd.signal();
            } else {
                shared
                    .worker_status
                    .store(STATUS_RUNNING, Ordering::Release);
            }

            if !self.refill_and_write(shared) {
                self.mark_disconnected(shared);
                break;
            }

            if shared.desired_command.load(Ordering::Acquire) != CMD_RUN {
                continue;
            }

            match self.drive_mode {
                PalDriveMode::EventAsync => {
                    if !self.wait_event_async(shared) {
                        self.mark_disconnected(shared);
                        break;
                    }
                }
                PalDriveMode::Polling => {
                    let _ = shared.control_efd.wait(self.poll_ms);
                }
            }
        }
    }
}

/// 既にオープン済みの ALSA バックエンドでワーカースレッドループを実行します。
pub fn run_alsa_worker_session(
    shared: &LinuxSharedState,
    config: &PalHardwareConfig,
    backend: AlsaBackend,
    source: Box<dyn PalFrameSource>,
) {
    let fmt = backend.stream_format();
    let active_backend = backend.active_backend();
    let frame_bytes = backend.frame_bytes();
    let period_frames = backend.period_frames();
    let chunk_max_frames = period_frames.clamp(64, MAX_CHUNK_FRAMES);
    let ch = fmt.channels() as usize;

    let (Some(scratch_len), Some(pcm_cap)) = (
        chunk_max_frames.checked_mul(ch),
        chunk_max_frames.checked_mul(frame_bytes),
    ) else {
        shared.publish_init_err(PalError::QuotaExceeded);
        return;
    };

    let poll_ms = compute_poll_ms(period_frames, fmt.sample_rate());
    shared.publish_init_ok(fmt, active_backend);

    let mut session = AlsaWorkerSession {
        backend,
        drive_mode: config.linux_drive_mode(),
        poll_ms,
        source,
        scratch_f32: vec![f32::from_bits(0); scratch_len],
        pcm_buf: vec![0u8; pcm_cap],
        pending_start_frame: 0,
        pending_frames: 0,
        chunk_max_frames,
        started: false,
        paused: false,
        paused_with_hw: false,
        poll_buf: Vec::with_capacity(8),
    };
    session.run_loop(shared);
}
