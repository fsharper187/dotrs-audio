pub use crate::synth_bridge::{
    IntoAudioError, encode_sfx_wav_f32, encode_sfx_wav_pcm16, encode_synth_wav_f32,
    encode_synth_wav_pcm16, map_synth_error, render_sfx_with_quota,
};
#[cfg(feature = "fs")]
pub use crate::synth_bridge::{
    write_sfx_wav_f32_file, write_sfx_wav_pcm16_file, write_synth_wav_f32_file,
    write_synth_wav_pcm16_file,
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
