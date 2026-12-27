use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use crate::backend::{PalActiveBackend, PalDriveMode, PalError, PalStreamFormat};
use crate::capture::{PalCaptureConfig, PalCaptureMode, PalCaptureSink};
use crate::capture_codec::{PcmCaptureEncoding, PulseRecordFramer};
use crate::device::{PalDeviceDirection, PalDeviceSelector};
use crate::linux_pulse_connect::{connect_pulse_unix_socket, load_pulse_cookie};
use crate::linux_pulse_devices::query_pulse_list_authed;
use crate::linux_pulse_proto::{
    CHANNEL_CONTROL, MAX_PULSE_CHANNELS, OP_AUTH, OP_GET_SERVER_INFO, OP_SET_CLIENT_NAME,
    PA_INVALID_INDEX, PA_VOLUME_NORM, PROTOCOL_VERSION_MASK, PROTOCOL_VERSION_TARGET, TagReader,
    TagWriter, recv_reply_for_tag, send_all_deadline, write_pstream_header,
};
use crate::linux_pulse_worker::{
    CMD_PAUSE, CMD_STOP, LinuxSharedState, STATUS_CLOSED, STATUS_DISCONNECTED, STATUS_PAUSED,
    STATUS_RUNNING,
};
use crate::linux_sys::{
    COOKIE_LEN, EAGAIN, EINTR, EWOULDBLOCK, FdGuard, HANDSHAKE_TIMEOUT_MS, POLLERR, POLLHUP,
    POLLIN, POLLNVAL, PollFd, last_errno, now_monotonic_ms, poll_fds,
};

pub(crate) const OP_CREATE_RECORD_STREAM: u32 = 5;
pub(crate) const OP_DELETE_RECORD_STREAM: u32 = 6;
pub(crate) const OP_CORK_RECORD_STREAM: u32 = 58;

const RECORD_PROTOCOL_MIN: u32 = 12;
const PA_SAMPLE_S16LE: u8 = 3;
const PA_SAMPLE_FLOAT32LE: u8 = 5;
const TAG_U32: u8 = b'L';
const TAG_BOOL_TRUE: u8 = b'1';
const TAG_BOOL_FALSE: u8 = b'0';

const EVENT_WAIT_TIMEOUT_MS: i32 = 20;
const RX_SCRATCH_BYTES: usize = 4_096;
const DECODE_SCRATCH_SAMPLES: usize = 1_024;
const MAX_FRAG_BYTES: usize = 32_768;
const MAX_MAXLENGTH_BYTES: usize = 131_072;

/// ハンドシェイク完了後に確定した PulseAudio 録音ストリーム情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NegotiatedPulseCapture {
    pub stream_index: u32,
    pub stream_format: PalStreamFormat,
    pub encoding: PcmCaptureEncoding,
    pub frame_bytes: usize,
    pub actual_fragsize_bytes: u32,
    pub next_tag_id: u32,
}

fn build_cork_record_frame(tag_id: u32, stream_index: u32, cork: bool) -> [u8; 36] {
    let mut out = [0u8; 36];
    let _ = write_pstream_header(&mut out, 16, CHANNEL_CONTROL);
    if let Some(s) = out.get_mut(20..21) {
        s.copy_from_slice(&[TAG_U32]);
    }
    if let Some(s) = out.get_mut(21..25) {
        s.copy_from_slice(&OP_CORK_RECORD_STREAM.to_be_bytes());
    }
    if let Some(s) = out.get_mut(25..26) {
        s.copy_from_slice(&[TAG_U32]);
    }
    if let Some(s) = out.get_mut(26..30) {
        s.copy_from_slice(&tag_id.to_be_bytes());
    }
    if let Some(s) = out.get_mut(30..31) {
        s.copy_from_slice(&[TAG_U32]);
    }
    if let Some(s) = out.get_mut(31..35) {
        s.copy_from_slice(&stream_index.to_be_bytes());
    }
    if let Some(s) = out.get_mut(35..36) {
        s.copy_from_slice(&[if cork { TAG_BOOL_TRUE } else { TAG_BOOL_FALSE }]);
    }
    out
}

