//! SILK NLSF 逆量子化・安定化・補間・`silk_nlsf2a` LPC 変換（RFC 6716 §4.2.7.5 / RFC 8251 §6, §7）です。

use crate::opus::range_coder::RangeDecoder;
use crate::opus::silk_tables_nlsf::{
    SILK_LSF_COS_TAB_Q12, SILK_NLSF_CB1_ICDF, SILK_NLSF_CB2_RES_ICDF,
    SILK_NLSF_DELTA_MIN_NB_MB_Q15, SILK_NLSF_DELTA_MIN_WB_Q15, SILK_NLSF_STEP_Q15,
    silk_nlsf_cb1_vector_q15,
};

/// SILK NLSF 最大次数（WB = 16, NB/MB = 10）。
pub(crate) const SILK_MAX_LPC_ORDER: usize = 16;

/// `RangeDecoder` から 2 段 NLSF ベクトル（Q15）を復号します（RFC 8251 §7 桁あふれ防止込み）。
pub(crate) fn decode_silk_nlsf_q15(
    rc: &mut RangeDecoder<'_>,
    order: usize,
    nlsf_q15: &mut [i16; SILK_MAX_LPC_ORDER],
) {
    let safe_order = order.min(SILK_MAX_LPC_ORDER);
    let cb1_idx = rc.decode_icdf(&SILK_NLSF_CB1_ICDF, 8);
    silk_nlsf_cb1_vector_q15(cb1_idx, safe_order, nlsf_q15);

    let mut prev_pred = 0i32;
    for k in 0..safe_order {
        let sym = rc.decode_icdf(&SILK_NLSF_CB2_RES_ICDF, 8) as i32;
        let mut res = sym.saturating_sub(4);
        if res == -4 {
            res = res.saturating_sub(rc.decode_bit_logp(1) as i32);
        } else if res == 4 {
            res = res.saturating_add(rc.decode_bit_logp(1) as i32);
        }
        let delta = res
            .saturating_mul(SILK_NLSF_STEP_Q15)
            .saturating_add(prev_pred / 4);
        prev_pred = delta;
        let base = nlsf_q15.get(k).copied().unwrap_or(0) as i32;
        // RFC 8251 §7: 負値折り返し・i16 オーバーフローを完全防止
        let combined = base.saturating_add(delta).clamp(0, 32_767);
        if let Some(dst) = nlsf_q15.get_mut(k) {
            *dst = combined as i16;
        }
    }

    silk_nlsf_stabilize(nlsf_q15, safe_order);
}

