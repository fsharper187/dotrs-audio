#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub use capture::AudioCaptureStream;
pub use devices::{
    default_capture_device, default_output_device, enumerate_capture_devices,
    enumerate_capture_devices_with_options, enumerate_devices, enumerate_output_devices,
    enumerate_output_devices_with_options,
};
pub use dotrs_audio_core::{
    ActiveBackend, AudioCaptureOptions, AudioDeviceId, AudioDeviceInfo, AudioError, AudioErrorKind,
    AudioOutputOptions, AudioQuota, CaptureMode, CaptureOverflowPolicy, CaptureOverrunDeclicker,
    CaptureResampler, CaptureRingBuffer, CaptureTarget, DeclickAttenuator, DeviceDirection,
    DeviceFallbackPolicy, DeviceSelector, DriveMode, LinuxBackendPolicy, LinuxCaptureOptions,
    LinuxOutputOptions, MAX_CAPTURE_INPUT_GAIN, OutputTarget, PcmFormat, PcmRingBuffer,
    ReconnectMode, ReconnectPolicy, SampleFormat, ShareMode, StreamingResampler, VirtualDeviceBus,
    WindowsBackend, WindowsCaptureOptions, WindowsOutputOptions, encode_wav_f32, encode_wav_pcm16,
    encode_wav_pcm16_from_f32, map_frame_channels, sample_f32_to_i16, sample_i16_to_f32,
    sanitize_sample_f32, sanitize_samples_f32,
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
    ChiptuneChannelMask, ChiptuneSequencer, ChiptuneSynth, CompiledTrack, DEFAULT_BPM,
    DEFAULT_GENERAL_SYNTH_VOICES, DEFAULT_PPQN, DpcmVoice, EnvelopeCurve, FilterSweepConfig,
    GateLength, GeneralSynth, Lfo, LfoConfig, LfoWaveform, MAX_BPM, MAX_DPCM_BYTES,
    MAX_GENERAL_SYNTH_VOICES, MAX_PPQN, MAX_SFX_RENDER_FRAMES, MAX_SYNTH_SEQ_SLOTS, MIN_BPM,
    MIN_PPQN, MixMode, MmlErrorKind, MmlParseError, ModulationConfig, NTSC_DPCM_PERIOD_TABLE,
    NTSC_NOISE_PERIOD_TABLE, NoiseMode, NoiseVoice, Note, NoteName, NotePitch, Pitch,
    PitchEnvelope, PitchEnvelopeConfig, PitchSweep, PulseDuty, PulseVoice, RetriggerMode, SeqEvent,
    SequencerLoopMode, SequencerQuota, SequencerState, SfxArchetype, SfxGenerator, SfxPatchBuilder,
    SongBuilder, SongScore, SweepDirection, SynthChannel, SynthError, SynthErrorKind,
    SynthOscillator, SynthPatch, SynthSequencer, SynthSource, SynthVoice, SynthWaveform,
    TimedEvent, TrackBuilder, TrackTarget, TriangleVoice, WaveformQuality, encode_dpcm_1bit,
    midi_cents_to_hz, midi_to_hz, parse_mml_song, parse_mml_track, render_sfx_interleaved,
    render_sfx_mono, semitones_to_freq_ratio,
};
pub use mixer::{
    AudioMixer, AudioMixerOptions, BusConfig, ClipId, LoopMode, LoopRange, MasterLimiter,
    MasterLimiterConfig, MixerBus, MixerCommand, MixerCommandQueue, MixerCommandSender, PanLaw,
    PatchId, PcmClip, SoftClipMode, VoiceHandle, VoicePlayParams, VoiceStealPolicy,
    encode_mixer_wav_f32, encode_mixer_wav_pcm16, stereo_pan_gains,
};
#[cfg(feature = "fs")]
pub use mixer::{write_mixer_wav_f32_file, write_mixer_wav_pcm16_file};
pub use sequencer::{
    encode_mml_wav_f32, encode_mml_wav_pcm16, fill_stream_from_chiptune_sequencer,
    fill_stream_from_synth_sequencer, parse_mml_song_detailed, parse_mml_song_with_quota,
    quota_to_sequencer_quota, render_chiptune_sequencer_to_stream,
    render_synth_sequencer_to_stream,
};
#[cfg(feature = "fs")]
pub use sequencer::{write_mml_wav_f32_file, write_mml_wav_pcm16_file};
pub use stream::{AudioOutputStream, StreamState};
pub use synth_bridge::{
    IntoAudioError, encode_sfx_wav_f32, encode_sfx_wav_pcm16, encode_synth_wav_f32,
    encode_synth_wav_pcm16, map_mml_error, map_synth_error, render_sfx_with_quota,
};
#[cfg(feature = "fs")]
pub use synth_bridge::{
    write_sfx_wav_f32_file, write_sfx_wav_pcm16_file, write_synth_wav_f32_file,
    write_synth_wav_pcm16_file,
};

pub mod capture;
#[cfg(feature = "codec")]
pub mod codec;
#[cfg(feature = "codec")]
pub mod codec_bridge;
pub mod devices;
pub mod mixer;
pub mod sequencer;
pub mod stream;
pub mod synth;
pub mod synth_bridge;

mod capture_open;
mod capture_pipeline;
#[cfg(feature = "codec-alac")]
mod codec_bridge_alac;
#[cfg(feature = "codec-smf")]
mod codec_bridge_smf;
#[cfg(feature = "codec-vorbis")]
mod codec_bridge_vorbis;
#[cfg(feature = "codec-wavpack")]
mod codec_bridge_wavpack;
mod render_pipeline;
mod stream_open;
