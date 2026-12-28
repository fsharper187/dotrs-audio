//! ALAC コア検証テスト（Magic Cookie・16/20/24/32-bit × 1〜8ch 完全可逆・DSE/FIL・異常系）です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Math;
use dotrs_audio::codec::{
    ALAC_SPECIFIC_CONFIG_BYTES, AlacBitWriter, AlacChannelLayoutTag, AlacConfig, AlacEncodeOptions,
    AlacPacketDecoder, AlacPacketEncoder, CodecQuota,
};

fn max_amp_for_bps(bit_depth: u8) -> f64 {
    if bit_depth >= 32 {
        900_000_000.0
    } else {
        ((1u64 << (bit_depth.saturating_sub(2) as u32)) as f64) * 0.85
    }
}

fn gen_signal(frames: usize, channels: usize, bit_depth: u8, mode: u8) -> Vec<i32> {
    let amp = max_amp_for_bps(bit_depth);
    let mut out = Vec::with_capacity(frames.saturating_mul(channels));
    let mut lfsr = 0x5EED_CAFE_1234_5678u64;
    let mask_shift = 32u32.saturating_sub(u32::from(bit_depth));
    for f in 0..frames {
        for c in 0..channels {
            let val = match mode {
                // 正弦波合成（高相関ステレオ含む）
                0 => {
                    let t = f as f64;
                    let phase = (c as f64) * 0.08;
                    let w = 0.65 * Math::sin(t * 0.055 + phase)
                        + 0.25 * Math::sin(t * 0.131 - phase * 0.5)
                        + 0.10 * Math::sin(t * 0.293);
                    Math::round(w * amp) as i32
                }
                // ゼロラン連続区間＋過渡インパルス
                1 => {
                    if f % 37 == 0 && c == 0 {
                        (amp * 0.9) as i32
                    } else if f % 53 == 0 {
                        -((amp * 0.7) as i32)
                    } else {
                        0
                    }
                }
                // 定数 DC
                2 => ((c as i32).wrapping_add(1)).wrapping_mul(1234),
                // 無相関ホワイトノイズ（escape 自動退避経路）
                _ => {
                    lfsr ^= lfsr << 13;
                    lfsr ^= lfsr >> 7;
                    lfsr ^= lfsr << 17;
                    let raw = (lfsr >> 32) as i32;
                    raw >> mask_shift
                }
            };
            out.push(val);
        }
    }
    out
}

