use core::ffi::c_void;

use crate::backend::{PalDriveMode, PalError, PalShareMode, PalStreamFormat};
use crate::exclusive_negotiator::{
    ExclusiveDriverOps, ExclusiveFormatCandidate, ExclusiveRequest, negotiate_exclusive_client,
};
use crate::pcm_pack::PcmPackFormat;
use crate::windows_com::{
    AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, CLSCTX_ALL, CoTaskMemGuard, ComPtr, HandleGuard,
    IAudioClientVtbl, IID_IAUDIO_CLIENT, IMMDeviceVtbl, S_OK, hr_succeeded,
    map_hresult_to_pal_error,
};
use crate::windows_format::{DeviceWireEncoding, ParsedMixFormat, parse_mix_format_ptr};

const DEFAULT_PERIOD_HNS: i64 = 100_000;
const MIN_SHARED_BUFFER_HNS: i64 = 200_000;
const MAX_SHARED_BUFFER_HNS: i64 = 20_000_000;

/// 共有・排他いずれかのフォーマットで初期化されたクライアント結果です。
pub(crate) struct InitializedWasapiClient {
    pub(crate) client: ComPtr<IAudioClientVtbl>,
    pub(crate) effective_share_mode: PalShareMode,
    pub(crate) buffer_frames: u32,
    pub(crate) buffer_event: Option<HandleGuard>,
    pub(crate) effective_period_hns: i64,
    pub(crate) period_ok: bool,
    pub(crate) stream_format: PalStreamFormat,
    pub(crate) block_align: usize,
    pub(crate) exclusive_pack: Option<PcmPackFormat>,
    pub(crate) shared_mix: Option<ParsedMixFormat>,
}

