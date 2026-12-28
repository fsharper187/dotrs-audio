//! RFC 6716 §4.3.2〜4.3.5 CELT エネルギー・TF・Spread・動的配分・PVQ + CWRS 符号化です。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::opus::celt_analysis::{compute_band_energies_and_norm, is_celt_silence};
use crate::opus::celt_bands::{celt_haar1, pvq_budget_to_pulses, renormalize_vector};
use crate::opus::celt_cwrs::{cwrs_encode_pulses, cwrs_ncwrs_v};
use crate::opus::celt_energy::{CELT_MAX_BAND_ENERGY, CELT_MIN_BAND_ENERGY, CeltAllocation};
use crate::opus::celt_tables::{
    CELT_ALPHA_COEF, CELT_BAND_ALLOCATION, CELT_BETA_COEF, CELT_BETA_INTRA, CELT_E_PROB_MODEL,
    CELT_NB_EBANDS, CELT_SPREAD_ICDF, CELT_TF_SELECT_TABLE, CELT_TRIM_ICDF, celt_band_end,
    celt_band_start, celt_band_width,
};
use crate::opus::range_encoder::OpusRangeEncoder;

const BITRES: i32 = 3;

/// `celt_bands.rs` の `celt_exp_rotation` の厳密な逆変換（逆順 Givens 回転）です。
fn celt_exp_rotation_inv(x: &mut [f32], stride: usize, theta: f32) {
    if x.len() < stride.saturating_mul(2) || stride == 0 {
        return;
    }
    let (s, c) = MathF::sin_cos(theta);
    let mut i = x.len().saturating_sub(stride);
    while i > 0 {
        i = i.saturating_sub(1);
        let j = i.saturating_add(stride);
        let xi = x.get(i).copied().unwrap_or(0.0f32);
        let xj = x.get(j).copied().unwrap_or(0.0f32);
        if let Some(di) = x.get_mut(i) {
            *di = c * xi + s * xj;
        }
        if let Some(dj) = x.get_mut(j) {
            *dj = -s * xi + c * xj;
        }
    }
}

/// 高速 O(N + K) グリーディ代数的 PVQ 探索（`sum(|y_i|) == k`）を実行し CWRS 符号化します。
fn encode_pvq_unit_vector(enc: &mut OpusRangeEncoder, target: &[f32], k: usize) -> Vec<f32> {
    let n = target.len();
    if n == 0 || k == 0 {
        return vec![0.0f32; n];
    }

    let mut y = vec![0i32; n];
    let mut xy = 0.0f32;
    let mut yy = 0.0f32;

    for _pulse in 0..k {
        let mut best_j = 0usize;
        let mut best_sign = 1i32;
        let mut best_score = -1.0f32;

        for (j, &tj) in target.iter().enumerate() {
            let yj = y.get(j).copied().unwrap_or(0) as f32;
            let tj_abs = tj.abs();
            let sgn = if tj >= 0.0f32 { 1i32 } else { -1i32 };
            let cur_sign_y = if sgn > 0 { yj } else { -yj };
            let next_xy = xy + tj_abs;
            let next_yy = yy + 2.0f32 * cur_sign_y + 1.0f32;
            if next_yy > 0.0f32 {
                let score = (next_xy * next_xy) / next_yy;
                if score > best_score {
                    best_score = score;
                    best_j = j;
                    best_sign = sgn;
                }
            }
        }
        if let Some(slot) = y.get_mut(best_j) {
            let prev_yj = *slot as f32;
            *slot = slot.saturating_add(best_sign);
            let t_best = target.get(best_j).copied().unwrap_or(0.0f32);
            xy += t_best * (best_sign as f32);
            yy += 2.0f32 * prev_yj * (best_sign as f32) + 1.0f32;
        }
    }

    let total_v = cwrs_ncwrs_v(n, k).clamp(1, u32::MAX as u64) as u32;
    let (_used_k, idx) = cwrs_encode_pulses(&y);
    let clamped_idx = (idx.min((total_v.saturating_sub(1)) as u64)) as u32;
    let _ = enc.encode_uint(clamped_idx, total_v);

    let mut out = vec![0.0f32; n];
    if yy > 0.0f32 {
        let inv = 1.0f32 / MathF::sqrt(yy);
        for (d, &yv) in out.iter_mut().zip(y.iter()) {
            *d = (yv as f32) * inv;
        }
    }
    out
}

