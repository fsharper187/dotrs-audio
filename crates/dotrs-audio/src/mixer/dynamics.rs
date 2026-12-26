use dotrs::System::MathF;
use dotrs_audio_core::sanitize_sample_f32;

const MIN_THRESHOLD: f32 = 0.10f32;
const MAX_CEILING: f32 = 1.0f32;
const SUBNORMAL_FLOOR: f32 = 1.0e-20f32;

fn flush_subnormal(v: f32) -> f32 {
    if !v.is_finite() || MathF::abs(v) < SUBNORMAL_FLOOR {
        f32::from_bits(0)
    } else {
        v
    }
}

/// マスター段ソフトクリッパの動作モードです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SoftClipMode {
    /// ソフトクリッパをバイパスします。
    Bypass,
    /// `|u| < 1.5` で `c * (u - (4/27) * u^3)`、`C^1` 連続な 3 次多項式サチュレーションです（既定）。
    #[default]
    PolynomialCubic,
    /// `dotrs::System::MathF::tanh` による 3 環境 0 ULP 決定論サチュレーションです。
    Tanh,
}

impl SoftClipMode {
    /// SPSC パック用の種別タグへ変換します。
    pub(crate) const fn to_u8(self) -> u8 {
        match self {
            Self::Bypass => 0,
            Self::PolynomialCubic => 1,
            Self::Tanh => 2,
        }
    }

    /// SPSC パック用の種別タグから復元します。
    pub(crate) const fn from_u8(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Bypass),
            1 => Some(Self::PolynomialCubic),
            2 => Some(Self::Tanh),
            _ => None,
        }
    }
}

/// 単一非負振幅 `peak` に対して指定ソフトクリップ曲線を適用します。
fn soft_clip_magnitude(peak: f32, ceiling: f32, mode: SoftClipMode) -> f32 {
    let c = MathF::clamp(ceiling, MIN_THRESHOLD, MAX_CEILING);
    let abs_p = MathF::abs(peak);
    if !abs_p.is_finite() || abs_p == 0.0f32 {
        return f32::from_bits(0);
    }
    match mode {
        SoftClipMode::Bypass => abs_p,
        SoftClipMode::PolynomialCubic => {
            let u = abs_p / c;
            if u >= 1.5f32 {
                c
            } else {
                let cubic = u - (4.0f32 / 27.0f32) * u * u * u;
                MathF::clamp(c * cubic, 0.0f32, c)
            }
        }
        SoftClipMode::Tanh => {
            let u = abs_p / c;
            let shaped = c * MathF::tanh(u);
            MathF::clamp(shaped, 0.0f32, c)
        }
    }
}

/// ステレオリンクでソフトクリッパを適用し、定位（L/R 比率）を維持します。
pub(crate) fn apply_soft_clip_stereo(
    left: f32,
    right: f32,
    ceiling: f32,
    mode: SoftClipMode,
) -> (f32, f32) {
    if mode == SoftClipMode::Bypass {
        return (left, right);
    }
    let peak = MathF::max(MathF::abs(left), MathF::abs(right));
    if !peak.is_finite() || peak <= 0.0f32 {
        return (f32::from_bits(0), f32::from_bits(0));
    }
    let clipped_peak = soft_clip_magnitude(peak, ceiling, mode);
    let scale = clipped_peak / peak;
    (left * scale, right * scale)
}

/// ステレオリンク・ピークリミッタの設定値です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasterLimiterConfig {
    enabled: bool,
    threshold: f32,
    ceiling: f32,
    attack_secs: f32,
    release_secs: f32,
}

impl Default for MasterLimiterConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl MasterLimiterConfig {
    /// 既定設定（有効・threshold `0.85`・ceiling `0.98`・attack `0.5ms`・release `80ms`）を構築します。
    pub const fn new() -> Self {
        Self {
            enabled: true,
            threshold: 0.85f32,
            ceiling: 0.98f32,
            attack_secs: 0.0005f32,
            release_secs: 0.080f32,
        }
    }

    /// 有効／無効を設定します。
    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// リミッタ作動しきい値（`[0.10, 1.0]` クランプ）を設定します。
    pub const fn with_threshold(mut self, threshold: f32) -> Self {
        let clamped = if !threshold.is_finite() || threshold < MIN_THRESHOLD {
            MIN_THRESHOLD
        } else if threshold > MAX_CEILING {
            MAX_CEILING
        } else {
            threshold
        };
        self.threshold = clamped;
        if self.ceiling < self.threshold {
            self.ceiling = self.threshold;
        }
        self
    }

    /// 出力天井レベル（`[threshold, 1.0]` クランプ）を設定します。
    pub const fn with_ceiling(mut self, ceiling: f32) -> Self {
        let clamped = if !ceiling.is_finite() || ceiling < self.threshold {
            self.threshold
        } else if ceiling > MAX_CEILING {
            MAX_CEILING
        } else {
            ceiling
        };
        self.ceiling = clamped;
        self
    }

