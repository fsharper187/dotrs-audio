pub use crate::synth_bridge::{
    IntoAudioError, encode_synth_wav_f32, encode_synth_wav_pcm16, map_synth_error,
};
#[cfg(feature = "fs")]
pub use crate::synth_bridge::{write_synth_wav_f32_file, write_synth_wav_pcm16_file};
pub use dotrs_audio_synth::{
    ChipEnvelope, ChiptuneSynth, DpcmVoice, GateLength, MAX_DPCM_BYTES, MixMode,
    NTSC_DPCM_PERIOD_TABLE, NTSC_NOISE_PERIOD_TABLE, NoiseMode, NoiseVoice, Note, NoteName, Pitch,
    PitchSweep, PulseDuty, PulseVoice, SweepDirection, SynthChannel, SynthError, SynthErrorKind,
    TriangleVoice, WaveformQuality, encode_dpcm_1bit, midi_cents_to_hz, midi_to_hz,
};
