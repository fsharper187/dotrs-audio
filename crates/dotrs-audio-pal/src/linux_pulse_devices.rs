use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::backend::{PalActiveBackend, PalError};
use crate::device::{PalDeviceDirection, PalDeviceInfo, PalDeviceSelector};
use crate::linux_pulse_connect::{connect_pulse_unix_socket, load_pulse_cookie};
use crate::linux_pulse_proto::{
    MAX_PULSE_CHANNELS, OP_AUTH, OP_GET_SERVER_INFO, OP_SET_CLIENT_NAME, PROTOCOL_VERSION_MASK,
    PROTOCOL_VERSION_MIN, PROTOCOL_VERSION_TARGET, TagReader, TagWriter, read_u32_be,
    recv_reply_for_tag, send_all_deadline,
};
use crate::linux_sys::{COOKIE_LEN, FdGuard, HANDSHAKE_TIMEOUT_MS, now_monotonic_ms};

pub(crate) const OP_GET_SINK_INFO_LIST: u32 = 22;
pub(crate) const OP_GET_SOURCE_INFO_LIST: u32 = 24;

const TAG_BOOL_TRUE: u8 = b'1';
const TAG_BOOL_FALSE: u8 = b'0';
const TAG_STRING: u8 = b't';
const TAG_STRING_NULL: u8 = b'N';
const TAG_U32: u8 = b'L';
const TAG_U8: u8 = b'B';
const TAG_U64: u8 = b'R';
const TAG_S64: u8 = b'r';
const TAG_SAMPLE_SPEC: u8 = b'a';
const TAG_ARBITRARY: u8 = b'x';
const TAG_CHANNEL_MAP: u8 = b'm';
const TAG_CVOLUME: u8 = b'v';
const TAG_VOLUME: u8 = b'V';
const TAG_USEC: u8 = b'U';
const TAG_TIMEVAL: u8 = b'T';
const TAG_PROPLIST: u8 = b'P';
const TAG_FORMAT_INFO: u8 = b'f';

/// パケット本体を自己記述タグ型に基づいて境界安全に読み進めるリーダです。
struct FlexReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> FlexReader<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn read_u8(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos = self.pos.saturating_add(1);
        Some(b)
    }

    fn read_u32_raw(&mut self) -> Option<u32> {
        let val = read_u32_be(self.data, self.pos)?;
        self.pos = self.pos.saturating_add(4);
        Some(val)
    }

    fn read_u32(&mut self) -> Option<u32> {
        if self.read_u8()? != TAG_U32 {
            return None;
        }
        self.read_u32_raw()
    }

    fn read_optional_string(&mut self) -> Option<Option<&'a str>> {
        match self.read_u8()? {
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

    fn read_sample_spec(&mut self) -> Option<(u8, u8, u32)> {
        if self.read_u8()? != TAG_SAMPLE_SPEC {
            return None;
        }
        let fmt = self.read_u8()?;
        let ch = self.read_u8()?;
        let rate = self.read_u32_raw()?;
        Some((fmt, ch, rate))
    }

    fn skip_n(&mut self, n: usize) -> Option<()> {
        let next = self.pos.checked_add(n)?;
        if next > self.data.len() {
            return None;
        }
        self.pos = next;
        Some(())
    }

    /// 任意 1 タグを安全に読み飛ばします（成功時は必ず `pos` が単調増加）。
    fn skip_one_tag(&mut self, depth: u8) -> Option<()> {
        if depth > 8 {
            return None;
        }
        let tag = self.read_u8()?;
        match tag {
            TAG_BOOL_TRUE | TAG_BOOL_FALSE | TAG_STRING_NULL => Some(()),
            TAG_U8 => self.skip_n(1),
            TAG_U32 | TAG_VOLUME => self.skip_n(4),
            TAG_U64 | TAG_S64 | TAG_USEC | TAG_TIMEVAL => self.skip_n(8),
            TAG_SAMPLE_SPEC => self.skip_n(6),
            TAG_STRING => {
                while let Some(&b) = self.data.get(self.pos) {
                    self.pos = self.pos.saturating_add(1);
                    if b == 0 {
                        return Some(());
                    }
                }
                None
            }
            TAG_CHANNEL_MAP => {
                let count = self.read_u8()? as usize;
                self.skip_n(count)
            }
            TAG_CVOLUME => {
                let count = self.read_u8()? as usize;
                self.skip_n(count.checked_mul(4)?)
            }
            TAG_ARBITRARY => {
                let len = self.read_u32_raw()? as usize;
                self.skip_n(len)
            }
            TAG_PROPLIST => {
                let mut entries = 0usize;
                while entries < 512 {
                    match self.peek()? {
                        TAG_STRING_NULL => {
                            let _ = self.read_u8()?;
                            return Some(());
                        }
                        TAG_STRING => {
                            let _ = self.read_optional_string()?;
                            let _ = self.read_u32()?;
                            if self.read_u8()? != TAG_ARBITRARY {
                                return None;
                            }
                            let vlen = self.read_u32_raw()? as usize;
                            self.skip_n(vlen)?;
                        }
                        _ => return None,
                    }
                    entries = entries.saturating_add(1);
                }
                None
            }
            TAG_FORMAT_INFO => {
                let _ = self.read_u8()?; // encoding
                self.skip_one_tag(depth.saturating_add(1)) // proplist
            }
            _ => None,
        }
    }
}

