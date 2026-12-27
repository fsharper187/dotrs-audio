//! RFC 9639 §9.2.5 / §9.2.6 FIXED 予測および決定論的 LPC 予測器です。
//!
//! プラットフォームの `libm` および FMA を使用せず、純粋な IEEE 754 `f64` 基本四則演算・
//! `dotrs::System::Math::round`・整数演算のみで Welch 放物線窓と Levinson-Durbin 漸化式を実行し、
//! 全環境で 1 ビットも違わない係数・残差を算出します。

use dotrs::System::Math;

/// RFC 9639 で許容される LPC 最大予測次数です。
pub const MAX_LPC_ORDER: usize = 32;

/// 量子化済み LPC 予測候補です。
#[derive(Clone, Copy)]
pub struct LpcCandidate {
    pub order: usize,
    pub qlp_prec: u32,
    pub qlp_shift: u32,
    pub coeffs: [i32; MAX_LPC_ORDER],
}

/// 候補探索用の再利用バッファです（ヒープ確保回数を抑制）。
pub struct LpcWorkspace {
    windowed: alloc::vec::Vec<f64>,
    autocorr: [f64; MAX_LPC_ORDER + 1],
    a_prev: [f64; MAX_LPC_ORDER],
    a_cur: [f64; MAX_LPC_ORDER],
    orders_a: [[f64; MAX_LPC_ORDER]; MAX_LPC_ORDER],
    orders_err: [f64; MAX_LPC_ORDER],
}

impl Default for LpcWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

impl LpcWorkspace {
    /// 空のワークスペースを構築します。
    pub const fn new() -> Self {
        Self {
            windowed: alloc::vec::Vec::new(),
            autocorr: [0.0f64; MAX_LPC_ORDER + 1],
            a_prev: [0.0f64; MAX_LPC_ORDER],
            a_cur: [0.0f64; MAX_LPC_ORDER],
            orders_a: [[0.0f64; MAX_LPC_ORDER]; MAX_LPC_ORDER],
            orders_err: [0.0f64; MAX_LPC_ORDER],
        }
    }
}

/// `FIXED(0..=4)` の残差を `i128` 演算で正確に算出します。
///
/// 1 サンプルでも `i32` 範囲を逸脱した場合は `false` を返します。
pub fn compute_fixed_residuals(samples: &[i64], order: usize, out_res: &mut [i32]) -> bool {
    let n = samples.len();
    if order > 4 || n <= order {
        return false;
    }
    let res_len = n.saturating_sub(order);
    let Some(dst_slice) = out_res.get_mut(..res_len) else {
        return false;
    };

    match order {
        0 => {
            for (&cur, dst) in samples.iter().zip(dst_slice.iter_mut()) {
                let r = cur as i128;
                if r < (i32::MIN as i128) || r > (i32::MAX as i128) {
                    return false;
                }
                *dst = r as i32;
            }
        }
        1 => {
            let mut p1 = samples.first().copied().unwrap_or(0) as i128;
            let src = samples.get(1..).unwrap_or(&[]);
            for (&cur, dst) in src.iter().zip(dst_slice.iter_mut()) {
                let c = cur as i128;
                let r = c - p1;
                if r < (i32::MIN as i128) || r > (i32::MAX as i128) {
                    return false;
                }
                *dst = r as i32;
                p1 = c;
            }
        }
        2 => {
            let mut p2 = samples.first().copied().unwrap_or(0) as i128;
            let mut p1 = samples.get(1).copied().unwrap_or(0) as i128;
            let src = samples.get(2..).unwrap_or(&[]);
            for (&cur, dst) in src.iter().zip(dst_slice.iter_mut()) {
                let c = cur as i128;
                let pred = (p1 << 1) - p2;
                let r = c - pred;
                if r < (i32::MIN as i128) || r > (i32::MAX as i128) {
                    return false;
                }
                *dst = r as i32;
                p2 = p1;
                p1 = c;
            }
        }
        3 => {
            let mut p3 = samples.first().copied().unwrap_or(0) as i128;
            let mut p2 = samples.get(1).copied().unwrap_or(0) as i128;
            let mut p1 = samples.get(2).copied().unwrap_or(0) as i128;
            let src = samples.get(3..).unwrap_or(&[]);
            for (&cur, dst) in src.iter().zip(dst_slice.iter_mut()) {
                let c = cur as i128;
                let pred = 3 * p1 - 3 * p2 + p3;
                let r = c - pred;
                if r < (i32::MIN as i128) || r > (i32::MAX as i128) {
                    return false;
                }
                *dst = r as i32;
                p3 = p2;
                p2 = p1;
                p1 = c;
            }
        }
        _ => {
            let mut p4 = samples.first().copied().unwrap_or(0) as i128;
            let mut p3 = samples.get(1).copied().unwrap_or(0) as i128;
            let mut p2 = samples.get(2).copied().unwrap_or(0) as i128;
            let mut p1 = samples.get(3).copied().unwrap_or(0) as i128;
            let src = samples.get(4..).unwrap_or(&[]);
            for (&cur, dst) in src.iter().zip(dst_slice.iter_mut()) {
                let c = cur as i128;
                let pred = 4 * p1 - 6 * p2 + 4 * p3 - p4;
                let r = c - pred;
                if r < (i32::MIN as i128) || r > (i32::MAX as i128) {
                    return false;
                }
                *dst = r as i32;
                p4 = p3;
                p3 = p2;
                p2 = p1;
                p1 = c;
            }
        }
    }
    true
}

