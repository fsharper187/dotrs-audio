//! RFC 9639 §9.2.7 Partitioned Rice / Rice2 残差最適化＆ビットストリーム出力器です。

use alloc::vec::Vec;

use crate::flac::bitwriter::FlacBitWriter;

/// Rice パーティションの最大数（`2^8 = 256`）です。
const MAX_PARTITIONS: usize = 256;

/// 単一サンプルの Unary 商が過大になるのを防ぐ安全上限です。
const MAX_SAFE_UNARY_Q: u32 = 4_096;

/// 1 パーティションの最適符号化選択です。
#[derive(Clone, Copy)]
pub enum PartitionChoice {
    Rice(u32),
    Escape(u32),
}

/// 残差全体の最適パーティション計画です。
pub struct RicePlan {
    pub rice2: bool,
    pub partition_order: u32,
    pub total_bits: u64,
    pub choices: [PartitionChoice; MAX_PARTITIONS],
}

/// 符号付き 32-bit 残差を RFC 9639 の Zigzag 符号なし 32-bit 整数へ全単射変換します。
#[inline]
pub const fn zigzag_encode_i32(r: i32) -> u32 {
    if r >= 0 {
        ((r as i64 as u64) << 1) as u32
    } else {
        ((((-1i64 - (r as i64)) as u64) << 1) | 1) as u32
    }
}

/// 2 の補数表現に必要な最小ビット幅（`0..=32`）を返します。
#[inline]
const fn signed_bits_needed(r: i32) -> u32 {
    if r == 0 {
        return 0;
    }
    let mag = if r > 0 {
        r as u32
    } else {
        (r as i64).wrapping_neg().saturating_sub(1) as u32
    };
    let leading = mag.leading_zeros();
    33u32.saturating_sub(leading)
}

/// 1 パーティション内の Rice(`k`) 正確ビット長を算出します。
fn rice_partition_cost(zz_slice: &[u32], k: u32, param_bits: u64) -> Option<u64> {
    let count = zz_slice.len() as u64;
    let mut unary_sum = 0u64;
    for &u in zz_slice {
        let q = u >> k;
        if q > MAX_SAFE_UNARY_Q {
            return None;
        }
        unary_sum = unary_sum.saturating_add(q as u64);
    }
    Some(
        param_bits
            .saturating_add(count.saturating_mul(1u64.saturating_add(k as u64)))
            .saturating_add(unary_sum),
    )
}

/// 単一パーティションに対する最小コストの Rice / Escape 符号を選択します。
fn choose_partition(
    res_slice: &[i32],
    zz_slice: &[u32],
    rice2: bool,
    search_radius: u32,
) -> Option<(PartitionChoice, u64)> {
    let count = zz_slice.len();
    if count == 0 {
        return None;
    }
    let param_bits = if rice2 { 5u64 } else { 4u64 };
    let max_k = if rice2 { 30u32 } else { 14u32 };

    let mut sum_zz = 0u64;
    let mut max_zz = 0u32;
    let mut max_raw_bps = 0u32;
    for (&r, &u) in res_slice.iter().zip(zz_slice.iter()) {
        sum_zz = sum_zz.saturating_add(u as u64);
        if u > max_zz {
            max_zz = u;
        }
        let req = signed_bits_needed(r);
        if req > max_raw_bps {
            max_raw_bps = req;
        }
    }

    let mut best_choice: Option<(PartitionChoice, u64)> = None;

    // 1. Escape 候補（全残差 0 なら raw_bps = 0 で 0 ビット本体出力。32-bit は 5-bit 表現不可）
    if max_raw_bps <= 31 {
        let esc_cost = param_bits
            .saturating_add(5)
            .saturating_add((count as u64).saturating_mul(max_raw_bps as u64));
        best_choice = Some((PartitionChoice::Escape(max_raw_bps), esc_cost));
    }

    // 2. 平均値から推定した k0 の近傍を厳密評価（Unary 商の安全下限を強制）
    let mut min_safe_k = 0u32;
    while min_safe_k <= max_k && (max_zz >> min_safe_k) > MAX_SAFE_UNARY_Q {
        min_safe_k = min_safe_k.saturating_add(1);
    }

    if min_safe_k <= max_k {
        let mean = sum_zz / (count as u64);
        let k0 = if mean == 0 {
            0u32
        } else {
            (63u32.saturating_sub(mean.leading_zeros())).min(max_k)
        };
        let lo = k0.saturating_sub(search_radius).max(min_safe_k);
        let hi = k0.saturating_add(search_radius).min(max_k).max(lo);
        for k in lo..=hi {
            if let Some(cost) = rice_partition_cost(zz_slice, k, param_bits) {
                let replace = match best_choice {
                    Some((_, cur)) => cost < cur,
                    None => true,
                };
                if replace {
                    best_choice = Some((PartitionChoice::Rice(k), cost));
                }
            }
        }
        // 大残差で近傍がすべて超過した場合の安全フォールバック
        if best_choice.is_none()
            && let Some(cost) = rice_partition_cost(zz_slice, max_k, param_bits)
        {
            best_choice = Some((PartitionChoice::Rice(max_k), cost));
        }
    }

    best_choice
}

