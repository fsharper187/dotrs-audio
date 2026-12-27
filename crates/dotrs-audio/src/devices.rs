use alloc::vec;
use alloc::vec::Vec;
use dotrs_audio_core::{
    ActiveBackend, AudioCaptureOptions, AudioDeviceInfo, AudioError, AudioOutputOptions,
    CaptureTarget, DeviceDirection, LinuxBackendPolicy, OutputTarget,
};
use dotrs_audio_pal::{
    PalActiveBackend, PalDeviceDirection, PalDeviceInfo, PalLinuxBackendPolicy,
    enumerate_hardware_devices,
};

const fn to_pal_direction(direction: DeviceDirection) -> PalDeviceDirection {
    match direction {
        DeviceDirection::Output => PalDeviceDirection::Output,
        DeviceDirection::Capture => PalDeviceDirection::Capture,
    }
}

const fn from_pal_direction(direction: PalDeviceDirection) -> DeviceDirection {
    match direction {
        PalDeviceDirection::Output => DeviceDirection::Output,
        PalDeviceDirection::Capture => DeviceDirection::Capture,
    }
}

const fn to_pal_linux_policy(policy: LinuxBackendPolicy) -> PalLinuxBackendPolicy {
    match policy {
        LinuxBackendPolicy::PulseThenAlsa => PalLinuxBackendPolicy::PulseThenAlsa,
        LinuxBackendPolicy::AlsaThenPulse => PalLinuxBackendPolicy::AlsaThenPulse,
        LinuxBackendPolicy::PulseSocketOnly => PalLinuxBackendPolicy::PulseSocketOnly,
        LinuxBackendPolicy::AlsaOnly => PalLinuxBackendPolicy::AlsaOnly,
    }
}

const fn from_pal_backend(backend: PalActiveBackend) -> ActiveBackend {
    match backend {
        PalActiveBackend::Null => ActiveBackend::Null,
        PalActiveBackend::Memory => ActiveBackend::Memory,
        PalActiveBackend::Wasapi => ActiveBackend::Wasapi,
        PalActiveBackend::PulseSocket => ActiveBackend::PulseSocket,
        PalActiveBackend::AlsaLib => ActiveBackend::AlsaLib,
        PalActiveBackend::AlsaIoctl => ActiveBackend::AlsaIoctl,
    }
}

fn convert_pal_device_info(raw: PalDeviceInfo) -> Option<AudioDeviceInfo> {
    let dir = from_pal_direction(raw.direction);
    let backend = from_pal_backend(raw.backend);
    let info = AudioDeviceInfo::create(raw.id.as_str(), raw.name.as_str(), dir, backend).ok()?;
    Some(
        info.with_default(raw.is_default)
            .with_preferred_sample_rate(raw.preferred_sample_rate)
            .with_preferred_channels(raw.preferred_channels)
            .with_supports_exclusive(raw.supports_exclusive),
    )
}

fn collect_hardware_devices(
    direction: DeviceDirection,
    linux_policy: LinuxBackendPolicy,
) -> Vec<AudioDeviceInfo> {
    let raw_list = enumerate_hardware_devices(
        to_pal_direction(direction),
        to_pal_linux_policy(linux_policy),
    );
    let mut out = Vec::with_capacity(raw_list.len());
    for raw in raw_list {
        if let Some(info) = convert_pal_device_info(raw)
            && !out
                .iter()
                .any(|existing: &AudioDeviceInfo| existing.id() == info.id())
        {
            out.push(info);
        }
    }
    out
}

