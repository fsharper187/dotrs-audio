#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub use adsr::{AdsrConfig, AdsrEnvelope, AdsrStage, EnvelopeCurve, RetriggerMode};
pub use biquad::{BiquadConfig, BiquadFilter, BiquadMode};
pub use envelope::{ChipEnvelope, GateLength, PitchSweep, SweepDirection, WaveformQuality};
pub use error::{SynthError, SynthErrorKind, SynthSource};
pub use lfo::{
    Lfo, LfoConfig, LfoWaveform, PitchEnvelope, PitchEnvelopeConfig, semitones_to_freq_ratio,
};
pub use mixer::{ChiptuneChannelMask, ChiptuneSynth, MixMode, SynthChannel};
pub use osc_dpcm::{DpcmVoice, MAX_DPCM_BYTES, NTSC_DPCM_PERIOD_TABLE, encode_dpcm_1bit};
pub use osc_noise::{NTSC_NOISE_PERIOD_TABLE, NoiseMode, NoiseVoice};
pub use osc_pulse::{PulseDuty, PulseVoice};
pub use osc_triangle::TriangleVoice;
pub use oscillator::{SynthOscillator, SynthWaveform};
pub use patch::{FilterSweepConfig, ModulationConfig, SynthPatch};
pub use pitch::{Note, NoteName, Pitch, midi_cents_to_hz, midi_to_hz};
pub use sfx::{
    MAX_SFX_RENDER_FRAMES, SfxArchetype, SfxGenerator, SfxPatchBuilder, render_sfx_interleaved,
    render_sfx_mono,
};
pub use voice::{DEFAULT_GENERAL_SYNTH_VOICES, GeneralSynth, MAX_GENERAL_SYNTH_VOICES, SynthVoice};

pub mod adsr;
pub mod biquad;
pub mod envelope;
pub mod error;
pub mod lfo;
pub mod mixer;
pub mod osc_dpcm;
pub mod osc_noise;
pub mod osc_pulse;
pub mod osc_triangle;
pub mod oscillator;
pub mod patch;
pub mod pitch;
pub mod sfx;
pub mod voice;
