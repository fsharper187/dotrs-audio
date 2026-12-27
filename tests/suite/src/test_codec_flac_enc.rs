//! RFC 9639 標準準拠 FLAC 可逆ストリーミングエンコーダの検証テスト（前半）です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Math;
use dotrs_audio::codec::{
    AudioEncoder, CodecQuota, FlacCompressionLevel, FlacEncodeOptions, FlacEncoder, FlacStereoMode,
    VecWriter, decode_flac_bytes_f32, decode_flac_bytes_i16, decode_flac_i32,
    encode_flac_bytes_f32, encode_flac_bytes_i16, encode_flac_i32,
};

fn lcg_i32_range(count: usize, bps: u8, seed: u64) -> Vec<i32> {
    let mut s = seed;
    let half = 1i64 << (bps.saturating_sub(1) as u32);
    let mask = if bps >= 32 {
        u64::MAX
    } else {
        (1u64 << (bps as u32)).saturating_sub(1)
    };
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let raw = if bps >= 32 { s >> 32 } else { (s >> 24) & mask };
        let signed = if bps >= 32 {
            (raw as u32) as i32
        } else {
            ((raw as i64) - half) as i32
        };
        out.push(signed);
    }
    out
}

fn make_sine_wave(count: usize, amp: f64, freq_norm: f64) -> Vec<i32> {
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let phase = (i as f64) * freq_norm * core::f64::consts::TAU;
        out.push(Math::round(Math::sin(phase) * amp) as i32);
    }
    out
}

fn make_chirp_wave(count: usize, amp: f64) -> Vec<i32> {
    let mut out = Vec::with_capacity(count);
    let mut phase = 0.0f64;
    for i in 0..count {
        let frac = (i as f64) / (count.max(1) as f64);
        let env = 1.0 - 0.5 * frac;
        let omega = 0.015 + 0.18 * frac;
        phase += omega * core::f64::consts::TAU;
        out.push(Math::round(Math::sin(phase) * amp * env) as i32);
    }
    out
}

fn roundtrip_raw(
    label: &str,
    samples: &[i32],
    opts: &FlacEncodeOptions,
) -> Result<(Vec<u8>, dotrs_audio::codec::FlacStreamInfo), String> {
    let encoded =
        encode_flac_i32(samples, opts).map_err(|e| format!("{label} encode: {}", e.message()))?;
    let (info, decoded) = decode_flac_i32(&encoded, &opts.quota())
        .map_err(|e| format!("{label} decode: {}", e.message()))?;
    if decoded != samples {
        return Err(format!(
            "{label} 可逆往復不一致 (dec_len={}, exp_len={})",
            decoded.len(),
            samples.len()
        ));
    }
    Ok((encoded, info))
}

