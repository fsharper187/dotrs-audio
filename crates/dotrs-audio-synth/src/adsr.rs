use dotrs::System::MathF;

use crate::error::clamp_gain_f32;

/// ADSR エンベロープの現在のステージです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AdsrStage {
    #[default]
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

/// エンベロープの補間カーブ種別です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EnvelopeCurve {
    /// 線形補間です。
    #[default]
    Linear,
    /// 決定論的 2 次多項式による擬似指数カーブです。
    Exponential,
}

/// 発音中リトリガ時の開始レベル挙動です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RetriggerMode {
    /// 現在レベルからピークへ上昇してクリックノイズを防止します（既定）。
    #[default]
    FromCurrentLevel,
    /// `0.0` から Attack を再開します。
    ResetToZero,
}

fn sanitize_non_neg_secs(secs: f32) -> f32 {
    if !secs.is_finite() || secs <= 0.0f32 {
        f32::from_bits(0)
    } else {
        secs
    }
}

fn secs_to_samples(secs: f32, sample_rate: u32) -> u64 {
    let safe_secs = sanitize_non_neg_secs(secs);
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

/// ADSR エンベロープ設定（ワンショット自動ゲート保持対応）です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdsrConfig {
    attack_secs: f32,
    decay_secs: f32,
    sustain_level: f32,
    release_secs: f32,
    sustain_hold_secs: Option<f32>,
    curve: EnvelopeCurve,
    retrigger_mode: RetriggerMode,
}

impl Default for AdsrConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl AdsrConfig {
    /// 既定の ADSR 設定（5ms / 80ms / 0.70 / 120ms / Linear / FromCurrentLevel）を構築します。
    pub const fn new() -> Self {
        Self {
            attack_secs: 0.005f32,
            decay_secs: 0.080f32,
            sustain_level: 0.70f32,
            release_secs: 0.120f32,
            sustain_hold_secs: None,
            curve: EnvelopeCurve::Linear,
            retrigger_mode: RetriggerMode::FromCurrentLevel,
        }
    }