fn build_delete_record_frame(tag_id: u32, stream_index: u32) -> [u8; 35] {
    let mut out = [0u8; 35];
    let _ = write_pstream_header(&mut out, 15, CHANNEL_CONTROL);
    if let Some(s) = out.get_mut(20..21) {
        s.copy_from_slice(&[TAG_U32]);
    }
    if let Some(s) = out.get_mut(21..25) {
        s.copy_from_slice(&OP_DELETE_RECORD_STREAM.to_be_bytes());
    }
    if let Some(s) = out.get_mut(25..26) {
        s.copy_from_slice(&[TAG_U32]);
    }
    if let Some(s) = out.get_mut(26..30) {
        s.copy_from_slice(&tag_id.to_be_bytes());
    }
    if let Some(s) = out.get_mut(30..31) {
        s.copy_from_slice(&[TAG_U32]);
    }
    if let Some(s) = out.get_mut(31..35) {
        s.copy_from_slice(&stream_index.to_be_bytes());
    }
    out
}

fn build_create_record_stream_packet(
    tag_id: u32,
    negotiated_ver: u32,
    sample_wire_code: u8,
    bytes_per_sample: usize,
    channels: u8,
    rate: u32,
    buffer_frames: usize,
    source_name: Option<&str>,
) -> Result<Vec<u8>, PalError> {
    let frame_bytes = (channels as usize)
        .checked_mul(bytes_per_sample)
        .ok_or(PalError::QuotaExceeded)?;
    if frame_bytes == 0 {
        return Err(PalError::InvalidConfig);
    }

    // fragsize に 0xFFFF_FFFF を渡すと既定の 2 秒バッファになるため明示算出する
    let frag_frames = (buffer_frames / 4).clamp(128, 1_024);
    let raw_frag = frag_frames
        .saturating_mul(frame_bytes)
        .clamp(frame_bytes, MAX_FRAG_BYTES);
    let frag_aligned = (raw_frag / frame_bytes).max(1).saturating_mul(frame_bytes);
    let fragsize = u32::try_from(frag_aligned).unwrap_or(MAX_FRAG_BYTES as u32);

    let total_frames = buffer_frames.max(frag_frames.saturating_mul(4));
    let raw_max = total_frames
        .saturating_mul(frame_bytes)
        .saturating_mul(2)
        .max(frag_aligned.saturating_mul(4))
        .min(MAX_MAXLENGTH_BYTES);
    let maxlength = u32::try_from(raw_max)
        .unwrap_or(MAX_MAXLENGTH_BYTES as u32)
        .max(fragsize.saturating_mul(4));

    let mut w = TagWriter::create_packet(OP_CREATE_RECORD_STREAM, tag_id);
    w.put_sample_spec(sample_wire_code, channels, rate);
    w.put_channel_map(channels);
    w.put_u32(PA_INVALID_INDEX);
    match source_name {
        Some(name) => w.put_string(name),
        None => w.put_string_null(),
    }
    w.put_u32(maxlength);
    w.put_bool(false);
    w.put_u32(fragsize);

    if negotiated_ver >= 12 {
        w.put_bool(false); // no_remap
        w.put_bool(false); // no_remix
        w.put_bool(false); // fix_format
        w.put_bool(false); // fix_rate
        w.put_bool(false); // fix_channels
        w.put_bool(false); // no_move
        w.put_bool(false); // variable_rate
    }
    if negotiated_ver >= 13 {
        w.put_bool(false); // peak_detect
        w.put_bool(true); // adjust_latency
        w.put_proplist_single("media.name", "dotrs-audio capture");
        w.put_u32(PA_INVALID_INDEX); // direct_on_input_index
    }
    if negotiated_ver >= 14 {
        w.put_bool(false); // early_requests
    }
    if negotiated_ver >= 15 {
        w.put_bool(false); // dont_inhibit_auto_suspend
        w.put_bool(false); // fail_on_suspend
    }
    if negotiated_ver >= 21 {
        w.put_u8(0); // n_formats = 0
    }
    if negotiated_ver >= 22 {
        w.put_cvolume(channels, PA_VOLUME_NORM);
        w.put_bool(false); // muted
        w.put_bool(false); // volume_set
        w.put_bool(false); // muted_set
        w.put_bool(false); // relative_volume
        w.put_bool(false); // passthrough
    }
    w.finish()
}

