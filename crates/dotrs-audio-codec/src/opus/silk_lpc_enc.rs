//! RFC 6716 §4.2.7.5 SILK LPC 分析（自己相関・Levinson-Durbin・a2nlsf・2 段 NLSF VQ）です。

use dotrs::System::MathF;

use crate::opus::range_encoder::OpusRangeEncoder;
use crate::opus::silk_nlsf::{SILK_MAX_LPC_ORDER, silk_nlsf_stabilize};
use crate::opus::silk_tables_nlsf::{
    SILK_NLSF_CB1_ICDF, SILK_NLSF_CB2_RES_ICDF, SILK_NLSF_INTERP_FACTOR_ICDF, SILK_NLSF_STEP_Q15,
    silk_nlsf_cb1_vector_q15,
};

/// 量子化済み NLSF 符号化パラメータです。
#[derive(Clone, Copy)]
pub(crate) struct SilkNlsfEncoded {
    pub(crate) cb1_idx: usize,
    pub(crate) cb2_res: [i8; SILK_MAX_LPC_ORDER],
    pub(crate) nlsf_q15: [i16; SILK_MAX_LPC_ORDER],
}

impl SilkNlsfEncoded {
    pub(crate) const fn zeroed() -> Self {
        Self {
            cb1_idx: 15,
            cb2_res: [0; SILK_MAX_LPC_ORDER],
            nlsf_q15: [0; SILK_MAX_LPC_ORDER],
        }
    }
}

/// ハニング窓付き自己相関と Levinson-Durbin 法により安定な予測係数 `a[0..order]` を求めます。
///
/// 符号規約は `silk_nlsf2a`（AR 合成 `s[n] = e[n] + sum a[k]*s[n-k-1]`）に完全一致します。
pub(crate) fn silk_autocorr_levinson(
    samples: &[f32],
    order: usize,
    chirp: f32,
) -> [f32; SILK_MAX_LPC_ORDER] {
    let safe_order = order.min(SILK_MAX_LPC_ORDER);
    let mut a = [0.0f32; SILK_MAX_LPC_ORDER];
    let n = samples.len();
    if n <= safe_order || safe_order == 0 {
        return a;
    }

    // ハニング窓掛け入力を事前計算して自己相関を実行
    let mut r = [0.0f32; SILK_MAX_LPC_ORDER + 1];
    let denom = (n.saturating_sub(1)).max(1) as f32;
    let mut windowed = [0.0f32; 320];
    let win_len = n.min(320);
    for i in 0..win_len {
        let w = 0.5f32 - 0.5f32 * MathF::cos((MathF::TAU * (i as f32)) / denom);
        let s = samples.get(i).copied().unwrap_or(0.0f32);
        if let Some(d) = windowed.get_mut(i) {
            *d = s * w;
        }
    }
    for lag in 0..=safe_order {
        let mut acc = 0.0f32;
        let limit = win_len.saturating_sub(lag);
        for i in 0..limit {
            let s0 = windowed.get(i).copied().unwrap_or(0.0f32);
            let s1 = windowed
                .get(i.saturating_add(lag))
                .copied()
                .unwrap_or(0.0f32);
            acc += s0 * s1;
        }
        if let Some(dst) = r.get_mut(lag) {
            *dst = if acc.is_finite() { acc } else { 0.0f32 };
        }
    }

    // ホワイトノイズフロア正則化（過共振・発散防止）
    let r0 = r.first().copied().unwrap_or(0.0f32);
    if r0 <= 1e-10f32 {
        return a;
    }
    let reg_r0 = r0 * 1.001f32 + 1e-9f32;
    if let Some(slot) = r.first_mut() {
        *slot = reg_r0;
    }

    // Levinson-Durbin 再帰
    let mut e = reg_r0;
    let mut prev_a = [0.0f32; SILK_MAX_LPC_ORDER];
    for m in 1..=safe_order {
        let mut acc = r.get(m).copied().unwrap_or(0.0f32);
        for j in 1..m {
            let aj = prev_a.get(j.saturating_sub(1)).copied().unwrap_or(0.0f32);
            let r_mj = r.get(m.saturating_sub(j)).copied().unwrap_or(0.0f32);
            acc -= aj * r_mj;
        }
        if e <= 1e-12f32 {
            break;
        }
        let k = (acc / e).clamp(-0.98f32, 0.98f32);
        if let Some(dst) = a.get_mut(m.saturating_sub(1)) {
            *dst = k;
        }
        for j in 1..m {
            let aj = prev_a.get(j.saturating_sub(1)).copied().unwrap_or(0.0f32);
            let rev = prev_a
                .get(m.saturating_sub(1).saturating_sub(j))
                .copied()
                .unwrap_or(0.0f32);
            if let Some(dst) = a.get_mut(j.saturating_sub(1)) {
                *dst = aj - k * rev;
            }
        }
        e *= (1.0f32 - k * k).max(1e-6f32);
        prev_a = a;
    }

    // 帯域拡張（チャープ減衰）
    let mut g = chirp.clamp(0.5f32, 1.0f32);
    for slot in a.iter_mut().take(safe_order) {
        *slot = if slot.is_finite() {
            (*slot) * g
        } else {
            0.0f32
        };
        g *= chirp.clamp(0.5f32, 1.0f32);
    }
    a
}