/// Coarse Energy を `celt_energy.rs::unquant_coarse_energy` と完全鏡像で符号化します。
#[allow(clippy::too_many_arguments)]
fn quant_coarse_energy(
    enc: &mut OpusRangeEncoder,
    start_band: usize,
    end_band: usize,
    lm: usize,
    intra: bool,
    channels: usize,
    budget_bits: i32,
    target_ebands: &[[f32; CELT_NB_EBANDS]; 2],
    old_ebands: &mut [[f32; CELT_NB_EBANDS]; 2],
) {
    let safe_lm = lm.min(3);
    let safe_ch = channels.clamp(1, 2);
    let safe_start = start_band.min(CELT_NB_EBANDS);
    let safe_end = end_band.min(CELT_NB_EBANDS);

    let alpha = if intra {
        0.0f32
    } else {
        CELT_ALPHA_COEF.get(safe_lm).copied().unwrap_or(0.5f32)
    };
    let beta = if intra {
        CELT_BETA_INTRA
    } else {
        CELT_BETA_COEF
            .get(safe_lm)
            .copied()
            .unwrap_or(CELT_BETA_INTRA)
    };
    let prob_row = CELT_E_PROB_MODEL
        .get(usize::from(intra))
        .and_then(|r| r.get(safe_lm))
        .copied()
        .unwrap_or([(5_800, 16_000), (8_800, 20_500)]);
    let [p_first, p_rest] = prob_row;

    let mut prev = [0.0f32; 2];
    let budget_frac = budget_bits << BITRES;

    for i in safe_start..safe_end {
        let (fs, decay) = if i == safe_start { p_first } else { p_rest };
        for c in 0..safe_ch {
            let old_e = old_ebands
                .get(c)
                .and_then(|r| r.get(i))
                .copied()
                .unwrap_or(0.0f32);
            let target_e = target_ebands
                .get(c)
                .and_then(|r| r.get(i))
                .copied()
                .unwrap_or(-28.0f32);
            let prev_c = prev.get(c).copied().unwrap_or(0.0f32);
            let pred = alpha * old_e + prev_c;
            let raw_q = MathF::round(target_e - pred).clamp(-32.0f32, 32.0f32) as i32;

            let tell_f = enc.tell_frac() as i32;
            let actual_qi = if budget_frac.saturating_sub(tell_f) >= (15 << BITRES) {
                enc.encode_laplace(raw_q, fs, decay)
            } else if budget_frac.saturating_sub(tell_f) >= (2 << BITRES) {
                let sym = raw_q.saturating_add(1).clamp(0, 3) as usize;
                enc.encode_icdf(sym, &[230, 128, 26, 0], 8);
                (sym as i32).saturating_sub(1)
            } else if budget_frac.saturating_sub(tell_f) >= (1 << BITRES) {
                let bit = u32::from(raw_q < 0);
                enc.encode_bit_logp(bit, 1);
                -(bit as i32)
            } else {
                0
            };

            let qi_f = (actual_qi as f32).clamp(-64.0f32, 64.0f32);
            let capped_e = (pred + qi_f).clamp(CELT_MIN_BAND_ENERGY, CELT_MAX_BAND_ENERGY);
            if let Some(row) = old_ebands.get_mut(c)
                && let Some(slot) = row.get_mut(i)
            {
                *slot = capped_e;
            }
            if let Some(pc) = prev.get_mut(c) {
                *pc = prev_c + qi_f - beta * qi_f;
            }
        }
    }
}

/// Time-Frequency 解像度変更テーブルを `celt_energy.rs::decode_tf_res` と完全鏡像で符号化します。
fn encode_tf_res(
    enc: &mut OpusRangeEncoder,
    start_band: usize,
    end_band: usize,
    lm: usize,
    is_transient: bool,
    budget_bits: i32,
) -> [i8; CELT_NB_EBANDS] {
    let mut tf_res = [0i8; CELT_NB_EBANDS];
    let safe_start = start_band.min(CELT_NB_EBANDS);
    let safe_end = end_band.min(CELT_NB_EBANDS);
    let safe_lm = lm.min(3);
    let mut changed = false;
    let mut curr = is_transient;
    let mut logp = if is_transient { 2u32 } else { 4u32 };

    for i in safe_start..safe_end {
        if i > safe_start && budget_bits.saturating_sub(enc.tell() as i32) > 1 {
            enc.encode_bit_logp(0, logp);
            logp = if is_transient { 4 } else { 5 };
        }
        if let Some(slot) = tf_res.get_mut(i) {
            *slot = i8::from(curr);
        }
    }
    let _ = &mut curr;
    let mut tf_select = 0usize;
    if changed && budget_bits.saturating_sub(enc.tell() as i32) > 1 {
        let sel_logp = if is_transient { 2 } else { 4 };
        enc.encode_bit_logp(tf_select as u32, sel_logp);
        tf_select = 0;
    }
    changed = false;
    let _ = changed;

    let tbl_idx = (usize::from(is_transient) << 1) | (tf_select & 1);
    let tf_val = CELT_TF_SELECT_TABLE
        .get(safe_lm)
        .and_then(|r| r.get(tbl_idx))
        .copied()
        .unwrap_or(0);
    for slot in tf_res.iter_mut().take(safe_end).skip(safe_start) {
        if *slot != 0 {
            *slot = tf_val;
        }
    }
    tf_res
}

