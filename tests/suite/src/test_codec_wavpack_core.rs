//! WavPack 可逆コーデック（8/16/24/32-bit, f32, M/S, FALSE_STEREO, Multi-ch, custom rate, seek, 異常系, 3環境一致）の検証です。

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::Math;
use dotrs_audio::codec::{
    AudioDecoder, CodecErrorKind, CodecQuota, ContainerFormat, SliceReader,
    WAVPACK_TOTAL_SAMPLES_UNKNOWN, WavPackBlockHeader, WavPackCompressionLevel, WavPackDecoder,
    WavPackEncodeOptions, decode_wavpack_bytes_f32, decode_wavpack_i32, decode_wavpack_raw_f32,
    encode_wavpack_i32, encode_wavpack_raw_f32, open_decoder_from_bytes, probe_container,
};

fn gen_wave_i32(frames: usize, channels: usize, bps: u8) -> Vec<i32> {
    let amp = if bps >= 32 {
        900_000_000.0
    } else {
        ((1u64 << (bps.saturating_sub(2) as u32)) as f64) * 0.85
    };
    let mut out = Vec::with_capacity(frames.saturating_mul(channels));
    for f in 0..frames {
        let t = f as f64;
        for c in 0..channels {
            let phase = (c as f64) * 0.37;
            let val = 0.6 * Math::sin(t * 0.053 + phase)
                + 0.3 * Math::sin(t * 0.141 - phase * 0.5)
                + 0.1 * Math::sin(t * 0.271);
            out.push(Math::round(val * amp) as i32);
        }
    }
    out
}

fn hash_i32_xxh64(samples: &[i32]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_le_bytes());
    }
    h.finalize()
}

/// 8 / 16 / 24 / 32-bit（フル 32-bit `INT32_INFO` + `WVX` 含む）＆ IEEE `f32` 完全可逆検証です。
pub fn test_wavpack_lossless_depths_and_float32() -> Result<(), String> {
    let quota = CodecQuota::new();
    let frames = 220usize;

    for bps in [8u8, 16, 24, 32] {
        let mut pcm = gen_wave_i32(frames, 2, bps);
        if bps == 32 {
            // 下位ビットまで埋まったフル 32-bit 境界値（zeros=0/ones=0/dups=0, sent_bits>0）
            if let Some(s) = pcm.get_mut(0) {
                *s = i32::MAX;
            }
            if let Some(s) = pcm.get_mut(1) {
                *s = i32::MIN;
            }
            if let Some(s) = pcm.get_mut(2) {
                *s = 0x5A3C_91F5;
            }
            if let Some(s) = pcm.get_mut(3) {
                *s = -1_234_567_891;
            }
        }
        let opts = WavPackEncodeOptions::new(48_000, 2)
            .with_bits_per_sample(bps)
            .with_block_frames(64)
            .with_quota(quota);
        let wv = encode_wavpack_i32(&pcm, &opts)
            .map_err(|e| format!("WavPack LPCM({bps}) encode: {}", e.message()))?;
        if probe_container(&wv) != ContainerFormat::WavPack {
            return Err(String::from("probe_container が WavPack を返しません"));
        }
        let (info, dec) = decode_wavpack_i32(&wv, &quota)
            .map_err(|e| format!("WavPack LPCM({bps}) decode: {}", e.message()))?;
        if info.total_frames != Some(frames as u64) || dec != pcm {
            return Err(format!("WavPack LPCM({bps}) ビット完全可逆不一致"));
        }
    }

    // 共通下位ビット圧縮ケース（zeros=4 / ones=3）
    let zeros_pcm: Vec<i32> = gen_wave_i32(96, 1, 24)
        .into_iter()
        .map(|v| (v as u32 & 0xFFFF_FFF0) as i32)
        .collect();
    let opts_z = WavPackEncodeOptions::new(44_100, 1)
        .with_bits_per_sample(24)
        .with_block_frames(48);
    let wv_z = encode_wavpack_i32(&zeros_pcm, &opts_z)
        .map_err(|e| format!("WavPack zeros encode: {}", e.message()))?;
    let (_, dec_z) = decode_wavpack_i32(&wv_z, &quota)
        .map_err(|e| format!("WavPack zeros decode: {}", e.message()))?;
    if dec_z != zeros_pcm {
        return Err(String::from("WavPack zeros 共通下位ビット完全可逆不一致"));
    }

    // IEEE Float32 完全可逆（正規化・-0.0・非正規化数含む）
    let mut f_src = Vec::with_capacity(192);
    for i in 0..96usize {
        f_src.push((Math::sin((i as f64) * 0.091) * 0.75) as f32);
        f_src.push((Math::cos((i as f64) * 0.063) * 0.40) as f32);
    }
    if let Some(s) = f_src.get_mut(0) {
        *s = f32::from_bits(0x8000_0000); // -0.0
    }
    if let Some(s) = f_src.get_mut(1) {
        *s = f32::from_bits(0x0000_0000); // +0.0
    }
    if let Some(s) = f_src.get_mut(2) {
        *s = f32::from_bits(0x0000_002A); // subnormal
    }
    if let Some(s) = f_src.get_mut(3) {
        *s = 1.0e-12f32;
    }
    let opts_f = WavPackEncodeOptions::new(48_000, 2)
        .with_float32()
        .with_block_frames(48);
    let wv_f = encode_wavpack_raw_f32(&f_src, &opts_f)
        .map_err(|e| format!("WavPack Float32 encode: {}", e.message()))?;
    let (info_f, dec_f) = decode_wavpack_raw_f32(&wv_f, &quota)
        .map_err(|e| format!("WavPack Float32 decode: {}", e.message()))?;
    if info_f.total_frames != Some(96) || dec_f.len() != f_src.len() {
        return Err(String::from("WavPack Float32 フレーム数不一致"));
    }
    for (&orig, &got) in f_src.iter().zip(dec_f.iter()) {
        if orig.to_bits() != got.to_bits() {
            return Err(format!(
                "WavPack Float32 ビット不一致: orig=0x{:08X} got=0x{:08X}",
                orig.to_bits(),
                got.to_bits()
            ));
        }
    }
    Ok(())
}

