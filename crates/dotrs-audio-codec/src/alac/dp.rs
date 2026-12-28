//! ALAC 動的 LMS 適応 FIR 予測器（`unpc_block` / `pc_block`）です。

use crate::error::{CodecError, CodecErrorKind, CodecResult};

/// 符号付き `bits` ビット幅へ符号拡張します。
#[inline]
pub const fn sign_extend(val: i32, bits: u32) -> i32 {
    if bits == 0 || bits >= 32 {
        return val;
    }
    let shift = 32u32.saturating_sub(bits);
    (((val as u32) << shift) as i32) >> shift
}

/// 値の符号（`+1`, `0`, `-1`）を返します。
#[inline]
const fn sign_of_i64(v: i64) -> i64 {
    if v > 0 {
        1
    } else if v < 0 {
        -1
    } else {
        0
    }
}

/// ALAC 予測残差を復号して出力サンプル列へ復元します（`unpc_block`）。
pub fn unpc_block(
    pred_in: &[i32],
    out: &mut [i32],
    coefs_init: &[i16],
    num_coefs: usize,
    den_shift: u32,
    chan_bits: u32,
) -> CodecResult<()> {
    let n = pred_in.len();
    if out.len() < n {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
    }
    if num_coefs > 31 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "ALAC num_coefs が上限 31 を超過しました",
        ));
    }
    if n == 0 {
        return Ok(());
    }

    // num_coefs == 0: 残差そのまま（符号拡張のみ）
    if num_coefs == 0 {
        for (i, dst) in out.iter_mut().take(n).enumerate() {
            let v = pred_in.get(i).copied().unwrap_or(0);
            *dst = sign_extend(v, chan_bits);
        }
        return Ok(());
    }

    // num_coefs == 31: 1 次差分予測
    if num_coefs == 31 {
        let mut prev = sign_extend(pred_in.first().copied().unwrap_or(0), chan_bits);
        if let Some(d0) = out.first_mut() {
            *d0 = prev;
        }
        for i in 1..n {
            let res = pred_in.get(i).copied().unwrap_or(0);
            prev = sign_extend(prev.wrapping_add(res), chan_bits);
            if let Some(dst) = out.get_mut(i) {
                *dst = prev;
            }
        }
        return Ok(());
    }

    // 1 <= num_coefs <= 30: 動的 LMS 適応 FIR 予測
    let mut coefs = [0i16; 32];
    for k in 0..num_coefs {
        if let Some(dst) = coefs.get_mut(k) {
            *dst = coefs_init.get(k).copied().unwrap_or(0);
        }
    }

    let first = sign_extend(pred_in.first().copied().unwrap_or(0), chan_bits);
    if let Some(d0) = out.first_mut() {
        *d0 = first;
    }

    let warm_end = num_coefs.min(n.saturating_sub(1));
    let mut prev = first;
    for i in 1..=warm_end {
        let res = pred_in.get(i).copied().unwrap_or(0);
        prev = sign_extend(prev.wrapping_add(res), chan_bits);
        if let Some(dst) = out.get_mut(i) {
            *dst = prev;
        }
    }

    let round = if den_shift > 0 && den_shift < 63 {
        1i64 << den_shift.saturating_sub(1)
    } else {
        0i64
    };
    let shift_lim = den_shift.min(62);

    for i in (num_coefs.saturating_add(1))..n {
        let top = out
            .get(i.saturating_sub(num_coefs).saturating_sub(1))
            .copied()
            .unwrap_or(0);
        let mut sum = 0i64;
        for k in 0..num_coefs {
            let s = out
                .get(i.saturating_sub(1).saturating_sub(k))
                .copied()
                .unwrap_or(0);
            let diff = i64::from(s).wrapping_sub(i64::from(top));
            let c = i64::from(coefs.get(k).copied().unwrap_or(0));
            sum = sum.wrapping_add(c.wrapping_mul(diff));
        }

        let pred_offset = sum.wrapping_add(round) >> shift_lim;
        let del = pred_in.get(i).copied().unwrap_or(0);
        let val = sign_extend(
            top.wrapping_add(pred_offset as i32).wrapping_add(del),
            chan_bits,
        );
        if let Some(dst) = out.get_mut(i) {
            *dst = val;
        }

        if del > 0 {
            let mut budget = i64::from(del);
            let mut k = num_coefs;
            while k > 0 && budget > 0 {
                k = k.saturating_sub(1);
                let s = out
                    .get(i.saturating_sub(1).saturating_sub(k))
                    .copied()
                    .unwrap_or(0);
                let dd = i64::from(top) - i64::from(s);
                let sgn = sign_of_i64(dd);
                if let Some(c) = coefs.get_mut(k) {
                    *c = c.wrapping_sub(sgn as i16);
                }
                let step = (sgn.wrapping_mul(dd)) >> shift_lim;
                let weight = (num_coefs.saturating_sub(k)) as i64;
                budget = budget.wrapping_sub(weight.wrapping_mul(step));
            }
        } else if del < 0 {
            let mut budget = i64::from(del);
            let mut k = num_coefs;
            while k > 0 && budget < 0 {
                k = k.saturating_sub(1);
                let s = out
                    .get(i.saturating_sub(1).saturating_sub(k))
                    .copied()
                    .unwrap_or(0);
                let dd = i64::from(top) - i64::from(s);
                let sgn = sign_of_i64(dd);
                if let Some(c) = coefs.get_mut(k) {
                    *c = c.wrapping_add(sgn as i16);
                }
                let step = (sgn.wrapping_mul(dd)) >> shift_lim;
                let weight = (num_coefs.saturating_sub(k)) as i64;
                budget = budget.wrapping_add(weight.wrapping_mul(step));
            }
        }
    }
    Ok(())
}