/// 対称／反対称多項式 `f[0..=dd]` を `cos(omega)` で評価します（Chebyshev 漸化式）。
fn eval_chebyshev(f: &[f32], dd: usize, x: f32) -> f32 {
    let mut b2 = 0.0f32;
    let mut b1 = 0.0f32;
    let mut k = 0usize;
    while k < dd {
        let idx = dd.saturating_sub(k);
        let coeff = f.get(idx).copied().unwrap_or(0.0f32);
        let b0 = coeff + 2.0f32 * x * b1 - b2;
        b2 = b1;
        b1 = b0;
        k = k.saturating_add(1);
    }
    let f0 = f.first().copied().unwrap_or(0.0f32);
    x * b1 - b2 + 0.5f32 * f0
}

/// 安定な予測係数 `a[0..order]`（AR 符号規約 `1 - sum a[k] z^{-k-1}`）から
/// 単調増加な `NLSF_Q15`（`0..=32767`）へ変換します。
pub(crate) fn silk_a2nlsf_q15(
    a_pred: &[f32; SILK_MAX_LPC_ORDER],
    order: usize,
) -> [i16; SILK_MAX_LPC_ORDER] {
    let safe_order = (order.min(SILK_MAX_LPC_ORDER)) & !1;
    let mut nlsf = [0i16; SILK_MAX_LPC_ORDER];
    if safe_order == 0 {
        return nlsf;
    }

    // 既定の等間隔フォールバック値
    let denom = (safe_order.saturating_add(1)) as i32;
    for k in 0..safe_order {
        let v = ((k.saturating_add(1) as i32).saturating_mul(32_768)) / denom;
        if let Some(dst) = nlsf.get_mut(k) {
            *dst = v.clamp(256, 32_512) as i16;
        }
    }

    // A(z) = 1 - sum_{k=1..order} a[k-1] z^{-k}
    let mut a_poly = [0.0f32; SILK_MAX_LPC_ORDER + 1];
    if let Some(s) = a_poly.first_mut() {
        *s = 1.0f32;
    }
    for k in 0..safe_order {
        let av = a_pred.get(k).copied().unwrap_or(0.0f32);
        if let Some(dst) = a_poly.get_mut(k.saturating_add(1)) {
            *dst = -av;
        }
    }

    let dd = safe_order / 2;
    let mut p = [0.0f32; 9];
    let mut q = [0.0f32; 9];
    if let Some(s) = p.first_mut() {
        *s = 1.0f32;
    }
    if let Some(s) = q.first_mut() {
        *s = 1.0f32;
    }
    for k in 1..=dd {
        let a_k = a_poly.get(k).copied().unwrap_or(0.0f32);
        let a_rev = a_poly
            .get(safe_order.saturating_add(1).saturating_sub(k))
            .copied()
            .unwrap_or(0.0f32);
        let p_prev = p.get(k.saturating_sub(1)).copied().unwrap_or(0.0f32);
        let q_prev = q.get(k.saturating_sub(1)).copied().unwrap_or(0.0f32);
        if let Some(dst) = p.get_mut(k) {
            *dst = a_k + a_rev - p_prev;
        }
        if let Some(dst) = q.get_mut(k) {
            *dst = a_k - a_rev + q_prev;
        }
    }

    // チェビシェフ配列（x = cos(omega) 走査、omega = 0..pi で交互に根を探索）
    let mut fp = [0.0f32; 9];
    let mut fq = [0.0f32; 9];
    for k in 0..=dd {
        let idx = dd.saturating_sub(k);
        if let Some(dst) = fp.get_mut(k) {
            *dst = p.get(idx).copied().unwrap_or(0.0f32);
        }
        if let Some(dst) = fq.get_mut(k) {
            *dst = q.get(idx).copied().unwrap_or(0.0f32);
        }
    }

    let grid_steps = 128usize;
    let mut found = 0usize;
    let mut active_p = true;
    let mut prev_val = eval_chebyshev(&fp, dd, 1.0f32);
    let mut prev_w = 0.0f32;

    for step in 1..=grid_steps {
        let w = (MathF::PI * (step as f32)) / (grid_steps as f32);
        let x = MathF::cos(w);
        let cur_poly = if active_p { &fp } else { &fq };
        let val = eval_chebyshev(cur_poly, dd, x);

        if val * prev_val <= 0.0f32 {
            // 二分法で根の精度を高める
            let mut lo = prev_w;
            let mut hi = w;
            let mut f_lo = prev_val;
            for _ in 0..6 {
                let mid = 0.5f32 * (lo + hi);
                let xm = MathF::cos(mid);
                let fm = eval_chebyshev(cur_poly, dd, xm);
                if fm * f_lo <= 0.0f32 {
                    hi = mid;
                } else {
                    lo = mid;
                    f_lo = fm;
                }
            }
            let root_w = 0.5f32 * (lo + hi);
            let q15 = MathF::round((root_w / MathF::PI) * 32_768.0f32) as i32;
            if let Some(dst) = nlsf.get_mut(found) {
                *dst = q15.clamp(1, 32_766) as i16;
            }
            found = found.saturating_add(1);
            if found >= safe_order {
                break;
            }
            active_p = !active_p;
            let next_poly = if active_p { &fp } else { &fq };
            prev_w = w;
            prev_val = eval_chebyshev(next_poly, dd, x);
        } else {
            prev_w = w;
            prev_val = val;
        }
    }

    if found == safe_order {
        silk_nlsf_stabilize(&mut nlsf, safe_order);
        nlsf
    } else {
        let mut fallback = [0i16; SILK_MAX_LPC_ORDER];
        for k in 0..safe_order {
            let v = ((k.saturating_add(1) as i32).saturating_mul(32_768)) / denom;
            if let Some(dst) = fallback.get_mut(k) {
                *dst = v.clamp(256, 32_512) as i16;
            }
        }
        silk_nlsf_stabilize(&mut fallback, safe_order);
        fallback
    }
}

