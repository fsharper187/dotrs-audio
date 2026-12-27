//! 合成 MP3 ストリーム E2E 復号・ギャップレス・0 ULP シーク・3 環境一致ダイジェスト検証です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs_audio::codec::{
    AudioDecoder, CodecQuota, ContainerFormat, Mp3ChannelMode, Mp3DecodeOptions, Mp3Decoder,
    MpegVersion, SliceReader, decode_all_f32, decode_mp3_bytes_f32, decode_mp3_bytes_f64,
    decode_mp3_bytes_i16, decode_mp3_bytes_i32, decode_mp3_file_with_gapless,
    open_decoder_from_bytes, probe_bytes, probe_container, pump_decoder_to_stream,
};
use dotrs_audio::{AudioOutputOptions, AudioOutputStream, AudioQuota, OutputTarget};

use crate::test_codec_mp3_builder::{
    SynthGranuleSpec, build_id3v2_tag, build_mp3_frames, build_xing_lame_frame,
    make_mpeg_header_bytes,
};

fn build_e2e_mpeg1_js_stream(with_tags: bool) -> Result<Vec<u8>, String> {
    let hdr = make_mpeg_header_bytes(
        MpegVersion::Mpeg1,
        3,
        false,
        9,
        0,
        false,
        Mp3ChannelMode::JointStereo,
        0b11,
    );
    let hdrs = [hdr, hdr, hdr, hdr, hdr, hdr];
    let specs = [
        SynthGranuleSpec {
            block_type: 0,
            mixed_block_flag: false,
            global_gain: 175,
            table0: 1,
            first_pair: (1, 1),
            scalefac_compress: 4,
            is_pos_long: 3,
        },
        SynthGranuleSpec {
            block_type: 1,
            mixed_block_flag: false,
            global_gain: 172,
            table0: 2,
            first_pair: (2, -1),
            scalefac_compress: 0,
            is_pos_long: 7,
        },
        SynthGranuleSpec {
            block_type: 2,
            mixed_block_flag: false,
            global_gain: 170,
            table0: 3,
            first_pair: (1, -2),
            scalefac_compress: 0,
            is_pos_long: 7,
        },
        SynthGranuleSpec {
            block_type: 3,
            mixed_block_flag: false,
            global_gain: 174,
            table0: 5,
            first_pair: (3, 1),
            scalefac_compress: 0,
            is_pos_long: 7,
        },
        SynthGranuleSpec {
            block_type: 2,
            mixed_block_flag: true,
            global_gain: 172,
            table0: 2,
            first_pair: (1, 2),
            scalefac_compress: 0,
            is_pos_long: 7,
        },
        SynthGranuleSpec {
            block_type: 0,
            mixed_block_flag: false,
            global_gain: 170,
            table0: 1,
            first_pair: (-1, 1),
            scalefac_compress: 4,
            is_pos_long: 2,
        },
    ];
    let audio = build_mp3_frames(&hdrs, &specs, true)?;
    if !with_tags {
        return Ok(audio);
    }
    let id3 = build_id3v2_tag(4, false, &[(b"TIT2", b"\x03e2e")], 0);
    let xing = build_xing_lame_frame(
        hdr,
        b"Xing",
        Some(6),
        Some(audio.len() as u32),
        Some((b"LAME3.100", 576, 1080)),
    )?;
    let mut out = Vec::new();
    out.extend_from_slice(&id3);
    out.extend_from_slice(&xing);
    out.extend_from_slice(&audio);
    Ok(out)
}

