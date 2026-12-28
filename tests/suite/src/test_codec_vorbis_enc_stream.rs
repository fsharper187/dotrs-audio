//! Ogg Vorbis I エンコーダストリーム検証（ギャップレス・過渡切替・シーク・ループ・異常系・0 ULP ダイジェスト）です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs::System::MathF;
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AudioDecoder, AudioEncoder, CodecQuota, ContainerFormat, OggStreamCodec, OggVorbisEncoder,
    SliceReader, VecWriter, VorbisBlockMode, VorbisDecoder, VorbisEncodeOptions,
    decode_vorbis_bytes_f32_with_loop, decode_vorbis_file_with_loop, encode_vorbis_bytes,
    encode_vorbis_bytes_f32, encode_vorbis_bytes_f64, encode_vorbis_bytes_i16,
    encode_vorbis_bytes_i32, encode_vorbis_file, open_decoder_from_bytes, probe_container,
    probe_ogg_header_codec, write_vorbis_file_with_options,
};

fn digest_bytes(data: &[u8]) -> (u32, u64) {
    (Crc32::hash_to_u32(data), XxHash64::hash_to_u64(data))
}

fn digest_f32(samples: &[f32]) -> (u32, u64) {
    let mut bytes = Vec::with_capacity(samples.len().saturating_mul(4));
    for &s in samples {
        bytes.extend_from_slice(&s.to_bits().to_le_bytes());
    }
    digest_bytes(&bytes)
}

fn make_transient_music(sample_rate: u32, channels: usize, frames: usize) -> Vec<f32> {
    let sr_f = sample_rate as f32;
    let mut out = Vec::with_capacity(frames.saturating_mul(channels));
    for i in 0..frames {
        let t = (i as f32) / sr_f;
        let base = if i < 2_048 {
            0.0f32
        } else if i < 2_560 {
            let local = i.saturating_sub(2_048) as f32;
            let env = MathF::exp(-local / 180.0f32);
            if ((i / 16) & 1) == 0 {
                0.75f32 * env
            } else {
                -0.75f32 * env
            }
        } else {
            let decay = if frames > 1_024 && i > frames.saturating_sub(1_024) {
                (frames.saturating_sub(i) as f32) / 1_024.0f32
            } else {
                1.0f32
            };
            decay
                * (0.35f32 * MathF::sin(MathF::TAU * 440.0f32 * t)
                    + 0.20f32 * MathF::sin(MathF::TAU * 880.0f32 * t + 0.3f32))
        };
        for c in 0..channels {
            let sign = if c == 0 { 1.0f32 } else { 0.85f32 };
            out.push((base * sign).clamp(-0.95f32, 0.95f32));
        }
    }
    out
}