pub(crate) fn activate_client(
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

fn compute_shared_duration_hns(
    requested_frames: usize,
    sample_rate: u32,
    default_period_hns: i64,
) -> i64 {
    let rate = sample_rate.max(1) as u128;
    let req_hns_raw = (requested_frames as u128).saturating_mul(10_000_000) / rate;
    let req_hns = i64::try_from(req_hns_raw).unwrap_or(MAX_SHARED_BUFFER_HNS);
    let min_from_period = default_period_hns
        .saturating_mul(2)
        .max(MIN_SHARED_BUFFER_HNS);
    req_hns
        .max(min_from_period)
        .clamp(MIN_SHARED_BUFFER_HNS, MAX_SHARED_BUFFER_HNS)
}

pub(crate) fn open_shared_client(
    device: &ComPtr<IMMDeviceVtbl>,
    requested_buffer_frames: usize,
    drive_mode: PalDriveMode,
    is_loopback: bool,
    max_sample_rate: u32,
    max_channels: u16,
) -> Result<InitializedWasapiClient, PalError> {
    let mut client = activate_client(device)?;
    let mut raw_mix_fmt: *mut c_void = core::ptr::null_mut();
    let hr = unsafe { (client.vtbl().get_mix_format)(client.as_ptr(), &mut raw_mix_fmt) };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }
    let mix_guard = CoTaskMemGuard::from_raw(raw_mix_fmt);
    let mix = unsafe { parse_mix_format_ptr(mix_guard.as_ptr(), max_sample_rate, max_channels)? };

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
    let buffer_duration_hns = compute_shared_duration_hns(
        requested_buffer_frames,
        mix.stream_format.sample_rate(),
        effective_period,
    );

    let base_flags = if is_loopback {
        AUDCLNT_STREAMFLAGS_LOOPBACK
    } else {
        0
    };
    let (want_event, buffer_event) = match drive_mode {
        PalDriveMode::EventAsync => (true, Some(HandleGuard::create_event(false)?)),
        PalDriveMode::Polling => (false, None),
    };
    let flags = if want_event {
        base_flags | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
    } else {
        base_flags
    };

    let init_hr = unsafe {
        (client.vtbl().initialize)(
            client.as_ptr(),
            AUDCLNT_SHAREMODE_SHARED,
            flags,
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
    } else if is_loopback && want_event && init_hr == (0x8007_0057u32 as i32) {
        drop(client);
        client = activate_client(device)?;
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

    let mut buffer_frames: u32 = 0;
    let hr = unsafe { (client.vtbl().get_buffer_size)(client.as_ptr(), &mut buffer_frames) };
    if !hr_succeeded(hr) || buffer_frames == 0 {
        return Err(PalError::DeviceUnavailable);
    }

    let exclusive_pack = if mix.encoding == DeviceWireEncoding::Float32 {
        Some(PcmPackFormat::Float32)
    } else {
        None
    };

    Ok(InitializedWasapiClient {
        client,
        effective_share_mode: PalShareMode::Shared,
        buffer_frames,
        buffer_event: active_event,
        effective_period_hns: effective_period,
        period_ok,
        stream_format: mix.stream_format,
        block_align: mix.block_align,
        exclusive_pack,
        shared_mix: Some(mix),
    })
}

struct WasapiExclusiveDriver<'a> {
    device: &'a ComPtr<IMMDeviceVtbl>,
    client: Option<ComPtr<IAudioClientVtbl>>,
    event: Option<HandleGuard>,
    requested_buffer_frames: usize,
    drive_mode: PalDriveMode,
    is_loopback: bool,
    max_sample_rate: u32,
    max_channels: u16,
    shared_fallback_result: Option<InitializedWasapiClient>,
}

impl ExclusiveDriverOps for WasapiExclusiveDriver<'_> {
    fn query_device_period(&mut self) -> (i64, i64) {
        let Some(client) = self.client.as_ref() else {
            return (DEFAULT_PERIOD_HNS, DEFAULT_PERIOD_HNS);
        };
        let mut def_hns: i64 = 0;
        let mut min_hns: i64 = 0;
        let hr = unsafe {
            (client.vtbl().get_device_period)(client.as_ptr(), &mut def_hns, &mut min_hns)
        };
        if hr_succeeded(hr) {
            (def_hns, min_hns)
        } else {
            (DEFAULT_PERIOD_HNS, DEFAULT_PERIOD_HNS)
        }
    }

    fn is_format_supported_exclusive(&mut self, candidate: &ExclusiveFormatCandidate) -> bool {
        let Some(client) = self.client.as_ref() else {
            return false;
        };
        // 排他モードでは第 3 引数 ppClosestMatch に必ず NULL を渡す
        let hr = unsafe {
            (client.vtbl().is_format_supported)(
                client.as_ptr(),
                AUDCLNT_SHAREMODE_EXCLUSIVE,
                candidate.blob.as_bytes().as_ptr().cast::<c_void>(),
                core::ptr::null_mut(),
            )
        };
        hr == S_OK
    }

    fn initialize_exclusive(
        &mut self,
        candidate: &ExclusiveFormatCandidate,
        event_async: bool,
        buffer_hns: i64,
        periodicity_hns: i64,
    ) -> i32 {
        let Some(client) = self.client.as_ref() else {
            return 0x8007_0005u32 as i32;
        };
        let flags = if event_async {
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        } else {
            0
        };
        unsafe {
            (client.vtbl().initialize)(
                client.as_ptr(),
                AUDCLNT_SHAREMODE_EXCLUSIVE,
                flags,
                buffer_hns,
                periodicity_hns,
                candidate.blob.as_bytes().as_ptr().cast::<c_void>(),
                core::ptr::null(),
            )
        }
    }

    fn get_buffer_size(&mut self) -> Result<u32, i32> {
        let Some(client) = self.client.as_ref() else {
            return Err(0x8007_0005u32 as i32);
        };
        let mut frames: u32 = 0;
        let hr = unsafe { (client.vtbl().get_buffer_size)(client.as_ptr(), &mut frames) };
        if hr_succeeded(hr) {
            Ok(frames)
        } else {
            Err(hr)
        }
    }

    fn reactivate_client(&mut self) -> Result<(), i32> {
        self.client = None;
        match activate_client(self.device) {
            Ok(new_client) => {
                self.client = Some(new_client);
                Ok(())
            }
            Err(_) => Err(0x8889_000Fu32 as i32),
        }
    }

    fn bind_event_handle(&mut self) -> Result<(), i32> {
        let Some(client) = self.client.as_ref() else {
            return Err(0x8007_0005u32 as i32);
        };
        let ev = match self.event.take() {
            Some(existing) => existing,
            None => HandleGuard::create_event(false).map_err(|_| 0x8007_000Eu32 as i32)?,
        };
        let hr = unsafe { (client.vtbl().set_event_handle)(client.as_ptr(), ev.raw()) };
        if hr_succeeded(hr) {
            self.event = Some(ev);
            Ok(())
        } else {
            Err(hr)
        }
    }

    fn open_shared_fallback(&mut self) -> Result<u32, PalError> {
        self.client = None;
        let shared = open_shared_client(
            self.device,
            self.requested_buffer_frames,
            self.drive_mode,
            self.is_loopback,
            self.max_sample_rate,
            self.max_channels,
        )?;
        let frames = shared.buffer_frames;
        self.shared_fallback_result = Some(shared);
        Ok(frames)
    }
}