/// モノラル・独立ステレオ・Joint Stereo・FALSE_STEREO・4ch/6ch・非標準レート・圧縮レベル・シーク検証です。
pub fn test_wavpack_channels_levels_custom_rate_and_seek() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. FALSE_STEREO (L == R)
    let mono_vals = gen_wave_i32(128, 1, 16);
    let mut dup_stereo = Vec::with_capacity(256);
    for v in mono_vals {
        dup_stereo.push(v);
        dup_stereo.push(v);
    }
    let opts_fs = WavPackEncodeOptions::new(48_000, 2)
        .with_bits_per_sample(16)
        .with_false_stereo_detection(true)
        .with_block_frames(64);
    let wv_fs = encode_wavpack_i32(&dup_stereo, &opts_fs)
        .map_err(|e| format!("WavPack FALSE_STEREO encode: {}", e.message()))?;
    let (_, dec_fs) = decode_wavpack_i32(&wv_fs, &quota)
        .map_err(|e| format!("WavPack FALSE_STEREO decode: {}", e.message()))?;
    if dec_fs != dup_stereo {
        return Err(String::from("WavPack FALSE_STEREO 往復不一致"));
    }

    // 2. マルチチャンネル (4ch & 6ch) + カスタムサンプルレート (37800 Hz)
    for ch in [1u16, 2, 4, 6] {
        let pcm = gen_wave_i32(150, ch as usize, 16);
        let sr = if ch == 4 { 37_800 } else { 48_000 };
        let opts = WavPackEncodeOptions::new(sr, ch)
            .with_bits_per_sample(16)
            .with_joint_stereo(ch != 2)
            .with_block_frames(64);
        let wv = encode_wavpack_i32(&pcm, &opts)
            .map_err(|e| format!("WavPack {ch}ch encode: {}", e.message()))?;
        let (info, dec) = decode_wavpack_i32(&wv, &quota)
            .map_err(|e| format!("WavPack {ch}ch decode: {}", e.message()))?;
        if info.channels != ch || info.sample_rate != sr || dec != pcm {
            return Err(format!("WavPack {ch}ch / {sr}Hz 往復不一致"));
        }
    }

    // 3. Fast / Normal / High 圧縮レベル ＆ 複数ブロック跨ぎシーク完全一致
    let pcm_long = gen_wave_i32(310, 2, 16);
    for level in [
        WavPackCompressionLevel::Fast,
        WavPackCompressionLevel::Normal,
        WavPackCompressionLevel::High,
    ] {
        let opts = WavPackEncodeOptions::new(44_100, 2)
            .with_bits_per_sample(16)
            .with_compression_level(level)
            .with_block_frames(64);
        let wv = encode_wavpack_i32(&pcm_long, &opts)
            .map_err(|e| format!("WavPack level({level:?}) encode: {}", e.message()))?;
        let mut dec = WavPackDecoder::open(SliceReader::new(&wv), &quota)
            .map_err(|e| format!("WavPack level({level:?}) open: {}", e.message()))?;
        for target in [0u64, 1, 63, 64, 65, 190, 255, 309, 310] {
            let moved = dec
                .seek_to_frame(target)
                .map_err(|e| format!("WavPack seek({target}): {}", e.message()))?;
            if moved != target {
                return Err(format!("WavPack seek({target}) 到達位置不一致: {moved}"));
            }
            let mut buf = [0i32; 16];
            let n = dec
                .decode_i32(&mut buf)
                .map_err(|e| format!("WavPack seek({target}) decode: {}", e.message()))?;
            let exp = (310u64).saturating_sub(target).min(8) as usize;
            let s = (target as usize).saturating_mul(2);
            let e = s.saturating_add(exp.saturating_mul(2));
            if n != exp || buf.get(..exp.saturating_mul(2)) != pcm_long.get(s..e) {
                return Err(format!(
                    "WavPack level({level:?}) seek({target}) 波形不一致"
                ));
            }
        }
        // open_decoder 自動判別確認
        let mut dyn_dec = open_decoder_from_bytes(&wv, &quota)
            .map_err(|e| format!("open_decoder WavPack: {}", e.message()))?;
        let mut fbuf = [0.0f32; 8];
        let got_f = dyn_dec
            .decode_frames_f32(&mut fbuf)
            .map_err(|e| format!("open_decoder WavPack f32: {}", e.message()))?;
        if got_f != 4 {
            return Err(String::from("open_decoder WavPack f32 フレーム数不一致"));
        }
    }

    Ok(())
}