/// 目標 `NLSF_Q15` を Laroia 知覚重み付きで 2 段 VQ 探索・量子化します。
pub(crate) fn silk_quantize_nlsf(
    target_q15: &[i16; SILK_MAX_LPC_ORDER],
    order: usize,
    complexity: u8,
) -> SilkNlsfEncoded {
    let safe_order = order.min(SILK_MAX_LPC_ORDER);
    let mut weights = [1.0f32; SILK_MAX_LPC_ORDER];
    for k in 0..safe_order {
        let cur = target_q15.get(k).copied().unwrap_or(0) as f32;
        let prev = if k == 0 {
            0.0f32
        } else {
            target_q15.get(k.saturating_sub(1)).copied().unwrap_or(0) as f32
        };
        let next = if k.saturating_add(1) >= safe_order {
            32_768.0f32
        } else {
            target_q15
                .get(k.saturating_add(1))
                .copied()
                .unwrap_or(32_767) as f32
        };
        let d0 = (cur - prev).max(128.0f32);
        let d1 = (next - cur).max(128.0f32);
        let w = (1.0f32 / d0 + 1.0f32 / d1) * 2_000.0f32;
        if let Some(dst) = weights.get_mut(k) {
            *dst = w.clamp(0.25f32, 8.0f32);
        }
    }

    // complexity に応じた Stage-1 候補数探索
    let max_cb1 = if complexity <= 2 { 8usize } else { 32usize };
    let step = if complexity <= 2 { 4usize } else { 1usize };
    let mut best = SilkNlsfEncoded::zeroed();
    let mut best_cost = f32::MAX;

    let mut cb1_idx = 0usize;
    while cb1_idx < 32 {
        let mut base = [0i16; SILK_MAX_LPC_ORDER];
        silk_nlsf_cb1_vector_q15(cb1_idx, safe_order, &mut base);

        let mut res_arr = [0i8; SILK_MAX_LPC_ORDER];
        let mut cand_nlsf = [0i16; SILK_MAX_LPC_ORDER];
        let mut prev_pred = 0i32;
        let mut cost = 0.0f32;

        for k in 0..safe_order {
            let t = target_q15.get(k).copied().unwrap_or(0) as i32;
            let b = base.get(k).copied().unwrap_or(0) as i32;
            let pred_shift = prev_pred / 4;
            let diff = t.saturating_sub(b).saturating_sub(pred_shift);
            let q = ((diff as f32) / (SILK_NLSF_STEP_Q15 as f32)
                + if diff >= 0 { 0.5f32 } else { -0.5f32 }) as i32;
            let res = q.clamp(-5, 5);
            let delta = res
                .saturating_mul(SILK_NLSF_STEP_Q15)
                .saturating_add(pred_shift);
            prev_pred = delta;
            let q_val = b.saturating_add(delta).clamp(0, 32_767);
            let err = (t.saturating_sub(q_val) as f32) / 512.0f32;
            let w = weights.get(k).copied().unwrap_or(1.0f32);
            cost += w * err * err + 0.05f32 * (res.unsigned_abs() as f32);
            if let Some(d) = res_arr.get_mut(k) {
                *d = res as i8;
            }
            if let Some(d) = cand_nlsf.get_mut(k) {
                *d = q_val as i16;
            }
        }

        if cost < best_cost {
            best_cost = cost;
            best.cb1_idx = cb1_idx;
            best.cb2_res = res_arr;
            best.nlsf_q15 = cand_nlsf;
        }
        if max_cb1 <= 8 && cb1_idx >= 28 {
            break;
        }
        cb1_idx = cb1_idx.saturating_add(step);
    }

    silk_nlsf_stabilize(&mut best.nlsf_q15, safe_order);
    best
}