pub fn test_flac_enc_subframes_predictors_and_wasted_bits() -> Result<(), String> {
    // 1. CONSTANT（無音・正定数・負定数）で極小出力サイズ確認
    for (name, val) in [("zero", 0i32), ("pos", 12_345), ("neg", -20_000)] {
        let pcm = vec![val; 1_024];
        let opts = FlacEncodeOptions::new()
            .with_sample_rate(48_000)
            .with_channels(1)
            .with_bits_per_sample(16)
            .with_block_size(256)
            .with_verify(true);
        let (enc, _) = roundtrip_raw(name, &pcm, &opts)?;
        let raw_bytes = pcm.len().saturating_mul(2);
        if enc.len() >= 120 || enc.len() >= raw_bytes / 10 {
            return Err(format!("CONSTANT({name}) 圧縮が不十分: len={}", enc.len()));
        }
    }

    // 2. 疑似乱数フルスケール白色雑音（VERBATIM 安全上限フォールバック）
    let noise = lcg_i32_range(512, 16, 0xABCD_1234_5678);
    let noise_opts = FlacEncodeOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_bits_per_sample(16)
        .with_block_size(256)
        .with_verify(true);
    let (noise_enc, _) = roundtrip_raw("noise_verbatim", &noise, &noise_opts)?;
    let noise_raw = noise.len().saturating_mul(2);
    if noise_enc.len() > noise_raw.saturating_add(128) {
        return Err(format!(
            "雑音エンコードが膨張しました: enc={} raw={noise_raw}",
            noise_enc.len()
        ));
    }

    // 3. 多項式（FIXED 有利）・正弦波・減衰チャープ（LPC 有利）の圧縮率確認
    let poly: Vec<i32> = (0..512i32).map(|i| (i * 3) - 700).collect();
    let fixed_opts = FlacEncodeOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_bits_per_sample(16)
        .with_compression_level(FlacCompressionLevel::Level0)
        .with_block_size(256)
        .with_verify(true);
    let (poly_enc, _) = roundtrip_raw("poly_fixed", &poly, &fixed_opts)?;
    if poly_enc.len() >= poly.len() {
        return Err(format!("FIXED 圧縮率不足: len={}", poly_enc.len()));
    }

    let sine = make_sine_wave(1_024, 24_000.0, 440.0 / 48_000.0);
    let chirp = make_chirp_wave(1_024, 20_000.0);
    let lpc_opts = FlacEncodeOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_bits_per_sample(16)
        .with_compression_level(FlacCompressionLevel::Level8)
        .with_block_size(512)
        .with_verify(true);
    let (sine_enc, _) = roundtrip_raw("sine_lpc", &sine, &lpc_opts)?;
    let (chirp_enc, _) = roundtrip_raw("chirp_lpc", &chirp, &lpc_opts)?;
    let (sine_l0, _) = roundtrip_raw("sine_l0", &sine, &fixed_opts)?;
    let raw_1024 = 1_024usize.saturating_mul(2);
    if sine_enc.len() >= raw_1024 / 2 || chirp_enc.len() >= raw_1024 * 3 / 4 {
        return Err(format!(
            "LPC 圧縮率不足: sine={} chirp={} raw={raw_1024}",
            sine_enc.len(),
            chirp_enc.len()
        ));
    }
    if sine_enc.len() > sine_l0.len() {
        return Err(format!(
            "Level8 が Level0 より肥大しました: l8={} l0={}",
            sine_enc.len(),
            sine_l0.len()
        ));
    }

    // 4. 下位ゼロ埋め波形（Wasted Bits > 0）
    let base_w = make_sine_wave(512, 1_000.0, 330.0 / 44_100.0);
    let wasted_pcm: Vec<i32> = base_w.iter().map(|&v| v << 4).collect();
    let wasted_opts = FlacEncodeOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_bits_per_sample(16)
        .with_block_size(256)
        .with_verify(true);
    let (w_enc, _) = roundtrip_raw("wasted_4", &wasted_pcm, &wasted_opts)?;
    let (base_enc, _) = roundtrip_raw("base_no_waste", &base_w, &wasted_opts)?;
    if w_enc.len() > base_enc.len().saturating_add(16) {
        return Err(format!(
            "Wasted Bits 経路が効いていません: wasted={} base={}",
            w_enc.len(),
            base_enc.len()
        ));
    }

    Ok(())
}

