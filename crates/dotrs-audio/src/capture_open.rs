use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use dotrs_audio_core::{
    AudioCaptureOptions, AudioDeviceId, AudioErrorKind, AudioQuota, CaptureOverflowPolicy,
    CaptureRingBuffer, CaptureTarget, DeviceDirection, DeviceSelector, PcmFormat, ReconnectMode,
    SampleFormat, ShareMode,
};
use dotrs_audio_pal::{
    PalCaptureBackend, PalCaptureConfig, PalCaptureSink, PalCaptureSinkFactory, PalError,
};

use crate::capture_pipeline::{
    CapturePipeline, from_pal_share_mode, parse_device_id_opt, to_pal_capture_mode,
    to_pal_device_selector, to_pal_drive_mode, to_pal_format, to_pal_linux_policy,
    to_pal_share_mode,
};

pub(crate) struct OpenedCaptureEndpoint {
    pub(crate) backend: PalCaptureBackend,
    pub(crate) device_format: PcmFormat,
    pub(crate) local_pipeline: Option<CapturePipeline>,
    pub(crate) active_target: CaptureTarget,
    pub(crate) active_device_id: Option<AudioDeviceId>,
    pub(crate) active_device_name: Option<String>,
    pub(crate) effective_share_mode: ShareMode,
    pub(crate) hardware_buffer_frames: Option<u32>,
    pub(crate) virtual_epoch: Option<u64>,
}

