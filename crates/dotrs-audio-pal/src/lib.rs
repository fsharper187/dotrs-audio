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

pub mod backend;
pub mod capture;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "linux")]
pub mod linux_capture;
#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub mod windows_capture;

#[cfg(target_os = "linux")]
mod linux_alsa_dl;
#[cfg(target_os = "linux")]
mod linux_alsa_ioctl;
#[cfg(target_os = "linux")]
mod linux_alsa_worker;
#[cfg(target_os = "linux")]
mod linux_pulse_codec;
#[cfg(target_os = "linux")]
mod linux_pulse_proto;
#[cfg(target_os = "linux")]
mod linux_pulse_worker;
#[cfg(target_os = "linux")]
mod linux_sys;
#[cfg(windows)]
mod windows_capture_worker;
#[cfg(windows)]
mod windows_com;
#[cfg(windows)]
mod windows_format;
#[cfg(windows)]
mod windows_worker;
