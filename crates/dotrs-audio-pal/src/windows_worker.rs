use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use crate::backend::{
    PalBackendStatus, PalError, PalFrameSource, PalHardwareConfig, PalSampleFormat, PalShareMode,
    PalSourceFactory, PalStreamFormat,
};
use crate::device::PalOpenedMeta;
use crate::pcm_pack::{PcmPackFormat, pack_f32_to_pcm_bytes};
use crate::windows_com::{
    AUDCLNT_BUFFERFLAGS_SILENT, CLSCTX_ALL, CLSID_MM_DEVICE_ENUMERATOR, CoCreateInstance, ComPtr,
    ComScope, E_RENDER, HandleGuard, IAudioClientVtbl, IAudioRenderClientVtbl,
    IID_IAUDIO_RENDER_CLIENT, IID_IMM_DEVICE_ENUMERATOR, IMMDeviceEnumeratorVtbl, INFINITE,
    WaitForMultipleObjects, hr_succeeded, map_hresult_to_pal_error,
};
use crate::windows_device::resolve_wasapi_endpoint;
use crate::windows_exclusive::open_wasapi_client;
use crate::windows_format::{ParsedMixFormat, encode_f32_to_device_bytes};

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

const WATCHDOG_TIMEOUT_MS: u32 = 100;

/// ワーカースレッドが初期化完了前に 1 度だけ書き込み、メインスレッドが `Acquire` 後に読み出すスロットです。
struct InitMetaSlot {
    cell: UnsafeCell<PalOpenedMeta>,
}

unsafe impl Send for InitMetaSlot {}
unsafe impl Sync for InitMetaSlot {}

impl InitMetaSlot {
    const fn new() -> Self {
        Self {
            cell: UnsafeCell::new(PalOpenedMeta::new()),
        }
    }

    fn write_once(&self, meta: PalOpenedMeta) {
        unsafe {
            *self.cell.get() = meta;
        }
    }

    fn take_after_acquire(&self) -> PalOpenedMeta {
        unsafe { core::mem::take(&mut *self.cell.get()) }
    }
}

/// メインスレッドと WASAPI 専用ワーカースレッド間の Lock-Free 共有状態です。
pub struct WindowsSharedState {
    init_code: AtomicU8,
    init_rate: AtomicU32,
    init_channels: AtomicU16,
    init_sample_fmt: AtomicU8,
    init_meta: InitMetaSlot,
    pub desired_command: AtomicU8,
    pub worker_status: AtomicU8,
    pub rendered_frames: AtomicU64,
    pub init_event: HandleGuard,
    pub control_event: HandleGuard,
    pub ack_event: HandleGuard,
}

impl WindowsSharedState {
    /// 制御・ハンドシェイクイベントを含む共有状態を構築します。
    pub fn create() -> Result<Self, PalError> {
        let init_event = HandleGuard::create_event(true)?;
        let control_event = HandleGuard::create_event(false)?;
        let ack_event = HandleGuard::create_event(false)?;
        Ok(Self {
            init_code: AtomicU8::new(INIT_PENDING),
            init_rate: AtomicU32::new(0),
            init_channels: AtomicU16::new(0),
            init_sample_fmt: AtomicU8::new(SAMPLE_FMT_F32),
            init_meta: InitMetaSlot::new(),
            desired_command: AtomicU8::new(CMD_RUN),
            worker_status: AtomicU8::new(STATUS_RUNNING),
            rendered_frames: AtomicU64::new(0),
            init_event,
            control_event,
            ack_event,
        })
    }

