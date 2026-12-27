use alloc::vec;
use alloc::vec::Vec;

use crate::backend::{PalError, PalHardwareConfig, PalSampleFormat, PalStreamFormat};
use crate::device::PalDeviceDirection;
use crate::linux_pulse_devices::resolve_pulse_target_name;
use crate::linux_sys::{
    COOKIE_LEN, EAGAIN, EINTR, EWOULDBLOCK, FdGuard, HANDSHAKE_TIMEOUT_MS, POLLIN, POLLOUT, PollFd,
    last_errno, now_monotonic_ms, poll_fds,
};

pub const PSTREAM_HEADER_BYTES: usize = 20;
pub const CHANNEL_CONTROL: u32 = 0xFFFF_FFFF;
pub const MAX_CONTROL_PAYLOAD_BYTES: usize = 262_144;
pub(crate) const PROTOCOL_VERSION_TARGET: u32 = 16;
pub(crate) const PROTOCOL_VERSION_MIN: u32 = 13;
pub(crate) const PROTOCOL_VERSION_MASK: u32 = 0x0000_FFFF;
pub(crate) const PA_VOLUME_NORM: u32 = 0x0001_0000;
pub(crate) const PA_INVALID_INDEX: u32 = 0xFFFF_FFFF;

pub(crate) const OP_ERROR: u32 = 0;
pub(crate) const OP_REPLY: u32 = 2;
const OP_CREATE_PLAYBACK_STREAM: u32 = 3;
const OP_DELETE_PLAYBACK_STREAM: u32 = 4;
pub(crate) const OP_AUTH: u32 = 8;
pub(crate) const OP_SET_CLIENT_NAME: u32 = 9;
pub(crate) const OP_GET_SERVER_INFO: u32 = 20;
const OP_CORK_PLAYBACK_STREAM: u32 = 41;
pub const OP_REQUEST: u32 = 61;
pub const OP_PLAYBACK_STREAM_KILLED: u32 = 64;

const TAG_BOOL_TRUE: u8 = b'1';
const TAG_BOOL_FALSE: u8 = b'0';
const TAG_STRING: u8 = b't';
const TAG_STRING_NULL: u8 = b'N';
const TAG_U32: u8 = b'L';
const TAG_U8: u8 = b'B';
const TAG_SAMPLE_SPEC: u8 = b'a';
const TAG_ARBITRARY: u8 = b'x';
const TAG_CHANNEL_MAP: u8 = b'm';
const TAG_CVOLUME: u8 = b'v';
const TAG_PROPLIST: u8 = b'P';

const PA_SAMPLE_S16LE: u8 = 3;
const PA_SAMPLE_FLOAT32LE: u8 = 5;
const PA_SAMPLE_S32LE: u8 = 7;
const PA_SAMPLE_S24LE: u8 = 9;
pub(crate) const MAX_PULSE_CHANNELS: u8 = 32;

/// PulseAudio ネイティブプロトコルのサンプルエンコーディング種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PulseSampleEncoding {
    Float32Le,
    S16Le,
    S24Le,
    S32Le,
}

impl PulseSampleEncoding {
    /// 1 サンプルあたりのバイト数を返します。
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::Float32Le => 4,
            Self::S16Le => 2,
            Self::S24Le => 3,
            Self::S32Le => 4,
        }
    }

    /// ワイヤプロトコルの形式コードを返します。
    pub const fn wire_code(self) -> u8 {
        match self {
            Self::Float32Le => PA_SAMPLE_FLOAT32LE,
            Self::S16Le => PA_SAMPLE_S16LE,
            Self::S24Le => PA_SAMPLE_S24LE,
            Self::S32Le => PA_SAMPLE_S32LE,
        }
    }

    /// ワイヤ形式コードからエンコーディングを復元します。
    pub const fn from_wire_code(code: u8) -> Option<Self> {
        match code {
            PA_SAMPLE_FLOAT32LE => Some(Self::Float32Le),
            PA_SAMPLE_S16LE => Some(Self::S16Le),
            PA_SAMPLE_S24LE => Some(Self::S24Le),
            PA_SAMPLE_S32LE => Some(Self::S32Le),
            _ => None,
        }
    }

    /// 対応する `PalSampleFormat` を返します。
    pub const fn to_pal_sample_format(self) -> PalSampleFormat {
        match self {
            Self::Float32Le => PalSampleFormat::F32,
            Self::S16Le => PalSampleFormat::I16,
            Self::S24Le => PalSampleFormat::I24,
            Self::S32Le => PalSampleFormat::I32,
        }
    }
}

