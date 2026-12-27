//! RFC 9639 標準準拠 FLAC エンコーダ検証テスト（後半：メタデータ・統合・異常系・3環境ダイジェスト）です。

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs::System::Math;
use dotrs_audio::codec::{
    AudioDecoder, AudioEncoder, CodecErrorKind, CodecQuota, ContainerFormat, FlacCompressionLevel,
    FlacDecodeOptions, FlacDecoder, FlacEncodeOptions, FlacEncoder, FlacStereoMode, SliceReader,
    VecWriter, decode_flac_file_to_i32, decode_flac_i32, encode_flac_i32,
    encode_flac_i32_with_options, open_decoder_from_file, probe_container, probe_file,
    pump_decoder_to_stream, write_flac_i32_file_with_options,
};
use dotrs_audio::{
    AudioOutputOptions, AudioOutputStream, AudioQuota, ChiptuneSynth, GateLength, Note,
    OutputTarget, Pitch,
};

fn hash_i32_xxh64(samples: &[i32]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_le_bytes());
    }
    h.finalize()
}

fn gen_harmonic_stereo(frames: usize, bps: u8) -> Vec<i32> {
    let amp = if bps >= 32 {
        900_000_000.0f64
    } else {
        ((1u64 << (bps.saturating_sub(2) as u32)) as f64) * 0.85
    };
    let mut out = Vec::with_capacity(frames.saturating_mul(2));
    for i in 0..frames {
        let t = i as f64;
        let l =
            0.65 * Math::sin(t * 0.055) + 0.25 * Math::sin(t * 0.131) + 0.10 * Math::sin(t * 0.293);
        let r = 0.62 * Math::sin(t * 0.055 + 0.18)
            + 0.28 * Math::sin(t * 0.131 - 0.11)
            + 0.10 * Math::sin(t * 0.241);
        out.push(Math::round(l * amp) as i32);
        out.push(Math::round(r * amp) as i32);
    }
    out
}

