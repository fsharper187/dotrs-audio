#![no_std]

extern crate alloc;

#[cfg(feature = "cdylib-probe")]
pub use backend::dotrs_audio_cdylib_probe_anchor;
pub use backend::{
    MemoryPalSink, NullPalSink, PalDriveMode, PalError, PalHardwareConfig, PalLinuxBackendPolicy,
    PalSampleFormat, PalShareMode, PalSink, PalStreamFormat, PalTarget,
};

pub mod backend;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(windows)]
pub mod windows;