/// サンプル精度ギャップレス総フレーム数一致（0..=12345・分割投入・i16/i32/f64 経路）を検証します。
pub fn test_vorbis_gapless_exact_frame_counts_and_chunking() -> Result<(), String> {
    let quota = CodecQuota::new();
    let opts = VorbisEncodeOptions::new();
    let counts: [usize; 8] = [0, 1, 17, 128, 256, 1_024, 2_049, 12_345];

    for &count in &counts {
        let mut pcm = Vec::with_capacity(count.saturating_mul(2));
        for i in 0..count {
            let t = (i as f32) / 48_000.0f32;
            pcm.push(0.4f32 * MathF::sin(MathF::TAU * 440.0f32 * t));
            pcm.push(0.35f32 * MathF::sin(MathF::TAU * 660.0f32 * t + 0.2f32));
        }

        // ストリーミング分割投入
        let mut writer = VecWriter::new(4 * 1024 * 1024);
        {
            let mut enc = OggVorbisEncoder::create(&mut writer, 48_000, 2, &opts)
                .map_err(|e| format!("enc create 失敗 ({count}f): {}", e.message()))?;
            let mut off = 0usize;
            let chunk_frames = 313usize;
            while off < pcm.len() {
                let end = off
                    .saturating_add(chunk_frames.saturating_mul(2))
                    .min(pcm.len());
                if let Some(chunk) = pcm.get(off..end) {
                    let _ = enc
                        .encode_frames_f32(chunk)
                        .map_err(|e| format!("分割 encode 失敗: {}", e.message()))?;
                }
                off = end;
            }
            let info = enc
                .finalize()
                .map_err(|e| format!("finalize 失敗 ({count}f): {}", e.message()))?;
            if info.total_frames != Some(count as u64) {
                return Err(format!(
                    "finalize total_frames 不一致: got={:?} exp={count}",
                    info.total_frames
                ));
            }
        }
        let ogg = writer.into_vec();

        // VorbisDecoder & open_decoder_from_bytes 自動判別の双方で確認
        let (info, _loop_info, decoded) = decode_vorbis_bytes_f32_with_loop(&ogg, &quota)
            .map_err(|e| format!("デコード失敗 ({count}f): {}", e.message()))?;
        let got_frames = decoded.len() / 2;
        if got_frames != count || info.total_frames != Some(count as u64) {
            return Err(format!(
                "ギャップレス総フレーム数不一致: got={got_frames} info={:?} exp={count}",
                info.total_frames
            ));
        }
        let mut dyn_dec = open_decoder_from_bytes(&ogg, &quota)
            .map_err(|e| format!("open_decoder_from_bytes 失敗: {}", e.message()))?;
        let mut dyn_frames = 0usize;
        let mut buf = [0.0f32; 256];
        loop {
            let n = dyn_dec
                .decode_frames_f32(&mut buf)
                .map_err(|_| String::from("dyn_dec decode 失敗"))?;
            if n == 0 {
                break;
            }
            dyn_frames = dyn_frames.saturating_add(n);
        }
        if dyn_frames != count {
            return Err(format!(
                "自動判別デコード総フレーム数不一致: got={dyn_frames} exp={count}"
            ));
        }
    }

    // i16 / i32 / f64 一括エンコード経路確認
    let pcm_i16: Vec<i16> = (0..512).map(|i| ((i * 37) % 10_000) as i16).collect();
    let ogg_i16 = encode_vorbis_bytes_i16(&pcm_i16, 48_000, 1, &opts)
        .map_err(|_| String::from("encode_vorbis_bytes_i16 失敗"))?;
    let (_, _, dec_i16) = decode_vorbis_bytes_f32_with_loop(&ogg_i16, &quota)
        .map_err(|_| String::from("i16 復号失敗"))?;
    if dec_i16.len() != 512 {
        return Err(String::from("i16 経路往復フレーム数不一致"));
    }

    let pcm_i32: Vec<i32> = (0..512)
        .map(|i| ((i * 12_345) % 100_000_000) as i32)
        .collect();
    let ogg_i32 = encode_vorbis_bytes_i32(&pcm_i32, 48_000, 1, &opts)
        .map_err(|_| String::from("encode_vorbis_bytes_i32 失敗"))?;
    let (_, _, dec_i32) = decode_vorbis_bytes_f32_with_loop(&ogg_i32, &quota)
        .map_err(|_| String::from("i32 復号失敗"))?;
    if dec_i32.len() != 512 {
        return Err(String::from("i32 経路往復フレーム数不一致"));
    }

    let pcm_f64: Vec<f64> = (0..512).map(|i| (i as f64) * 0.0005).collect();
    let ogg_f64 = encode_vorbis_bytes_f64(&pcm_f64, 48_000, 1, &opts)
        .map_err(|_| String::from("encode_vorbis_bytes_f64 失敗"))?;
    let (_, _, dec_f64) = decode_vorbis_bytes_f32_with_loop(&ogg_f64, &quota)
        .map_err(|_| String::from("f64 復号失敗"))?;
    if dec_f64.len() != 512 {
        return Err(String::from("f64 経路往復フレーム数不一致"));
    }
    Ok(())
}