/// Sink/Source の単一エントリ先頭（`index`, `name`, `description`, `sample_spec`）をパースし、
/// 残余フィールドを安全に読み飛ばして次エントリ境界へ進めます。
pub(crate) fn parse_sink_or_source_info_list(
    payload: &[u8],
    direction: PalDeviceDirection,
    default_name: Option<&str>,
    negotiated_ver: u32,
) -> Vec<PalDeviceInfo> {
    let mut out = Vec::new();
    let mut r = FlexReader::new(payload);
    let mut guard_count = 0usize;

    while r.remaining() > 0 && guard_count < 256 {
        guard_count = guard_count.saturating_add(1);
        let start_pos = r.pos;
        let Some(_index) = r.read_u32() else {
            break;
        };
        let Some(Some(raw_name)) = r.read_optional_string() else {
            break;
        };
        let description = match r.read_optional_string() {
            Some(Some(d)) if !d.is_empty() => d,
            Some(_) => raw_name,
            None => break,
        };
        let Some((_fmt, ch, rate)) = r.read_sample_spec() else {
            break;
        };
        let is_default = default_name == Some(raw_name);
        let mut id = String::with_capacity(raw_name.len().saturating_add(6));
        id.push_str("pulse:");
        id.push_str(raw_name);

        let pref_rate = if rate > 0 && rate <= 384_000 {
            Some(rate)
        } else {
            None
        };
        let pref_ch = if ch > 0 && ch <= MAX_PULSE_CHANNELS {
            Some(u16::from(ch))
        } else {
            None
        };

        out.push(PalDeviceInfo {
            id,
            name: String::from(description),
            direction,
            backend: PalActiveBackend::PulseSocket,
            is_default,
            preferred_sample_rate: pref_rate,
            preferred_channels: pref_ch,
            supports_exclusive: false,
        });

        // channel_map から始まる既知の後続フィールドをスキップする。
        // 境界が合わないサーバー実装でも次エントリの `[L idx][t name][t desc][a spec]` まで安全に回復する。
        let fixed_after = match direction {
            PalDeviceDirection::Output => {
                // map, module, vol, mute, monitor_idx, monitor_name, latency, driver, flags, [proplist, req_latency], [base_vol, state, n_vol_steps, card, n_ports, ports..., active_port]
                if negotiated_ver >= 16 {
                    // まず最低限の固定部をスキップしつつ、次エントリの明示境界を探す
                    9usize
                } else {
                    9usize
                }
            }
            PalDeviceDirection::Capture => 9usize,
        };
        let mut ok = true;
        for _ in 0..fixed_after {
            if r.skip_one_tag(0).is_none() {
                ok = false;
                break;
            }
        }
        if !ok {
            break;
        }
        // `flags` の後ろにある任意フィールド群を、`n_ports` と次のエントリ境界を見分けながらスキップする
        if !skip_tail_until_next_entry(&mut r) {
            break;
        }
        if r.pos <= start_pos {
            break;
        }
    }
    out
}