fn parse_server_info_reply(reply: &[u8], config: &PalCaptureConfig) -> (Option<String>, u32, u8) {
    let fallback_rate = config.format().sample_rate();
    let fallback_ch = config
        .format()
        .channels()
        .min(u16::from(MAX_PULSE_CHANNELS)) as u8;
    let mut r = TagReader::new(reply);
    if r.skip_string_or_null().is_none()
        || r.skip_string_or_null().is_none()
        || r.skip_string_or_null().is_none()
        || r.skip_string_or_null().is_none()
    {
        return (None, fallback_rate, fallback_ch);
    }
    let mut req_rate = fallback_rate;
    let mut req_ch = fallback_ch;
    if let Some((_fmt, srv_ch, srv_rate)) = r.read_sample_spec()
        && srv_rate > 0
        && srv_rate <= config.max_sample_rate()
        && srv_ch > 0
        && srv_ch <= MAX_PULSE_CHANNELS
        && u16::from(srv_ch) <= config.max_channels()
    {
        req_rate = srv_rate;
        req_ch = srv_ch;
    }
    let default_sink = match r.read_optional_string() {
        Some(Some(name)) if !name.is_empty() => Some(String::from(name)),
        _ => None,
    };
    (default_sink, req_rate, req_ch)
}

fn build_source_candidates(
    mode: PalCaptureMode,
    default_sink: Option<&str>,
) -> Vec<Option<String>> {
    match mode {
        PalCaptureMode::Microphone => vec![None],
        PalCaptureMode::Loopback => {
            let mut list: Vec<Option<String>> = Vec::with_capacity(2);
            if let Some(sink) = default_sink
                && !sink.is_empty()
            {
                let mut mon = String::with_capacity(sink.len().saturating_add(8));
                mon.push_str(sink);
                mon.push_str(".monitor");
                list.push(Some(mon));
            }
            list.push(Some(String::from("@DEFAULT_MONITOR@")));
            list
        }
    }
}

