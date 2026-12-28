//! ALAC Adaptive Golomb-Rice（`M = 2^k - 1` 切断二進・ゼロラン `zmode`）復号・符号化です。

use crate::alac::bitstream::{AlacBitReader, AlacBitWriter};
use crate::error::{CodecError, CodecErrorKind, CodecResult};

const QBSHIFT: u32 = 9;
const QB: u32 = 1 << QBSHIFT;
const MMULSHIFT: u32 = 2;
const MDENSHIFT: u32 = 6;
const MOFF: u32 = 16;
const BITOFF: u32 = 24;
const MAX_PREFIX_16: u32 = 9;
const MAX_PREFIX_32: u32 = 9;
const MAX_DATATYPE_BITS_16: u32 = 16;
const N_MAX_MEAN_CLAMP: u32 = 0xFFFF;
const N_MEAN_CLAMP_VAL: u32 = 0xFFFF;

/// ALAC 標準 `lg3a` 関数：`(x + 3)` の floor(log2) を返します。
#[inline]
const fn lg3a(x: u32) -> u32 {
    let v = x.saturating_add(3);
    31u32.saturating_sub(v.leading_zeros())
}

/// 切断二進 Golomb（法 `M = (1 << k) - 1`）値を 1 個復号します。
fn dyn_get(
    br: &mut AlacBitReader<'_>,
    m: u32,
    k: u32,
    max_prefix: u32,
    bit_size: u32,
) -> CodecResult<u32> {
    let (prefix, hit_zero) = br.read_unary_ones(max_prefix)?;
    if !hit_zero {
        return br.read_bits(bit_size);
    }
    if k == 0 || m == 0 {
        return Ok(prefix);
    }
    if k == 1 {
        return Ok(prefix);
    }
    let extra = br.read_bits(k.saturating_sub(1))?;
    if extra == 0 {
        return Ok(prefix.saturating_mul(m));
    }
    let low_bit = br.read_bit()?;
    let rem = ((extra << 1) | low_bit).saturating_sub(1);
    Ok(prefix.saturating_mul(m).saturating_add(rem))
}

/// 切断二進 Golomb（法 `M = (1 << k) - 1`）値を 1 個符号化します。
///
/// エスケープ長が `bit_size` を超えて表現不能な場合は `false` を返します。
fn dyn_jam(
    bw: &mut AlacBitWriter,
    value: u32,
    m: u32,
    k: u32,
    max_prefix: u32,
    bit_size: u32,
) -> bool {
    if k == 0 || m == 0 {
        if value < max_prefix {
            bw.write_bits((1u32 << value).saturating_sub(1), value);
            bw.write_bit(0);
            return true;
        }
        if bit_size < 32 && value >= (1u32 << bit_size) {
            return false;
        }
        bw.write_bits((1u32 << max_prefix).saturating_sub(1), max_prefix);
        bw.write_bits(value, bit_size);
        return true;
    }

    let q = value / m;
    if q < max_prefix {
        bw.write_bits((1u32 << q).saturating_sub(1), q);
        bw.write_bit(0);
        if k >= 2 {
            let r = value % m;
            if r == 0 {
                bw.write_bits(0, k.saturating_sub(1));
            } else {
                bw.write_bits(r.saturating_add(1), k);
            }
        }
        return true;
    }
    if bit_size < 32 && value >= (1u32 << bit_size) {
        return false;
    }
    bw.write_bits((1u32 << max_prefix).saturating_sub(1), max_prefix);
    bw.write_bits(value, bit_size);
    true
}

