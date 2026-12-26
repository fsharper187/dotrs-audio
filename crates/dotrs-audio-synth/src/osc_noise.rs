use dotrs::System::MathF;

use crate::envelope::{ChipEnvelope, EnvelopeRunner, GateLength};
use crate::error::{
    NTSC_CPU_HZ, SynthError, SynthErrorKind, calc_rate_step_q32, sanitize_unit_f32,
    validate_synth_sample_rate, validate_voice_freq_hz,
};
use crate::pitch::Pitch;

const Q32_ONE: u64 = 1u64 << 32;
const MAX_LFSR_STEPS_PER_SAMPLE: usize = 16;

/// ファミコン NTSC 実機 16 段階ノイズ周期テーブル（CPU クロック分周値）です。
pub const NTSC_NOISE_PERIOD_TABLE: [u16; 16] = [
    4, 8, 16, 32, 64, 96, 128, 160, 202, 254, 380, 508, 762, 1016, 2034, 4068,
];

/// 15-bit LFSR ノイズ生成モードです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoiseMode {
    /// 長周期（bit 0 XOR bit 1、周期 32,767：爆発音・スネア・ハイハット）。
    Long,
    /// 短周期（bit 0 XOR bit 6、周期 93 / 31：金属音・ロボット音）。
    Short,
}

impl Default for NoiseMode {
    fn default() -> Self {
        Self::Long
    }
}

/// ファミコン風の 15-bit LFSR ノイズボイスです。
pub struct NoiseVoice {
    sample_rate: u32,
    mode: NoiseMode,
    env: EnvelopeRunner,
    lfsr: u16,
    phase_q32: u64,
    step_q32: u64,
    shift_hz: f32,
    gate_remaining: Option<u64>,
    active: bool,
}

impl NoiseVoice {
    /// 指定サンプルレートでノイズボイスを構築します。
    pub fn create(sample_rate: u32) -> Result<Self, SynthError> {
        validate_synth_sample_rate(sample_rate)?;
        let default_hz = Self::preset_frequency_hz(4)?;
        Ok(Self {
            sample_rate,
            mode: NoiseMode::Long,
            env: EnvelopeRunner::new(ChipEnvelope::decay(1.0f32, 0.2f32, false)),
            lfsr: 1,
            phase_q32: 0,
            step_q32: calc_rate_step_q32(default_hz, sample_rate),
            shift_hz: default_hz,
            gate_remaining: None,
            active: false,
        })
    }

    /// NTSC 16 段階プリセット番号（`0..=15`）に対応するシフト周波数（Hz）を返します。
    pub fn preset_frequency_hz(period_index: u8) -> Result<f32, SynthError> {
        let Some(&period) = NTSC_NOISE_PERIOD_TABLE.get(period_index as usize) else {
            return Err(SynthError::new(
                SynthErrorKind::InvalidParameter,
                "ノイズ周期プリセット番号は 0〜15 の範囲で指定してください",
            ));
        };
        Ok(NTSC_CPU_HZ / (period as f32))
    }

    /// ノイズモード（長周期 / 短周期）を設定します。
    pub fn set_mode(&mut self, mode: NoiseMode) {
        self.mode = mode;
    }

    /// 現在のノイズモードを返します。
    pub const fn mode(&self) -> NoiseMode {
        self.mode
    }

    /// エンベロープ設定を更新します。
    pub fn set_envelope(&mut self, envelope: ChipEnvelope) {
        self.env.set_config(envelope, self.sample_rate);
    }

    /// 現在のエンベロープ設定を返します。
    pub const fn envelope(&self) -> ChipEnvelope {
        self.env.config()
    }

    /// 15-bit LFSR のシード値を設定します（0 の場合は 1 へ補正）。
    pub fn set_seed(&mut self, seed: u16) {
        let masked = seed & 0x7FFF;
        self.lfsr = if masked == 0 { 1 } else { masked };
    }

    /// 現在の 15-bit LFSR 内部状態を返します。
    pub const fn lfsr_state(&self) -> u16 {
        self.lfsr
    }