/// 共有モードまたは排他モード（整列再試行・共有自動退避付き）で `IAudioClient` を初期化します。
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_wasapi_client(
    device: &ComPtr<IMMDeviceVtbl>,
    requested_format: PalStreamFormat,
    requested_buffer_frames: usize,
    drive_mode: PalDriveMode,
    share_mode: PalShareMode,
    is_loopback: bool,
    exclusive_period_micros: Option<u32>,
    exclusive_fallback_to_shared: bool,
    max_sample_rate: u32,
    max_channels: u16,
) -> Result<InitializedWasapiClient, PalError> {
    if share_mode == PalShareMode::Shared {
        return open_shared_client(
            device,
            requested_buffer_frames,
            drive_mode,
            is_loopback,
            max_sample_rate,
            max_channels,
        );
    }

    let initial_client = if is_loopback {
        None
    } else {
        Some(activate_client(device)?)
    };
    let mut driver = WasapiExclusiveDriver {
        device,
        client: initial_client,
        event: None,
        requested_buffer_frames,
        drive_mode,
        is_loopback,
        max_sample_rate,
        max_channels,
        shared_fallback_result: None,
    };
    let req = ExclusiveRequest {
        sample_rate: requested_format.sample_rate(),
        channels: requested_format.channels(),
        max_sample_rate,
        max_channels,
        drive_mode,
        is_loopback,
        period_micros: exclusive_period_micros,
        fallback_to_shared: exclusive_fallback_to_shared,
    };
    let negotiated = negotiate_exclusive_client(&req, &mut driver)?;
    if negotiated.effective_share_mode == PalShareMode::Shared {
        return driver
            .shared_fallback_result
            .ok_or(PalError::DeviceUnavailable);
    }
    let candidate = negotiated.format.ok_or(PalError::UnsupportedFormat)?;
    let client = driver.client.ok_or(PalError::DeviceUnavailable)?;
    let block_align = candidate.block_align().ok_or(PalError::UnsupportedFormat)?;
    let period_hns = if negotiated.periodicity_hns > 0 {
        negotiated.periodicity_hns
    } else {
        negotiated.buffer_duration_hns.max(DEFAULT_PERIOD_HNS)
    };
    Ok(InitializedWasapiClient {
        client,
        effective_share_mode: PalShareMode::Exclusive,
        buffer_frames: negotiated.buffer_frames,
        buffer_event: driver.event,
        effective_period_hns: period_hns,
        period_ok: period_hns > 0,
        stream_format: candidate.stream_format(),
        block_align,
        exclusive_pack: Some(candidate.pack),
        shared_mix: None,
    })
}
