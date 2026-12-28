//! RFC 6716 §4.3.2 / §4.3.3 CELT Coarse/Fine/Finalise エネルギー復号と動的ビット配分です。

use crate::opus::celt_tables::{
    CELT_ALPHA_COEF, CELT_BAND_ALLOCATION, CELT_BETA_COEF, CELT_BETA_INTRA, CELT_E_PROB_MODEL,
    CELT_NB_EBANDS, CELT_TRIM_ICDF, celt_band_width,
};
use crate::opus::range_coder::RangeDecoder;

const BITRES: i32 = 3;
/// RFC 8251 §8: CELT バンドエネルギーの安全上限・下限キャップ（log2 単位）。
pub(crate) const CELT_MAX_BAND_ENERGY: f32 = 28.0f32;
pub(crate) const CELT_MIN_BAND_ENERGY: f32 = -28.0f32;

/// CELT 動的ビット配分の結果です。
pub(crate) struct CeltAllocation {
    pub(crate) pulses: [i32; CELT_NB_EBANDS],
    pub(crate) fine_quant: [i32; CELT_NB_EBANDS],
    pub(crate) fine_priority: [u8; CELT_NB_EBANDS],
    pub(crate) caps: [i32; CELT_NB_EBANDS],
    pub(crate) intensity_band: usize,
    pub(crate) dual_stereo: bool,
    pub(crate) balance: i32,
    pub(crate) coded_bands: usize,
}

impl CeltAllocation {
    pub(crate) const fn zeroed(end_band: usize) -> Self {
        Self {
            pulses: [0; CELT_NB_EBANDS],
            fine_quant: [0; CELT_NB_EBANDS],
            fine_priority: [0; CELT_NB_EBANDS],
            caps: [0; CELT_NB_EBANDS],
            intensity_band: end_band,
            dual_stereo: false,
            balance: 0,
            coded_bands: end_band,
        }
    }
}

/// Coarse Energy を 2 次元予測 + ラプラス復号で復元します（RFC 6716 §4.3.2.1 / RFC 8251 §8）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn unquant_coarse_energy(
    rc: &mut RangeDecoder<'_>,
    start_band: usize,
    end_band: usize,
    lm: usize,
    intra: bool,
    channels: usize,
    budget_bits: i32,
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
            let tell_f = rc.tell_frac();
            let qi = if budget_frac.saturating_sub(tell_f) >= (15 << BITRES) {
                rc.decode_laplace(fs, decay)
            } else if budget_frac.saturating_sub(tell_f) >= (2 << BITRES) {
                // 低予算時の簡易 2-bit 量子化
                let q = rc.decode_icdf(&[230, 128, 26, 0], 8) as i32;
                q.saturating_sub(1)
            } else if budget_frac.saturating_sub(tell_f) >= (1 << BITRES) {
                -(rc.decode_bit_logp(1) as i32)
            } else {
                0
            };

            let qi_f = (qi as f32).clamp(-64.0f32, 64.0f32);
            let old_e = old_ebands
                .get(c)
                .and_then(|r| r.get(i))
                .copied()
                .unwrap_or(0.0f32);
            let prev_c = prev.get(c).copied().unwrap_or(0.0f32);
            let raw_e = alpha * old_e + prev_c + qi_f;
            // RFC 8251 §8: バンドエネルギー発散・巨大振幅を防ぐ上限・下限キャップ
            let capped_e = raw_e.clamp(CELT_MIN_BAND_ENERGY, CELT_MAX_BAND_ENERGY);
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