fn build_e2e_mpeg25_8k_stream() -> Result<Vec<u8>, String> {
    let hdr = make_mpeg_header_bytes(
        MpegVersion::Mpeg2_5,
        3,
        false,
        8, // 64 kbps
        2, // 8000 Hz
        false,
        Mp3ChannelMode::JointStereo,
        0b01, // IS only
    );
    let hdrs = [hdr, hdr, hdr, hdr, hdr];
    let specs = [
        SynthGranuleSpec {
            block_type: 0,
            mixed_block_flag: false,
            global_gain: 170,
            table0: 1,
            first_pair: (1, 1),
            scalefac_compress: 0,
            is_pos_long: 0,
        },
        SynthGranuleSpec {
            block_type: 2,
            mixed_block_flag: true,
            global_gain: 168,
            table0: 2,
            first_pair: (1, -1),
            scalefac_compress: 0,
            is_pos_long: 0,
        },
        SynthGranuleSpec {
            block_type: 0,
            mixed_block_flag: false,
            global_gain: 172,
            table0: 3,
            first_pair: (2, 1),
            scalefac_compress: 0,
            is_pos_long: 1,
        },
        SynthGranuleSpec {
            block_type: 1,
            mixed_block_flag: false,
            global_gain: 168,
            table0: 1,
            first_pair: (-1, 1),
            scalefac_compress: 0,
            is_pos_long: 0,
        },
        SynthGranuleSpec {
            block_type: 3,
            mixed_block_flag: false,
            global_gain: 168,
            table0: 2,
            first_pair: (1, 0),
            scalefac_compress: 0,
            is_pos_long: 0,
        },
    ];
    build_mp3_frames(&hdrs, &specs, false)
}

fn digest_f32_le(samples: &[f32]) -> (u32, u64) {
    let mut bytes = Vec::with_capacity(samples.len().saturating_mul(4));
    for &s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    let crc = Crc32::hash_to_u32(&bytes);
    let xxh = XxHash64::hash_to_u64(&bytes);
    (crc, xxh)
}

fn digest_i16_le(samples: &[i16]) -> (u32, u64) {
    let mut bytes = Vec::with_capacity(samples.len().saturating_mul(2));
    for &s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    let crc = Crc32::hash_to_u32(&bytes);
    let xxh = XxHash64::hash_to_u64(&bytes);
    (crc, xxh)
}

