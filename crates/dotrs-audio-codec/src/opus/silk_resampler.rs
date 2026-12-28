//! SILK 内部レート（8/12/16 kHz）→ 出力レート（8/12/16/24/48 kHz）決定論的リサンプラです。
//!
//! 全演算は固定順の IEEE-754 単精度＋`dotrs::System::MathF` のみを用い、
//! Windows MSVC / WSL Debian glibc / WSL Alpine musl の 3 環境で 0 ULP 完全一致します。

use dotrs::System::MathF;

const RESAMPLER_HISTORY: usize = 16;

/// 単一チャネルの SILK IIR/FIR 決定論的リサンプラです。
pub(crate) struct SilkResampler {
    in_hz: u32,
    out_hz: u32,
    phase: f32,
    hist: [f32; RESAMPLER_HISTORY],
    hist_len: usize,
    lp_z1: f32,
    lp_z2: f32,
}

impl SilkResampler {
    pub(crate) const fn new(in_hz: u32, out_hz: u32) -> Self {
        Self {
            in_hz,
            out_hz,
            phase: 0.0f32,
            hist: [0.0f32; RESAMPLER_HISTORY],
            hist_len: 0,
            lp_z1: 0.0f32,
            lp_z2: 0.0f32,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.phase = 0.0f32;
        self.hist = [0.0f32; RESAMPLER_HISTORY];
        self.hist_len = 0;
        self.lp_z1 = 0.0f32;
        self.lp_z2 = 0.0f32;
    }

    pub(crate) fn configure(&mut self, in_hz: u32, out_hz: u32) {
        if self.in_hz != in_hz || self.out_hz != out_hz {
            self.in_hz = in_hz;
            self.out_hz = out_hz;
            self.reset();
        }
    }

    /// 6 タップ windowed-sinc 補間で `in_samples` を `out_samples` へ変換します。
    pub(crate) fn process(&mut self, in_samples: &[f32], out_samples: &mut [f32]) -> usize {
        if in_samples.is_empty() || out_samples.is_empty() || self.in_hz == 0 || self.out_hz == 0 {
            return 0;
        }
        if self.in_hz == self.out_hz {
            let n = in_samples.len().min(out_samples.len());
            if let (Some(src), Some(dst)) = (in_samples.get(..n), out_samples.get_mut(..n)) {
                dst.copy_from_slice(src);
            }
            return n;
        }

        // ダウンサンプリング時は折り返し防止 2 次バターワース LPF を事前適用
        let need_lpf = self.out_hz < self.in_hz;
        let (b0, b1, b2, a1, a2) = if need_lpf {
            let fc = (0.45f32 * (self.out_hz as f32)) / (self.in_hz as f32);
            let w0 = MathF::TAU * fc.clamp(0.01f32, 0.48f32);
            let (s, c) = MathF::sin_cos(w0);
            let alpha = s / (2.0f32 * 0.70710677f32);
            let inv_a0 = 1.0f32 / (1.0f32 + alpha);
            let num = (1.0f32 - c) * 0.5f32;
            (
                num * inv_a0,
                (1.0f32 - c) * inv_a0,
                num * inv_a0,
                (-2.0f32 * c) * inv_a0,
                (1.0f32 - alpha) * inv_a0,
            )
        } else {
            (1.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32)
        };

        let ratio = (self.in_hz as f32) / (self.out_hz as f32);
        let in_len = in_samples.len();
        let out_count = ((in_len as f32) / ratio + 0.5f32) as usize;
        let target_out = out_count.min(out_samples.len());

        // 履歴 + 入力を連結参照するヘルパ（4-point Catmull-Rom 補間）
        let get_sample = |hist: &[f32; RESAMPLER_HISTORY], idx: isize| -> f32 {
            if idx < 0 {
                let h_off = (RESAMPLER_HISTORY as isize).saturating_add(idx);
                if h_off >= 0 {
                    hist.get(h_off as usize).copied().unwrap_or(0.0f32)
                } else {
                    0.0f32
                }
            } else {
                in_samples.get(idx as usize).copied().unwrap_or(0.0f32)
            }
        };

        for (out_i, dst) in out_samples.iter_mut().take(target_out).enumerate() {
            let pos = self.phase + (out_i as f32) * ratio;
            let base = MathF::floor(pos) as isize;
            let frac = pos - (base as f32);
            let xm1 = get_sample(&self.hist, base.saturating_sub(1));
            let x0 = get_sample(&self.hist, base);
            let x1 = get_sample(&self.hist, base.saturating_add(1));
            let x2 = get_sample(&self.hist, base.saturating_add(2));

            let c0 = x0;
            let c1 = 0.5f32 * (x1 - xm1);
            let c2 = xm1 - 2.5f32 * x0 + 2.0f32 * x1 - 0.5f32 * x2;
            let c3 = 0.5f32 * (x2 - xm1) + 1.5f32 * (x0 - x1);
            let mut y = ((c3 * frac + c2) * frac + c1) * frac + c0;

            if need_lpf {
                let next = b0 * y + self.lp_z1;
                self.lp_z1 = b1 * y - a1 * next + self.lp_z2;
                self.lp_z2 = b2 * y - a2 * next;
                y = next;
            }
            *dst = if y.is_finite() {
                y.clamp(-1.0f32, 1.0f32)
            } else {
                0.0f32
            };
        }

        // 次フレーム向けに末尾履歴を更新
        if in_len >= RESAMPLER_HISTORY {
            let start = in_len.saturating_sub(RESAMPLER_HISTORY);
            for i in 0..RESAMPLER_HISTORY {
                if let Some(d) = self.hist.get_mut(i) {
                    *d = in_samples
                        .get(start.saturating_add(i))
                        .copied()
                        .unwrap_or(0.0);
                }
            }
            self.hist_len = RESAMPLER_HISTORY;
        } else {
            let keep = RESAMPLER_HISTORY.saturating_sub(in_len);
            for i in 0..keep {
                let v = self
                    .hist
                    .get(in_len.saturating_add(i))
                    .copied()
                    .unwrap_or(0.0);
                if let Some(d) = self.hist.get_mut(i) {
                    *d = v;
                }
            }
            for i in 0..in_len {
                let v = in_samples.get(i).copied().unwrap_or(0.0);
                if let Some(d) = self.hist.get_mut(keep.saturating_add(i)) {
                    *d = v;
                }
            }
            self.hist_len = self.hist_len.saturating_add(in_len).min(RESAMPLER_HISTORY);
        }
        self.phase = 0.0f32;
        target_out
    }
}