/// NLSF 要素の単調増加と最小間隔 `NDeltaMin` を強制します（RFC 6716 §4.2.7.5.4）。
pub(crate) fn silk_nlsf_stabilize(nlsf_q15: &mut [i16; SILK_MAX_LPC_ORDER], order: usize) {
    let safe_order = order.min(SILK_MAX_LPC_ORDER);
    let delta_min: &[i16] = if safe_order <= 10 {
        &SILK_NLSF_DELTA_MIN_NB_MB_Q15
    } else {
        &SILK_NLSF_DELTA_MIN_WB_Q15
    };

    // 非減少化のため前処理クランプ
    for k in 0..safe_order {
        if let Some(dst) = nlsf_q15.get_mut(k) {
            *dst = (*dst).clamp(0, 32_767);
        }
    }

    for _iter in 0..20 {
        let mut min_diff = i32::MAX;
        let mut worst_i = 0usize;

        for i in 0..=safe_order {
            let prev = if i == 0 {
                0i32
            } else {
                nlsf_q15.get(i.saturating_sub(1)).copied().unwrap_or(0) as i32
            };
            let next = if i == safe_order {
                32_768i32
            } else {
                nlsf_q15.get(i).copied().unwrap_or(32_767) as i32
            };
            let req = delta_min.get(i).copied().unwrap_or(512) as i32;
            let diff = next.saturating_sub(prev).saturating_sub(req);
            if diff < min_diff {
                min_diff = diff;
                worst_i = i;
            }
        }

        if min_diff >= 0 {
            break;
        }

        if worst_i == 0 {
            let req0 = delta_min.first().copied().unwrap_or(512);
            if let Some(slot) = nlsf_q15.first_mut() {
                *slot = req0;
            }
        } else if worst_i == safe_order {
            let req_last = delta_min.get(safe_order).copied().unwrap_or(512);
            let idx = safe_order.saturating_sub(1);
            if let Some(slot) = nlsf_q15.get_mut(idx) {
                *slot = 32_767i16.saturating_sub(req_last);
            }
        } else {
            let req = delta_min.get(worst_i).copied().unwrap_or(512) as i32;
            let mut min_center = 0i32;
            for k in 0..worst_i {
                min_center =
                    min_center.saturating_add(delta_min.get(k).copied().unwrap_or(512) as i32);
            }
            min_center = min_center.saturating_add(req / 2);

            let mut max_center = 32_768i32;
            for k in (worst_i.saturating_add(1))..=safe_order {
                max_center =
                    max_center.saturating_sub(delta_min.get(k).copied().unwrap_or(512) as i32);
            }
            max_center = max_center.saturating_sub(req / 2);

            let a = nlsf_q15
                .get(worst_i.saturating_sub(1))
                .copied()
                .unwrap_or(0) as i32;
            let b = nlsf_q15.get(worst_i).copied().unwrap_or(32_767) as i32;
            let center = (a.saturating_add(b)) / 2;
            let clamped_center = center.clamp(min_center, max_center.max(min_center));
            if let Some(left) = nlsf_q15.get_mut(worst_i.saturating_sub(1)) {
                *left = (clamped_center.saturating_sub(req / 2)).clamp(0, 32_767) as i16;
            }
            if let Some(right) = nlsf_q15.get_mut(worst_i) {
                *right = (clamped_center.saturating_add(req - req / 2)).clamp(0, 32_767) as i16;
            }
        }
    }

    // 厳密単調増加保証（極端入力フォールバック）
    let mut prev_val = 0i32;
    for k in 0..safe_order {
        let req = delta_min.get(k).copied().unwrap_or(256) as i32;
        let remain = (safe_order.saturating_sub(k)) as i32;
        let upper = (32_768i32.saturating_sub(remain.saturating_mul(256))).max(prev_val);
        let cur = nlsf_q15.get(k).copied().unwrap_or(0) as i32;
        let fixed = cur.max(prev_val.saturating_add(req.min(1024))).min(upper);
        if let Some(dst) = nlsf_q15.get_mut(k) {
            *dst = fixed.clamp(1, 32_766) as i16;
        }
        prev_val = fixed;
    }
}

/// 2 つの NLSF ベクトルを係数 `coef_q2`（0..=4）で線形補間します。
pub(crate) fn silk_nlsf_interpolate(
    prev_q15: &[i16; SILK_MAX_LPC_ORDER],
    curr_q15: &[i16; SILK_MAX_LPC_ORDER],
    coef_q2: u8,
    order: usize,
    out_q15: &mut [i16; SILK_MAX_LPC_ORDER],
) {
    let c = i32::from(coef_q2.min(4));
    for k in 0..order.min(SILK_MAX_LPC_ORDER) {
        let p = prev_q15.get(k).copied().unwrap_or(0) as i32;
        let q = curr_q15.get(k).copied().unwrap_or(0) as i32;
        let val = p.saturating_add(((q.saturating_sub(p)).saturating_mul(c)) >> 2);
        if let Some(dst) = out_q15.get_mut(k) {
            *dst = val.clamp(0, 32_767) as i16;
        }
    }
}