/// 認証・サーバー照会・ソース解決・録音ストリーム作成を一括実行します。
pub(crate) fn negotiate_record_stream(
    sock: &FdGuard,
    cookie: &[u8; COOKIE_LEN],
    config: &PalCaptureConfig,
) -> Result<NegotiatedPulseCapture, PalError> {
    sock.set_nonblocking(true)?;
    let deadline_ms = now_monotonic_ms().saturating_add(HANDSHAKE_TIMEOUT_MS);
    let mut tag_id = 1u32;

    // SHM / MEMFD フラグビットを立てず、純インラインパケット転送を強制する
    let mut auth_w = TagWriter::create_packet(OP_AUTH, tag_id);
    auth_w.put_u32(PROTOCOL_VERSION_TARGET);
    auth_w.put_arbitrary(cookie);
    let auth_pkt = auth_w.finish()?;
    send_all_deadline(sock, &auth_pkt, deadline_ms, true)?;
    let Some(auth_reply) = recv_reply_for_tag(sock, tag_id, deadline_ms)? else {
        return Err(PalError::DeviceUnavailable);
    };
    let mut ar = TagReader::new(&auth_reply);
    let server_raw_ver = ar.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let negotiated_ver = (server_raw_ver & PROTOCOL_VERSION_MASK).min(PROTOCOL_VERSION_TARGET);
    if negotiated_ver < RECORD_PROTOCOL_MIN {
        return Err(PalError::DeviceUnavailable);
    }
    tag_id = tag_id.saturating_add(1);

    let mut name_w = TagWriter::create_packet(OP_SET_CLIENT_NAME, tag_id);
    name_w.put_proplist_single("application.name", "dotrs-audio");
    let name_pkt = name_w.finish()?;
    send_all_deadline(sock, &name_pkt, deadline_ms, false)?;
    let Some(_name_reply) = recv_reply_for_tag(sock, tag_id, deadline_ms)? else {
        return Err(PalError::DeviceUnavailable);
    };
    tag_id = tag_id.saturating_add(1);

    let info_pkt = TagWriter::create_packet(OP_GET_SERVER_INFO, tag_id).finish()?;
    send_all_deadline(sock, &info_pkt, deadline_ms, false)?;
    let info_reply = recv_reply_for_tag(sock, tag_id, deadline_ms)?;
    tag_id = tag_id.saturating_add(1);

    let (default_sink, req_rate, req_ch) = match info_reply.as_deref() {
        Some(body) => parse_server_info_reply(body, config),
        None => (
            None,
            config.format().sample_rate(),
            config
                .format()
                .channels()
                .min(u16::from(MAX_PULSE_CHANNELS)) as u8,
        ),
    };

    let source_candidates = match config.device_selector() {
        PalDeviceSelector::SystemDefault => {
            build_source_candidates(config.linux_capture_mode(), default_sink.as_deref())
        }
        PalDeviceSelector::ById(id) => {
            if id.starts_with("alsa:") {
                return Err(PalError::DeviceNotFound);
            }
            let raw = id.strip_prefix("pulse:").unwrap_or(id.as_str());
            if raw.is_empty() {
                return Err(PalError::DeviceNotFound);
            }
            if config.linux_capture_mode() == PalCaptureMode::Loopback && !raw.ends_with(".monitor")
            {
                let mut mon = String::with_capacity(raw.len().saturating_add(8));
                mon.push_str(raw);
                mon.push_str(".monitor");
                vec![Some(mon)]
            } else {
                vec![Some(String::from(raw))]
            }
        }
        PalDeviceSelector::ByNameSubstring(_) => {
            let dir = match config.linux_capture_mode() {
                PalCaptureMode::Loopback => PalDeviceDirection::Output,
                PalCaptureMode::Microphone => PalDeviceDirection::Capture,
            };
            let list = query_pulse_list_authed(
                sock,
                &mut tag_id,
                negotiated_ver,
                dir,
                default_sink.as_deref(),
                deadline_ms,
            )?;
            let mut matched: Option<String> = None;
            for dev in list {
                if config.device_selector().matches_info(&dev) {
                    let raw = dev.id.strip_prefix("pulse:").unwrap_or(dev.id.as_str());
                    if config.linux_capture_mode() == PalCaptureMode::Loopback
                        && !raw.ends_with(".monitor")
                    {
                        let mut mon = String::with_capacity(raw.len().saturating_add(8));
                        mon.push_str(raw);
                        mon.push_str(".monitor");
                        matched = Some(mon);
                    } else {
                        matched = Some(String::from(raw));
                    }
                    break;
                }
            }
            let Some(name) = matched else {
                return Err(PalError::DeviceNotFound);
            };
            vec![Some(name)]
        }
    };
    let fmt_candidates: [(u8, usize); 2] = [(PA_SAMPLE_FLOAT32LE, 4), (PA_SAMPLE_S16LE, 2)];

    let mut reply_opt: Option<Vec<u8>> = None;
    'outer: for source_opt in &source_candidates {
        let src_ref = source_opt.as_deref();
        for &(wire_code, bps) in &fmt_candidates {
            let pkt = build_create_record_stream_packet(
                tag_id,
                negotiated_ver,
                wire_code,
                bps,
                req_ch,
                req_rate,
                config.buffer_frames(),
                src_ref,
            )?;
            send_all_deadline(sock, &pkt, deadline_ms, false)?;
            let resp = recv_reply_for_tag(sock, tag_id, deadline_ms)?;
            tag_id = tag_id.saturating_add(1);
            if resp.is_some() {
                reply_opt = resp;
                break 'outer;
            }
        }
    }

    let Some(stream_reply) = reply_opt else {
        return Err(PalError::DeviceUnavailable);
    };

    let mut sr = TagReader::new(&stream_reply);
    let stream_index = sr.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let _source_output_index = sr.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let _actual_maxlength = sr.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let actual_fragsize = sr.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let (actual_fmt_code, actual_ch, actual_rate) =
        sr.read_sample_spec().ok_or(PalError::DeviceUnavailable)?;

    if actual_rate == 0 || actual_ch == 0 {
        return Err(PalError::InvalidConfig);
    }
    if actual_rate > config.max_sample_rate() || u16::from(actual_ch) > config.max_channels() {
        return Err(PalError::QuotaExceeded);
    }
    let encoding = PcmCaptureEncoding::from_pulse_wire_code(actual_fmt_code)
        .ok_or(PalError::UnsupportedFormat)?;
    let frame_bytes = (actual_ch as usize)
        .checked_mul(encoding.bytes_per_sample())
        .ok_or(PalError::QuotaExceeded)?;
    if frame_bytes == 0 {
        return Err(PalError::InvalidConfig);
    }

    Ok(NegotiatedPulseCapture {
        stream_index,
        stream_format: PalStreamFormat::new(
            actual_rate,
            u16::from(actual_ch),
            encoding.to_pal_sample_format(),
        ),
        encoding,
        frame_bytes,
        actual_fragsize_bytes: actual_fragsize,
        next_tag_id: tag_id,
    })
}

