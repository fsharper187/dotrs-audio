//! CAF（Apple Core Audio Format）往復・pakt varint・シーク・data=-1・3環境ダイジェスト検証です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs::System::Math;
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AlacEncodeOptions, AudioDecoder, CafDecoder, CafEncodeOptions, CodecQuota, ContainerFormat,
    SliceReader, WaveSampleEncoding, decode_caf_bytes_to_f32, decode_caf_bytes_to_i32,
    decode_caf_file_to_i32, decode_caf_i32, encode_caf_bytes_f32, encode_caf_i32,
    encode_caf_varint_u64, open_decoder_from_bytes, probe_container, read_caf_varint_u64,
    write_caf_i32_file_with_options,
};

fn gen_stereo_i32(frames: usize, bps: u8) -> Vec<i32> {
    let amp = if bps >= 32 {
        800_000_000.0
    } else {
        ((1u64 << (bps.saturating_sub(2) as u32)) as f64) * 0.8
    };
    let mut out = Vec::with_capacity(frames.saturating_mul(2));
    for i in 0..frames {
        let t = i as f64;
        let l = 0.65 * Math::sin(t * 0.047) + 0.25 * Math::sin(t * 0.119);
        let r = 0.60 * Math::sin(t * 0.047 + 0.15) + 0.30 * Math::sin(t * 0.119 - 0.09);
        out.push(Math::round(l * amp) as i32);
        out.push(Math::round(r * amp) as i32);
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

/// CAF `pakt` 7-bit BE varint 境界値、ALAC 16/20/24/32-bit 往復、LPCM 全形式往復検証です。
pub fn test_caf_varint_alac_and_lpcm_roundtrip() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. pakt 7-bit BE varint 境界値往復
    for val in [
        0u64,
        1,
        127,
        128,
        16_383,
        16_384,
        2_097_151,
        2_097_152,
        u32::MAX as u64,
    ] {
        let mut buf = Vec::new();
        encode_caf_varint_u64(val, &mut buf);
        let mut pos = 0usize;
        let got = read_caf_varint_u64(&buf, &mut pos)
            .map_err(|e| format!("varint({val}): {}", e.message()))?;
        if got != val || pos != buf.len() {
            return Err(format!("varint({val}) 往復不一致: got={got}"));
        }
    }

    // 2. CAF ALAC 16/20/24/32-bit + 複数パケット + 端数最終フレーム + info
    let frames = 300usize;
    let alac_opts = AlacEncodeOptions::new().with_frame_length(64);
    for bps in [16u8, 20, 24, 32] {
        let pcm = gen_stereo_i32(frames, bps);
        let opts = CafEncodeOptions::new(48_000, 2)
            .with_alac_bit_depth(bps)
            .with_alac_options(alac_opts)
            .with_info("title", "caf-test")
            .with_quota(quota);
        let caf = encode_caf_i32(&pcm, &opts)
            .map_err(|e| format!("CAF ALAC({bps}) encode: {}", e.message()))?;
        if probe_container(&caf) != ContainerFormat::Caf {
            return Err(String::from("probe_container が Caf を返しません"));
        }
        let (info, dec_pcm) = decode_caf_i32(&caf, &quota)
            .map_err(|e| format!("CAF ALAC({bps}) decode: {}", e.message()))?;
        if info.total_frames != Some(frames as u64) || dec_pcm != pcm {
            return Err(format!("CAF ALAC({bps}) 完全可逆不一致"));
        }
    }

    // 3. CAF LPCM 全 11 形式往復
    let wave: Vec<f32> = (0..128)
        .map(|i| (Math::sin((i as f64) * 0.1) * 0.7) as f32)
        .collect();
    for enc in [
        WaveSampleEncoding::LpcmI8,
        WaveSampleEncoding::LpcmI16Be,
        WaveSampleEncoding::LpcmI16Le,
        WaveSampleEncoding::LpcmI24Be,
        WaveSampleEncoding::LpcmI24Le,
        WaveSampleEncoding::LpcmI32Be,
        WaveSampleEncoding::LpcmI32Le,
        WaveSampleEncoding::IeeeFloat32Be,
        WaveSampleEncoding::IeeeFloat32Le,
        WaveSampleEncoding::IeeeFloat64Be,
        WaveSampleEncoding::IeeeFloat64Le,
    ] {
        let opts = CafEncodeOptions::new(44_100, 2)
            .with_lpcm_encoding(enc)
            .with_quota(quota);
        let caf = encode_caf_bytes_f32(&wave, &opts)
            .map_err(|e| format!("CAF LPCM({enc:?}) encode: {}", e.message()))?;
        let mut dec = open_decoder_from_bytes(&caf, &quota)
            .map_err(|e| format!("CAF LPCM({enc:?}) open: {}", e.message()))?;
        let mut out = vec![0.0f32; wave.len()];
        let got = dec
            .decode_frames_f32(&mut out)
            .map_err(|e| format!("CAF LPCM({enc:?}) decode: {}", e.message()))?;
        if got != 64 {
            return Err(format!("CAF LPCM({enc:?}) フレーム数不一致: {got}"));
        }
    }
    Ok(())
}

/// CAF シーク精度・`data size == -1`・`mPrimingFrames` トリミング・ファイル往復検証です。
pub fn test_caf_seek_eof_data_priming_and_file_bridge() -> Result<(), String> {
    let quota = CodecQuota::new();
    let aq = AudioQuota::new();
    let frames = 200usize;
    let pcm = gen_stereo_i32(frames, 24);
    let alac_opts = AlacEncodeOptions::new().with_frame_length(64);
    let opts = CafEncodeOptions::new(48_000, 2)
        .with_alac_bit_depth(24)
        .with_alac_options(alac_opts)
        .with_info("artist", "dotrs-audio");
    let caf = encode_caf_i32(&pcm, &opts).map_err(|e| format!("CAF encode: {}", e.message()))?;

    // サンプル精度シーク
    let mut dec = CafDecoder::open(SliceReader::new(&caf), &quota)
        .map_err(|e| format!("CAF open: {}", e.message()))?;
    for target in [0u64, 1, 63, 64, 65, 128, 199, 200] {
        let moved = dec
            .seek_to_frame(target)
            .map_err(|e| format!("CAF seek({target}): {}", e.message()))?;
        if moved != target {
            return Err(format!("CAF seek({target}) 位置不一致: {moved}"));
        }
        let mut buf = [0i32; 16];
        let n = dec
            .decode_i32(&mut buf)
            .map_err(|e| format!("CAF seek({target}) decode: {}", e.message()))?;
        let exp = (frames as u64).saturating_sub(target).min(8) as usize;
        let s = (target as usize).saturating_mul(2);
        let e = s.saturating_add(exp.saturating_mul(2));
        if n != exp || buf.get(..exp.saturating_mul(2)) != pcm.get(s..e) {
            return Err(format!("CAF seek({target}) 波形不一致"));
        }
    }

    // data chunk size == -1（EOF 終端）：ALAC (caff + desc + kuki + pakt + data(size=-1)) & LPCM
    let mut alac_eof = Vec::new();
    let mut cur_off = 8usize;
    if let Some(hdr) = caf.get(0..8) {
        alac_eof.extend_from_slice(hdr);
    }
    let mut data_chunk_bytes: Option<Vec<u8>> = None;
    let mut pakt_chunk_bytes: Option<Vec<u8>> = None;
    while cur_off.saturating_add(12) <= caf.len() {
        let Some(chdr) = caf.get(cur_off..cur_off.saturating_add(12)) else {
            break;
        };
        let ctype = chdr.get(0..4).unwrap_or(&[]);
        let sz_slice = chdr.get(4..12).unwrap_or(&[]);
        let csz = match *sz_slice {
            [b0, b1, b2, b3, b4, b5, b6, b7] => {
                i64::from_be_bytes([b0, b1, b2, b3, b4, b5, b6, b7])
            }
            _ => break,
        };
        if csz < 0 {
            break;
        }
        let end = cur_off.saturating_add(12).saturating_add(csz as usize);
        let Some(full) = caf.get(cur_off..end) else {
            break;
        };
        if ctype == b"data" {
            let mut dc = full.to_vec();
            if let Some(d) = dc.get_mut(4..12) {
                d.copy_from_slice(&(-1i64).to_be_bytes());
            }
            data_chunk_bytes = Some(dc);
        } else if ctype == b"pakt" {
            pakt_chunk_bytes = Some(full.to_vec());
        } else {
            alac_eof.extend_from_slice(full);
        }
        cur_off = end;
    }
    if let Some(pakt_b) = pakt_chunk_bytes {
        alac_eof.extend_from_slice(&pakt_b);
    }
    if let Some(data_b) = data_chunk_bytes {
        alac_eof.extend_from_slice(&data_b);
    }
    let (alac_eof_info, alac_eof_pcm) = decode_caf_i32(&alac_eof, &quota)
        .map_err(|e| format!("CAF ALAC data=-1 decode: {}", e.message()))?;
    if alac_eof_info.total_frames != Some(frames as u64) || alac_eof_pcm != pcm {
        return Err(String::from("CAF ALAC data=-1 復号波形不一致"));
    }

    let lpcm_caf = encode_caf_bytes_f32(
        &[0.0f32, 0.25, -0.25, 0.5],
        &CafEncodeOptions::new(48_000, 2).with_lpcm_encoding(WaveSampleEncoding::LpcmI16Be),
    )
    .map_err(|e| format!("CAF LPCM encode: {}", e.message()))?;
    let mut lpcm_eof = lpcm_caf;
    if let Some(pos) = lpcm_eof.windows(4).position(|w| w == b"data") {
        let sz_pos = pos.saturating_add(4);
        if let Some(d) = lpcm_eof.get_mut(sz_pos..sz_pos.saturating_add(8)) {
            d.copy_from_slice(&(-1i64).to_be_bytes());
        }
    }
    let (eof_info, eof_pcm) = decode_caf_bytes_to_f32(&lpcm_eof, &aq)
        .map_err(|e| format!("CAF LPCM data=-1 decode: {}", e.message()))?;
    if eof_info.total_frames != Some(2) || eof_pcm.len() != 4 {
        return Err(String::from("CAF LPCM data=-1 復号フレーム数不一致"));
    }

    // mPrimingFrames = 10, mNumberValidFrames = 100 のトリミング確認
    let mut caf_trim = caf.clone();
    if let Some(p_pos) = caf_trim.windows(4).position(|w| w == b"pakt") {
        let body = p_pos.saturating_add(12);
        if let Some(d) = caf_trim.get_mut(body.saturating_add(8)..body.saturating_add(16)) {
            d.copy_from_slice(&100i64.to_be_bytes());
        }
        if let Some(d) = caf_trim.get_mut(body.saturating_add(16)..body.saturating_add(20)) {
            d.copy_from_slice(&10i32.to_be_bytes());
        }
    }
    let (trim_info, trim_pcm) = decode_caf_bytes_to_i32(&caf_trim, &aq)
        .map_err(|e| format!("CAF priming decode: {}", e.message()))?;
    if trim_info.total_frames != Some(100) || trim_pcm.get(..) != pcm.get(20..220) {
        return Err(String::from("CAF mPrimingFrames トリミング不一致"));
    }

    // TempDirectory ファイル往復
    let temp = TempDirectory::create().map_err(|_| String::from("TempDirectory 作成失敗"))?;
    let path = temp.path().join("roundtrip.caf");
    write_caf_i32_file_with_options(&path, &pcm, &opts)
        .map_err(|e| format!("CAF file write: {}", e.message()))?;
    let (_, file_dec) = decode_caf_file_to_i32(&path, &aq)
        .map_err(|e| format!("CAF file read: {}", e.message()))?;
    if file_dec != pcm {
        return Err(String::from("CAF ファイル往復波形不一致"));
    }

    // 異常ヘッダ拒否
    if CafDecoder::open(SliceReader::new(b"caff\x00\x02\x00\x00"), &quota).is_ok() {
        return Err(String::from("CAF version=2 が拒否されません"));
    }
    Ok(())
}

/// CAF ALAC の 3 環境完全一致ダイジェスト検証です。
pub fn test_caf_three_env_deterministic_digests() -> Result<(), String> {
    let quota = CodecQuota::new();
    let pcm = gen_stereo_i32(256, 24);
    let opts = CafEncodeOptions::new(48_000, 2)
        .with_alac_bit_depth(24)
        .with_alac_options(AlacEncodeOptions::new().with_frame_length(64))
        .with_info("title", "v0.1.11-caf-digest");
    let caf =
        encode_caf_i32(&pcm, &opts).map_err(|e| format!("CAF digest encode: {}", e.message()))?;
    let (_, dec) =
        decode_caf_i32(&caf, &quota).map_err(|e| format!("CAF digest decode: {}", e.message()))?;
    if dec != pcm {
        return Err(String::from("CAF digest 可逆一致失敗"));
    }

    let crc = Crc32::hash_to_u32(&caf);
    let xxh_b = XxHash64::hash_to_u64(&caf);
    let xxh_s = hash_i32_xxh64(&dec);
    Console::write_line(&format!(
        "  INFO: CAF_ALAC len={} crc32=0x{crc:08X} bytes_xxh64=0x{xxh_b:016X} i32_xxh64=0x{xxh_s:016X}",
        caf.len()
    ));

    const EXP_LEN: usize = 1_377;
    const EXP_CRC: u32 = 0xDB3E_F1BE;
    const EXP_XXH_B: u64 = 0x53C0_9ECD_C232_4636;
    const EXP_XXH_S: u64 = 0x09F0_BB5F_5C0F_CFA2;
    if caf.len() != EXP_LEN || crc != EXP_CRC || xxh_b != EXP_XXH_B || xxh_s != EXP_XXH_S {
        return Err(String::from("CAF ダイジェスト確定値が必要です"));
    }
    Ok(())
}
