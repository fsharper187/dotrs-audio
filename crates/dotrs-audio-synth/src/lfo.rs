use dotrs::System::MathF;

use crate::error::{clamp_gain_f32, sanitize_unit_f32};

const MAX_ABS_SEMITONES: f32 = 120.0f32;
const LN2_OVER_12: f32 = core::f32::consts::LN_2 / 12.0f32;

/// 半音オフセットを周波数倍率へ 3 環境 0 ULP 決定論変換します。
pub fn semitones_to_freq_ratio(semitones: f32) -> f32 {
    if !semitones.is_finite() || semitones == 0.0f32 {
        return 1.0f32;
    }
    let clamped = MathF::clamp(semitones, -MAX_ABS_SEMITONES, MAX_ABS_SEMITONES);
    MathF::exp(clamped * LN2_OVER_12)
}

fn sanitize_non_neg(v: f32) -> f32 {
    if !v.is_finite() || v <= 0.0f32 {
        f32::from_bits(0)
    } else {
        v
    }
}

fn wrap_unit_phase(phase: f32) -> f32 {
    if !phase.is_finite() {
        return f32::from_bits(0);
    }
    let wrapped = phase - MathF::floor(phase);
    if !wrapped.is_finite() || wrapped < 0.0f32 || wrapped >= 1.0f32 {
        f32::from_bits(0)
    } else {
        wrapped
    }
}

fn secs_to_samples(secs: f32, sample_rate: u32) -> u64 {
    let safe_secs = sanitize_non_neg(secs);
    if safe_secs <= 0.0f32 {
        return 0;
    }
    let scaled = MathF::round(safe_secs * (sample_rate as f32));
    if !scaled.is_finite() || scaled <= 0.0f32 {
        return 0;
    }
    if scaled >= (u64::MAX as f32) {
        u64::MAX
    } else {
        scaled as u64
    }
}

/// LFO（低周波発振器）の波形種別です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LfoWaveform {
    #[default]
    Sine,
    Triangle,
    SawUp,
    SawDown,
    Square,
}

/// LFO 設定です（遅延待機時間・フェードイン時間・初期位相対応）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LfoConfig {
    waveform: LfoWaveform,
    rate_hz: f32,
    delay_secs: f32,
    fade_in_secs: f32,
    initial_phase: f32,
}

impl Default for LfoConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl LfoConfig {
    /// 既定の LFO 設定（`Sine` / 5.0 Hz / 遅延 0 / フェードイン 0）を構築します。
    pub const fn new() -> Self {
        Self {
            waveform: LfoWaveform::Sine,
            rate_hz: 5.0f32,
            delay_secs: f32::from_bits(0),
            fade_in_secs: f32::from_bits(0),
            initial_phase: f32::from_bits(0),
        }
    }

    /// 波形種別を設定します。
    pub const fn with_waveform(mut self, waveform: LfoWaveform) -> Self {
        self.waveform = waveform;
        self
    }