/// 1 つの方式（RICE または RICE2）について全有効パーティション次数を評価します。
fn evaluate_method(
    residuals: &[i32],
    zz: &[u32],
    block_size: usize,
    predictor_order: usize,
    max_partition_order: u32,
    rice2: bool,
    search_radius: u32,
) -> Option<RicePlan> {
    let clamped_max = max_partition_order.min(8);
    let mut best_plan: Option<RicePlan> = None;

    for p in 0..=clamped_max {
        let num_parts = 1usize << p;
        let part_size = if p == 0 {
            block_size
        } else {
            let mask = num_parts.saturating_sub(1);
            if (block_size & mask) != 0 {
                continue;
            }
            block_size >> p
        };
        // RFC 9639 §9.2.7: 先頭パーティションの残差サンプル数は必ず 1 以上
        if part_size <= predictor_order {
            continue;
        }

        let mut total_bits = 6u64; // 2-bit method + 4-bit partition_order
        let mut choices = [PartitionChoice::Rice(0); MAX_PARTITIONS];
        let mut off = 0usize;
        let mut ok = true;

        for part_idx in 0..num_parts {
            let count = if part_idx == 0 {
                part_size.saturating_sub(predictor_order)
            } else {
                part_size
            };
            let end = off.saturating_add(count);
            let (Some(rs), Some(zs)) = (residuals.get(off..end), zz.get(off..end)) else {
                ok = false;
                break;
            };
            let Some((choice, cost)) = choose_partition(rs, zs, rice2, search_radius) else {
                ok = false;
                break;
            };
            if let Some(slot) = choices.get_mut(part_idx) {
                *slot = choice;
            }
            total_bits = total_bits.saturating_add(cost);
            off = end;
        }

        if ok {
            let replace = match best_plan.as_ref() {
                Some(cur) => total_bits < cur.total_bits,
                None => true,
            };
            if replace {
                best_plan = Some(RicePlan {
                    rice2,
                    partition_order: p,
                    total_bits,
                    choices,
                });
            }
        }
    }

    best_plan
}

/// 残差配列に対する最適な Partitioned Rice / Rice2 計画を算出します。
pub fn plan_best_rice(
    residuals: &[i32],
    zz_buf: &mut Vec<u32>,
    block_size: usize,
    predictor_order: usize,
    max_partition_order: u32,
    search_radius: u32,
) -> Option<RicePlan> {
    if residuals.is_empty() || block_size <= predictor_order {
        return None;
    }
    zz_buf.clear();
    zz_buf.reserve(residuals.len());
    let mut max_zz = 0u32;
    for &r in residuals {
        let u = zigzag_encode_i32(r);
        if u > max_zz {
            max_zz = u;
        }
        zz_buf.push(u);
    }

    let rice_plan = evaluate_method(
        residuals,
        zz_buf,
        block_size,
        predictor_order,
        max_partition_order,
        false,
        search_radius,
    );

    // 14-bit 以上相当の残差がある場合（または RICE が不可能な場合）は RICE2 も評価して短い方を選ぶ
    let try_rice2 = max_zz >= (1u32 << 14) || rice_plan.is_none();
    if !try_rice2 {
        return rice_plan;
    }

    let rice2_plan = evaluate_method(
        residuals,
        zz_buf,
        block_size,
        predictor_order,
        max_partition_order,
        true,
        search_radius,
    );

    match (rice_plan, rice2_plan) {
        (Some(r1), Some(r2)) => {
            if r2.total_bits < r1.total_bits {
                Some(r2)
            } else {
                Some(r1)
            }
        }
        (Some(r1), None) => Some(r1),
        (None, Some(r2)) => Some(r2),
        (None, None) => None,
    }
}

/// 選択済み `RicePlan` に従って残差ビット列を `FlacBitWriter` へ書き出します。
pub fn write_rice_plan(
    bw: &mut FlacBitWriter,
    residuals: &[i32],
    zz: &[u32],
    block_size: usize,
    predictor_order: usize,
    plan: &RicePlan,
) {
    bw.write_bits_u64(if plan.rice2 { 1 } else { 0 }, 2);
    bw.write_bits_u64(plan.partition_order as u64, 4);

    let param_bits = if plan.rice2 { 5u32 } else { 4u32 };
    let escape_code = if plan.rice2 { 0x1Fu64 } else { 0x0Fu64 };
    let num_parts = 1usize << plan.partition_order;
    let part_size = if plan.partition_order == 0 {
        block_size
    } else {
        block_size >> plan.partition_order
    };

    let mut off = 0usize;
    for part_idx in 0..num_parts {
        let count = if part_idx == 0 {
            part_size.saturating_sub(predictor_order)
        } else {
            part_size
        };
        let end = off.saturating_add(count);
        let choice = plan
            .choices
            .get(part_idx)
            .copied()
            .unwrap_or(PartitionChoice::Rice(0));

        match choice {
            PartitionChoice::Escape(raw_bps) => {
                bw.write_bits_u64(escape_code, param_bits);
                bw.write_bits_u64(raw_bps as u64, 5);
                if raw_bps > 0
                    && let Some(rs) = residuals.get(off..end)
                {
                    for &r in rs {
                        bw.write_bits_i64(r as i64, raw_bps);
                    }
                }
            }
            PartitionChoice::Rice(k) => {
                bw.write_bits_u64(k as u64, param_bits);
                let rem_mask = if k == 0 {
                    0u32
                } else {
                    (1u32 << k).wrapping_sub(1)
                };
                if let Some(zs) = zz.get(off..end) {
                    for &u in zs {
                        let q = u >> k;
                        bw.write_unary_zeros(q);
                        if k > 0 {
                            bw.write_bits_u64((u & rem_mask) as u64, k);
                        }
                    }
                }
            }
        }
        off = end;
    }
}
