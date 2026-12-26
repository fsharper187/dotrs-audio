use dotrs::System::MathF;

use crate::envelope::WaveformQuality;
use crate::error::{flush_subnormal_f32, sanitize_unit_f32};
use crate::osc_pulse::poly_blep;

const DEFAULT_NOISE_SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const MIN_DUTY: f32 = 0.01f32;
const MAX_DUTY: f32 = 0.99f32;
const PINK_OUTPUT_GAIN: f32 = 0.18f32;

/// 汎用シンセオシレータが生成する 6 種の波形種別です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SynthWaveform {
    /// `MathF::sin` による純粋正弦波です。
    #[default]
    Sine,
    /// `[-1.0, 1.0]` の上昇ノコギリ波です。
    Saw,
    /// 連続可変デューティ比パルス波（PWM 対応）です。
    VariablePulse,
    /// ゼロクロス開始の滑らかな連続浮動小数点三角波です。
    Triangle,
    /// 決定論的 PRNG によるホワイトノイズです。
    WhiteNoise,
    /// Paul Kellet 7 段 IIR フィルタによる決定論的 1/f ピンクノイズです。
    PinkNoise,
}

/// 決定論的 SplitMix64 疑似乱数生成器（ヒープ確保ゼロ）です。
#[derive(Clone, Copy, Debug)]
pub(crate) struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub(crate) const fn new(seed: u64) -> Self {
        let safe_state = if seed == 0 { DEFAULT_NOISE_SEED } else { seed };
        Self { state: safe_state }
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// `[0.0, 1.0)` の決定論的一様乱数を返します。
    pub(crate) fn next_unit_f32(&mut self) -> f32 {
        let upper = (self.next_u64() >> 40) as u32;
        (upper as f32) * (1.0f32 / 16_777_216.0f32)
    }

    /// `[-1.0, 1.0]` の決定論的一様乱数を返します。
    pub(crate) fn next_bipolar_f32(&mut self) -> f32 {
        sanitize_unit_f32(self.next_unit_f32() * 2.0f32 - 1.0f32)
    }
}

const fn clamp_duty_f32(duty: f32) -> f32 {
    if !duty.is_finite() {
        return 0.5f32;
    }
    if duty < MIN_DUTY {
        MIN_DUTY
    } else if duty > MAX_DUTY {
        MAX_DUTY
    } else {
        duty
    }
}

fn clamp_osc_freq_hz(freq_hz: f32, sample_rate: u32) -> f32 {
    if !freq_hz.is_finite() || freq_hz <= 0.0f32 {
        return f32::from_bits(0);
    }
    let max_hz = (sample_rate as f32) * 0.495f32;
    if freq_hz > max_hz { max_hz } else { freq_hz }
}

/// 6 種波形・連続可変 PWM・PolyBLEP・決定論ノイズを備えた汎用オシレータです。
#[derive(Clone, Copy, Debug)]
pub struct SynthOscillator {
    sample_rate: u32,
    waveform: SynthWaveform,
    duty: f32,
    quality: WaveformQuality,
    freq_hz: f32,
    phase: f32,
    phase_inc: f32,
    noise_seed: u64,
    rng: SplitMix64,
    pink_b0: f32,
    pink_b1: f32,
    pink_b2: f32,
    pink_b3: f32,
    pink_b4: f32,
    pink_b5: f32,
    pink_b6: f32,
}

impl SynthOscillator {
    /// 指定サンプルレートで汎用オシレータを構築します（`0` 指定時は内部で `1` 以上に保護）。
    pub fn new(sample_rate: u32) -> Self {
        let safe_sr = sample_rate.max(1);
        let default_freq = clamp_osc_freq_hz(440.0f32, safe_sr);
        let phase_inc = default_freq / (safe_sr as f32);
        Self {
            sample_rate: safe_sr,
            waveform: SynthWaveform::Sine,
            duty: 0.5f32,
            quality: WaveformQuality::PolyBlep,
            freq_hz: default_freq,
            phase: f32::from_bits(0),
            phase_inc,
            noise_seed: DEFAULT_NOISE_SEED,
            rng: SplitMix64::new(DEFAULT_NOISE_SEED),
            pink_b0: f32::from_bits(0),
            pink_b1: f32::from_bits(0),
            pink_b2: f32::from_bits(0),
            pink_b3: f32::from_bits(0),
            pink_b4: f32::from_bits(0),
            pink_b5: f32::from_bits(0),
            pink_b6: f32::from_bits(0),
        }
    }

