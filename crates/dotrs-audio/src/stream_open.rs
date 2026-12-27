use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::AtomicU64;
use dotrs_audio_core::{
    AudioDeviceId, AudioErrorKind, AudioOutputOptions, AudioQuota, DeviceDirection, DeviceSelector,
    OutputTarget, PcmFormat, PcmRingBuffer, ReconnectMode, SampleFormat, ShareMode,
};
use dotrs_audio_pal::{PalError, PalFrameSource, PalHardwareConfig, PalSink, PalSourceFactory};

use crate::render_pipeline::{
    RenderPipeline, from_pal_share_mode, parse_device_id_opt, to_pal_device_selector,
    to_pal_drive_mode, to_pal_format, to_pal_linux_policy, to_pal_share_mode,
};

pub(crate) struct OpenedOutputEndpoint {
    pub(crate) sink: PalSink,
    pub(crate) device_format: PcmFormat,
    pub(crate) local_pipeline: Option<RenderPipeline>,
    pub(crate) active_target: OutputTarget,
    pub(crate) active_device_id: Option<AudioDeviceId>,
    pub(crate) active_device_name: Option<String>,
    pub(crate) effective_share_mode: ShareMode,
    pub(crate) hardware_buffer_frames: Option<u32>,
    pub(crate) virtual_epoch: Option<u64>,
}

