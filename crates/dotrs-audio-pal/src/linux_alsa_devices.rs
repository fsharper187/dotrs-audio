use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, c_int, c_void};

use crate::backend::PalActiveBackend;
use crate::device::{PalDeviceDirection, PalDeviceInfo};
use crate::linux_alsa_capture_dl::find_aloop_card_index;
use crate::linux_sys::{
    DlLibraryGuard, FdGuard, O_CLOEXEC, O_RDONLY, libc_free, open_path_raw, path_exists_raw,
};

type FnDeviceNameHint = unsafe extern "C" fn(c_int, *const c_char, *mut *mut *mut c_void) -> c_int;
type FnDeviceNameGetHint = unsafe extern "C" fn(*const c_void, *const c_char) -> *mut c_char;
type FnDeviceNameFreeHint = unsafe extern "C" fn(*mut *mut c_void) -> c_int;

unsafe fn load_sym<T: Copy>(lib: &DlLibraryGuard, name: &[u8]) -> Option<T> {
    let ptr = lib.symbol(name);
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { core::mem::transmute_copy::<*mut c_void, T>(&ptr) })
}

unsafe fn cstr_to_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let raw = ptr.cast::<u8>();
    let mut len = 0usize;
    while len < 1_024 {
        let byte = unsafe { *raw.add(len) };
        if byte == 0 {
            break;
        }
        len = len.saturating_add(1);
    }
    if len == 0 {
        return None;
    }
    let slice = unsafe { core::slice::from_raw_parts(raw, len) };
    let text = core::str::from_utf8(slice).ok()?;
    Some(String::from(text))
}

struct HintStrGuard(*mut c_char);

impl HintStrGuard {
    fn to_string(&self) -> Option<String> {
        unsafe { cstr_to_string(self.0.cast_const()) }
    }
}

impl Drop for HintStrGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                libc_free(self.0.cast::<c_void>());
            }
            self.0 = core::ptr::null_mut();
        }
    }
}

fn sanitize_alsa_desc(desc: Option<String>, fallback: &str) -> String {
    let Some(raw) = desc else {
        return String::from(fallback);
    };
    let first_line = raw.lines().next().unwrap_or(fallback).trim();
    if first_line.is_empty() {
        String::from(fallback)
    } else {
        String::from(first_line)
    }
}

fn enumerate_via_dlopen_hints(direction: PalDeviceDirection) -> Vec<PalDeviceInfo> {
    let Some(lib) = DlLibraryGuard::open_lazy(b"libasound.so.2\0") else {
        return Vec::new();
    };
    let (Some(get_hints), Some(get_hint), Some(free_hint)) = (unsafe {
        (
            load_sym::<FnDeviceNameHint>(&lib, b"snd_device_name_hint\0"),
            load_sym::<FnDeviceNameGetHint>(&lib, b"snd_device_name_get_hint\0"),
            load_sym::<FnDeviceNameFreeHint>(&lib, b"snd_device_name_free_hint\0"),
        )
    }) else {
        return Vec::new();
    };

    let mut hints: *mut *mut c_void = core::ptr::null_mut();
    let rc = unsafe { get_hints(-1, c"pcm".as_ptr(), &mut hints) };
    if rc < 0 || hints.is_null() {
        return Vec::new();
    }

    let aloop_card = find_aloop_card_index();
    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx < 256 {
        let entry = unsafe { *hints.add(idx) };
        if entry.is_null() {
            break;
        }
        idx = idx.saturating_add(1);

        let name_guard = HintStrGuard(unsafe { get_hint(entry, c"NAME".as_ptr()) });
        let desc_guard = HintStrGuard(unsafe { get_hint(entry, c"DESC".as_ptr()) });
        let ioid_guard = HintStrGuard(unsafe { get_hint(entry, c"IOID".as_ptr()) });

        let Some(pcm_name) = name_guard.to_string() else {
            continue;
        };
        if pcm_name == "null" {
            continue;
        }
        let ioid = ioid_guard.to_string();
        let dir_ok = match (direction, ioid.as_deref()) {
            (PalDeviceDirection::Output, None | Some("Output")) => true,
            (PalDeviceDirection::Capture, None | Some("Input")) => true,
            _ => false,
        };
        if !dir_ok {
            continue;
        }
        if let Some(card_num) = aloop_card
            && direction == PalDeviceDirection::Capture
        {
            let _ = card_num;
        }

        let is_default = pcm_name == "default";
        let mut id = String::with_capacity(pcm_name.len().saturating_add(5));
        id.push_str("alsa:");
        id.push_str(pcm_name.as_str());
        let display_name = sanitize_alsa_desc(desc_guard.to_string(), pcm_name.as_str());

        out.push(PalDeviceInfo {
            id,
            name: display_name,
            direction,
            backend: PalActiveBackend::AlsaLib,
            is_default,
            preferred_sample_rate: None,
            preferred_channels: None,
            supports_exclusive: false,
        });
    }

    unsafe {
        let _ = free_hint(hints);
    }
    out
}