/// デコーダ `subframe.rs` と同一の `i128` 積和＋算術右シフト式で LPC 残差を算出します。
pub fn compute_lpc_residuals(samples: &[i64], cand: &LpcCandidate, out_res: &mut [i32]) -> bool {
    let n = samples.len();
    let order = cand.order;
    if order == 0 || order > MAX_LPC_ORDER || n <= order {
        return false;
    }
    let res_len = n.saturating_sub(order);
    let Some(dst_slice) = out_res.get_mut(..res_len) else {
        return false;
    };
    let active_coeffs = cand.coeffs.get(..order).unwrap_or(&[]);
    let shift = cand.qlp_shift;

    for (k, dst) in dst_slice.iter_mut().enumerate() {
        let i = order.saturating_add(k);
        let prev_window = samples.get(k..i).unwrap_or(&[]);
        let mut sum = 0i128;
        for (&coeff, &prev_sample) in active_coeffs.iter().zip(prev_window.iter().rev()) {
            sum += (coeff as i128) * (prev_sample as i128);
        }
        let pred = sum >> shift;
        let cur = samples.get(i).copied().unwrap_or(0) as i128;
        let r = cur - pred;
        if r < (i32::MIN as i128) || r > (i32::MAX as i128) {
            return false;
        }
        *dst = r as i32;
    }
    true
}

/// IEEE 754 `f64` のビット表現と純粋四則のみによる決定論的 `log2` 近似です。
fn det_log2_pos(x: f64) -> f64 {
    if !x.is_finite() || x <= 0.0 {
        return -100.0;
    }
    let bits = x.to_bits();
    let exp = (((bits >> 52) & 0x7FF) as i32).saturating_sub(1_023);
    let mant_bits = (bits & 0x000F_FFFF_FFFF_FFFF) | 0x3FF0_0000_0000_0000;
    let m = f64::from_bits(mant_bits);
    let z = (m - 1.0) / (m + 1.0);
    let z2 = z * z;
    // atanh(z) の低次展開（単調増加・四則のみ）
    let ln_m = 2.0 * z * (1.0 + z2 * ((1.0 / 3.0) + z2 * (1.0 / 5.0)));
    (exp as f64) + ln_m * 1.442_695_040_888_963_4
}

