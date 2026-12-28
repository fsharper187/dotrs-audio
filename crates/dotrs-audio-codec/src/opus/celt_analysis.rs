//! RFC 6716 §4.3 CELT 分析層（Pre-emphasis・Transient 検出・順方向 MDCT・21 eBand 正規化）です。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::opus::celt_mdct::{CELT_MAX_OVERLAP, compute_celt_window, dct4_unscaled_f32};
use crate::opus::celt_tables::{
    CELT_DEEMPH_COEF, CELT_EMEANS, CELT_NB_EBANDS, celt_band_end, celt_band_start,
};

/// 48 kHz 基準の CELT 最小ブロック長（2.5 ms = 120 サンプル）。
pub(crate) const CELT_SUBBLOCK_LEN_48K: usize = 120;

/// 混合基数 FFT ベース DCT-IV による高速 O(N log N) 順方向 MDCT です。
///
/// `celt_mdct.rs` の `imdct_celt_fast_f32` と厳密な随伴（転置）関係にあり、
/// `v[0..B] = curr[j] * w[j]`, `v[B..2B] = prev[j] * w_rev[j]` に対して
/// TDAC 折り返し誤差ゼロ・振幅厳密 1.0 倍を実現します。
pub(crate) fn mdct_celt_forward_f32(time_2n: &[f32], out_spec: &mut [f32]) {
    let n = out_spec.len();
    let two_n = n.saturating_mul(2);
    if n == 0 || time_2n.len() < two_n || (n & 1) != 0 {
        return;
    }
    let m = n / 2;
    let three_m = m.saturating_mul(3);
    let mut folded = vec![0.0f32; n];
    for r in 0..m {
        let a = time_2n
            .get(three_m.saturating_add(r))
            .copied()
            .unwrap_or(0.0f32);
        let b = time_2n
            .get(three_m.saturating_sub(1).saturating_sub(r))
            .copied()
            .unwrap_or(0.0f32);
        if let Some(d) = folded.get_mut(r) {
            *d = -a - b;
        }
    }
    for r in m..n {
        let a = time_2n.get(r.saturating_sub(m)).copied().unwrap_or(0.0f32);
        let b = time_2n
            .get(three_m.saturating_sub(1).saturating_sub(r))
            .copied()
            .unwrap_or(0.0f32);
        if let Some(d) = folded.get_mut(r) {
            *d = a - b;
        }
    }
    dct4_unscaled_f32(&folded, out_spec);
}

/// 1 チャネル分の CELT エンコーダ分析状態です。
pub(crate) struct CeltAnalysisChannelState {
    preemph_mem: f32,
    prev_block: [f32; CELT_MAX_OVERLAP],
    window_48k: Vec<f32>,
}

