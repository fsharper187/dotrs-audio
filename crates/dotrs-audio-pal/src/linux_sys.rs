use alloc::string::String;
use core::ffi::{c_int, c_ulong, c_void};
use core::mem::{MaybeUninit, size_of};

use crate::backend::PalError;

pub const AF_UNIX: i32 = 1;
pub const SOCK_STREAM: i32 = 1;
pub const SOCK_CLOEXEC: i32 = 0o2000000;
pub const SOL_SOCKET: i32 = 1;
pub const SO_PASSCRED: i32 = 16;
pub const SO_SNDTIMEO: i32 = 21;
pub const SCM_CREDENTIALS: i32 = 2;

pub const MSG_DONTWAIT: i32 = 0x40;
pub const MSG_NOSIGNAL: i32 = 0x4000;

pub const F_GETFL: i32 = 3;
pub const F_SETFL: i32 = 4;
pub const O_RDONLY: i32 = 0;
pub const O_WRONLY: i32 = 1;
pub const O_RDWR: i32 = 2;
pub const O_NONBLOCK: i32 = 0o4000;
pub const O_CLOEXEC: i32 = 0o2000000;
pub const EFD_NONBLOCK: i32 = 0o4000;
pub const EFD_CLOEXEC: i32 = 0o2000000;

pub const POLLIN: i16 = 0x0001;
pub const POLLOUT: i16 = 0x0004;
pub const POLLERR: i16 = 0x0008;
pub const POLLHUP: i16 = 0x0010;
pub const POLLNVAL: i16 = 0x0020;

pub const EPERM: i32 = 1;
pub const EINTR: i32 = 4;
pub const EIO: i32 = 5;
pub const EAGAIN: i32 = 11;
pub const EWOULDBLOCK: i32 = 11;
pub const EACCES: i32 = 13;
pub const ENODEV: i32 = 19;
pub const EINVAL: i32 = 22;
pub const EPIPE: i32 = 32;
pub const EBADFD: i32 = 77;
pub const ESTRPIPE: i32 = 86;
pub const EOPNOTSUPP: i32 = 95;

pub const RTLD_LOCAL: c_int = 0;
pub const RTLD_LAZY: c_int = 1;
pub const RTLD_NOW: c_int = 2;

#[cfg(target_env = "musl")]
type RawIoctlReq = c_int;
#[cfg(not(target_env = "musl"))]
type RawIoctlReq = c_ulong;

pub const F_OK: i32 = 0;

pub const CLOCK_MONOTONIC: i32 = 1;
pub const HANDSHAKE_TIMEOUT_MS: u64 = 1_500;
pub const COOKIE_LEN: usize = 256;
const DEFAULT_THREAD_STACK_SIZE: usize = 2 * 1024 * 1024;

pub type Pthread = usize;

