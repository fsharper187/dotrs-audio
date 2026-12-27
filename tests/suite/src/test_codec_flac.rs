//! RFC 9639 標準準拠 FLAC 可逆ストリーミングデコーダの網羅テストスイート（前半）です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs_audio::codec::{CodecQuota, FlacMd5, decode_flac_i32, flac_crc8, flac_crc16};

use crate::test_codec_flac_vectors::{
    SubframeSpec, assemble_flac, build_flac_frame, encode_utf8_number, split_stereo_correlated,
};

pub(crate) fn make_lcg_samples(count: usize, bps: u8, seed: u64) -> Vec<i64> {
    let mut s = seed;
    let half = 1i64 << (bps.saturating_sub(1) as u32);
    let mask = ((1u64 << bps) - 1) as i64;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let raw = ((s >> 24) as i64) & mask;
        out.push(raw - half);
    }
    out
}

fn ref_crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            crc = if (crc & 0x80) != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn ref_crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if (crc & 0x8000) != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn check_utf8_roundtrip(encoded: &[u8]) -> Result<u64, String> {
    let first = encoded
        .first()
        .copied()
        .ok_or_else(|| String::from("空入力"))?;
    let (len, mut val) = if (first & 0x80) == 0 {
        (1usize, first as u64)
    } else if (first & 0xE0) == 0xC0 {
        (2, (first & 0x1F) as u64)
    } else if (first & 0xF0) == 0xE0 {
        (3, (first & 0x0F) as u64)
    } else if (first & 0xF8) == 0xF0 {
        (4, (first & 0x07) as u64)
    } else if (first & 0xFC) == 0xF8 {
        (5, (first & 0x03) as u64)
    } else if (first & 0xFE) == 0xFC {
        (6, (first & 0x01) as u64)
    } else if first == 0xFE {
        (7, 0)
    } else {
        return Err(String::from("不正先頭バイト"));
    };
    if encoded.len() != len {
        return Err(String::from("UTF-8 長不一致"));
    }
    for &c in encoded.get(1..).unwrap_or(&[]) {
        val = (val << 6) | ((c & 0x3F) as u64);
    }
    Ok(val)
}

