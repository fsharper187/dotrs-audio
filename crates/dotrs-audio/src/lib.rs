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
    AdsrConfig, AdsrEnvelope, AdsrStage, BiquadConfig, BiquadFilter, BiquadMode, ChipEnvelope,
    ChiptuneChannelMask, ChiptuneSynth, DEFAULT_GENERAL_SYNTH_VOICES, DpcmVoice, EnvelopeCurve,
    FilterSweepConfig, GateLength, GeneralSynth, Lfo, LfoConfig, LfoWaveform, MAX_DPCM_BYTES,
    MAX_GENERAL_SYNTH_VOICES, MAX_SFX_RENDER_FRAMES, MixMode, ModulationConfig,
    NTSC_DPCM_PERIOD_TABLE, NTSC_NOISE_PERIOD_TABLE, NoiseMode, NoiseVoice, Note, NoteName, Pitch,
    PitchEnvelope, PitchEnvelopeConfig, PitchSweep, PulseDuty, PulseVoice, RetriggerMode,
    SfxArchetype, SfxGenerator, SfxPatchBuilder, SweepDirection, SynthChannel, SynthError,
    SynthErrorKind, SynthOscillator, SynthPatch, SynthSource, SynthVoice, SynthWaveform,
    TriangleVoice, WaveformQuality, encode_dpcm_1bit, midi_cents_to_hz, midi_to_hz,
    render_sfx_interleaved, render_sfx_mono, semitones_to_freq_ratio,
};
pub use mixer::{
    AudioMixer, AudioMixerOptions, BusConfig, ClipId, LoopMode, LoopRange, MasterLimiter,
    MasterLimiterConfig, MixerBus, MixerCommand, MixerCommandQueue, MixerCommandSender, PanLaw,
    PatchId, PcmClip, SoftClipMode, VoiceHandle, VoicePlayParams, VoiceStealPolicy,
    encode_mixer_wav_f32, encode_mixer_wav_pcm16, stereo_pan_gains,
};
#[cfg(feature = "fs")]
pub use mixer::{write_mixer_wav_f32_file, write_mixer_wav_pcm16_file};
pub use stream::{AudioOutputStream, StreamState};
pub use synth_bridge::{
    IntoAudioError, encode_sfx_wav_f32, encode_sfx_wav_pcm16, encode_synth_wav_f32,
    encode_synth_wav_pcm16, map_synth_error, render_sfx_with_quota,
};
#[cfg(feature = "fs")]
pub use synth_bridge::{
    write_sfx_wav_f32_file, write_sfx_wav_pcm16_file, write_synth_wav_f32_file,
    write_synth_wav_pcm16_file,
};

pub mod mixer;
pub mod stream;
pub mod synth;
pub mod synth_bridge;