/// 異常系（不正マジック・切り詰め・奇数 ck_size・CRC 改ざん・DSD フラグ・クォータ超過）の非パニック拒否検証です。
pub fn test_wavpack_corrupt_dsd_and_quota_defense() -> Result<(), String> {
    let quota = CodecQuota::new();

    if WavPackDecoder::open(
        SliceReader::new(b"NOPE0123456789012345678901234567"),
        &quota,
    )
    .is_ok()
    {
        return Err(String::from("不正マジックが拒否されません"));
    }

    // 奇数 ck_size
    let bad_odd = WavPackBlockHeader {
        ck_size: 25,
        version: 0x0410,
        block_index: 0,
        total_samples: Some(0),
        block_samples: 0,
        flags: 0,
        crc: 0,
    }
    .to_bytes();
    if WavPackBlockHeader::parse_bytes(&bad_odd, &quota).is_ok() {
        return Err(String::from("奇数 ck_size が拒否されません"));
    }

    // DSD フラグ ON
    let dsd_hdr = WavPackBlockHeader {
        ck_size: 24,
        version: 0x0410,
        block_index: 0,
        total_samples: Some(16),
        block_samples: 16,
        flags: 1 << 31,
        crc: 0,
    }
    .to_bytes();
    if WavPackBlockHeader::parse_bytes(&dsd_hdr, &quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::UnsupportedEncoding)
    {
        return Err(String::from(
            "DSD フラグが UnsupportedEncoding で拒否されません",
        ));
    }

    // 40-bit total_samples 未定マーカー解析
    let unk_hdr = WavPackBlockHeader {
        ck_size: 24,
        version: 0x0410,
        block_index: 0,
        total_samples: None,
        block_samples: 0,
        flags: 0,
        crc: 0,
    }
    .to_bytes();
    let parsed_unk = WavPackBlockHeader::parse_bytes(&unk_hdr, &quota)
        .map_err(|e| format!("unknown total_samples parse: {}", e.message()))?;
    if parsed_unk.total_samples.is_some() {
        return Err(String::from(
            "total_samples 未定マーカーが None になりません",
        ));
    }
    let _ = WAVPACK_TOTAL_SAMPLES_UNKNOWN;

    // CRC 改ざん検出
    let pcm = gen_wave_i32(64, 2, 16);
    let opts = WavPackEncodeOptions::new(48_000, 2).with_bits_per_sample(16);
    let mut wv = encode_wavpack_i32(&pcm, &opts)
        .map_err(|e| format!("WavPack tamper encode: {}", e.message()))?;
    if let Some(b) = wv.get_mut(28) {
        *b ^= 0xFF;
    }
    if decode_wavpack_bytes_f32(&wv, &quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::ChecksumMismatch)
    {
        return Err(String::from(
            "CRC 改ざんが ChecksumMismatch で検出されません",
        ));
    }

    // 切り詰め拒否
    let trunc = wv.get(..wv.len().saturating_sub(4)).unwrap_or(&[]);
    if decode_wavpack_bytes_f32(trunc, &quota).is_ok() {
        return Err(String::from("切り詰めブロックが拒否されません"));
    }

    // クォータ超過（max_frames）
    let small_q = CodecQuota::new().with_max_frames(16);
    let clean_wv = encode_wavpack_i32(&pcm, &opts)
        .map_err(|e| format!("WavPack quota encode: {}", e.message()))?;
    if decode_wavpack_bytes_f32(&clean_wv, &small_q)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::QuotaExceeded)
    {
        return Err(String::from("クォータ超過 total_samples が拒否されません"));
    }

    Ok(())
}

