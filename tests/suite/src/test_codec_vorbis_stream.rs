//! Ogg Vorbis I E2E ストリーム復号・シーク・異常系・3 環境 0 ULP ダイジェスト検証テストです。

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs::System::MathF;
use dotrs_audio::codec::{
    AudioDecoder, CodecErrorKind, CodecQuota, ContainerFormat, OggMuxOptions, OggMuxer,
    SliceReader, VecWriter, VorbisDecodeOptions, VorbisDecoder, decode_vorbis_bytes_f32,
    decode_vorbis_bytes_i16, decode_vorbis_file_with_loop, open_decoder_from_bytes, probe_bytes,
    probe_container, pump_decoder_to_stream,
};
use dotrs_audio::{AudioOutputOptions, AudioOutputStream, AudioQuota, OutputTarget};

use crate::test_codec_vorbis_synth::{
    SynthVorbisConfig, build_vorbis_stream, make_comment_packet, make_ident_packet,
    make_setup_packet,
};

fn compute_snr_db(expected: &[f32], actual: &[f32]) -> f32 {
    let n = expected.len().min(actual.len());
    let mut sig_pow = 0.0f32;
    let mut err_pow = 0.0f32;
    for (&e, &a) in expected.iter().take(n).zip(actual.iter().take(n)) {
        let diff = e - a;
        sig_pow += e * e;
        err_pow += diff * diff;
    }
    if err_pow <= 1.0e-12f32 {
        return 120.0f32;
    }
    10.0f32 * MathF::log10(sig_pow / err_pow)
}

pub fn test_vorbis_e2e_mono_stereo_coupling_and_fidelity() -> Result<(), String> {
    let quota = CodecQuota::new();

    let mono_cfg = SynthVorbisConfig {
        channels: 1,
        sample_rate: 44_100,
        exp0: 7,
        exp1: 7,
        use_floor0: false,
        residue_type: 1,
        use_coupling: false,
        hybrid_modes: false,
        partition_size: 32,
        end_limit: 64,
        max_page_payload: 512,
        serial: 1,
    };
    let mono_flags = [false; 10];
    let mono = build_vorbis_stream(&mono_cfg, &mono_flags, &["TITLE=mono"], 0, 17)?;
    let mdec = VorbisDecoder::open_with_quota(SliceReader::new(&mono.ogg_bytes), quota)
        .map_err(|e| format!("モノラル Vorbis open 失敗: {}", e.message()))?;
    if mdec.total_frames() != Some(mono.total_frames) {
        return Err(format!(
            "モノラル total_frames 不一致: got={:?} exp={}",
            mdec.total_frames(),
            mono.total_frames
        ));
    }
    let (_, m_pcm) = decode_vorbis_bytes_f32(&mono.ogg_bytes, &quota)
        .map_err(|e| format!("モノラル一括デコード失敗: {}", e.message()))?;
    if m_pcm.len() != mono.expected_pcm.len() {
        return Err(format!(
            "モノラル EOS 切り詰め長不一致: got={} exp={}",
            m_pcm.len(),
            mono.expected_pcm.len()
        ));
    }
    let m_snr = compute_snr_db(&mono.expected_pcm, &m_pcm);
    if m_snr < 35.0f32 {
        return Err(format!("モノラル復号 SNR が基準未満です: {m_snr} dB"));
    }

    let st_cfg = SynthVorbisConfig {
        channels: 2,
        sample_rate: 48_000,
        exp0: 7,
        exp1: 7,
        use_floor0: false,
        residue_type: 2,
        use_coupling: true,
        hybrid_modes: false,
        partition_size: 32,
        end_limit: 128,
        max_page_payload: 512,
        serial: 2,
    };
    let st_flags = [false; 14];
    let st = build_vorbis_stream(
        &st_cfg,
        &st_flags,
        &["LOOPSTART=128", "LOOPLENGTH=300"],
        12,
        23,
    )?;
    let mut sdec = VorbisDecoder::open_with_quota(SliceReader::new(&st.ogg_bytes), quota)
        .map_err(|e| format!("ステレオ Vorbis open 失敗: {}", e.message()))?;
    if sdec.total_frames() != Some(st.total_frames) {
        return Err(format!(
            "ステレオ total_frames 不一致: got={:?} exp={}",
            sdec.total_frames(),
            st.total_frames
        ));
    }
    let li = sdec
        .loop_info()
        .ok_or_else(|| String::from("ループ情報が取得できません"))?;
    if li.start_frame != 128 || li.length_frames != Some(300) || li.end_frame != Some(428) {
        return Err(format!("ステレオループ情報不一致: {li:?}"));
    }
    let mut s_pcm = Vec::new();
    let mut buf = [0.0f32; 64];
    loop {
        let n = sdec
            .decode_frames_f32(&mut buf)
            .map_err(|e| format!("ステレオ decode 失敗: {}", e.message()))?;
        if n == 0 {
            break;
        }
        if let Some(valid) = buf.get(..n.saturating_mul(2)) {
            s_pcm.extend_from_slice(valid);
        }
    }
    if s_pcm.len() != st.expected_pcm.len() {
        return Err(format!(
            "ステレオ復号長不一致: got={} exp={}",
            s_pcm.len(),
            st.expected_pcm.len()
        ));
    }
    let s_snr = compute_snr_db(&st.expected_pcm, &s_pcm);
    if s_snr < 35.0f32 {
        return Err(format!("ステレオ結合復号 SNR が基準未満です: {s_snr} dB"));
    }

    let mut chained = mono.ogg_bytes.clone();
    let mono2 = build_vorbis_stream(
        &SynthVorbisConfig {
            serial: 99,
            ..mono_cfg
        },
        &[false; 6],
        &[],
        0,
        0,
    )?;
    chained.extend_from_slice(&mono2.ogg_bytes);
    let mut cdec = VorbisDecoder::open_streaming_with_quota(SliceReader::new(&chained), quota)
        .map_err(|e| format!("Chained open 失敗: {}", e.message()))?;
    let mut c_frames = 0u64;
    let mut cbuf = [0.0f32; 64];
    loop {
        let n = cdec
            .decode_frames_f32(&mut cbuf)
            .map_err(|e| format!("Chained decode 失敗: {}", e.message()))?;
        if n == 0 {
            break;
        }
        c_frames = c_frames.saturating_add(n as u64);
    }
    let exp_chained = mono.total_frames.saturating_add(mono2.total_frames);
    if c_frames != exp_chained {
        return Err(format!(
            "Chained 総フレーム数不一致: got={c_frames} exp={exp_chained}"
        ));
    }
    Ok(())
}

