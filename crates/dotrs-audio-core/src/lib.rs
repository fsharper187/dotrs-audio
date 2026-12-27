#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub use capture_options::{
    AudioCaptureOptions, CaptureMode, CaptureOverflowPolicy, CaptureTarget, LinuxCaptureOptions,
    MAX_CAPTURE_INPUT_GAIN, WindowsCaptureOptions,
};
pub use capture_resampler::CaptureResampler;
pub use capture_ring::CaptureRingBuffer;
pub use device::{AudioDeviceId, AudioDeviceInfo, DeviceDirection, DeviceSelector};
pub use error::{AudioError, AudioErrorKind};
pub use format::{PcmFormat, SampleFormat, sample_f32_to_i16, sample_i16_to_f32};
pub use options::{
    ActiveBackend, AudioOutputOptions, DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy,
    LinuxOutputOptions, OutputTarget, ShareMode, WindowsBackend, WindowsOutputOptions,
};
pub use quota::AudioQuota;
pub use reconnect::{ReconnectMode, ReconnectPolicy};
pub use resampler::{StreamingResampler, map_frame_channels};
pub use ring::PcmRingBuffer;
pub use safety::{
    CaptureOverrunDeclicker, DeclickAttenuator, sanitize_sample_f32, sanitize_samples_f32,
};
pub use virtual_bus::VirtualDeviceBus;
pub use wav::{encode_wav_f32, encode_wav_pcm16, encode_wav_pcm16_from_f32};
#[cfg(feature = "fs")]
pub use wav::{write_wav_f32_file, write_wav_pcm16_file, write_wav_pcm16_from_f32_file};

pub mod capture_options;
pub mod capture_resampler;
pub mod capture_ring;
pub mod device;
pub mod error;
pub mod format;
pub mod options;
pub mod quota;
pub mod reconnect;
pub mod resampler;
pub mod ring;
pub mod safety;
pub mod virtual_bus;
pub mod wav;
