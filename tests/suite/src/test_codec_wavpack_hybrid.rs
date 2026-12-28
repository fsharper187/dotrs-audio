//! WavPack ハイブリッド非可逆 `.wv` 単体再生 ＆ `.wvc` 補正完全可逆復元の検証です。

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs::System::Math;
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AudioDecoder, CodecQuota, ContainerFormat, SliceReader, WavPackCorrectionDecoder,
    WavPackEncodeMode, WavPackEncodeOptions, decode_wavpack_bytes_to_i32,
    decode_wavpack_files_with_correction_to_i32, decode_wavpack_i32,
    decode_wavpack_with_correction_i32, encode_wavpack_hybrid_pair_i32, open_decoder_from_bytes,
    probe_container, write_wavpack_hybrid_i32_files_with_options,
};

fn gen_stereo_i32(frames: usize, bps: u8) -> Vec<i32> {
    let amp = ((1u64 << (bps.saturating_sub(2) as u32)) as f64) * 0.8;
    let mut out = Vec::with_capacity(frames.saturating_mul(2));
    for i in 0..frames {
        let t = i as f64;
        let l = 0.65 * Math::sin(t * 0.047) + 0.25 * Math::sin(t * 0.113);
        let r = 0.60 * Math::sin(t * 0.047 + 0.18) + 0.30 * Math::sin(t * 0.113 - 0.11);
        out.push(Math::round(l * amp) as i32);
        out.push(Math::round(r * amp) as i32);
    }
    out
}

fn compute_snr_db(orig: &[i32], lossy: &[i32]) -> f64 {
    let mut sig = 0.0f64;
    let mut noise = 0.0f64;
    for (&a, &b) in orig.iter().zip(lossy.iter()) {
        let af = a as f64;
        let diff = af - (b as f64);
        sig += af * af;
        noise += diff * diff;
    }
    if noise <= 0.0 {
        return 120.0;
    }
    10.0 * Math::log10(sig / noise)
}

fn hash_i32_xxh64(samples: &[i32]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_le_bytes());
    }
    h.finalize()
}

/// Hybrid `.wv` 単体 CRC・SNR 品質確認 ＆ `.wv + .wvc` ペア 16/24-bit 誤差 0 完全可逆復元検証です。
pub fn test_wavpack_hybrid_lossy_and_wvc_exact() -> Result<(), String> {
    let quota = CodecQuota::new();
    let aq = AudioQuota::new();

    for bps in [16u8, 24] {
        let pcm = gen_stereo_i32(256, bps);
        let target_bps = if bps == 16 { 8.0 } else { 12.0 };
        let opts = WavPackEncodeOptions::new(48_000, 2)
            .with_bits_per_sample(bps)
            .with_mode(WavPackEncodeMode::hybrid_bps(target_bps, true))
            .with_block_frames(64)
            .with_quota(quota);
        let (wv, wvc) = encode_wavpack_hybrid_pair_i32(&pcm, &opts)
            .map_err(|e| format!("Hybrid({bps}) encode: {}", e.message()))?;
        if probe_container(&wv) != ContainerFormat::WavPack {
            return Err(String::from("Hybrid .wv が WavPack と判別されません"));
        }

        // .wv 単体（非可逆・CRC PASS・予測ドリフトなし高 SNR）
        let (_info_l, lossy) = decode_wavpack_i32(&wv, &quota)
            .map_err(|e| format!("Hybrid({bps}) .wv decode: {}", e.message()))?;
        let snr = compute_snr_db(&pcm, &lossy);
        if snr < 25.0 {
            return Err(format!("Hybrid({bps}) SNR が低すぎます: {snr:.2} dB"));
        }
        let mut dyn_dec = open_decoder_from_bytes(&wv, &quota)
            .map_err(|e| format!("Hybrid({bps}) open_decoder: {}", e.message()))?;
        let mut fbuf = [0.0f32; 16];
        let _ = dyn_dec
            .decode_frames_f32(&mut fbuf)
            .map_err(|e| format!("Hybrid({bps}) open_decoder decode: {}", e.message()))?;

        // .wv + .wvc 完全可逆復元（誤差 0）
        let (_info_c, exact) = decode_wavpack_with_correction_i32(&wv, &wvc, &quota)
            .map_err(|e| format!("Hybrid({bps}) .wv+.wvc decode: {}", e.message()))?;
        if exact != pcm {
            return Err(format!("Hybrid({bps}) .wv+.wvc 完全可逆復元不一致"));
        }

        // TempDirectory ファイルペア往復
        let temp = TempDirectory::create().map_err(|_| String::from("TempDirectory 作成失敗"))?;
        let wv_path = temp.path().join("hyb.wv");
        let wvc_path = temp.path().join("hyb.wvc");
        write_wavpack_hybrid_i32_files_with_options(&wv_path, &wvc_path, &pcm, &opts)
            .map_err(|e| format!("Hybrid file write: {}", e.message()))?;
        let (_, file_lossy) = decode_wavpack_bytes_to_i32(&wv, &aq)
            .map_err(|e| format!("Hybrid bridge .wv: {}", e.message()))?;
        if file_lossy != lossy {
            return Err(String::from("Hybrid bridge .wv 出力不一致"));
        }
        let (_, file_exact) = decode_wavpack_files_with_correction_to_i32(&wv_path, &wvc_path, &aq)
            .map_err(|e| format!("Hybrid file .wv+.wvc read: {}", e.message()))?;
        if file_exact != pcm {
            return Err(format!("Hybrid({bps}) ファイルペア完全可逆不一致"));
        }
    }
    Ok(())
}

