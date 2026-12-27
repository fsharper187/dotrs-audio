//! RFC 9639 §9.2 FLAC サブフレーム復号器です。
//!
//! `CONSTANT` / `VERBATIM` / `FIXED(0..=4)` / `LPC(1..=32)`、
//! Wasted Bits、Partitioned Rice / Rice2 残差復号に対応します。

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::flac::bitreader::FlacBitReader;
use crate::io::CodecRead;

const MAX_LPC_ORDER: usize = 32;

/// 1 サブフレーム分の符号化内容を復号して `out`（長さ `block_size`）へ格納します。
pub fn decode_subframe(
    br: &mut FlacBitReader,
    reader: &mut dyn CodecRead,
    subframe_bps: u32,
    out: &mut [i64],
) -> CodecResult<()> {
    if subframe_bps == 0 || subframe_bps > 33 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC サブフレームのビット幅が範囲（1..=33 bits）外です",
        ));
    }

    let pad = br.read_bits_u64(reader, 1)?;
    if pad != 0 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC サブフレーム先頭パディングビットが非ゼロです",
        ));
    }

    let type_code = br.read_bits_u64(reader, 6)? as u8;
    let has_wasted = br.read_bits_u64(reader, 1)? != 0;
    let wasted_bits = if has_wasted {
        let zeros = br.read_unary_zeros(reader, subframe_bps)?;
        zeros.saturating_add(1)
    } else {
        0
    };
    if wasted_bits >= subframe_bps {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC wasted bits 数がサブフレーム有効ビット幅以上です",
        ));
    }
    let coded_bps = subframe_bps.saturating_sub(wasted_bits);

    match type_code {
        0 => {
            let val = br.read_bits_i64(reader, coded_bps)?;
            out.fill(val);
        }
        1 => {
            for slot in out.iter_mut() {
                *slot = br.read_bits_i64(reader, coded_bps)?;
            }
        }
        8..=12 => {
            let order = (type_code & 0x07) as usize;
            decode_fixed_subframe(br, reader, order, coded_bps, out)?;
        }
        32..=63 => {
            let order = ((type_code & 0x1F) as usize).saturating_add(1);
            decode_lpc_subframe(br, reader, order, coded_bps, out)?;
        }
        _ => {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "FLAC サブフレーム種別が予約されています",
            ));
        }
    }

    if wasted_bits > 0 {
        for slot in out.iter_mut() {
            *slot <<= wasted_bits;
        }
    }
    Ok(())
}

#[inline]
fn signed_range(coded_bps: u32) -> (i128, i128) {
    let shift = coded_bps.saturating_sub(1);
    let min_val = -(1i128 << shift);
    let max_val = (1i128 << shift) - 1;
    (min_val, max_val)
}

#[inline]
fn validate_coded_sample(val: i128, min_val: i128, max_val: i128) -> CodecResult<i64> {
    if val < min_val || val > max_val {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC 予測復元後のサンプルが有効ビット幅の範囲を逸脱しました",
        ));
    }
    Ok(val as i64)
}

fn decode_fixed_subframe(
    br: &mut FlacBitReader,
    reader: &mut dyn CodecRead,
    order: usize,
    coded_bps: u32,
    out: &mut [i64],
) -> CodecResult<()> {
    let block_size = out.len();
    if order > block_size {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC FIXED 予測次数がブロックサイズを超過しています",
        ));
    }

    if let Some(warmup) = out.get_mut(..order) {
        for slot in warmup.iter_mut() {
            *slot = br.read_bits_i64(reader, coded_bps)?;
        }
    }
    if let Some(residual_slice) = out.get_mut(order..) {
        decode_residual(br, reader, block_size, order, residual_slice)?;
    }

    let (min_val, max_val) = signed_range(coded_bps);
    match order {
        0 => {
            for slot in out.iter() {
                let _ = validate_coded_sample(*slot as i128, min_val, max_val)?;
            }
        }
        1 => {
            let mut p1 = out.first().copied().unwrap_or(0) as i128;
            if let Some(rest) = out.get_mut(1..) {
                for slot in rest.iter_mut() {
                    let cur = p1 + (*slot as i128);
                    *slot = validate_coded_sample(cur, min_val, max_val)?;
                    p1 = cur;
                }
            }
        }
        2 => {
            let mut p2 = out.first().copied().unwrap_or(0) as i128;
            let mut p1 = out.get(1).copied().unwrap_or(0) as i128;
            if let Some(rest) = out.get_mut(2..) {
                for slot in rest.iter_mut() {
                    let pred = (p1 << 1) - p2;
                    let cur = pred + (*slot as i128);
                    *slot = validate_coded_sample(cur, min_val, max_val)?;
                    p2 = p1;
                    p1 = cur;
                }
            }
        }
        3 => {
            let mut p3 = out.first().copied().unwrap_or(0) as i128;
            let mut p2 = out.get(1).copied().unwrap_or(0) as i128;
            let mut p1 = out.get(2).copied().unwrap_or(0) as i128;
            if let Some(rest) = out.get_mut(3..) {
                for slot in rest.iter_mut() {
                    let pred = 3 * p1 - 3 * p2 + p3;
                    let cur = pred + (*slot as i128);
                    *slot = validate_coded_sample(cur, min_val, max_val)?;
                    p3 = p2;
                    p2 = p1;
                    p1 = cur;
                }
            }
        }
        4 => {
            let mut p4 = out.first().copied().unwrap_or(0) as i128;
            let mut p3 = out.get(1).copied().unwrap_or(0) as i128;
            let mut p2 = out.get(2).copied().unwrap_or(0) as i128;
            let mut p1 = out.get(3).copied().unwrap_or(0) as i128;
            if let Some(rest) = out.get_mut(4..) {
                for slot in rest.iter_mut() {
                    let pred = 4 * p1 - 6 * p2 + 4 * p3 - p4;
                    let cur = pred + (*slot as i128);
                    *slot = validate_coded_sample(cur, min_val, max_val)?;
                    p4 = p3;
                    p3 = p2;
                    p2 = p1;
                    p1 = cur;
                }
            }
        }
        _ => return Err(CodecError::from_kind(CodecErrorKind::CorruptData)),
    }
    Ok(())
}

