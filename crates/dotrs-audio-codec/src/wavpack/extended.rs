//! WavPack 拡張整数（`ID_INT32_INFO`）および IEEE `f32`（`ID_FLOAT_INFO`）と `.wvx` 補助ビットストリームです。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::pcm::sanitize_f32;
use crate::wavpack::entropy::{WvBitReader, WvBitWriter};
use crate::wavpack::subblocks::{ID_FLOAT_INFO, ID_INT32_INFO, ID_WVX_BITSTREAM, write_subblock};

/// `ID_INT32_INFO` 拡張整数情報です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Int32Info {
    pub sent_bits: u8,
    pub zeros: u8,
    pub ones: u8,
    pub dups: u8,
}

impl Int32Info {
    /// 4 バイトの `ID_INT32_INFO` サブブロックを解析します。
    pub fn from_bytes(bytes: &[u8]) -> CodecResult<Self> {
        let (Some(&sent_bits), Some(&zeros), Some(&ones), Some(&dups)) =
            (bytes.first(), bytes.get(1), bytes.get(2), bytes.get(3))
        else {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack ID_INT32_INFO サブブロック長が不正です",
            ));
        };
        if sent_bits > 32 || zeros > 32 || ones > 32 || dups > 32 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack ID_INT32_INFO のシフト幅が範囲外です",
            ));
        }
        Ok(Self {
            sent_bits,
            zeros,
            ones,
            dups,
        })
    }

    /// `ID_INT32_INFO` を書き出します。
    pub fn write_subblock(&self, out: &mut Vec<u8>) -> CodecResult<()> {
        write_subblock(
            out,
            ID_INT32_INFO,
            &[self.sent_bits, self.zeros, self.ones, self.dups],
        )
    }

    /// `zeros` / `ones` / `dups` のいずれか、または `sent_bits` が有効かどうか。
    pub const fn is_active(&self) -> bool {
        self.sent_bits > 0 || self.zeros > 0 || self.ones > 0 || self.dups > 0
    }
}

/// 32-bit 整数列から共通下位ビットを検出し、24-bit 以内の予測入力と `.wvx` ビット列へ分解します。
pub fn scan_and_split_int32(samples: &[i32]) -> (Int32Info, Vec<i32>, Vec<u8>) {
    let mut or_all = 0u32;
    let mut and_all = u32::MAX;
    let mut dup_diff = 0u32;
    for &s in samples {
        let u = s as u32;
        or_all |= u;
        and_all &= u;
        dup_diff |= u ^ (u >> 1);
    }

    let zeros = if or_all == 0 {
        0u8
    } else {
        or_all.trailing_zeros().min(31) as u8
    };
    let ones = if zeros == 0 && and_all != u32::MAX {
        (!and_all).trailing_zeros().min(31) as u8
    } else {
        0u8
    };
    let dups = if zeros == 0 && ones == 0 && dup_diff != 0 {
        dup_diff.trailing_zeros().min(31) as u8
    } else {
        0u8
    };

    let common_shift = zeros.max(ones).max(dups);
    let mut shifted = Vec::with_capacity(samples.len());
    let mut max_abs = 0u32;
    for &s in samples {
        let v = if common_shift > 0 {
            s >> (common_shift as u32)
        } else {
            s
        };
        shifted.push(v);
        let mag = v.unsigned_abs();
        if mag > max_abs {
            max_abs = mag;
        }
    }

    // 予測入力が符号付き 24-bit 範囲（abs <= 0x007F_FFFF）に収まるよう `sent_bits` を決定
    let sent_bits = if max_abs > 0x007F_FFFF {
        let used = 32u32.saturating_sub(max_abs.leading_zeros());
        used.saturating_sub(23).min(9) as u8
    } else {
        0u8
    };

    let info = Int32Info {
        sent_bits,
        zeros,
        ones,
        dups,
    };

    if sent_bits == 0 {
        return (info, shifted, Vec::new());
    }

    let mut wvx = WvBitWriter::new();
    let mask = (1u32 << (sent_bits as u32)) - 1;
    let mut main_vals = Vec::with_capacity(shifted.len());
    for s in shifted {
        let low = (s as u32) & mask;
        wvx.write_bits(low, sent_bits as u32);
        main_vals.push(s >> (sent_bits as u32));
    }
    (info, main_vals, wvx.finish())
}