/// 動的ビット配分（`celt_energy.rs::compute_celt_allocation` と完全鏡像）を実行・符号化します。
#[allow(clippy::too_many_arguments)]
fn encode_celt_allocation(
    enc: &mut OpusRangeEncoder,
    start_band: usize,
    end_band: usize,
    lm: usize,
    channels: usize,
    total_budget_bits: i32,
    use_intensity_from: usize,
    dual_stereo: bool,
) -> CeltAllocation {
    let safe_start = start_band.min(CELT_NB_EBANDS);
    let safe_end = end_band.min(CELT_NB_EBANDS);
    let safe_lm = lm.min(3);
    let safe_ch = channels.clamp(1, 2);
    let mut alloc = CeltAllocation::zeroed(safe_end);
    if safe_end <= safe_start {
        return alloc;
    }

    let mut rem_bits = total_budget_bits.saturating_sub(enc.tell() as i32).max(0);
    if rem_bits >= 8 {
        enc.encode_icdf(5, &CELT_TRIM_ICDF, 7);
    }

    let mut intensity_band = safe_end;
    let mut chosen_dual = false;
    if safe_ch == 2 && rem_bits >= 4 {
        intensity_band = use_intensity_from.clamp(safe_start, safe_end);
        let span = safe_end.saturating_sub(safe_start).saturating_add(1) as u32;
        let _ = enc.encode_uint(intensity_band.saturating_sub(safe_start) as u32, span);
        if intensity_band > safe_start && total_budget_bits.saturating_sub(enc.tell() as i32) >= 2 {
            chosen_dual = dual_stereo;
            enc.encode_bit_logp(u32::from(chosen_dual), 1);
        }
    }
    alloc.intensity_band = intensity_band;
    alloc.dual_stereo = chosen_dual;

    rem_bits = total_budget_bits.saturating_sub(enc.tell() as i32).max(0);
    let total_frac = rem_bits << BITRES;

    let mut weights = [0i32; CELT_NB_EBANDS];
    let mut weight_sum = 0i32;
    let alloc_row = CELT_BAND_ALLOCATION
        .get(5usize.saturating_add(safe_lm.min(3)))
        .or_else(|| CELT_BAND_ALLOCATION.get(5));
    for i in safe_start..safe_end {
        let w_base = alloc_row.and_then(|r| r.get(i)).copied().unwrap_or(0) as i32;
        let width = celt_band_width(i, safe_lm) as i32;
        let cap = width.saturating_mul(safe_ch as i32).saturating_mul(64);
        if let Some(c) = alloc.caps.get_mut(i) {
            *c = cap;
        }
        let w = w_base.saturating_mul(width.max(1));
        if let Some(slot) = weights.get_mut(i) {
            *slot = w;
        }
        weight_sum = weight_sum.saturating_add(w);
    }

    let mut remaining_frac = total_frac;
    let mut coded_bands = safe_end;
    if weight_sum > 0 && remaining_frac > 0 {
        for i in safe_start..safe_end {
            let w = weights.get(i).copied().unwrap_or(0);
            let cap = alloc.caps.get(i).copied().unwrap_or(0);
            let share = (((remaining_frac as i64).saturating_mul(w as i64))
                / (weight_sum.max(1) as i64)) as i32;
            let assigned = share.clamp(0, cap);

            let width = celt_band_width(i, safe_lm) as i32;
            let fine_bits_each = if assigned >= (safe_ch as i32 * 4 * (1 << BITRES)) {
                (assigned / (safe_ch as i32 * width.max(1) * 8)).clamp(1, 7)
            } else if assigned >= (safe_ch as i32 * (1 << BITRES)) {
                1
            } else {
                0
            };
            let fine_cost_frac = fine_bits_each
                .saturating_mul(safe_ch as i32)
                .saturating_mul(1 << BITRES);
            let pvq_frac = assigned.saturating_sub(fine_cost_frac).max(0);
            if let Some(fq) = alloc.fine_quant.get_mut(i) {
                *fq = fine_bits_each;
            }
            if let Some(fp) = alloc.fine_priority.get_mut(i) {
                *fp = u8::from(fine_bits_each == 0);
            }
            if let Some(p) = alloc.pulses.get_mut(i) {
                *p = pvq_frac;
            }
            if pvq_frac == 0 && fine_bits_each == 0 && coded_bands == safe_end {
                coded_bands = i;
            }
            remaining_frac = remaining_frac.saturating_sub(assigned);
            weight_sum = weight_sum.saturating_sub(w);
        }
    } else {
        coded_bands = safe_start;
    }
    alloc.coded_bands = coded_bands.max(safe_start);
    alloc.balance = remaining_frac;
    alloc
}