#[repr(C, align(16))]
struct PthreadAttr {
    _opaque: [u8; 128],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

#[repr(C)]
struct TimeVal {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
pub(crate) struct SockAddrUn {
    pub(crate) sun_family: u16,
    pub(crate) sun_path: [u8; 108],
}

#[repr(C)]
struct IoVec {
    iov_base: *mut c_void,
    iov_len: usize,
}

#[repr(C)]
struct MsgHdr {
    msg_name: *mut c_void,
    msg_namelen: u32,
    msg_iov: *mut IoVec,
    msg_iovlen: usize,
    msg_control: *mut c_void,
    msg_controllen: usize,
    msg_flags: c_int,
}

#[repr(C)]
struct CmsgHdr {
    cmsg_len: usize,
    cmsg_level: c_int,
    cmsg_type: c_int,
}

#[repr(C)]
struct UCred {
    pid: i32,
    uid: u32,
    gid: u32,
}

#[repr(C)]
struct CredCmsgBuf {
    hdr: CmsgHdr,
    cred: UCred,
}

#[link(name = "c")]
unsafe extern "C" {
    fn __errno_location() -> *mut c_int;
    fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
    fn socketpair(domain: c_int, kind: c_int, protocol: c_int, sv: *mut c_int) -> c_int;
    fn connect(fd: c_int, addr: *const c_void, addrlen: u32) -> c_int;
    fn recv(fd: c_int, buf: *mut c_void, len: usize, flags: c_int) -> isize;
    fn send(fd: c_int, buf: *const c_void, len: usize, flags: c_int) -> isize;
    fn sendmsg(fd: c_int, msg: *const MsgHdr, flags: c_int) -> isize;
    fn setsockopt(
        fd: c_int,
        level: c_int,
        optname: c_int,
        optval: *const c_void,
        optlen: u32,
    ) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn eventfd(initval: u32, flags: c_int) -> c_int;
    fn poll(fds: *mut PollFd, nfds: usize, timeout: c_int) -> c_int;
    fn open(pathname: *const u8, flags: c_int, ...) -> c_int;
    fn access(pathname: *const u8, mode: c_int) -> c_int;
    fn free(ptr: *mut c_void);
    fn ioctl(fd: c_int, request: RawIoctlReq, ...) -> c_int;
    fn dlopen(filename: *const u8, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const u8) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn getenv(name: *const u8) -> *const u8;
    fn getpid() -> i32;
    fn geteuid() -> u32;
    fn getegid() -> u32;
    fn clock_gettime(clk_id: c_int, tp: *mut Timespec) -> c_int;
}

#[link(name = "pthread")]
unsafe extern "C" {
    fn pthread_attr_init(attr: *mut PthreadAttr) -> c_int;
    fn pthread_attr_destroy(attr: *mut PthreadAttr) -> c_int;
    fn pthread_attr_setstacksize(attr: *mut PthreadAttr, stacksize: usize) -> c_int;
    fn pthread_create(
        thread: *mut Pthread,
        attr: *const PthreadAttr,
        start_routine: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        arg: *mut c_void,
    ) -> c_int;
    fn pthread_join(thread: Pthread, retval: *mut *mut c_void) -> c_int;
}

/// 現在のスレッドの `errno` 値を取得します。
pub fn last_errno() -> i32 {
    let ptr = unsafe { __errno_location() };
    if ptr.is_null() { 0 } else { unsafe { *ptr } }
}

/// パス（NUL 終端）を指定フラグで開きます。
pub fn open_path_raw(path_with_nul: &[u8], flags: i32) -> i32 {
    if path_with_nul.is_empty() || path_with_nul.last() != Some(&0) {
        return -1;
    }
    unsafe { open(path_with_nul.as_ptr(), flags) }
}

/// パス（NUL 終端）が存在するか非ブロッキングで確認します。
pub fn path_exists_raw(path_with_nul: &[u8]) -> bool {
    if path_with_nul.is_empty() || path_with_nul.last() != Some(&0) {
        return false;
    }
    unsafe { access(path_with_nul.as_ptr(), F_OK) == 0 }
}

/// `libc::free` でヒープポインタを解放します（null 安全）。
pub unsafe fn libc_free(ptr: *mut c_void) {
    if !ptr.is_null() {
        unsafe {
            free(ptr);
        }
    }
}

pub(crate) fn socket_raw(domain: c_int, kind: c_int, protocol: c_int) -> c_int {
    unsafe { socket(domain, kind, protocol) }
}

pub(crate) fn connect_raw(fd: c_int, addr: *const c_void, addrlen: u32) -> c_int {
    unsafe { connect(fd, addr, addrlen) }
}

pub(crate) fn geteuid_raw() -> u32 {
    unsafe { geteuid() }
}

/// 引数なしの `ioctl` を呼び出します。
pub fn sys_ioctl_none(fd: i32, request: c_ulong) -> c_int {
    unsafe { ioctl(fd, request as RawIoctlReq, 0usize) }
}

/// ポインタ引数を伴う `ioctl` を呼び出します。
pub fn sys_ioctl_ptr(fd: i32, request: c_ulong, arg: *mut c_void) -> c_int {
    unsafe { ioctl(fd, request as RawIoctlReq, arg) }
}

/// 接続済みの `AF_UNIX` `SOCK_STREAM | SOCK_CLOEXEC` ソケットペアを作成します。
pub fn create_unix_socketpair() -> Result<(FdGuard, FdGuard), PalError> {
    let mut sv = [-1 as c_int; 2];
    let rc = unsafe { socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, sv.as_mut_ptr()) };
    if rc != 0 {
        return Err(PalError::DeviceUnavailable);
    }
    let (Some(&f0), Some(&f1)) = (sv.first(), sv.get(1)) else {
        return Err(PalError::DeviceUnavailable);
    };
    let Some(g0) = FdGuard::from_raw(f0) else {
        return Err(PalError::DeviceUnavailable);
    };
    let Some(g1) = FdGuard::from_raw(f1) else {
        return Err(PalError::DeviceUnavailable);
    };
    g0.set_send_timeout_ms(HANDSHAKE_TIMEOUT_MS);
    g1.set_send_timeout_ms(HANDSHAKE_TIMEOUT_MS);
    Ok((g0, g1))
}

/// 動的共有ライブラリの RAII ガードです（`dlopen` / `dlclose`）。
pub struct DlLibraryGuard {
    handle: *mut c_void,
}

unsafe impl Send for DlLibraryGuard {}

impl DlLibraryGuard {
    /// 共有ライブラリを `RTLD_NOW | RTLD_LOCAL` で開きます。
    pub fn open(name_with_nul: &[u8]) -> Option<Self> {
        Self::open_with_flags(name_with_nul, RTLD_NOW | RTLD_LOCAL)
    }

