use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::quota::CodecQuota;

const IEEE80_BIAS: i32 = 16_383;
const IEEE64_BIAS: i32 = 1_023;

/// `u32` サンプルレートを 80-bit IEEE 754（Apple SANE BE 10 バイト）へ純粋整数演算で変換します。
pub const fn encode_ieee80_u32(rate: u32) -> [u8; 10] {
    if rate == 0 {
        return [0u8; 10];
    }
    let v = rate as u64;
    let lz = v.leading_zeros();
    let exp = (IEEE80_BIAS + (63 - (lz as i32))) as u16;
    let mant = v << lz;
    let [e0, e1] = exp.to_be_bytes();
    let [m0, m1, m2, m3, m4, m5, m6, m7] = mant.to_be_bytes();
    [e0, e1, m0, m1, m2, m3, m4, m5, m6, m7]
}

/// `f64` 値を 80-bit IEEE 754（Apple SANE BE 10 バイト）へ純粋整数ビット演算のみで変換します。
pub const fn encode_ieee80_f64(value: f64) -> [u8; 10] {
    let bits = value.to_bits();
    let sign = ((bits >> 63) as u16) << 15;
    let exp64 = ((bits >> 52) & 0x07FF) as u16;
    let frac64 = bits & 0x000F_FFFF_FFFF_FFFF;

    let (exp80, mant) = if exp64 == 0 {
        if frac64 == 0 {
            (0u16, 0u64)
        } else {
            let lz = frac64.leading_zeros();
            let e = (IEEE80_BIAS - IEEE64_BIAS + 1 - 52 + (63 - (lz as i32))) as u16;
            (e, frac64 << lz)
        }
    } else if exp64 == 0x07FF {
        if frac64 == 0 {
            (0x7FFFu16, 1u64 << 63)
        } else {
            (0x7FFFu16, 0xC000_0000_0000_0000u64 | (frac64 << 11))
        }
    } else {
        let e = ((exp64 as i32) - IEEE64_BIAS + IEEE80_BIAS) as u16;
        (e, (1u64 << 63) | (frac64 << 11))
    };

    let se = sign | exp80;
    let [e0, e1] = se.to_be_bytes();
    let [m0, m1, m2, m3, m4, m5, m6, m7] = mant.to_be_bytes();
    [e0, e1, m0, m1, m2, m3, m4, m5, m6, m7]
}

/// 80-bit IEEE 754（Apple SANE BE 10 バイト）を Round-to-Nearest-Even 丸めで `f64` へ復号します。
pub const fn decode_ieee80_f64(bytes: &[u8; 10]) -> f64 {
    let [b0, b1, b2, b3, b4, b5, b6, b7, b8, b9] = *bytes;
    let se = u16::from_be_bytes([b0, b1]);
    let sign64 = ((se as u64) & 0x8000) << 48;
    let exp80 = se & 0x7FFF;
    let mant = u64::from_be_bytes([b2, b3, b4, b5, b6, b7, b8, b9]);

    if exp80 == 0x7FFF {
        let payload = mant & 0x7FFF_FFFF_FFFF_FFFF;
        if payload == 0 {
            return f64::from_bits(sign64 | 0x7FF0_0000_0000_0000);
        }
        let qnan_payload = (payload & 0x3FFF_FFFF_FFFF_FFFF) >> 11;
        return f64::from_bits(sign64 | 0x7FF8_0000_0000_0000 | qnan_payload);
    }

    if mant == 0 {
        return f64::from_bits(sign64);
    }

    let unbiased = if exp80 == 0 {
        1 - IEEE80_BIAS
    } else {
        (exp80 as i32) - IEEE80_BIAS
    };
    let lz = mant.leading_zeros();
    let norm_mant = mant << lz;
    let norm_exp = unbiased - (lz as i32);
    let exp64_i = norm_exp + IEEE64_BIAS;

    if exp64_i >= 0x07FF {
        return f64::from_bits(sign64 | 0x7FF0_0000_0000_0000);
    }

    if exp64_i >= 1 {
        let sig53 = norm_mant >> 11;
        let rem = norm_mant & 0x07FF;
        let round_up = rem > 0x0400 || (rem == 0x0400 && (sig53 & 1) == 1);
        let sig53_r = if round_up { sig53 + 1 } else { sig53 };
        let (exp_out, frac_out) = if sig53_r >= (1u64 << 53) {
            (exp64_i + 1, 0u64)
        } else {
            (exp64_i, sig53_r & 0x000F_FFFF_FFFF_FFFF)
        };
        if exp_out >= 0x07FF {
            return f64::from_bits(sign64 | 0x7FF0_0000_0000_0000);
        }
        return f64::from_bits(sign64 | ((exp_out as u64) << 52) | frac_out);
    }

    let shift = 12 - exp64_i;
    if shift > 64 {
        return f64::from_bits(sign64);
    }
    if shift == 64 {
        let half = 1u64 << 63;
        if norm_mant > half {
            return f64::from_bits(sign64 | 1);
        }
        return f64::from_bits(sign64);
    }

    let sub_sig = norm_mant >> shift;
    let mask = (1u64 << shift) - 1;
    let rem = norm_mant & mask;
    let half = 1u64 << (shift - 1);
    let round_up = rem > half || (rem == half && (sub_sig & 1) == 1);
    let bits = if round_up { sub_sig + 1 } else { sub_sig };
    f64::from_bits(sign64 | bits)
}

