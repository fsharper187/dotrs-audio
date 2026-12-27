use dotrs::System::{Math, MathF};

/// `f32` サンプルの `NaN` / `±Inf` 無音化、`[-1.0, 1.0]` クランプ、`-0.0 -> +0.0` 正規化を行います。
pub const fn sanitize_f32(sample: f32) -> f32 {
    if !sample.is_finite() || sample == 0.0 {
        return f32::from_bits(0);
    }
    if sample > 1.0 {
        1.0
    } else if sample < -1.0 {
        -1.0
    } else {
        sample
    }
}

/// `f64` サンプルの `NaN` / `±Inf` 無音化、`[-1.0, 1.0]` クランプ、`-0.0 -> +0.0` 正規化を行います。
pub const fn sanitize_f64(sample: f64) -> f64 {
    if !sample.is_finite() || sample == 0.0 {
        return f64::from_bits(0);
    }
    if sample > 1.0 {
        1.0
    } else if sample < -1.0 {
        -1.0
    } else {
        sample
    }
}

/// `f32` を決定論的に `i16` へ変換します。
pub const fn f32_to_i16(sample: f32) -> i16 {
    let clean = sanitize_f32(sample);
    if clean >= 1.0 {
        return i16::MAX;
    }
    if clean <= -1.0 {
        return i16::MIN;
    }
    let scaled = MathF::round(clean * 32_768.0f32);
    if scaled >= 32_767.0f32 {
        i16::MAX
    } else if scaled <= -32_768.0f32 {
        i16::MIN
    } else {
        scaled as i16
    }
}

/// `i16` を正規化 `f32` へ変換します。
pub const fn i16_to_f32(sample: i16) -> f32 {
    if sample == 0 {
        f32::from_bits(0)
    } else {
        (sample as f32) * (1.0f32 / 32_768.0f32)
    }
}

/// `i16` を正規化 `f64` へ変換します。
pub const fn i16_to_f64(sample: i16) -> f64 {
    if sample == 0 {
        f64::from_bits(0)
    } else {
        (sample as f64) * (1.0f64 / 32_768.0f64)
    }
}

/// `f64` を決定論的に `i16` へ変換します。
pub const fn f64_to_i16(sample: f64) -> i16 {
    let clean = sanitize_f64(sample);
    if clean >= 1.0 {
        return i16::MAX;
    }
    if clean <= -1.0 {
        return i16::MIN;
    }
    let scaled = Math::round(clean * 32_768.0f64);
    if scaled >= 32_767.0f64 {
        i16::MAX
    } else if scaled <= -32_768.0f64 {
        i16::MIN
    } else {
        scaled as i16
    }
}

/// `f32` を左詰めフルスケール `i32` へ変換します。
pub const fn f32_to_i32(sample: f32) -> i32 {
    let clean = sanitize_f32(sample);
    if clean >= 1.0 {
        return i32::MAX;
    }
    if clean <= -1.0 {
        return i32::MIN;
    }
    let scaled = Math::round((clean as f64) * 2_147_483_648.0f64);
    if scaled >= 2_147_483_647.0f64 {
        i32::MAX
    } else if scaled <= -2_147_483_648.0f64 {
        i32::MIN
    } else {
        scaled as i32
    }
}

/// `f64` を左詰めフルスケール `i32` へ変換します（53-bit 仮数部で 32-bit 整数は誤差ゼロ）。
pub const fn f64_to_i32(sample: f64) -> i32 {
    let clean = sanitize_f64(sample);
    if clean >= 1.0 {
        return i32::MAX;
    }
    if clean <= -1.0 {
        return i32::MIN;
    }
    let scaled = Math::round(clean * 2_147_483_648.0f64);
    if scaled >= 2_147_483_647.0f64 {
        i32::MAX
    } else if scaled <= -2_147_483_648.0f64 {
        i32::MIN
    } else {
        scaled as i32
    }
}

/// 左詰めフルスケール `i32` を正規化 `f32` へ変換します。
pub const fn i32_to_f32(sample: i32) -> f32 {
    if sample == 0 {
        f32::from_bits(0)
    } else {
        ((sample as f64) * (1.0f64 / 2_147_483_648.0f64)) as f32
    }
}

/// 左詰めフルスケール `i32` を正規化 `f64` へ変換します（ロスレス）。
pub const fn i32_to_f64(sample: i32) -> f64 {
    if sample == 0 {
        f64::from_bits(0)
    } else {
        (sample as f64) * (1.0f64 / 2_147_483_648.0f64)
    }
}