/// LSF 根の余弦値からチェビシェフ多項式係数 `P(z)` / `Q(z)` を構築します。
fn silk_nlsf2a_find_poly(out: &mut [i64; 9], c_lsf: &[i32], dd: usize) {
    if let Some(slot) = out.first_mut() {
        *slot = 1i64 << 16;
    }
    if let Some(slot) = out.get_mut(1) {
        let c0 = c_lsf.first().copied().unwrap_or(0) as i64;
        *slot = -c0;
    }
    for k in 1..dd {
        let ftmp = c_lsf.get(k.saturating_mul(2)).copied().unwrap_or(0) as i64;
        let prev = out.get(k.saturating_sub(1)).copied().unwrap_or(0);
        let cur = out.get(k).copied().unwrap_or(0);
        if let Some(slot) = out.get_mut(k.saturating_add(1)) {
            *slot = prev
                .saturating_mul(2)
                .saturating_sub(ftmp.saturating_mul(cur) >> 16);
        }
        let mut j = k;
        while j > 1 {
            let pj_m2 = out.get(j.saturating_sub(2)).copied().unwrap_or(0);
            let pj_m1 = out.get(j.saturating_sub(1)).copied().unwrap_or(0);
            if let Some(slot) = out.get_mut(j) {
                *slot = (*slot)
                    .saturating_add(pj_m2)
                    .saturating_sub(ftmp.saturating_mul(pj_m1) >> 16);
            }
            j = j.saturating_sub(1);
        }
        if let Some(slot) = out.get_mut(1) {
            *slot = (*slot).saturating_sub(ftmp);
        }
    }
}

/// LPC 係数に帯域拡張（Chirping factor `chirp_q16`）を適用します。
pub(crate) fn silk_bwexpander_32(
    ar: &mut [i32; SILK_MAX_LPC_ORDER],
    order: usize,
    mut chirp_q16: i32,
) {
    let chirp_minus_one = chirp_q16.saturating_sub(65_536);
    for k in 0..order.min(SILK_MAX_LPC_ORDER) {
        let val = ar.get(k).copied().unwrap_or(0) as i64;
        let scaled = (val.saturating_mul(chirp_q16 as i64)) >> 16;
        if let Some(dst) = ar.get_mut(k) {
            *dst = scaled.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        }
        let step = ((chirp_q16 as i64).saturating_mul(chirp_minus_one as i64)) >> 16;
        chirp_q16 = chirp_q16.saturating_add(step as i32).clamp(1, 65_536);
    }
}

/// Levinson 逆再帰により LPC 予測フィルタの安定性（全反射係数 `|k_i| < 1`）を検証します。
pub(crate) fn silk_lpc_is_stable(a_q12: &[i16; SILK_MAX_LPC_ORDER], order: usize) -> bool {
    let safe = order.min(SILK_MAX_LPC_ORDER);
    let mut tmp = [0.0f64; SILK_MAX_LPC_ORDER];
    for k in 0..safe {
        let v = a_q12.get(k).copied().unwrap_or(0) as f64 / 4_096.0;
        if let Some(dst) = tmp.get_mut(k) {
            *dst = v;
        }
    }
    let mut m = safe;
    while m > 0 {
        let rc = tmp.get(m.saturating_sub(1)).copied().unwrap_or(0.0);
        if !rc.is_finite() || rc.abs() >= 0.999 {
            return false;
        }
        let denom = 1.0 - rc * rc;
        if denom <= 1e-6 {
            return false;
        }
        let mut next = [0.0f64; SILK_MAX_LPC_ORDER];
        for i in 0..m.saturating_sub(1) {
            let ai = tmp.get(i).copied().unwrap_or(0.0);
            let aj = tmp
                .get(m.saturating_sub(2).saturating_sub(i))
                .copied()
                .unwrap_or(0.0);
            if let Some(dst) = next.get_mut(i) {
                *dst = (ai - rc * aj) / denom;
            }
        }
        tmp = next;
        m = m.saturating_sub(1);
    }
    true
}

