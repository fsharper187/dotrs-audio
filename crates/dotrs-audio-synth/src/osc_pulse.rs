use dotrs::System::MathF;

use crate::envelope::{ChipEnvelope, EnvelopeRunner, GateLength, PitchSweep, WaveformQuality};
use crate::error::{
    SynthError, calc_phase_step_u32, sanitize_unit_f32, validate_synth_sample_rate,
    validate_voice_freq_hz,
};
use crate::pitch::Pitch;

const INV_U32_RANGE: f64 = 1.0 / 4_294_967_296.0;

const DUTY_12_5_TABLE: [f32; 8] = [1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0];
const DUTY_25_TABLE: [f32; 8] = [1.0, 1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0];
const DUTY_50_TABLE: [f32; 8] = [1.0, 1.0, 1.0, 1.0, -1.0, -1.0, -1.0, -1.0];
const DUTY_75_TABLE: [f32; 8] = [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, -1.0, -1.0];

/// 矩形波デューティ比（4 種）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PulseDuty {
    Duty12_5,
    Duty25,
    Duty50,
    Duty75,
}

impl Default for PulseDuty {
    fn default() -> Self {
        Self::Duty50
    }
}

impl PulseDuty {
    /// デューティ比（`0.125` / `0.25` / `0.5` / `0.75`）を返します。
    pub const fn ratio(self) -> f32 {
        match self {
            Self::Duty12_5 => 0.125f32,
            Self::Duty25 => 0.25f32,
            Self::Duty50 => 0.5f32,
            Self::Duty75 => 0.75f32,
        }
    }

    const fn step_table(self) -> &'static [f32; 8] {
        match self {
            Self::Duty12_5 => &DUTY_12_5_TABLE,
            Self::Duty25 => &DUTY_25_TABLE,
            Self::Duty50 => &DUTY_50_TABLE,
            Self::Duty75 => &DUTY_75_TABLE,
        }
    }
}

/// 2 次多項式 PolyBLEP ステップ補正（公開 DSP 式）を返します。
pub(crate) fn poly_blep(t: f32, dt: f32) -> f32 {
    if dt <= 0.0f32 {
        return f32::from_bits(0);
    }
    if t < dt {
        let u = t / dt;
        u + u - u * u - 1.0f32
    } else if t > 1.0f32 - dt {
        let u = (t - 1.0f32) / dt;
        u * u + u + u + 1.0f32
    } else {
        f32::from_bits(0)
    }
}

/// ファミコン風の矩形波ボイス（4 種デューティ比・スイープ・エンベロープ・PolyBLEP 対応）です。
pub struct PulseVoice {
    sample_rate: u32,
    duty: PulseDuty,
    quality: WaveformQuality,
    env: EnvelopeRunner,
    sweep: Option<PitchSweep>,
    sweep_factor: f32,
    sweep_max_hz: f32,
    phase: u32,
    phase_step: u32,
    freq_hz: f32,
    gate_remaining: Option<u64>,
    active: bool,
}

impl PulseVoice {
    /// 指定サンプルレートで矩形波ボイスを構築します。
    pub fn create(sample_rate: u32) -> Result<Self, SynthError> {
        validate_synth_sample_rate(sample_rate)?;
        let default_freq = 440.0f32;
        Ok(Self {
            sample_rate,
            duty: PulseDuty::Duty50,
            quality: WaveformQuality::RawSteps,
            env: EnvelopeRunner::new(ChipEnvelope::constant(1.0f32)),
            sweep: None,
            sweep_factor: 1.0f32,
            sweep_max_hz: (sample_rate as f32) * 0.495f32,
            phase: 0,
            phase_step: calc_phase_step_u32(default_freq, sample_rate),
            freq_hz: default_freq,
            gate_remaining: None,
            active: false,
        })
    }

    /// デューティ比を設定します。
    pub fn set_duty(&mut self, duty: PulseDuty) {
        self.duty = duty;
    }

    /// 現在のデューティ比を返します。
    pub const fn duty(&self) -> PulseDuty {
        self.duty
    }

    /// エンベロープ設定を更新します。
    pub fn set_envelope(&mut self, envelope: ChipEnvelope) {
        self.env.set_config(envelope, self.sample_rate);
    }

    /// 現在のエンベロープ設定を返します。
    pub const fn envelope(&self) -> ChipEnvelope {
        self.env.config()
    }

    /// ピッチスイープ設定を更新します（`None` で解除）。
    pub fn set_sweep(&mut self, sweep: Option<PitchSweep>) {
        self.sweep = sweep;
        if let Some(sw) = sweep {
            let (factor, max_hz) = sw.step_factor_and_max(self.sample_rate);
            self.sweep_factor = factor;
            self.sweep_max_hz = max_hz;
        } else {
            self.sweep_factor = 1.0f32;
            self.sweep_max_hz = (self.sample_rate as f32) * 0.495f32;
        }
    }