/// 過渡アタックでの短長ブロック自動切替および複数ページ跨ぎ 0 ULP シークを検証します。
pub fn test_vorbis_transient_block_switching_and_seeking() -> Result<(), String> {
    let quota = CodecQuota::new();
    let sig = make_transient_music(48_000, 2, 16_384);
    let opts = VorbisEncodeOptions::new()
        .with_quality(0.5f32)
        .with_block_mode(VorbisBlockMode::Auto)
        .with_max_page_payload_bytes(512);

    let mut writer = VecWriter::new(4 * 1024 * 1024);
    let (short_cnt, long_cnt) = {
        let mut enc = OggVorbisEncoder::create(&mut writer, 48_000, 2, &opts)
            .map_err(|_| String::from("過渡テスト enc create 失敗"))?;
        let _ = enc
            .encode_frames_f32(&sig)
            .map_err(|_| String::from("過渡テスト encode 失敗"))?;
        let _ = enc
            .finalize()
            .map_err(|_| String::from("過渡テスト finalize 失敗"))?;
        (enc.short_blocks_emitted(), enc.long_blocks_emitted())
    };
    if short_cnt == 0 || long_cnt == 0 {
        return Err(format!(
            "短長ブロック自動切替が発生していません: short={short_cnt} long={long_cnt}"
        ));
    }

    let ogg = writer.into_vec();
    let (_, _, full_pcm) = decode_vorbis_bytes_f32_with_loop(&ogg, &quota)
        .map_err(|_| String::from("シーク基準全復号失敗"))?;
    let total = (full_pcm.len() / 2) as u64;

    let mut dec = VorbisDecoder::open_with_quota(SliceReader::new(&ogg), quota)
        .map_err(|_| String::from("シーク用 open 失敗"))?;
    for target in [
        0u64,
        1,
        512,
        2_100,
        5_000,
        9_999,
        total.saturating_sub(64),
        total.saturating_sub(1),
        total,
        total.saturating_add(1_000),
    ] {
        let landed = dec
            .seek_to_frame(target)
            .map_err(|e| format!("seek_to_frame({target}) 失敗: {}", e.message()))?;
        let exp_landed = target.min(total);
        if landed != exp_landed {
            return Err(format!(
                "seek({target}) 着地不一致: got={landed} exp={exp_landed}"
            ));
        }
        let mut buf = [0.0f32; 64];
        let n = dec
            .decode_frames_f32(&mut buf)
            .map_err(|_| format!("seek({target}) 後 decode 失敗"))?;
        let start = (exp_landed as usize).saturating_mul(2);
        let end = start.saturating_add(n.saturating_mul(2));
        let exp_slice = full_pcm.get(start..end).unwrap_or(&[]);
        let got_slice = buf.get(..n.saturating_mul(2)).unwrap_or(&[]);
        if got_slice.len() != exp_slice.len() {
            return Err(format!("seek({target}) 後サンプル数不一致"));
        }
        for (&g, &e) in got_slice.iter().zip(exp_slice.iter()) {
            if g.to_bits() != e.to_bits() {
                return Err(format!(
                    "seek({target}) 後波形が通し復号と 0 ULP 一致しません: got={g} exp={e}"
                ));
            }
        }
    }
    Ok(())
}