pub fn test_flac_enc_bit_depths_multichannel_and_streaming() -> Result<(), String> {
    // 1. 全ビット深度 4/8/12/16/20/24/32-bit（境界値含む）完全可逆往復
    for bps in [4u8, 8, 12, 16, 20, 24, 32] {
        let mut samples = lcg_i32_range(96, bps, 0x3333_0000 + (bps as u64));
        let (min_v, max_v) = if bps == 32 {
            (i32::MIN, i32::MAX)
        } else {
            let half = 1i32 << (bps.saturating_sub(1) as u32);
            (-half, half.saturating_sub(1))
        };
        if let Some(s0) = samples.get_mut(0) {
            *s0 = min_v;
        }
        if let Some(s1) = samples.get_mut(1) {
            *s1 = max_v;
        }
        if let Some(s2) = samples.get_mut(2) {
            *s2 = 0;
        }
        let opts = FlacEncodeOptions::new()
            .with_sample_rate(48_000)
            .with_channels(1)
            .with_bits_per_sample(bps)
            .with_block_size(32)
            .with_verify(true);
        let _ = roundtrip_raw(&format!("bps_{bps}"), &samples, &opts)?;
    }

    // 2. マルチチャンネル 1/2/3/4/6/8 ch 完全可逆往復
    for ch in [1u16, 2, 3, 4, 6, 8] {
        let frames = 48usize;
        let samples = lcg_i32_range(frames.saturating_mul(ch as usize), 24, 0x7777 + (ch as u64));
        let opts = FlacEncodeOptions::new()
            .with_sample_rate(48_000)
            .with_channels(ch)
            .with_bits_per_sample(24)
            .with_block_size(24)
            .with_verify(true);
        let _ = roundtrip_raw(&format!("ch_{ch}"), &samples, &opts)?;
    }

    // 3. 素数長チャンク分割ストリーミング書き込み（i16 / f32 / 生 i32）
    let quota = CodecQuota::new();
    let opts16 = FlacEncodeOptions::new()
        .with_sample_rate(44_100)
        .with_channels(2)
        .with_bits_per_sample(16)
        .with_block_size(64)
        .with_verify(true);
    let src_i16: Vec<i16> = make_sine_wave(310, 20_000.0, 523.25 / 44_100.0)
        .into_iter()
        .map(|v| v as i16)
        .collect();
    let mut writer = VecWriter::new(quota.max_memory_encode_bytes());
    {
        let mut enc = FlacEncoder::create(&mut writer, &opts16)
            .map_err(|e| format!("stream create: {}", e.message()))?;
        let mut off = 0usize;
        let primes = [7usize, 13, 19, 29, 31, 11];
        let mut p_idx = 0usize;
        while off < src_i16.len() {
            let chunk_frames = primes.get(p_idx % primes.len()).copied().unwrap_or(7);
            let take = chunk_frames
                .saturating_mul(2)
                .min(src_i16.len().saturating_sub(off));
            let slice = src_i16.get(off..off.saturating_add(take)).unwrap_or(&[]);
            let _ = enc
                .encode_frames_i16(slice)
                .map_err(|e| format!("stream write i16: {}", e.message()))?;
            off = off.saturating_add(take);
            p_idx = p_idx.saturating_add(1);
        }
        let info = enc
            .finalize()
            .map_err(|e| format!("stream finalize: {}", e.message()))?;
        if info.total_frames != Some((src_i16.len() / 2) as u64) {
            return Err(String::from("ストリーミング総フレーム数不一致"));
        }
    }
    let (_, dec_i16) = decode_flac_bytes_i16(writer.as_slice(), &quota)
        .map_err(|e| format!("stream decode i16: {}", e.message()))?;
    if dec_i16 != src_i16 {
        return Err(String::from("素数長チャンク i16 往復不一致"));
    }

    // f32 経路（NaN / Inf / クランプ含む）
    let f32_in = [0.0f32, 0.5, -0.5, f32::NAN, f32::INFINITY, -2.5, 2.5, -0.0];
    let f32_enc = encode_flac_bytes_f32(&f32_in, &opts16)
        .map_err(|e| format!("encode f32: {}", e.message()))?;
    let (_, f32_dec) = decode_flac_bytes_f32(&f32_enc, &quota)
        .map_err(|e| format!("decode f32: {}", e.message()))?;
    if f32_dec.len() != f32_in.len() || f32_dec.iter().any(|v| !v.is_finite()) {
        return Err(String::from("f32 エンコードサニタイズ結果が不正です"));
    }
    let bulk_i16 = encode_flac_bytes_i16(&src_i16, &opts16)
        .map_err(|e| format!("bulk i16: {}", e.message()))?;
    if bulk_i16 != writer.as_slice() {
        return Err(String::from(
            "分割書き込みと一括書き込みの出力バイト列が一致しません",
        ));
    }

    // 4. 0 フレーム空ストリーム & 1..15 フレーム極短ストリーム（min_block_size >= 16 準拠）
    let empty_opts = FlacEncodeOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_bits_per_sample(16)
        .with_block_size(16);
    let (empty_bytes, empty_info) = roundtrip_raw("empty", &[], &empty_opts)?;
    if empty_info.min_block_size < 16
        || empty_info.max_block_size < 16
        || empty_info.total_samples != 0
        || empty_info.has_md5()
        || empty_bytes.is_empty()
    {
        return Err(String::from("0 フレーム STREAMINFO 規約違反"));
    }

    for short_frames in [1usize, 5, 15] {
        let short_pcm = lcg_i32_range(short_frames.saturating_mul(2), 16, short_frames as u64);
        let (_, s_info) = roundtrip_raw(&format!("short_{short_frames}"), &short_pcm, &empty_opts)?;
        if s_info.min_block_size < 16 || s_info.total_samples != (short_frames as u64) {
            return Err(format!(
                "極短ストリーム({short_frames}) STREAMINFO 規約違反"
            ));
        }
    }

    Ok(())
}