fn looks_like_entry_header(data: &[u8], pos: usize) -> bool {
    let mut probe = FlexReader::new(data.get(pos..).unwrap_or(&[]));
    let Some(idx) = probe.read_u32() else {
        return false;
    };
    if idx == 0xFFFF_FFFF {
        return false;
    }
    let Some(Some(name)) = probe.read_optional_string() else {
        return false;
    };
    if name.is_empty() || !name.is_ascii() {
        return false;
    }
    if probe.read_optional_string().is_none() {
        return false;
    }
    let Some((fmt, ch, rate)) = probe.read_sample_spec() else {
        return false;
    };
    fmt <= 16 && ch > 0 && ch <= MAX_PULSE_CHANNELS && (8_000..=384_000).contains(&rate)
}

fn skip_tail_until_next_entry(r: &mut FlexReader<'_>) -> bool {
    // エントリ末尾の可変フィールドを 1 タグずつ読み飛ばし、次エントリ先頭に到達したら停止する
    let mut steps = 0usize;
    while r.remaining() > 0 && steps < 128 {
        if steps >= 1 && looks_like_entry_header(r.data, r.pos) {
            return true;
        }
        let prev = r.pos;
        if r.skip_one_tag(0).is_none() || r.pos <= prev {
            return false;
        }
        steps = steps.saturating_add(1);
    }
    true
}

fn parse_server_defaults(reply: &[u8]) -> (Option<String>, Option<String>) {
    let mut r = TagReader::new(reply);
    if r.skip_string_or_null().is_none()
        || r.skip_string_or_null().is_none()
        || r.skip_string_or_null().is_none()
        || r.skip_string_or_null().is_none()
        || r.read_sample_spec().is_none()
    {
        return (None, None);
    }
    let default_sink = match r.read_optional_string() {
        Some(Some(s)) if !s.is_empty() => Some(String::from(s)),
        _ => None,
    };
    let default_source = match r.read_optional_string() {
        Some(Some(s)) if !s.is_empty() => Some(String::from(s)),
        _ => None,
    };
    (default_sink, default_source)
}

/// 接続済み PulseAudio ソケット上で認証・一覧取得を実行します。
pub(crate) fn query_pulse_devices_on_socket(
    sock: &FdGuard,
    cookie: &[u8; COOKIE_LEN],
    direction: PalDeviceDirection,
) -> Result<Vec<PalDeviceInfo>, PalError> {
    sock.set_nonblocking(true)?;
    let deadline_ms = now_monotonic_ms().saturating_add(HANDSHAKE_TIMEOUT_MS);
    let mut tag_id = 1u32;

    let mut auth_w = TagWriter::create_packet(OP_AUTH, tag_id);
    auth_w.put_u32(PROTOCOL_VERSION_TARGET);
    auth_w.put_arbitrary(cookie);
    send_all_deadline(sock, &auth_w.finish()?, deadline_ms, true)?;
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
    name_w.put_proplist_single("application.name", "dotrs-audio-enum");
    send_all_deadline(sock, &name_w.finish()?, deadline_ms, false)?;
    let _ = recv_reply_for_tag(sock, tag_id, deadline_ms)?;
    tag_id = tag_id.saturating_add(1);

    let info_pkt = TagWriter::create_packet(OP_GET_SERVER_INFO, tag_id).finish()?;
    send_all_deadline(sock, &info_pkt, deadline_ms, false)?;
    let (default_sink, default_source) = match recv_reply_for_tag(sock, tag_id, deadline_ms)? {
        Some(body) => parse_server_defaults(&body),
        None => (None, None),
    };
    tag_id = tag_id.saturating_add(1);

    let (opcode, default_name) = match direction {
        PalDeviceDirection::Output => (OP_GET_SINK_INFO_LIST, default_sink.as_deref()),
        PalDeviceDirection::Capture => (OP_GET_SOURCE_INFO_LIST, default_source.as_deref()),
    };
    let list_pkt = TagWriter::create_packet(opcode, tag_id).finish()?;
    send_all_deadline(sock, &list_pkt, deadline_ms, false)?;
    let Some(list_reply) = recv_reply_for_tag(sock, tag_id, deadline_ms)? else {
        return Ok(Vec::new());
    };
    Ok(parse_sink_or_source_info_list(
        &list_reply,
        direction,
        default_name,
        negotiated_ver,
    ))
}

