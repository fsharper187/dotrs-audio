//! SMF 内蔵シンセ用の 16ch コントローラ状態とアクティブボイス表現です。

use dotrs::System::MathF;
use dotrs_audio_synth::{NoiseVoice, Pitch, PulseVoice, SynthVoice, TriangleVoice};

pub(crate) const DECLICK_FRAMES: u32 = 32;

/// 16 チャンネルの MIDI コントローラ状態です。
#[derive(Clone, Copy, Debug)]
pub struct MidiChannelState {
    pub bank_msb: u8,
    pub bank_lsb: u8,
    pub program: u8,
    pub modulation: u8,
    pub volume: u8,
    pub pan: u8,
    pub expression: u8,
    pub sustain_pedal: bool,
    pub resonance_cc71: u8,
    pub brightness_cc74: u8,
    pub rpn_msb: u8,
    pub rpn_lsb: u8,
    pub bend_range_semitones: f32,
    pub pitch_bend_raw: u16,
}

impl Default for MidiChannelState {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiChannelState {
    /// GM 既定状態で初期化します。
    pub const fn new() -> Self {
        Self {
            bank_msb: 0,
            bank_lsb: 0,
            program: 0,
            modulation: 0,
            volume: 100,
            pan: 64,
            expression: 127,
            sustain_pedal: false,
            resonance_cc71: 64,
            brightness_cc74: 64,
            rpn_msb: 127,
            rpn_lsb: 127,
            bend_range_semitones: 2.0f32,
            pitch_bend_raw: 8_192,
        }
    }

    /// `CC 121`（Reset All Controllers）：音量・パン・音色は維持し、表現系をリセットします。
    pub fn reset_controllers(&mut self) {
        self.modulation = 0;
        self.expression = 127;
        self.sustain_pedal = false;
        self.rpn_msb = 127;
        self.rpn_lsb = 127;
        self.pitch_bend_raw = 8_192;
    }

    /// `CC 7` / `CC 11` 合成後のチャンネル線形ゲイン（`[0.0, 1.0]`）を返します。
    pub fn channel_gain(&self) -> f32 {
        let v = (self.volume as f32) * (1.0f32 / 127.0f32);
        let e = (self.expression as f32) * (1.0f32 / 127.0f32);
        v * e
    }

    /// `CC 10` の定電力ステレオパンニングゲイン `(left, right)` を返します（`MathF` 決定論）。
    pub fn pan_gains(&self) -> (f32, f32) {
        let norm = if self.pan <= 64 {
            (self.pan as f32) * (0.5f32 / 64.0f32)
        } else {
            0.5f32 + ((self.pan.saturating_sub(64)) as f32) * (0.5f32 / 63.0f32)
        };
        let angle = norm.clamp(0.0f32, 1.0f32) * MathF::FRAC_PI_2;
        let (s, c) = MathF::sin_cos(angle);
        (c, s)
    }

    /// 現在のピッチベンド量（半音単位）を返します。
    pub fn pitch_bend_semitones(&self) -> f32 {
        let centered = (self.pitch_bend_raw as f32) - 8_192.0f32;
        let bipolar = (centered * (1.0f32 / 8_192.0f32)).clamp(-1.0f32, 1.0f32);
        bipolar * self.bend_range_semitones
    }
}

pub(crate) enum VoiceBackend {
    General {
        primary: SynthVoice,
        secondary: SynthVoice,
        has_secondary: bool,
        secondary_mix: f32,
        secondary_offset_semi: f32,
    },
    ChipPulse {
        voice: PulseVoice,
        base_midi: u8,
        fixed_hz: Option<f32>,
    },
    ChipTriangle {
        voice: TriangleVoice,
        base_midi: u8,
        fixed_hz: Option<f32>,
    },
    ChipNoise {
        voice: NoiseVoice,
    },
}

pub(crate) struct ActiveVoice {
    pub active: bool,
    pub channel: u8,
    pub note: u8,
    pub velocity: f32,
    pub released: bool,
    pub sustained: bool,
    pub choke_group: Option<u8>,
    pub declick_rem: u32,
    pub declick_total: u32,
    pub last_sample: f32,
    pub spawn_order: u64,
    pub backend: VoiceBackend,
}

impl ActiveVoice {
    pub fn new_general(sample_rate: u32) -> Self {
        Self {
            active: false,
            channel: 0,
            note: 0,
            velocity: 0.0,
            released: false,
            sustained: false,
            choke_group: None,
            declick_rem: 0,
            declick_total: DECLICK_FRAMES,
            last_sample: 0.0,
            spawn_order: 0,
            backend: VoiceBackend::General {
                primary: SynthVoice::new(sample_rate),
                secondary: SynthVoice::new(sample_rate),
                has_secondary: false,
                secondary_mix: 0.0,
                secondary_offset_semi: 0.0,
            },
        }
    }

    pub fn is_live(&self) -> bool {
        if !self.active {
            return false;
        }
        if self.declick_rem > 0 {
            return true;
        }
        match &self.backend {
            VoiceBackend::General {
                primary,
                secondary,
                has_secondary,
                ..
            } => primary.is_active() || (*has_secondary && secondary.is_active()),
            VoiceBackend::ChipPulse { voice, .. } => voice.is_active(),
            VoiceBackend::ChipTriangle { voice, .. } => voice.is_active(),
            VoiceBackend::ChipNoise { voice } => voice.is_active(),
        }
    }