pub fn test_vorbis_hybrid_blocks_floor0_and_residue01() -> Result<(), String> {
    let quota = CodecQuota::new();

    let hyb_cfg = SynthVorbisConfig {
        channels: 2,
        sample_rate: 48_000,
        exp0: 8,
        exp1: 11,
        use_floor0: false,
        residue_type: 2,
        use_coupling: true,
        hybrid_modes: true,
        partition_size: 32,
        end_limit: 128,
        max_page_payload: 512,
        serial: 10,
    };
    let hyb_flags = [true, false, false, true, false, false, true];
    let hyb = build_vorbis_stream(&hyb_cfg, &hyb_flags, &["MODE=hybrid"], 0, 0)?;
    let (_, hyb_pcm) = decode_vorbis_bytes_f32(&hyb.ogg_bytes, &quota)
        .map_err(|e| format!("ハイブリッド Vorbis 復号失敗: {}", e.message()))?;
    if hyb_pcm.len() != hyb.expected_pcm.len() {
        return Err(format!(
            "ハイブリッド長不一致: got={} exp={}",
            hyb_pcm.len(),
            hyb.expected_pcm.len()
        ));
    }
    let hyb_snr = compute_snr_db(&hyb.expected_pcm, &hyb_pcm);
    if hyb_snr < 35.0f32 {
        return Err(format!("長短ハイブリッド復号 SNR 不足: {hyb_snr} dB"));
    }
    let mut max_err = 0.0f32;
    for (&e, &a) in hyb.expected_pcm.iter().zip(hyb_pcm.iter()) {
        let diff = MathF::abs(e - a);
        if diff > max_err {
            max_err = diff;
        }
    }
    if max_err >= 0.05f32 {
        return Err(format!(
            "長短ハイブリッド境界に不連続誤差を検出しました: max_err={max_err}"
        ));
    }

    let f0_r0_cfg = SynthVorbisConfig {
        channels: 1,
        sample_rate: 44_100,
        exp0: 7,
        exp1: 7,
        use_floor0: true,
        residue_type: 0,
        use_coupling: false,
        hybrid_modes: false,
        partition_size: 32,
        end_limit: 64,
        max_page_payload: 512,
        serial: 11,
    };
    let f0_r0 = build_vorbis_stream(&f0_r0_cfg, &[false; 6], &[], 0, 0)?;
    let (_, f0_pcm) = decode_vorbis_bytes_f32(&f0_r0.ogg_bytes, &quota)
        .map_err(|e| format!("Floor0+Residue0 復号失敗: {}", e.message()))?;
    if f0_pcm.len() != f0_r0.expected_pcm.len() || f0_pcm.iter().all(|&v| v == 0.0f32) {
        return Err(String::from(
            "Floor0+Residue0 復号結果が不正（長さ不一致または全ゼロ）",
        ));
    }

    let f0_r1_cfg = SynthVorbisConfig {
        residue_type: 1,
        serial: 12,
        ..f0_r0_cfg
    };
    let f0_r1 = build_vorbis_stream(&f0_r1_cfg, &[false; 6], &[], 0, 0)?;
    let (_, f0_r1_pcm) = decode_vorbis_bytes_f32(&f0_r1.ogg_bytes, &quota)
        .map_err(|e| format!("Floor0+Residue1 復号失敗: {}", e.message()))?;
    if f0_r1_pcm.len() != f0_r1.expected_pcm.len() || f0_r1_pcm.iter().all(|&v| v == 0.0f32) {
        return Err(String::from(
            "Floor0+Residue1 復号結果が不正（長さ不一致または全ゼロ）",
        ));
    }
    Ok(())
}