/// WavPack 可逆の 3 環境完全一致ダイジェスト検証です。
pub fn test_wavpack_three_env_deterministic_digests() -> Result<(), String> {
    let quota = CodecQuota::new();
    let pcm = gen_wave_i32(256, 2, 24);
    let opts = WavPackEncodeOptions::new(48_000, 2)
        .with_bits_per_sample(24)
        .with_compression_level(WavPackCompressionLevel::Normal)
        .with_block_frames(64);
    let wv = encode_wavpack_i32(&pcm, &opts)
        .map_err(|e| format!("WavPack digest encode: {}", e.message()))?;
    let (_, dec) = decode_wavpack_i32(&wv, &quota)
        .map_err(|e| format!("WavPack digest decode: {}", e.message()))?;
    if dec != pcm {
        return Err(String::from("WavPack digest 可逆一致失敗"));
    }
    let crc = Crc32::hash_to_u32(&wv);
    let xxh_b = XxHash64::hash_to_u64(&wv);
    let xxh_s = hash_i32_xxh64(&dec);
    Console::write_line(&format!(
        "  INFO: WAVPACK_LOSSLESS len={} crc32=0x{crc:08X} bytes_xxh64=0x{xxh_b:016X} i32_xxh64=0x{xxh_s:016X}",
        wv.len()
    ));
    const EXP_LEN: usize = 2_720;
    const EXP_CRC: u32 = 0x8B0E_EEE4;
    const EXP_XXH_B: u64 = 0xEC68_7050_7AD7_E85B;
    const EXP_XXH_S: u64 = 0xB0E8_3111_8304_4CA8;
    if wv.len() != EXP_LEN || crc != EXP_CRC || xxh_b != EXP_XXH_B || xxh_s != EXP_XXH_S {
        return Err(String::from("WavPack 可逆ダイジェスト不一致"));
    }
    Ok(())
}