/// Time-Frequency 解像度変更テーブルを復号します（RFC 6716 §4.3.1）。
pub(crate) fn decode_tf_res(
    rc: &mut RangeDecoder<'_>,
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
    let mut tf_select = 0usize;
    let mut changed = false;
    let mut curr = is_transient;
    let mut logp = if is_transient { 2u32 } else { 4u32 };

    for i in safe_start..safe_end {
        if i > safe_start && budget_bits.saturating_sub(rc.tell()) > 1 {
            if rc.decode_bit_logp(logp) == 1 {
                curr = !curr;
                changed = true;
            }
            logp = if is_transient { 4 } else { 5 };
        }
        if let Some(slot) = tf_res.get_mut(i) {
            *slot = i8::from(curr);
        }
    }

    if changed && budget_bits.saturating_sub(rc.tell()) > 1 {
        let sel_logp = if is_transient { 2 } else { 4 };
        tf_select = rc.decode_bit_logp(sel_logp) as usize;
    }

    let tbl_idx = (usize::from(is_transient) << 1) | (tf_select & 1);
    let tf_val = crate::opus::celt_tables::CELT_TF_SELECT_TABLE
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

/// 残りビット予算から各バンドのパルス予算・Fine Energy ビット数を動的算出します（RFC 6716 §4.3.3）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_celt_allocation(
    rc: &mut RangeDecoder<'_>,
    start_band: usize,
    end_band: usize,
    lm: usize,
    channels: usize,
    total_budget_bits: i32,
) -> CeltAllocation {
    let safe_start = start_band.min(CELT_NB_EBANDS);
    let safe_end = end_band.min(CELT_NB_EBANDS);
    let safe_lm = lm.min(3);
    let safe_ch = channels.clamp(1, 2);
    let mut alloc = CeltAllocation::zeroed(safe_end);

    if safe_end <= safe_start {
        return alloc;
    }

    let mut rem_bits = total_budget_bits.saturating_sub(rc.tell()).max(0);
    let _trim_offset = if rem_bits >= 8 {
        (rc.decode_icdf(&CELT_TRIM_ICDF, 7) as i32).saturating_sub(5)
    } else {
        0
    };

    let mut intensity_band = safe_end;
    let mut dual_stereo = false;
    if safe_ch == 2 && rem_bits >= 4 {
        intensity_band = rc
            .decode_uint((safe_end.saturating_sub(safe_start).saturating_add(1)) as u32)
            .unwrap_or(0) as usize
            + safe_start;
        intensity_band = intensity_band.min(safe_end);
        if intensity_band > safe_start && total_budget_bits.saturating_sub(rc.tell()) >= 2 {
            dual_stereo = rc.decode_bit_logp(1) == 1;
        }
    }
    alloc.intensity_band = intensity_band;
    alloc.dual_stereo = dual_stereo;

    rem_bits = total_budget_bits.saturating_sub(rc.tell()).max(0);
    let total_frac = rem_bits << BITRES;

    // 静的配分テーブル（Mode 5〜8 の標準重み）をスケーリングして各バンドへ分配
    let mut weights = [0i32; CELT_NB_EBANDS];
    let mut weight_sum = 0i32;
    let alloc_row = CELT_BAND_ALLOCATION
        .get(5usize.saturating_add(safe_lm.min(3)))
        .or_else(|| CELT_BAND_ALLOCATION.get(5));
    for i in safe_start..safe_end {
        let w_base = alloc_row.and_then(|r| r.get(i)).copied().unwrap_or(0) as i32;
        let width = celt_band_width(i, safe_lm) as i32;
        let cap = width.saturating_mul(safe_ch as i32).saturating_mul(64); // 最大 8 bit/bin (Q3)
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

            // Fine Energy ビット（最大 8 bit/ch）と PVQ パルス予算へ配分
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

/// 後方生ビットから Fine Energy 補正を復号します（RFC 6716 §4.3.2.2）。
pub(crate) fn unquant_fine_energy(
    rc: &mut RangeDecoder<'_>,
    start_band: usize,
    end_band: usize,
    channels: usize,
    fine_quant: &[i32; CELT_NB_EBANDS],
    old_ebands: &mut [[f32; CELT_NB_EBANDS]; 2],
) {
    let safe_ch = channels.clamp(1, 2);
    for i in start_band.min(CELT_NB_EBANDS)..end_band.min(CELT_NB_EBANDS) {
        let bits = fine_quant.get(i).copied().unwrap_or(0);
        if bits <= 0 {
            continue;
        }
        let q_bits = bits.min(8) as u32;
        let denom = (1u32 << q_bits) as f32;
        for c in 0..safe_ch {
            let raw = rc.decode_raw_bits(q_bits) as f32;
            let offset = (raw + 0.5f32) / denom - 0.5f32;
            if let Some(row) = old_ebands.get_mut(c)
                && let Some(slot) = row.get_mut(i)
            {
                *slot = (*slot + offset).clamp(CELT_MIN_BAND_ENERGY, CELT_MAX_BAND_ENERGY);
            }
        }
    }
}

/// 余剰ビットが許す範囲でエネルギー精度をさらに 1 bit ずつ最終補正します（RFC 6716 §4.3.2.3）。
pub(crate) fn unquant_energy_finalise(
    rc: &mut RangeDecoder<'_>,
    start_band: usize,
    end_band: usize,
    channels: usize,
    budget_bits: i32,
    fine_quant: &[i32; CELT_NB_EBANDS],
    fine_priority: &[u8; CELT_NB_EBANDS],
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
            if budget_bits.saturating_sub(rc.tell()) < (safe_ch as i32) {
                return;
            }
            let scale = 1.0f32 / ((1u32 << (fq.max(0) as u32 + 1)) as f32);
            for c in 0..safe_ch {
                let bit = rc.decode_bit_logp(1);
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
