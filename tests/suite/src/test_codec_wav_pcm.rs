use alloc::string::String;
use alloc::vec::Vec;
use dotrs_audio::codec::{
    CodecQuota, ContainerFormat, WavEncodeOptions, WaveSampleEncoding, decode_bytes_to_f32,
    decode_bytes_to_f64, decode_bytes_to_i16, decode_bytes_to_i32, encode_wav_bytes_f32,
    encode_wav_bytes_f64, encode_wav_bytes_i16, encode_wav_bytes_i32,
};

pub fn test_wav_lpcm_4formats_bit_exact_roundtrip() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 8-bit Unsigned PCM（左詰め i32 の上位 8 ビットが完全一致）
    let src_u8_i32 = [
        -128i32 << 24,
        -64i32 << 24,
        0i32,
        63i32 << 24,
        127i32 << 24,
        1i32 << 24,
    ];
    let opts_u8 = WavEncodeOptions::new(44_100, 2, WaveSampleEncoding::LpcmU8);
    let bytes_u8 = encode_wav_bytes_i32(&src_u8_i32, &opts_u8)
        .map_err(|_| String::from("LpcmU8 エンコード失敗"))?;
    let (info_u8, dec_u8) =
        decode_bytes_to_i32(&bytes_u8, &quota).map_err(|_| String::from("LpcmU8 デコード失敗"))?;
    if info_u8.encoding != WaveSampleEncoding::LpcmU8 || dec_u8 != src_u8_i32 {
        return Err(String::from("LpcmU8 の 0-bit 完全往復に失敗しました"));
    }

    // 16-bit Signed LE PCM
    let src_i16 = [i16::MIN, -12_345, -1, 0, 1, 12_345, i16::MAX, -32_000];
    let opts_i16 = WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::LpcmI16Le);
    let bytes_i16 = encode_wav_bytes_i16(&src_i16, &opts_i16)
        .map_err(|_| String::from("LpcmI16Le エンコード失敗"))?;
    let (_, dec_i16) = decode_bytes_to_i16(&bytes_i16, &quota)
        .map_err(|_| String::from("LpcmI16Le デコード失敗"))?;
    if dec_i16 != src_i16 {
        return Err(String::from("LpcmI16Le の 0-bit 完全往復に失敗しました"));
    }

    // 24-bit Signed Packed LE PCM（左詰め i32 の上位 24 ビットが完全一致）
    let src_i24 = [
        -8_388_608i32 << 8,
        -1_234_567i32 << 8,
        0i32,
        1_234_567i32 << 8,
        8_388_607i32 << 8,
        -1i32 << 8,
    ];
    let opts_i24 = WavEncodeOptions::new(96_000, 2, WaveSampleEncoding::LpcmI24Le);
    let bytes_i24 = encode_wav_bytes_i32(&src_i24, &opts_i24)
        .map_err(|_| String::from("LpcmI24Le エンコード失敗"))?;
    let (_, dec_i24) = decode_bytes_to_i32(&bytes_i24, &quota)
        .map_err(|_| String::from("LpcmI24Le デコード失敗"))?;
    if dec_i24 != src_i24 {
        return Err(String::from("LpcmI24Le の 0-bit 完全往復に失敗しました"));
    }

    // 32-bit Signed LE PCM（i32 と f64 双方でロスレス往復）
    let src_i32 = [
        i32::MIN,
        -1_073_741_823,
        -123_456_789,
        0,
        1,
        123_456_789,
        1_073_741_823,
        i32::MAX,
    ];
    let opts_i32 = WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::LpcmI32Le);
    let bytes_i32 = encode_wav_bytes_i32(&src_i32, &opts_i32)
        .map_err(|_| String::from("LpcmI32Le エンコード失敗"))?;
    let (_, dec_i32) = decode_bytes_to_i32(&bytes_i32, &quota)
        .map_err(|_| String::from("LpcmI32Le デコード失敗"))?;
    if dec_i32 != src_i32 {
        return Err(String::from("LpcmI32Le の 0-bit 完全往復に失敗しました"));
    }
    let (_, dec_i32_as_f64) = decode_bytes_to_f64(&bytes_i32, &quota)
        .map_err(|_| String::from("LpcmI32Le f64 復号失敗"))?;
    let bytes_i32_via_f64 = encode_wav_bytes_i32(&src_i32, &opts_i32)
        .map_err(|_| String::from("LpcmI32Le 再エンコード失敗"))?;
    let _ = bytes_i32_via_f64;
    for (orig, &fval) in src_i32.iter().zip(dec_i32_as_f64.iter()) {
        let recon = (fval * 2_147_483_648.0f64) as i64;
        if recon != (*orig as i64) {
            return Err(String::from(
                "LpcmI32Le の f64 表現がロスレスではありません",
            ));
        }
    }
    Ok(())
}

