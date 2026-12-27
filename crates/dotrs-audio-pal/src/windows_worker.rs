use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use crate::backend::{
    PalBackendStatus, PalDriveMode, PalError, PalFrameSource, PalHardwareConfig, PalSampleFormat,
    PalSourceFactory, PalStreamFormat,
};
use crate::windows_com::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    CLSCTX_ALL, CLSID_MM_DEVICE_ENUMERATOR, CoCreateInstance, CoTaskMemGuard, ComPtr, ComScope,
    E_CONSOLE, E_RENDER, HandleGuard, IAudioClientVtbl, IAudioRenderClientVtbl, IID_IAUDIO_CLIENT,
    IID_IAUDIO_RENDER_CLIENT, IID_IMM_DEVICE_ENUMERATOR, IMMDeviceEnumeratorVtbl, IMMDeviceVtbl,
    INFINITE, WaitForMultipleObjects, hr_succeeded, map_hresult_to_pal_error,
};
use crate::windows_format::{ParsedMixFormat, encode_f32_to_device_bytes, parse_mix_format_ptr};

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
const INIT_ERR_DEVICE_UNAVAILABLE: u8 = 3;
const INIT_ERR_INVALID_CONFIG: u8 = 4;
const INIT_ERR_QUOTA_EXCEEDED: u8 = 5;
const INIT_ERR_STREAM_DISCONNECTED: u8 = 6;
const INIT_ERR_UNSUPPORTED_FORMAT: u8 = 7;

const SAMPLE_FMT_F32: u8 = 0;
const SAMPLE_FMT_I16: u8 = 1;
const SAMPLE_FMT_I24: u8 = 2;
const SAMPLE_FMT_I32: u8 = 3;

const MIN_BUFFER_HNS: i64 = 200_000;
const MAX_BUFFER_HNS: i64 = 20_000_000;
const DEFAULT_PERIOD_HNS: i64 = 100_000;
const WATCHDOG_TIMEOUT_MS: u32 = 100;