pub fn test_flac_crc_md5_utf8_and_rfc9639_vector() -> Result<(), String> {
    for b in 0u8..=255u8 {
        if flac_crc8(&[b]) != ref_crc8(&[b]) || flac_crc16(&[b]) != ref_crc16(&[b]) {
            return Err(format!("CRC テーブル不一致: byte=0x{b:02X}"));
        }
    }
    let sample_hdr = [0xFFu8, 0xF8, 0x69, 0x08, 0x00, 0x0F];
    if flac_crc8(&sample_hdr) != ref_crc8(&sample_hdr) {
        return Err(String::from("FLAC CRC-8 計算不一致"));
    }

    // RFC 1321 MD5 公式テストベクタ
    let md5_cases: [(&[u8], [u8; 16]); 4] = [
        (
            b"",
            [
                0xD4, 0x1D, 0x8C, 0xD9, 0x8F, 0x00, 0xB2, 0x04, 0xE9, 0x80, 0x09, 0x98, 0xEC, 0xF8,
                0x42, 0x7E,
            ],
        ),
        (
            b"abc",
            [
                0x90, 0x01, 0x50, 0x98, 0x3C, 0xD2, 0x4F, 0xB0, 0xD6, 0x96, 0x3F, 0x7D, 0x28, 0xE1,
                0x7F, 0x72,
            ],
        ),
        (
            b"message digest",
            [
                0xF9, 0x6B, 0x69, 0x7D, 0x7C, 0xB7, 0x93, 0x8D, 0x52, 0x5A, 0x2F, 0x31, 0xAA, 0xF1,
                0x61, 0xD0,
            ],
        ),
        (
            b"abcdefghijklmnopqrstuvwxyz",
            [
                0xC3, 0xFC, 0xD3, 0xD7, 0x61, 0x92, 0xE4, 0x00, 0x7D, 0xFB, 0x49, 0x6C, 0xCA, 0x67,
                0xE1, 0x3B,
            ],
        ),
    ];
    for (msg, expected) in md5_cases {
        if FlacMd5::hash(msg) != expected {
            return Err(String::from("RFC 1321 MD5 テストベクタ不一致"));
        }
    }

    // 12-bit / 20-bit サンプルの符号拡張 LE MD5 直列化確認
    let mut m12 = FlacMd5::new();
    m12.update_samples_i32(&[-1, 2047, -2048], 12);
    let mut m12_ref = FlacMd5::new();
    m12_ref.update(&(-1i16).to_le_bytes());
    m12_ref.update(&2047i16.to_le_bytes());
    m12_ref.update(&(-2048i16).to_le_bytes());
    if m12.finalize() != m12_ref.finalize() {
        return Err(String::from("12-bit MD5 符号拡張直列化不一致"));
    }

    let mut m20 = FlacMd5::new();
    m20.update_samples_i32(&[-1, 524_287, -524_288], 20);
    let mut m20_ref = FlacMd5::new();
    let [a0, a1, a2, _] = (-1i32).to_le_bytes();
    let [b0, b1, b2, _] = 524_287i32.to_le_bytes();
    let [c0, c1, c2, _] = (-524_288i32).to_le_bytes();
    m20_ref.update(&[a0, a1, a2, b0, b1, b2, c0, c1, c2]);
    if m20.finalize() != m20_ref.finalize() {
        return Err(String::from("20-bit MD5 符号拡張直列化不一致"));
    }

    for &v in &[
        0u64,
        127,
        128,
        2047,
        2048,
        65_535,
        1_048_576,
        36_000_000_000,
    ] {
        let enc = encode_utf8_number(v);
        if check_utf8_roundtrip(&enc)? != v {
            return Err(format!("UTF-8 番号復号不一致: exp={v}"));
        }
    }

    // 固定バイト列リテラルの RFC 9639 最小バイナリストリーム（1ch 16-bit 44.1kHz 16サンプル 無音 + MD5）
    const RAW_MIN_FLAC: &[u8] = &[
        0x66, 0x4C, 0x61, 0x43, 0x80, 0x00, 0x00, 0x22, 0x00, 0x10, 0x00, 0x10, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x0A, 0xC4, 0x40, 0xF0, 0x00, 0x00, 0x00, 0x10, 0x70, 0xBC, 0x8F, 0x4B,
        0x72, 0xA8, 0x69, 0x21, 0x46, 0x8B, 0xF8, 0xE8, 0x44, 0x1D, 0xCE, 0x51, 0xFF, 0xF8, 0x69,
        0x08, 0x00, 0x0F, 0x30, 0x00, 0x00, 0x00, 0x46, 0x80,
    ];
    let (raw_info, raw_decoded) = decode_flac_i32(RAW_MIN_FLAC, &CodecQuota::new())
        .map_err(|e| format!("固定バイト列 FLAC 復号失敗: {}", e.message()))?;
    if raw_info.sample_rate != 44_100
        || raw_info.total_samples != 16
        || raw_decoded != vec![0i32; 16]
    {
        return Err(String::from("固定バイト列 FLAC 復号結果が一致しません"));
    }

    // 最小有効 FLAC（CONSTANT 0 + MD5）完全一致復号
    let expected_pcm = vec![0i32; 16];
    let frame = build_flac_frame(
        false,
        16,
        44_100,
        0,
        16,
        0,
        &[SubframeSpec::Constant { val: 0, wasted: 0 }],
    );
    let flac = assemble_flac(
        44_100,
        1,
        16,
        16,
        16,
        16,
        Some(&expected_pcm),
        &[],
        &[frame],
    );
    let (info, decoded) = decode_flac_i32(&flac, &CodecQuota::new())
        .map_err(|e| format!("最小 FLAC 復号失敗: {}", e.message()))?;
    if info.sample_rate != 44_100 || info.total_samples != 16 || decoded != expected_pcm {
        return Err(String::from("最小 FLAC 復号結果が一致しません"));
    }
    Ok(())
}

