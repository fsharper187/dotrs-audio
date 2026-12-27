/// ITU-T G.711 A-law（8-bit、`0x0006`）を純粋ビット演算で 16-bit 相当線形 PCM へ復号します。
pub const fn alaw_decode_i16(code: u8) -> i16 {
    let a = code ^ 0x55;
    let sign = a & 0x80;
    let seg = (a >> 4) & 0x07;
    let mant = (a & 0x0F) as i32;
    let magnitude = match seg {
        0 => (mant << 4) + 8,
        1 => (mant << 4) + 0x108,
        _ => ((mant << 4) + 0x108) << (seg - 1),
    };
    if sign != 0 {
        magnitude as i16
    } else {
        (-magnitude) as i16
    }
}

/// 16-bit 線形 PCM を ITU-T G.711 A-law（8-bit、`0x0006`）へ純粋ビット演算で符号化します。
/// 全 256 コードで `alaw_encode_i16(alaw_decode_i16(b)) == b` を満たします。
pub const fn alaw_encode_i16(sample: i16) -> u8 {
    let (sign, mag) = if sample >= 0 {
        (0x80u8, sample as u16)
    } else {
        (0x00u8, (!sample) as u16)
    };
    let (seg, mant) = if mag < 0x0100 {
        (0u8, ((mag >> 4) & 0x0F) as u8)
    } else if mag < 0x0200 {
        (1u8, ((mag >> 4) & 0x0F) as u8)
    } else if mag < 0x0400 {
        (2u8, ((mag >> 5) & 0x0F) as u8)
    } else if mag < 0x0800 {
        (3u8, ((mag >> 6) & 0x0F) as u8)
    } else if mag < 0x1000 {
        (4u8, ((mag >> 7) & 0x0F) as u8)
    } else if mag < 0x2000 {
        (5u8, ((mag >> 8) & 0x0F) as u8)
    } else if mag < 0x4000 {
        (6u8, ((mag >> 9) & 0x0F) as u8)
    } else {
        (7u8, ((mag >> 10) & 0x0F) as u8)
    };
    (sign | (seg << 4) | mant) ^ 0x55
}

/// ITU-T G.711 μ-law（8-bit、`0x0007`）を純粋ビット演算で 16-bit 相当線形 PCM へ復号します。
pub const fn mulaw_decode_i16(code: u8) -> i16 {
    let u = !code;
    let sign = u & 0x80;
    let seg = (u >> 4) & 0x07;
    let mant = (u & 0x0F) as i32;
    let biased = ((mant << 3) + 0x84) << seg;
    let magnitude = biased - 0x84;
    if sign != 0 {
        (-magnitude) as i16
    } else {
        magnitude as i16
    }
}

/// 16-bit 線形 PCM を ITU-T G.711 μ-law（8-bit、`0x0007`）へ純粋ビット演算で符号化します。
/// 負のゼロ `0x7F -> 0xFF` 正規化を除く全 255 コードで恒等往復が成立します。
pub const fn mulaw_encode_i16(sample: i16) -> u8 {
    const MULAW_BIAS: u16 = 0x84;
    const MULAW_CLIP: u16 = 32_635;

    let (sign, raw_mag) = if sample < 0 {
        let neg = (sample as i32).wrapping_neg();
        let clamped = if neg > (MULAW_CLIP as i32) {
            MULAW_CLIP
        } else {
            neg as u16
        };
        (0x80u8, clamped)
    } else {
        let pos = sample as u16;
        let clamped = if pos > MULAW_CLIP { MULAW_CLIP } else { pos };
        (0x00u8, clamped)
    };

    let biased = raw_mag + MULAW_BIAS;
    let (seg, mant) = if biased < 0x0100 {
        (0u8, ((biased >> 3) & 0x0F) as u8)
    } else if biased < 0x0200 {
        (1u8, ((biased >> 4) & 0x0F) as u8)
    } else if biased < 0x0400 {
        (2u8, ((biased >> 5) & 0x0F) as u8)
    } else if biased < 0x0800 {
        (3u8, ((biased >> 6) & 0x0F) as u8)
    } else if biased < 0x1000 {
        (4u8, ((biased >> 7) & 0x0F) as u8)
    } else if biased < 0x2000 {
        (5u8, ((biased >> 8) & 0x0F) as u8)
    } else if biased < 0x4000 {
        (6u8, ((biased >> 9) & 0x0F) as u8)
    } else {
        (7u8, ((biased >> 10) & 0x0F) as u8)
    };
    !(sign | (seg << 4) | mant)
}