/// 予測復号後の整数列に `Int32Info` と `.wvx` ビット列を適用して完全な 32-bit `i32` を復元します。
pub fn restore_int32(
    samples: &mut [i32],
    info: Int32Info,
    wvx_bytes: Option<&[u8]>,
) -> CodecResult<()> {
    if info.sent_bits > 0 {
        let raw_wvx = wvx_bytes.ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptData,
                "WavPack sent_bits 復元用の ID_WVX_BITSTREAM が欠落しています",
            )
        })?;
        let mut br = WvBitReader::new(raw_wvx);
        let shift = info.sent_bits as u32;
        for s in samples.iter_mut() {
            let low = br.read_bits(shift)?;
            let hi = (*s as u32).wrapping_shl(shift);
            *s = (hi | low) as i32;
        }
    }
    if info.zeros > 0 {
        let shift = info.zeros as u32;
        for s in samples.iter_mut() {
            *s = (*s as u32).wrapping_shl(shift) as i32;
        }
    } else if info.ones > 0 {
        let shift = info.ones as u32;
        let fill = (1u32 << shift).wrapping_sub(1);
        for s in samples.iter_mut() {
            *s = ((*s as u32).wrapping_shl(shift) | fill) as i32;
        }
    } else if info.dups > 0 {
        let shift = info.dups as u32;
        let fill = (1u32 << shift).wrapping_sub(1);
        for s in samples.iter_mut() {
            let lsb = (*s as u32) & 1;
            let low = if lsb != 0 { fill } else { 0 };
            *s = ((*s as u32).wrapping_shl(shift) | low) as i32;
        }
    }
    Ok(())
}

/// `ID_FLOAT_INFO` 情報です。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FloatInfo {
    pub flags: u8,
    pub shift: u8,
    pub max_exp: u8,
    pub norm: u8,
}

impl FloatInfo {
    /// 4 バイトの `ID_FLOAT_INFO` サブブロックを解析します。
    pub fn from_bytes(bytes: &[u8]) -> CodecResult<Self> {
        let (Some(&flags), Some(&shift), Some(&max_exp), Some(&norm)) =
            (bytes.first(), bytes.get(1), bytes.get(2), bytes.get(3))
        else {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "WavPack ID_FLOAT_INFO サブブロック長が不正です",
            ));
        };
        Ok(Self {
            flags,
            shift,
            max_exp,
            norm,
        })
    }

    /// `ID_FLOAT_INFO` サブブロックを書き出します。
    pub fn write_subblock(&self, out: &mut Vec<u8>) -> CodecResult<()> {
        write_subblock(
            out,
            ID_FLOAT_INFO,
            &[self.flags, self.shift, self.max_exp, self.norm],
        )
    }
}

