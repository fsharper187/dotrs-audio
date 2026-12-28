//! RFC 6716 §4.3.4 / §4.3.5 / RFC 8251 §9 CELT バンド復号（TF Haar・ステレオ・Folding・Anti-collapse）です。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::opus::celt_cwrs::{cwrs_ncwrs_v, decode_pvq_unit_vector};
use crate::opus::celt_energy::CeltAllocation;
use crate::opus::celt_tables::{
    CELT_EMEANS, CELT_NB_EBANDS, celt_band_end, celt_band_start, celt_band_width,
};
use crate::opus::range_coder::{RangeDecoder, ec_ilog};

/// CELT Folding / Anti-collapse 用 LCG（RFC 6716 §4.3.4.3）：
/// `seed = seed * 1664525 + 1013904223`。
#[inline]
pub(crate) const fn celt_lcg_rand(seed: u32) -> u32 {
    seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

/// 1 次元 Walsh-Hadamard（Haar）回転（RFC 6716 `haar1`）。
pub(crate) fn celt_haar1(x: &mut [f32], n0: usize, stride: usize) {
    let half = n0 / 2;
    let norm = 0.707_106_77f32;
    for s in 0..stride {
        for j in 0..half {
            let i0 = (j.saturating_mul(2))
                .saturating_mul(stride)
                .saturating_add(s);
            let i1 = i0.saturating_add(stride);
            let a = x.get(i0).copied().unwrap_or(0.0f32);
            let b = x.get(i1).copied().unwrap_or(0.0f32);
            if let Some(d0) = x.get_mut(i0) {
                *d0 = (a + b) * norm;
            }
            if let Some(d1) = x.get_mut(i1) {
                *d1 = (a - b) * norm;
            }
        }
    }
}

/// PVQ 拡散回転（Givens 回転列、RFC 6716 `exp_rotation1`）。
pub(crate) fn celt_exp_rotation(x: &mut [f32], stride: usize, theta: f32) {
    if x.len() < stride.saturating_mul(2) || stride == 0 {
        return;
    }
    let (s, c) = MathF::sin_cos(theta);
    let len = x.len();
    let mut i = 0usize;
    while i.saturating_add(stride) < len {
        let j = i.saturating_add(stride);
        let xi = x.get(i).copied().unwrap_or(0.0f32);
        let xj = x.get(j).copied().unwrap_or(0.0f32);
        if let Some(di) = x.get_mut(i) {
            *di = c * xi - s * xj;
        }
        if let Some(dj) = x.get_mut(j) {
            *dj = s * xi + c * xj;
        }
        i = i.saturating_add(1);
    }
}

/// バンド内エネルギーが単位ノルムになるよう正規化します。
pub(crate) fn renormalize_vector(x: &mut [f32]) {
    let mut e = 0.0f32;
    for &v in x.iter() {
        e += v * v;
    }
    if e <= 1e-12f32 || !e.is_finite() {
        return;
    }
    let inv = 1.0f32 / MathF::sqrt(e);
    for v in x.iter_mut() {
        *v *= inv;
    }
}

/// 参照帯域（`lowband`）または LCG ノイズフォールバックから Folding 波形を埋めます（RFC 8251 §9）。
pub(crate) fn fold_band_or_lcg(dst: &mut [f32], lowband: &[f32], rng_seed: &mut u32) {
    let mut src_energy = 0.0f32;
    for &v in lowband {
        src_energy += v * v;
    }
    if !lowband.is_empty() && src_energy > 1e-10f32 {
        let src_len = lowband.len();
        for (i, d) in dst.iter_mut().enumerate() {
            *d = lowband.get(i % src_len).copied().unwrap_or(0.0f32);
        }
    } else {
        // RFC 8251 §9: 参照帯域がゼロまたは不在の場合は LCG 白色ノイズでフォールバック
        for d in dst.iter_mut() {
            *rng_seed = celt_lcg_rand(*rng_seed);
            let s = ((*rng_seed >> 16) as i16 as f32) / 32_768.0f32;
            *d = s;
        }
    }
    renormalize_vector(dst);
}

/// トランジェント時のスペクトル欠損を防ぐアンチコラプス処理（RFC 6716 §4.3.5）。
pub(crate) fn apply_anti_collapse(
    norm: &mut [f32],
    start_band: usize,
    end_band: usize,
    lm: usize,
    short_blocks: usize,
    collapse_masks: &[u8; CELT_NB_EBANDS],
    rng_seed: &mut u32,
) {
    if short_blocks <= 1 {
        return;
    }
    let mask_all = ((1u32 << short_blocks.min(8)) - 1) as u8;
    for i in start_band.min(CELT_NB_EBANDS)..end_band.min(CELT_NB_EBANDS) {
        let mask = collapse_masks.get(i).copied().unwrap_or(mask_all);
        if (mask & mask_all) == mask_all {
            continue;
        }
        let s0 = celt_band_start(i, lm);
        let s1 = celt_band_end(i, lm);
        let width = s1.saturating_sub(s0);
        if width < short_blocks {
            continue;
        }
        let amp = 0.25f32 / MathF::sqrt(short_blocks as f32);
        for sb in 0..short_blocks.min(8) {
            if (mask & (1u8 << sb)) != 0 {
                continue;
            }
            let mut idx = s0.saturating_add(sb);
            while idx < s1 {
                *rng_seed = celt_lcg_rand(*rng_seed);
                let sign = if (*rng_seed & 0x8000_0000) != 0 {
                    1.0f32
                } else {
                    -1.0f32
                };
                if let Some(d) = norm.get_mut(idx) {
                    *d = sign * amp;
                }
                idx = idx.saturating_add(short_blocks);
            }
        }
        if let Some(band_slice) = norm.get_mut(s0..s1) {
            renormalize_vector(band_slice);
        }
    }
}

/// PVQ ビット予算（Q3: 1/8 ビット単位）から整数パルス数 `K` を決定します。
pub(crate) fn pvq_budget_to_pulses(n: usize, budget_q3: i32) -> usize {
    if n == 0 || budget_q3 < 8 {
        return 0;
    }
    let target_bits = (budget_q3 / 8).clamp(1, 28) as u32;
    let mut best_k = 0usize;
    let mut k = 1usize;
    while k <= 16 {
        let v = cwrs_ncwrs_v(n, k);
        let need_bits = ec_ilog(v.saturating_sub(1).min(u32::MAX as u64) as u32) as u32;
        if need_bits > target_bits {
            break;
        }
        best_k = k;
        if v > (1u64 << 28) {
            break;
        }
        k = k.saturating_add(1);
    }
    best_k
}

/// 全有効バンドの PVQ 復元・TF 変換・ステレオ回転・Folding・エネルギー非正規化を実行します。
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_celt_bands_and_denormalize(
    rc: &mut RangeDecoder<'_>,
    start_band: usize,
    end_band: usize,
    lm: usize,
    channels: usize,
    is_transient: bool,
    spread: usize,
    tf_res: &[i8; CELT_NB_EBANDS],
    alloc: &CeltAllocation,
    old_ebands: &[[f32; CELT_NB_EBANDS]; 2],
    n_mdct_bins: usize,
    rng_seed: &mut u32,
    out_freq: &mut [Vec<f32>; 2],
) {
    let safe_start = start_band.min(CELT_NB_EBANDS);
    let safe_end = end_band.min(CELT_NB_EBANDS);
    let safe_lm = lm.min(3);
    let safe_ch = channels.clamp(1, 2);
    let short_blocks = if is_transient {
        1usize << safe_lm
    } else {
        1usize
    };

    let mut norm_l = vec![0.0f32; n_mdct_bins];
    let mut norm_r = vec![0.0f32; n_mdct_bins];
    let mut collapse_masks = [0u8; CELT_NB_EBANDS];
    let mut lowband_end = celt_band_start(safe_start, safe_lm);
    let mut last_coded_start = lowband_end;

    for i in safe_start..safe_end {
        let s0 = celt_band_start(i, safe_lm);
        let s1 = celt_band_end(i, safe_lm).min(n_mdct_bins);
        let width = s1.saturating_sub(s0);
        if width == 0 {
            continue;
        }
        let budget_q3 = alloc.pulses.get(i).copied().unwrap_or(0);
        let k = pvq_budget_to_pulses(width, budget_q3);
        let is_intensity = safe_ch == 2 && i >= alloc.intensity_band;

        // RFC 8251 §9: Hybrid モードの Band 18 が Band 17 の幅より広い場合、
        // Band 17 の内容を複製参照して LCG ノイズフォールバックを回避する
        let fold_ref_start = if i == safe_start.saturating_add(1) && safe_start > 0 {
            let n1 = celt_band_width(safe_start, safe_lm);
            let n2 = width;
            if n2 > n1 {
                celt_band_start(safe_start, safe_lm)
            } else {
                last_coded_start
            }
        } else {
            last_coded_start
        };
        let fold_ref_end = lowband_end.min(n_mdct_bins);

        if safe_ch == 2 && i < safe_end {
            let mut tmp_l = vec![0.0f32; width];
            let mut tmp_r = vec![0.0f32; width];

            if k > 0 {
                let _ = decode_pvq_unit_vector(rc, width, k, &mut tmp_l);
                if alloc.dual_stereo && !is_intensity {
                    let _ = decode_pvq_unit_vector(rc, width, k, &mut tmp_r);
                } else if !is_intensity {
                    let itheta = rc.decode_uint(17).unwrap_or(8) as f32;
                    let theta = (itheta / 16.0f32) * MathF::FRAC_PI_2;
                    let (s_t, c_t) = MathF::sin_cos(theta);
                    let mut side = vec![0.0f32; width];
                    let side_k = (k / 2).max(1);
                    if budget_q3 >= 16 {
                        let _ = decode_pvq_unit_vector(rc, width, side_k, &mut side);
                    } else {
                        fold_band_or_lcg(&mut side, &tmp_l, rng_seed);
                    }
                    for j in 0..width {
                        let m = tmp_l.get(j).copied().unwrap_or(0.0f32);
                        let sv = side.get(j).copied().unwrap_or(0.0f32);
                        let l_val = c_t * m + s_t * sv;
                        let r_val = c_t * m - s_t * sv;
                        if let Some(dl) = tmp_l.get_mut(j) {
                            *dl = l_val;
                        }
                        if let Some(dr) = tmp_r.get_mut(j) {
                            *dr = r_val;
                        }
                    }
                } else {
                    // Intensity Stereo: 同一正規化スペクトル＋逆相フラグ
                    let inv = rc.decode_bit_logp(1) == 1;
                    for j in 0..width {
                        let m = tmp_l.get(j).copied().unwrap_or(0.0f32);
                        if let Some(dr) = tmp_r.get_mut(j) {
                            *dr = if inv { -m } else { m };
                        }
                    }
                }
                if let Some(m) = collapse_masks.get_mut(i) {
                    *m = ((1u32 << short_blocks.min(8)) - 1) as u8;
                }
                last_coded_start = s0;
                lowband_end = s1;
            } else {
                let low_slice = norm_l.get(fold_ref_start..fold_ref_end).unwrap_or(&[]);
                fold_band_or_lcg(&mut tmp_l, low_slice, rng_seed);
                let low_slice_r = norm_r.get(fold_ref_start..fold_ref_end).unwrap_or(&[]);
                fold_band_or_lcg(&mut tmp_r, low_slice_r, rng_seed);
                if let Some(m) = collapse_masks.get_mut(i) {
                    *m = 0;
                }
            }

            // Spread 拡散回転 & TF Haar 変換
            if spread > 0 && width >= 4 {
                let angle = 0.25f32 * (spread.min(3) as f32) / (width as f32);
                celt_exp_rotation(&mut tmp_l, 1, angle);
                celt_exp_rotation(&mut tmp_r, 1, angle);
            }
            if tf_res.get(i).copied().unwrap_or(0) < 0 && width >= 4 {
                celt_haar1(&mut tmp_l, width, 1);
                celt_haar1(&mut tmp_r, width, 1);
            }
            renormalize_vector(&mut tmp_l);
            renormalize_vector(&mut tmp_r);
            if let Some(dl) = norm_l.get_mut(s0..s1) {
                dl.copy_from_slice(&tmp_l);
            }
            if let Some(dr) = norm_r.get_mut(s0..s1) {
                dr.copy_from_slice(&tmp_r);
            }
        } else {
            let mut tmp = vec![0.0f32; width];
            if k > 0 {
                let _ = decode_pvq_unit_vector(rc, width, k, &mut tmp);
                if let Some(m) = collapse_masks.get_mut(i) {
                    *m = ((1u32 << short_blocks.min(8)) - 1) as u8;
                }
                last_coded_start = s0;
                lowband_end = s1;
            } else {
                let low_slice = norm_l.get(fold_ref_start..fold_ref_end).unwrap_or(&[]);
                fold_band_or_lcg(&mut tmp, low_slice, rng_seed);
                if let Some(m) = collapse_masks.get_mut(i) {
                    *m = 0;
                }
            }
            if spread > 0 && width >= 4 {
                let angle = 0.25f32 * (spread.min(3) as f32) / (width as f32);
                celt_exp_rotation(&mut tmp, 1, angle);
            }
            if tf_res.get(i).copied().unwrap_or(0) < 0 && width >= 4 {
                celt_haar1(&mut tmp, width, 1);
            }
            renormalize_vector(&mut tmp);
            if let Some(dl) = norm_l.get_mut(s0..s1) {
                dl.copy_from_slice(&tmp);
            }
        }
    }

    if is_transient {
        apply_anti_collapse(
            &mut norm_l,
            safe_start,
            safe_end,
            safe_lm,
            short_blocks,
            &collapse_masks,
            rng_seed,
        );
        if safe_ch == 2 {
            apply_anti_collapse(
                &mut norm_r,
                safe_start,
                safe_end,
                safe_lm,
                short_blocks,
                &collapse_masks,
                rng_seed,
            );
        }
    }

    // エネルギー非正規化（2^(logE + eMean) で振幅復元）
    for c in 0..safe_ch {
        let src_norm = if c == 0 { &norm_l } else { &norm_r };
        let Some(dst_ch) = out_freq.get_mut(c) else {
            continue;
        };
        if dst_ch.len() < n_mdct_bins {
            dst_ch.resize(n_mdct_bins, 0.0f32);
        }
        dst_ch.fill(0.0f32);
        for i in safe_start..safe_end {
            let s0 = celt_band_start(i, safe_lm);
            let s1 = celt_band_end(i, safe_lm).min(n_mdct_bins);
            let log_e = old_ebands
                .get(c)
                .and_then(|r| r.get(i))
                .copied()
                .unwrap_or(-28.0f32);
            let mean_e = CELT_EMEANS.get(i).copied().unwrap_or(3.75f32);
            // 過度なクリッピングを防ぐ正規化スケール
            let total_e = (log_e + mean_e - 8.0f32).clamp(-28.0f32, 4.0f32);
            let gain = MathF::exp2(total_e);
            if let (Some(src), Some(dst)) = (src_norm.get(s0..s1), dst_ch.get_mut(s0..s1)) {
                for (d, &v) in dst.iter_mut().zip(src.iter()) {
                    let out_v = v * gain;
                    *d = if out_v.is_finite() { out_v } else { 0.0f32 };
                }
            }
        }
    }
}