    /// 波形種別を指定したインスタンスを返します。
    pub fn with_waveform(mut self, waveform: SynthWaveform) -> Self {
        self.waveform = waveform;
        self
    }

    /// 波形種別を設定します。
    pub fn set_waveform(&mut self, waveform: SynthWaveform) {
        self.waveform = waveform;
    }

    /// 現在の波形種別を返します。
    pub const fn waveform(&self) -> SynthWaveform {
        self.waveform
    }

    /// パルス波のデューティ比を指定したインスタンスを返します（`[0.01, 0.99]` クランプ）。
    pub fn with_duty(mut self, duty: f32) -> Self {
        self.duty = clamp_duty_f32(duty);
        self
    }

    /// パルス波のデューティ比を設定します（`[0.01, 0.99]` クランプ）。
    pub fn set_duty(&mut self, duty: f32) {
        self.duty = clamp_duty_f32(duty);
    }

    /// 現在のデューティ比を返します。
    pub const fn duty(&self) -> f32 {
        self.duty
    }

    /// エイリアシング抑制モードを指定したインスタンスを返します。
    pub fn with_quality(mut self, quality: WaveformQuality) -> Self {
        self.quality = quality;
        self
    }

    /// エイリアシング抑制モードを設定します。
    pub fn set_quality(&mut self, quality: WaveformQuality) {
        self.quality = quality;
    }

    /// 現在のエイリアシング抑制モードを返します。
    pub const fn quality(&self) -> WaveformQuality {
        self.quality
    }

    /// ノイズシードを指定して PRNG とピンクノイズ状態を初期化したインスタンスを返します。
    pub fn with_noise_seed(mut self, seed: u64) -> Self {
        self.reseed_noise(seed);
        self
    }

    /// ノイズシードを再設定し、PRNG とピンクノイズ内部状態を初期化します。
    pub fn reseed_noise(&mut self, seed: u64) {
        self.noise_seed = seed;
        self.rng = SplitMix64::new(seed);
        self.reset_pink_state();
    }

    /// 現在設定されているノイズシードを返します。
    pub const fn noise_seed(&self) -> u64 {
        self.noise_seed
    }