/// ハンドシェイク完了後に確定した再生ストリーム情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NegotiatedPulseStream {
    pub stream_index: u32,
    pub stream_format: PalStreamFormat,
    pub encoding: PulseSampleEncoding,
    pub frame_bytes: usize,
    pub requested_bytes: usize,
    pub actual_tlength_bytes: u32,
    pub next_tag_id: u32,
}

/// `pstream` の 20 バイトヘッダをバッファへ書き込みます。
pub fn write_pstream_header(dst: &mut [u8], length: u32, channel: u32) -> bool {
    let Some(hdr) = dst.get_mut(..PSTREAM_HEADER_BYTES) else {
        return false;
    };
    let Some(s0) = hdr.get_mut(0..4) else {
        return false;
    };
    s0.copy_from_slice(&length.to_be_bytes());
    let Some(s1) = hdr.get_mut(4..8) else {
        return false;
    };
    s1.copy_from_slice(&channel.to_be_bytes());
    let Some(s2) = hdr.get_mut(8..20) else {
        return false;
    };
    for b in s2.iter_mut() {
        *b = 0;
    }
    true
}

pub fn read_u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    let arr = <[u8; 4]>::try_from(slice).ok()?;
    Some(u32::from_be_bytes(arr))
}

pub(crate) struct TagWriter {
    buf: Vec<u8>,
}

impl TagWriter {
    pub(crate) fn create_packet(opcode: u32, tag_id: u32) -> Self {
        let mut buf = Vec::with_capacity(256);
        buf.resize(PSTREAM_HEADER_BYTES, 0);
        let mut writer = Self { buf };
        writer.put_u32(opcode);
        writer.put_u32(tag_id);
        writer
    }

