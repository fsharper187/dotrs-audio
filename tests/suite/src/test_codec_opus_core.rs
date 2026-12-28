//! Opus TOC 全 32 構成・Code 0..3・パディング・自己区切り・RangeDecoder 往復検証です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs_audio::codec::{
    CodecErrorKind, OpusBandwidth, OpusFrameDuration, OpusMode, OpusPacketToc, RangeDecoder,
    parse_opus_packet, parse_opus_packet_self_delimiting, split_multistream_packet,
};

use crate::test_codec_opus_builder::{
    TestRangeEncoder, make_code0_packet, make_sd_code0_packet, make_synth_payload, push_opus_len,
};

pub fn test_opus_toc_all_configs_and_framing() -> Result<(), String> {
    // 1. 全 32 config 構成 × stereo 2 × frame_code 4 の往復検証
    for config in 0u8..=31 {
        for stereo in [false, true] {
            for fc in 0u8..=3 {
                let raw = OpusPacketToc::encode(config, stereo, fc)
                    .map_err(|_| String::from("TOC エンコード失敗"))?;
                let toc = OpusPacketToc::from_byte(raw);
                if toc.to_byte() != raw
                    || toc.config != config
                    || toc.stereo != stereo
                    || toc.frame_code != fc
                {
                    return Err(format!("TOC 往復不一致: config={config}"));
                }
                let exp_mode = match config {
                    0..=11 => OpusMode::SilkOnly,
                    12..=15 => OpusMode::Hybrid,
                    _ => OpusMode::CeltOnly,
                };
                if toc.mode != exp_mode {
                    return Err(format!("config={config} の mode 不一致"));
                }
                let exp_bw = match config {
                    0..=3 | 16..=19 => OpusBandwidth::Narrowband,
                    4..=7 => OpusBandwidth::Mediumband,
                    8..=11 | 20..=23 => OpusBandwidth::Wideband,
                    12..=13 | 24..=27 => OpusBandwidth::SuperWideband,
                    _ => OpusBandwidth::Fullband,
                };
                if toc.bandwidth != exp_bw {
                    return Err(format!("config={config} の bandwidth 不一致"));
                }
            }
        }
    }

    // 2. Code 0 (0 バイト DTX 含む)
    let p_dtx = parse_opus_packet(&[0x00]).map_err(|_| String::from("0B DTX Code 0 解析失敗"))?;
    if p_dtx.frame_count() != 1
        || !p_dtx
            .frames()
            .first()
            .map(|f| f.is_empty())
            .unwrap_or(false)
    {
        return Err(String::from("0B DTX Code 0 フレーム結果不一致"));
    }

    // 3. Code 1 (等サイズ 2 フレーム)
    let mut code1 = vec![(9 << 3) | 1];
    code1.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    let p1 = parse_opus_packet(&code1).map_err(|_| String::from("Code 1 解析失敗"))?;
    if p1.frame_count() != 2
        || p1.frames().first().copied() != Some([1, 2, 3, 4].as_slice())
        || p1.frames().get(1).copied() != Some([5, 6, 7, 8].as_slice())
    {
        return Err(String::from("Code 1 フレーム分割不一致"));
    }

    // 4. Code 2 (異サイズ 2 フレーム・2 バイト長符号化含む)
    let mut code2 = vec![(31 << 3) | 2];
    push_opus_len(&mut code2, 260);
    let f0 = make_synth_payload(260, 1);
    let f1 = make_synth_payload(15, 2);
    code2.extend_from_slice(&f0);
    code2.extend_from_slice(&f1);
    let p2 = parse_opus_packet(&code2).map_err(|_| String::from("Code 2 解析失敗"))?;
    if p2.frame_count() != 2
        || p2.frames().first().copied() != Some(f0.as_slice())
        || p2.frames().get(1).copied() != Some(f1.as_slice())
        || !p2.vbr
    {
        return Err(String::from("Code 2 長符号化分割不一致"));
    }

    // 5. Code 3 CBR + 複数バイト 255 パディング (254 + 5 = 259 bytes padding)
    let mut code3_pad = vec![(28 << 3) | 3, 0x40 | 4, 255, 5]; // 4 x 2.5ms = 10ms
    code3_pad.extend_from_slice(&[0xAA; 16]); // 4 frames x 4 bytes
    code3_pad.extend_from_slice(&vec![0x00; 259]);
    let p3 =
        parse_opus_packet(&code3_pad).map_err(|_| String::from("Code 3 パディング解析失敗"))?;
    if p3.frame_count() != 4 || p3.padding_bytes != 259 || p3.vbr {
        return Err(String::from("Code 3 パディング長またはフレーム数不一致"));
    }
    if p3.frames().iter().any(|f| f.len() != 4) {
        return Err(String::from("Code 3 CBR フレーム長不一致"));
    }

    // 6. Code 3 VBR
    let mut code3_vbr = vec![(28 << 3) | 3, 0x80 | 3];
    push_opus_len(&mut code3_vbr, 3);
    push_opus_len(&mut code3_vbr, 5);
    code3_vbr.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    let p3v = parse_opus_packet(&code3_vbr).map_err(|_| String::from("Code 3 VBR 解析失敗"))?;
    if p3v.frame_count() != 3
        || p3v.frames().first().map(|f| f.len()) != Some(3)
        || p3v.frames().get(1).map(|f| f.len()) != Some(5)
        || p3v.frames().get(2).map(|f| f.len()) != Some(2)
    {
        return Err(String::from("Code 3 VBR フレーム長不一致"));
    }

    // 7. 自己区切りマルチストリーム分割（Appendix B）
    let s0 = make_sd_code0_packet(31, true, &[0x11; 12]);
    let s1 = make_sd_code0_packet(31, false, &[0x22; 7]);
    let s2 = make_code0_packet(31, false, &[0x33; 9]);
    let mut ms = Vec::new();
    ms.extend_from_slice(&s0);
    ms.extend_from_slice(&s1);
    ms.extend_from_slice(&s2);
    let sd0 = parse_opus_packet_self_delimiting(&ms)
        .map_err(|_| String::from("自己区切り先頭要素解析失敗"))?;
    if sd0.packet_bytes_consumed != s0.len() {
        return Err(String::from("自己区切り消費バイト長不一致"));
    }
    let split =
        split_multistream_packet(&ms, 3).map_err(|_| String::from("マルチストリーム分割失敗"))?;
    if split.len() != 3
        || split.first().and_then(|p| p.frames().first().copied()) != Some([0x11; 12].as_slice())
        || split.get(1).and_then(|p| p.frames().first().copied()) != Some([0x22; 7].as_slice())
        || split.get(2).and_then(|p| p.frames().first().copied()) != Some([0x33; 9].as_slice())
    {
        return Err(String::from("マルチストリーム要素データ不一致"));
    }

    let _ = OpusFrameDuration::Ms2_5;
    Ok(())
}