/// VorbisComment・ループタグ・ファサード＆ファイル I/O・安全弁・異常系拒否を検証します。
pub fn test_vorbis_comments_loop_tags_facade_file_and_defense() -> Result<(), String> {
    let aq = AudioQuota::new();
    let quota = CodecQuota::new();
    let pcm = make_transient_music(48_000, 2, 4_096);

    // 1. コメント＋LOOPLENGTH／LOOPEND 往復
    let opts_len = VorbisEncodeOptions::new()
        .with_comment("TITLE", "Battle Theme")
        .with_comment("ARTIST", "dotrs")
        .with_loop_region(1_000, 2_048);
    let ogg_len = encode_vorbis_bytes_f32(&pcm, 48_000, 2, &opts_len)
        .map_err(|_| String::from("LOOPLENGTH 往復エンコード失敗"))?;
    if probe_container(&ogg_len) != ContainerFormat::Ogg
        || probe_ogg_header_codec(&ogg_len) != OggStreamCodec::Vorbis
    {
        return Err(String::from("コンテナ／BOS プローブ判定不一致"));
    }
    let dec_len = VorbisDecoder::open_with_quota(SliceReader::new(&ogg_len), quota)
        .map_err(|_| String::from("LOOPLENGTH open 失敗"))?;
    if dec_len.comments().get_first("TITLE") != Some("Battle Theme")
        || dec_len.comments().get_first("ARTIST") != Some("dotrs")
        || dec_len
            .loop_info()
            .map(|l| (l.start_frame, l.length_frames, l.end_frame))
            != Some((1_000, Some(2_048), Some(3_048)))
    {
        return Err(String::from("コメントまたは LOOPLENGTH が一致しません"));
    }

    let opts_end = VorbisEncodeOptions::new().with_loop_points(500, 3_500);
    let ogg_end = encode_vorbis_bytes_f32(&pcm, 48_000, 2, &opts_end)
        .map_err(|_| String::from("LOOPEND 往復エンコード失敗"))?;
    let dec_end = VorbisDecoder::open_with_quota(SliceReader::new(&ogg_end), quota)
        .map_err(|_| String::from("LOOPEND open 失敗"))?;
    if dec_end
        .loop_info()
        .map(|l| (l.start_frame, l.end_frame, l.length_frames))
        != Some((500, Some(3_500), Some(3_000)))
    {
        return Err(String::from("LOOPEND が一致しません"));
    }

    // 2. ファサード API ＆ TempDirectory ファイル往復
    let f_bytes = encode_vorbis_bytes(&pcm, 48_000, 2, &aq)
        .map_err(|e| format!("encode_vorbis_bytes 失敗: {}", e.message()))?;
    if f_bytes.is_empty() {
        return Err(String::from("encode_vorbis_bytes 出力が空です"));
    }
    let temp = TempDirectory::create().map_err(|_| String::from("TempDirectory 作成失敗"))?;
    let p1 = temp.path().join("facade_default.ogg");
    encode_vorbis_file(&p1, &pcm, 48_000, 2, &aq)
        .map_err(|e| format!("encode_vorbis_file 失敗: {}", e.message()))?;
    let (info1, _l1, out1) = decode_vorbis_file_with_loop(&p1, &aq)
        .map_err(|e| format!("decode_vorbis_file_with_loop 失敗: {}", e.message()))?;
    if info1.total_frames != Some(4_096) || out1.len() != pcm.len() {
        return Err(String::from("facade default ファイル往復不一致"));
    }
    let p2 = temp.path().join("facade_opts.ogg");
    write_vorbis_file_with_options(&p2, &pcm, 48_000, 2, &opts_len, &aq)
        .map_err(|e| format!("write_vorbis_file_with_options 失敗: {}", e.message()))?;
    let (_, l2, out2) = decode_vorbis_file_with_loop(&p2, &aq)
        .map_err(|_| String::from("facade opts ファイル復号失敗"))?;
    if l2.map(|l| l.start_frame) != Some(1_000) || out2.len() != pcm.len() {
        return Err(String::from("facade opts ファイル往復不一致"));
    }

    // 3. 安全弁（NaN / ±Inf / ±3.0 クランプ）
    let mut dirty = vec![0.0f32; 512];
    for (i, slot) in dirty.iter_mut().enumerate() {
        *slot = match i % 5 {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => 3.0f32,
            _ => -3.0f32,
        };
    }
    let ogg_dirty = encode_vorbis_bytes_f32(&dirty, 48_000, 1, &VorbisEncodeOptions::new())
        .map_err(|_| String::from("非有限サンプル安全弁エンコード失敗"))?;
    let (_, _, dec_dirty) = decode_vorbis_bytes_f32_with_loop(&ogg_dirty, &quota)
        .map_err(|_| String::from("非有限サンプル復号失敗"))?;
    if !dec_dirty
        .iter()
        .all(|v| v.is_finite() && (-1.0f32..=1.0f32).contains(v))
    {
        return Err(String::from(
            "復号波形に非有限値または範囲外値が含まれています",
        ));
    }

    // 4. 不正パラメータ・Quota 超過・finalize 後二重書き込み拒否
    let base = VorbisEncodeOptions::new();
    if encode_vorbis_bytes_f32(&[0.0; 128], 48_000, 0, &base).is_ok()
        || encode_vorbis_bytes_f32(&[0.0; 128], 48_000, 9, &base).is_ok()
        || encode_vorbis_bytes_f32(&[0.0; 128], 0, 1, &base).is_ok()
        || encode_vorbis_bytes_f32(
            &[0.0; 128],
            48_000,
            1,
            &VorbisEncodeOptions::new().with_quality(1.5f32),
        )
        .is_ok()
        || encode_vorbis_bytes_f32(
            &[0.0; 128],
            48_000,
            1,
            &VorbisEncodeOptions::new().with_fixed_blocksize(100),
        )
        .is_ok()
        || encode_vorbis_bytes_f32(
            &[0.0; 128],
            48_000,
            1,
            &VorbisEncodeOptions::new().with_quota(CodecQuota::new().with_max_frames(10)),
        )
        .is_ok()
        || encode_vorbis_bytes_f32(
            &[0.0; 128],
            48_000,
            1,
            &VorbisEncodeOptions::new()
                .with_vendor("V".repeat(128))
                .with_quota(CodecQuota::new().with_max_metadata_bytes(32)),
        )
        .is_ok()
    {
        return Err(String::from(
            "不正パラメータまたは Quota 超過が拒否されません",
        ));
    }

    let mut w = VecWriter::new(65_536);
    let mut fin_enc = OggVorbisEncoder::create(&mut w, 48_000, 1, &base)
        .map_err(|_| String::from("二重 finalize テスト create 失敗"))?;
    let _ = fin_enc
        .finalize()
        .map_err(|_| String::from("初回 finalize 失敗"))?;
    if fin_enc.encode_frames_f32(&[0.0f32; 8]).is_ok() || fin_enc.finalize().is_ok() {
        return Err(String::from(
            "finalize 後の書き込みまたは再 finalize が拒否されません",
        ));
    }
    Ok(())
}