/// 2 段 NLSF パラメータと補間係数を `OpusRangeEncoder` へ書き出します（`silk_nlsf.rs` と完全鏡像）。
pub(crate) fn encode_silk_nlsf_q15(
    enc: &mut OpusRangeEncoder,
    order: usize,
    encoded: &SilkNlsfEncoded,
    interp_coef_q2: u8,
    nb_subfr: usize,
) {
    let safe_order = order.min(SILK_MAX_LPC_ORDER);
    enc.encode_icdf(encoded.cb1_idx.min(31), &SILK_NLSF_CB1_ICDF, 8);
    for k in 0..safe_order {
        let res = (encoded.cb2_res.get(k).copied().unwrap_or(0) as i32).clamp(-5, 5);
        let sym = (res.clamp(-4, 4).saturating_add(4)) as usize;
        enc.encode_icdf(sym, &SILK_NLSF_CB2_RES_ICDF, 8);
        if res <= -4 {
            enc.encode_bit_logp(u32::from(res == -5), 1);
        } else if res >= 4 {
            enc.encode_bit_logp(u32::from(res == 5), 1);
        }
    }
    if nb_subfr == 4 {
        enc.encode_icdf(
            (interp_coef_q2.min(4)) as usize,
            &SILK_NLSF_INTERP_FACTOR_ICDF,
            8,
        );
    }
}
