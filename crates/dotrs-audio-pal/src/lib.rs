#![no_std]

extern crate alloc;

#[cfg(feature = "cdylib-probe")]
pub use backend::dotrs_audio_cdylib_probe_anchor;
pub use backend::{
    MemoryPalSink, NullPalSink, PalActiveBackend, PalBackendStatus, PalDriveMode, PalError,
    PalFrameSource, PalHardwareConfig, PalLinuxBackendPolicy, PalSampleFormat, PalShareMode,
    PalSink, PalSourceFactory, PalStreamFormat, PalTarget, is_alsa_output_implemented,
    is_native_output_implemented, is_pulse_output_implemented, is_wasapi_output_implemented,
};
pub use capture::{
    MemoryCaptureBackend, NullCaptureBackend, PalCaptureBackend, PalCaptureConfig, PalCaptureMode,
    PalCaptureSink, PalCaptureSinkFactory, PalCaptureTarget,
};
pub use capture_codec::{
    PcmCaptureEncoding, PulseFramingError, PulseRecordFramer, decode_le_pcm_to_f32,
    verify_linux_capture_codecs_and_framing, verify_linux_pulse_capture_mock_session,
    verify_linux_pulse_device_enum_and_reconnect,
};
pub use device::{
    PalDeviceDirection, PalDeviceInfo, PalDeviceSelector, PalOpenedMeta, enumerate_hardware_devices,
};
pub use exclusive_negotiator::{
    ExclusiveDriverOps, ExclusiveFormatCandidate, ExclusiveNegotiated, ExclusiveRequest,
    HR_BUFFER_SIZE_NOT_ALIGNED, HR_CPUUSAGE_EXCEEDED, HR_DEVICE_IN_USE, HR_DEVICE_INVALIDATED,
    HR_ENDPOINT_CREATE_FAILED, HR_EXCLUSIVE_NOT_ALLOWED, HR_OK, HR_RESOURCES_INVALIDATED,
    HR_SERVICE_NOT_RUNNING, HR_UNSUPPORTED_FORMAT, build_exclusive_candidates, compute_aligned_hns,
    compute_exclusive_timing, is_exclusive_fallback_error, map_exclusive_hresult,
    negotiate_exclusive_client,
};
pub use pcm_pack::{
    PcmPackFormat, WaveFormatBlob, pack_f32_to_pcm_bytes, sanitize_unit_f32,
    unpack_pcm_bytes_to_f32,
};

pub mod backend;
pub mod capture;
pub mod capture_codec;
pub mod device;
pub mod exclusive_negotiator;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "linux")]
pub mod linux_capture;
pub mod pcm_pack;
#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub mod windows_capture;

#[cfg(target_os = "linux")]
mod linux_alsa_capture_dl;
#[cfg(target_os = "linux")]
mod linux_alsa_capture_ioctl;
#[cfg(target_os = "linux")]
mod linux_alsa_capture_worker;
#[cfg(target_os = "linux")]
mod linux_alsa_devices;
#[cfg(target_os = "linux")]
mod linux_alsa_dl;
#[cfg(target_os = "linux")]
mod linux_alsa_ioctl;
#[cfg(target_os = "linux")]
mod linux_alsa_worker;
#[cfg(target_os = "linux")]
mod linux_pulse_capture;
#[cfg(target_os = "linux")]
mod linux_pulse_capture_mock;
#[cfg(target_os = "linux")]
mod linux_pulse_codec;
#[cfg(target_os = "linux")]
mod linux_pulse_connect;
#[cfg(target_os = "linux")]
mod linux_pulse_devices;
#[cfg(target_os = "linux")]
mod linux_pulse_proto;
#[cfg(target_os = "linux")]
mod linux_pulse_reconnect_mock;
#[cfg(target_os = "linux")]
mod linux_pulse_worker;
#[cfg(target_os = "linux")]
mod linux_sys;
#[cfg(windows)]
mod windows_capture_worker;
#[cfg(windows)]
mod windows_com;
#[cfg(windows)]
mod windows_device;
#[cfg(windows)]
mod windows_exclusive;
#[cfg(windows)]
mod windows_format;
#[cfg(windows)]
mod windows_worker;