/// 代表テスト音源（ステレオ過渡＋楽音・ループタグ付）の 3 環境 0 ULP 完全一致ダイジェスト検証です。
pub fn test_vorbis_encoder_three_env_zero_ulp_digests() -> Result<(), String> {
    let quota = CodecQuota::new();
    let sig = make_transient_music(48_000, 2, 8_192);
    let opts = VorbisEncodeOptions::new()
        .with_quality(0.5f32)
        .with_block_mode(VorbisBlockMode::Auto)
        .with_serial_number(0x2026_0110)
        .with_comment("TITLE", "v0.1.10 Digest")
        .with_loop_region(2_048, 4_096);

    let ogg = encode_vorbis_bytes_f32(&sig, 48_000, 2, &opts)
        .map_err(|e| format!("ダイジェスト用エンコード失敗: {}", e.message()))?;
    let (_, _, dec_pcm) = decode_vorbis_bytes_f32_with_loop(&ogg, &quota)
        .map_err(|e| format!("ダイジェスト用デコード失敗: {}", e.message()))?;

    let d_enc = digest_bytes(&ogg);
    let d_dec = digest_f32(&dec_pcm);
    Console::write_line(&format!(
        "  INFO: VORBIS_ENC bytes={} enc=(crc32=0x{:08X}, xxh64=0x{:016X}) dec=(crc32=0x{:08X}, xxh64=0x{:016X})",
        ogg.len(),
        d_enc.0,
        d_enc.1,
        d_dec.0,
        d_dec.1
    ));

    const EXP_ENC: (u32, u64) = (0x7E1C_3FB7, 0xCB89_1209_50BB_489F);
    const EXP_DEC: (u32, u64) = (0xE8E5_7CC3, 0xF500_B98A_A1DF_2AD0);
    if d_enc != EXP_ENC || d_dec != EXP_DEC {
        return Err(String::from(
            "Vorbis エンコーダダイジェスト確定値が必要です",
        ));
    }
    Ok(())
}