fn format_pcm_node_access_path(card: u8, dev: u8, is_capture: bool, out: &mut [u8; 32]) -> usize {
    let prefix = b"/dev/snd/pcmC";
    let mut pos = 0usize;
    if let Some(dst) = out.get_mut(..prefix.len()) {
        dst.copy_from_slice(prefix);
        pos = prefix.len();
    }
    if card >= 10
        && let Some(slot) = out.get_mut(pos)
    {
        *slot = b'0'.saturating_add(card / 10);
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'0'.saturating_add(card % 10);
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'D';
        pos = pos.saturating_add(1);
    }
    if dev >= 10
        && let Some(slot) = out.get_mut(pos)
    {
        *slot = b'0'.saturating_add(dev / 10);
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'0'.saturating_add(dev % 10);
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = if is_capture { b'c' } else { b'p' };
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = 0;
        pos = pos.saturating_add(1);
    }
    pos
}

fn push_decimal_u8(mut val: u8, out: &mut String) {
    if val >= 10 {
        out.push((b'0'.saturating_add(val / 10)) as char);
        val %= 10;
    }
    out.push((b'0'.saturating_add(val)) as char);
}

fn enumerate_via_proc_and_dev_snd(direction: PalDeviceDirection) -> Vec<PalDeviceInfo> {
    let mut out = Vec::new();
    let is_capture = direction == PalDeviceDirection::Capture;
    let needle = if is_capture { "capture" } else { "playback" };

    // 1. /proc/asound/pcm の非ブロッキング解析（使用中デバイスをブロックさせない）
    if let Some(fd) = FdGuard::from_raw(open_path_raw(b"/proc/asound/pcm\0", O_RDONLY | O_CLOEXEC))
    {
        let mut buf = [0u8; 4_096];
        let n = fd.read_bytes(&mut buf);
        if n > 0
            && let Some(slice) = buf.get(..(n as usize))
            && let Ok(text) = core::str::from_utf8(slice)
        {
            for line in text.lines() {
                if !line.contains(needle) {
                    continue;
                }
                let mut parts = line.split(':');
                let Some(card_dev) = parts.next().map(str::trim) else {
                    continue;
                };
                let mut cd_it = card_dev.split('-');
                let (Some(c_str), Some(d_str)) = (cd_it.next(), cd_it.next()) else {
                    continue;
                };
                let (Ok(card), Ok(dev)) = (c_str.trim().parse::<u8>(), d_str.trim().parse::<u8>())
                else {
                    continue;
                };
                let raw_name = parts.next().map(str::trim).unwrap_or(card_dev);
                let mut id = String::from("alsa:hw:");
                push_decimal_u8(card, &mut id);
                id.push(',');
                push_decimal_u8(dev, &mut id);
                let is_default = out.is_empty();
                out.push(PalDeviceInfo {
                    id,
                    name: String::from(raw_name),
                    direction,
                    backend: PalActiveBackend::AlsaIoctl,
                    is_default,
                    preferred_sample_rate: None,
                    preferred_channels: None,
                    supports_exclusive: false,
                });
            }
        }
    }
    if !out.is_empty() {
        return out;
    }

    // 2. /proc/asound/pcm 不在時の /dev/snd/pcmC{0..15}D{0..15}{p|c} 存在確認（access F_OK のみ）
    let mut path_buf = [0u8; 32];
    let mut card = 0u8;
    while card < 16 {
        let mut dev = 0u8;
        while dev < 16 {
            let len = format_pcm_node_access_path(card, dev, is_capture, &mut path_buf);
            if let Some(c_path) = path_buf.get(..len)
                && path_exists_raw(c_path)
            {
                let mut id = String::from("alsa:hw:");
                push_decimal_u8(card, &mut id);
                id.push(',');
                push_decimal_u8(dev, &mut id);
                let mut name = String::from("ALSA PCM hw:");
                push_decimal_u8(card, &mut name);
                name.push(',');
                push_decimal_u8(dev, &mut name);
                let is_default = out.is_empty();
                out.push(PalDeviceInfo {
                    id,
                    name,
                    direction,
                    backend: PalActiveBackend::AlsaIoctl,
                    is_default,
                    preferred_sample_rate: None,
                    preferred_channels: None,
                    supports_exclusive: false,
                });
            }
            dev = dev.saturating_add(1);
        }
        card = card.saturating_add(1);
    }
    out
}

/// ALSA デバイス一覧を列挙します（第 1 経路 `dlopen` ヒント、第 2 経路 `/proc/asound/pcm` + `/dev/snd`）。
pub fn enumerate_alsa_devices(direction: PalDeviceDirection) -> Vec<PalDeviceInfo> {
    let hints = enumerate_via_dlopen_hints(direction);
    if !hints.is_empty() {
        return hints;
    }
    enumerate_via_proc_and_dev_snd(direction)
}

/// `alsa:hw:C,D` または `hw:C,D` 文字列から `(card, dev)` を解析します。
pub(crate) fn parse_alsa_hw_card_dev(raw: &str) -> Option<(u8, u8)> {
    let stripped = raw.strip_prefix("alsa:").unwrap_or(raw);
    let body = stripped
        .strip_prefix("hw:")
        .or_else(|| stripped.strip_prefix("plughw:"))?;
    let mut parts = body.split(',');
    let card = parts.next()?.trim().parse::<u8>().ok()?;
    let dev = parts.next()?.trim().parse::<u8>().ok()?;
    if card > 15 || dev > 15 {
        return None;
    }
    Some((card, dev))
}