pub fn test_flac_enc_stereo_modes_and_33bit_side_extremes() -> Result<(), String> {
    // 1. 高相関ステレオ信号での全 5 モード往復 & MidSide / Adaptive 圧縮優位確認
    let mono = make_sine_wave(512, 24_000.0, 440.0 / 48_000.0);
    let mut corr_stereo = Vec::with_capacity(1_024);
    for (i, &m) in mono.iter().enumerate() {
        let diff = ((i % 5) as i32) - 2;
        corr_stereo.push(m);
        corr_stereo.push(m.saturating_add(diff));
    }

    let mut ind_len = 0usize;
    let mut ms_len = 0usize;
    let mut adp_len = 0usize;
    for mode in [
        FlacStereoMode::Independent,
        FlacStereoMode::LeftSide,
        FlacStereoMode::SideRight,
        FlacStereoMode::MidSide,
        FlacStereoMode::Adaptive,
    ] {
        let opts = FlacEncodeOptions::new()
            .with_sample_rate(48_000)
            .with_channels(2)
            .with_bits_per_sample(16)
            .with_block_size(256)
            .with_stereo_mode(mode)
            .with_verify(true);
        let (enc, _) = roundtrip_raw(&format!("stereo_{mode:?}"), &corr_stereo, &opts)?;
        match mode {
            FlacStereoMode::Independent => ind_len = enc.len(),
            FlacStereoMode::MidSide => ms_len = enc.len(),
            FlacStereoMode::Adaptive => adp_len = enc.len(),
            _ => {}
        }
    }
    if ms_len >= ind_len || adp_len > ms_len {
        return Err(format!(
            "ステレオ相関圧縮優位性不足: ind={ind_len} ms={ms_len} adp={adp_len}"
        ));
    }

    // 2. 32-bit ステレオ逆相フルスケール（33-bit Side 極限ケース）
    let mut extreme = Vec::with_capacity(128);
    for i in 0..64usize {
        if i % 2 == 0 {
            extreme.push(i32::MAX);
            extreme.push(i32::MIN);
        } else {
            extreme.push(i32::MIN);
            extreme.push(i32::MAX);
        }
    }
    for mode in [
        FlacStereoMode::Independent,
        FlacStereoMode::LeftSide,
        FlacStereoMode::SideRight,
        FlacStereoMode::MidSide,
        FlacStereoMode::Adaptive,
    ] {
        let opts = FlacEncodeOptions::new()
            .with_sample_rate(48_000)
            .with_channels(2)
            .with_bits_per_sample(32)
            .with_block_size(32)
            .with_stereo_mode(mode)
            .with_verify(true);
        let _ = roundtrip_raw(&format!("ext33_{mode:?}"), &extreme, &opts)?;
    }
    Ok(())
}