pub fn test_vorbis_sample_accurate_seek_and_loop_jump() -> Result<(), String> {
    let quota = CodecQuota::new();
    let cfg = SynthVorbisConfig {
        channels: 2,
        sample_rate: 48_000,
        exp0: 6,
        exp1: 8,
        use_floor0: false,
        residue_type: 2,
        use_coupling: true,
        hybrid_modes: true,
        partition_size: 32,
        end_limit: 256,
        max_page_payload: 256,
        serial: 20,
    };
    let flags = [
        false, true, true, false, false, true, true, true, false, false, false, true, true, false,
        true, true, false, false, true, true,
    ];
    let st = build_vorbis_stream(&cfg, &flags, &["LOOPSTART=311", "LOOPEND=1200"], 0, 19)?;
    let (_, full_pcm) = decode_vorbis_bytes_f32(&st.ogg_bytes, &quota)
        .map_err(|e| format!("シーク基準デコード失敗: {}", e.message()))?;
    let total_frames = st.total_frames;

    let mut dec = VorbisDecoder::open_with_quota(SliceReader::new(&st.ogg_bytes), quota)
        .map_err(|e| format!("シーク用 open 失敗: {}", e.message()))?;
    let targets = [
        0u64,
        1,
        37,
        311,
        512,
        777,
        total_frames.saturating_sub(128),
        total_frames.saturating_sub(1),
        total_frames,
        total_frames.saturating_add(500),
    ];
    for target in targets {
        let landed = dec
            .seek_to_frame(target)
            .map_err(|e| format!("seek_to_frame({target}) 失敗: {}", e.message()))?;
        let exp_landed = target.min(total_frames);
        if landed != exp_landed {
            return Err(format!(
                "seek_to_frame({target}) 着地位置不一致: got={landed} exp={exp_landed}"
            ));
        }
        let mut got = [0.0f32; 64];
        let n = dec
            .decode_frames_f32(&mut got)
            .map_err(|e| format!("seek({target}) 後 decode 失敗: {}", e.message()))?;
        let start = (exp_landed as usize).saturating_mul(2);
        let end = start.saturating_add(n.saturating_mul(2));
        let exp_slice = full_pcm.get(start..end).unwrap_or(&[]);
        let got_slice = got.get(..n.saturating_mul(2)).unwrap_or(&[]);
        if got_slice.len() != exp_slice.len() {
            return Err(format!(
                "seek({target}) 後サンプル数不一致: got={} exp={}",
                got_slice.len(),
                exp_slice.len()
            ));
        }
        for (idx, (&g, &e)) in got_slice.iter().zip(exp_slice.iter()).enumerate() {
            if g.to_bits() != e.to_bits() {
                return Err(format!(
                    "seek({target}) 後 idx={idx} が通し復号と不一致: got={g} exp={e}"
                ));
            }
        }
    }
    Ok(())
}