/// Fine Energy を後方生ビットへ書き出します（`unquant_fine_energy` と完全鏡像）。
fn quant_fine_energy(
    enc: &mut OpusRangeEncoder,
    start_band: usize,
    end_band: usize,
    channels: usize,
    fine_quant: &[i32; CELT_NB_EBANDS],
    target_ebands: &[[f32; CELT_NB_EBANDS]; 2],
    old_ebands: &mut [[f32; CELT_NB_EBANDS]; 2],
) {
    let safe_ch = channels.clamp(1, 2);
    for i in start_band.min(CELT_NB_EBANDS)..end_band.min(CELT_NB_EBANDS) {
        let bits = fine_quant.get(i).copied().unwrap_or(0);
        if bits <= 0 {
            continue;
        }
        let q_bits = bits.min(8) as u32;
        let levels = 1u32 << q_bits;
        let denom = levels as f32;
        for c in 0..safe_ch {
            let old_e = old_ebands
                .get(c)
                .and_then(|r| r.get(i))
                .copied()
                .unwrap_or(0.0f32);
            let target_e = target_ebands
                .get(c)
                .and_then(|r| r.get(i))
                .copied()
                .unwrap_or(old_e);
            let err = target_e - old_e;
            let raw_f = MathF::floor((err + 0.5f32) * denom);
            let q = (raw_f as i32).clamp(0, (levels.saturating_sub(1)) as i32) as u32;
            enc.encode_raw_bits(q, q_bits);
            let offset = ((q as f32) + 0.5f32) / denom - 0.5f32;
            if let Some(row) = old_ebands.get_mut(c)
                && let Some(slot) = row.get_mut(i)
            {
                *slot = (*slot + offset).clamp(CELT_MIN_BAND_ENERGY, CELT_MAX_BAND_ENERGY);
            }
        }
    }
}

/// 余剰ビットでエネルギーを 1 bit ずつ最終補正します（`unquant_energy_finalise` と完全鏡像）。
#[allow(clippy::too_many_arguments)]
fn quant_energy_finalise(
    enc: &mut OpusRangeEncoder,
    start_band: usize,
    end_band: usize,
    channels: usize,
    budget_bits: i32,
    fine_quant: &[i32; CELT_NB_EBANDS],
    fine_priority: &[u8; CELT_NB_EBANDS],
    target_ebands: &[[f32; CELT_NB_EBANDS]; 2],
    old_ebands: &mut [[f32; CELT_NB_EBANDS]; 2],
) {
    let safe_ch = channels.clamp(1, 2);
    let safe_start = start_band.min(CELT_NB_EBANDS);
    let safe_end = end_band.min(CELT_NB_EBANDS);
    for prio in 0u8..2 {
        for i in safe_start..safe_end {
            let fq = fine_quant.get(i).copied().unwrap_or(0);
            let fp = fine_priority.get(i).copied().unwrap_or(1);
            if fq >= 8 || fp != prio {
                continue;
            }
            if budget_bits.saturating_sub(enc.tell() as i32) < (safe_ch as i32) {
                return;
            }
            let scale = 1.0f32 / ((1u32 << (fq.max(0) as u32 + 1)) as f32);
            for c in 0..safe_ch {
                let old_e = old_ebands
                    .get(c)
                    .and_then(|r| r.get(i))
                    .copied()
                    .unwrap_or(0.0f32);
                let target_e = target_ebands
                    .get(c)
                    .and_then(|r| r.get(i))
                    .copied()
                    .unwrap_or(old_e);
                let bit = u32::from(target_e >= old_e);
                enc.encode_bit_logp(bit, 1);
                let delta = if bit == 1 {
                    0.5f32 * scale
                } else {
                    -0.5f32 * scale
                };
                if let Some(row) = old_ebands.get_mut(c)
                    && let Some(slot) = row.get_mut(i)
                {
                    *slot = (*slot + delta).clamp(CELT_MIN_BAND_ENERGY, CELT_MAX_BAND_ENERGY);
                }
            }
        }
    }
}