pub fn test_wav_float32_float64_and_sanitize() -> Result<(), String> {
    let quota = CodecQuota::new();

    // IEEE Float 32-bit
    let src_f32 = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -0.0f32,
        2.5f32,
        -2.5f32,
        0.123_456_7f32,
        -0.987_654_3f32,
    ];
    let exp_f32 = [
        0.0f32,
        0.0f32,
        0.0f32,
        0.0f32,
        1.0f32,
        -1.0f32,
        0.123_456_7f32,
        -0.987_654_3f32,
    ];
    let opts_f32 = WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::IeeeFloat32Le);
    let bytes_f32 = encode_wav_bytes_f32(&src_f32, &opts_f32)
        .map_err(|_| String::from("Float32 エンコード失敗"))?;
    let (info_f32, dec_f32) = decode_bytes_to_f32(&bytes_f32, &quota)
        .map_err(|_| String::from("Float32 デコード失敗"))?;
    if info_f32.container != ContainerFormat::Wav || dec_f32.len() != exp_f32.len() {
        return Err(String::from("Float32 往復の長さが一致しません"));
    }
    for (g, e) in dec_f32.iter().zip(exp_f32.iter()) {
        if g.to_bits() != e.to_bits() {
            return Err(String::from(
                "Float32 の 0 ULP 完全ビット一致往復に失敗しました",
            ));
        }
    }

    // IEEE Float 64-bit
    let src_f64 = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -0.0f64,
        3.0f64,
        -3.0f64,
        0.123_456_789_012_345f64,
        -0.987_654_321_098_765f64,
    ];
    let exp_f64 = [
        0.0f64,
        0.0f64,
        0.0f64,
        0.0f64,
        1.0f64,
        -1.0f64,
        0.123_456_789_012_345f64,
        -0.987_654_321_098_765f64,
    ];
    let opts_f64 = WavEncodeOptions::new(96_000, 2, WaveSampleEncoding::IeeeFloat64Le);
    let bytes_f64 = encode_wav_bytes_f64(&src_f64, &opts_f64)
        .map_err(|_| String::from("Float64 エンコード失敗"))?;
    let (info_f64, dec_f64) = decode_bytes_to_f64(&bytes_f64, &quota)
        .map_err(|_| String::from("Float64 デコード失敗"))?;
    if info_f64.encoding != WaveSampleEncoding::IeeeFloat64Le || dec_f64.len() != exp_f64.len() {
        return Err(String::from("Float64 往復の長さが一致しません"));
    }
    for (g, e) in dec_f64.iter().zip(exp_f64.iter()) {
        if g.to_bits() != e.to_bits() {
            return Err(String::from(
                "Float64 の 0 ULP 完全ビット一致往復に失敗しました",
            ));
        }
    }
    Ok(())
}

pub fn test_wav_extensible_51ch_and_odd_padding() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 6ch 5.1 サラウンド WAVEFORMATEXTENSIBLE（24-bit 有効ビット in 32-bit コンテナ）
    let mut src = Vec::new();
    for i in 0..12i32 {
        src.push((i.saturating_mul(100_000)) << 8);
    }
    let opts = WavEncodeOptions::new(48_000, 6, WaveSampleEncoding::LpcmI32Le)
        .with_extensible(true)
        .with_valid_bits_per_sample(24)
        .with_channel_mask(0x3F);
    let bytes =
        encode_wav_bytes_i32(&src, &opts).map_err(|_| String::from("5.1ch Extensible 失敗"))?;
    let (info, decoded) =
        decode_bytes_to_i32(&bytes, &quota).map_err(|_| String::from("5.1ch 復号失敗"))?;
    if !info.is_extensible
        || info.channels != 6
        || info.channel_mask != 0x3F
        || info.valid_bits_per_sample != 24
        || decoded != src
    {
        return Err(String::from(
            "WAVEFORMATEXTENSIBLE 5.1ch 24-in-32 往復が一致しません",
        ));
    }

    // 奇数バイト長 data（1ch 24-bit x 3 フレーム = 9B）＋ 後続 LIST チャンク
    let odd_src = [0x11_22_33_00u32 as i32, -0x20_00_00_00i32, 0x7F_00_00_00i32];
    let odd_opts = WavEncodeOptions::new(44_100, 1, WaveSampleEncoding::LpcmI24Le);
    let mut odd_bytes =
        encode_wav_bytes_i32(&odd_src, &odd_opts).map_err(|_| String::from("奇数長 data 失敗"))?;
    let list_payload = b"INFOTEST";
    odd_bytes.extend_from_slice(b"LIST");
    odd_bytes.extend_from_slice(&(list_payload.len() as u32).to_le_bytes());
    odd_bytes.extend_from_slice(list_payload);
    let new_riff_size = (odd_bytes.len().saturating_sub(8)) as u32;
    if let Some(dst) = odd_bytes.get_mut(4..8) {
        dst.copy_from_slice(&new_riff_size.to_le_bytes());
    }
    let (odd_info, odd_dec) = decode_bytes_to_i32(&odd_bytes, &quota)
        .map_err(|_| String::from("奇数長 data 復号失敗"))?;
    if odd_info.total_frames != Some(3) || odd_info.data_byte_len != 9 || odd_dec != odd_src {
        return Err(String::from(
            "奇数バイト長 data チャンクと後続チャンクの境界整合に失敗しました",
        ));
    }
    Ok(())
}
