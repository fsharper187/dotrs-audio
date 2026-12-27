use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::Ordering;

use crate::backend::{PalDriveMode, PalError};
use crate::capture::{PalCaptureConfig, PalCaptureMode, PalCaptureSink, PalCaptureSinkFactory};
use crate::windows_com::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_S_BUFFER_EMPTY, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK, CLSCTX_ALL,
    CLSID_MM_DEVICE_ENUMERATOR, CoCreateInstance, CoTaskMemGuard, ComPtr, ComScope, E_CAPTURE,
    E_CONSOLE, E_INVALIDARG, E_RENDER, HandleGuard, IAudioCaptureClientVtbl, IAudioClientVtbl,
    IID_IAUDIO_CAPTURE_CLIENT, IID_IAUDIO_CLIENT, IID_IMM_DEVICE_ENUMERATOR,
    IMMDeviceEnumeratorVtbl, IMMDeviceVtbl, WaitForMultipleObjects, hr_succeeded,
    map_hresult_to_pal_error,
};
use crate::windows_format::{ParsedMixFormat, decode_device_bytes_to_f32, parse_mix_format_ptr};
use crate::windows_worker::{
    CMD_PAUSE, CMD_RUN, CMD_STOP, STATUS_CLOSED, STATUS_DISCONNECTED, STATUS_PAUSED,
    STATUS_RUNNING, WindowsSharedState, compute_buffer_duration_hns,
};

const DEFAULT_PERIOD_HNS: i64 = 100_000;
const EVENT_WAIT_TIMEOUT_MS: u32 = 20;
const MIN_SCRATCH_FRAMES: usize = 512;
const MAX_SCRATCH_FRAMES: usize = 16_384;

/// 録音ワーカースレッドへ渡す初期化パラメータ束です。
pub struct CaptureWorkerStartPayload {
    pub shared: Arc<WindowsSharedState>,
    pub config: PalCaptureConfig,
    pub build_sink: PalCaptureSinkFactory,
}

fn compute_capture_poll_ms(default_period_hns: i64, period_ok: bool) -> u32 {
    if !period_ok || default_period_hns <= 0 {
        return 5;
    }
    let half_ms = default_period_hns / 20_000;
    half_ms.clamp(2, 10) as u32
}

fn activate_audio_client(
    device: &ComPtr<IMMDeviceVtbl>,
) -> Result<ComPtr<IAudioClientVtbl>, PalError> {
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
    ComPtr::<IAudioClientVtbl>::from_raw(raw_client).ok_or(PalError::DeviceUnavailable)
}

struct ActiveCaptureSession {
    client: ComPtr<IAudioClientVtbl>,
    capture_client: ComPtr<IAudioCaptureClientVtbl>,
    buffer_event: Option<HandleGuard>,
    poll_ms: u32,
    scratch_frames: usize,
    mix: ParsedMixFormat,
    sink: Box<dyn PalCaptureSink>,
    scratch_f32: Vec<f32>,
}

fn init_capture_client(
    device: &ComPtr<IMMDeviceVtbl>,
    config: &PalCaptureConfig,
) -> Result<
    (
        ComPtr<IAudioClientVtbl>,
        ParsedMixFormat,
        Option<HandleGuard>,
        u32,
    ),
    PalError,