    /// 共有ライブラリを `RTLD_LAZY | RTLD_LOCAL` で開きます。
    pub fn open_lazy(name_with_nul: &[u8]) -> Option<Self> {
        Self::open_with_flags(name_with_nul, RTLD_LAZY | RTLD_LOCAL)
    }

    fn open_with_flags(name_with_nul: &[u8], flags: c_int) -> Option<Self> {
        if name_with_nul.is_empty() || name_with_nul.last() != Some(&0) {
            return None;
        }
        let handle = unsafe { dlopen(name_with_nul.as_ptr(), flags) };
        if handle.is_null() {
            None
        } else {
            Some(Self { handle })
        }
    }

    /// ライブラリ内のシンボルアドレスを解決します（不在時は null）。
    pub fn symbol(&self, sym_with_nul: &[u8]) -> *mut c_void {
        if self.handle.is_null() || sym_with_nul.is_empty() || sym_with_nul.last() != Some(&0) {
            return core::ptr::null_mut();
        }
        unsafe { dlsym(self.handle, sym_with_nul.as_ptr()) }
    }
}

impl Drop for DlLibraryGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = dlclose(self.handle);
            }
            self.handle = core::ptr::null_mut();
        }
    }
}

/// 単調増加クロックから現在時刻（ミリ秒）を取得します。
pub fn now_monotonic_ms() -> u64 {
    let mut ts = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { clock_gettime(CLOCK_MONOTONIC, &mut ts) } != 0 {
        return 0;
    }
    let secs = if ts.tv_sec > 0 { ts.tv_sec as u64 } else { 0 };
    let nsecs = if ts.tv_nsec > 0 { ts.tv_nsec as u64 } else { 0 };
    secs.saturating_mul(1_000).saturating_add(nsecs / 1_000_000)
}

/// Linux ファイルディスクリプタの RAII ラッパーです。
pub struct FdGuard {
    fd: i32,
}

unsafe impl Send for FdGuard {}
unsafe impl Sync for FdGuard {}

impl FdGuard {
    /// 有効な生 FD を所有します（負値の場合は `None`）。
    pub const fn from_raw(fd: i32) -> Option<Self> {
        if fd < 0 { None } else { Some(Self { fd }) }
    }

    /// 保持している生 FD 値を返します。
    pub const fn raw(&self) -> i32 {
        self.fd
    }