pub fn test_flac_all_subframe_predictors_lossless() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. CONSTANT (正・負)
    for val in [-12_345i64, 0, 32_767] {
        let pcm = vec![val as i32; 32];
        let f = build_flac_frame(
            false,
            32,
            48_000,
            0,
            16,
            0,
            &[SubframeSpec::Constant { val, wasted: 0 }],
        );
        let flac = assemble_flac(48_000, 1, 16, 32, 32, 32, Some(&pcm), &[], &[f]);
        let (_, dec) = decode_flac_i32(&flac, &quota)
            .map_err(|e| format!("CONSTANT({val}) 失敗: {}", e.message()))?;
        if dec != pcm {
            return Err(format!("CONSTANT({val}) 不一致"));
        }
    }

    // 2. VERBATIM
    let verb_samples = make_lcg_samples(32, 16, 0x101);
    let verb_i32: Vec<i32> = verb_samples.iter().map(|&v| v as i32).collect();
    let f_verb = build_flac_frame(
        false,
        32,
        48_000,
        0,
        16,
        0,
        &[SubframeSpec::Verbatim {
            samples: &verb_samples,
            wasted: 0,
        }],
    );
    let flac_verb = assemble_flac(48_000, 1, 16, 32, 32, 32, Some(&verb_i32), &[], &[f_verb]);
    let (_, dec_verb) = decode_flac_i32(&flac_verb, &quota)
        .map_err(|e| format!("VERBATIM 失敗: {}", e.message()))?;
    if dec_verb != verb_i32 {
        return Err(String::from("VERBATIM 完全一致失敗"));
    }

    // 3. FIXED Order 0..=4
    for order in 0..=4usize {
        let samples: Vec<i64> = (0..64i64)
            .map(|i| ((i * 17) - 500) + ((i & 3) * 11))
            .collect();
        let pcm: Vec<i32> = samples.iter().map(|&v| v as i32).collect();
        let f = build_flac_frame(
            false,
            64,
            44_100,
            0,
            16,
            0,
            &[SubframeSpec::Fixed {
                order,
                samples: &samples,
                rice2: false,
                partition_order: 2,
                wasted: 0,
                escape_raw_bps: None,
            }],
        );
        let flac = assemble_flac(44_100, 1, 16, 64, 64, 64, Some(&pcm), &[], &[f]);
        let (_, dec) = decode_flac_i32(&flac, &quota)
            .map_err(|e| format!("FIXED({order}) 失敗: {}", e.message()))?;
        if dec != pcm {
            return Err(format!("FIXED({order}) 完全一致失敗"));
        }
    }

    // 4. LPC Order 1, 2, 4, 8, 12, 20, 32（多様な qlp_prec / qlp_shift >= 0）
    for (order, qlp_prec, qlp_shift) in [
        (1usize, 1u32, 0u32),
        (2, 7, 4),
        (4, 10, 8),
        (8, 11, 9),
        (12, 12, 10),
        (20, 14, 11),
        (32, 15, 12),
    ] {
        let coeffs: Vec<i32> = if qlp_prec == 1 {
            vec![-1i32; order]
        } else {
            (0..order)
                .map(|j| if j % 2 == 0 { 16 } else { -8 })
                .collect()
        };
        let samples = make_lcg_samples(64, 16, 0xCAFE_0000 + (order as u64));
        let pcm: Vec<i32> = samples.iter().map(|&v| v as i32).collect();
        let f = build_flac_frame(
            false,
            64,
            48_000,
            0,
            16,
            0,
            &[SubframeSpec::Lpc {
                order,
                qlp_prec,
                qlp_shift,
                coeffs: &coeffs,
                samples: &samples,
                rice2: order >= 12,
                partition_order: 1,
                wasted: 0,
            }],
        );
        let flac = assemble_flac(48_000, 1, 16, 64, 64, 64, Some(&pcm), &[], &[f]);
        let (_, dec) = decode_flac_i32(&flac, &quota)
            .map_err(|e| format!("LPC({order}) 失敗: {}", e.message()))?;
        if dec != pcm {
            return Err(format!("LPC({order}) 完全一致失敗"));
        }
    }
    Ok(())
}

