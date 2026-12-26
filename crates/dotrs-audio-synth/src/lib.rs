#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub use envelope::{ChipEnvelope, GateLength, PitchSweep, SweepDirection, WaveformQuality};
pub use error::{SynthError, SynthErrorKind};
pub use mixer::{ChiptuneSynth, MixMode, SynthChannel};
pub use osc_dpcm::{DpcmVoice, MAX_DPCM_BYTES, NTSC_DPCM_PERIOD_TABLE, encode_dpcm_1bit};
pub use osc_noise::{NTSC_NOISE_PERIOD_TABLE, NoiseMode, NoiseVoice};
pub use osc_pulse::{PulseDuty, PulseVoice};
pub use osc_triangle::TriangleVoice;
pub use pitch::{Note, NoteName, Pitch, midi_cents_to_hz, midi_to_hz};

pub mod envelope;
pub mod error;
pub mod mixer;
pub mod osc_dpcm;
pub mod osc_noise;
pub mod osc_pulse;
pub mod osc_triangle;
pub mod pitch;