pub fn test_opus_packet_invalid_and_boundaries() -> Result<(), String> {
    // 1. 空パケット
    if parse_opus_packet(&[]).is_ok() {
        return Err(String::from("空パケットが拒否されません"));
    }
    // 2. Code 1 奇数ペイロード（R2）
    if parse_opus_packet(&[(9 << 3) | 1, 0x01, 0x02, 0x03]).is_ok() {
        return Err(String::from("Code 1 奇数長が拒否されません"));
    }
    // 3. Code 3 frame_count == 0
    if parse_opus_packet(&[(28 << 3) | 3, 0x00]).is_ok() {
        return Err(String::from("Code 3 frame_count=0 が拒否されません"));
    }
    // 4. Code 3 frame_count == 49（> 48）
    if parse_opus_packet(&[(28 << 3) | 3, 49]).is_ok() {
        return Err(String::from("Code 3 frame_count=49 が拒否されません"));
    }
    // 5. 48 x 2.5ms = 120ms (5760 サンプル) は合法
    let mut ok_120ms = vec![(16 << 3) | 3, 48];
    ok_120ms.extend_from_slice(&[0u8; 48]);
    let p120 = parse_opus_packet(&ok_120ms).map_err(|_| String::from("120ms 境界パケット拒否"))?;
    if p120.total_samples_at_48k() != 5_760 {
        return Err(String::from("120ms 境界の総サンプル数不一致"));
    }
    // 6. 3 x 60ms = 180ms (> 120ms) は Err（R5）
    if parse_opus_packet(&[(3 << 3) | 3, 3, 1, 2, 3]).is_ok() {
        return Err(String::from("180ms パケットが拒否されません"));
    }
    // 6b. 25 x 5ms = 125ms (> 120ms) は Err（R5）
    let mut bad_125ms = vec![(17 << 3) | 3, 25];
    bad_125ms.extend_from_slice(&[0u8; 25]);
    if parse_opus_packet(&bad_125ms).is_ok() {
        return Err(String::from("125ms パケットが拒否されません"));
    }
    // 7. Code 3 パディング超過（RFC 8251 §4）
    if parse_opus_packet(&[(28 << 3) | 3, 0x40 | 1, 20, 0, 1, 2]).is_ok() {
        return Err(String::from("パディング超過パケットが拒否されません"));
    }
    // 8. Code 3 CBR 割り切れず（R6）
    if parse_opus_packet(&[(28 << 3) | 3, 3, 1, 2, 3, 4]).is_ok() {
        return Err(String::from("CBR 端数パケットが拒否されません"));
    }
    // 9. 切り詰め VBR 長
    if parse_opus_packet(&[(28 << 3) | 3, 0x80 | 2, 50, 1, 2, 3]).is_ok() {
        return Err(String::from("切り詰め VBR パケットが拒否されません"));
    }
    // 10. マルチストリーム再生長不一致
    let mut bad_ms = make_sd_code0_packet(31, false, &[1, 2, 3]); // 20ms
    bad_ms.extend_from_slice(&make_code0_packet(30, false, &[4, 5, 6])); // 10ms
    if split_multistream_packet(&bad_ms, 2).err().map(|e| e.kind())
        != Some(CodecErrorKind::CorruptData)
    {
        return Err(String::from("マルチストリーム再生長不一致が拒否されません"));
    }
    Ok(())
}

