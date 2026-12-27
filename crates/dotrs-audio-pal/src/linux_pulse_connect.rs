use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_int, c_void};
use core::mem::size_of;

use crate::backend::PalError;
use crate::linux_sys::{
    AF_UNIX, COOKIE_LEN, EINTR, FdGuard, HANDSHAKE_TIMEOUT_MS, O_CLOEXEC, O_RDONLY, SOCK_CLOEXEC,
    SOCK_STREAM, SockAddrUn, connect_raw, geteuid_raw, last_errno, open_path_raw, read_env_string,
    socket_raw,
};

const MAX_UNIX_PATH_BYTES: usize = 107;

fn format_u32_decimal(mut val: u32, buf: &mut [u8; 16]) -> usize {
    if val == 0 {
        if let Some(slot) = buf.get_mut(0) {
            *slot = b'0';
            return 1;
        }
        return 0;
    }
    let mut rev = [0u8; 16];
    let mut count = 0usize;
    while val > 0 && count < rev.len() {
        if let Some(slot) = rev.get_mut(count) {
            *slot = b'0'.saturating_add((val % 10) as u8);
        }
        val /= 10;
        count = count.saturating_add(1);
    }
    let mut out_len = 0usize;
    let mut i = count;
    while i > 0 {
        i = i.saturating_sub(1);
        if let (Some(&ch), Some(dst)) = (rev.get(i), buf.get_mut(out_len)) {
            *dst = ch;
            out_len = out_len.saturating_add(1);
        }
    }
    out_len
}

fn join_unix_path(base: &str, suffix: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    let mut out = String::with_capacity(trimmed.len().saturating_add(suffix.len()));
    out.push_str(trimmed);
    out.push_str(suffix);
    out
}

fn parse_pulse_server_unix_entry(raw: &str) -> Option<&str> {
    let mut entry = raw.trim();
    if entry.is_empty() {
        return None;
    }
    if let Some(after_open) = entry.strip_prefix('{') {
        let close_pos = after_open.find('}')?;
        entry = after_open.get(close_pos.saturating_add(1)..)?;
    }
    if let Some(unix_path) = entry.strip_prefix("unix:") {
        if unix_path.starts_with('/') {
            return Some(unix_path);
        }
        return None;
    }
    if entry.starts_with('/') {
        return Some(entry);
    }
    None
}

fn try_connect_unix_socket(path: &str) -> Option<FdGuard> {
    let bytes = path.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_UNIX_PATH_BYTES || bytes.contains(&0) {
        return None;
    }
    let mut addr = SockAddrUn {
        sun_family: AF_UNIX as u16,
        sun_path: [0u8; 108],
    };
    let dst = addr.sun_path.get_mut(..bytes.len())?;
    dst.copy_from_slice(bytes);

    let raw_fd = socket_raw(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    let fd = FdGuard::from_raw(raw_fd)?;
    fd.set_send_timeout_ms(HANDSHAKE_TIMEOUT_MS);

    let addr_len = size_of::<u16>()
        .saturating_add(bytes.len())
        .saturating_add(1) as u32;
    let rc = connect_raw(
        fd.raw(),
        (&addr as *const SockAddrUn).cast::<c_void>(),
        addr_len,
    );
    if rc != 0 {
        return None;
    }
    fd.enable_passcred_best_effort();
    Some(fd)
}

/// `$PULSE_SERVER` または既定の `AF_UNIX` ソケット探索順で PulseAudio サーバへ接続します。
pub fn connect_pulse_unix_socket() -> Result<FdGuard, PalError> {
    if let Some(env_server) = read_env_string(b"PULSE_SERVER\0")
        && env_server.bytes().any(|b| !b.is_ascii_whitespace())
    {
        for tok in env_server.split_whitespace() {
            if let Some(unix_path) = parse_pulse_server_unix_entry(tok)
                && let Some(fd) = try_connect_unix_socket(unix_path)
            {
                return Ok(fd);
            }
        }
        return Err(PalError::DeviceUnavailable);
    }

    let mut candidates: Vec<String> = Vec::with_capacity(5);
    if let Some(xdg_rt) = read_env_string(b"XDG_RUNTIME_DIR\0")
        && !xdg_rt.trim().is_empty()
    {
        candidates.push(join_unix_path(&xdg_rt, "/pulse/native"));
    }
    let euid = geteuid_raw();
    let mut num_buf = [0u8; 16];
    let num_len = format_u32_decimal(euid, &mut num_buf);
    if let Some(num_bytes) = num_buf.get(..num_len)
        && let Ok(num_str) = core::str::from_utf8(num_bytes)
    {
        let mut p = String::from("/run/user/");
        p.push_str(num_str);
        p.push_str("/pulse/native");
        candidates.push(p);
    }
    candidates.push(String::from("/mnt/wslg/PulseServer"));
    candidates.push(String::from("/run/pulse/native"));
    candidates.push(String::from("/var/run/pulse/native"));

    for path in &candidates {
        if let Some(fd) = try_connect_unix_socket(path) {
            return Ok(fd);
        }
    }
    Err(PalError::DeviceUnavailable)
}

fn try_read_exact_cookie(path: &str) -> Option<[u8; COOKIE_LEN]> {
    let bytes = path.as_bytes();
    if bytes.is_empty() || bytes.contains(&0) {
        return None;
    }
    let mut c_path: Vec<u8> = Vec::with_capacity(bytes.len().saturating_add(1));
    c_path.extend_from_slice(bytes);
    c_path.push(0);

    let raw_fd = open_path_raw(&c_path, (O_RDONLY | O_CLOEXEC) as c_int);
    let fd = FdGuard::from_raw(raw_fd)?;
    let mut tmp = [0u8; COOKIE_LEN + 1];
    let mut total = 0usize;
    while total < tmp.len() {
        let Some(dst) = tmp.get_mut(total..) else {
            return None;
        };
        let n = fd.read_bytes(dst);
        if n < 0 {
            if last_errno() == EINTR {
                continue;
            }
            return None;
        }
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as usize);
    }
    if total != COOKIE_LEN {
        return None;
    }
    let exact = tmp.get(..COOKIE_LEN)?;
    <[u8; COOKIE_LEN]>::try_from(exact).ok()
}

/// 認証 Cookie（256 バイト）を探索して読み込みます。見つからない場合はゼロ埋めを返します。
pub fn load_pulse_cookie() -> [u8; COOKIE_LEN] {
    if let Some(path) = read_env_string(b"PULSE_COOKIE\0")
        && let Some(cookie) = try_read_exact_cookie(&path)
    {
        return cookie;
    }
    if let Some(xdg_cfg) = read_env_string(b"XDG_CONFIG_HOME\0")
        && !xdg_cfg.trim().is_empty()
        && let Some(cookie) = try_read_exact_cookie(&join_unix_path(&xdg_cfg, "/pulse/cookie"))
    {
        return cookie;
    }
    if let Some(home) = read_env_string(b"HOME\0")
        && !home.trim().is_empty()
    {
        if let Some(cookie) = try_read_exact_cookie(&join_unix_path(&home, "/.config/pulse/cookie"))
        {
            return cookie;
        }
        if let Some(cookie) = try_read_exact_cookie(&join_unix_path(&home, "/.pulse-cookie")) {
            return cookie;
        }
    }
    [0u8; COOKIE_LEN]
}