/// 浮動小数点 LPC 係数を RFC 9639 準拠の精度 `1..=15`・非負シフト `0..=15` へ量子化します。
fn quantize_lpc_coeffs(float_coeffs: &[f64], order: usize, qlp_prec: u32) -> Option<LpcCandidate> {
    if order == 0 || order > MAX_LPC_ORDER || !(1..=15).contains(&qlp_prec) {
        return None;
    }
    let active = float_coeffs.get(..order)?;
    let mut cmax = 0.0f64;
    for &c in active {
        if !c.is_finite() {
            return None;
        }
        let ac = c.abs();
        if ac > cmax {
            cmax = ac;
        }
    }
    if cmax <= 0.0 {
        return None;
    }

    let q_min = -(1i64 << qlp_prec.saturating_sub(1));
    let q_max = (1i64 << qlp_prec.saturating_sub(1)).saturating_sub(1);
    let max_abs_limit = (q_max as f64) + 0.0;

    // 係数が q_min..=q_max に収まる最大の非負シフト量 (0..=15) を選択
    let mut qlp_shift = 0u32;
    let mut found = false;
    let mut s = 15i32;
    while s >= 0 {
        let su = s as u32;
        let scale = (1u64 << su) as f64;
        if cmax * scale < max_abs_limit - 0.5 {
            qlp_shift = su;
            found = true;
            break;
        }
        s = s.saturating_sub(1);
    }
    if !found {
        // qlp_shift = 0 でも最大係数絶対値が量子化レンジを超える場合は丸めクランプで安全処理する
        qlp_shift = 0;
    }

    let scale = (1u64 << qlp_shift) as f64;
    let mut coeffs = [0i32; MAX_LPC_ORDER];
    let mut err_acc = 0.0f64;
    let mut any_nonzero = false;
    if let Some(dst_slice) = coeffs.get_mut(..order) {
        for (&fc, dst) in active.iter().zip(dst_slice.iter_mut()) {
            let scaled = fc * scale + err_acc;
            let rounded = Math::round(scaled);
            let q = if rounded < (q_min as f64) {
                q_min
            } else if rounded > (q_max as f64) {
                q_max
            } else {
                rounded as i64
            };
            err_acc = scaled - (q as f64);
            *dst = q as i32;
            if q != 0 {
                any_nonzero = true;
            }
        }
    }
    if !any_nonzero {
        return None;
    }

    Some(LpcCandidate {
        order,
        qlp_prec,
        qlp_shift,
        coeffs,
    })
}

/// 量子化ビット幅に応じた既定 QLP 精度（`1..=15`）を返します。
pub const fn default_qlp_precision(coded_bps: u32, block_size: usize) -> u32 {
    if block_size <= 192 {
        if coded_bps <= 8 {
            7
        } else if coded_bps <= 16 {
            10
        } else {
            12
        }
    } else if coded_bps <= 8 {
        8
    } else if coded_bps <= 16 {
        12
    } else {
        14
    }
}