/// 入力サンプル列を ALAC 予測残差へ符号化します（`pc_block`）。
///
/// `unpc_block` と 1 ビットの誤差もなく完全対称な逆写像を保証します。
pub fn pc_block(
    samples_in: &[i32],
    out_res: &mut [i32],
    coefs_init: &[i16],
    num_coefs: usize,
    den_shift: u32,
    chan_bits: u32,
) -> CodecResult<()> {
    let n = samples_in.len();
    if out_res.len() < n {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidDataLength));
    }
    if num_coefs > 31 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "ALAC num_coefs が上限 31 を超過しました",
        ));
    }
    if n == 0 {
        return Ok(());
    }

    if num_coefs == 0 {
        for (i, dst) in out_res.iter_mut().take(n).enumerate() {
            let v = samples_in.get(i).copied().unwrap_or(0);
            *dst = sign_extend(v, chan_bits);
        }
        return Ok(());
    }

    if num_coefs == 31 {
        let mut prev = sign_extend(samples_in.first().copied().unwrap_or(0), chan_bits);
        if let Some(d0) = out_res.first_mut() {
            *d0 = prev;
        }
        for i in 1..n {
            let cur = sign_extend(samples_in.get(i).copied().unwrap_or(0), chan_bits);
            let res = sign_extend(cur.wrapping_sub(prev), chan_bits);
            if let Some(dst) = out_res.get_mut(i) {
                *dst = res;
            }
            prev = cur;
        }
        return Ok(());
    }

    let mut coefs = [0i16; 32];
    for k in 0..num_coefs {
        if let Some(dst) = coefs.get_mut(k) {
            *dst = coefs_init.get(k).copied().unwrap_or(0);
        }
    }

    let first = sign_extend(samples_in.first().copied().unwrap_or(0), chan_bits);
    if let Some(d0) = out_res.first_mut() {
        *d0 = first;
    }

    let warm_end = num_coefs.min(n.saturating_sub(1));
    let mut prev = first;
    for i in 1..=warm_end {
        let cur = sign_extend(samples_in.get(i).copied().unwrap_or(0), chan_bits);
        let res = sign_extend(cur.wrapping_sub(prev), chan_bits);
        if let Some(dst) = out_res.get_mut(i) {
            *dst = res;
        }
        prev = cur;
    }

    let round = if den_shift > 0 && den_shift < 63 {
        1i64 << den_shift.saturating_sub(1)
    } else {
        0i64
    };
    let shift_lim = den_shift.min(62);

    for i in (num_coefs.saturating_add(1))..n {
        let top = sign_extend(
            samples_in
                .get(i.saturating_sub(num_coefs).saturating_sub(1))
                .copied()
                .unwrap_or(0),
            chan_bits,
        );
        let mut sum = 0i64;
        for k in 0..num_coefs {
            let s = sign_extend(
                samples_in
                    .get(i.saturating_sub(1).saturating_sub(k))
                    .copied()
                    .unwrap_or(0),
                chan_bits,
            );
            let diff = i64::from(s).wrapping_sub(i64::from(top));
            let c = i64::from(coefs.get(k).copied().unwrap_or(0));
            sum = sum.wrapping_add(c.wrapping_mul(diff));
        }
        let pred_offset = sum.wrapping_add(round) >> shift_lim;
        let cur = sign_extend(samples_in.get(i).copied().unwrap_or(0), chan_bits);
        let del = sign_extend(
            cur.wrapping_sub(top).wrapping_sub(pred_offset as i32),
            chan_bits,
        );
        if let Some(dst) = out_res.get_mut(i) {
            *dst = del;
        }

        if del > 0 {
            let mut budget = i64::from(del);
            let mut k = num_coefs;
            while k > 0 && budget > 0 {
                k = k.saturating_sub(1);
                let s = sign_extend(
                    samples_in
                        .get(i.saturating_sub(1).saturating_sub(k))
                        .copied()
                        .unwrap_or(0),
                    chan_bits,
                );
                let dd = i64::from(top) - i64::from(s);
                let sgn = sign_of_i64(dd);
                if let Some(c) = coefs.get_mut(k) {
                    *c = c.wrapping_sub(sgn as i16);
                }
                let step = (sgn.wrapping_mul(dd)) >> shift_lim;
                let weight = (num_coefs.saturating_sub(k)) as i64;
                budget = budget.wrapping_sub(weight.wrapping_mul(step));
            }
        } else if del < 0 {
            let mut budget = i64::from(del);
            let mut k = num_coefs;
            while k > 0 && budget < 0 {
                k = k.saturating_sub(1);
                let s = sign_extend(
                    samples_in
                        .get(i.saturating_sub(1).saturating_sub(k))
                        .copied()
                        .unwrap_or(0),
                    chan_bits,
                );
                let dd = i64::from(top) - i64::from(s);
                let sgn = sign_of_i64(dd);
                if let Some(c) = coefs.get_mut(k) {
                    *c = c.wrapping_add(sgn as i16);
                }
                let step = (sgn.wrapping_mul(dd)) >> shift_lim;
                let weight = (num_coefs.saturating_sub(k)) as i64;
                budget = budget.wrapping_add(weight.wrapping_mul(step));
            }
        }
    }
    Ok(())
}