/// 有限 IEEE `f32` ビット列を整数予測入力＋`FloatInfo`＋`.wvx` 補助ビット列へ可逆分解します。
/// （非有限値 `NaN` / `±Inf` が混入した場合は安全に `+0.0` へ正規化します）
pub fn encode_float32_to_int(samples: &[f32]) -> (FloatInfo, Vec<i32>, Vec<u8>) {
    let mut max_exp = 0u8;
    for &s in samples {
        let bits = if s.is_finite() { s.to_bits() } else { 0u32 };
        let exp = ((bits >> 23) & 0xFF) as u8;
        if exp > max_exp {
            max_exp = exp;
        }
    }
    if max_exp == 0 {
        // ブロック全体が 0 または非正規化数のみ
        let mut wvx = WvBitWriter::new();
        let main = alloc::vec![0i32; samples.len()];
        for &s in samples {
            let bits = if s.is_finite() { s.to_bits() } else { 0u32 };
            if bits == 0 {
                wvx.write_bit(0);
            } else if bits == 0x8000_0000 {
                wvx.write_bit(1);
                wvx.write_bit(0);
            } else {
                wvx.write_bit(1);
                wvx.write_bit(1);
                wvx.write_bits(bits, 32);
            }
        }
        return (
            FloatInfo {
                flags: 0,
                shift: 0,
                max_exp: 0,
                norm: 0,
            },
            main,
            wvx.finish(),
        );
    }

    let mut wvx = WvBitWriter::new();
    let mut main = Vec::with_capacity(samples.len());
    for &s in samples {
        let bits = if s.is_finite() { s.to_bits() } else { 0u32 };
        let sign = bits >> 31;
        let exp = ((bits >> 23) & 0xFF) as u8;
        let mant = bits & 0x007F_FFFF;

        if exp == 0 || max_exp.saturating_sub(exp) > 23 {
            main.push(0);
            if bits == 0 {
                wvx.write_bit(0);
            } else if bits == 0x8000_0000 {
                wvx.write_bit(1);
                wvx.write_bit(0);
            } else {
                wvx.write_bit(1);
                wvx.write_bit(1);
                wvx.write_bits(bits, 32);
            }
            continue;
        }

        let shift = max_exp.saturating_sub(exp) as u32;
        let sig24 = 0x0080_0000u32 | mant;
        let mag = sig24 >> shift;
        let val = if sign != 0 {
            (mag as i32).wrapping_neg()
        } else {
            mag as i32
        };
        main.push(val);
        if shift > 0 {
            let mask = (1u32 << shift) - 1;
            wvx.write_bits(sig24 & mask, shift);
        }
    }

    (
        FloatInfo {
            flags: 0,
            shift: 0,
            max_exp,
            norm: 0,
        },
        main,
        wvx.finish(),
    )
}

/// 整数予測出力・`FloatInfo`・`.wvx` から生の有限 IEEE `f32` 配列を完全復元します。
/// （不正な `NaN` / `±Inf` は安全弁規約に従い `+0.0` へ無害化します）
pub fn decode_int_to_float32(
    int_samples: &[i32],
    info: FloatInfo,
    wvx_bytes: Option<&[u8]>,
    sanitize_output: bool,
) -> CodecResult<Vec<f32>> {
    let raw_wvx = wvx_bytes.unwrap_or(&[]);
    let mut br = WvBitReader::new(raw_wvx);
    let mut out = Vec::with_capacity(int_samples.len());
    let max_exp = info.max_exp;

    for &iv in int_samples {
        let f_raw = if iv == 0 {
            let tag0 = br.try_read_bit().unwrap_or(0);
            if tag0 == 0 {
                f32::from_bits(0)
            } else {
                let tag1 = br.try_read_bit().unwrap_or(0);
                if tag1 == 0 {
                    f32::from_bits(0x8000_0000)
                } else {
                    let bits = br.read_bits(32)?;
                    let val = f32::from_bits(bits);
                    if val.is_finite() {
                        val
                    } else {
                        f32::from_bits(0)
                    }
                }
            }
        } else {
            let sign = u32::from(iv < 0) << 31;
            let mag = iv.unsigned_abs();
            let msb = 31u32.saturating_sub(mag.leading_zeros());
            let shift = 23u32.saturating_sub(msb);
            if shift > max_exp as u32 {
                f32::from_bits(0)
            } else {
                let exp = (max_exp as u32).saturating_sub(shift);
                let low = if shift > 0 && !raw_wvx.is_empty() {
                    br.read_bits(shift)?
                } else {
                    0u32
                };
                let sig24 = (mag << shift) | low;
                let mant = sig24 & 0x007F_FFFF;
                let val = f32::from_bits(sign | ((exp & 0xFF) << 23) | mant);
                if val.is_finite() {
                    val
                } else {
                    f32::from_bits(0)
                }
            }
        };
        out.push(if sanitize_output {
            sanitize_f32(f_raw)
        } else {
            f_raw
        });
    }
    Ok(out)
}

/// 必要であれば `.wvx` サブブロックを書き出します。
pub fn write_wvx_if_non_empty(out: &mut Vec<u8>, wvx: &[u8]) -> CodecResult<()> {
    if !wvx.is_empty() {
        write_subblock(out, ID_WVX_BITSTREAM, wvx)?;
    }
    Ok(())
}
