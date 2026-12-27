//! RFC 9639 §9.2 FLAC サブフレーム最小ビット長選択＆出力器です。

use alloc::vec::Vec;

use crate::flac::bitwriter::FlacBitWriter;
use crate::flac::lpc::{
    LpcCandidate, LpcWorkspace, compute_fixed_residuals, compute_lpc_residuals,
    generate_lpc_candidates,
};
use crate::flac::rice::{RicePlan, plan_best_rice, write_rice_plan, zigzag_encode_i32};

/// サブフレーム符号化探索で再利用するワークバッファです。
pub struct SubframeWorkspace {
    shifted: Vec<i64>,
    residuals: Vec<i32>,
    zz: Vec<u32>,
    best_residuals: Vec<i32>,
    best_zz: Vec<u32>,
    lpc_ws: LpcWorkspace,
}

impl Default for SubframeWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

impl SubframeWorkspace {
    /// 空のワークスペースを構築します。
    pub const fn new() -> Self {
        Self {
            shifted: Vec::new(),
            residuals: Vec::new(),
            zz: Vec::new(),
            best_residuals: Vec::new(),
            best_zz: Vec::new(),
            lpc_ws: LpcWorkspace::new(),
        }
    }
}

enum BestSubframeKind {
    Verbatim,
    Fixed(usize, RicePlan),
    Lpc(LpcCandidate, RicePlan),
}

/// サブフレームヘッダ（zero pad + 6-bit type + wasted bits）を書き込みます。
fn write_subframe_header(bw: &mut FlacBitWriter, type_code: u8, wasted_bits: u32) {
    bw.write_bits_u64(0, 1);
    bw.write_bits_u64(type_code as u64, 6);
    if wasted_bits > 0 {
        bw.write_bits_u64(1, 1);
        bw.write_unary_zeros(wasted_bits.saturating_sub(1));
    } else {
        bw.write_bits_u64(0, 1);
    }
}

/// サブフレームヘッダの正確なビット長を返します。
#[inline]
const fn subframe_header_bits(wasted_bits: u32) -> u64 {
    if wasted_bits > 0 {
        8u64.saturating_add(wasted_bits as u64)
    } else {
        8u64
    }
}

/// 非定数サンプル列から Wasted Bits（下位連続ゼロビット数）を検出します。
fn detect_wasted_bits(samples: &[i64], subframe_bps: u32) -> u32 {
    if subframe_bps <= 2 {
        return 0;
    }
    let mut or_mask = 0u64;
    for &s in samples {
        or_mask |= s as u64;
        if (or_mask & 1) != 0 {
            return 0;
        }
    }
    if or_mask == 0 {
        return 0;
    }
    let tz = or_mask.trailing_zeros();
    let max_wasted = subframe_bps.saturating_sub(2);
    tz.min(max_wasted)
}