pub fn test_flac_enc_metadata_md5_seektable_and_comments() -> Result<(), String> {
    let quota = CodecQuota::new();

    // 1. 全ビット深度 8/12/16/20/24/32-bit で非ゼロ MD5 整合性 PASS
    for bps in [8u8, 12, 16, 20, 24, 32] {
        let pcm = gen_harmonic_stereo(64, bps);
        let opts = FlacEncodeOptions::new()
            .with_sample_rate(48_000)
            .with_channels(2)
            .with_bits_per_sample(bps)
            .with_block_size(32)
            .with_verify(true);
        let flac = encode_flac_i32(&pcm, &opts)
            .map_err(|e| format!("MD5({bps}) encode: {}", e.message()))?;
        let (info, dec) = decode_flac_i32(&flac, &quota)
            .map_err(|e| format!("MD5({bps}) decode: {}", e.message()))?;
        if !info.has_md5() || dec != pcm {
            return Err(format!("MD5({bps}) 署名または波形不正"));
        }
    }

    // 2. CRC / MD5 1-bit 改ざん検知
    let tamper_pcm = gen_harmonic_stereo(64, 16);
    let tamper_opts = FlacEncodeOptions::new()
        .with_sample_rate(44_100)
        .with_channels(2)
        .with_bits_per_sample(16)
        .with_block_size(32);
    let good = encode_flac_i32(&tamper_pcm, &tamper_opts)
        .map_err(|e| format!("tamper encode: {}", e.message()))?;

    let mut bad_md5 = good.clone();
    if let Some(b) = bad_md5.get_mut(41) {
        *b ^= 0x01;
    }
    if decode_flac_i32(&bad_md5, &quota).err().map(|e| e.kind())
        != Some(CodecErrorKind::ChecksumMismatch)
    {
        return Err(String::from(
            "MD5 1bit 改ざんが ChecksumMismatch で拒否されません",
        ));
    }

    let mut bad_crc16 = good.clone();
    if let Some(b) = bad_crc16.last_mut() {
        *b ^= 0x01;
    }
    if decode_flac_i32(&bad_crc16, &quota).err().map(|e| e.kind())
        != Some(CodecErrorKind::ChecksumMismatch)
    {
        return Err(String::from(
            "CRC-16 1bit 改ざんが ChecksumMismatch で拒否されません",
        ));
    }

    // 3. SEEKTABLE（余剰プレースホルダ含む）＋ VORBIS_COMMENT（UTF-8 日本語）＋ PADDING
    let seek_frames = 150usize; // block_size=32 -> 4 フルフレーム + 端数 22 フレーム
    let seek_pcm = gen_harmonic_stereo(seek_frames, 24);
    let seek_opts = FlacEncodeOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_bits_per_sample(24)
        .with_block_size(32)
        .with_seek_table(8, 32)
        .with_vendor_string("dotrs-audio-encoder-test")
        .with_vorbis_comment("TITLE", "可逆テスト音源")
        .with_vorbis_comment("LOOPSTART", "12345")
        .with_padding_bytes(64)
        .with_verify(true);
    let flac = encode_flac_i32(&seek_pcm, &seek_opts)
        .map_err(|e| format!("seektable encode: {}", e.message()))?;

    let d_opts = FlacDecodeOptions::new().with_quota(quota);
    let mut dec = FlacDecoder::open_seekable(SliceReader::new(&flac), &d_opts)
        .map_err(|e| format!("seektable open: {}", e.message()))?;
    if dec.seek_points().len() != 5 {
        return Err(format!(
            "有効 SEEKTABLE 件数が期待値 5 と不一致: {}",
            dec.seek_points().len()
        ));
    }
    let vc = dec
        .vorbis_comments()
        .ok_or_else(|| String::from("VORBIS_COMMENT が取得できません"))?;
    if vc.vendor != "dotrs-audio-encoder-test"
        || vc.get_first("title") != Some("可逆テスト音源")
        || vc.get_first("LOOPSTART") != Some("12345")
    {
        return Err(String::from("VORBIS_COMMENT 内容不一致"));
    }

    // 先頭・境界・途中端数・最終端数ブロック・先頭巻き戻しシーク
    for target in [0u64, 32, 47, 128, 139, 149, 0] {
        let moved = dec
            .seek_to_frame(target)
            .map_err(|e| format!("seek({target}): {}", e.message()))?;
        if moved != target {
            return Err(format!("seek({target}) 位置不一致: {moved}"));
        }
        let mut buf = [0i32; 16];
        let got = dec
            .decode_i32(&mut buf)
            .map_err(|e| format!("seek({target}) decode: {}", e.message()))?;
        let exp_frames = (seek_frames as u64).saturating_sub(target).min(8) as usize;
        let start = (target as usize).saturating_mul(2);
        let end = start.saturating_add(exp_frames.saturating_mul(2));
        if got != exp_frames || buf.get(..exp_frames.saturating_mul(2)) != seek_pcm.get(start..end)
        {
            return Err(format!("seek({target}) 後波形不一致"));
        }
    }

    Ok(())
}

