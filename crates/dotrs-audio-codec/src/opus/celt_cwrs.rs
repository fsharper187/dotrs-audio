//! RFC 6716 §4.3.4 CELT CWRS 組合せインデックス逆変換および代数的 PVQ 球面正規化です。

use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;

use crate::opus::range_coder::RangeDecoder;

/// `V(N, K)`（次元 `N`、$L_1$ ノルム `K` の整数符号付きパルスベクトル総数）を
/// 64-bit 飽和演算で安全に計算します。
pub fn cwrs_ncwrs_v(n: usize, k: usize) -> u64 {
    if n == 0 {
        return 0;
    }
    if k == 0 {
        return 1;
    }
    if n == 1 {
        return 2;
    }
    // 漸化式: V(i, j) = V(i - 1, j) + V(i, j - 1) + V(i - 1, j - 1)
    let mut row = vec![1u64; k.saturating_add(1)];
    if let Some(s) = row.first_mut() {
        *s = 1;
    }
    for j in 1..=k {
        if let Some(s) = row.get_mut(j) {
            *s = 2;
        }
    }
    for _i in 2..=n {
        let mut prev_diag = row.first().copied().unwrap_or(1);
        for j in 1..=k {
            let up = row.get(j).copied().unwrap_or(0);
            let left = row.get(j.saturating_sub(1)).copied().unwrap_or(0);
            let cur = up.saturating_add(left).saturating_add(prev_diag);
            prev_diag = up;
            if let Some(s) = row.get_mut(j) {
                *s = cur;
            }
        }
    }
    row.get(k).copied().unwrap_or(1)
}

/// 組合せ行テーブル `row[0..=K]`（`V(n, j)`）からインデックス `idx` を整数パルス列 `out[..n]` へ逆変換します。
///
/// 全単射性：`0 <= idx < V(n, k)` の各 `idx` は互いに異なる `sum(|y_i|) == k` のベクトルへ写像されます。
pub fn cwrs_unrank_pulses(n: usize, k: usize, mut idx: u64, out: &mut [i32]) {
    let safe_n = n.min(out.len());
    for slot in out.iter_mut().take(safe_n) {
        *slot = 0;
    }
    if safe_n == 0 || k == 0 {
        return;
    }

    // V(i, j) を最大次元まで動的計画テーブルに構築（単一フレーム・バンド内の小さな N, K を想定）
    let stride = k.saturating_add(1);
    let mut dp = vec![0u64; (safe_n.saturating_add(1)).saturating_mul(stride)];
    for i in 1..=safe_n {
        if let Some(s) = dp.get_mut(i.saturating_mul(stride)) {
            *s = 1;
        }
    }
    for j in 1..=k {
        if let Some(s) = dp.get_mut(stride.saturating_add(j)) {
            *s = 2;
        }
    }
    for i in 2..=safe_n {
        for j in 1..=k {
            let up = dp
                .get(
                    (i.saturating_sub(1))
                        .saturating_mul(stride)
                        .saturating_add(j),
                )
                .copied()
                .unwrap_or(0);
            let left = dp
                .get(i.saturating_mul(stride).saturating_add(j.saturating_sub(1)))
                .copied()
                .unwrap_or(0);
            let diag = dp
                .get(
                    (i.saturating_sub(1))
                        .saturating_mul(stride)
                        .saturating_add(j.saturating_sub(1)),
                )
                .copied()
                .unwrap_or(0);
            if let Some(s) = dp.get_mut(i.saturating_mul(stride).saturating_add(j)) {
                *s = up.saturating_add(left).saturating_add(diag);
            }
        }
    }

    let total_v = dp
        .get(safe_n.saturating_mul(stride).saturating_add(k))
        .copied()
        .unwrap_or(1)
        .max(1);
    if idx >= total_v {
        idx %= total_v;
    }

    let mut rem_k = k;
    for pos in 0..safe_n {
        let rem_n = safe_n.saturating_sub(pos);
        if rem_k == 0 {
            break;
        }
        if rem_n == 1 {
            let sign = if idx == 0 { 1i32 } else { -1i32 };
            if let Some(dst) = out.get_mut(pos) {
                *dst = sign.saturating_mul(rem_k as i32);
            }
            break;
        }

        // y_pos == 0 の区間
        let zero_cnt = dp
            .get(
                (rem_n.saturating_sub(1))
                    .saturating_mul(stride)
                    .saturating_add(rem_k),
            )
            .copied()
            .unwrap_or(0);
        if idx < zero_cnt {
            if let Some(dst) = out.get_mut(pos) {
                *dst = 0;
            }
            continue;
        }
        idx = idx.saturating_sub(zero_cnt);

        // |y_pos| = m (1..=rem_k) の正・負ペア区間を走査
        let mut chosen = 0i32;
        for m in 1..=rem_k {
            let sub_k = rem_k.saturating_sub(m);
            let sub_cnt = dp
                .get(
                    (rem_n.saturating_sub(1))
                        .saturating_mul(stride)
                        .saturating_add(sub_k),
                )
                .copied()
                .unwrap_or(0);
            let pair_cnt = sub_cnt.saturating_mul(2);
            if idx < pair_cnt {
                if idx < sub_cnt {
                    chosen = m as i32;
                } else {
                    chosen = -(m as i32);
                    idx = idx.saturating_sub(sub_cnt);
                }
                rem_k = sub_k;
                break;
            }
            idx = idx.saturating_sub(pair_cnt);
        }
        if let Some(dst) = out.get_mut(pos) {
            *dst = chosen;
        }
    }
}