/// ALAC Adaptive Golomb-Rice 残差ブロックを復号します。
pub fn ag_decompress(
    br: &mut AlacBitReader<'_>,
    mb_init: u32,
    pb_config: u32,
    kb_config: u32,
    pb_factor: u32,
    max_run: u32,
    chan_bits: u32,
    out: &mut [i32],
) -> CodecResult<()> {
    if chan_bits == 0 || chan_bits > 32 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "ALAC 予測器ビット幅 chan_bits が範囲外です",
        ));
    }
    let num_samples = out.len();
    let pb_local = (pb_config.saturating_mul(pb_factor)) >> 2;
    let kb = kb_config.min(31);
    let mut mb = mb_init;
    let mut zmode = 0u32;
    let mut c = 0usize;

    while c < num_samples {
        let k = lg3a(mb >> QBSHIFT).min(kb);
        let m = (1u32 << k).saturating_sub(1);
        let n = dyn_get(br, m, k, MAX_PREFIX_32, chan_bits)?;

        let ndeli = u64::from(n).saturating_add(u64::from(zmode));
        let del: i32 = if ndeli == 0 {
            0
        } else if (ndeli & 1) == 1 {
            ((ndeli.saturating_add(1)) >> 1) as i32
        } else {
            (-((ndeli >> 1) as i64)) as i32
        };

        if let Some(slot) = out.get_mut(c) {
            *slot = del;
        }
        c = c.saturating_add(1);

        if n > N_MAX_MEAN_CLAMP {
            mb = N_MEAN_CLAMP_VAL;
        } else {
            let add_term = u64::from(pb_local).saturating_mul(ndeli);
            let sub_term = (u64::from(pb_local).saturating_mul(u64::from(mb))) >> QBSHIFT;
            let next_mb = (u64::from(mb).saturating_add(add_term)).saturating_sub(sub_term);
            mb = next_mb.min(u64::from(u32::MAX)) as u32;
        }
        zmode = 0;

        if (mb << MMULSHIFT) < QB && c < num_samples {
            let mz_base = mb.leading_zeros().saturating_sub(BITOFF);
            let kz = mz_base
                .saturating_add((mb.saturating_add(MOFF)) >> MDENSHIFT)
                .min(kb);
            let mz = (1u32 << kz).saturating_sub(1);
            let run_m = mz & max_run;
            let zero_run = dyn_get(br, run_m, kz, MAX_PREFIX_16, MAX_DATATYPE_BITS_16)? as usize;

            let rem = num_samples.saturating_sub(c);
            if zero_run > rem {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptData,
                    "ALAC ゼロラン長が残りサンプル数を超過しました",
                ));
            }
            if let Some(zslice) = out.get_mut(c..c.saturating_add(zero_run)) {
                zslice.fill(0);
            }
            c = c.saturating_add(zero_run);

            if zero_run >= (max_run as usize) {
                zmode = 0;
                mb = 0;
            } else {
                zmode = 1;
                mb >>= 1;
            }
        }
    }
    Ok(())
}

/// ALAC Adaptive Golomb-Rice 残差ブロックを符号化します。
///
/// 表現不能な極大残差が発生した場合は `false` を返し、呼び出し元が非圧縮 escape へ退避します。
pub fn ag_compress(
    bw: &mut AlacBitWriter,
    residuals: &[i32],
    mb_init: u32,
    pb_config: u32,
    kb_config: u32,
    pb_factor: u32,
    max_run: u32,
    chan_bits: u32,
) -> bool {
    if chan_bits == 0 || chan_bits > 32 {
        return false;
    }
    let num_samples = residuals.len();
    let pb_local = (pb_config.saturating_mul(pb_factor)) >> 2;
    let kb = kb_config.min(31);
    let mut mb = mb_init;
    let mut zmode = 0u32;
    let mut c = 0usize;

    while c < num_samples {
        let del = residuals.get(c).copied().unwrap_or(0);
        let del_i64 = i64::from(del);
        let ndeli_u64 = if del_i64 > 0 {
            (del_i64.saturating_mul(2).saturating_sub(1)) as u64
        } else if del_i64 < 0 {
            ((-del_i64).saturating_mul(2)) as u64
        } else {
            0u64
        };
        if zmode > 0 && ndeli_u64 < u64::from(zmode) {
            return false;
        }
        let n_u64 = ndeli_u64.saturating_sub(u64::from(zmode));
        if n_u64 > u64::from(u32::MAX) {
            return false;
        }
        let n = n_u64 as u32;

        let k = lg3a(mb >> QBSHIFT).min(kb);
        let m = (1u32 << k).saturating_sub(1);
        if !dyn_jam(bw, n, m, k, MAX_PREFIX_32, chan_bits) {
            return false;
        }
        c = c.saturating_add(1);

        if n > N_MAX_MEAN_CLAMP {
            mb = N_MEAN_CLAMP_VAL;
        } else {
            let add_term = u64::from(pb_local).saturating_mul(ndeli_u64);
            let sub_term = (u64::from(pb_local).saturating_mul(u64::from(mb))) >> QBSHIFT;
            let next_mb = (u64::from(mb).saturating_add(add_term)).saturating_sub(sub_term);
            mb = next_mb.min(u64::from(u32::MAX)) as u32;
        }
        zmode = 0;

        if (mb << MMULSHIFT) < QB && c < num_samples {
            let limit = (max_run as usize).min(num_samples.saturating_sub(c));
            let mut zero_run = 0usize;
            while zero_run < limit {
                if residuals.get(c.saturating_add(zero_run)).copied() != Some(0) {
                    break;
                }
                zero_run = zero_run.saturating_add(1);
            }
            if zero_run > (u16::MAX as usize) {
                return false;
            }
            let mz_base = mb.leading_zeros().saturating_sub(BITOFF);
            let kz = mz_base
                .saturating_add((mb.saturating_add(MOFF)) >> MDENSHIFT)
                .min(kb);
            let mz = (1u32 << kz).saturating_sub(1);
            let run_m = mz & max_run;
            if !dyn_jam(
                bw,
                zero_run as u32,
                run_m,
                kz,
                MAX_PREFIX_16,
                MAX_DATATYPE_BITS_16,
            ) {
                return false;
            }
            c = c.saturating_add(zero_run);

            if zero_run >= (max_run as usize) {
                zmode = 0;
                mb = 0;
            } else {
                zmode = 1;
                mb >>= 1;
            }
        }
    }
    true
}
