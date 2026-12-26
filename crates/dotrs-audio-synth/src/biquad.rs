use dotrs::System::MathF;

use crate::error::flush_subnormal_f32;

const MIN_FILTER_SAMPLE_RATE: u32 = 25;
const MIN_CUTOFF_HZ: f32 = 10.0f32;
const DEFAULT_CUTOFF_HZ: f32 = 1_000.0f32;
const MIN_Q: f32 = 0.05f32;
const MAX_Q: f32 = 20.0f32;
const BUTTERWORTH_Q: f32 = 0.70710677f32;

/// 双二次（Biquad）フィルタの動作モードです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BiquadMode {
    /// フィルタ処理をバイパスします。
    #[default]
    Bypass,
    /// 12 dB/oct レゾナントローパスフィルタです。
    LowPass,
    /// 12 dB/oct レゾナントハイパスフィルタです。
    HighPass,
    /// ピークゲイン 0 dB 定数のバンドパスフィルタです。
    BandPass,
}

fn sanitize_cutoff_param(cutoff_hz: f32) -> f32 {
    if !cutoff_hz.is_finite() {
        return DEFAULT_CUTOFF_HZ;
    }
    if cutoff_hz < MIN_CUTOFF_HZ {
        MIN_CUTOFF_HZ
    } else {
        cutoff_hz
    }
}

fn clamp_cutoff_for_rate(cutoff_hz: f32, sample_rate: u32) -> f32 {
    if !cutoff_hz.is_finite() {
        let nyquist_cap = (sample_rate as f32) * 0.495f32;
        return MathF::clamp(DEFAULT_CUTOFF_HZ, MIN_CUTOFF_HZ, nyquist_cap);
    }
    let nyquist_cap = (sample_rate as f32) * 0.495f32;
    MathF::clamp(cutoff_hz, MIN_CUTOFF_HZ, nyquist_cap)
}

const fn clamp_q_param(q: f32) -> f32 {
    if !q.is_finite() || q <= 0.0f32 {
        return BUTTERWORTH_Q;
    }
    if q < MIN_Q {
        MIN_Q
    } else if q > MAX_Q {
        MAX_Q
    } else {
        q
    }
}

/// Biquad フィルタの設定です。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiquadConfig {
    mode: BiquadMode,
    cutoff_hz: f32,
    q: f32,
}

impl Default for BiquadConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl BiquadConfig {
    /// 既定のバイパス設定（1,000 Hz / Q = 0.7071）を構築します。
    pub const fn new() -> Self {
        Self {
            mode: BiquadMode::Bypass,
            cutoff_hz: DEFAULT_CUTOFF_HZ,
            q: BUTTERWORTH_Q,
        }
    }

    /// ローパスフィルタ設定を構築します。
    pub fn low_pass(cutoff_hz: f32, q: f32) -> Self {
        Self {
            mode: BiquadMode::LowPass,
            cutoff_hz: sanitize_cutoff_param(cutoff_hz),
            q: clamp_q_param(q),
        }
    }

    /// ハイパスフィルタ設定を構築します。
    pub fn high_pass(cutoff_hz: f32, q: f32) -> Self {
        Self {
            mode: BiquadMode::HighPass,
            cutoff_hz: sanitize_cutoff_param(cutoff_hz),
            q: clamp_q_param(q),
        }
    }

    /// バンドパスフィルタ設定を構築します。
    pub fn band_pass(cutoff_hz: f32, q: f32) -> Self {
        Self {
            mode: BiquadMode::BandPass,
            cutoff_hz: sanitize_cutoff_param(cutoff_hz),
            q: clamp_q_param(q),
        }
    }

    /// 動作モードを設定します。
    pub const fn with_mode(mut self, mode: BiquadMode) -> Self {
        self.mode = mode;
        self
    }

    /// カットオフ／中心周波数（Hz）を設定します。
    pub fn with_cutoff_hz(mut self, cutoff_hz: f32) -> Self {
        self.cutoff_hz = sanitize_cutoff_param(cutoff_hz);
        self
    }

    /// レゾナンス（Q 値、`[0.05, 20.0]` クランプ）を設定します。
    pub const fn with_q(mut self, q: f32) -> Self {
        self.q = clamp_q_param(q);
        self
    }

    /// 動作モードを返します。
    pub const fn mode(&self) -> BiquadMode {
        self.mode
    }

    /// カットオフ／中心周波数（Hz）を返します。
    pub const fn cutoff_hz(&self) -> f32 {
        self.cutoff_hz
    }

    /// レゾナンス（Q 値）を返します。
    pub const fn q(&self) -> f32 {
        self.q
    }
}