    /// アタック時間（秒）を設定します。
    pub const fn with_attack_secs(mut self, secs: f32) -> Self {
        self.attack_secs = if secs.is_finite() && secs > 0.0f32 {
            secs
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// ディケイ時間（秒）を設定します。
    pub const fn with_decay_secs(mut self, secs: f32) -> Self {
        self.decay_secs = if secs.is_finite() && secs > 0.0f32 {
            secs
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// サステインレベル（`[0.0, 1.0]` クランプ）を設定します。
    pub const fn with_sustain_level(mut self, level: f32) -> Self {
        self.sustain_level = clamp_gain_f32(level);
        self
    }

    /// リリース時間（秒）を設定します。
    pub const fn with_release_secs(mut self, secs: f32) -> Self {
        self.release_secs = if secs.is_finite() && secs > 0.0f32 {
            secs
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// ワンショット用自動ゲート保持時間（秒）を設定します（`Some(0.0)` は Decay 直後に Release）。
    pub const fn with_sustain_hold_secs(mut self, hold: Option<f32>) -> Self {
        self.sustain_hold_secs = match hold {
            Some(secs) => {
                if secs.is_finite() && secs > 0.0f32 {
                    Some(secs)
                } else {
                    Some(f32::from_bits(0))
                }
            }
            None => None,
        };
        self
    }

    /// 補間カーブ種別を設定します。
    pub const fn with_curve(mut self, curve: EnvelopeCurve) -> Self {
        self.curve = curve;
        self
    }

    /// 発音中リトリガ時のモードを設定します。
    pub const fn with_retrigger_mode(mut self, mode: RetriggerMode) -> Self {
        self.retrigger_mode = mode;
        self
    }

    /// アタック時間（秒）を返します。
    pub const fn attack_secs(&self) -> f32 {
        self.attack_secs
    }

    /// ディケイ時間（秒）を返します。
    pub const fn decay_secs(&self) -> f32 {
        self.decay_secs
    }

    /// サステインレベル（`[0.0, 1.0]`）を返します。
    pub const fn sustain_level(&self) -> f32 {
        self.sustain_level
    }

    /// リリース時間（秒）を返します。
    pub const fn release_secs(&self) -> f32 {
        self.release_secs
    }

    /// ワンショット自動ゲート保持時間（秒）を返します。
    pub const fn sustain_hold_secs(&self) -> Option<f32> {
        self.sustain_hold_secs
    }

    /// 補間カーブ種別を返します。
    pub const fn curve(&self) -> EnvelopeCurve {
        self.curve
    }

    /// リトリガモードを返します。
    pub const fn retrigger_mode(&self) -> RetriggerMode {
        self.retrigger_mode
    }
}

/// サンプルカウント基準で決定論動作する ADSR エンベロープ生成器です。
#[derive(Clone, Copy, Debug)]
pub struct AdsrEnvelope {
    config: AdsrConfig,
    sample_rate: u32,
    stage: AdsrStage,
    current_level: f32,
    stage_start_level: f32,
    stage_elapsed: u64,
    attack_samples: u64,
    decay_samples: u64,
    hold_samples: Option<u64>,
    release_samples: u64,
}

impl AdsrEnvelope {
    /// 設定とサンプルレートから ADSR エンベロープを構築します。
    pub fn new(config: AdsrConfig, sample_rate: u32) -> Self {
        let safe_sr = sample_rate.max(1);
        let mut env = Self {
            config,
            sample_rate: safe_sr,
            stage: AdsrStage::Idle,
            current_level: f32::from_bits(0),
            stage_start_level: f32::from_bits(0),
            stage_elapsed: 0,
            attack_samples: 0,
            decay_samples: 0,
            hold_samples: None,
            release_samples: 0,
        };
        env.recompute_lengths();
        env
    }

    fn recompute_lengths(&mut self) {
        self.attack_samples = secs_to_samples(self.config.attack_secs, self.sample_rate);
        self.decay_samples = secs_to_samples(self.config.decay_secs, self.sample_rate);
        self.release_samples = secs_to_samples(self.config.release_secs, self.sample_rate);
        self.hold_samples = self
            .config
            .sustain_hold_secs
            .map(|secs| secs_to_samples(secs, self.sample_rate));
    }

    /// 現在の設定を返します。
    pub const fn config(&self) -> AdsrConfig {
        self.config
    }

    /// エンベロープ設定を更新します。
    pub fn set_config(&mut self, config: AdsrConfig) {
        self.config = config;
        self.recompute_lengths();
    }

    /// 現在の内部サンプルレートを返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// サンプルレートを更新します。
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(1);
        self.recompute_lengths();
    }

    /// ノートオンを発火し、Attack ステージ（0 秒時は次ステージ）へ遷移します。
    pub fn note_on(&mut self) {
        self.recompute_lengths();
        let start = match self.config.retrigger_mode {
            RetriggerMode::FromCurrentLevel => {
                if self.stage == AdsrStage::Idle {
                    f32::from_bits(0)
                } else {
                    self.current_level
                }
            }
            RetriggerMode::ResetToZero => f32::from_bits(0),
        };
        self.stage_start_level = clamp_gain_f32(start);
        self.current_level = self.stage_start_level;
        self.stage_elapsed = 0;

        if self.attack_samples > 0 {
            self.stage = AdsrStage::Attack;
        } else {
            self.enter_decay_or_beyond();
        }
    }

    fn enter_decay_or_beyond(&mut self) {
        self.current_level = 1.0f32;
        self.stage_start_level = 1.0f32;
        self.stage_elapsed = 0;
        if self.decay_samples > 0 {
            self.stage = AdsrStage::Decay;
        } else {
            self.enter_sustain_or_release();
        }
    }

    fn enter_sustain_or_release(&mut self) {
        self.current_level = self.config.sustain_level;
        self.stage_start_level = self.config.sustain_level;
        self.stage_elapsed = 0;
        if self.hold_samples == Some(0) {
            self.begin_release();
        } else {
            self.stage = AdsrStage::Sustain;
        }
    }

    fn begin_release(&mut self) {
        if self.stage == AdsrStage::Idle {
            return;
        }
        self.stage_start_level = clamp_gain_f32(self.current_level);
        self.stage_elapsed = 0;
        if self.release_samples == 0 || self.stage_start_level == 0.0f32 {
            self.current_level = f32::from_bits(0);
            self.stage_start_level = f32::from_bits(0);
            self.stage = AdsrStage::Idle;
        } else {
            self.stage = AdsrStage::Release;
        }
    }

    /// ノートオフを発火します（どのステージからでも現在レベルから `0.0` へ滑らかに減衰）。
    pub fn note_off(&mut self) {
        if self.stage == AdsrStage::Idle || self.stage == AdsrStage::Release {
            return;
        }
        self.begin_release();
    }

    /// エンベロープを即時 `Idle` / `+0.0` へ初期化します。
    pub fn reset(&mut self) {
        self.stage = AdsrStage::Idle;
        self.current_level = f32::from_bits(0);
        self.stage_start_level = f32::from_bits(0);
        self.stage_elapsed = 0;
    }

    /// 現在のステージを返します。
    pub const fn stage(&self) -> AdsrStage {
        self.stage
    }

    /// 現在のエンベロープレベル（`[0.0, 1.0]`）を返します。
    pub const fn current_level(&self) -> f32 {
        self.current_level
    }

    /// エンベロープが稼働中（`Idle` 以外）かどうかを返します。
    pub const fn is_active(&self) -> bool {
        !matches!(self.stage, AdsrStage::Idle)
    }

    fn shape_attack(&self, t: f32) -> f32 {
        match self.config.curve {
            EnvelopeCurve::Linear => t,
            EnvelopeCurve::Exponential => {
                let inv = 1.0f32 - t;
                1.0f32 - inv * inv
            }
        }
    }

    fn shape_fall(&self, t: f32) -> f32 {
        let inv = 1.0f32 - t;
        match self.config.curve {
            EnvelopeCurve::Linear => inv,
            EnvelopeCurve::Exponential => inv * inv,
        }
    }

    /// 1 サンプル進め、現在のエンベロープレベル（`[0.0, 1.0]`）を返します。
    pub fn next_level(&mut self) -> f32 {
        match self.stage {
            AdsrStage::Idle => f32::from_bits(0),
            AdsrStage::Attack => {
                if self.attack_samples == 0 {
                    self.enter_decay_or_beyond();
                    return clamp_gain_f32(self.current_level);
                }
                let next_step = self.stage_elapsed.saturating_add(1);
                let t = MathF::clamp((next_step as f32) / (self.attack_samples as f32), 0.0, 1.0);
                let shaped = self.shape_attack(t);
                let level = self.stage_start_level + (1.0f32 - self.stage_start_level) * shaped;
                self.current_level = clamp_gain_f32(level);
                self.stage_elapsed = next_step;
                if next_step >= self.attack_samples {
                    self.enter_decay_or_beyond();
                }
                self.current_level
            }
            AdsrStage::Decay => {
                if self.decay_samples == 0 {
                    self.enter_sustain_or_release();
                    return clamp_gain_f32(self.current_level);
                }
                let next_step = self.stage_elapsed.saturating_add(1);
                let t = MathF::clamp((next_step as f32) / (self.decay_samples as f32), 0.0, 1.0);
                let rem = self.shape_fall(t);
                let sustain = self.config.sustain_level;
                let level = sustain + (1.0f32 - sustain) * rem;
                self.current_level = clamp_gain_f32(level);
                self.stage_elapsed = next_step;
                if next_step >= self.decay_samples {
                    self.enter_sustain_or_release();
                }
                self.current_level
            }
            AdsrStage::Sustain => {
                self.current_level = self.config.sustain_level;
                if let Some(hold) = self.hold_samples {
                    let next_step = self.stage_elapsed.saturating_add(1);
                    self.stage_elapsed = next_step;
                    if next_step >= hold {
                        self.begin_release();
                    }
                }
                self.current_level
            }
            AdsrStage::Release => {
                if self.release_samples == 0 {
                    self.reset();
                    return f32::from_bits(0);
                }
                let next_step = self.stage_elapsed.saturating_add(1);
                let t = MathF::clamp((next_step as f32) / (self.release_samples as f32), 0.0, 1.0);
                let rem = self.shape_fall(t);
                let level = self.stage_start_level * rem;
                self.stage_elapsed = next_step;
                if next_step >= self.release_samples {
                    self.reset();
                    return f32::from_bits(0);
                }
                self.current_level = clamp_gain_f32(level);
                self.current_level
            }
        }
    }
}