> {
    let capture_mode = config.windows_capture_mode();
    let base_flags = match capture_mode {
        PalCaptureMode::Microphone => 0u32,
        PalCaptureMode::Loopback => AUDCLNT_STREAMFLAGS_LOOPBACK,
    };

    let mut client = activate_audio_client(device)?;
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
    let poll_ms = compute_capture_poll_ms(effective_period, period_ok);

    let (want_event, buffer_event) = match config.windows_drive_mode() {
        PalDriveMode::EventAsync => (true, Some(HandleGuard::create_event(false)?)),
        PalDriveMode::Polling => (false, None),
    };
    let stream_flags = if want_event {
        base_flags | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
    } else {
        base_flags
    };

    let init_hr = unsafe {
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

    let active_event = if hr_succeeded(init_hr) {
        if let Some(ev) = buffer_event.as_ref() {
            let ev_hr = unsafe { (client.vtbl().set_event_handle)(client.as_ptr(), ev.raw()) };
            if !hr_succeeded(ev_hr) {
                drop(mix_guard);
                return Err(map_hresult_to_pal_error(ev_hr));
            }
        }
        buffer_event
    } else if capture_mode == PalCaptureMode::Loopback && want_event && init_hr == E_INVALIDARG {
        // 一部ドライバは LOOPBACK | EVENTCALLBACK を拒否するため、同一デバイスから再アクティベートして退避する
        drop(client);
        client = activate_audio_client(device)?;
        let retry_hr = unsafe {
            (client.vtbl().initialize)(
                client.as_ptr(),
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                buffer_duration_hns,
                0,
                mix_guard.as_ptr(),
                core::ptr::null(),
            )
        };
        if !hr_succeeded(retry_hr) {
            drop(mix_guard);
            return Err(map_hresult_to_pal_error(retry_hr));
        }
        None
    } else {
        drop(mix_guard);
        return Err(map_hresult_to_pal_error(init_hr));
    };

    drop(mix_guard);
    Ok((client, mix, active_event, poll_ms))
}

fn open_wasapi_capture_session(
    config: &PalCaptureConfig,
    build_sink: PalCaptureSinkFactory,
) -> Result<ActiveCaptureSession, PalError> {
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

    let data_flow = match config.windows_capture_mode() {
        PalCaptureMode::Microphone => E_CAPTURE,
        PalCaptureMode::Loopback => E_RENDER,
    };
    let mut raw_device: *mut c_void = core::ptr::null_mut();
    let hr = unsafe {
        (enumerator.vtbl().get_default_audio_endpoint)(
            enumerator.as_ptr(),
            data_flow,
            E_CONSOLE,
            &mut raw_device,
        )
    };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }
    let device =
        ComPtr::<IMMDeviceVtbl>::from_raw(raw_device).ok_or(PalError::DeviceUnavailable)?;

    let (client, mix, buffer_event, poll_ms) = init_capture_client(&device, config)?;

    let mut buffer_frames: u32 = 0;
    let hr = unsafe { (client.vtbl().get_buffer_size)(client.as_ptr(), &mut buffer_frames) };
    if !hr_succeeded(hr) || buffer_frames == 0 {
        return Err(PalError::DeviceUnavailable);
    }

    let mut raw_capture: *mut c_void = core::ptr::null_mut();
    let hr = unsafe {
        (client.vtbl().get_service)(
            client.as_ptr(),
            &IID_IAUDIO_CAPTURE_CLIENT,
            &mut raw_capture,
        )
    };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }
    let capture_client = ComPtr::<IAudioCaptureClientVtbl>::from_raw(raw_capture)
        .ok_or(PalError::DeviceUnavailable)?;

    let dev_ch = mix.stream_format.channels() as usize;
    let scratch_frames = (buffer_frames as usize).clamp(MIN_SCRATCH_FRAMES, MAX_SCRATCH_FRAMES);
    let scratch_len = scratch_frames
        .checked_mul(dev_ch)
        .ok_or(PalError::QuotaExceeded)?;
    let scratch_f32 = vec![f32::from_bits(0); scratch_len];

    let sink = build_sink(mix.stream_format)?;

    let hr = unsafe { (client.vtbl().start)(client.as_ptr()) };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }

    Ok(ActiveCaptureSession {
        client,
        capture_client,
        buffer_event,
        poll_ms,
        scratch_frames,
        mix,
        sink,
        scratch_f32,
    })
}

fn push_silent_frames(session: &mut ActiveCaptureSession, total_frames: u32) -> bool {
    let dev_ch = session.mix.stream_format.channels() as usize;
    let mut remaining = total_frames as usize;
    while remaining > 0 {
        let batch_frames = remaining.min(session.scratch_frames);
        let Some(sample_len) = batch_frames.checked_mul(dev_ch) else {
            return false;
        };
        let Some(out_slice) = session.scratch_f32.get_mut(..sample_len) else {
            return false;
        };
        for sample in out_slice.iter_mut() {
            *sample = f32::from_bits(0);
        }
        session.sink.push_frames_f32(out_slice);
        remaining = remaining.saturating_sub(batch_frames);
    }
    true
}