    /// 非ブロッキングモード（`O_NONBLOCK`）を切り替えます。
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), PalError> {
        let flags = unsafe { fcntl(self.fd, F_GETFL, 0i32) };
        if flags < 0 {
            return Err(PalError::DeviceUnavailable);
        }
        let next = if nonblocking {
            flags | O_NONBLOCK
        } else {
            flags & !O_NONBLOCK
        };
        if unsafe { fcntl(self.fd, F_SETFL, next) } < 0 {
            return Err(PalError::DeviceUnavailable);
        }
        Ok(())
    }

    /// 送信タイムアウト（`SO_SNDTIMEO`）を設定します。
    pub(crate) fn set_send_timeout_ms(&self, timeout_ms: u64) {
        let tv = TimeVal {
            tv_sec: (timeout_ms / 1_000) as i64,
            tv_usec: ((timeout_ms % 1_000).saturating_mul(1_000)) as i64,
        };
        unsafe {
            let _ = setsockopt(
                self.fd,
                SOL_SOCKET,
                SO_SNDTIMEO,
                (&tv as *const TimeVal).cast::<c_void>(),
                size_of::<TimeVal>() as u32,
            );
        }
    }

    /// `SO_PASSCRED` をベストエフォートで有効化します。
    pub fn enable_passcred_best_effort(&self) {
        let enabled: c_int = 1;
        unsafe {
            let _ = setsockopt(
                self.fd,
                SOL_SOCKET,
                SO_PASSCRED,
                (&enabled as *const c_int).cast::<c_void>(),
                size_of::<c_int>() as u32,
            );
        }
    }

    /// 生 FD からバイト列を読み出します。
    pub fn read_bytes(&self, buf: &mut [u8]) -> isize {
        if buf.is_empty() {
            return 0;
        }
        unsafe { read(self.fd, buf.as_mut_ptr().cast::<c_void>(), buf.len()) }
    }

    /// 非ブロッキングでソケットから受信します（`MSG_DONTWAIT`）。
    pub fn recv_nonblocking(&self, buf: &mut [u8]) -> isize {
        if buf.is_empty() {
            return 0;
        }
        unsafe {
            recv(
                self.fd,
                buf.as_mut_ptr().cast::<c_void>(),
                buf.len(),
                MSG_DONTWAIT,
            )
        }
    }

    /// `SIGPIPE` を抑止しつつ非ブロッキングで送信します（`MSG_NOSIGNAL | MSG_DONTWAIT`）。
    pub fn send_nonblocking(&self, buf: &[u8]) -> isize {
        if buf.is_empty() {
            return 0;
        }
        unsafe {
            send(
                self.fd,
                buf.as_ptr().cast::<c_void>(),
                buf.len(),
                MSG_NOSIGNAL | MSG_DONTWAIT,
            )
        }
    }

    /// `SCM_CREDENTIALS` 補助メッセージ付きで初回送信を試み、非対応時は通常 `send` にフォールバックします。
    pub fn send_with_credentials_once(&self, buf: &[u8]) -> isize {
        if buf.is_empty() {
            return 0;
        }
        let mut iov = IoVec {
            iov_base: buf.as_ptr() as *mut c_void,
            iov_len: buf.len(),
        };
        let mut cmsg_uninit = MaybeUninit::<CredCmsgBuf>::zeroed();
        let cmsg_ptr = cmsg_uninit.as_mut_ptr();
        unsafe {
            (*cmsg_ptr).hdr.cmsg_len = size_of::<CmsgHdr>().saturating_add(size_of::<UCred>());
            (*cmsg_ptr).hdr.cmsg_level = SOL_SOCKET;
            (*cmsg_ptr).hdr.cmsg_type = SCM_CREDENTIALS;
            (*cmsg_ptr).cred.pid = getpid();
            (*cmsg_ptr).cred.uid = geteuid();
            (*cmsg_ptr).cred.gid = getegid();
        }
        let mut msg_uninit = MaybeUninit::<MsgHdr>::zeroed();
        let msg_ptr = msg_uninit.as_mut_ptr();
        unsafe {
            (*msg_ptr).msg_iov = &mut iov;
            (*msg_ptr).msg_iovlen = 1;
            (*msg_ptr).msg_control = cmsg_ptr.cast::<c_void>();
            (*msg_ptr).msg_controllen = size_of::<CredCmsgBuf>();
        }
        let sent = unsafe { sendmsg(self.fd, msg_ptr, MSG_NOSIGNAL) };
        if sent < 0 {
            let err = last_errno();
            if err == EINVAL || err == EPERM || err == EOPNOTSUPP {
                return unsafe {
                    send(
                        self.fd,
                        buf.as_ptr().cast::<c_void>(),
                        buf.len(),
                        MSG_NOSIGNAL,
                    )
                };
            }
        }
        sent
    }
}