fn make_virtual_null_device(
    direction: DeviceDirection,
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<AudioDeviceInfo>, AudioError> {
    let id = match direction {
        DeviceDirection::Output => "null:output",
        DeviceDirection::Capture => "null:capture",
    };
    let name = match direction {
        DeviceDirection::Output => "Virtual Null Output",
        DeviceDirection::Capture => "Virtual Null Capture",
    };
    let info = AudioDeviceInfo::create(id, name, direction, ActiveBackend::Null)?
        .with_default(true)
        .with_preferred_format(sample_rate, channels);
    Ok(vec![info])
}

fn make_virtual_memory_device(
    direction: DeviceDirection,
    sample_rate: u32,
    channels: u16,
) -> Result<Vec<AudioDeviceInfo>, AudioError> {
    let id = match direction {
        DeviceDirection::Output => "memory:output",
        DeviceDirection::Capture => "memory:capture",
    };
    let name = match direction {
        DeviceDirection::Output => "Virtual Memory Output",
        DeviceDirection::Capture => "Virtual Memory Capture",
    };
    let info = AudioDeviceInfo::create(id, name, direction, ActiveBackend::Memory)?
        .with_default(true)
        .with_preferred_format(sample_rate, channels);
    Ok(vec![info])
}

/// 指定方向のハードウェアオーディオデバイス一覧を取得します（不在時は `Ok(Vec::new())`）。
pub fn enumerate_devices(direction: DeviceDirection) -> Result<Vec<AudioDeviceInfo>, AudioError> {
    Ok(collect_hardware_devices(
        direction,
        LinuxBackendPolicy::PulseThenAlsa,
    ))
}

/// 再生（Output）ハードウェアデバイス一覧を取得します（不在時は `Ok(Vec::new())`）。
pub fn enumerate_output_devices() -> Result<Vec<AudioDeviceInfo>, AudioError> {
    enumerate_devices(DeviceDirection::Output)
}

/// 録音（Capture）ハードウェアデバイス一覧を取得します（不在時は `Ok(Vec::new())`）。
pub fn enumerate_capture_devices() -> Result<Vec<AudioDeviceInfo>, AudioError> {
    enumerate_devices(DeviceDirection::Capture)
}

/// システム既定の再生（Output）デバイスを返します（不在時は `Ok(None)`）。
pub fn default_output_device() -> Result<Option<AudioDeviceInfo>, AudioError> {
    let list = enumerate_output_devices()?;
    Ok(list.into_iter().find(AudioDeviceInfo::is_default))
}

/// システム既定の録音（Capture）デバイスを返します（不在時は `Ok(None)`）。
pub fn default_capture_device() -> Result<Option<AudioDeviceInfo>, AudioError> {
    let list = enumerate_capture_devices()?;
    Ok(list.into_iter().find(AudioDeviceInfo::is_default))
}

/// 出力オプション（仮想デバイスバス／ターゲット／Linux 方針）に従って再生デバイス一覧を取得します。
pub fn enumerate_output_devices_with_options(
    options: &AudioOutputOptions,
) -> Result<Vec<AudioDeviceInfo>, AudioError> {
    if let Some(bus) = options.virtual_bus() {
        return Ok(bus.enumerate_devices(DeviceDirection::Output));
    }
    let (rate, ch) = options
        .simulated_device_format()
        .unwrap_or((options.sample_rate(), options.channels()));
    match options.target() {
        OutputTarget::Hardware => Ok(collect_hardware_devices(
            DeviceDirection::Output,
            options.linux().backend(),
        )),
        OutputTarget::Memory => make_virtual_memory_device(DeviceDirection::Output, rate, ch),
        OutputTarget::Null => make_virtual_null_device(DeviceDirection::Output, rate, ch),
    }
}

/// 録音オプション（仮想デバイスバス／ターゲット／Linux 方針）に従って録音デバイス一覧を取得します。
pub fn enumerate_capture_devices_with_options(
    options: &AudioCaptureOptions,
) -> Result<Vec<AudioDeviceInfo>, AudioError> {
    if let Some(bus) = options.virtual_bus() {
        return Ok(bus.enumerate_devices(DeviceDirection::Capture));
    }
    let (rate, ch) = options
        .simulated_device_format()
        .unwrap_or((options.sample_rate(), options.channels()));
    match options.target() {
        CaptureTarget::Hardware => Ok(collect_hardware_devices(
            DeviceDirection::Capture,
            options.linux().backend(),
        )),
        CaptureTarget::Memory => make_virtual_memory_device(DeviceDirection::Capture, rate, ch),
        CaptureTarget::Null => make_virtual_null_device(DeviceDirection::Capture, rate, ch),
    }
}