pub fn test_vorbis_probe_file_stream_and_malicious_defense() -> Result<(), String> {
    let quota = CodecQuota::new();
    let cfg = SynthVorbisConfig {
        channels: 2,
        sample_rate: 48_000,
        exp0: 7,
        exp1: 7,
        use_floor0: false,
        residue_type: 2,
        use_coupling: true,
        hybrid_modes: false,
        partition_size: 32,
        end_limit: 128,
        max_page_payload: 512,
        serial: 30,
    };
    let st = build_vorbis_stream(&cfg, &[false; 8], &["LOOPSTART=64", "LOOPLENGTH=128"], 0, 0)?;

    if probe_container(&st.ogg_bytes) != ContainerFormat::Ogg {
        return Err(String::from("probe_container が Ogg を返しません"));
    }
    let info = probe_bytes(&st.ogg_bytes, &quota)
        .map_err(|e| format!("probe_bytes 失敗: {}", e.message()))?;
    if info.container != ContainerFormat::Ogg || info.sample_rate != 48_000 || info.channels != 2 {
        return Err(format!("probe_bytes 結果不一致: {info:?}"));
    }

    let mut dec = open_decoder_from_bytes(&st.ogg_bytes, &quota)
        .map_err(|e| format!("open_decoder_from_bytes 失敗: {}", e.message()))?;
    let stream_opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_target(OutputTarget::Memory);
    let mut stream = AudioOutputStream::create(&stream_opts)
        .map_err(|e| format!("出力ストリーム作成失敗: {}", e.message()))?;
    let pushed = pump_decoder_to_stream(dec.as_mut(), &mut stream, 128)
        .map_err(|e| format!("pump_decoder_to_stream 失敗: {}", e.message()))?;
    if pushed == 0 {
        return Err(String::from(
            "AudioOutputStream への供給フレーム数が 0 です",
        ));
    }
    stream.close();

    let temp = TempDirectory::create().map_err(|_| String::from("一時ディレクトリ作成失敗"))?;
    let ogg_path = temp.path().join("test_loop.ogg");
    dotrs::System::IO::File::write_all_bytes(&ogg_path, &st.ogg_bytes)
        .map_err(|_| String::from("一時 .ogg 書込失敗"))?;
    let (finfo, floop, fpcm) = decode_vorbis_file_with_loop(&ogg_path, &AudioQuota::new())
        .map_err(|e| format!("decode_vorbis_file_with_loop 失敗: {}", e.message()))?;
    if finfo.channels != 2 || floop.map(|l| l.start_frame) != Some(64) || fpcm.is_empty() {
        return Err(String::from("ファイルデコード結果またはループ情報が不正"));
    }

    let bad_idents: [Vec<u8>; 5] = [
        {
            let mut p = make_ident_packet(1, 44_100, 7, 7, 0);
            if let Some(s) = p.get_mut(7) {
                *s = 1;
            }
            p
        },
        make_ident_packet(1, 44_100, 5, 7, 0),
        make_ident_packet(1, 44_100, 7, 14, 0),
        make_ident_packet(1, 44_100, 8, 7, 0),
        {
            let mut p = make_ident_packet(1, 44_100, 7, 7, 0);
            if let Some(s) = p.get_mut(29) {
                *s = 0;
            }
            p
        },
    ];
    for (idx, bad_id) in bad_idents.iter().enumerate() {
        let mut w = VecWriter::new(4096);
        {
            let mut m = OggMuxer::new(&mut w, OggMuxOptions::new().with_stream_serial(1));
            let _ = m.write_bos_packet(bad_id, 0);
            let _ = m.write_header_packet(&make_comment_packet("v", &[]));
            let _ = m.write_packet(&make_setup_packet(&cfg), 0, true);
        }
        let bytes = w.into_vec();
        if VorbisDecoder::open_with_quota(SliceReader::new(&bytes), quota).is_ok() {
            return Err(format!("異常 Identification #{idx} が拒否されません"));
        }
    }

    let tight = CodecQuota::new()
        .with_max_channels(1)
        .with_max_sample_rate(22_050);
    if VorbisDecoder::open_with_quota(SliceReader::new(&st.ogg_bytes), tight).is_ok() {
        return Err(String::from("Quota 超過ストリームが拒否されません"));
    }

    let mut bad_chain = st.ogg_bytes.clone();
    let other_cfg = SynthVorbisConfig {
        channels: 1,
        serial: 999,
        ..cfg
    };
    let other = build_vorbis_stream(&other_cfg, &[false; 4], &[], 0, 0)?;
    bad_chain.extend_from_slice(&other.ogg_bytes);
    let mut bc_dec = VorbisDecoder::open_with_options(
        SliceReader::new(&bad_chain),
        &VorbisDecodeOptions::new().with_allow_chained_streams(true),
    )
    .map_err(|_| String::from("不正連鎖 open 失敗"))?;
    let mut tmp = [0.0f32; 128];
    let mut hit_err = false;
    for _ in 0..32 {
        match bc_dec.decode_frames_f32(&mut tmp) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                if e.kind() == CodecErrorKind::UnsupportedEncoding {
                    hit_err = true;
                }
                break;
            }
        }
    }
    if !hit_err {
        return Err(String::from(
            "フォーマット変化不正連鎖が Err で拒否されません",
        ));
    }

    let wrap_headers = |comment_pkt: &[u8], setup_pkt: &[u8]| -> Vec<u8> {
        let mut w = VecWriter::new(4096);
        {
            let mut m = OggMuxer::new(&mut w, OggMuxOptions::new().with_stream_serial(77));
            let _ = m.write_bos_packet(&make_ident_packet(1, 44_100, 7, 7, 0), 0);
            let _ = m.write_header_packet(comment_pkt);
            let _ = m.write_packet(setup_pkt, 0, true);
        }
        w.into_vec()
    };

    // 巨大コメント件数偽装の拒否
    let huge_comment = [
        0x03u8, b'v', b'o', b'r', b'b', b'i', b's', 1, 0, 0, 0, b'v', 0xFF, 0xFF, 0xFF, 0xFF, 0x01,
    ];
    let huge_comment_ogg = wrap_headers(&huge_comment, &make_setup_packet(&cfg));
    if VorbisDecoder::open_with_quota(SliceReader::new(&huge_comment_ogg), quota).is_ok() {
        return Err(String::from("巨大コメント件数偽装が拒否されません"));
    }

    // 壊れたハフマン木（過剰割当 1, 1, 2）Setup の拒否
    let bad_huff_setup = [
        0x05u8, b'v', b'o', b'r', b'b', b'i', b's', 0x00, 0x42, 0x43, 0x56, 0x01, 0x00, 0x03, 0x00,
        0x00, 0x00, 0x10, 0x00,
    ];
    let bad_huff_ogg = wrap_headers(&make_comment_packet("v", &[]), &bad_huff_setup);
    if VorbisDecoder::open_with_quota(SliceReader::new(&bad_huff_ogg), quota).is_ok() {
        return Err(String::from("壊れたハフマン木 Setup が拒否されません"));
    }

    // 範囲外コードブック参照（classbook = 99）Setup の拒否
    let mut bad_ref_bits: Vec<u8> = Vec::from([0x05u8, b'v', b'o', b'r', b'b', b'i', b's']);
    let mut acc = 0u32;
    let mut acc_bits = 0u32;
    let mut push_lsb = |val: u32, count: u32| {
        for i in 0..count {
            acc |= ((val >> i) & 1) << acc_bits;
            acc_bits = acc_bits.saturating_add(1);
            if acc_bits == 8 {
                bad_ref_bits.push(acc as u8);
                acc = 0;
                acc_bits = 0;
            }
        }
    };
    push_lsb(0, 8);
    push_lsb(0x564342, 24);
    push_lsb(1, 16);
    push_lsb(1, 24);
    push_lsb(0, 1);
    push_lsb(0, 1);
    push_lsb(0, 5);
    push_lsb(0, 4);
    push_lsb(0, 6);
    push_lsb(0, 16);
    push_lsb(0, 6);
    push_lsb(1, 16);
    push_lsb(0, 5);
    push_lsb(0, 2);
    push_lsb(8, 4);
    push_lsb(0, 6);
    push_lsb(0, 16);
    push_lsb(0, 24);
    push_lsb(64, 24);
    push_lsb(31, 24);
    push_lsb(0, 6);
    push_lsb(99, 8);
    push_lsb(0, 3);
    push_lsb(1, 1);
    if acc_bits > 0 {
        bad_ref_bits.push(acc as u8);
    }
    let bad_ref_ogg = wrap_headers(&make_comment_packet("v", &[]), &bad_ref_bits);
    if VorbisDecoder::open_with_quota(SliceReader::new(&bad_ref_ogg), quota).is_ok() {
        return Err(String::from(
            "範囲外コードブック参照 Setup が拒否されません",
        ));
    }
    Ok(())
}