/// RBJ Audio EQ Cookbook 準拠の Direct Form II Transposed 双二次フィルタです。
#[derive(Clone, Copy, Debug)]
pub struct BiquadFilter {
    config: BiquadConfig,
    sample_rate: u32,
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl BiquadFilter {
    /// 設定とサンプルレートからフィルタを構築します。
    pub fn new(config: BiquadConfig, sample_rate: u32) -> Self {
        let safe_sr = sample_rate.max(MIN_FILTER_SAMPLE_RATE);
        let mut filter = Self {
            config: BiquadConfig {
                mode: config.mode,
                cutoff_hz: clamp_cutoff_for_rate(config.cutoff_hz, safe_sr),
                q: clamp_q_param(config.q),
            },
            sample_rate: safe_sr,
            b0: 1.0f32,
            b1: f32::from_bits(0),
            b2: f32::from_bits(0),
            a1: f32::from_bits(0),
            a2: f32::from_bits(0),
            z1: f32::from_bits(0),
            z2: f32::from_bits(0),
        };
        filter.recompute_coefficients();
        filter
    }

    fn recompute_coefficients(&mut self) {
        if self.config.mode == BiquadMode::Bypass {
            self.b0 = 1.0f32;
            self.b1 = f32::from_bits(0);
            self.b2 = f32::from_bits(0);
            self.a1 = f32::from_bits(0);
            self.a2 = f32::from_bits(0);
            return;
        }

        let cutoff = clamp_cutoff_for_rate(self.config.cutoff_hz, self.sample_rate);
        let q = clamp_q_param(self.config.q);
        self.config.cutoff_hz = cutoff;
        self.config.q = q;

        let omega = MathF::TAU * cutoff / (self.sample_rate as f32);
        let (sin_w, cos_w) = MathF::sin_cos(omega);
        let alpha = sin_w / (2.0f32 * q);
        let a0 = 1.0f32 + alpha;

        if !a0.is_finite() || a0 == 0.0f32 {
            self.b0 = 1.0f32;
            self.b1 = f32::from_bits(0);
            self.b2 = f32::from_bits(0);
            self.a1 = f32::from_bits(0);
            self.a2 = f32::from_bits(0);
            return;
        }

        let inv_a0 = 1.0f32 / a0;
        let (rb0, rb1, rb2) = match self.config.mode {
            BiquadMode::Bypass => (a0, f32::from_bits(0), f32::from_bits(0)),
            BiquadMode::LowPass => {
                let half = (1.0f32 - cos_w) * 0.5f32;
                (half, 1.0f32 - cos_w, half)
            }
            BiquadMode::HighPass => {
                let half = (1.0f32 + cos_w) * 0.5f32;
                (half, -(1.0f32 + cos_w), half)
            }
            BiquadMode::BandPass => (alpha, f32::from_bits(0), -alpha),
        };

        let ra1 = -2.0f32 * cos_w;
        let ra2 = 1.0f32 - alpha;

        let b0 = rb0 * inv_a0;
        let b1 = rb1 * inv_a0;
        let b2 = rb2 * inv_a0;
        let a1 = ra1 * inv_a0;
        let a2 = ra2 * inv_a0;

        if !b0.is_finite()
            || !b1.is_finite()
            || !b2.is_finite()
            || !a1.is_finite()
            || !a2.is_finite()
        {
            self.reset_state();
            self.b0 = 1.0f32;
            self.b1 = f32::from_bits(0);
            self.b2 = f32::from_bits(0);
            self.a1 = f32::from_bits(0);
            self.a2 = f32::from_bits(0);
            return;
        }

        self.b0 = b0;
        self.b1 = b1;
        self.b2 = b2;
        self.a1 = a1;
        self.a2 = a2;
    }

    /// 現在のフィルタ設定を返します。
    pub const fn config(&self) -> BiquadConfig {
        self.config
    }

    /// 現在の内部サンプルレートを返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// フィルタ設定を一括更新します。
    pub fn set_config(&mut self, config: BiquadConfig) {
        self.config = BiquadConfig {
            mode: config.mode,
            cutoff_hz: clamp_cutoff_for_rate(config.cutoff_hz, self.sample_rate),
            q: clamp_q_param(config.q),
        };
        self.recompute_coefficients();
    }

    /// サンプルレートを更新し、係数を再計算します。
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(MIN_FILTER_SAMPLE_RATE);
        self.recompute_coefficients();
    }

    /// カットオフ／中心周波数（Hz）を更新します。
    pub fn set_cutoff_hz(&mut self, cutoff_hz: f32) {
        let clamped = clamp_cutoff_for_rate(cutoff_hz, self.sample_rate);
        if clamped.to_bits() != self.config.cutoff_hz.to_bits() {
            self.config.cutoff_hz = clamped;
            self.recompute_coefficients();
        }
    }

    /// レゾナンス（Q 値）を更新します。
    pub fn set_q(&mut self, q: f32) {
        let clamped = clamp_q_param(q);
        if clamped.to_bits() != self.config.q.to_bits() {
            self.config.q = clamped;
            self.recompute_coefficients();
        }
    }

    /// 動作モードを更新します。
    pub fn set_mode(&mut self, mode: BiquadMode) {
        if mode != self.config.mode {
            self.config.mode = mode;
            self.recompute_coefficients();
        }
    }

    /// 内部遅延状態（`z1`, `z2`）を厳密な `+0.0` にリセットします。
    pub fn reset_state(&mut self) {
        self.z1 = f32::from_bits(0);
        self.z2 = f32::from_bits(0);
    }

    /// 1 サンプルをフィルタ処理します（異常値・サブノーマル保護内蔵）。
    pub fn process_sample(&mut self, input: f32) -> f32 {
        let x = if input.is_finite() {
            if input == 0.0f32 {
                f32::from_bits(0)
            } else {
                input
            }
        } else {
            f32::from_bits(0)
        };

        if self.config.mode == BiquadMode::Bypass {
            return x;
        }

        let out_raw = self.b0 * x + self.z1;
        let next_z1 = self.b1 * x - self.a1 * out_raw + self.z2;
        let next_z2 = self.b2 * x - self.a2 * out_raw;

        if !out_raw.is_finite() || !next_z1.is_finite() || !next_z2.is_finite() {
            self.reset_state();
            return f32::from_bits(0);
        }

        self.z1 = flush_subnormal_f32(next_z1);
        self.z2 = flush_subnormal_f32(next_z2);
        flush_subnormal_f32(out_raw)
    }

    /// バッファ内の全サンプルをインプレースでフィルタ処理します。
    pub fn process_buffer(&mut self, samples: &mut [f32]) {
        for sample in samples.iter_mut() {
            *sample = self.process_sample(*sample);
        }
    }
}