/// 80-bit IEEE 754 サンプルレートを検証・最近接偶数丸めして `u32` Hz として返します。
pub const fn decode_ieee80_sample_rate(bytes: &[u8; 10], quota: &CodecQuota) -> CodecResult<u32> {
    let [b0, b1, b2, b3, b4, b5, b6, b7, b8, b9] = *bytes;
    let se = u16::from_be_bytes([b0, b1]);
    let sign = (se >> 15) & 1;
    let exp80 = se & 0x7FFF;
    let mant = u64::from_be_bytes([b2, b3, b4, b5, b6, b7, b8, b9]);

    if exp80 == 0x7FFF {
        return Err(CodecError::new(
            CodecErrorKind::InvalidSampleRate,
            "AIFF サンプルレートが無限大または NaN です",
        ));
    }
    if mant == 0 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidSampleRate,
            "AIFF サンプルレートが 0 です",
        ));
    }
    if sign != 0 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidSampleRate,
            "AIFF サンプルレートが負値です",
        ));
    }

    let unbiased = if exp80 == 0 {
        1 - IEEE80_BIAS
    } else {
        (exp80 as i32) - IEEE80_BIAS
    };
    let lz = mant.leading_zeros();
    let norm_mant = mant << lz;
    let norm_exp = unbiased - (lz as i32);

    if norm_exp >= 32 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidSampleRate,
            "AIFF サンプルレートが u32 上限を超過しています",
        ));
    }
    if norm_exp < -1 {
        return Err(CodecError::new(
            CodecErrorKind::InvalidSampleRate,
            "AIFF サンプルレートが最小値未満です",
        ));
    }

    let rounded = if norm_exp == -1 {
        if norm_mant == (1u64 << 63) {
            0u64
        } else {
            1u64
        }
    } else {
        let shift = 63 - norm_exp;
        let int_part = norm_mant >> shift;
        let mask = (1u64 << shift) - 1;
        let rem = norm_mant & mask;
        let half = 1u64 << (shift - 1);
        let round_up = rem > half || (rem == half && (int_part & 1) == 1);
        if round_up { int_part + 1 } else { int_part }
    };

    if rounded == 0 || rounded > (u32::MAX as u64) {
        return Err(CodecError::new(
            CodecErrorKind::InvalidSampleRate,
            "AIFF サンプルレートが有効範囲外です",
        ));
    }
    let rate = rounded as u32;
    if let Err(err) = quota.validate_sample_rate(rate) {
        return Err(err);
    }
    Ok(rate)
}