/// PulseAudio UNIX ソケットへ接続し、録音ストリームをネゴシエーションします。
pub fn connect_and_negotiate_pulse_capture(
    config: &PalCaptureConfig,
) -> Result<(FdGuard, NegotiatedPulseCapture), PalError> {
    let sock = connect_pulse_unix_socket()?;
    let cookie = load_pulse_cookie();
    let stream = negotiate_record_stream(&sock, &cookie, config)?;
    Ok((sock, stream))
}

fn compute_capture_poll_ms(actual_fragsize: u32, frame_bytes: usize, sample_rate: u32) -> i32 {
    if frame_bytes == 0 || sample_rate == 0 {
        return 5;
    }
    let frames = (actual_fragsize as u64) / (frame_bytes as u64);
    let dur_ms = frames.saturating_mul(1_000) / (sample_rate as u64);
    (dur_ms / 4).clamp(2, 10) as i32
}

struct PulseCaptureSession {
    sock: FdGuard,
    stream: NegotiatedPulseCapture,
    drive_mode: PalDriveMode,
    poll_ms: i32,
    sink: Box<dyn PalCaptureSink>,
    framer: PulseRecordFramer,
    rx_scratch: Vec<u8>,
    decode_scratch: Vec<f32>,
    corked: bool,
}

impl PulseCaptureSession {
    fn mark_disconnected(&self, shared: &LinuxSharedState) {
        shared
            .worker_status
            .store(STATUS_DISCONNECTED, Ordering::Release);
        shared.ack_efd.signal();
    }

    fn drain_rx(&mut self, shared: &LinuxSharedState) -> bool {
        let mut killed = false;
        let corked = self.corked;
        let sink = &mut self.sink;
        loop {
            let n = self.sock.recv_nonblocking(&mut self.rx_scratch);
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
            let got = n as usize;
            let Some(chunk) = self.rx_scratch.get(..got) else {
                return false;
            };
            let res = self.framer.push_rx_bytes(
                chunk,
                &mut self.decode_scratch,
                |samples, frames| {
                    if !corked {
                        sink.push_frames_f32(samples);
                        shared
                            .rendered_frames
                            .fetch_add(frames as u64, Ordering::Release);
                    }
                },
                &mut killed,
            );
            if res.is_err() || killed {
                return false;
            }
        }
    }