/// 実 PulseAudio / PipeWire ソケットから Sink / Source 一覧を列挙します（不在時は空ベクタ）。
pub fn enumerate_pulse_devices(direction: PalDeviceDirection) -> Vec<PalDeviceInfo> {
    let Ok(sock) = connect_pulse_unix_socket() else {
        return Vec::new();
    };
    let cookie = load_pulse_cookie();
    query_pulse_devices_on_socket(&sock, &cookie, direction).unwrap_or_default()
}

/// セレクタから PulseAudio の生 Sink 名（`"pulse:"` 除去後）を解決します。
pub(crate) fn resolve_pulse_target_name(
    sock: &FdGuard,
    cookie: &[u8; COOKIE_LEN],
    selector: &PalDeviceSelector,
    direction: PalDeviceDirection,
) -> Result<Option<(String, String)>, PalError> {
    match selector {
        PalDeviceSelector::SystemDefault => Ok(None),
        PalDeviceSelector::ById(id) => {
            let raw = id.strip_prefix("pulse:").unwrap_or(id.as_str());
            if raw.is_empty() {
                return Err(PalError::DeviceNotFound);
            }
            if id.starts_with("alsa:") {
                return Err(PalError::DeviceNotFound);
            }
            Ok(Some((String::from(raw), String::from(raw))))
        }
        PalDeviceSelector::ByNameSubstring(_) => {
            let list = query_pulse_devices_on_socket(sock, cookie, direction)?;
            for dev in list {
                if selector.matches_info(&dev) {
                    let raw = dev.id.strip_prefix("pulse:").unwrap_or(dev.id.as_str());
                    return Ok(Some((String::from(raw), dev.name)));
                }
            }
            Err(PalError::DeviceNotFound)
        }
    }
}

/// 既に `OP_AUTH` 済みのソケット上で Sink / Source 一覧からセレクタ一致項目を解決します。
pub(crate) fn query_pulse_list_authed(
    sock: &FdGuard,
    tag_id: &mut u32,
    negotiated_ver: u32,
    direction: PalDeviceDirection,
    default_name: Option<&str>,
    deadline_ms: u64,
) -> Result<Vec<PalDeviceInfo>, PalError> {
    let opcode = match direction {
        PalDeviceDirection::Output => OP_GET_SINK_INFO_LIST,
        PalDeviceDirection::Capture => OP_GET_SOURCE_INFO_LIST,
    };
    let pkt = TagWriter::create_packet(opcode, *tag_id).finish()?;
    send_all_deadline(sock, &pkt, deadline_ms, false)?;
    let resp = recv_reply_for_tag(sock, *tag_id, deadline_ms)?;
    *tag_id = tag_id.saturating_add(1);
    let Some(body) = resp else {
        return Ok(vec![]);
    };
    Ok(parse_sink_or_source_info_list(
        &body,
        direction,
        default_name,
        negotiated_ver,
    ))
}
