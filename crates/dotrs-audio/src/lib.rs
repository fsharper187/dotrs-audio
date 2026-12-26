#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub use dotrs_audio_core::{
    ActiveBackend, AudioError, AudioErrorKind, AudioOutputOptions, AudioQuota, DeclickAttenuator,
    DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy, LinuxOutputOptions, OutputTarget,
    PcmFormat, PcmRingBuffer, SampleFormat, ShareMode, StreamingResampler, WindowsBackend,
    WindowsOutputOptions, encode_wav_f32, encode_wav_pcm16, encode_wav_pcm16_from_f32,
    map_frame_channels, sample_f32_to_i16, sample_i16_to_f32, sanitize_sample_f32,
    sanitize_samples_f32,
};
#[cfg(feature = "fs")]
pub use dotrs_audio_core::{
    write_wav_f32_file, write_wav_pcm16_file, write_wav_pcm16_from_f32_file,
};
pub use dotrs_audio_pal::{
    is_alsa_output_implemented, is_native_output_implemented, is_pulse_output_implemented,
    is_wasapi_output_implemented,
};
pub use dotrs_audio_synth::{
    ChipEnvelope, ChiptuneSynth, DpcmVoice, GateLength, MAX_DPCM_BYTES, MixMode,
    NTSC_DPCM_PERIOD_TABLE, NTSC_NOISE_PERIOD_TABLE, NoiseMode, NoiseVoice, Note, NoteName, Pitch,
    PitchSweep, PulseDuty, PulseVoice, SweepDirection, SynthChannel, SynthError, SynthErrorKind,
    TriangleVoice, WaveformQuality, encode_dpcm_1bit, midi_cents_to_hz, midi_to_hz,
};
pub use stream::{AudioOutputStream, StreamState};
pub use synth_bridge::{
    IntoAudioError, encode_synth_wav_f32, encode_synth_wav_pcm16, map_synth_error,
};
#[cfg(feature = "fs")]
pub use synth_bridge::{write_synth_wav_f32_file, write_synth_wav_pcm16_file};

pub mod stream;
pub mod synth;
pub mod synth_bridge;