pub fn test_mp3_e2e_gapless_formats_and_energy() -> Result<(), String> {
    let tagged = build_e2e_mpeg1_js_stream(true)?;
    let quota = CodecQuota::new();

    // gapless_trim=true (既定) vs false
    let (_, pcm_trimmed) = decode_mp3_bytes_f32(&tagged, &quota)
        .map_err(|e| format!("gapless デコード失敗: {}", e.message()))?;
    let mut raw_dec = Mp3Decoder::open_with_options(
        SliceReader::new(&tagged),
        &Mp3DecodeOptions::new().with_gapless_trim(false),
    )
    .map_err(|e| format!("raw デコーダ作成失敗: {}", e.message()))?;
    let pcm_raw = decode_all_f32(&mut raw_dec, &quota)
        .map_err(|e| format!("raw デコード失敗: {}", e.message()))?;

    let raw_frames = 6usize.saturating_mul(1_152);
    let expected_trimmed_frames = raw_frames.saturating_sub(576 + 1080);
    if pcm_raw.len() != raw_frames.saturating_mul(2)
        || pcm_trimmed.len() != expected_trimmed_frames.saturating_mul(2)
    {
        return Err(format!(
            "ギャップレス長不一致: raw={} trimmed={} exp={}",
            pcm_raw.len(),
            pcm_trimmed.len(),
            expected_trimmed_frames.saturating_mul(2)
        ));
    }

    // トリム区間が raw PCM の [lead_in .. lead_in + expected_trimmed_frames] と 0 ULP 一致
    let lead_in_samples = (576usize + 529usize).saturating_mul(2);
    if let Some(expected_slice) =
        pcm_raw.get(lead_in_samples..lead_in_samples.saturating_add(pcm_trimmed.len()))
    {
        for (idx, (&a, &b)) in pcm_trimmed.iter().zip(expected_slice.iter()).enumerate() {
            if a.to_bits() != b.to_bits() {
                return Err(format!("ギャップレス切り出し 0 ULP 不一致: idx={idx}"));
            }
        }
    }

    // f32 / i16 / i32 / f64 復号確認
    let (_, i16_out) = decode_mp3_bytes_i16(&tagged, &quota).map_err(|e| e.message())?;
    let (_, i32_out) = decode_mp3_bytes_i32(&tagged, &quota).map_err(|e| e.message())?;
    let (_, f64_out) = decode_mp3_bytes_f64(&tagged, &quota).map_err(|e| e.message())?;
    if i16_out.len() != pcm_trimmed.len()
        || i32_out.len() != pcm_trimmed.len()
        || f64_out.len() != pcm_trimmed.len()
    {
        return Err(String::from("各出力型サンプル数が一致しません"));
    }

    // MPEG-2.5 8kHz IS ストリーム確認
    let m25 = build_e2e_mpeg25_8k_stream()?;
    let (m25_info, m25_pcm) = decode_mp3_bytes_f32(&m25, &quota)
        .map_err(|e| format!("MPEG-2.5 8kHz 復号失敗: {}", e.message()))?;
    if m25_info.sample_rate != 8_000
        || m25_info.channels != 2
        || m25_pcm.len() != 5usize.saturating_mul(576).saturating_mul(2)
    {
        return Err(String::from("MPEG-2.5 8kHz 出力属性不一致"));
    }

    // MPEG-1 Mono + VBR ビットレート変動（96 / 128 / 192 kbps）＋非シーク順次復号一致確認
    let vbr_hdrs = [
        make_mpeg_header_bytes(
            MpegVersion::Mpeg1,
            3,
            false,
            7, // 96 kbps
            0,
            false,
            Mp3ChannelMode::Mono,
            0,
        ),
        make_mpeg_header_bytes(
            MpegVersion::Mpeg1,
            3,
            false,
            9, // 128 kbps
            0,
            false,
            Mp3ChannelMode::Mono,
            0,
        ),
        make_mpeg_header_bytes(
            MpegVersion::Mpeg1,
            3,
            false,
            11, // 192 kbps
            0,
            false,
            Mp3ChannelMode::Mono,
            0,
        ),
    ];
    let vbr_specs = [
        SynthGranuleSpec::long(170, 1, (1, 0)),
        SynthGranuleSpec::long(172, 2, (2, -1)),
        SynthGranuleSpec::long(168, 1, (-1, 1)),
    ];
    let mono_vbr = build_mp3_frames(&vbr_hdrs, &vbr_specs, false)?;
    let (vbr_info, vbr_seek_pcm) = decode_mp3_bytes_f32(&mono_vbr, &quota)
        .map_err(|e| format!("MPEG-1 Mono VBR 復号失敗: {}", e.message()))?;
    if vbr_info.channels != 1 || vbr_seek_pcm.len() != 3usize.saturating_mul(1_152) {
        return Err(String::from("MPEG-1 Mono VBR 出力属性不一致"));
    }
    let mut stream_dec = Mp3Decoder::open_streaming_with_options(
        SliceReader::new(&mono_vbr),
        &Mp3DecodeOptions::new().with_quota(quota),
    )
    .map_err(|e| format!("非シーク MP3 open 失敗: {}", e.message()))?;
    let mut vbr_stream_pcm = vec![0.0f32; vbr_seek_pcm.len()];
    let got_stream = stream_dec
        .read_streaming_f32(&mut vbr_stream_pcm)
        .map_err(|e| format!("非シーク MP3 復号失敗: {}", e.message()))?;
    if got_stream != vbr_seek_pcm.len() {
        return Err(format!(
            "非シーク復号フレーム数不一致: got={got_stream} exp={}",
            vbr_seek_pcm.len()
        ));
    }
    for (idx, (&a, &b)) in vbr_stream_pcm.iter().zip(vbr_seek_pcm.iter()).enumerate() {
        if a.to_bits() != b.to_bits() {
            return Err(format!("非シーク/シーク復号 0 ULP 不一致: idx={idx}"));
        }
    }

    // MPEG-2 LSF 24000 Hz Stereo ストリーム確認
    let m2_hdr = make_mpeg_header_bytes(
        MpegVersion::Mpeg2,
        3,
        false,
        8, // 64 kbps
        1, // 24000 Hz
        false,
        Mp3ChannelMode::Stereo,
        0,
    );
    let m2_bytes = build_mp3_frames(
        &[m2_hdr, m2_hdr, m2_hdr],
        &[
            SynthGranuleSpec::long(170, 1, (1, 1)),
            SynthGranuleSpec::long(172, 2, (1, -2)),
            SynthGranuleSpec::long(168, 1, (-1, 1)),
        ],
        false,
    )?;
    let (m2_info, m2_pcm) = decode_mp3_bytes_f32(&m2_bytes, &quota)
        .map_err(|e| format!("MPEG-2 LSF 24kHz 復号失敗: {}", e.message()))?;
    if m2_info.sample_rate != 24_000
        || m2_info.channels != 2
        || m2_pcm.len() != 3usize.saturating_mul(576).saturating_mul(2)
    {
        return Err(String::from("MPEG-2 LSF 24kHz 出力属性不一致"));
    }
    Ok(())
}