    pub(crate) fn publish_init_ok(&self, fmt: PalStreamFormat, meta: PalOpenedMeta) {
        let code = match fmt.sample_format() {
            PalSampleFormat::F32 => SAMPLE_FMT_F32,
            PalSampleFormat::I16 => SAMPLE_FMT_I16,
            PalSampleFormat::I24 => SAMPLE_FMT_I24,
            PalSampleFormat::I32 => SAMPLE_FMT_I32,
        };
        self.init_rate.store(fmt.sample_rate(), Ordering::Relaxed);
        self.init_channels.store(fmt.channels(), Ordering::Relaxed);
        self.init_sample_fmt.store(code, Ordering::Relaxed);
        self.init_meta.write_once(meta);
        self.init_code.store(INIT_OK, Ordering::Release);
        self.init_event.set();
    }

    pub(crate) fn publish_init_err(&self, err: PalError) {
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
        self.init_event.set();
    }

    /// ワーカースレッドの初期化完了を同期待機して確定形式とメタ情報を返します。
    pub fn wait_init_result(&self) -> Result<(PalStreamFormat, PalOpenedMeta), PalError> {
        self.wait_init_result_timeout(INFINITE)
    }

    /// 指定タイムアウト（ms）上限でワーカースレッドの初期化完了を待機します。
    pub fn wait_init_result_timeout(
        &self,
        timeout_ms: u32,
    ) -> Result<(PalStreamFormat, PalOpenedMeta), PalError> {
        if self.init_event.wait(timeout_ms) != 0 {
            return Err(PalError::DeviceUnavailable);
        }
        match self.init_code.load(Ordering::Acquire) {
            INIT_OK => {
                let sample_fmt = match self.init_sample_fmt.load(Ordering::Relaxed) {
                    SAMPLE_FMT_I16 => PalSampleFormat::I16,
                    SAMPLE_FMT_I24 => PalSampleFormat::I24,
                    SAMPLE_FMT_I32 => PalSampleFormat::I32,
                    _ => PalSampleFormat::F32,
                };
                let meta = self.init_meta.take_after_acquire();
                Ok((
                    PalStreamFormat::new(
                        self.init_rate.load(Ordering::Relaxed),
                        self.init_channels.load(Ordering::Relaxed),
                        sample_fmt,
                    ),
                    meta,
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

/// ワーカースレッドへ渡す初期化パラメータ束です。
pub struct WorkerStartPayload {
    pub shared: Arc<WindowsSharedState>,
    pub config: PalHardwareConfig,
    pub build_source: PalSourceFactory,
}

fn compute_poll_interval_ms(period_hns: i64, period_ok: bool) -> u32 {
    if !period_ok || period_hns <= 0 {
        return 5;
    }
    let half_ms = period_hns / 20_000;
    half_ms.clamp(1, 10) as u32
}

struct ActiveSession {
    client: ComPtr<IAudioClientVtbl>,
    render_client: ComPtr<IAudioRenderClientVtbl>,
    buffer_event: Option<HandleGuard>,
    poll_ms: u32,
    buffer_frames: u32,
    stream_format: PalStreamFormat,
    block_align: usize,
    exclusive_pack: Option<PcmPackFormat>,
    shared_mix: Option<ParsedMixFormat>,
    effective_share_mode: PalShareMode,
    opened_meta: PalOpenedMeta,
    source: Box<dyn PalFrameSource>,
    scratch_f32: Vec<f32>,
}

fn open_wasapi_session(
    config: &PalHardwareConfig,
    build_source: PalSourceFactory,
) -> Result<ActiveSession, PalError> {
    let mut raw_enum: *mut c_void = core::ptr::null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            core::ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut raw_enum,
        )
    };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }
    let enumerator =
        ComPtr::<IMMDeviceEnumeratorVtbl>::from_raw(raw_enum).ok_or(PalError::DeviceUnavailable)?;

    let (device, dev_id, dev_name) =
        resolve_wasapi_endpoint(&enumerator, E_RENDER, config.device_selector())?;

    let init = open_wasapi_client(
        &device,
        config.format(),
        config.buffer_frames(),
        config.windows_drive_mode(),
        config.windows_share_mode(),
        false,
        config.windows_exclusive_period_micros(),
        config.windows_exclusive_fallback_to_shared(),
        config.max_sample_rate(),
        config.max_channels(),
    )?;

    let mut raw_render: *mut c_void = core::ptr::null_mut();
    let hr = unsafe {
        (init.client.vtbl().get_service)(
            init.client.as_ptr(),
            &IID_IAUDIO_RENDER_CLIENT,
            &mut raw_render,
        )
    };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }
    let render_client = ComPtr::<IAudioRenderClientVtbl>::from_raw(raw_render)
        .ok_or(PalError::DeviceUnavailable)?;

    let scratch_len = (init.buffer_frames as usize)
        .checked_mul(init.stream_format.channels() as usize)
        .ok_or(PalError::QuotaExceeded)?;
    let scratch_f32 = vec![f32::from_bits(0); scratch_len];
    let source = build_source(init.stream_format)?;

    let prime_frames = if init.effective_share_mode == PalShareMode::Exclusive {
        init.buffer_frames
    } else {
        let prime_raw = ((init.stream_format.sample_rate() as u128)
            .saturating_mul(init.effective_period_hns as u128)
            / 10_000_000) as u32;
        prime_raw.clamp(1, init.buffer_frames)
    };
    let mut prime_ptr: *mut u8 = core::ptr::null_mut();
    let hr = unsafe {
        (render_client.vtbl().get_buffer)(render_client.as_ptr(), prime_frames, &mut prime_ptr)
    };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }
    let hr = unsafe {
        (render_client.vtbl().release_buffer)(
            render_client.as_ptr(),
            prime_frames,
            AUDCLNT_BUFFERFLAGS_SILENT,
        )
    };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }

    let hr = unsafe { (init.client.vtbl().start)(init.client.as_ptr()) };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }

    let opened_meta = PalOpenedMeta {
        device_id: if dev_id.is_empty() {
            None
        } else {
            Some(dev_id)
        },
        device_name: if dev_name.is_empty() {
            None
        } else {
            Some(dev_name)
        },
        effective_share_mode: init.effective_share_mode,
        hardware_buffer_frames: Some(init.buffer_frames),
    };

    Ok(ActiveSession {
        client: init.client,
        render_client,
        buffer_event: init.buffer_event,
        poll_ms: compute_poll_interval_ms(init.effective_period_hns, init.period_ok),
        buffer_frames: init.buffer_frames,
        stream_format: init.stream_format,
        block_align: init.block_align,
        exclusive_pack: init.exclusive_pack,
        shared_mix: init.shared_mix,
        effective_share_mode: init.effective_share_mode,
        opened_meta,
        source,
        scratch_f32,
    })
}

fn render_available_frames(session: &mut ActiveSession, shared: &WindowsSharedState) -> bool {
    let avail = if session.effective_share_mode == PalShareMode::Exclusive
        && session.buffer_event.is_some()
    {
        session.buffer_frames
    } else {
        let mut padding: u32 = 0;
        let hr = unsafe {
            (session.client.vtbl().get_current_padding)(session.client.as_ptr(), &mut padding)
        };
        if !hr_succeeded(hr) {
            return false;
        }
        session.buffer_frames.saturating_sub(padding)
    };
    if avail == 0 || shared.desired_command.load(Ordering::Acquire) != CMD_RUN {
        return true;
    }

    let ch = session.stream_format.channels() as usize;
    let Some(sample_len) = (avail as usize).checked_mul(ch) else {
        return false;
    };
    let Some(byte_len) = (avail as usize).checked_mul(session.block_align) else {
        return false;
    };
    let Some(f32_slice) = session.scratch_f32.get_mut(..sample_len) else {
        return false;
    };

    let mut data_ptr: *mut u8 = core::ptr::null_mut();
    let hr = unsafe {
        (session.render_client.vtbl().get_buffer)(
            session.render_client.as_ptr(),
            avail,
            &mut data_ptr,
        )
    };
    if !hr_succeeded(hr) || data_ptr.is_null() {
        return false;
    }

    session.source.render_frames_f32(f32_slice);
    let out_bytes = unsafe { core::slice::from_raw_parts_mut(data_ptr, byte_len) };
    if let Some(pack) = session.exclusive_pack {
        let _ = pack_f32_to_pcm_bytes(pack, f32_slice, out_bytes);
    } else if let Some(mix) = session.shared_mix {
        encode_f32_to_device_bytes(mix.encoding, f32_slice, out_bytes);
    } else {
        return false;
    }

    let hr = unsafe {
        (session.render_client.vtbl().release_buffer)(session.render_client.as_ptr(), avail, 0)
    };
    if !hr_succeeded(hr) {
        return false;
    }
    shared
        .rendered_frames
        .fetch_add(avail as u64, Ordering::Release);
    true
}