pub fn test_flac_enc_probe_file_and_synth_integration() -> Result<(), String> {
    let mut synth = ChiptuneSynth::create(44_100, 1)
        .map_err(|e| format!("ChiptuneSynth create: {}", e.message()))?;
    synth
        .pulse1_mut()
        .note_on(Pitch::note(Note::A4), GateLength::Frames(200))
        .map_err(|e| format!("note_on: {}", e.message()))?;
    let mut wave = Vec::from([0.0f32; 256]);
    let _ = synth.render_frames_f32(&mut wave);
    let pcm_i32: Vec<i32> = wave
        .iter()
        .map(|&s| Math::round((s as f64) * 32_767.0) as i32)
        .collect();

    let opts = FlacEncodeOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_bits_per_sample(16)
        .with_block_size(64)
        .with_seek_table(4, 64)
        .with_vorbis_comment("ARTIST", "dotrs-audio-synth")
        .with_verify(true);

    let temp = TempDirectory::create().map_err(|_| String::from("一時ディレクトリ作成失敗"))?;
    let path = temp.path().join("synth_out.flac");
    write_flac_i32_file_with_options(&path, &pcm_i32, &opts)
        .map_err(|e| format!("write_flac_i32_file: {}", e.message()))?;

    let raw_bytes = dotrs::System::IO::File::read_all_bytes(&path)
        .map_err(|_| String::from("FLAC ファイル再読込失敗"))?;
    if probe_container(&raw_bytes) != ContainerFormat::Flac {
        return Err(String::from("probe_container が Flac を返しません"));
    }

    let cq = CodecQuota::new();
    let pinfo = probe_file(&path, &cq).map_err(|e| format!("probe_file: {}", e.message()))?;
    if pinfo.container != ContainerFormat::Flac || pinfo.total_frames != Some(256) {
        return Err(String::from("probe_file メタ情報不一致"));
    }

    let (_, decoded) = decode_flac_file_to_i32(&path, &AudioQuota::new())
        .map_err(|e| format!("decode_flac_file_to_i32: {}", e.message()))?;
    if decoded != pcm_i32 {
        return Err(String::from("ファイル往復波形が一致しません"));
    }

    let stream_opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_target(OutputTarget::Memory);
    let mut stream = AudioOutputStream::create(&stream_opts)
        .map_err(|e| format!("AudioOutputStream create: {}", e.message()))?;
    let mut dec = open_decoder_from_file(&path, &cq)
        .map_err(|e| format!("open_decoder_from_file: {}", e.message()))?;
    let pumped = pump_decoder_to_stream(dec.as_mut(), &mut stream, 128)
        .map_err(|e| format!("pump_decoder_to_stream: {}", e.message()))?;
    if pumped != 128 {
        return Err(format!("pump 件数不一致: {pumped}"));
    }
    stream.close();
    Ok(())
}

pub fn test_flac_enc_invalid_options_quota_and_state_errors() -> Result<(), String> {
    let base = FlacEncodeOptions::new();
    let bad_cases: [(&str, FlacEncodeOptions); 14] = [
        ("ch=0", base.clone().with_channels(0)),
        ("ch=9", base.clone().with_channels(9)),
        ("bps=3", base.clone().with_bits_per_sample(3)),
        ("bps=33", base.clone().with_bits_per_sample(33)),
        ("sr=0", base.clone().with_sample_rate(0)),
        ("sr=700000", base.clone().with_sample_rate(700_000)),
        (
            "sr_quota",
            base.clone()
                .with_sample_rate(48_000)
                .with_quota(CodecQuota::new().with_max_sample_rate(16_000)),
        ),
        ("bs=15", base.clone().with_block_size(15)),
        ("lpc=33", base.clone().with_max_lpc_order(33)),
        ("part=9", base.clone().with_max_partition_order(9)),
        ("qlp=0", base.clone().with_qlp_precision(0)),
        ("qlp=16", base.clone().with_qlp_precision(16)),
        ("vc_empty_key", base.clone().with_vorbis_comment("", "v")),
        ("vc_eq_key", base.clone().with_vorbis_comment("A=B", "v")),
    ];
    for (label, opts) in bad_cases {
        if encode_flac_i32(&[], &opts).is_ok() {
            return Err(format!("不正設定({label})が拒否されませんでした"));
        }
    }
    let bad_vc_nonascii = base.clone().with_vorbis_comment("キー", "v");
    if encode_flac_i32(&[], &bad_vc_nonascii).is_ok() {
        return Err(String::from(
            "非 ASCII VORBIS_COMMENT キーが拒否されませんでした",
        ));
    }

    // 宣言ビット幅超過の生 i32 サンプル投入拒否
    let opts8 = FlacEncodeOptions::new()
        .with_channels(1)
        .with_bits_per_sample(8)
        .with_block_size(16);
    if encode_flac_i32(&[128], &opts8).is_ok() || encode_flac_i32(&[-129], &opts8).is_ok() {
        return Err(String::from(
            "8-bit レンジ外の生 i32 値が拒否されませんでした",
        ));
    }

    // finalize() 後の再書き込み・再確定拒否
    let opts_ok = FlacEncodeOptions::new()
        .with_channels(1)
        .with_bits_per_sample(16)
        .with_block_size(16);
    let mut writer = VecWriter::new(65_536);
    let mut enc = FlacEncoder::create(&mut writer, &opts_ok)
        .map_err(|e| format!("state test create: {}", e.message()))?;
    let _ = enc
        .finalize()
        .map_err(|e| format!("state test finalize: {}", e.message()))?;
    if enc.encode_i32(&[0]).err().map(|e| e.kind()) != Some(CodecErrorKind::AlreadyFinalized) {
        return Err(String::from(
            "finalize 後の encode_i32 が AlreadyFinalized を返しません",
        ));
    }
    if enc.finalize().err().map(|e| e.kind()) != Some(CodecErrorKind::AlreadyFinalized) {
        return Err(String::from(
            "二重 finalize が AlreadyFinalized を返しません",
        ));
    }
    Ok(())
}

