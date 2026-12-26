#![no_std]

extern crate alloc;

#[cfg(feature = "cdylib-probe")]
pub use backend::dotrs_audio_cdylib_probe_anchor;
pub use backend::{
    MemoryPalSink, NullPalSink, PalBackendStatus, PalDriveMode, PalError, PalFrameSource,
    PalHardwareConfig, PalLinuxBackendPolicy, PalSampleFormat, PalShareMode, PalSink,
    PalSourceFactory, PalStreamFormat, PalTarget, is_native_output_implemented,
};

pub mod backend;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(windows)]
pub mod windows;

#[cfg(windows)]
mod windows_com;
#[cfg(windows)]
mod windows_format;
#[cfg(windows)]
mod windows_worker;