pub fn test_vorbis_three_env_zero_ulp_digests() -> Result<(), String> {
    let quota = CodecQuota::new();
    let cfg1 = SynthVorbisConfig {
        channels: 2,
        sample_rate: 48_000,
        exp0: 6,
        exp1: 8,
        use_floor0: false,
        residue_type: 2,
        use_coupling: true,
        hybrid_modes: true,
        partition_size: 32,
        end_limit: 128,
        max_page_payload: 512,
        serial: 0x2026_0106,
    };
    let flags1 = [
        false, true, true, false, false, true, true, false, false, true,
    ];
    let st1 = build_vorbis_stream(&cfg1, &flags1, &["LOOPSTART=64", "LOOPEND=512"], 8, 13)?;

    let cfg2 = SynthVorbisConfig {
        channels: 1,
        sample_rate: 44_100,
        exp0: 7,
        exp1: 7,
        use_floor0: true,
        residue_type: 0,
        use_coupling: false,
        hybrid_modes: false,
        partition_size: 32,
        end_limit: 64,
        max_page_payload: 512,
        serial: 0x2026_0107,
    };
    let st2 = build_vorbis_stream(&cfg2, &[false; 6], &[], 0, 5)?;

    let cfg3 = SynthVorbisConfig {
        channels: 2,
        sample_rate: 48_000,
        exp0: 7,
        exp1: 7,
        use_floor0: false,
        residue_type: 1,
        use_coupling: true,
        hybrid_modes: false,
        partition_size: 32,
        end_limit: 64,
        max_page_payload: 512,
        serial: 0x2026_0108,
    };
    let st3 = build_vorbis_stream(&cfg3, &[false; 6], &[], 4, 7)?;

    let mut bytes_f32 = Vec::new();
    let mut bytes_i16 = Vec::new();
    let mut total_frames = 0u64;
    for (idx, st) in [&st1, &st2, &st3].iter().enumerate() {
        let (_, pcm_f32) = decode_vorbis_bytes_f32(&st.ogg_bytes, &quota)
            .map_err(|e| format!("ダイジェスト #{idx} f32 復号失敗: {}", e.message()))?;
        let (_, pcm_i16) = decode_vorbis_bytes_i16(&st.ogg_bytes, &quota)
            .map_err(|e| format!("ダイジェスト #{idx} i16 復号失敗: {}", e.message()))?;
        for &s in &pcm_f32 {
            bytes_f32.extend_from_slice(&s.to_le_bytes());
        }
        for &s in &pcm_i16 {
            bytes_i16.extend_from_slice(&s.to_le_bytes());
        }
        total_frames = total_frames.saturating_add(st.total_frames);
    }

    let crc_f32 = Crc32::hash_to_u32(&bytes_f32);
    let xxh_f32 = XxHash64::hash_to_u64(&bytes_f32);
    let crc_i16 = Crc32::hash_to_u32(&bytes_i16);
    let xxh_i16 = XxHash64::hash_to_u64(&bytes_i16);
    Console::write_line(&format!(
        "  INFO: VORBIS frames={total_frames} f32=(crc32=0x{crc_f32:08X}, xxh64=0x{xxh_f32:016X}) i16=(crc32=0x{crc_i16:08X}, xxh64=0x{xxh_i16:016X})"
    ));

    const EXP_F32_CRC32: u32 = 0x7D01_EE3A;
    const EXP_F32_XXH64: u64 = 0x668F_E015_A7F4_6A05;
    const EXP_I16_CRC32: u32 = 0x1134_05F3;
    const EXP_I16_XXH64: u64 = 0x2EF0_9976_F8A7_36F0;
    if crc_f32 != EXP_F32_CRC32
        || xxh_f32 != EXP_F32_XXH64
        || crc_i16 != EXP_I16_CRC32
        || xxh_i16 != EXP_I16_XXH64
    {
        return Err(format!(
            "Vorbis 3環境 0 ULP ダイジェスト不一致: f32=(0x{crc_f32:08X}, 0x{xxh_f32:016X}) i16=(0x{crc_i16:08X}, 0x{xxh_i16:016X})"
        ));
    }
    Ok(())
}