/// 整数パルスベクトル `pulses[..n]` を `dotrs::System::MathF::sqrt` で単位 $L_2$ ノルムへ正規化します。
pub fn normalize_pvq_pulses(pulses: &[i32], out: &mut [f32]) -> f32 {
    let n = pulses.len().min(out.len());
    let mut energy = 0.0f32;
    for &p in pulses.iter().take(n) {
        let pf = p as f32;
        energy += pf * pf;
    }
    if energy <= 0.0f32 || !energy.is_finite() {
        for slot in out.iter_mut().take(n) {
            *slot = 0.0f32;
        }
        return 0.0f32;
    }
    let inv_norm = 1.0f32 / MathF::sqrt(energy);
    for (dst, &p) in out.iter_mut().take(n).zip(pulses.iter().take(n)) {
        *dst = (p as f32) * inv_norm;
    }
    MathF::sqrt(energy)
}

/// 整数パルスベクトル `pulses[..n]` を CWRS インデックスへ順変換し `(K, idx)` を返します。
pub fn cwrs_encode_pulses(pulses: &[i32]) -> (usize, u64) {
    cwrs_rank_pulses(pulses)
}

/// 整数パルスベクトル `pulses[..n]` を CWRS インデックスへ順変換します（テスト・往復検証用）。
pub(crate) fn cwrs_rank_pulses(pulses: &[i32]) -> (usize, u64) {
    let n = pulses.len();
    let mut k = 0usize;
    for &p in pulses {
        k = k.saturating_add(p.unsigned_abs() as usize);
    }
    if n == 0 || k == 0 {
        return (k, 0);
    }
    let stride = k.saturating_add(1);
    let mut dp = vec![0u64; (n.saturating_add(1)).saturating_mul(stride)];
    for i in 1..=n {
        if let Some(s) = dp.get_mut(i.saturating_mul(stride)) {
            *s = 1;
        }
    }
    for j in 1..=k {
        if let Some(s) = dp.get_mut(stride.saturating_add(j)) {
            *s = 2;
        }
    }
    for i in 2..=n {
        for j in 1..=k {
            let up = dp
                .get(
                    (i.saturating_sub(1))
                        .saturating_mul(stride)
                        .saturating_add(j),
                )
                .copied()
                .unwrap_or(0);
            let left = dp
                .get(i.saturating_mul(stride).saturating_add(j.saturating_sub(1)))
                .copied()
                .unwrap_or(0);
            let diag = dp
                .get(
                    (i.saturating_sub(1))
                        .saturating_mul(stride)
                        .saturating_add(j.saturating_sub(1)),
                )
                .copied()
                .unwrap_or(0);
            if let Some(s) = dp.get_mut(i.saturating_mul(stride).saturating_add(j)) {
                *s = up.saturating_add(left).saturating_add(diag);
            }
        }
    }

    let mut idx = 0u64;
    let mut rem_k = k;
    for (pos, &val) in pulses.iter().enumerate() {
        let rem_n = n.saturating_sub(pos);
        if rem_k == 0 {
            break;
        }
        if rem_n == 1 {
            if val < 0 {
                idx = idx.saturating_add(1);
            }
            break;
        }
        if val == 0 {
            continue;
        }
        let zero_cnt = dp
            .get(
                (rem_n.saturating_sub(1))
                    .saturating_mul(stride)
                    .saturating_add(rem_k),
            )
            .copied()
            .unwrap_or(0);
        idx = idx.saturating_add(zero_cnt);
        let mag = val.unsigned_abs() as usize;
        for m in 1..mag {
            let sub_k = rem_k.saturating_sub(m);
            let sub_cnt = dp
                .get(
                    (rem_n.saturating_sub(1))
                        .saturating_mul(stride)
                        .saturating_add(sub_k),
                )
                .copied()
                .unwrap_or(0);
            idx = idx.saturating_add(sub_cnt.saturating_mul(2));
        }
        let sub_k = rem_k.saturating_sub(mag);
        if val < 0 {
            let sub_cnt = dp
                .get(
                    (rem_n.saturating_sub(1))
                        .saturating_mul(stride)
                        .saturating_add(sub_k),
                )
                .copied()
                .unwrap_or(0);
            idx = idx.saturating_add(sub_cnt);
        }
        rem_k = sub_k;
    }
    (k, idx)
}

/// `RangeDecoder` から `V(n, k)` 範囲のインデックスを復号し、単位ノルム PVQ ベクトルを得ます。
pub(crate) fn decode_pvq_unit_vector(
    rc: &mut RangeDecoder<'_>,
    n: usize,
    k: usize,
    out: &mut [f32],
) -> f32 {
    let safe_n = n.min(out.len());
    if safe_n == 0 || k == 0 {
        for slot in out.iter_mut().take(safe_n) {
            *slot = 0.0f32;
        }
        return 0.0f32;
    }
    let total_v = cwrs_ncwrs_v(safe_n, k).clamp(1, u32::MAX as u64) as u32;
    let idx = rc.decode_uint(total_v).unwrap_or(0) as u64;
    let mut pulses: Vec<i32> = vec![0i32; safe_n];
    cwrs_unrank_pulses(safe_n, k, idx, &mut pulses);
    normalize_pvq_pulses(&pulses, out)
}