    pub fn env_level(&self) -> f32 {
        if self.declick_rem > 0 {
            return (self.declick_rem as f32) / (self.declick_total.max(1) as f32);
        }
        match &self.backend {
            VoiceBackend::General { primary, .. } => primary.current_envelope_level(),
            VoiceBackend::ChipPulse { voice, .. } => {
                if voice.is_active() {
                    0.5
                } else {
                    0.0
                }
            }
            VoiceBackend::ChipTriangle { voice, .. } => {
                if voice.is_active() {
                    0.5
                } else {
                    0.0
                }
            }
            VoiceBackend::ChipNoise { voice } => {
                if voice.is_active() {
                    0.5
                } else {
                    0.0
                }
            }
        }
    }

    pub fn start_declick(&mut self) {
        if !self.active {
            return;
        }
        if self.declick_rem == 0 {
            self.declick_total = DECLICK_FRAMES;
            self.declick_rem = DECLICK_FRAMES;
        }
        self.released = true;
    }

    pub fn hard_stop(&mut self) {
        self.active = false;
        self.released = false;
        self.sustained = false;
        self.choke_group = None;
        self.declick_rem = 0;
        self.last_sample = 0.0;
        match &mut self.backend {
            VoiceBackend::General {
                primary, secondary, ..
            } => {
                primary.reset();
                secondary.reset();
            }
            VoiceBackend::ChipPulse { voice, .. } => voice.reset(),
            VoiceBackend::ChipTriangle { voice, .. } => voice.reset(),
            VoiceBackend::ChipNoise { voice } => voice.reset(),
        }
    }

    pub fn note_off(&mut self) {
        self.released = true;
        match &mut self.backend {
            VoiceBackend::General {
                primary,
                secondary,
                has_secondary,
                ..
            } => {
                primary.note_off();
                if *has_secondary {
                    secondary.note_off();
                }
            }
            VoiceBackend::ChipPulse { voice, .. } => voice.note_off(),
            VoiceBackend::ChipTriangle { voice, .. } => voice.note_off(),
            VoiceBackend::ChipNoise { voice } => voice.note_off(),
        }
    }

    pub fn apply_pitch_bend(&mut self, bend_semitones: f32) {
        match &mut self.backend {
            VoiceBackend::General {
                primary,
                secondary,
                has_secondary,
                secondary_offset_semi,
                ..
            } => {
                primary.set_pitch_bend_semitones(bend_semitones);
                if *has_secondary {
                    secondary.set_pitch_bend_semitones(bend_semitones + *secondary_offset_semi);
                }
            }
            VoiceBackend::ChipPulse {
                voice,
                base_midi,
                fixed_hz,
            } => {
                if fixed_hz.is_none() {
                    let cents = MathF::round(bend_semitones * 100.0).clamp(-1200.0, 1200.0) as i16;
                    let _ = voice.set_pitch(Pitch::midi_cents(*base_midi, cents));
                }
            }
            VoiceBackend::ChipTriangle {
                voice,
                base_midi,
                fixed_hz,
            } => {
                if fixed_hz.is_none() {
                    let cents = MathF::round(bend_semitones * 100.0).clamp(-1200.0, 1200.0) as i16;
                    let _ = voice.set_pitch(Pitch::midi_cents(*base_midi, cents));
                }
            }
            VoiceBackend::ChipNoise { .. } => {}
        }
    }

    pub fn next_sample(&mut self) -> f32 {
        if !self.active {
            return 0.0;
        }
        if self.declick_rem > 0 {
            self.declick_rem = self.declick_rem.saturating_sub(1);
            let gain = (self.declick_rem as f32) / (self.declick_total.max(1) as f32);
            let s = self.last_sample * gain;
            if self.declick_rem == 0 {
                self.hard_stop();
            }
            return s;
        }
        let s = match &mut self.backend {
            VoiceBackend::General {
                primary,
                secondary,
                has_secondary,
                secondary_mix,
                ..
            } => {
                let p = primary.next_sample();
                if *has_secondary {
                    let sec = secondary.next_sample();
                    p + sec * *secondary_mix
                } else {
                    p
                }
            }
            VoiceBackend::ChipPulse { voice, .. } => voice.next_sample() * self.velocity * 0.72,
            VoiceBackend::ChipTriangle { voice, .. } => voice.next_sample() * self.velocity * 0.85,
            VoiceBackend::ChipNoise { voice } => voice.next_sample() * self.velocity * 0.65,
        };
        if !self.is_live() {
            self.hard_stop();
            return 0.0;
        }
        self.last_sample = s;
        s
    }

    pub fn skip_without_dsp(&mut self) {
        if !self.active {
            return;
        }
        if self.declick_rem > 0 {
            self.declick_rem = self.declick_rem.saturating_sub(1);
            if self.declick_rem == 0 {
                self.hard_stop();
            }
            return;
        }
        match &mut self.backend {
            VoiceBackend::General {
                primary,
                secondary,
                has_secondary,
                ..
            } => {
                let _ = primary.next_sample();
                if *has_secondary {
                    let _ = secondary.next_sample();
                }
            }
            VoiceBackend::ChipPulse { voice, .. } => {
                let _ = voice.next_sample();
            }
            VoiceBackend::ChipTriangle { voice, .. } => {
                let _ = voice.next_sample();
            }
            VoiceBackend::ChipNoise { voice } => {
                let _ = voice.next_sample();
            }
        }
        if !self.is_live() {
            self.hard_stop();
        }
    }
}

pub(crate) fn soft_clip_cubic(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    if x >= 1.0 {
        1.0
    } else if x <= -1.0 {
        -1.0
    } else {
        x - (x * x * x) * (1.0f32 / 3.0f32)
    }
}