    /// NTSC 16 段階周期プリセット番号（`0..=15`）で発音を開始します。
    pub fn trigger_preset(&mut self, period_index: u8, gate: GateLength) -> Result<(), SynthError> {
        let hz = Self::preset_frequency_hz(period_index)?;
        let gate_frames = gate.to_frames(self.sample_rate)?;
        self.shift_hz = hz;
        self.step_q32 = calc_rate_step_q32(hz, self.sample_rate);
        self.phase_q32 = 0;
        self.env.trigger(self.sample_rate);
        self.gate_remaining = gate_frames;
        self.active = gate_frames != Some(0);
        Ok(())
    }

    /// 任意のシフト周波数または `Pitch` で発音を開始します。
    pub fn note_on(&mut self, pitch: Pitch, gate: GateLength) -> Result<(), SynthError> {
        let hz = validate_voice_freq_hz(pitch.to_hz()?)?;
        let gate_frames = gate.to_frames(self.sample_rate)?;
        self.shift_hz = hz;
        self.step_q32 = calc_rate_step_q32(hz, self.sample_rate);
        self.phase_q32 = 0;
        self.env.trigger(self.sample_rate);
        self.gate_remaining = gate_frames;
        self.active = gate_frames != Some(0);
        Ok(())
    }

    /// 現在のシフト周波数（Hz）を返します。
    pub const fn current_frequency_hz(&self) -> f32 {
        self.shift_hz
    }

    /// 発音を停止します。
    pub fn note_off(&mut self) {
        self.active = false;
        self.gate_remaining = None;
    }

    /// LFSR と発音状態を初期化します。
    pub fn reset(&mut self) {
        self.lfsr = 1;
        self.phase_q32 = 0;
        self.env.reset();
        self.gate_remaining = None;
        self.active = false;
    }

    /// 現在発音中かどうかを返します。
    pub const fn is_active(&self) -> bool {
        self.active
    }

    fn clock_lfsr(&mut self) {
        if self.lfsr == 0 {
            self.lfsr = 1;
        }
        let tap_shift = match self.mode {
            NoiseMode::Long => 1,
            NoiseMode::Short => 6,
        };
        let feedback = (self.lfsr ^ (self.lfsr >> tap_shift)) & 1;
        self.lfsr = (self.lfsr >> 1) | (feedback << 14);
    }

    /// 1 サンプル進め、バイポーラ波形値と 2A03 非線形 DAC 向けレベル（`0.0..=15.0`）を返します。
    pub(crate) fn next_frame_pair(&mut self) -> (f32, f32) {
        if !self.active {
            return (f32::from_bits(0), f32::from_bits(0));
        }
        if let Some(rem) = self.gate_remaining {
            if rem == 0 {
                self.active = false;
                self.gate_remaining = None;
                return (f32::from_bits(0), f32::from_bits(0));
            }
            self.gate_remaining = Some(rem.saturating_sub(1));
        }

        let env_level = self.env.next_level();
        if self.env.is_finished() {
            self.active = false;
            self.gate_remaining = None;
            return (f32::from_bits(0), f32::from_bits(0));
        }

        self.phase_q32 = self.phase_q32.saturating_add(self.step_q32);
        let mut steps = 0usize;
        let mut high_sum = 0.0f32;
        while self.phase_q32 >= Q32_ONE && steps < MAX_LFSR_STEPS_PER_SAMPLE {
            self.clock_lfsr();
            let high = if (self.lfsr & 1) == 0 { 1.0f32 } else { 0.0f32 };
            high_sum += high;
            self.phase_q32 = self.phase_q32.wrapping_sub(Q32_ONE);
            steps = steps.saturating_add(1);
        }
        if self.phase_q32 >= Q32_ONE {
            self.phase_q32 &= Q32_ONE - 1;
        }

        let unipolar = if steps == 0 {
            if (self.lfsr & 1) == 0 { 1.0f32 } else { 0.0f32 }
        } else {
            high_sum / (steps as f32)
        };

        let raw_bipolar = unipolar * 2.0f32 - 1.0f32;
        let bipolar = sanitize_unit_f32(raw_bipolar * env_level);
        let dac_level = MathF::clamp(unipolar * env_level * 15.0f32, 0.0f32, 15.0f32);
        (bipolar, dac_level)
    }

    /// 次のバイポーラ 1 サンプル（`[-1.0, 1.0]`）を生成します。
    pub fn next_sample(&mut self) -> f32 {
        self.next_frame_pair().0
    }
}