pub fn test_flac_enc_levels_lpc32_rice2_and_rates() -> Result<(), String> {
    let l_wave = make_chirp_wave(512, 5_000_000.0);
    let mut stereo24 = Vec::with_capacity(1_024);
    for (i, &l) in l_wave.iter().enumerate() {
        let r = l.saturating_sub(((i as i32) & 7).saturating_mul(200));
        stereo24.push(l);
        stereo24.push(r);
    }

    // 1. Level0 〜 Level8 全レベル検証
    for lv in 0..=8u8 {
        let level =
            FlacCompressionLevel::from_u8(lv).ok_or_else(|| format!("from_u8({lv}) 失敗"))?;
        if level.as_u8() != lv {
            return Err(format!("as_u8 不一致: {lv}"));
        }
        let opts = FlacEncodeOptions::new()
            .with_sample_rate(48_000)
            .with_channels(2)
            .with_bits_per_sample(24)
            .with_compression_level(level)
            .with_verify(true);
        let _ = roundtrip_raw(&format!("level_{lv}"), &stereo24, &opts)?;
    }

    // 2. 高次 LPC (32 次) + verify = true
    let lpc32_src = make_sine_wave(512, 100_000.0, 440.0 / 48_000.0);
    let lpc32_opts = FlacEncodeOptions::new()
        .with_sample_rate(48_000)
        .with_channels(1)
        .with_bits_per_sample(24)
        .with_compression_level(FlacCompressionLevel::Level8)
        .with_block_size(256)
        .with_max_lpc_order(32)
        .with_verify(true);
    let _ = roundtrip_raw("lpc_32", &lpc32_src, &lpc32_opts)?;

    // 3. 32-bit 大振幅・ステップ急変（Rice2 / Escape 発火経路）
    let mut big_amp = lcg_i32_range(256, 32, 0x9999_AAAA_BBBB);
    if let Some(chunk) = big_amp.get_mut(64..96) {
        chunk.fill(100_000);
    }
    let rice2_opts = FlacEncodeOptions::new()
        .with_sample_rate(96_000)
        .with_channels(1)
        .with_bits_per_sample(32)
        .with_block_size(128)
        .with_max_partition_order(4)
        .with_verify(true);
    let _ = roundtrip_raw("rice2_32bit", &big_amp, &rice2_opts)?;

    // 4. 標準／非標準サンプルレート ＆ 多様なブロックサイズ
    for rate in [8_000u32, 44_100, 48_000, 96_000, 192_000, 12_345, 77_777] {
        let pcm = lcg_i32_range(32, 16, rate as u64);
        let opts = FlacEncodeOptions::new()
            .with_sample_rate(rate)
            .with_channels(1)
            .with_bits_per_sample(16)
            .with_block_size(32)
            .with_verify(true);
        let (_, info) = roundtrip_raw(&format!("rate_{rate}"), &pcm, &opts)?;
        if info.sample_rate != rate {
            return Err(format!(
                "サンプルレート不一致: got={} exp={rate}",
                info.sample_rate
            ));
        }
    }

    for bs in [16u16, 192, 250, 1_152, 4_096, 16_384] {
        let sample_len = (bs as usize).min(256);
        let pcm = make_sine_wave(sample_len, 16_000.0, 220.0 / 48_000.0);
        let opts = FlacEncodeOptions::new()
            .with_sample_rate(48_000)
            .with_channels(1)
            .with_bits_per_sample(16)
            .with_block_size(bs);
        let (_, info) = roundtrip_raw(&format!("bs_{bs}"), &pcm, &opts)?;
        if info.min_block_size != bs || info.max_block_size != bs {
            return Err(format!("ブロックサイズ不一致: bs={bs}"));
        }
    }

    Ok(())
}