pub fn test_flac_enc_three_env_deterministic_digests() -> Result<(), String> {
    let pcm = gen_harmonic_stereo(256, 24);
    let mut results = Vec::new();

    for (label, level) in [
        ("L5", FlacCompressionLevel::Level5),
        ("L8", FlacCompressionLevel::Level8),
    ] {
        let opts = FlacEncodeOptions::new()
            .with_sample_rate(48_000)
            .with_channels(2)
            .with_bits_per_sample(24)
            .with_compression_level(level)
            .with_block_size(64)
            .with_stereo_mode(FlacStereoMode::Adaptive)
            .with_seek_table(4, 64)
            .with_vendor_string("dotrs-audio-digest")
            .with_vorbis_comment("TITLE", "3env-deterministic")
            .with_vorbis_comment("TRACKNUMBER", "1")
            .with_padding_bytes(32)
            .with_verify(true);
        let bytes = encode_flac_i32_with_options(&pcm, &opts)
            .map_err(|e| format!("digest({label}) encode: {}", e.message()))?;
        let (_, dec) = decode_flac_i32(&bytes, &CodecQuota::new())
            .map_err(|e| format!("digest({label}) decode: {}", e.message()))?;
        if dec != pcm {
            return Err(format!("digest({label}) 可逆復元不一致"));
        }
        let crc = Crc32::hash_to_u32(&bytes);
        let xxh_b = XxHash64::hash_to_u64(&bytes);
        let xxh_s = hash_i32_xxh64(&dec);
        Console::write_line(&format!(
            "  INFO: FLAC_ENC_{label} len={} crc32=0x{crc:08X} bytes_xxh64=0x{xxh_b:016X} i32_xxh64=0x{xxh_s:016X}",
            bytes.len()
        ));
        results.push((bytes.len(), crc, xxh_b, xxh_s));
    }

    const EXPECTED: [(usize, u32, u64, u64); 2] = [
        (
            1_130,
            0x6E0D_B4DF,
            0xB32F_816C_31A3_0961,
            0xB20C_1EE5_28E1_F50D,
        ),
        (
            1_130,
            0x6E0D_B4DF,
            0xB32F_816C_31A3_0961,
            0xB20C_1EE5_28E1_F50D,
        ),
    ];
    for (idx, (&got, &exp)) in results.iter().zip(EXPECTED.iter()).enumerate() {
        if got != exp {
            return Err(format!(
                "FLAC エンコーダ固定ダイジェスト不一致 (idx={idx}): got={got:?} exp={exp:?}"
            ));
        }
    }
    Ok(())
}