pub fn test_flac_bit_depths_stereo_33bit_rice_and_8ch() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. 全ビット深度 8/12/16/20/24/32-bit
    for bps in [8u8, 12, 16, 20, 24, 32] {
        let samples = make_lcg_samples(32, bps, 0xBEEF + (bps as u64));
        let pcm: Vec<i32> = samples.iter().map(|&v| v as i32).collect();
        let f = build_flac_frame(
            false,
            32,
            48_000,
            0,
            bps,
            0,
            &[SubframeSpec::Verbatim {
                samples: &samples,
                wasted: 0,
            }],
        );
        let flac = assemble_flac(48_000, 1, bps, 32, 32, 32, Some(&pcm), &[], &[f]);
        let (_, dec) = decode_flac_i32(&flac, &quota)
            .map_err(|e| format!("{bps}-bit 復号失敗: {}", e.message()))?;
        if dec != pcm {
            return Err(format!("{bps}-bit 可逆一致失敗"));
        }
    }

    // 2. 32-bit フルスケール × LeftSide / SideRight / MidSide（33-bit Side サブフレーム）
    let mut left = Vec::with_capacity(32);
    let mut right = Vec::with_capacity(32);
    let mut interleaved_32 = Vec::with_capacity(64);
    for i in 0..32i64 {
        let lv = if i % 2 == 0 {
            i32::MAX as i64
        } else {
            i32::MIN as i64
        };
        let rv = if i % 2 == 0 {
            i32::MIN as i64
        } else {
            i32::MAX as i64
        };
        left.push(lv);
        right.push(rv);
        interleaved_32.push(lv as i32);
        interleaved_32.push(rv as i32);
    }
    for mode in [0b1000u8, 0b1001, 0b1010] {
        let (c0, c1) = split_stereo_correlated(&left, &right, mode);
        let f = build_flac_frame(
            false,
            32,
            48_000,
            mode,
            32,
            0,
            &[
                SubframeSpec::Verbatim {
                    samples: &c0,
                    wasted: 0,
                },
                SubframeSpec::Verbatim {
                    samples: &c1,
                    wasted: 0,
                },
            ],
        );
        let flac = assemble_flac(48_000, 2, 32, 32, 32, 32, Some(&interleaved_32), &[], &[f]);
        let (_, dec) = decode_flac_i32(&flac, &quota)
            .map_err(|e| format!("32-bit ステレオ相関(0x{mode:X}) 失敗: {}", e.message()))?;
        if dec != interleaved_32 {
            return Err(format!("32-bit ステレオ相関(0x{mode:X}) 不一致"));
        }
    }

    // 32-bit × MidSide 33-bit Side + LPC 積和（i128 経路検証）
    let mut l_lpc32 = Vec::with_capacity(32);
    let mut r_lpc32 = Vec::with_capacity(32);
    let mut inter_lpc32 = Vec::with_capacity(64);
    for i in 0..32i64 {
        let lv = 0x3FFF_0000i64 + i * 1_000;
        let rv = -0x3FFF_0000i64 - i * 1_000;
        l_lpc32.push(lv);
        r_lpc32.push(rv);
        inter_lpc32.push(lv as i32);
        inter_lpc32.push(rv as i32);
    }
    let (m_lpc32, s_lpc32) = split_stereo_correlated(&l_lpc32, &r_lpc32, 0b1010);
    let coeffs32 = [1i32, 0];
    let f_lpc32 = build_flac_frame(
        false,
        32,
        48_000,
        0b1010,
        32,
        0,
        &[
            SubframeSpec::Lpc {
                order: 2,
                qlp_prec: 15,
                qlp_shift: 1,
                coeffs: &coeffs32,
                samples: &m_lpc32,
                rice2: true,
                partition_order: 0,
                wasted: 0,
            },
            SubframeSpec::Lpc {
                order: 2,
                qlp_prec: 15,
                qlp_shift: 1,
                coeffs: &coeffs32,
                samples: &s_lpc32,
                rice2: true,
                partition_order: 0,
                wasted: 0,
            },
        ],
    );
    let flac_lpc32 = assemble_flac(
        48_000,
        2,
        32,
        32,
        32,
        32,
        Some(&inter_lpc32),
        &[],
        &[f_lpc32],
    );
    let (_, dec_lpc32) = decode_flac_i32(&flac_lpc32, &quota)
        .map_err(|e| format!("32-bit MidSide LPC 失敗: {}", e.message()))?;
    if dec_lpc32 != inter_lpc32 {
        return Err(String::from("32-bit MidSide LPC 不一致"));
    }

    // 3. Wasted Bits + Rice / Rice2 エスケープ
    for wasted in [1u32, 4, 8] {
        let samples: Vec<i64> = (0..32i64).map(|i| (i - 16) << wasted).collect();
        let pcm: Vec<i32> = samples.iter().map(|&v| v as i32).collect();
        let f = build_flac_frame(
            false,
            32,
            44_100,
            0,
            16,
            0,
            &[SubframeSpec::Fixed {
                order: 1,
                samples: &samples,
                rice2: wasted == 8,
                partition_order: 0,
                wasted,
                escape_raw_bps: None,
            }],
        );
        let flac = assemble_flac(44_100, 1, 16, 32, 32, 32, Some(&pcm), &[], &[f]);
        let (_, dec) = decode_flac_i32(&flac, &quota)
            .map_err(|e| format!("wasted={wasted} 失敗: {}", e.message()))?;
        if dec != pcm {
            return Err(format!("wasted={wasted} 不一致"));
        }
    }
    for (rice2, raw_bps, val) in [(false, 0u32, 50i64), (false, 8, 50), (true, 8, -70)] {
        let samples: Vec<i64> = if raw_bps == 0 {
            vec![val; 32]
        } else {
            (0..32i64).map(|i| val + (i % 7) - 3).collect()
        };
        let pcm: Vec<i32> = samples.iter().map(|&v| v as i32).collect();
        let f = build_flac_frame(
            false,
            32,
            44_100,
            0,
            16,
            0,
            &[SubframeSpec::Fixed {
                order: 1,
                samples: &samples,
                rice2,
                partition_order: 1,
                wasted: 0,
                escape_raw_bps: Some(raw_bps),
            }],
        );
        let flac = assemble_flac(44_100, 1, 16, 32, 32, 32, Some(&pcm), &[], &[f]);
        let (_, dec) = decode_flac_i32(&flac, &quota).map_err(|e| {
            format!(
                "Rice escape(rice2={rice2}, raw={raw_bps}) 失敗: {}",
                e.message()
            )
        })?;
        if dec != pcm {
            return Err(format!("Rice escape(rice2={rice2}, raw={raw_bps}) 不一致"));
        }
    }

    // 4. 8ch マルチチャンネル + 可変ブロック長 (blocking_strategy = 1)
    let ch8_data: Vec<Vec<i64>> = (0..8u64)
        .map(|c| make_lcg_samples(16, 16, 0x800 + c))
        .collect();
    let specs: Vec<SubframeSpec<'_>> = ch8_data
        .iter()
        .map(|c_vec| SubframeSpec::Verbatim {
            samples: c_vec,
            wasted: 0,
        })
        .collect();
    let mut expected_8ch = Vec::with_capacity(128);
    for f_idx in 0..16usize {
        for c_vec in &ch8_data {
            expected_8ch.push(c_vec.get(f_idx).copied().unwrap_or(0) as i32);
        }
    }
    let f8_0 = build_flac_frame(true, 16, 48_000, 7, 16, 0, &specs);
    let f8_1 = build_flac_frame(true, 16, 48_000, 7, 16, 16, &specs);
    let mut total_8ch = expected_8ch.clone();
    total_8ch.extend_from_slice(&expected_8ch);
    let flac_8ch = assemble_flac(
        48_000,
        8,
        16,
        16,
        16,
        32,
        Some(&total_8ch),
        &[],
        &[f8_0, f8_1],
    );
    let (_, dec_8ch) = decode_flac_i32(&flac_8ch, &quota)
        .map_err(|e| format!("8ch 可変ブロック長復号失敗: {}", e.message()))?;
    if dec_8ch != total_8ch {
        return Err(String::from("8ch 可変ブロック長不一致"));
    }
    Ok(())
}