impl CeltAnalysisChannelState {
    pub(crate) fn new() -> Self {
        Self {
            preemph_mem: 0.0f32,
            prev_block: [0.0f32; CELT_MAX_OVERLAP],
            window_48k: compute_celt_window(CELT_SUBBLOCK_LEN_48K),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.preemph_mem = 0.0f32;
        self.prev_block = [0.0f32; CELT_MAX_OVERLAP];
    }

    /// 入力 48 kHz フレームを分析し、インターリーブ済み MDCT スペクトル（長さ `120 << lm`）と
    /// トランジェント検出フラグを返します。
    ///
    /// - `apply_preemph = true`：`CeltOnly` モード用（デコーダの `apply_deemph = true` と対称）。
    /// - `apply_preemph = false`：`Hybrid` モード用（デコーダの `apply_deemph = false` と対称）。
    pub(crate) fn analyze_frame_48k(
        &mut self,
        input_48k: &[f32],
        lm: usize,
        apply_preemph: bool,
    ) -> (Vec<f32>, bool) {
        let safe_lm = lm.min(3);
        let short_blocks = 1usize << safe_lm;
        let b_len = CELT_SUBBLOCK_LEN_48K;
        let n_bins = b_len << safe_lm;

        // 1. Pre-emphasis（CeltOnly 時のみ）
        let mut pre = vec![0.0f32; n_bins];
        if apply_preemph {
            let mut mem = self.preemph_mem;
            for i in 0..n_bins {
                let x = input_48k
                    .get(i)
                    .copied()
                    .unwrap_or(0.0f32)
                    .clamp(-1.0f32, 1.0f32);
                let y = x - CELT_DEEMPH_COEF * mem;
                mem = x;
                if let Some(d) = pre.get_mut(i) {
                    *d = if y.is_finite() { y } else { 0.0f32 };
                }
            }
            self.preemph_mem = mem;
        } else {
            for i in 0..n_bins {
                let x = input_48k
                    .get(i)
                    .copied()
                    .unwrap_or(0.0f32)
                    .clamp(-1.0f32, 1.0f32);
                if let Some(d) = pre.get_mut(i) {
                    *d = x;
                }
            }
        }

        // 2. サブブロック急峻エネルギー比によるトランジェント検出
        let mut is_transient = false;
        if short_blocks > 1 {
            let mut max_ratio = 1.0f32;
            let mut prev_e = 1e-6f32;
            for sb in 0..short_blocks {
                let s0 = sb.saturating_mul(b_len);
                let mut e = 1e-6f32;
                for j in 0..b_len {
                    let v = pre.get(s0.saturating_add(j)).copied().unwrap_or(0.0f32);
                    e += v * v;
                }
                if sb > 0 {
                    let ratio = e / prev_e;
                    if ratio > max_ratio {
                        max_ratio = ratio;
                    }
                }
                prev_e = e;
            }
            is_transient = max_ratio > 6.0f32;
        }

        // 3. 120 サンプルサブブロック TDAC 順方向 MDCT＋インターリーブ配置
        let mut spectrum = vec![0.0f32; n_bins];
        let mut time_2b = [0.0f32; CELT_SUBBLOCK_LEN_48K * 2];
        let mut sub_spec = [0.0f32; CELT_SUBBLOCK_LEN_48K];

        for sb in 0..short_blocks {
            let base = sb.saturating_mul(b_len);
            for j in 0..b_len {
                let w = self.window_48k.get(j).copied().unwrap_or(1.0f32);
                let w_rev = self
                    .window_48k
                    .get(b_len.saturating_sub(1).saturating_sub(j))
                    .copied()
                    .unwrap_or(1.0f32);
                let curr_s = pre.get(base.saturating_add(j)).copied().unwrap_or(0.0f32);
                let prev_s = self.prev_block.get(j).copied().unwrap_or(0.0f32);
                if let Some(d0) = time_2b.get_mut(j) {
                    *d0 = curr_s * w;
                }
                if let Some(d1) = time_2b.get_mut(b_len.saturating_add(j)) {
                    *d1 = prev_s * w_rev;
                }
            }
            mdct_celt_forward_f32(&time_2b, &mut sub_spec);
            for j in 0..b_len {
                let dst_idx = j.saturating_mul(short_blocks).saturating_add(sb);
                if let Some(d) = spectrum.get_mut(dst_idx) {
                    *d = sub_spec.get(j).copied().unwrap_or(0.0f32);
                }
            }
            // 次サブブロック用に現在ブロックを保存
            for j in 0..b_len {
                if let Some(d) = self.prev_block.get_mut(j) {
                    *d = pre.get(base.saturating_add(j)).copied().unwrap_or(0.0f32);
                }
            }
        }

        (spectrum, is_transient)
    }
}

/// 入力レート（8 / 12 / 16 / 24 / 48 kHz）のモノラル配列を 48 kHz へ簡易決定論アップサンプルします。
pub(crate) fn upsample_to_48k_linear(
    in_samples: &[f32],
    in_hz: u32,
    out_len_48k: usize,
) -> Vec<f32> {
    let mut out = vec![0.0f32; out_len_48k];
    if in_samples.is_empty() || out_len_48k == 0 {
        return out;
    }
    if in_hz == 48_000 {
        let n = in_samples.len().min(out_len_48k);
        if let (Some(src), Some(dst)) = (in_samples.get(..n), out.get_mut(..n)) {
            dst.copy_from_slice(src);
        }
        return out;
    }
    let ratio = (in_hz as f32) / 48_000.0f32;
    for (i, dst) in out.iter_mut().enumerate() {
        let pos = (i as f32) * ratio;
        let idx0 = MathF::floor(pos) as usize;
        let frac = pos - (idx0 as f32);
        let s0 = in_samples.get(idx0).copied().unwrap_or(0.0f32);
        let s1 = in_samples
            .get(idx0.saturating_add(1))
            .copied()
            .unwrap_or(s0);
        *dst = s0 + (s1 - s0) * frac;
    }
    out
}

/// 21 eBand ごとの正規化形状ベクトルと対数エネルギー（`target_log_e`）を算出します。
///
/// デコーダの非正規化式 `gain = exp2((logE + eMeans[i] - 8.0).clamp(-28.0, 4.0))` と完全一致させます。
pub(crate) fn compute_band_energies_and_norm(
    spectrum: &[f32],
    start_band: usize,
    end_band: usize,
    lm: usize,
) -> ([f32; CELT_NB_EBANDS], Vec<f32>) {
    let n = spectrum.len();
    let safe_lm = lm.min(3);
    let safe_start = start_band.min(CELT_NB_EBANDS);
    let safe_end = end_band.min(CELT_NB_EBANDS);
    let mut log_ebands = [-28.0f32; CELT_NB_EBANDS];
    let mut norm = vec![0.0f32; n];

    for i in safe_start..safe_end {
        let s0 = celt_band_start(i, safe_lm);
        let s1 = celt_band_end(i, safe_lm).min(n);
        if s1 <= s0 {
            continue;
        }
        let mut e = 0.0f32;
        if let Some(src) = spectrum.get(s0..s1) {
            for &v in src {
                e += v * v;
            }
        }
        let l2 = MathF::sqrt(e.max(1e-18f32));
        let mean_e = CELT_EMEANS.get(i).copied().unwrap_or(3.75f32);
        let log_e = (MathF::log2(l2) - mean_e + 8.0f32).clamp(-28.0f32, 28.0f32);
        if let Some(slot) = log_ebands.get_mut(i) {
            *slot = log_e;
        }
        if e > 1e-14f32 {
            let inv = 1.0f32 / l2;
            if let (Some(src), Some(dst)) = (spectrum.get(s0..s1), norm.get_mut(s0..s1)) {
                for (d, &v) in dst.iter_mut().zip(src.iter()) {
                    *d = v * inv;
                }
            }
        }
    }

    (log_ebands, norm)
}

/// 信号が実質無音かどうかを判定します。
pub(crate) fn is_celt_silence(left: &[f32], right: &[f32], stereo: bool) -> bool {
    let mut peak = 0.0f32;
    for &v in left {
        let a = v.abs();
        if a > peak {
            peak = a;
        }
    }
    if stereo {
        for &v in right {
            let a = v.abs();
            if a > peak {
                peak = a;
            }
        }
    }
    peak < 1e-5f32
}