/// NLSF（Q15）を LPC 係数 `a_q12`（次数 10 または 16）へ変換します。
///
/// RFC 8251 §6 に従い、`a_q12` が `i16` 範囲を超過または不安定な場合は帯域拡張（Chirping）を
/// 繰り返し適用して安定収束させます。
pub(crate) fn silk_nlsf2a(
    nlsf_q15: &[i16; SILK_MAX_LPC_ORDER],
    order: usize,
    a_q12: &mut [i16; SILK_MAX_LPC_ORDER],
) {
    let safe_order = (order.min(SILK_MAX_LPC_ORDER)) & !1;
    if safe_order == 0 {
        *a_q12 = [0i16; SILK_MAX_LPC_ORDER];
        return;
    }

    let mut cos_lsf_q17 = [0i32; SILK_MAX_LPC_ORDER];
    for k in 0..safe_order {
        let nlsf = (nlsf_q15.get(k).copied().unwrap_or(0) as i32).clamp(0, 32_767);
        let idx = ((nlsf >> 8) as usize).min(127);
        let frac = nlsf & 255;
        let c0 = SILK_LSF_COS_TAB_Q12.get(idx).copied().unwrap_or(0) as i32;
        let c1 = SILK_LSF_COS_TAB_Q12
            .get(idx.saturating_add(1))
            .copied()
            .unwrap_or(0) as i32;
        let cos_q20 = (c0 << 8).saturating_add((c1.saturating_sub(c0)).saturating_mul(frac));
        if let Some(dst) = cos_lsf_q17.get_mut(k) {
            *dst = cos_q20 >> 3;
        }
    }

    let dd = safe_order / 2;
    let mut p = [0i64; 9];
    let mut q = [0i64; 9];
    silk_nlsf2a_find_poly(&mut p, &cos_lsf_q17, dd);
    let q_slice = cos_lsf_q17.get(1..).unwrap_or(&[]);
    silk_nlsf2a_find_poly(&mut q, q_slice, dd);

    let mut a_q16 = [0i32; SILK_MAX_LPC_ORDER];
    for k in 0..dd {
        let pk1 = p.get(k.saturating_add(1)).copied().unwrap_or(0);
        let pk = p.get(k).copied().unwrap_or(0);
        let qk1 = q.get(k.saturating_add(1)).copied().unwrap_or(0);
        let qk = q.get(k).copied().unwrap_or(0);
        let ptmp = pk1.saturating_add(pk);
        let qtmp = qk1.saturating_sub(qk);
        let left = (-(qtmp.saturating_add(ptmp))) >> 1;
        let right = (qtmp.saturating_sub(ptmp)) >> 1;
        if let Some(dst) = a_q16.get_mut(k) {
            *dst = left.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        }
        if let Some(dst) = a_q16.get_mut(safe_order.saturating_sub(1).saturating_sub(k)) {
            *dst = right.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        }
    }

    // RFC 8251 §6: i16 飽和・予測フィルタ発散を避けるまで帯域拡張を適用
    let mut chirp_q16 = 65_208i32; // ~0.995
    for _attempt in 0..16 {
        let mut overflow = false;
        for k in 0..safe_order {
            let v = a_q16.get(k).copied().unwrap_or(0).saturating_add(8) >> 4;
            if v < (i16::MIN as i32) || v > (i16::MAX as i32) {
                overflow = true;
            }
            if let Some(dst) = a_q12.get_mut(k) {
                *dst = v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            }
        }
        if !overflow && silk_lpc_is_stable(a_q12, safe_order) {
            break;
        }
        silk_bwexpander_32(&mut a_q16, safe_order, chirp_q16);
        chirp_q16 = (chirp_q16.saturating_sub(1_024)).max(32_768);
    }

    for k in safe_order..SILK_MAX_LPC_ORDER {
        if let Some(dst) = a_q12.get_mut(k) {
            *dst = 0;
        }
    }
    if !silk_lpc_is_stable(a_q12, safe_order) {
        *a_q12 = [0i16; SILK_MAX_LPC_ORDER];
    }
}