    pub(crate) fn put_u32(&mut self, value: u32) {
        self.buf.push(TAG_U32);
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub(crate) fn put_u8(&mut self, value: u8) {
        self.buf.push(TAG_U8);
        self.buf.push(value);
    }

    pub(crate) fn put_bool(&mut self, value: bool) {
        self.buf
            .push(if value { TAG_BOOL_TRUE } else { TAG_BOOL_FALSE });
    }

    pub(crate) fn put_string(&mut self, text: &str) {
        self.buf.push(TAG_STRING);
        self.buf.extend_from_slice(text.as_bytes());
        self.buf.push(0);
    }

    pub(crate) fn put_string_null(&mut self) {
        self.buf.push(TAG_STRING_NULL);
    }

    pub(crate) fn put_arbitrary(&mut self, bytes: &[u8]) {
        self.buf.push(TAG_ARBITRARY);
        self.buf
            .extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        self.buf.extend_from_slice(bytes);
    }

    pub(crate) fn put_sample_spec(&mut self, format: u8, channels: u8, rate: u32) {
        self.buf.push(TAG_SAMPLE_SPEC);
        self.buf.push(format);
        self.buf.push(channels);
        self.buf.extend_from_slice(&rate.to_be_bytes());
    }

    pub(crate) fn put_channel_map(&mut self, channels: u8) {
        self.buf.push(TAG_CHANNEL_MAP);
        self.buf.push(channels);
        let std_map: Option<&[u8]> = match channels {
            1 => Some(&[0]),
            2 => Some(&[1, 2]),
            3 => Some(&[1, 2, 3]),
            4 => Some(&[1, 2, 5, 6]),
            5 => Some(&[1, 2, 3, 5, 6]),
            6 => Some(&[1, 2, 3, 7, 5, 6]),
            7 => Some(&[1, 2, 3, 7, 4, 10, 11]),
            8 => Some(&[1, 2, 3, 7, 5, 6, 10, 11]),
            _ => None,
        };
        if let Some(positions) = std_map {
            self.buf.extend_from_slice(positions);
        } else {
            let mut idx = 0u8;
            while idx < channels {
                self.buf.push(12u8.saturating_add(idx));
                idx = idx.saturating_add(1);
            }
        }
    }

    pub(crate) fn put_cvolume(&mut self, channels: u8, volume: u32) {
        self.buf.push(TAG_CVOLUME);
        self.buf.push(channels);
        let mut idx = 0u8;
        while idx < channels {
            self.buf.extend_from_slice(&volume.to_be_bytes());
            idx = idx.saturating_add(1);
        }
    }

    pub(crate) fn put_proplist_single(&mut self, key: &str, value: &str) {
        self.buf.push(TAG_PROPLIST);
        self.put_string(key);
        let val_len = value.len().saturating_add(1) as u32;
        self.put_u32(val_len);
        self.buf.push(TAG_ARBITRARY);
        self.buf.extend_from_slice(&val_len.to_be_bytes());
        self.buf.extend_from_slice(value.as_bytes());
        self.buf.push(0);
        self.buf.push(TAG_STRING_NULL);
    }

    pub(crate) fn finish(mut self) -> Result<Vec<u8>, PalError> {
        let payload_len = self
            .buf
            .len()
            .checked_sub(PSTREAM_HEADER_BYTES)
            .ok_or(PalError::DeviceUnavailable)?;
        let len_u32 = u32::try_from(payload_len).map_err(|_| PalError::QuotaExceeded)?;
        if !write_pstream_header(&mut self.buf, len_u32, CHANNEL_CONTROL) {
            return Err(PalError::DeviceUnavailable);
        }
        Ok(self.buf)
    }
}

pub struct TagReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> TagReader<'a> {
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read_byte(&mut self) -> Option<u8> {
        let byte = *self.data.get(self.pos)?;
        self.pos = self.pos.saturating_add(1);
        Some(byte)
    }

    pub fn read_u32(&mut self) -> Option<u32> {
        if self.read_byte()? != TAG_U32 {
            return None;
        }
        let val = read_u32_be(self.data, self.pos)?;
        self.pos = self.pos.saturating_add(4);
        Some(val)
    }

    pub(crate) fn read_optional_string(&mut self) -> Option<Option<&'a str>> {
        match self.read_byte()? {
            TAG_STRING_NULL => Some(None),
            TAG_STRING => {
                let start = self.pos;
                while let Some(&b) = self.data.get(self.pos) {
                    if b == 0 {
                        let raw = self.data.get(start..self.pos)?;
                        let text = core::str::from_utf8(raw).ok()?;
                        self.pos = self.pos.saturating_add(1);
                        return Some(Some(text));
                    }
                    self.pos = self.pos.saturating_add(1);
                }
                None
            }
            _ => None,
        }
    }

    pub(crate) fn skip_string_or_null(&mut self) -> Option<()> {
        match self.read_byte()? {
            TAG_STRING_NULL => Some(()),
            TAG_STRING => {
                while let Some(&b) = self.data.get(self.pos) {
                    self.pos = self.pos.saturating_add(1);
                    if b == 0 {
                        return Some(());
                    }
                }
                None
            }
            _ => None,
        }
    }

    pub(crate) fn read_sample_spec(&mut self) -> Option<(u8, u8, u32)> {
        if self.read_byte()? != TAG_SAMPLE_SPEC {
            return None;
        }
        let format = self.read_byte()?;
        let channels = self.read_byte()?;
        let rate = read_u32_be(self.data, self.pos)?;
        self.pos = self.pos.saturating_add(4);
        Some((format, channels, rate))
    }
}