    /// サンプルレートを更新します（`0` 指定時は内部で `1` 以上に保護）。
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let safe_sr = sample_rate.max(1);
        self.sample_rate = safe_sr;
        self.freq_hz = clamp_osc_freq_hz(self.freq_hz, safe_sr);
        self.phase_inc = self.freq_hz / (safe_sr as f32);
    }

    /// 現在の内部サンプルレートを返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 発振周波数を設定します（`[0.0, 0.495 * sample_rate]` クランプ）。
    pub fn set_frequency_hz(&mut self, freq_hz: f32) {
        let clamped = clamp_osc_freq_hz(freq_hz, self.sample_rate);
        self.freq_hz = clamped;
        self.phase_inc = clamped / (self.sample_rate as f32);
    }

    /// 現在の発振周波数（Hz）を返します。
    pub const fn frequency_hz(&self) -> f32 {
        self.freq_hz
    }

    /// 位相を厳密な `+0.0` にリセットします。
    pub fn reset_phase(&mut self) {
        self.phase = f32::from_bits(0);
    }

    /// ピンクノイズフィルタ状態を初期化します。
    fn reset_pink_state(&mut self) {
        self.pink_b0 = f32::from_bits(0);
        self.pink_b1 = f32::from_bits(0);
        self.pink_b2 = f32::from_bits(0);
        self.pink_b3 = f32::from_bits(0);
        self.pink_b4 = f32::from_bits(0);
        self.pink_b5 = f32::from_bits(0);
        self.pink_b6 = f32::from_bits(0);
    }

    fn next_pink_sample(&mut self) -> f32 {
        let white = self.rng.next_bipolar_f32();
        self.pink_b0 = flush_subnormal_f32(0.99886f32 * self.pink_b0 + white * 0.0555179f32);
        self.pink_b1 = flush_subnormal_f32(0.99332f32 * self.pink_b1 + white * 0.0750759f32);
        self.pink_b2 = flush_subnormal_f32(0.96900f32 * self.pink_b2 + white * 0.1538520f32);
        self.pink_b3 = flush_subnormal_f32(0.86650f32 * self.pink_b3 + white * 0.3104856f32);
        self.pink_b4 = flush_subnormal_f32(0.55000f32 * self.pink_b4 + white * 0.5329522f32);
        self.pink_b5 = flush_subnormal_f32(-0.7616f32 * self.pink_b5 - white * 0.0168980f32);
        let sum = self.pink_b0
            + self.pink_b1
            + self.pink_b2
            + self.pink_b3
            + self.pink_b4
            + self.pink_b5
            + self.pink_b6
            + white * 0.5362f32;
        self.pink_b6 = flush_subnormal_f32(white * 0.115926f32);
        sanitize_unit_f32(sum * PINK_OUTPUT_GAIN)
    }

    /// PWM オフセットなしで次の 1 サンプル（`[-1.0, 1.0]`）を生成します。
    pub fn next_sample(&mut self) -> f32 {
        self.next_sample_with_pwm(0.0f32)
    }

    /// パルス幅変調オフセット付きで次の 1 サンプル（`[-1.0, 1.0]`）を生成します。
    pub fn next_sample_with_pwm(&mut self, pwm_offset: f32) -> f32 {
        let t = self.phase;
        let dt = self.phase_inc;

        let out = match self.waveform {
            SynthWaveform::Sine => sanitize_unit_f32(MathF::sin(t * MathF::TAU)),
            SynthWaveform::Saw => {
                let mut val = 2.0f32 * t - 1.0f32;
                if self.quality == WaveformQuality::PolyBlep {
                    val -= poly_blep(t, dt);
                }
                sanitize_unit_f32(val)
            }
            SynthWaveform::VariablePulse => {
                let safe_pwm = if pwm_offset.is_finite() {
                    pwm_offset
                } else {
                    0.0f32
                };
                let eff_duty = clamp_duty_f32(self.duty + safe_pwm);
                let mut val = if t < eff_duty { 1.0f32 } else { -1.0f32 };
                if self.quality == WaveformQuality::PolyBlep {
                    val += poly_blep(t, dt);
                    let t2 = if t >= eff_duty {
                        t - eff_duty
                    } else {
                        t + 1.0f32 - eff_duty
                    };
                    val -= poly_blep(t2, dt);
                }
                sanitize_unit_f32(val)
            }
            SynthWaveform::Triangle => {
                let val = if t < 0.25f32 {
                    4.0f32 * t
                } else if t < 0.75f32 {
                    2.0f32 - 4.0f32 * t
                } else {
                    4.0f32 * t - 4.0f32
                };
                sanitize_unit_f32(val)
            }
            SynthWaveform::WhiteNoise => self.rng.next_bipolar_f32(),
            SynthWaveform::PinkNoise => self.next_pink_sample(),
        };

        let mut next_phase = t + dt;
        if !next_phase.is_finite() || next_phase < 0.0f32 {
            next_phase = f32::from_bits(0);
        } else if next_phase >= 1.0f32 {
            next_phase -= MathF::floor(next_phase);
            if next_phase >= 1.0f32 {
                next_phase = f32::from_bits(0);
            }
        }
        self.phase = next_phase;
        out
    }
}