    fn send_cork_best_effort(&mut self, cork: bool) -> bool {
        let tag = self.stream.next_tag_id;
        self.stream.next_tag_id = self.stream.next_tag_id.saturating_add(1);
        let frame = build_cork_record_frame(tag, self.stream.stream_index, cork);
        let sent = self.sock.send_nonblocking(&frame);
        if sent < 0 {
            let err = last_errno();
            if err == EAGAIN || err == EWOULDBLOCK || err == EINTR {
                return true;
            }
            return false;
        }
        true
    }

    fn send_delete_best_effort(&mut self) {
        let tag = self.stream.next_tag_id;
        self.stream.next_tag_id = self.stream.next_tag_id.saturating_add(1);
        let frame = build_delete_record_frame(tag, self.stream.stream_index);
        let _ = self.sock.send_nonblocking(&frame);
    }

    fn wait_next_cycle(&self, shared: &LinuxSharedState) -> bool {
        match self.drive_mode {
            PalDriveMode::EventAsync => {
                let mut pfds = [
                    PollFd {
                        fd: shared.control_efd.raw(),
                        events: POLLIN,
                        revents: 0,
                    },
                    PollFd {
                        fd: self.sock.raw(),
                        events: POLLIN,
                        revents: 0,
                    },
                ];
                let rc = poll_fds(&mut pfds, EVENT_WAIT_TIMEOUT_MS);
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
            let cmd = shared.desired_command.load(Ordering::Acquire);
            if cmd == CMD_STOP {
                self.send_delete_best_effort();
                shared.worker_status.store(STATUS_CLOSED, Ordering::Release);
                shared.ack_efd.signal();
                break;
            }

            if cmd == CMD_PAUSE {
                if !self.corked {
                    self.corked = true;
                    if !self.send_cork_best_effort(true) {
                        self.mark_disconnected(shared);
                        break;
                    }
                }
                shared.worker_status.store(STATUS_PAUSED, Ordering::Release);
                shared.ack_efd.signal();
            } else if self.corked {
                self.corked = false;
                if !self.send_cork_best_effort(false) {
                    self.mark_disconnected(shared);
                    break;
                }
                shared
                    .worker_status
                    .store(STATUS_RUNNING, Ordering::Release);
                shared.ack_efd.signal();
            } else {
                shared
                    .worker_status
                    .store(STATUS_RUNNING, Ordering::Release);
            }

            if !self.drain_rx(shared) {
                self.mark_disconnected(shared);
                break;
            }

            if shared.desired_command.load(Ordering::Acquire) == CMD_STOP {
                continue;
            }
            if !self.wait_next_cycle(shared) {
                self.mark_disconnected(shared);
                break;
            }
        }
    }
}

/// 既にネゴシエーション済みの PulseAudio 録音ストリームでワーカーループを実行します。
pub fn run_pulse_capture_worker_session(
    shared: &LinuxSharedState,
    config: &PalCaptureConfig,
    sock: FdGuard,
    stream: NegotiatedPulseCapture,
    sink: Box<dyn PalCaptureSink>,
) {
    let ch = stream.stream_format.channels() as usize;
    let Ok(framer) = PulseRecordFramer::create(stream.stream_index, stream.encoding, ch) else {
        shared.publish_init_err(PalError::InvalidConfig);
        return;
    };
    let poll_ms = compute_capture_poll_ms(
        stream.actual_fragsize_bytes,
        stream.frame_bytes,
        stream.stream_format.sample_rate(),
    );

    shared.publish_init_ok(stream.stream_format, PalActiveBackend::PulseSocket);

    let mut session = PulseCaptureSession {
        sock,
        stream,
        drive_mode: config.linux_drive_mode(),
        poll_ms,
        sink,
        framer,
        rx_scratch: vec![0u8; RX_SCRATCH_BYTES],
        decode_scratch: vec![f32::from_bits(0); DECODE_SCRATCH_SAMPLES.max(ch)],
        corked: false,
    };
    session.run_loop(shared);
}