/// Welch 放物線窓＋Levinson-Durbin 法で量子化済み LPC 候補リスト（最大 5 件）を生成します。
pub fn generate_lpc_candidates(
    ws: &mut LpcWorkspace,
    samples: &[i64],
    coded_bps: u32,
    max_order: usize,
    explicit_qlp_prec: Option<u8>,
    max_candidates: usize,
) -> ([LpcCandidate; 5], usize) {
    let dummy = LpcCandidate {
        order: 0,
        qlp_prec: 12,
        qlp_shift: 0,
        coeffs: [0i32; MAX_LPC_ORDER],
    };
    let mut out = [dummy; 5];
    let n = samples.len();
    if max_order == 0 || max_candidates == 0 || n <= 4 {
        return (out, 0);
    }
    let usable_max = max_order.min(n.saturating_sub(1)).min(MAX_LPC_ORDER);
    if usable_max == 0 {
        return (out, 0);
    }

    // Welch 放物線窓の適用（三角関数不要・四則演算のみ）
    ws.windowed.clear();
    ws.windowed.reserve(n);
    let denom = n.saturating_sub(1) as f64;
    for (i, &s) in samples.iter().enumerate() {
        let num = (i.saturating_mul(2) as f64) - denom;
        let t = num / denom;
        let w = 1.0 - (t * t);
        ws.windowed.push((s as f64) * w);
    }

    // 自己相関 R[0..=usable_max]
    for lag in 0..=usable_max {
        let mut sum = 0.0f64;
        let lim = n.saturating_sub(lag);
        let a = ws.windowed.get(..lim).unwrap_or(&[]);
        let b = ws.windowed.get(lag..).unwrap_or(&[]);
        for (&x0, &x1) in a.iter().zip(b.iter()) {
            sum += x0 * x1;
        }
        if let Some(slot) = ws.autocorr.get_mut(lag) {
            *slot = sum;
        }
    }

    let r0 = ws.autocorr.first().copied().unwrap_or(0.0);
    if !r0.is_finite() || r0 <= 1.0e-12 {
        return (out, 0);
    }

    // Levinson-Durbin 漸化式
    let mut err = r0;
    ws.a_prev = [0.0f64; MAX_LPC_ORDER];
    let mut valid_orders = 0usize;

    for m in 1..=usable_max {
        let rm = ws.autocorr.get(m).copied().unwrap_or(0.0);
        let mut num = rm;
        for j in 0..m.saturating_sub(1) {
            let aj = ws.a_prev.get(j).copied().unwrap_or(0.0);
            let r_idx = m.saturating_sub(1).saturating_sub(j);
            let rv = ws.autocorr.get(r_idx).copied().unwrap_or(0.0);
            num -= aj * rv;
        }
        let kappa = num / err;
        if !kappa.is_finite() || kappa <= -0.999_999 || kappa >= 0.999_999 {
            break;
        }

        ws.a_cur = [0.0f64; MAX_LPC_ORDER];
        for j in 0..m.saturating_sub(1) {
            let aj = ws.a_prev.get(j).copied().unwrap_or(0.0);
            let rev_idx = m.saturating_sub(2).saturating_sub(j);
            let ar = ws.a_prev.get(rev_idx).copied().unwrap_or(0.0);
            if let Some(dst) = ws.a_cur.get_mut(j) {
                *dst = aj - kappa * ar;
            }
        }
        if let Some(last) = ws.a_cur.get_mut(m.saturating_sub(1)) {
            *last = kappa;
        }

        err = err * (1.0 - kappa * kappa);
        if !err.is_finite() || err <= 0.0 {
            break;
        }

        let store_idx = m.saturating_sub(1);
        if let Some(dst_a) = ws.orders_a.get_mut(store_idx) {
            *dst_a = ws.a_cur;
        }
        if let Some(dst_e) = ws.orders_err.get_mut(store_idx) {
            *dst_e = err;
        }
        ws.a_prev = ws.a_cur;
        valid_orders = m;
    }

    if valid_orders == 0 {
        return (out, 0);
    }

    let qlp_prec = match explicit_qlp_prec {
        Some(p) => (p as u32).clamp(1, 15),
        None => default_qlp_precision(coded_bps, n),
    };

    // MDL / 推定ビット長基準で上位候補次数を選出
    let mut ranked = [(0usize, f64::INFINITY); MAX_LPC_ORDER];
    let mut ranked_len = 0usize;
    let overhead_per_order = (qlp_prec as f64) + (coded_bps as f64);
    for m in 1..=valid_orders {
        let e = ws
            .orders_err
            .get(m.saturating_sub(1))
            .copied()
            .unwrap_or(r0);
        let res_count = n.saturating_sub(m) as f64;
        let bits_per_res = 0.5 * det_log2_pos(e / (n as f64)).max(0.0);
        let score = (m as f64) * overhead_per_order + res_count * bits_per_res;
        if let Some(slot) = ranked.get_mut(ranked_len) {
            *slot = (m, score);
            ranked_len = ranked_len.saturating_add(1);
        }
    }

    // 単純選択ソート（最大 32 要素）
    for i in 0..ranked_len {
        let mut best_idx = i;
        let mut best_score = ranked.get(i).map(|x| x.1).unwrap_or(f64::INFINITY);
        for j in i.saturating_add(1)..ranked_len {
            let sc = ranked.get(j).map(|x| x.1).unwrap_or(f64::INFINITY);
            if sc < best_score {
                best_score = sc;
                best_idx = j;
            }
        }
        if best_idx != i {
            ranked.swap(i, best_idx);
        }
    }

    let pick_limit = max_candidates.min(4);
    let mut selected_orders = [0usize; 5];
    let mut sel_len = 0usize;
    for &(ord, _) in ranked.get(..pick_limit.min(ranked_len)).unwrap_or(&[]) {
        if let Some(slot) = selected_orders.get_mut(sel_len) {
            *slot = ord;
            sel_len = sel_len.saturating_add(1);
        }
    }
    // 12 次超の明示指定がある場合は到達最大次数も検証候補へ含める
    if max_order > 12 && valid_orders > 0 {
        let already = selected_orders
            .get(..sel_len)
            .unwrap_or(&[])
            .iter()
            .any(|&o| o == valid_orders);
        if !already && sel_len < 5 {
            if let Some(slot) = selected_orders.get_mut(sel_len) {
                *slot = valid_orders;
                sel_len = sel_len.saturating_add(1);
            }
        }
    }

    let mut out_len = 0usize;
    for &ord in selected_orders.get(..sel_len).unwrap_or(&[]) {
        if let Some(fc) = ws.orders_a.get(ord.saturating_sub(1))
            && let Some(cand) = quantize_lpc_coeffs(fc, ord, qlp_prec)
            && let Some(dst) = out.get_mut(out_len)
        {
            *dst = cand;
            out_len = out_len.saturating_add(1);
        }
    }

    (out, out_len)
}