    /// 発振周波数（Hz、`>= 0.0`）を設定します。
    pub const fn with_rate_hz(mut self, rate_hz: f32) -> Self {
        self.rate_hz = if rate_hz.is_finite() && rate_hz > 0.0f32 {
            rate_hz
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// ノート開始後の変調待機時間（秒）を設定します。
    pub const fn with_delay_secs(mut self, delay_secs: f32) -> Self {
        self.delay_secs = if delay_secs.is_finite() && delay_secs > 0.0f32 {
            delay_secs
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// 待機終了後に変調深さを `0.0 -> 1.0` へ立ち上げる時間（秒）を設定します。
    pub const fn with_fade_in_secs(mut self, fade_in_secs: f32) -> Self {
        self.fade_in_secs = if fade_in_secs.is_finite() && fade_in_secs > 0.0f32 {
            fade_in_secs
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// 初期位相（`[0.0, 1.0)`）を設定します。
    pub fn with_initial_phase(mut self, phase: f32) -> Self {
        self.initial_phase = wrap_unit_phase(phase);
        self
    }

    /// 波形種別を返します。
    pub const fn waveform(&self) -> LfoWaveform {
        self.waveform
    }

    /// 発振周波数（Hz）を返します。
    pub const fn rate_hz(&self) -> f32 {
        self.rate_hz
    }

    /// 変調待機時間（秒）を返します。
    pub const fn delay_secs(&self) -> f32 {
        self.delay_secs
    }

    /// 変調フェードイン時間（秒）を返します。
    pub const fn fade_in_secs(&self) -> f32 {
        self.fade_in_secs
    }

    /// 初期位相（`[0.0, 1.0)`）を返します。
    pub const fn initial_phase(&self) -> f32 {
        self.initial_phase
    }
}

/// 遅延待機とフェードインを備えた低周波発振器です。
#[derive(Clone, Copy, Debug)]
pub struct Lfo {
    config: LfoConfig,
    sample_rate: u32,
    phase: f32,
    phase_inc: f32,
    elapsed_samples: u64,
    delay_samples: u64,
    fade_in_samples: u64,
}

impl Lfo {
    /// 設定とサンプルレートから LFO を構築します。
    pub fn new(config: LfoConfig, sample_rate: u32) -> Self {
        let safe_sr = sample_rate.max(1);
        let mut lfo = Self {
            config,
            sample_rate: safe_sr,
            phase: wrap_unit_phase(config.initial_phase),
            phase_inc: f32::from_bits(0),
            elapsed_samples: 0,
            delay_samples: 0,
            fade_in_samples: 0,
        };
        lfo.recompute();
        lfo
    }

    fn recompute(&mut self) {
        let safe_rate = sanitize_non_neg(self.config.rate_hz);
        self.phase_inc = safe_rate / (self.sample_rate as f32);
        self.delay_samples = secs_to_samples(self.config.delay_secs, self.sample_rate);
        self.fade_in_samples = secs_to_samples(self.config.fade_in_secs, self.sample_rate);
    }

    /// 現在の設定を返します。
    pub const fn config(&self) -> LfoConfig {
        self.config
    }

    /// 設定を更新します。
    pub fn set_config(&mut self, config: LfoConfig) {
        self.config = config;
        self.recompute();
    }

    /// 現在のサンプルレートを返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// サンプルレートを更新します。
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(1);
        self.recompute();
    }

    /// 発音開始に合わせて位相・遅延・フェードインカウンタをリセットします。
    pub fn trigger(&mut self) {
        self.phase = wrap_unit_phase(self.config.initial_phase);
        self.elapsed_samples = 0;
    }

    /// 初期状態へリセットします。
    pub fn reset(&mut self) {
        self.trigger();
    }

    fn next_raw_bipolar_and_scale(&mut self) -> (f32, f32) {
        let scale = if self.elapsed_samples < self.delay_samples {
            f32::from_bits(0)
        } else if self.fade_in_samples == 0 {
            1.0f32
        } else {
            let fade_pos = self
                .elapsed_samples
                .saturating_sub(self.delay_samples)
                .saturating_add(1);
            if fade_pos >= self.fade_in_samples {
                1.0f32
            } else {
                clamp_gain_f32((fade_pos as f32) / (self.fade_in_samples as f32))
            }
        };

        let t = self.phase;
        let raw = match self.config.waveform {
            LfoWaveform::Sine => sanitize_unit_f32(MathF::sin(t * MathF::TAU)),
            LfoWaveform::Triangle => {
                let v = if t < 0.25f32 {
                    4.0f32 * t
                } else if t < 0.75f32 {
                    2.0f32 - 4.0f32 * t
                } else {
                    4.0f32 * t - 4.0f32
                };
                sanitize_unit_f32(v)
            }
            LfoWaveform::SawUp => sanitize_unit_f32(2.0f32 * t - 1.0f32),
            LfoWaveform::SawDown => sanitize_unit_f32(1.0f32 - 2.0f32 * t),
            LfoWaveform::Square => {
                if t < 0.5f32 {
                    1.0f32
                } else {
                    -1.0f32
                }
            }
        };

        self.phase = wrap_unit_phase(t + self.phase_inc);
        self.elapsed_samples = self.elapsed_samples.saturating_add(1);
        (raw, scale)
    }

    /// 遅延フェードイン係数適用済みの `[-1.0, 1.0]` 変調値を返します。
    pub fn next_bipolar(&mut self) -> f32 {
        let (raw, scale) = self.next_raw_bipolar_and_scale();
        sanitize_unit_f32(raw * scale)
    }

    /// 遅延フェードイン係数適用済みの `[0.0, 1.0]` 変調値を返します。
    pub fn next_unipolar(&mut self) -> f32 {
        let (raw, scale) = self.next_raw_bipolar_and_scale();
        clamp_gain_f32((raw * 0.5f32 + 0.5f32) * scale)
    }
}

/// パラメトリックピッチスイープおよび階段状ステップジャンプの設定です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PitchEnvelopeConfig {
    start_semitones: f32,
    end_semitones: f32,
    sweep_secs: f32,
    step_delay_secs: Option<f32>,
    step_semitones: f32,
}

impl Default for PitchEnvelopeConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl PitchEnvelopeConfig {
    /// 変調なしの既定ピッチエンベロープ設定を構築します。
    pub const fn new() -> Self {
        Self {
            start_semitones: f32::from_bits(0),
            end_semitones: f32::from_bits(0),
            sweep_secs: f32::from_bits(0),
            step_delay_secs: None,
            step_semitones: f32::from_bits(0),
        }
    }

    /// 開始時のピッチオフセット（半音）を設定します。
    pub const fn with_start_semitones(mut self, semitones: f32) -> Self {
        self.start_semitones = if semitones.is_finite() {
            semitones
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// スイープ完了時の到達ピッチオフセット（半音）を設定します。
    pub const fn with_end_semitones(mut self, semitones: f32) -> Self {
        self.end_semitones = if semitones.is_finite() {
            semitones
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// スイープ時間（秒）を設定します。
    pub const fn with_sweep_secs(mut self, secs: f32) -> Self {
        self.sweep_secs = if secs.is_finite() && secs > 0.0f32 {
            secs
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// 指定秒数経過後に階段状に加算するステップジャンプを設定します。
    pub const fn with_step(mut self, delay_secs: Option<f32>, semitones: f32) -> Self {
        self.step_delay_secs = match delay_secs {
            Some(secs) => {
                if secs.is_finite() && secs > 0.0f32 {
                    Some(secs)
                } else {
                    Some(f32::from_bits(0))
                }
            }
            None => None,
        };
        self.step_semitones = if semitones.is_finite() {
            semitones
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// 開始ピッチオフセット（半音）を返します。
    pub const fn start_semitones(&self) -> f32 {
        self.start_semitones
    }

    /// 終了ピッチオフセット（半音）を返します。
    pub const fn end_semitones(&self) -> f32 {
        self.end_semitones
    }

    /// スイープ時間（秒）を返します。
    pub const fn sweep_secs(&self) -> f32 {
        self.sweep_secs
    }

    /// ステップジャンプ遅延時間（秒）を返します。
    pub const fn step_delay_secs(&self) -> Option<f32> {
        self.step_delay_secs
    }

    /// ステップジャンプ加算量（半音）を返します。
    pub const fn step_semitones(&self) -> f32 {
        self.step_semitones
    }
}

/// サンプルカウント基準のピッチスイープ／ステップジャンプ実行器です。
#[derive(Clone, Copy, Debug)]
pub struct PitchEnvelope {
    config: PitchEnvelopeConfig,
    sample_rate: u32,
    elapsed_samples: u64,
    sweep_samples: u64,
    step_delay_samples: Option<u64>,
}

impl PitchEnvelope {
    /// 設定とサンプルレートからピッチエンベロープを構築します。
    pub fn new(config: PitchEnvelopeConfig, sample_rate: u32) -> Self {
        let safe_sr = sample_rate.max(1);
        let mut env = Self {
            config,
            sample_rate: safe_sr,
            elapsed_samples: 0,
            sweep_samples: 0,
            step_delay_samples: None,
        };
        env.recompute();
        env
    }

    fn recompute(&mut self) {
        self.sweep_samples = secs_to_samples(self.config.sweep_secs, self.sample_rate);
        self.step_delay_samples = self
            .config
            .step_delay_secs
            .map(|secs| secs_to_samples(secs, self.sample_rate));
    }

    /// 現在の設定を返します。
    pub const fn config(&self) -> PitchEnvelopeConfig {
        self.config
    }

    /// 設定を更新します。
    pub fn set_config(&mut self, config: PitchEnvelopeConfig) {
        self.config = config;
        self.recompute();
    }

    /// 現在のサンプルレートを返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// サンプルレートを更新します。
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(1);
        self.recompute();
    }

    /// 発音開始に合わせて経過サンプルをリセットします。
    pub fn trigger(&mut self) {
        self.elapsed_samples = 0;
    }

    /// 初期状態へリセットします。
    pub fn reset(&mut self) {
        self.elapsed_samples = 0;
    }

    /// 1 サンプル進め、現在の総ピッチオフセット（半音）を返します。
    pub fn next_semitones(&mut self) -> f32 {
        let sweep_semi = if self.sweep_samples == 0 {
            self.config.end_semitones
        } else {
            let t = MathF::clamp(
                (self.elapsed_samples as f32) / (self.sweep_samples as f32),
                0.0f32,
                1.0f32,
            );
            self.config.start_semitones
                + (self.config.end_semitones - self.config.start_semitones) * t
        };

        let step_semi = match self.step_delay_samples {
            Some(delay) if self.elapsed_samples >= delay => self.config.step_semitones,
            _ => f32::from_bits(0),
        };

        self.elapsed_samples = self.elapsed_samples.saturating_add(1);
        let total = sweep_semi + step_semi;
        if total == 0.0f32 || !total.is_finite() {
            f32::from_bits(0)
        } else {
            total
        }
    }

    /// 1 サンプル進め、現在の周波数倍率を返します。
    pub fn next_freq_ratio(&mut self) -> f32 {
        semitones_to_freq_ratio(self.next_semitones())
    }
}