fn decode_lpc_subframe(
    br: &mut FlacBitReader,
    reader: &mut dyn CodecRead,
    order: usize,
    coded_bps: u32,
    out: &mut [i64],
) -> CodecResult<()> {
    let block_size = out.len();
    if order == 0 || order > MAX_LPC_ORDER || order > block_size {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC LPC 予測次数が不正またはブロックサイズを超過しています",
        ));
    }

    if let Some(warmup) = out.get_mut(..order) {
        for slot in warmup.iter_mut() {
            *slot = br.read_bits_i64(reader, coded_bps)?;
        }
    }

    let qlp_prec_m1 = br.read_bits_u64(reader, 4)? as u32;
    if qlp_prec_m1 == 0x0F {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC LPC 係数精度コード 0b1111 は禁止されています",
        ));
    }
    let qlp_prec = qlp_prec_m1.saturating_add(1);

    let qlp_shift = br.read_bits_i64(reader, 5)?;
    if qlp_shift < 0 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "FLAC LPC の負の量子化シフトは禁止されています",
        ));
    }
    let shift = qlp_shift as u32;

    let mut coeffs = [0i128; MAX_LPC_ORDER];
    if let Some(coeff_slice) = coeffs.get_mut(..order) {
        for slot in coeff_slice.iter_mut() {
            *slot = br.read_bits_i64(reader, qlp_prec)? as i128;
        }
    }

    if let Some(residual_slice) = out.get_mut(order..) {
        decode_residual(br, reader, block_size, order, residual_slice)?;
    }

    let (min_val, max_val) = signed_range(coded_bps);
    let active_coeffs = coeffs.get(..order).unwrap_or(&[]);
    for i in order..block_size {
        let win_start = i.saturating_sub(order);
        let prev_window = out.get(win_start..i).unwrap_or(&[]);
        let mut sum = 0i128;
        for (&coeff, &prev_sample) in active_coeffs.iter().zip(prev_window.iter().rev()) {
            sum += coeff * (prev_sample as i128);
        }
        let pred = sum >> shift;
        let residual = out.get(i).copied().unwrap_or(0) as i128;
        let cur = validate_coded_sample(pred + residual, min_val, max_val)?;
        if let Some(dst) = out.get_mut(i) {
            *dst = cur;
        }
    }
    Ok(())
}

/// Partitioned Rice / Rice2 残差配列（長さ `block_size - predictor_order`）を復号します。
fn decode_residual(
    br: &mut FlacBitReader,
    reader: &mut dyn CodecRead,
    block_size: usize,
    predictor_order: usize,
    out_residuals: &mut [i64],
) -> CodecResult<()> {
    let coding_method = br.read_bits_u64(reader, 2)? as u8;
    let (param_bits, escape_param): (u32, u32) = match coding_method {
        0 => (4, 0x0F),
        1 => (5, 0x1F),
        _ => {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "FLAC 残差符号化方式が予約されています",
            ));
        }
    };

    let partition_order = br.read_bits_u64(reader, 4)? as u32;
    let num_partitions = 1usize << partition_order;
    let partition_samples = if partition_order == 0 {
        block_size
    } else {
        let mask = num_partitions.saturating_sub(1);
        if (block_size & mask) != 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "FLAC ブロックサイズが Rice パーティション数で割り切れません",
            ));
        }
        let ps = block_size >> partition_order;
        if ps < predictor_order {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "FLAC Rice パーティション長が予測次数未満です",
            ));
        }
        ps
    };

    let mut written = 0usize;
    for part_idx in 0..num_partitions {
        let count = if part_idx == 0 {
            partition_samples.saturating_sub(predictor_order)
        } else {
            partition_samples
        };
        let end = written.saturating_add(count);
        let dst = out_residuals
            .get_mut(written..end)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;

        let param = br.read_bits_u64(reader, param_bits)? as u32;
        if param == escape_param {
            let raw_bps = br.read_bits_u64(reader, 5)? as u32;
            if raw_bps == 0 {
                dst.fill(0);
            } else {
                for slot in dst.iter_mut() {
                    *slot = br.read_bits_i64(reader, raw_bps)?;
                }
            }
        } else {
            let max_q = u32::MAX >> param;
            for slot in dst.iter_mut() {
                let q = br.read_unary_zeros(reader, max_q)? as u64;
                let rem = br.read_bits_u64(reader, param)?;
                let folded = (q << param) | rem;
                if folded > (u32::MAX as u64) {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptData,
                        "FLAC Rice 残差が 32-bit 符号付き整数の上限を超過しました",
                    ));
                }
                let signed = ((folded >> 1) as i64) ^ (-((folded & 1) as i64));
                *slot = signed;
            }
        }
        written = end;
    }

    if written != out_residuals.len() {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
    }
    Ok(())
}