fn prepare_local_pipeline(
    existing: Option<RenderPipeline>,
    app_format: PcmFormat,
    device_format: PcmFormat,
    quota: &AudioQuota,
    declick_decay_frames: usize,
    ring: &Arc<PcmRingBuffer>,
    underrun_counter: &Arc<AtomicU64>,
) -> Result<RenderPipeline, PalError> {
    match existing {
        Some(mut p) => {
            p.reconfigure(app_format, device_format, quota, declick_decay_frames)
                .map_err(|_| PalError::InvalidConfig)?;
            Ok(p)
        }
        None => RenderPipeline::create(
            app_format,
            device_format,
            quota,
            declick_decay_frames,
            Arc::clone(ring),
            Arc::clone(underrun_counter),
        )
        .map_err(|_| PalError::InvalidConfig),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_output_endpoint_for_selector(
    options: &AudioOutputOptions,
    selector: &DeviceSelector,
    app_format: PcmFormat,
    initial_device_format: PcmFormat,
    quota: &AudioQuota,
    declick_decay_frames: usize,
    ring: &Arc<PcmRingBuffer>,
    underrun_counter: &Arc<AtomicU64>,
    existing_pipeline: Option<RenderPipeline>,
) -> Result<OpenedOutputEndpoint, PalError> {
    if let Some(bus) = options.virtual_bus() {
        let (info, epoch) = bus
            .resolve_device(DeviceDirection::Output, selector)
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
            app_format,
            dev_fmt,
            quota,
            declick_decay_frames,
            ring,
            underrun_counter,
        )?;
        let eff_share = if options.windows().share_mode() == ShareMode::Exclusive
            && info.supports_exclusive()
        {
            ShareMode::Exclusive
        } else {
            ShareMode::Shared
        };
        return Ok(OpenedOutputEndpoint {
            sink: PalSink::new_memory(to_pal_format(dev_fmt)),
            device_format: dev_fmt,
            local_pipeline: Some(pipe),
            active_target: OutputTarget::Memory,
            active_device_id: Some(info.id().clone()),
            active_device_name: Some(String::from(info.name())),
            effective_share_mode: eff_share,
            hardware_buffer_frames: None,
            virtual_epoch: Some(epoch),
        });
    }

    let initial_pal_fmt = to_pal_format(initial_device_format);
    match options.target() {
        OutputTarget::Memory => {
            let pipe = prepare_local_pipeline(
                existing_pipeline,
                app_format,
                initial_device_format,
                quota,
                declick_decay_frames,
                ring,
                underrun_counter,
            )?;
            Ok(OpenedOutputEndpoint {
                sink: PalSink::new_memory(initial_pal_fmt),
                device_format: initial_device_format,
                local_pipeline: Some(pipe),
                active_target: OutputTarget::Memory,
                active_device_id: AudioDeviceId::create("memory:output").ok(),
                active_device_name: Some(String::from("Virtual Memory Output")),
                effective_share_mode: ShareMode::Shared,
                hardware_buffer_frames: None,
                virtual_epoch: None,
            })
        }
        OutputTarget::Null => {
            let pipe = prepare_local_pipeline(
                existing_pipeline,
                app_format,
                initial_device_format,
                quota,
                declick_decay_frames,
                ring,
                underrun_counter,
            )?;
            Ok(OpenedOutputEndpoint {
                sink: PalSink::new_null(initial_pal_fmt),
                device_format: initial_device_format,
                local_pipeline: Some(pipe),
                active_target: OutputTarget::Null,
                active_device_id: AudioDeviceId::create("null:output").ok(),
                active_device_name: Some(String::from("Virtual Null Output")),
                effective_share_mode: ShareMode::Shared,
                hardware_buffer_frames: None,
                virtual_epoch: None,
            })
        }
        OutputTarget::Hardware => {
            let _win_backend = options.windows().backend();
            let hw_cfg = PalHardwareConfig::new(
                initial_pal_fmt,
                ring.capacity_frames(),
                to_pal_drive_mode(options.effective_windows_drive_mode()),
                to_pal_share_mode(options.windows().share_mode()),
                to_pal_drive_mode(options.effective_linux_drive_mode()),
                to_pal_linux_policy(options.linux().backend()),
            )
            .with_device_selector(to_pal_device_selector(selector))
            .with_windows_exclusive_period_micros(options.windows().exclusive_period_micros())
            .with_windows_exclusive_fallback_to_shared(
                options.windows().exclusive_fallback_to_shared(),
            )
            .with_quota_limits(quota.max_sample_rate(), quota.max_channels());

            let factory_ring = Arc::clone(ring);
            let factory_underrun = Arc::clone(underrun_counter);
            let factory_quota = *quota;
            let factory: PalSourceFactory = Box::new(move |actual_pal_fmt| {
                let actual_fmt = PcmFormat::create_with_quota(
                    actual_pal_fmt.sample_rate(),
                    actual_pal_fmt.channels(),
                    SampleFormat::F32,
                    &factory_quota,
                )
                .map_err(|_| PalError::QuotaExceeded)?;
                let pipe = RenderPipeline::create(
                    app_format,
                    actual_fmt,
                    &factory_quota,
                    declick_decay_frames,
                    factory_ring,
                    factory_underrun,
                )
                .map_err(|_| PalError::InvalidConfig)?;
                Ok(Box::new(pipe) as Box<dyn PalFrameSource>)
            });

            let hw_sink = PalSink::open_hardware_with_source(&hw_cfg, factory)?;
            let actual_pal = hw_sink.format();
            let actual_fmt = PcmFormat::create_with_quota(
                actual_pal.sample_rate(),
                actual_pal.channels(),
                SampleFormat::F32,
                quota,
            )
            .map_err(|_| PalError::QuotaExceeded)?;
            let meta = hw_sink.opened_meta();
            Ok(OpenedOutputEndpoint {
                sink: hw_sink,
                device_format: actual_fmt,
                local_pipeline: None,
                active_target: OutputTarget::Hardware,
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
pub(crate) fn open_output_endpoint_by_reconnect_mode(
    mode: ReconnectMode,
    options: &AudioOutputOptions,
    app_format: PcmFormat,
    quota: &AudioQuota,
    declick_decay_frames: usize,
    ring: &Arc<PcmRingBuffer>,
    underrun_counter: &Arc<AtomicU64>,
    existing_pipeline: Option<RenderPipeline>,
) -> Result<OpenedOutputEndpoint, PalError> {
    let initial_fmt = match options.simulated_device_format() {
        Some((r, c)) => {
            PcmFormat::create_with_quota(r, c, SampleFormat::F32, quota).unwrap_or(app_format)
        }
        None => app_format,
    };
    let primary = options.device().clone();
    match mode {
        ReconnectMode::Disabled => Err(PalError::DeviceUnavailable),
        ReconnectMode::SameDevice => open_output_endpoint_for_selector(
            options,
            &primary,
            app_format,
            initial_fmt,
            quota,
            declick_decay_frames,
            ring,
            underrun_counter,
            existing_pipeline,
        ),
        ReconnectMode::SystemDefaultOnly => open_output_endpoint_for_selector(
            options,
            &DeviceSelector::SystemDefault,
            app_format,
            initial_fmt,
            quota,
            declick_decay_frames,
            ring,
            underrun_counter,
            existing_pipeline,
        ),
        ReconnectMode::SameDeviceThenDefault => {
            match open_output_endpoint_for_selector(
                options,
                &primary,
                app_format,
                initial_fmt,
                quota,
                declick_decay_frames,
                ring,
                underrun_counter,
                existing_pipeline,
            ) {
                Ok(ep) => Ok(ep),
                Err(err) if primary == DeviceSelector::SystemDefault => Err(err),
                Err(_) => open_output_endpoint_for_selector(
                    options,
                    &DeviceSelector::SystemDefault,
                    app_format,
                    initial_fmt,
                    quota,
                    declick_decay_frames,
                    ring,
                    underrun_counter,
                    None,
                ),
            }
        }
    }
}