    /// 現在のピッチスイープ設定を返します。
    pub const fn sweep(&self) -> Option<PitchSweep> {
        self.sweep
    }

    /// 波形生成品質モードを設定します。
    pub fn set_quality(&mut self, quality: WaveformQuality) {
        self.quality = quality;
    }

    /// 現在の波形生成品質モードを返します。
    pub const fn quality(&self) -> WaveformQuality {
        self.quality
    }

    /// 指定音程・ゲート長で発音を開始します。
    pub fn note_on(&mut self, pitch: Pitch, gate: GateLength) -> Result<(), SynthError> {
        let freq_hz = validate_voice_freq_hz(pitch.to_hz()?)?;
        let gate_frames = gate.to_frames(self.sample_rate)?;
        self.freq_hz = freq_hz;
        self.phase = 0;
        self.phase_step = calc_phase_step_u32(freq_hz, self.sample_rate);
        self.env.trigger(self.sample_rate);
        self.gate_remaining = gate_frames;
        self.active = gate_frames != Some(0);
        if let Some(sw) = self.sweep {
            let (factor, max_hz) = sw.step_factor_and_max(self.sample_rate);
            self.sweep_factor = factor;
            self.sweep_max_hz = max_hz;
        }
        Ok(())
    }

    /// 位相・エンベロープを維持したまま音程のみ変更します（レガート／ポルタメント向け）。
    pub fn set_pitch(&mut self, pitch: Pitch) -> Result<(), SynthError> {
        let freq_hz = validate_voice_freq_hz(pitch.to_hz()?)?;
        self.freq_hz = freq_hz;
        self.phase_step = calc_phase_step_u32(freq_hz, self.sample_rate);
        Ok(())
    }

    /// 現在の発音周波数（Hz）を返します。
    pub const fn current_frequency_hz(&self) -> f32 {
        self.freq_hz
    }

    /// 発音を停止します。
    pub fn note_off(&mut self) {
        self.active = false;
        self.gate_remaining = None;
    }

    /// 位相・エンベロープを含む全状態を初期化します。
    pub fn reset(&mut self) {
        self.phase = 0;
        self.env.reset();
        self.gate_remaining = None;
        self.active = false;
    }

    /// 現在発音中かどうかを返します。
    pub const fn is_active(&self) -> bool {
        self.active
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

        let raw_wave = match self.quality {
            WaveformQuality::RawSteps => {
                let idx = (self.phase >> 29) as usize;
                self.duty.step_table().get(idx).copied().unwrap_or(-1.0f32)
            }
            WaveformQuality::PolyBlep => {
                let t = ((self.phase as f64) * INV_U32_RANGE) as f32;
                let dt = ((self.phase_step as f64) * INV_U32_RANGE) as f32;
                let duty = self.duty.ratio();
                let mut val = if t < duty { 1.0f32 } else { -1.0f32 };
                val += poly_blep(t, dt);
                let mut t2 = t - duty;
                if t2 < 0.0f32 {
                    t2 += 1.0f32;
                }
                val -= poly_blep(t2, dt);
                sanitize_unit_f32(val)
            }
        };

        self.phase = self.phase.wrapping_add(self.phase_step);
        self.advance_sweep();

        let bipolar = sanitize_unit_f32(raw_wave * env_level);
        let unipolar = MathF::clamp(raw_wave * 0.5f32 + 0.5f32, 0.0f32, 1.0f32);
        let dac_level = MathF::clamp(unipolar * env_level * 15.0f32, 0.0f32, 15.0f32);
        (bipolar, dac_level)
    }

    fn advance_sweep(&mut self) {
        let Some(sw) = self.sweep else {
            return;
        };
        if self.sweep_factor == 1.0f32 {
            return;
        }
        let next_hz = self.freq_hz * self.sweep_factor;
        let min_hz = sw.min_hz();
        let max_hz = self.sweep_max_hz;
        if !next_hz.is_finite() || next_hz < min_hz {
            if sw.mute_at_limit() {
                self.active = false;
                self.gate_remaining = None;
            } else {
                self.freq_hz = min_hz;
                self.phase_step = calc_phase_step_u32(min_hz, self.sample_rate);
            }
            return;
        }
        if next_hz > max_hz {
            if sw.mute_at_limit() {
                self.active = false;
                self.gate_remaining = None;
            } else {
                self.freq_hz = max_hz;
                self.phase_step = calc_phase_step_u32(max_hz, self.sample_rate);
            }
            return;
        }
        self.freq_hz = next_hz;
        self.phase_step = calc_phase_step_u32(next_hz, self.sample_rate);
    }

    /// 次のバイポーラ 1 サンプル（`[-1.0, 1.0]`）を生成します。
    pub fn next_sample(&mut self) -> f32 {
        self.next_frame_pair().0
    }
}