/// Magic Cookie 全 3 形式（生 24B / +chan 48B / alac FullBox / 旧 frma+alac+chan）と異常値拒否検証です。
pub fn test_alac_magic_cookies_and_rejections() -> Result<(), String> {
    let quota = CodecQuota::new();
    let cfg = AlacConfig::new(48_000, 6, 24)
        .with_frame_length(4_096)
        .with_max_frame_bytes(12_345)
        .with_avg_bit_rate(1_400_000)
        .with_channel_layout_tag(Some(AlacChannelLayoutTag::MPEG_5_1_D));

    // 1. 生 24 バイト
    let raw24 = cfg.encode_specific_config();
    if raw24.len() != ALAC_SPECIFIC_CONFIG_BYTES {
        return Err(String::from(
            "ALACSpecificConfig 長が 24 バイトではありません",
        ));
    }
    let p1 = AlacConfig::parse_magic_cookie(&raw24, &quota)
        .map_err(|e| format!("生 24B 解析失敗: {}", e.message()))?;
    if p1.frame_length != 4_096
        || p1.bit_depth != 24
        || p1.num_channels != 6
        || p1.sample_rate != 48_000
        || p1.max_frame_bytes != 12_345
        || p1.avg_bit_rate != 1_400_000
    {
        return Err(String::from("生 24B 解析値が一致しません"));
    }

    // 2. 48 バイト (+ chan)
    let kuki48 = cfg.encode_caf_kuki(true);
    if kuki48.len() != 48 {
        return Err(String::from("chan 付き kuki 長が 48 バイトではありません"));
    }
    let p2 = AlacConfig::parse_magic_cookie(&kuki48, &quota)
        .map_err(|e| format!("48B 解析失敗: {}", e.message()))?;
    if p2.channel_layout_tag != Some(AlacChannelLayoutTag::MPEG_5_1_D) {
        return Err(String::from("chan レイアウトタグ解析不一致"));
    }

    // 3. 12B alac FullBox + 24B config
    let fullbox = cfg.encode_mp4_alac_box();
    let p3 = AlacConfig::parse_magic_cookie(&fullbox, &quota)
        .map_err(|e| format!("alac FullBox 解析失敗: {}", e.message()))?;
    if p3.sample_rate != 48_000 || p3.num_channels != 6 || p3.bit_depth != 24 {
        return Err(String::from("alac FullBox 解析不一致"));
    }

    // 4. 旧 QuickTime frma + alac FullBox + chan Atom
    let mut legacy = Vec::new();
    legacy.extend_from_slice(&12u32.to_be_bytes());
    legacy.extend_from_slice(b"frma");
    legacy.extend_from_slice(b"alac");
    legacy.extend_from_slice(&fullbox);
    legacy.extend_from_slice(&AlacConfig::encode_channel_layout_info(
        AlacChannelLayoutTag::MPEG_5_1_D,
    ));
    let p4 = AlacConfig::parse_magic_cookie(&legacy, &quota)
        .map_err(|e| format!("旧 frma+alac 解析失敗: {}", e.message()))?;
    if p4.bit_depth != 24 || p4.channel_layout_tag != Some(AlacChannelLayoutTag::MPEG_5_1_D) {
        return Err(String::from("旧 frma+alac 解析不一致"));
    }

    // 異常 Magic Cookie 拒否
    let bad_ver = {
        let mut b = raw24;
        if let Some(d) = b.get_mut(4) {
            *d = 1;
        }
        b
    };
    let bad_bps = {
        let mut b = raw24;
        if let Some(d) = b.get_mut(5) {
            *d = 12;
        }
        b
    };
    let bad_kb = {
        let mut b = raw24;
        if let Some(d) = b.get_mut(8) {
            *d = 32;
        }
        b
    };
    let bad_ch0 = {
        let mut b = raw24;
        if let Some(d) = b.get_mut(9) {
            *d = 0;
        }
        b
    };
    let bad_ch9 = {
        let mut b = raw24;
        if let Some(d) = b.get_mut(9) {
            *d = 9;
        }
        b
    };
    let bad_sr0 = {
        let mut b = raw24;
        if let Some(d) = b.get_mut(20..24) {
            d.copy_from_slice(&0u32.to_be_bytes());
        }
        b
    };
    for (label, data) in [
        ("ver=1", &bad_ver),
        ("bps=12", &bad_bps),
        ("kb=32", &bad_kb),
        ("ch=0", &bad_ch0),
        ("ch=9", &bad_ch9),
        ("sr=0", &bad_sr0),
    ] {
        if AlacConfig::parse_magic_cookie(data, &quota).is_ok() {
            return Err(format!(
                "不正 Magic Cookie ({label}) が拒否されませんでした"
            ));
        }
    }
    let tight_quota = CodecQuota::new().with_max_sample_rate(32_000);
    if AlacConfig::parse_magic_cookie(&raw24, &tight_quota).is_ok() {
        return Err(String::from("クォータ超過サンプルレートが拒否されません"));
    }
    Ok(())
}