pub fn test_mp3_seek_zero_ulp_exact() -> Result<(), String> {
    let mp3 = build_e2e_mpeg1_js_stream(true)?;
    let quota = CodecQuota::new();
    let (_, full_pcm) =
        decode_mp3_bytes_f32(&mp3, &quota).map_err(|e| format!("通し復号失敗: {}", e.message()))?;
    let total_frames = (full_pcm.len() / 2) as u64;

    let mut dec = Mp3Decoder::open_with_quota(SliceReader::new(&mp3), quota)
        .map_err(|e| format!("シーク用 open 失敗: {}", e.message()))?;

    let targets: [u64; 6] = [
        0,
        137,
        total_frames / 2,
        total_frames.saturating_sub(200),
        511,
        total_frames.saturating_add(500),
    ];
    for target in targets {
        let got_pos = dec
            .seek_to_frame(target)
            .map_err(|e| format!("seek_to_frame({target}) 失敗: {}", e.message()))?;
        let exp_pos = target.min(total_frames);
        if got_pos != exp_pos {
            return Err(format!("シーク位置不一致: got={got_pos} exp={exp_pos}"));
        }
        let mut tail = vec![0.0f32; 256];
        let got_frames = dec
            .decode_frames_f32(&mut tail)
            .map_err(|e| format!("シーク後復号失敗: {}", e.message()))?;
        let start_s = (exp_pos as usize).saturating_mul(2);
        let len_s = got_frames.saturating_mul(2);
        if let (Some(a_slice), Some(b_slice)) = (
            tail.get(..len_s),
            full_pcm.get(start_s..start_s.saturating_add(len_s)),
        ) {
            for (idx, (&a, &b)) in a_slice.iter().zip(b_slice.iter()).enumerate() {
                if a.to_bits() != b.to_bits() {
                    return Err(format!(
                        "seek_to_frame({target}) 0 ULP 不一致: idx={idx} got={} exp={}",
                        a.to_bits(),
                        b.to_bits()
                    ));
                }
            }
        }
    }
    Ok(())
}

pub fn test_mp3_probe_file_and_stream_bridge() -> Result<(), String> {
    let mp3 = build_e2e_mpeg1_js_stream(true)?;
    let raw = build_e2e_mpeg1_js_stream(false)?;
    let quota = CodecQuota::new();

    if probe_container(&mp3) != ContainerFormat::Mp3
        || probe_container(&raw) != ContainerFormat::Mp3
    {
        return Err(String::from("probe_container が MP3 を識別できません"));
    }
    let probed = probe_bytes(&mp3, &quota).map_err(|e| e.message())?;
    if probed.container != ContainerFormat::Mp3 || probed.sample_rate != 44_100 {
        return Err(String::from("probe_bytes 属性不一致"));
    }
    let mut auto_dec = open_decoder_from_bytes(&mp3, &quota).map_err(|e| e.message())?;
    let opts = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(2)
        .with_target(OutputTarget::Memory);
    let mut stream = AudioOutputStream::create(&opts).map_err(|e| format!("{}", e.message()))?;
    let pumped = pump_decoder_to_stream(auto_dec.as_mut(), &mut stream, 512)
        .map_err(|e| format!("{}", e.message()))?;
    if pumped == 0 {
        return Err(String::from("pump_decoder_to_stream が 0 フレームでした"));
    }
    stream.close();

    // TempDirectory 実ファイル連携
    let temp = TempDirectory::create().map_err(|e| format!("一時ディレクトリ作成失敗: {e}"))?;
    let file_path = temp.path().join("sample.mp3");
    dotrs::System::IO::File::write_all_bytes(&file_path, &mp3)
        .map_err(|e| format!("一時 MP3 書込失敗: {e}"))?;
    let aq = AudioQuota::new();
    let (file_info, file_gapless, file_pcm) =
        decode_mp3_file_with_gapless(&file_path, true, &aq)
            .map_err(|e| format!("ファイル復号失敗: {}", e.message()))?;
    if file_info.sample_rate != 44_100 || !file_gapless.has_gapless_tag || file_pcm.is_empty() {
        return Err(String::from("ファイル復号結果が不正です"));
    }
    Ok(())
}