fn run_render_loop(session: &mut ActiveSession, shared: &WindowsSharedState) {
    let mut started = true;
    loop {
        let cmd = shared.desired_command.load(Ordering::Acquire);
        if cmd == CMD_STOP {
            if started {
                unsafe {
                    let _ = (session.client.vtbl().stop)(session.client.as_ptr());
                }
            }
            shared.worker_status.store(STATUS_CLOSED, Ordering::Release);
            shared.ack_event.set();
            break;
        }
        if cmd == CMD_PAUSE {
            if started {
                let hr = unsafe { (session.client.vtbl().stop)(session.client.as_ptr()) };
                if !hr_succeeded(hr) {
                    shared
                        .worker_status
                        .store(STATUS_DISCONNECTED, Ordering::Release);
                    shared.ack_event.set();
                    break;
                }
                started = false;
            }
            shared.worker_status.store(STATUS_PAUSED, Ordering::Release);
            shared.ack_event.set();
            let _ = shared.control_event.wait(WATCHDOG_TIMEOUT_MS);
            continue;
        }

        if !started {
            let hr = unsafe { (session.client.vtbl().start)(session.client.as_ptr()) };
            if !hr_succeeded(hr) {
                shared
                    .worker_status
                    .store(STATUS_DISCONNECTED, Ordering::Release);
                shared.ack_event.set();
                break;
            }
            started = true;
            shared
                .worker_status
                .store(STATUS_RUNNING, Ordering::Release);
            shared.ack_event.set();
        }

        if !render_available_frames(session, shared) {
            shared
                .worker_status
                .store(STATUS_DISCONNECTED, Ordering::Release);
            shared.ack_event.set();
            break;
        }

        if shared.desired_command.load(Ordering::Acquire) != CMD_RUN {
            continue;
        }

        if let Some(buf_ev) = session.buffer_event.as_ref() {
            let handles = [shared.control_event.raw(), buf_ev.raw()];
            let _ = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, WATCHDOG_TIMEOUT_MS) };
        } else {
            let _ = shared.control_event.wait(session.poll_ms);
        }
    }
}

/// WASAPI 専用ワーカースレッドエントリポイントです（COM 全操作を本スレッド内で完結）。
pub unsafe extern "system" fn worker_thread_entry(param: *mut c_void) -> u32 {
    if param.is_null() {
        return 1;
    }
    let payload = unsafe { Box::from_raw(param.cast::<WorkerStartPayload>()) };
    let WorkerStartPayload {
        shared,
        config,
        build_source,
    } = *payload;

    let _com_scope = match ComScope::enter_mta() {
        Ok(scope) => scope,
        Err(err) => {
            shared.publish_init_err(err);
            return 0;
        }
    };

    let mut session = match open_wasapi_session(&config, build_source) {
        Ok(session) => session,
        Err(err) => {
            shared.publish_init_err(err);
            return 0;
        }
    };

    let stream_fmt = session.stream_format;
    let meta = session.opened_meta.clone();
    shared.publish_init_ok(stream_fmt, meta);
    run_render_loop(&mut session, &shared);
    drop(session);
    0
}