impl Drop for FdGuard {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                let _ = close(self.fd);
            }
            self.fd = -1;
        }
    }
}

/// 制御・同期起床用の Linux `eventfd` ラッパーです。
pub struct EventFd {
    guard: FdGuard,
}

impl EventFd {
    /// `EFD_CLOEXEC | EFD_NONBLOCK` で新しい `eventfd` を作成します。
    pub fn create() -> Result<Self, PalError> {
        let fd = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        let Some(guard) = FdGuard::from_raw(fd) else {
            return Err(PalError::DeviceUnavailable);
        };
        Ok(Self { guard })
    }

    /// 生 FD 値を返します。
    pub const fn raw(&self) -> i32 {
        self.guard.raw()
    }

    /// イベントをシグナル状態へ進めます。
    pub fn signal(&self) {
        let val = 1u64.to_ne_bytes();
        unsafe {
            let _ = write(self.guard.raw(), val.as_ptr().cast::<c_void>(), val.len());
        }
    }

    /// 滞留中のイベントカウンタを非ブロッキングで読み捨てます。
    pub fn drain(&self) {
        let mut buf = [0u8; 8];
        loop {
            let n = unsafe {
                read(
                    self.guard.raw(),
                    buf.as_mut_ptr().cast::<c_void>(),
                    buf.len(),
                )
            };
            if n <= 0 {
                let err = last_errno();
                if n < 0 && err == EINTR {
                    continue;
                }
                break;
            }
        }
    }

    /// 指定タイムアウト（ms）でシグナルを待機し、受信時はカウンタを排出します。
    pub fn wait(&self, timeout_ms: i32) -> bool {
        let mut pfd = [PollFd {
            fd: self.guard.raw(),
            events: POLLIN,
            revents: 0,
        }];
        let rc = poll_fds(&mut pfd, timeout_ms);
        if rc > 0 {
            self.drain();
            return true;
        }
        false
    }
}

/// `poll` システムコールを呼び出します。
pub fn poll_fds(fds: &mut [PollFd], timeout_ms: i32) -> i32 {
    unsafe { poll(fds.as_mut_ptr(), fds.len(), timeout_ms) }
}

/// ワーカースレッドの `pthread_t` RAII ラッパーです。
pub struct PthreadGuard {
    thread: Option<Pthread>,
}

unsafe impl Send for PthreadGuard {}
unsafe impl Sync for PthreadGuard {}

impl PthreadGuard {
    /// 2MiB スタックサイズを指定してワーカースレッドを起動します。
    pub fn spawn(
        entry: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        param: *mut c_void,
    ) -> Option<Self> {
        let mut attr = PthreadAttr {
            _opaque: [0u8; 128],
        };
        if unsafe { pthread_attr_init(&mut attr) } != 0 {
            return None;
        }
        let _ = unsafe { pthread_attr_setstacksize(&mut attr, DEFAULT_THREAD_STACK_SIZE) };
        let mut thread: Pthread = 0;
        let rc = unsafe { pthread_create(&mut thread, &attr, entry, param) };
        unsafe {
            let _ = pthread_attr_destroy(&mut attr);
        }
        if rc != 0 {
            None
        } else {
            Some(Self {
                thread: Some(thread),
            })
        }
    }

    /// スレッド終了を待機して資源を回収します。
    pub fn join(&mut self) {
        if let Some(thread) = self.thread.take() {
            unsafe {
                let _ = pthread_join(thread, core::ptr::null_mut());
            }
        }
    }
}

impl Drop for PthreadGuard {
    fn drop(&mut self) {
        self.join();
    }
}

pub(crate) fn read_env_string(name_with_nul: &[u8]) -> Option<String> {
    if name_with_nul.is_empty() || name_with_nul.last() != Some(&0) {
        return None;
    }
    let ptr = unsafe { getenv(name_with_nul.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    while len < 4_096 {
        let byte = unsafe { *ptr.add(len) };
        if byte == 0 {
            break;
        }
        len = len.saturating_add(1);
    }
    if len == 0 {
        return None;
    }
    let slice = unsafe { core::slice::from_raw_parts(ptr, len) };
    let text = core::str::from_utf8(slice).ok()?;
    Some(String::from(text))
}