/// メインスレッドと WASAPI 専用ワーカースレッド間の Lock-Free 共有状態です。
pub struct WindowsSharedState {
    init_code: AtomicU8,
    init_rate: AtomicU32,
    init_channels: AtomicU16,
    init_sample_fmt: AtomicU8,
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
            desired_command: AtomicU8::new(CMD_RUN),
            worker_status: AtomicU8::new(STATUS_RUNNING),
            rendered_frames: AtomicU64::new(0),
            init_event,
            control_event,
            ack_event,
        })
    }

    pub(crate) fn publish_init_ok(&self, fmt: PalStreamFormat) {
        let code = match fmt.sample_format() {
            PalSampleFormat::F32 => SAMPLE_FMT_F32,
            PalSampleFormat::I16 => SAMPLE_FMT_I16,
            PalSampleFormat::I24 => SAMPLE_FMT_I24,
            PalSampleFormat::I32 => SAMPLE_FMT_I32,
        };
        self.init_rate.store(fmt.sample_rate(), Ordering::Relaxed);
        self.init_channels.store(fmt.channels(), Ordering::Relaxed);
        self.init_sample_fmt.store(code, Ordering::Relaxed);
        self.init_code.store(INIT_OK, Ordering::Release);
        self.init_event.set();
    }

    pub(crate) fn publish_init_err(&self, err: PalError) {
        let code = match err {
            PalError::BackendUnavailable => INIT_ERR_BACKEND_UNAVAILABLE,
            PalError::DeviceUnavailable => INIT_ERR_DEVICE_UNAVAILABLE,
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

    /// ワーカースレッドの初期化完了を同期待機して確定形式またはエラーを返します。
    pub fn wait_init_result(&self) -> Result<PalStreamFormat, PalError> {
        self.wait_init_result_timeout(INFINITE)
    }

    /// 指定タイムアウト（ms）上限でワーカースレッドの初期化完了を待機します。
    pub fn wait_init_result_timeout(&self, timeout_ms: u32) -> Result<PalStreamFormat, PalError> {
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
                Ok(PalStreamFormat::new(
                    self.init_rate.load(Ordering::Relaxed),
                    self.init_channels.load(Ordering::Relaxed),
                    sample_fmt,
                ))
            }
            INIT_ERR_BACKEND_UNAVAILABLE => Err(PalError::BackendUnavailable),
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

pub(crate) fn compute_buffer_duration_hns(
    requested_frames: usize,
    sample_rate: u32,
    default_period_hns: i64,
) -> i64 {
    let rate = sample_rate.max(1) as u128;
    let req_hns_raw = (requested_frames as u128).saturating_mul(10_000_000) / rate;
    let req_hns = i64::try_from(req_hns_raw).unwrap_or(MAX_BUFFER_HNS);
    let min_from_period = default_period_hns.saturating_mul(2).max(MIN_BUFFER_HNS);
    req_hns
        .max(min_from_period)
        .clamp(MIN_BUFFER_HNS, MAX_BUFFER_HNS)
}

fn compute_poll_interval_ms(default_period_hns: i64, period_ok: bool) -> u32 {
    if !period_ok || default_period_hns <= 0 {
        return 5;
    }
    let half_ms = default_period_hns / 20_000;
    half_ms.clamp(1, 10) as u32
}

struct ActiveSession {
    client: ComPtr<IAudioClientVtbl>,
    render_client: ComPtr<IAudioRenderClientVtbl>,
    buffer_event: Option<HandleGuard>,
    poll_ms: u32,
    buffer_frames: u32,
    mix: ParsedMixFormat,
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

    let mut raw_device: *mut c_void = core::ptr::null_mut();
    let hr = unsafe {
        (enumerator.vtbl().get_default_audio_endpoint)(
            enumerator.as_ptr(),
            E_RENDER,
            E_CONSOLE,
            &mut raw_device,
        )
    };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }
    let device =
        ComPtr::<IMMDeviceVtbl>::from_raw(raw_device).ok_or(PalError::DeviceUnavailable)?;

    let mut raw_client: *mut c_void = core::ptr::null_mut();
    let hr = unsafe {
        (device.vtbl().activate)(
            device.as_ptr(),
            &IID_IAUDIO_CLIENT,
            CLSCTX_ALL,
            core::ptr::null_mut(),
            &mut raw_client,
        )
    };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }
    let client =
        ComPtr::<IAudioClientVtbl>::from_raw(raw_client).ok_or(PalError::DeviceUnavailable)?;

    let mut raw_mix_fmt: *mut c_void = core::ptr::null_mut();
    let hr = unsafe { (client.vtbl().get_mix_format)(client.as_ptr(), &mut raw_mix_fmt) };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }
    let mix_guard = CoTaskMemGuard::from_raw(raw_mix_fmt);
    let mix = unsafe {
        parse_mix_format_ptr(
            mix_guard.as_ptr(),
            config.max_sample_rate(),
            config.max_channels(),
        )?
    };

    let mut default_period_hns: i64 = 0;
    let mut min_period_hns: i64 = 0;
    let period_hr = unsafe {
        (client.vtbl().get_device_period)(
            client.as_ptr(),
            &mut default_period_hns,
            &mut min_period_hns,
        )
    };
    let period_ok = hr_succeeded(period_hr) && default_period_hns > 0;
    let effective_period = if period_ok {
        default_period_hns
    } else {
        DEFAULT_PERIOD_HNS
    };
    let buffer_duration_hns = compute_buffer_duration_hns(
        config.buffer_frames(),
        mix.stream_format.sample_rate(),
        effective_period,
    );

    let (stream_flags, buffer_event) = match config.windows_drive_mode() {
        PalDriveMode::EventAsync => (
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            Some(HandleGuard::create_event(false)?),
        ),
        PalDriveMode::Polling => (0, None),
    };

    let hr = unsafe {
        (client.vtbl().initialize)(
            client.as_ptr(),
            AUDCLNT_SHAREMODE_SHARED,
            stream_flags,
            buffer_duration_hns,
            0,
            mix_guard.as_ptr(),
            core::ptr::null(),
        )
    };
    drop(mix_guard);
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }

    if let Some(ev) = buffer_event.as_ref() {
        let hr = unsafe { (client.vtbl().set_event_handle)(client.as_ptr(), ev.raw()) };
        if !hr_succeeded(hr) {
            return Err(map_hresult_to_pal_error(hr));
        }
    }

    let mut buffer_frames: u32 = 0;
    let hr = unsafe { (client.vtbl().get_buffer_size)(client.as_ptr(), &mut buffer_frames) };
    if !hr_succeeded(hr) || buffer_frames == 0 {
        return Err(PalError::DeviceUnavailable);
    }

    let mut raw_render: *mut c_void = core::ptr::null_mut();
    let hr = unsafe {
        (client.vtbl().get_service)(client.as_ptr(), &IID_IAUDIO_RENDER_CLIENT, &mut raw_render)
    };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }
    let render_client = ComPtr::<IAudioRenderClientVtbl>::from_raw(raw_render)
        .ok_or(PalError::DeviceUnavailable)?;

    let scratch_len = (buffer_frames as usize)
        .checked_mul(mix.stream_format.channels() as usize)
        .ok_or(PalError::QuotaExceeded)?;
    let scratch_f32 = vec![f32::from_bits(0); scratch_len];
    let source = build_source(mix.stream_format)?;

    // 初回バッファを無音でプライミングして起動直後のアンダーランを回避する
    let prime_frames_raw = ((mix.stream_format.sample_rate() as u128)
        .saturating_mul(effective_period as u128)
        / 10_000_000) as u32;
    let prime_frames = prime_frames_raw.clamp(1, buffer_frames);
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

    let hr = unsafe { (client.vtbl().start)(client.as_ptr()) };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }

    Ok(ActiveSession {
        client,
        render_client,
        buffer_event,
        poll_ms: compute_poll_interval_ms(effective_period, period_ok),
        buffer_frames,
        mix,
        source,
        scratch_f32,
    })
}

fn render_available_frames(session: &mut ActiveSession, shared: &WindowsSharedState) -> bool {
    let mut padding: u32 = 0;
    let hr = unsafe {
        (session.client.vtbl().get_current_padding)(session.client.as_ptr(), &mut padding)
    };
    if !hr_succeeded(hr) {
        return false;
    }
    let avail = session.buffer_frames.saturating_sub(padding);
    if avail == 0 || shared.desired_command.load(Ordering::Acquire) != CMD_RUN {
        return true;
    }

    let ch = session.mix.stream_format.channels() as usize;
    let sample_len = match (avail as usize).checked_mul(ch) {
        Some(len) => len,
        None => return false,
    };
    let byte_len = match (avail as usize).checked_mul(session.mix.block_align) {
        Some(len) => len,
        None => return false,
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
    encode_f32_to_device_bytes(session.mix.encoding, f32_slice, out_bytes);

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

    shared.publish_init_ok(session.mix.stream_format);
    run_render_loop(&mut session, &shared);
    drop(session);
    0
}