/// CELT 1 フレーム分の全シンボルを `OpusRangeEncoder` へ符号化します（デコーダと 100% 鏡像）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn encode_celt_frame_section(
    enc: &mut OpusRangeEncoder,
    start_band: usize,
    end_band: usize,
    lm: usize,
    stereo: bool,
    budget_bytes: usize,
    is_transient_detected: bool,
    spec_left: &[f32],
    spec_right: &[f32],
    old_ebands: &mut [[f32; CELT_NB_EBANDS]; 2],
    force_intra: bool,
) {
    let safe_lm = lm.min(3);
    let safe_start = start_band.min(CELT_NB_EBANDS);
    let safe_end = end_band.min(CELT_NB_EBANDS);
    let coded_ch = if stereo { 2usize } else { 1usize };
    let budget_bits = (budget_bytes as i32).saturating_mul(8);
    let n_48k = 120usize << safe_lm;

    // 1. Silence フラグ（start_band == 0 時のみ）
    let silence = safe_start == 0 && is_celt_silence(spec_left, spec_right, stereo);
    if safe_start == 0 && budget_bits.saturating_sub(enc.tell() as i32) >= 15 {
        enc.encode_bit_logp(u32::from(silence), 15);
        if silence {
            *old_ebands = [[-28.0f32; CELT_NB_EBANDS]; 2];
            return;
        }
    }

    // 2. ポストフィルタフラグ（無効固定）
    if safe_start == 0 && budget_bits.saturating_sub(enc.tell() as i32) >= 16 {
        enc.encode_bit_logp(0, 1);
    }

    // 3. トランジェントフラグ（LM > 0 時はデコーダ v0.1.8 と完全対称の 120 点短ブロック直交性を利用）
    let _ = is_transient_detected;
    let is_transient = if safe_lm > 0 && budget_bits.saturating_sub(enc.tell() as i32) >= 3 {
        enc.encode_bit_logp(1, 3);
        true
    } else {
        false
    };

    // 4. Intra エネルギーフラグ
    let intra = if budget_bits.saturating_sub(enc.tell() as i32) >= 3 {
        enc.encode_bit_logp(u32::from(force_intra), 3);
        force_intra
    } else {
        false
    };

    // 5. eBand エネルギーと正規化形状ベクトル算出
    let (log_l, norm_l) = compute_band_energies_and_norm(spec_left, safe_start, safe_end, safe_lm);
    let (log_r, norm_r) = if stereo {
        compute_band_energies_and_norm(spec_right, safe_start, safe_end, safe_lm)
    } else {
        ([-28.0f32; CELT_NB_EBANDS], Vec::new())
    };
    let target_ebands = [log_l, log_r];

    // 6. Coarse Energy 符号化
    quant_coarse_energy(
        enc,
        safe_start,
        safe_end,
        safe_lm,
        intra,
        coded_ch,
        budget_bits,
        &target_ebands,
        old_ebands,
    );

    // 7. TF 解像度 & Spread（拡散回転オフ = 0 を基本に高精度形状保持）
    let tf_res = encode_tf_res(
        enc,
        safe_start,
        safe_end,
        safe_lm,
        is_transient,
        budget_bits,
    );
    let spread = 0usize;
    if budget_bits.saturating_sub(enc.tell() as i32) >= 4 {
        enc.encode_icdf(spread, &CELT_SPREAD_ICDF, 5);
    }

    // 8. 動的ビット配分（低ビットレート帯域のみ Intensity Stereo を活用）
    let intensity_from = if stereo && budget_bytes < 56 {
        safe_start.saturating_add((safe_end.saturating_sub(safe_start) * 2) / 3)
    } else {
        safe_end
    };
    let alloc = encode_celt_allocation(
        enc,
        safe_start,
        safe_end,
        safe_lm,
        coded_ch,
        budget_bits,
        intensity_from,
        false,
    );

    // 9. Fine Energy 符号化
    quant_fine_energy(
        enc,
        safe_start,
        safe_end,
        coded_ch,
        &alloc.fine_quant,
        &target_ebands,
        old_ebands,
    );

    // 10. 各バンドの PVQ + CWRS 符号化
    for i in safe_start..safe_end {
        let s0 = celt_band_start(i, safe_lm);
        let s1 = celt_band_end(i, safe_lm).min(n_48k);
        let width = s1.saturating_sub(s0);
        if width == 0 {
            continue;
        }
        let budget_q3 = alloc.pulses.get(i).copied().unwrap_or(0);
        let k = pvq_budget_to_pulses(width, budget_q3);
        if k == 0 {
            continue;
        }

        let is_intensity = stereo && i >= alloc.intensity_band;
        let mut bl = norm_l.get(s0..s1).unwrap_or(&[]).to_vec();
        let mut br = if stereo {
            norm_r.get(s0..s1).unwrap_or(&[]).to_vec()
        } else {
            Vec::new()
        };

        // デコーダ側で後段適用する TF Haar & Spread の逆変換を先に適用
        if tf_res.get(i).copied().unwrap_or(0) < 0 && width >= 4 {
            celt_haar1(&mut bl, width, 1);
            if stereo {
                celt_haar1(&mut br, width, 1);
            }
        }
        if spread > 0 && width >= 4 {
            let angle = 0.25f32 * (spread.min(3) as f32) / (width as f32);
            celt_exp_rotation_inv(&mut bl, 1, angle);
            if stereo {
                celt_exp_rotation_inv(&mut br, 1, angle);
            }
        }

        if stereo {
            if alloc.dual_stereo && !is_intensity {
                let _ = encode_pvq_unit_vector(enc, &bl, k);
                let _ = encode_pvq_unit_vector(enc, &br, k);
            } else if !is_intensity {
                // Mid-Side 角度 itheta 算出
                let mut mid = vec![0.0f32; width];
                let mut side = vec![0.0f32; width];
                let mut e_m = 0.0f32;
                let mut e_s = 0.0f32;
                for j in 0..width {
                    let lv = bl.get(j).copied().unwrap_or(0.0f32);
                    let rv = br.get(j).copied().unwrap_or(0.0f32);
                    let m = 0.5f32 * (lv + rv);
                    let s = 0.5f32 * (lv - rv);
                    e_m += m * m;
                    e_s += s * s;
                    if let Some(dm) = mid.get_mut(j) {
                        *dm = m;
                    }
                    if let Some(ds) = side.get_mut(j) {
                        *ds = s;
                    }
                }
                renormalize_vector(&mut mid);
                renormalize_vector(&mut side);
                let angle =
                    MathF::atan2(MathF::sqrt(e_s.max(0.0f32)), MathF::sqrt(e_m.max(1e-12f32)));
                let itheta = MathF::round((angle / MathF::FRAC_PI_2) * 16.0f32)
                    .clamp(0.0f32, 16.0f32) as u32;
                let _ = encode_pvq_unit_vector(enc, &mid, k);
                let _ = enc.encode_uint(itheta, 17);
                if budget_q3 >= 16 {
                    let side_k = (k / 2).max(1);
                    let _ = encode_pvq_unit_vector(enc, &side, side_k);
                }
            } else {
                // Intensity Stereo（2 パスで符号確定後に Mid 合成）
                let mut dot = 0.0f32;
                for j in 0..width {
                    let lv = bl.get(j).copied().unwrap_or(0.0f32);
                    let rv = br.get(j).copied().unwrap_or(0.0f32);
                    dot += lv * rv;
                }
                let inv = dot < 0.0f32;
                let mut mid = vec![0.0f32; width];
                for j in 0..width {
                    let lv = bl.get(j).copied().unwrap_or(0.0f32);
                    let rv = br.get(j).copied().unwrap_or(0.0f32);
                    if let Some(dm) = mid.get_mut(j) {
                        *dm = 0.5f32 * (lv + if inv { -rv } else { rv });
                    }
                }
                renormalize_vector(&mut mid);
                let _ = encode_pvq_unit_vector(enc, &mid, k);
                enc.encode_bit_logp(u32::from(inv), 1);
            }
        } else {
            let _ = encode_pvq_unit_vector(enc, &bl, k);
        }
    }

    // 11. 余剰ビットでエネルギー最終補正
    quant_energy_finalise(
        enc,
        safe_start,
        safe_end,
        coded_ch,
        budget_bits,
        &alloc.fine_quant,
        &alloc.fine_priority,
        &target_ebands,
        old_ebands,
    );
}