/// 全サンプル候補（`CONSTANT` / `VERBATIM` / `FIXED 0..=4` / `LPC 1..=32`）を比較し、
/// 最小ビット数のサブフレームを `bw` へ出力します。
#[allow(clippy::too_many_arguments)]
pub fn encode_best_subframe(
    bw: &mut FlacBitWriter,
    ws: &mut SubframeWorkspace,
    samples: &[i64],
    subframe_bps: u32,
    max_lpc_order: usize,
    explicit_qlp_prec: Option<u8>,
    lpc_candidates: usize,
    max_partition_order: u32,
    rice_search_radius: u32,
) {
    let block_size = samples.len();
    if block_size == 0 {
        return;
    }

    // 1. 全サンプル同一値なら CONSTANT サブフレームを即時出力（最小サイズ）
    let first = samples.first().copied().unwrap_or(0);
    if samples.iter().all(|&s| s == first) {
        write_subframe_header(bw, 0, 0);
        bw.write_bits_i64(first, subframe_bps);
        return;
    }

    // 2. Wasted Bits 検出と算術右シフト
    let wasted = detect_wasted_bits(samples, subframe_bps);
    let coded_bps = subframe_bps.saturating_sub(wasted);
    let active: &[i64] = if wasted > 0 {
        ws.shifted.clear();
        ws.shifted.reserve(block_size);
        for &s in samples {
            ws.shifted.push(s >> wasted);
        }
        &ws.shifted
    } else {
        samples
    };

    // 3. VERBATIM を上限ベースラインとして保持
    let hdr_bits = subframe_header_bits(wasted);
    let mut best_total_bits =
        hdr_bits.saturating_add((block_size as u64).saturating_mul(coded_bps as u64));
    let mut best_kind = BestSubframeKind::Verbatim;

    // 4. FIXED(0..=4) 候補評価
    ws.residuals.resize(block_size, 0);
    for order in 0..=4usize {
        if block_size <= order {
            continue;
        }
        if !compute_fixed_residuals(active, order, &mut ws.residuals) {
            continue;
        }
        let res_len = block_size.saturating_sub(order);
        let Some(res_slice) = ws.residuals.get(..res_len) else {
            continue;
        };
        if let Some(plan) = plan_best_rice(
            res_slice,
            &mut ws.zz,
            block_size,
            order,
            max_partition_order,
            rice_search_radius,
        ) {
            let warmup_bits = (order as u64).saturating_mul(coded_bps as u64);
            let total = hdr_bits
                .saturating_add(warmup_bits)
                .saturating_add(plan.total_bits);
            if total < best_total_bits {
                best_total_bits = total;
                ws.best_residuals.clear();
                ws.best_residuals.extend_from_slice(res_slice);
                ws.best_zz.clear();
                ws.best_zz.extend_from_slice(&ws.zz);
                best_kind = BestSubframeKind::Fixed(order, plan);
            }
        }
    }

    // 5. LPC(1..=32) 候補評価
    if max_lpc_order > 0 && lpc_candidates > 0 && block_size > 4 {
        let (cands, cand_count) = generate_lpc_candidates(
            &mut ws.lpc_ws,
            active,
            coded_bps,
            max_lpc_order,
            explicit_qlp_prec,
            lpc_candidates,
        );
        for cand in cands.get(..cand_count).unwrap_or(&[]) {
            let order = cand.order;
            if block_size <= order {
                continue;
            }
            if !compute_lpc_residuals(active, cand, &mut ws.residuals) {
                continue;
            }
            let res_len = block_size.saturating_sub(order);
            let Some(res_slice) = ws.residuals.get(..res_len) else {
                continue;
            };
            if let Some(plan) = plan_best_rice(
                res_slice,
                &mut ws.zz,
                block_size,
                order,
                max_partition_order,
                rice_search_radius,
            ) {
                let warmup_bits = (order as u64).saturating_mul(coded_bps as u64);
                let lpc_meta_bits = 4u64
                    .saturating_add(5)
                    .saturating_add((order as u64).saturating_mul(cand.qlp_prec as u64));
                let total = hdr_bits
                    .saturating_add(warmup_bits)
                    .saturating_add(lpc_meta_bits)
                    .saturating_add(plan.total_bits);
                if total < best_total_bits {
                    best_total_bits = total;
                    ws.best_residuals.clear();
                    ws.best_residuals.extend_from_slice(res_slice);
                    ws.best_zz.clear();
                    ws.best_zz.extend_from_slice(&ws.zz);
                    best_kind = BestSubframeKind::Lpc(*cand, plan);
                }
            }
        }
    }

    // 6. 最小ビット長方式をビットストリームへ書き出し
    match best_kind {
        BestSubframeKind::Verbatim => {
            write_subframe_header(bw, 1, wasted);
            for &s in active {
                bw.write_bits_i64(s, coded_bps);
            }
        }
        BestSubframeKind::Fixed(order, plan) => {
            write_subframe_header(bw, 8u8 | (order as u8), wasted);
            for &s in active.get(..order).unwrap_or(&[]) {
                bw.write_bits_i64(s, coded_bps);
            }
            if ws.best_zz.len() != ws.best_residuals.len() {
                ws.best_zz.clear();
                for &r in &ws.best_residuals {
                    ws.best_zz.push(zigzag_encode_i32(r));
                }
            }
            write_rice_plan(
                bw,
                &ws.best_residuals,
                &ws.best_zz,
                block_size,
                order,
                &plan,
            );
        }
        BestSubframeKind::Lpc(cand, plan) => {
            let order = cand.order;
            write_subframe_header(bw, 32u8 | (order.saturating_sub(1) as u8), wasted);
            for &s in active.get(..order).unwrap_or(&[]) {
                bw.write_bits_i64(s, coded_bps);
            }
            bw.write_bits_u64(cand.qlp_prec.saturating_sub(1) as u64, 4);
            bw.write_bits_u64(cand.qlp_shift as u64, 5);
            for &c in cand.coeffs.get(..order).unwrap_or(&[]) {
                bw.write_bits_i64(c as i64, cand.qlp_prec);
            }
            write_rice_plan(
                bw,
                &ws.best_residuals,
                &ws.best_zz,
                block_size,
                order,
                &plan,
            );
        }
    }
}
