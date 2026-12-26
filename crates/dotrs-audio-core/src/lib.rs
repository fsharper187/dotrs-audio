#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub use error::{AudioError, AudioErrorKind};
pub use format::{PcmFormat, SampleFormat, sample_f32_to_i16, sample_i16_to_f32};
pub use options::{
    ActiveBackend, AudioOutputOptions, DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy,
    LinuxOutputOptions, OutputTarget, ShareMode, WindowsBackend, WindowsOutputOptions,
};
pub use quota::AudioQuota;
pub use resampler::{StreamingResampler, map_frame_channels};
pub use ring::PcmRingBuffer;
pub use safety::{DeclickAttenuator, sanitize_sample_f32, sanitize_samples_f32};
pub use wav::{encode_wav_f32, encode_wav_pcm16, encode_wav_pcm16_from_f32};
#[cfg(feature = "fs")]
pub use wav::{write_wav_f32_file, write_wav_pcm16_file, write_wav_pcm16_from_f32_file};

pub mod error;
pub mod format;
pub mod options;
pub mod quota;
pub mod resampler;
pub mod ring;
pub mod safety;
pub mod wav;