pub fn test_mp3_three_env_zero_ulp_digests() -> Result<(), String> {
    const EXP_M1_F32_CRC: u32 = 0xE1B2_28AF;
    const EXP_M1_F32_XXH: u64 = 0x3A70_5222_1252_8A60;
    const EXP_M1_I16_CRC: u32 = 0xC1BF_F2E3;
    const EXP_M1_I16_XXH: u64 = 0xBEC1_80F8_B218_0B5D;
    const EXP_M25_F32_CRC: u32 = 0x517F_3347;
    const EXP_M25_F32_XXH: u64 = 0x7217_912E_2E0A_55D3;
    const EXP_M25_I16_CRC: u32 = 0x87A5_96C1;
    const EXP_M25_I16_XXH: u64 = 0x9671_BDC0_9696_CF7C;

    let m1 = build_e2e_mpeg1_js_stream(true)?;
    let m25 = build_e2e_mpeg25_8k_stream()?;
    let quota = CodecQuota::new();

    let (_, m1_f32) = decode_mp3_bytes_f32(&m1, &quota).map_err(|e| e.message())?;
    let (_, m1_i16) = decode_mp3_bytes_i16(&m1, &quota).map_err(|e| e.message())?;
    let (_, m25_f32) = decode_mp3_bytes_f32(&m25, &quota).map_err(|e| e.message())?;
    let (_, m25_i16) = decode_mp3_bytes_i16(&m25, &quota).map_err(|e| e.message())?;

    let (m1_f_crc, m1_f_xxh) = digest_f32_le(&m1_f32);
    let (m1_i_crc, m1_i_xxh) = digest_i16_le(&m1_i16);
    let (m25_f_crc, m25_f_xxh) = digest_f32_le(&m25_f32);
    let (m25_i_crc, m25_i_xxh) = digest_i16_le(&m25_i16);

    Console::write_line(&format!(
        "  INFO: MP3 m1_f32=(crc32={m1_f_crc:#010X}, xxh64={m1_f_xxh:#018X}) m1_i16=(crc32={m1_i_crc:#010X}, xxh64={m1_i_xxh:#018X})"
    ));
    Console::write_line(&format!(
        "  INFO: MP3 m25_f32=(crc32={m25_f_crc:#010X}, xxh64={m25_f_xxh:#018X}) m25_i16=(crc32={m25_i_crc:#010X}, xxh64={m25_i_xxh:#018X})"
    ));

    if m1_f_crc != EXP_M1_F32_CRC || m1_f_xxh != EXP_M1_F32_XXH {
        return Err(format!(
            "MP3 m1_f32 ダイジェスト不一致: got=({m1_f_crc:#010X}, {m1_f_xxh:#018X}) exp=({EXP_M1_F32_CRC:#010X}, {EXP_M1_F32_XXH:#018X})"
        ));
    }
    if m1_i_crc != EXP_M1_I16_CRC || m1_i_xxh != EXP_M1_I16_XXH {
        return Err(format!(
            "MP3 m1_i16 ダイジェスト不一致: got=({m1_i_crc:#010X}, {m1_i_xxh:#018X}) exp=({EXP_M1_I16_CRC:#010X}, {EXP_M1_I16_XXH:#018X})"
        ));
    }
    if m25_f_crc != EXP_M25_F32_CRC || m25_f_xxh != EXP_M25_F32_XXH {
        return Err(format!(
            "MP3 m25_f32 ダイジェスト不一致: got=({m25_f_crc:#010X}, {m25_f_xxh:#018X}) exp=({EXP_M25_F32_CRC:#010X}, {EXP_M25_F32_XXH:#018X})"
        ));
    }
    if m25_i_crc != EXP_M25_I16_CRC || m25_i_xxh != EXP_M25_I16_XXH {
        return Err(format!(
            "MP3 m25_i16 ダイジェスト不一致: got=({m25_i_crc:#010X}, {m25_i_xxh:#018X}) exp=({EXP_M25_I16_CRC:#010X}, {EXP_M25_I16_XXH:#018X})"
        ));
    }
    Ok(())
}