/// 制御フレーム `OpCorkPlaybackStream` の 20B ヘッダ付き固定長バッファを構築します。
pub fn build_cork_frame(tag_id: u32, stream_index: u32, cork: bool) -> [u8; 36] {
    let mut out = [0u8; 36];
    let _ = write_pstream_header(&mut out, 16, CHANNEL_CONTROL);
    if let Some(s) = out.get_mut(20..21) {
        s.copy_from_slice(&[TAG_U32]);
    }
    if let Some(s) = out.get_mut(21..25) {
        s.copy_from_slice(&OP_CORK_PLAYBACK_STREAM.to_be_bytes());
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

/// 制御フレーム `OpDeletePlaybackStream` の 20B ヘッダ付き固定長バッファを構築します。
pub fn build_delete_stream_frame(tag_id: u32, stream_index: u32) -> [u8; 35] {
    let mut out = [0u8; 35];
    let _ = write_pstream_header(&mut out, 15, CHANNEL_CONTROL);
    if let Some(s) = out.get_mut(20..21) {
        s.copy_from_slice(&[TAG_U32]);
    }
    if let Some(s) = out.get_mut(21..25) {
        s.copy_from_slice(&OP_DELETE_PLAYBACK_STREAM.to_be_bytes());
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

fn remaining_timeout_ms(deadline_ms: u64) -> Result<i32, PalError> {
    let now = now_monotonic_ms();
    if now >= deadline_ms {
        return Err(PalError::DeviceUnavailable);
    }
    let rem = deadline_ms.saturating_sub(now);
    Ok(rem.min(i32::MAX as u64) as i32)
}

fn wait_fd_event(sock: &FdGuard, events: i16, deadline_ms: u64) -> Result<(), PalError> {
    loop {
        let timeout_ms = remaining_timeout_ms(deadline_ms)?;
        let mut pfd = [PollFd {
            fd: sock.raw(),
            events,
            revents: 0,
        }];
        let rc = poll_fds(&mut pfd, timeout_ms);
        if rc < 0 {
            if last_errno() == EINTR {
                continue;
            }
            return Err(PalError::DeviceUnavailable);
        }
        if rc == 0 {
            return Err(PalError::DeviceUnavailable);
        }
        return Ok(());
    }
}

pub(crate) fn send_all_deadline(
    sock: &FdGuard,
    data: &[u8],
    deadline_ms: u64,
    with_cred: bool,
) -> Result<(), PalError> {
    let mut offset = 0usize;
    let mut first = with_cred;
    while offset < data.len() {
        let Some(rest) = data.get(offset..) else {
            return Err(PalError::DeviceUnavailable);
        };
        let n = if first {
            first = false;
            sock.send_with_credentials_once(rest)
        } else {
            wait_fd_event(sock, POLLOUT, deadline_ms)?;
            sock.send_nonblocking(rest)
        };
        if n < 0 {
            let err = last_errno();
            if err == EINTR {
                continue;
            }
            if err == EAGAIN || err == EWOULDBLOCK {
                wait_fd_event(sock, POLLOUT, deadline_ms)?;
                continue;
            }
            return Err(PalError::DeviceUnavailable);
        }
        if n == 0 {
            return Err(PalError::DeviceUnavailable);
        }
        offset = offset.saturating_add(n as usize);
    }
    Ok(())
}

pub(crate) fn recv_exact_deadline(
    sock: &FdGuard,
    dst: &mut [u8],
    deadline_ms: u64,
) -> Result<(), PalError> {
    let mut offset = 0usize;
    while offset < dst.len() {
        let Some(rest) = dst.get_mut(offset..) else {
            return Err(PalError::DeviceUnavailable);
        };
        let n = sock.recv_nonblocking(rest);
        if n < 0 {
            let err = last_errno();
            if err == EINTR {
                continue;
            }
            if err == EAGAIN || err == EWOULDBLOCK {
                wait_fd_event(sock, POLLIN, deadline_ms)?;
                continue;
            }
            return Err(PalError::DeviceUnavailable);
        }
        if n == 0 {
            return Err(PalError::DeviceUnavailable);
        }
        offset = offset.saturating_add(n as usize);
    }
    Ok(())
}

pub(crate) fn recv_reply_for_tag(
    sock: &FdGuard,
    expected_tag: u32,
    deadline_ms: u64,
) -> Result<Option<Vec<u8>>, PalError> {
    loop {
        let mut hdr = [0u8; PSTREAM_HEADER_BYTES];
        recv_exact_deadline(sock, &mut hdr, deadline_ms)?;
        let len_u32 = read_u32_be(&hdr, 0).ok_or(PalError::DeviceUnavailable)?;
        let channel = read_u32_be(&hdr, 4).ok_or(PalError::DeviceUnavailable)?;
        let payload_len = len_u32 as usize;
        if payload_len > MAX_CONTROL_PAYLOAD_BYTES {
            return Err(PalError::DeviceUnavailable);
        }
        let mut payload = vec![0u8; payload_len];
        recv_exact_deadline(sock, &mut payload, deadline_ms)?;
        if channel != CHANNEL_CONTROL {
            continue;
        }
        let mut reader = TagReader::new(&payload);
        let Some(opcode) = reader.read_u32() else {
            continue;
        };
        let Some(tag_id) = reader.read_u32() else {
            continue;
        };
        if tag_id != expected_tag {
            continue;
        }
        if opcode == OP_ERROR {
            return Ok(None);
        }
        if opcode == OP_REPLY {
            let body = payload
                .get(reader.pos..)
                .map(|s| s.to_vec())
                .unwrap_or_default();
            return Ok(Some(body));
        }
    }
}

fn build_create_stream_packet(
    tag_id: u32,
    negotiated_ver: u32,
    encoding: PulseSampleEncoding,
    channels: u8,
    rate: u32,
    buffer_frames: usize,
    sink_name: Option<&str>,
) -> Result<Vec<u8>, PalError> {
    let frame_bytes = (channels as usize)
        .checked_mul(encoding.bytes_per_sample())
        .ok_or(PalError::QuotaExceeded)?;
    let min_20ms_frames = ((rate as usize).saturating_mul(20)).div_ceil(1_000).max(1);
    let tlength_frames = buffer_frames.max(min_20ms_frames);
    let tlength = u32::try_from(tlength_frames.saturating_mul(frame_bytes))
        .unwrap_or(u32::MAX / 2)
        .max(frame_bytes as u32);
    let maxlength = tlength.saturating_mul(2);
    let minreq_frames = (tlength_frames / 4).max(1);
    let minreq = u32::try_from(minreq_frames.saturating_mul(frame_bytes))
        .unwrap_or(frame_bytes as u32)
        .max(frame_bytes as u32);

    let mut w = TagWriter::create_packet(OP_CREATE_PLAYBACK_STREAM, tag_id);
    w.put_sample_spec(encoding.wire_code(), channels, rate);
    w.put_channel_map(channels);
    w.put_u32(PA_INVALID_INDEX);
    match sink_name {
        Some(name) => w.put_string(name),
        None => w.put_string_null(),
    }
    w.put_u32(maxlength);
    w.put_bool(false);
    w.put_u32(tlength);
    w.put_u32(0);
    w.put_u32(minreq);
    w.put_u32(0);
    w.put_cvolume(channels, PA_VOLUME_NORM);
    w.put_bool(false);
    w.put_bool(false);
    w.put_bool(false);
    w.put_bool(false);
    w.put_bool(false);
    w.put_bool(false);
    w.put_bool(false);
    w.put_bool(false);
    w.put_bool(true);
    w.put_proplist_single("media.name", "dotrs-audio playback");
    if negotiated_ver >= 14 {
        w.put_bool(false);
        w.put_bool(true);
    }
    if negotiated_ver >= 15 {
        w.put_bool(false);
        w.put_bool(false);
        w.put_bool(false);
    }
    w.finish()
}

/// 認証・クライアント名設定・サーバ既定形式照会・再生ストリーム作成を一括実行します。
pub fn negotiate_playback_stream(
    sock: &FdGuard,
    cookie: &[u8; COOKIE_LEN],
    config: &PalHardwareConfig,
) -> Result<NegotiatedPulseStream, PalError> {
    sock.set_nonblocking(true)?;
    let deadline_ms = now_monotonic_ms().saturating_add(HANDSHAKE_TIMEOUT_MS);
    let mut tag_id = 1u32;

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
    if negotiated_ver < PROTOCOL_VERSION_MIN {
        return Err(PalError::UnsupportedFormat);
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
    let mut req_rate = config.format().sample_rate();
    let mut req_channels = config
        .format()
        .channels()
        .min(u16::from(MAX_PULSE_CHANNELS)) as u8;
    if let Some(info_reply) = recv_reply_for_tag(sock, tag_id, deadline_ms)? {
        let mut ir = TagReader::new(&info_reply);
        if ir.skip_string_or_null().is_some()
            && ir.skip_string_or_null().is_some()
            && ir.skip_string_or_null().is_some()
            && ir.skip_string_or_null().is_some()
            && let Some((_fmt, srv_ch, srv_rate)) = ir.read_sample_spec()
            && srv_rate > 0
            && srv_rate <= config.max_sample_rate()
            && srv_ch > 0
            && srv_ch <= MAX_PULSE_CHANNELS
            && u16::from(srv_ch) <= config.max_channels()
        {
            req_rate = srv_rate;
            req_channels = srv_ch;
        }
    }
    tag_id = tag_id.saturating_add(1);

    let resolved_sink = resolve_pulse_target_name(
        sock,
        cookie,
        config.device_selector(),
        PalDeviceDirection::Output,
    )?;
    let sink_name_ref = resolved_sink.as_ref().map(|(raw, _)| raw.as_str());

    let candidates = [PulseSampleEncoding::Float32Le, PulseSampleEncoding::S16Le];
    let mut reply_opt: Option<Vec<u8>> = None;
    for &enc in &candidates {
        let pkt = build_create_stream_packet(
            tag_id,
            negotiated_ver,
            enc,
            req_channels,
            req_rate,
            config.buffer_frames(),
            sink_name_ref,
        )?;
        send_all_deadline(sock, &pkt, deadline_ms, false)?;
        let resp = recv_reply_for_tag(sock, tag_id, deadline_ms)?;
        tag_id = tag_id.saturating_add(1);
        if resp.is_some() {
            reply_opt = resp;
            break;
        }
    }
    let Some(stream_reply) = reply_opt else {
        return Err(PalError::UnsupportedFormat);
    };

    let mut sr = TagReader::new(&stream_reply);
    let stream_index = sr.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let _sink_input_index = sr.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let missing = sr.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let _actual_maxlength = sr.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let actual_tlength = sr.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let _actual_prebuf = sr.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let _actual_minreq = sr.read_u32().ok_or(PalError::DeviceUnavailable)?;
    let (actual_fmt_code, actual_channels, actual_rate) =
        sr.read_sample_spec().ok_or(PalError::DeviceUnavailable)?;

    if actual_rate == 0 || actual_channels == 0 {
        return Err(PalError::InvalidConfig);
    }
    if actual_rate > config.max_sample_rate() || u16::from(actual_channels) > config.max_channels()
    {
        return Err(PalError::QuotaExceeded);
    }
    let encoding =
        PulseSampleEncoding::from_wire_code(actual_fmt_code).ok_or(PalError::UnsupportedFormat)?;
    let frame_bytes = (actual_channels as usize)
        .checked_mul(encoding.bytes_per_sample())
        .ok_or(PalError::QuotaExceeded)?;
    if frame_bytes == 0 {
        return Err(PalError::InvalidConfig);
    }
    let requested_bytes = if missing == PA_INVALID_INDEX {
        0
    } else {
        missing as usize
    };

    Ok(NegotiatedPulseStream {
        stream_index,
        stream_format: PalStreamFormat::new(
            actual_rate,
            u16::from(actual_channels),
            encoding.to_pal_sample_format(),
        ),
        encoding,
        frame_bytes,
        requested_bytes,
        actual_tlength_bytes: actual_tlength,
        next_tag_id: tag_id,
    })
}