pub fn test_opus_range_coder_roundtrip_and_bounds() -> Result<(), String> {
    let icdf: [u8; 5] = [200, 140, 80, 30, 0];
    let mut enc = TestRangeEncoder::new();

    // 前方シンボルと後方生ビットの混在書き込み
    enc.encode_bit_logp(1, 1);
    enc.encode_raw_bits(0b10110, 5);
    enc.encode_bit_logp(0, 3);
    enc.encode_uint(123, 300);
    enc.encode_icdf(2, &icdf, 8);
    enc.encode_raw_bits(0x3A5, 10);
    enc.encode_laplace(0, 7_200, 10_000);
    enc.encode_laplace(3, 7_200, 10_000);
    enc.encode_laplace(-2, 7_200, 10_000);
    enc.encode_uint(77, 1_000);
    enc.encode_raw_bits(0b11, 2);

    let bytes = enc.finish(32);
    let mut dec = RangeDecoder::new(&bytes);

    let b0 = dec.decode_bit_logp(1);
    let r0 = dec.decode_raw_bits(5);
    let b1 = dec.decode_bit_logp(3);
    let u0 = dec
        .decode_uint(300)
        .map_err(|_| String::from("decode_uint(300) 失敗"))?;
    let i0 = dec.decode_icdf(&icdf, 8);
    let r1 = dec.decode_raw_bits(10);
    let l0 = dec.decode_laplace(7_200, 10_000);
    let l1 = dec.decode_laplace(7_200, 10_000);
    let l2 = dec.decode_laplace(7_200, 10_000);
    let u1 = dec
        .decode_uint(1_000)
        .map_err(|_| String::from("decode_uint(1000) 失敗"))?;
    let r2 = dec.decode_raw_bits(2);

    if (b0, r0, b1, u0, i0, r1, l0, l1, l2, u1, r2)
        != (1, 0b10110, 0, 123, 2, 0x3A5, 0, 3, -2, 77, 0b11)
    {
        return Err(format!(
            "RangeDecoder 双方向往復不一致: ({b0},{r0},{b1},{u0},{i0},{r1},{l0},{l1},{l2},{u1},{r2})"
        ));
    }

    // tell() と tell_frac() の整合不変条件：tell() == (tell_frac() + 7) >> 3
    let tf = dec.tell_frac();
    let t = dec.tell();
    if t != ((tf + 7) >> 3) {
        return Err(format!("tell/tell_frac 不変条件違反: t={t} tf={tf}"));
    }

    // decode_uint(0) の安全拒否
    if dec.decode_uint(0).is_ok() {
        return Err(String::from("decode_uint(0) が拒否されません"));
    }

    // 空 / 全 0x00 / 全 0xFF 境界の過剰読み出しで非パニック決定論動作
    let zero_buf = [0x00u8; 8];
    let ff_buf = [0xFFu8; 8];
    for buf in [[].as_slice(), zero_buf.as_slice(), ff_buf.as_slice()] {
        let mut r = RangeDecoder::new(buf);
        for _ in 0..64 {
            let _ = r.decode_bit_logp(1);
            let _ = r.decode_raw_bits(7);
            let _ = r.decode_laplace(5_800, 16_000);
            let _ = r.tell_frac();
        }
    }
    Ok(())
}