/// 16/20/24/32-bit × 1〜8ch × 4種波形・端数フレーム・0-bit 差完全可逆検証です。
pub fn test_alac_all_depths_channels_and_escape_lossless() -> Result<(), String> {
    let quota = CodecQuota::new();
    let opts = AlacEncodeOptions::new().with_frame_length(128);
    let mut pkt = Vec::new();

    for bps in [16u8, 20, 24, 32] {
        for ch in 1u8..=8 {
            let cfg = AlacConfig::new(48_000, ch, bps).with_frame_length(128);
            let mut enc = AlacPacketEncoder::create(cfg, &opts)
                .map_err(|e| format!("enc create ({bps}b/{ch}ch): {}", e.message()))?;
            let mut dec = AlacPacketDecoder::create(cfg, &quota)
                .map_err(|e| format!("dec create ({bps}b/{ch}ch): {}", e.message()))?;

            // 通常フレーム (128) + 端数フレーム (1, 17, 127)
            for (mode, frames) in [
                (0u8, 128usize),
                (1, 128),
                (2, 127),
                (3, 64),
                (0, 1),
                (3, 17),
            ] {
                let pcm = gen_signal(frames, ch as usize, bps, mode);
                enc.encode_packet_i32(&pcm, &mut pkt).map_err(|e| {
                    format!("enc ({bps}b/{ch}ch/m{mode}/f{frames}): {}", e.message())
                })?;
                let mut out = vec![0i32; pcm.len()];
                let got = dec.decode_packet_i32(&pkt, &mut out).map_err(|e| {
                    format!("dec ({bps}b/{ch}ch/m{mode}/f{frames}): {}", e.message())
                })?;
                if got != frames || out != pcm {
                    return Err(format!(
                        "ALAC 可逆不一致 ({bps}b/{ch}ch/m{mode}/f{frames}): got={got}"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// `ID_DSE` / `ID_FIL` スキップ復号および破損ビットストリーム非パニック拒否検証です。
pub fn test_alac_dse_fil_and_corrupt_packets() -> Result<(), String> {
    let quota = CodecQuota::new();
    let cfg = AlacConfig::new(48_000, 1, 16).with_frame_length(8);
    let mut dec = AlacPacketDecoder::create(cfg, &quota)
        .map_err(|e| format!("dec create: {}", e.message()))?;

    // ID_FIL + ID_DSE + escape ID_SCE + ID_END を含む合法パケット
    let mut bw = AlacBitWriter::new();
    bw.write_bits(6, 3); // ID_FIL
    bw.write_bits(2, 4); // count = 2
    bw.write_bits(0xAA, 8);
    bw.write_bits(0x55, 8);
    bw.write_bits(4, 3); // ID_DSE
    bw.write_bits(0, 4); // instance
    bw.write_bit(1); // byte_align
    bw.write_bits(2, 8); // count = 2
    bw.align_to_byte_zero();
    bw.write_bits(0x11, 8);
    bw.write_bits(0x22, 8);
    bw.write_bits(0, 3); // ID_SCE
    bw.write_bits(0, 4); // instance
    bw.write_bits(0, 12); // unused = 0
    bw.write_bit(1); // has_size = 1
    bw.write_bits(0, 2); // bytes_shifted = 0
    bw.write_bit(1); // escape = 1
    bw.write_bits(4, 32); // 4 samples
    let expected = [100i32, -200, 300, -400];
    for &s in &expected {
        bw.write_signed_bits(s, 16);
    }
    bw.write_bits(7, 3); // ID_END
    let pkt = bw.into_bytes();

    let mut out = [0i32; 4];
    let got = dec
        .decode_packet_i32(&pkt, &mut out)
        .map_err(|e| format!("DSE/FIL パケット復号失敗: {}", e.message()))?;
    if got != 4 || out != expected {
        return Err(String::from("DSE/FIL パケット復号結果不一致"));
    }

    // 破損 1: unused_header != 0
    let mut bad1 = AlacBitWriter::new();
    bad1.write_bits(0, 3);
    bad1.write_bits(0, 4);
    bad1.write_bits(1, 12);
    bad1.write_bits(0, 4);
    bad1.write_bits(7, 3);
    if dec.decode_packet_i32(&bad1.into_bytes(), &mut out).is_ok() {
        return Err(String::from("unused_header != 0 が拒否されません"));
    }

    // 破損 2: bytes_shifted = 3
    let mut bad2 = AlacBitWriter::new();
    bad2.write_bits(0, 3);
    bad2.write_bits(0, 4);
    bad2.write_bits(0, 12);
    bad2.write_bit(0);
    bad2.write_bits(3, 2);
    bad2.write_bit(0);
    bad2.write_bits(7, 3);
    if dec.decode_packet_i32(&bad2.into_bytes(), &mut out).is_ok() {
        return Err(String::from("bytes_shifted = 3 が拒否されません"));
    }

    // 破損 3: 切り詰めパケット
    if dec.decode_packet_i32(&[0x00, 0x01], &mut out).is_ok() {
        return Err(String::from("切り詰めパケットが拒否されません"));
    }

    // 破損 4: チャンネル数不一致 (ID_END のみ)
    let mut bad4 = AlacBitWriter::new();
    bad4.write_bits(7, 3);
    if dec.decode_packet_i32(&bad4.into_bytes(), &mut out).is_ok() {
        return Err(String::from("チャンネル数不一致パケットが拒否されません"));
    }
    Ok(())
}