fn push_decoded_frames(
    session: &mut ActiveCaptureSession,
    data_ptr: *const u8,
    total_frames: u32,
) -> bool {
    let dev_ch = session.mix.stream_format.channels() as usize;
    let block_align = session.mix.block_align;
    let Some(total_bytes) = (total_frames as usize).checked_mul(block_align) else {
        return false;
    };
    let raw_bytes = unsafe { core::slice::from_raw_parts(data_ptr, total_bytes) };

    let mut remaining = total_frames as usize;
    let mut byte_offset = 0usize;
    while remaining > 0 {
        let batch_frames = remaining.min(session.scratch_frames);
        let Some(batch_bytes) = batch_frames.checked_mul(block_align) else {
            return false;
        };
        let Some(next_offset) = byte_offset.checked_add(batch_bytes) else {
            return false;
        };
        let Some(sample_len) = batch_frames.checked_mul(dev_ch) else {
            return false;
        };
        let Some(in_slice) = raw_bytes.get(byte_offset..next_offset) else {
            return false;
        };
        let Some(out_slice) = session.scratch_f32.get_mut(..sample_len) else {
            return false;
        };
        decode_device_bytes_to_f32(
            session.mix.encoding,
            session.mix.valid_bits_per_sample,
            in_slice,
            out_slice,
        );
        session.sink.push_frames_f32(out_slice);
        byte_offset = next_offset;
        remaining = remaining.saturating_sub(batch_frames);
    }
    true
}

fn drain_available_packets(
    session: &mut ActiveCaptureSession,
    shared: &WindowsSharedState,
) -> bool {
    loop {
        if shared.desired_command.load(Ordering::Acquire) != CMD_RUN {
            return true;
        }
        let mut packet_frames: u32 = 0;
        let hr = unsafe {
            (session.capture_client.vtbl().get_next_packet_size)(
                session.capture_client.as_ptr(),
                &mut packet_frames,
            )
        };
        if !hr_succeeded(hr) {
            return false;
        }
        if packet_frames == 0 {
            return true;
        }

        let mut data_ptr: *mut u8 = core::ptr::null_mut();
        let mut frames_to_read: u32 = 0;
        let mut flags: u32 = 0;
        let mut dev_pos: u64 = 0;
        let mut qpc_pos: u64 = 0;
        let hr = unsafe {
            (session.capture_client.vtbl().get_buffer)(
                session.capture_client.as_ptr(),
                &mut data_ptr,
                &mut frames_to_read,
                &mut flags,
                &mut dev_pos,
                &mut qpc_pos,
            )
        };
        if hr == AUDCLNT_S_BUFFER_EMPTY {
            return true;
        }
        if !hr_succeeded(hr) {
            return false;
        }
        if frames_to_read == 0 {
            let _ = unsafe {
                (session.capture_client.vtbl().release_buffer)(session.capture_client.as_ptr(), 0)
            };
            return true;
        }

        // 不連続・タイムスタンプ異常フラグはストリーム異常終了とせず通常どおり継続する
        let _ignored_flags =
            flags & (AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY | AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR);
        let is_silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0 || data_ptr.is_null();
        let push_ok = if is_silent {
            push_silent_frames(session, frames_to_read)
        } else {
            push_decoded_frames(session, data_ptr.cast_const(), frames_to_read)
        };

        let rel_hr = unsafe {
            (session.capture_client.vtbl().release_buffer)(
                session.capture_client.as_ptr(),
                frames_to_read,
            )
        };
        if !push_ok || !hr_succeeded(rel_hr) {
            return false;
        }
        shared
            .rendered_frames
            .fetch_add(frames_to_read as u64, Ordering::Release);
    }
}

fn run_capture_loop(session: &mut ActiveCaptureSession, shared: &WindowsSharedState) {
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
            let _ = shared.control_event.wait(EVENT_WAIT_TIMEOUT_MS);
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

        if !drain_available_packets(session, shared) {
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
            let _ =
                unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, EVENT_WAIT_TIMEOUT_MS) };
        } else {
            let _ = shared.control_event.wait(session.poll_ms);
        }
    }
}

/// WASAPI 録音専用ワーカースレッドエントリポイントです（COM 全操作を本スレッド内で完結）。
pub unsafe extern "system" fn capture_worker_thread_entry(param: *mut c_void) -> u32 {
    if param.is_null() {
        return 1;
    }
    let payload = unsafe { Box::from_raw(param.cast::<CaptureWorkerStartPayload>()) };
    let CaptureWorkerStartPayload {
        shared,
        config,
        build_sink,
    } = *payload;

    let _com_scope = match ComScope::enter_mta() {
        Ok(scope) => scope,
        Err(err) => {
            shared.publish_init_err(err);
            return 0;
        }
    };

    let mut session = match open_wasapi_capture_session(&config, build_sink) {
        Ok(session) => session,
        Err(err) => {
            shared.publish_init_err(err);
            return 0;
        }
    };

    shared.publish_init_ok(session.mix.stream_format);
    run_capture_loop(&mut session, &shared);
    drop(session);
    0
}