/// Hybrid `.wv + .wvc` 同期シーク精度 ＆ ブロック不整合拒否検証です。
pub fn test_wavpack_hybrid_seek_and_mismatch_defense() -> Result<(), String> {
    let quota = CodecQuota::new();
    let pcm = gen_stereo_i32(280, 16);
    let opts = WavPackEncodeOptions::new(48_000, 2)
        .with_bits_per_sample(16)
        .with_mode(WavPackEncodeMode::hybrid_bps(8.0, false))
        .with_block_frames(64);
    let (wv, mut wvc) = encode_wavpack_hybrid_pair_i32(&pcm, &opts)
        .map_err(|e| format!("Hybrid seek encode: {}", e.message()))?;

    let mut dec =
        WavPackCorrectionDecoder::open(SliceReader::new(&wv), SliceReader::new(&wvc), &quota)
            .map_err(|e| format!("Hybrid corr open: {}", e.message()))?;
    for target in [0u64, 3, 63, 64, 65, 128, 250, 279, 280] {
        let moved = dec
            .seek_to_frame(target)
            .map_err(|e| format!("Hybrid seek({target}): {}", e.message()))?;
        if moved != target {
            return Err(format!("Hybrid seek({target}) 到達位置不一致: {moved}"));
        }
        let mut buf = [0i32; 16];
        let n = dec
            .decode_i32(&mut buf)
            .map_err(|e| format!("Hybrid seek({target}) decode: {}", e.message()))?;
        let exp = (280u64).saturating_sub(target).min(8) as usize;
        let s = (target as usize).saturating_mul(2);
        let e = s.saturating_add(exp.saturating_mul(2));
        if n != exp || buf.get(..exp.saturating_mul(2)) != pcm.get(s..e) {
            return Err(format!("Hybrid seek({target}) 復元波形不一致"));
        }
    }

    // .wvc の block_index 改ざんによる不整合拒否
    if let Some(b) = wvc.get_mut(16) {
        *b ^= 0x01;
    }
    if decode_wavpack_with_correction_i32(&wv, &wvc, &quota).is_ok() {
        return Err(String::from(
            ".wv / .wvc block_index 不整合が拒否されません",
        ));
    }
    Ok(())
}

/// Hybrid `.wv` / `.wvc` の 3 環境完全一致ダイジェスト検証です。
pub fn test_wavpack_hybrid_three_env_deterministic_digests() -> Result<(), String> {
    let quota = CodecQuota::new();
    let pcm = gen_stereo_i32(256, 24);
    let opts = WavPackEncodeOptions::new(48_000, 2)
        .with_bits_per_sample(24)
        .with_mode(WavPackEncodeMode::hybrid_bps(10.0, true))
        .with_block_frames(64);
    let (wv, wvc) = encode_wavpack_hybrid_pair_i32(&pcm, &opts)
        .map_err(|e| format!("Hybrid digest encode: {}", e.message()))?;
    let (_, lossy) = decode_wavpack_i32(&wv, &quota)
        .map_err(|e| format!("Hybrid digest .wv: {}", e.message()))?;
    let (_, exact) = decode_wavpack_with_correction_i32(&wv, &wvc, &quota)
        .map_err(|e| format!("Hybrid digest .wvc: {}", e.message()))?;
    if exact != pcm {
        return Err(String::from("Hybrid digest 完全可逆一致失敗"));
    }
    let wv_crc = Crc32::hash_to_u32(&wv);
    let wvc_crc = Crc32::hash_to_u32(&wvc);
    let wv_xxh = XxHash64::hash_to_u64(&wv);
    let wvc_xxh = XxHash64::hash_to_u64(&wvc);
    let lossy_xxh = hash_i32_xxh64(&lossy);
    Console::write_line(&format!(
        "  INFO: WAVPACK_HYBRID wv_len={} wvc_len={} wv_crc=0x{wv_crc:08X} wvc_crc=0x{wvc_crc:08X} wv_xxh=0x{wv_xxh:016X} wvc_xxh=0x{wvc_xxh:016X} lossy_xxh=0x{lossy_xxh:016X}",
        wv.len(),
        wvc.len()
    ));
    const EXP_WV_LEN: usize = 1_138;
    const EXP_WVC_LEN: usize = 1_544;
    const EXP_WV_CRC: u32 = 0xECBA_ACE5;
    const EXP_WVC_CRC: u32 = 0xBC1C_9F63;
    const EXP_WV_XXH: u64 = 0xAFE8_601F_51A8_B535;
    const EXP_WVC_XXH: u64 = 0xEFFC_2497_F97E_C310;
    const EXP_LOSSY_XXH: u64 = 0x5AA6_1E0D_3D30_490B;
    if wv.len() != EXP_WV_LEN
        || wvc.len() != EXP_WVC_LEN
        || wv_crc != EXP_WV_CRC
        || wvc_crc != EXP_WVC_CRC
        || wv_xxh != EXP_WV_XXH
        || wvc_xxh != EXP_WVC_XXH
        || lossy_xxh != EXP_LOSSY_XXH
    {
        return Err(String::from("WavPack Hybrid ダイジェスト不一致"));
    }
    Ok(())
}