    /// アタック時定数（秒、`>= 0.0`）を設定します。
    pub const fn with_attack_secs(mut self, secs: f32) -> Self {
        self.attack_secs = if secs.is_finite() && secs > 0.0f32 {
            secs
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// リリース時定数（秒、`>= 0.0`）を設定します。
    pub const fn with_release_secs(mut self, secs: f32) -> Self {
        self.release_secs = if secs.is_finite() && secs > 0.0f32 {
            secs
        } else {
            f32::from_bits(0)
        };
        self
    }

    /// リミッタが有効かどうかを返します。
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// しきい値を返します。
    pub const fn threshold(&self) -> f32 {
        self.threshold
    }

    /// 天井レベルを返します。
    pub const fn ceiling(&self) -> f32 {
        self.ceiling
    }

    /// アタック時定数（秒）を返します。
    pub const fn attack_secs(&self) -> f32 {
        self.attack_secs
    }

    /// リリース時定数（秒）を返します。
    pub const fn release_secs(&self) -> f32 {
        self.release_secs
    }
}

/// 定位を崩さないステレオリンク包絡線ピークリミッタです。
#[derive(Clone, Copy, Debug)]
pub struct MasterLimiter {
    config: MasterLimiterConfig,
    sample_rate: u32,
    attack_coeff: f32,
    release_coeff: f32,
    envelope: f32,
    gain_reduction: f32,
}

impl MasterLimiter {
    /// 設定とサンプルレートからマスターリミッタを構築します。
    pub fn new(config: MasterLimiterConfig, sample_rate: u32) -> Self {
        let safe_sr = sample_rate.max(1);
        let mut limiter = Self {
            config,
            sample_rate: safe_sr,
            attack_coeff: f32::from_bits(0),
            release_coeff: f32::from_bits(0),
            envelope: f32::from_bits(0),
            gain_reduction: 1.0f32,
        };
        limiter.recompute_coeffs();
        limiter
    }

    fn recompute_coeffs(&mut self) {
        let sr = self.sample_rate as f32;
        self.attack_coeff = if self.config.attack_secs <= 0.0f32 {
            f32::from_bits(0)
        } else {
            MathF::exp(-1.0f32 / (self.config.attack_secs * sr))
        };
        self.release_coeff = if self.config.release_secs <= 0.0f32 {
            f32::from_bits(0)
        } else {
            MathF::exp(-1.0f32 / (self.config.release_secs * sr))
        };
    }

    /// 現在の設定を返します。
    pub const fn config(&self) -> MasterLimiterConfig {
        self.config
    }

    /// 設定を更新し、時定数係数を再計算します。
    pub fn set_config(&mut self, config: MasterLimiterConfig) {
        self.config = config;
        self.recompute_coeffs();
    }

    /// リミッタの有効／無効を切り替えます。
    pub fn set_enabled(&mut self, enabled: bool) {
        self.config.enabled = enabled;
        if !enabled {
            self.reset();
        }
    }

    /// リミッタが有効かどうかを返します。
    pub const fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    /// 内部包絡線・減衰係数を初期状態へリセットします。
    pub fn reset(&mut self) {
        self.envelope = f32::from_bits(0);
        self.gain_reduction = 1.0f32;
    }

    /// 現在のステレオリンク減衰係数（`(0.0, 1.0]`、減衰なし時は `1.0`）を返します。
    pub const fn current_gain_reduction(&self) -> f32 {
        self.gain_reduction
    }

    /// ステレオ 1 フレームへピークリミッタ・ソフトクリッパ・安全弁 3 を順に適用します。
    pub fn process_frame(
        &mut self,
        left: f32,
        right: f32,
        soft_clip_mode: SoftClipMode,
    ) -> (f32, f32) {
        let mut l = if left.is_finite() {
            left
        } else {
            f32::from_bits(0)
        };
        let mut r = if right.is_finite() {
            right
        } else {
            f32::from_bits(0)
        };

        if self.config.enabled {
            let peak = MathF::max(MathF::abs(l), MathF::abs(r));
            let coeff = if peak > self.envelope {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.envelope = flush_subnormal(peak + coeff * (self.envelope - peak));

            let effective_peak = MathF::max(peak, self.envelope);
            let mut gr = 1.0f32;
            if effective_peak > self.config.threshold && effective_peak > 0.0f32 {
                // しきい値超過分を滑らかに圧縮し、ceiling 超過を確実に防ぐ
                let over_ratio = (self.config.threshold
                    + (effective_peak - self.config.threshold) * 0.25f32)
                    / effective_peak;
                let ceiling_ratio = self.config.ceiling / effective_peak;
                gr = MathF::clamp(MathF::min(over_ratio, ceiling_ratio), 0.0f32, 1.0f32);
            }
            if peak > 0.0f32 && peak * gr > self.config.ceiling {
                gr = MathF::clamp(self.config.ceiling / peak, 0.0f32, 1.0f32);
            }
            self.gain_reduction = gr;
            l *= gr;
            r *= gr;
        } else {
            self.gain_reduction = 1.0f32;
        }

        let (cl, cr) = apply_soft_clip_stereo(l, r, self.config.ceiling, soft_clip_mode);
        (sanitize_sample_f32(cl), sanitize_sample_f32(cr))
    }
}