/// 左詰めフルスケール `i32` を `i16` へ変換します。
pub const fn i32_to_i16(sample: i32) -> i16 {
    (sample >> 16) as i16
}

/// `i16` を左詰めフルスケール `i32` へ変換します。
pub const fn i16_to_i32(sample: i16) -> i32 {
    (sample as i32) << 16
}

/// 8-bit 符号付き PCM（AIFF / AU 標準、無音 `0`）を左詰め `i32` へ変換します。
pub const fn i8_pcm_to_i32(sample: i8) -> i32 {
    (sample as i32) << 24
}

/// 左詰め `i32` を 8-bit 符号付き PCM（AIFF / AU 標準、無音 `0`）へ変換します。
pub const fn i32_to_i8_pcm(sample: i32) -> i8 {
    (sample >> 24) as i8
}

/// 8-bit 符号付き PCM を正規化 `f32` へ変換します。
pub const fn i8_pcm_to_f32(sample: i8) -> f32 {
    if sample == 0 {
        f32::from_bits(0)
    } else {
        (sample as f32) * (1.0f32 / 128.0f32)
    }
}

/// 8-bit 符号付き PCM を正規化 `f64` へ変換します。
pub const fn i8_pcm_to_f64(sample: i8) -> f64 {
    if sample == 0 {
        f64::from_bits(0)
    } else {
        (sample as f64) * (1.0f64 / 128.0f64)
    }
}

/// 8-bit 符号なしオフセットバイナリ PCM を左詰め `i32` へ変換します。
pub const fn u8_pcm_to_i32(sample: u8) -> i32 {
    ((sample as i32) - 128) << 24
}

/// 左詰め `i32` を 8-bit 符号なしオフセットバイナリ PCM へ変換します。
pub const fn i32_to_u8_pcm(sample: i32) -> u8 {
    let shifted = sample >> 24;
    let biased = shifted + 128;
    if biased < 0 {
        0
    } else if biased > 255 {
        255
    } else {
        biased as u8
    }
}

/// 8-bit 符号なしオフセットバイナリ PCM を `f32` へ変換します。
pub const fn u8_pcm_to_f32(sample: u8) -> f32 {
    let centered = (sample as i32) - 128;
    if centered == 0 {
        f32::from_bits(0)
    } else {
        (centered as f32) * (1.0f32 / 128.0f32)
    }
}

/// 8-bit 符号なしオフセットバイナリ PCM を `f64` へ変換します。
pub const fn u8_pcm_to_f64(sample: u8) -> f64 {
    let centered = (sample as i32) - 128;
    if centered == 0 {
        f64::from_bits(0)
    } else {
        (centered as f64) * (1.0f64 / 128.0f64)
    }
}

/// 3 バイト LE パック 24-bit PCM を左詰め `i32` へ変換します（下位 8 ビットは `0`）。
pub const fn i24_le_to_i32(bytes: [u8; 3]) -> i32 {
    let [b0, b1, b2] = bytes;
    let raw = u32::from_le_bytes([0, b0, b1, b2]);
    raw as i32
}

/// 左詰め `i32` を 3 バイト LE パック 24-bit PCM へ変換します。
pub const fn i32_to_i24_le(sample: i32) -> [u8; 3] {
    let [_, b1, b2, b3] = (sample as u32).to_le_bytes();
    [b1, b2, b3]
}

/// 3 バイト BE パック 24-bit PCM を左詰め `i32` へ変換します（下位 8 ビットは `0`）。
pub const fn i24_be_to_i32(bytes: [u8; 3]) -> i32 {
    let [b0, b1, b2] = bytes;
    u32::from_be_bytes([b0, b1, b2, 0]) as i32
}

/// 左詰め `i32` を 3 バイト BE パック 24-bit PCM へ変換します。
pub const fn i32_to_i24_be(sample: i32) -> [u8; 3] {
    let [b0, b1, b2, _] = (sample as u32).to_be_bytes();
    [b0, b1, b2]
}

/// `valid_bits` 未満の下位未使用ビットをマスクして正規化します（1..=32）。
pub const fn mask_valid_bits_i32(sample: i32, valid_bits: u16) -> i32 {
    if valid_bits == 0 || valid_bits >= 32 {
        return sample;
    }
    let unused = 32u32 - (valid_bits as u32);
    let mask = !((1u32 << unused) - 1);
    ((sample as u32) & mask) as i32
}