fn prepare_local_pipeline(
    existing: Option<CapturePipeline>,
    device_format: PcmFormat,
    app_format: PcmFormat,
    quota: &AudioQuota,
    declick_frames: usize,
    input_gain: f32,
    overflow_policy: CaptureOverflowPolicy,
    ring: &Arc<CaptureRingBuffer>,
) -> Result<CapturePipeline, PalError> {
    match existing {
        Some(mut p) => {
            p.reconfigure(device_format, app_format, quota, declick_frames)
                .map_err(|_| PalError::InvalidConfig)?;
            Ok(p)
        }
        None => CapturePipeline::create(
            device_format,
            app_format,
            quota,
            declick_frames,
            input_gain,
            overflow_policy,
            Arc::clone(ring),
        )
        .map_err(|_| PalError::InvalidConfig),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_capture_endpoint_for_selector(
    options: &AudioCaptureOptions,
    selector: &DeviceSelector,
    app_format: PcmFormat,
    initial_device_format: PcmFormat,
    quota: &AudioQuota,
    declick_frames: usize,
    input_gain: f32,
    overflow_policy: CaptureOverflowPolicy,
    ring: &Arc<CaptureRingBuffer>,
    existing_pipeline: Option<CapturePipeline>,
) -> Result<OpenedCaptureEndpoint, PalError> {
    if let Some(bus) = options.virtual_bus() {
        let (info, epoch) = bus
            .resolve_device(DeviceDirection::Capture, selector)
            .map_err(|e| match e.kind() {
                AudioErrorKind::DeviceNotFound => PalError::DeviceNotFound,
                _ => PalError::DeviceUnavailable,
            })?;
        let rate = info
            .preferred_sample_rate()
            .unwrap_or(initial_device_format.sample_rate());
        let ch = info
            .preferred_channels()
            .unwrap_or(initial_device_format.channels());
        let dev_fmt = PcmFormat::create_with_quota(rate, ch, SampleFormat::F32, quota)
            .map_err(|_| PalError::QuotaExceeded)?;
        let pipe = prepare_local_pipeline(
            existing_pipeline,
            dev_fmt,
            app_format,
            quota,
            declick_frames,
            input_gain,
            overflow_policy,
            ring,
        )?;
        let max_mem = quota
            .max_capture_memory_frames()
            .checked_mul(ch as usize)
            .ok_or(PalError::QuotaExceeded)?;
        let eff_share = if options.windows().share_mode() == ShareMode::Exclusive
            && info.supports_exclusive()
        {
            ShareMode::Exclusive
        } else {
            ShareMode::Shared
        };
        return Ok(OpenedCaptureEndpoint {
            backend: PalCaptureBackend::new_memory(to_pal_format(dev_fmt), max_mem),
            device_format: dev_fmt,
            local_pipeline: Some(pipe),
            active_target: CaptureTarget::Memory,
            active_device_id: Some(info.id().clone()),
            active_device_name: Some(String::from(info.name())),
            effective_share_mode: eff_share,
            hardware_buffer_frames: None,
            virtual_epoch: Some(epoch),
        });
    }

    let initial_pal_fmt = to_pal_format(initial_device_format);
    let max_memory_samples = quota
        .max_capture_memory_frames()
        .checked_mul(initial_device_format.channels() as usize)
        .ok_or(PalError::QuotaExceeded)?;

    match options.target() {
        CaptureTarget::Memory => {
            let pipe = prepare_local_pipeline(
                existing_pipeline,
                initial_device_format,
                app_format,
                quota,
                declick_frames,
                input_gain,
                overflow_policy,
                ring,
            )?;
            Ok(OpenedCaptureEndpoint {
                backend: PalCaptureBackend::new_memory(initial_pal_fmt, max_memory_samples),
                device_format: initial_device_format,
                local_pipeline: Some(pipe),
                active_target: CaptureTarget::Memory,
                active_device_id: AudioDeviceId::create("memory:capture").ok(),
                active_device_name: Some(String::from("Virtual Memory Capture")),
                effective_share_mode: ShareMode::Shared,
                hardware_buffer_frames: None,
                virtual_epoch: None,
            })
        }
        CaptureTarget::Null => {
            let pipe = prepare_local_pipeline(
                existing_pipeline,
                initial_device_format,
                app_format,
                quota,
                declick_frames,
                input_gain,
                overflow_policy,
                ring,
            )?;
            Ok(OpenedCaptureEndpoint {
                backend: PalCaptureBackend::new_null(initial_pal_fmt),
                device_format: initial_device_format,
                local_pipeline: Some(pipe),
                active_target: CaptureTarget::Null,
                active_device_id: AudioDeviceId::create("null:capture").ok(),
                active_device_name: Some(String::from("Virtual Null Capture")),
                effective_share_mode: ShareMode::Shared,
                hardware_buffer_frames: None,
                virtual_epoch: None,
            })
        }
        CaptureTarget::Hardware => {
            let _win_backend = options.windows().backend();
            let hw_cfg = PalCaptureConfig::new(
                initial_pal_fmt,
                ring.capacity_frames(),
                to_pal_drive_mode(options.effective_windows_drive_mode()),
                to_pal_share_mode(options.windows().share_mode()),
                to_pal_capture_mode(options.effective_windows_capture_mode()),
                to_pal_drive_mode(options.effective_linux_drive_mode()),
                to_pal_linux_policy(options.linux().backend()),
                to_pal_capture_mode(options.effective_linux_capture_mode()),
            )
            .with_device_selector(to_pal_device_selector(selector))
            .with_windows_exclusive_period_micros(options.windows().exclusive_period_micros())
            .with_windows_exclusive_fallback_to_shared(
                options.windows().exclusive_fallback_to_shared(),
            )
            .with_quota_limits(quota.max_sample_rate(), quota.max_channels());

            let factory_ring = Arc::clone(ring);
            let factory_quota = *quota;
            let factory: PalCaptureSinkFactory = Box::new(move |actual_pal_fmt| {
                let actual_fmt = PcmFormat::create_with_quota(
                    actual_pal_fmt.sample_rate(),
                    actual_pal_fmt.channels(),
                    SampleFormat::F32,
                    &factory_quota,
                )
                .map_err(|_| PalError::QuotaExceeded)?;
                let pipe = CapturePipeline::create(
                    actual_fmt,
                    app_format,
                    &factory_quota,
                    declick_frames,
                    input_gain,
                    overflow_policy,
                    factory_ring,
                )
                .map_err(|_| PalError::InvalidConfig)?;
                Ok(Box::new(pipe) as Box<dyn PalCaptureSink>)
            });

            let hw_backend = PalCaptureBackend::open_hardware_with_sink(&hw_cfg, factory)?;
            let actual_pal = hw_backend.format();
            let actual_fmt = PcmFormat::create_with_quota(
                actual_pal.sample_rate(),
                actual_pal.channels(),
                SampleFormat::F32,
                quota,
            )
            .map_err(|_| PalError::QuotaExceeded)?;
            let meta = hw_backend.opened_meta();
            Ok(OpenedCaptureEndpoint {
                backend: hw_backend,
                device_format: actual_fmt,
                local_pipeline: None,
                active_target: CaptureTarget::Hardware,
                active_device_id: parse_device_id_opt(meta.device_id),
                active_device_name: meta.device_name,
                effective_share_mode: from_pal_share_mode(meta.effective_share_mode),
                hardware_buffer_frames: meta.hardware_buffer_frames,
                virtual_epoch: None,
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_capture_endpoint_by_reconnect_mode(
    mode: ReconnectMode,
    options: &AudioCaptureOptions,
    app_format: PcmFormat,
    quota: &AudioQuota,
    declick_frames: usize,
    input_gain: f32,
    overflow_policy: CaptureOverflowPolicy,
    ring: &Arc<CaptureRingBuffer>,
    existing_pipeline: Option<CapturePipeline>,
) -> Result<OpenedCaptureEndpoint, PalError> {
    let initial_fmt = match options.simulated_device_format() {
        Some((r, c)) => {
            PcmFormat::create_with_quota(r, c, SampleFormat::F32, quota).unwrap_or(app_format)
        }
        None => app_format,
    };
    let primary = options.device().clone();
    match mode {
        ReconnectMode::Disabled => Err(PalError::DeviceUnavailable),
        ReconnectMode::SameDevice => open_capture_endpoint_for_selector(
            options,
            &primary,
            app_format,
            initial_fmt,
            quota,
            declick_frames,
            input_gain,
            overflow_policy,
            ring,
            existing_pipeline,
        ),
        ReconnectMode::SystemDefaultOnly => open_capture_endpoint_for_selector(
            options,
            &DeviceSelector::SystemDefault,
            app_format,
            initial_fmt,
            quota,
            declick_frames,
            input_gain,
            overflow_policy,
            ring,
            existing_pipeline,
        ),
        ReconnectMode::SameDeviceThenDefault => {
            match open_capture_endpoint_for_selector(
                options,
                &primary,
                app_format,
                initial_fmt,
                quota,
                declick_frames,
                input_gain,
                overflow_policy,
                ring,
                existing_pipeline,
            ) {
                Ok(ep) => Ok(ep),
                Err(err) if primary == DeviceSelector::SystemDefault => Err(err),
                Err(_) => open_capture_endpoint_for_selector(
                    options,
                    &DeviceSelector::SystemDefault,
                    app_format,
                    initial_fmt,
                    quota,
                    declick_frames,
                    input_gain,
                    overflow_policy,
                    ring,
                    None,
                ),
            }
        }
    }
}
