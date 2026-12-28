//! Opus エンコーダストリーム検証（CBR/CVBR/VBR・Ogg Opus ギャップレス往復・Multistream・異常系・0 ULP ダイジェスト）です。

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
    AudioDecoder, CodecQuota, ContainerFormat, OggOpusEncodeOptions, OggStreamCodec,
    OpusApplication, OpusBitrateMode, OpusDecoder, OpusEncodeOptions, OpusFrameDuration,
    OpusModePolicy, OpusMultistreamDecoder, OpusMultistreamEncoder, OpusPacketDecoder,
    OpusPacketEncoder, SliceReader, decode_opus_bytes_f32_with_loop, decode_opus_file_with_loop,
    encode_opus_bytes, encode_opus_bytes_f32, encode_opus_file, open_decoder_from_bytes,
    probe_container, probe_ogg_header_codec,
};

fn make_sine(rate: u32, channels: usize, frames: usize, freq_hz: f32, amp: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames.saturating_mul(channels));
    for i in 0..frames {
        let t = (i as f32) / (rate as f32);
        for c in 0..channels {
            let phase = (c as f32) * 0.4f32;
            let f = freq_hz * (1.0f32 + (c as f32) * 0.12f32);
            out.push(MathF::sin(MathF::TAU * f * t + phase) * amp);
        }
    }
    out
}

fn make_noise(len: usize, seed: u32) -> Vec<f32> {
    let mut s = seed;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let v = (((s >> 16) as i16) as f32) / 32_768.0f32 * 0.65f32;
        out.push(v);
    }
    out
}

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

/// CBR 厳密固定バイト長・CVBR 平均ビットレート収束・VBR 無音圧縮を検証します。
pub fn test_opus_bitrate_modes_cbr_cvbr_vbr() -> Result<(), String> {
    let quota = CodecQuota::new();
    let silence = vec![0.0f32; 960];
    let sine = make_sine(48_000, 1, 960, 440.0f32, 0.5f32);
    let noise = make_noise(960, 0xBEEF_1234);
    let mut pkt = Vec::new();

    // 1. CBR（64 kbps, 20ms -> 160 bytes 固定）
    let cbr_opts = OpusEncodeOptions::new()
        .with_application(OpusApplication::Audio)
        .with_mode_policy(OpusModePolicy::ForceCelt)
        .with_bitrate_mode(OpusBitrateMode::Cbr)
        .with_bitrate_bps(64_000)
        .with_frame_duration(OpusFrameDuration::Ms20);
    let mut cbr_enc = OpusPacketEncoder::create(48_000, 1, cbr_opts, quota)
        .map_err(|_| String::from("CBR enc 作成失敗"))?;
    let mut cbr_len_first = 0usize;
    for (idx, frame) in [&silence, &sine, &noise, &sine, &silence]
        .iter()
        .enumerate()
    {
        let len = cbr_enc
            .encode_frame_f32(frame, &mut pkt)
            .map_err(|_| String::from("CBR 符号化失敗"))?;
        if idx == 0 {
            cbr_len_first = len;
        } else if len != cbr_len_first {
            return Err(format!(
                "CBR パケット長が一定ではありません: idx={idx} len={len} exp={cbr_len_first}"
            ));
        }
    }
    if cbr_len_first != 160 {
        return Err(format!(
            "CBR 64kbps/20ms パケット長不一致: got={cbr_len_first} exp=160"
        ));
    }

    // 2. CVBR（25 フレーム = 0.5 秒平均レート収束）
    let target_bps = 48_000u32;
    let cvbr_opts = OpusEncodeOptions::new()
        .with_application(OpusApplication::Audio)
        .with_mode_policy(OpusModePolicy::ForceCelt)
        .with_bitrate_mode(OpusBitrateMode::Cvbr)
        .with_bitrate_bps(target_bps)
        .with_frame_duration(OpusFrameDuration::Ms20);
    let mut cvbr_enc = OpusPacketEncoder::create(48_000, 1, cvbr_opts, quota)
        .map_err(|_| String::from("CVBR enc 作成失敗"))?;
    let mut total_bytes = 0usize;
    let n_frames = 25usize;
    for i in 0..n_frames {
        let src = if (i % 3) == 0 { &noise } else { &sine };
        let len = cvbr_enc
            .encode_frame_f32(src, &mut pkt)
            .map_err(|_| String::from("CVBR 符号化失敗"))?;
        total_bytes = total_bytes.saturating_add(len);
    }
    let avg_bps = ((total_bytes as u64).saturating_mul(8).saturating_mul(50)) / (n_frames as u64);
    if !(20_000..=72_000).contains(&avg_bps) {
        return Err(format!(
            "CVBR 平均ビットレートが許容範囲外です: avg_bps={avg_bps}"
        ));
    }

    // 3. VBR（無音 < 複雑ノイズ）
    let vbr_opts = OpusEncodeOptions::new()
        .with_application(OpusApplication::Audio)
        .with_mode_policy(OpusModePolicy::ForceCelt)
        .with_bitrate_mode(OpusBitrateMode::Vbr)
        .with_bitrate_bps(64_000)
        .with_frame_duration(OpusFrameDuration::Ms20);
    let mut vbr_enc = OpusPacketEncoder::create(48_000, 1, vbr_opts, quota)
        .map_err(|_| String::from("VBR enc 作成失敗"))?;
    let sil_len = vbr_enc
        .encode_frame_f32(&silence, &mut pkt)
        .map_err(|_| String::from("VBR 無音符号化失敗"))?;
    let noise_len = vbr_enc
        .encode_frame_f32(&noise, &mut pkt)
        .map_err(|_| String::from("VBR ノイズ符号化失敗"))?;
    if sil_len >= noise_len {
        return Err(format!(
            "VBR 無音長がノイズ長未満ではありません: sil={sil_len} noise={noise_len}"
        ));
    }
    Ok(())
}

/// Ogg Opus ギャップレス往復（0 / 1 / 1337 / 48123 / 44.1kHz）・ループタグ・シーク・Multistream・ファサード検証です。
pub fn test_ogg_opus_gapless_multistream_tags_seek_and_facade() -> Result<(), String> {
    let quota = CodecQuota::new();
    let aq = AudioQuota::new();

    // 1. ギャップレス往復（0 / 1 / 1337 / 48123 フレーム @ 48kHz）
    for &frame_count in &[0usize, 1, 1_337, 48_123] {
        let pcm = make_sine(48_000, 2, frame_count, 330.0f32, 0.4f32);
        let opts = OggOpusEncodeOptions::new();
        let ogg = encode_opus_bytes_f32(&pcm, 48_000, 2, &opts, &quota)
            .map_err(|e| format!("OggOpus エンコード失敗 ({frame_count}f): {}", e.message()))?;
        let (info, _loop_info, decoded) = decode_opus_bytes_f32_with_loop(&ogg, &quota)
            .map_err(|e| format!("OggOpus デコード失敗 ({frame_count}f): {}", e.message()))?;
        let got_frames = decoded.len() / 2;
        if got_frames != frame_count || info.total_frames != Some(frame_count as u64) {
            return Err(format!(
                "OggOpus ギャップレス往復フレーム数不一致: got={got_frames} info={:?} exp={frame_count}",
                info.total_frames
            ));
        }
    }

    // 2. 44.1 kHz 入力リサンプル往復＋input_sample_rate 保持
    let pcm_44k = make_sine(44_100, 1, 4_410, 440.0f32, 0.4f32);
    let opts_44k = OggOpusEncodeOptions::new()
        .with_output_gain_q8(256)
        .with_comment("ARTIST", "dotrs-audio")
        .with_loop_start(480)
        .with_loop_length(1_920);
    let ogg_44k = encode_opus_bytes_f32(&pcm_44k, 44_100, 1, &opts_44k, &quota)
        .map_err(|e| format!("44.1kHz OggOpus エンコード失敗: {}", e.message()))?;
    if probe_container(&ogg_44k) != ContainerFormat::Ogg {
        return Err(String::from("probe_container が Ogg を返しません"));
    }
    if probe_ogg_header_codec(&ogg_44k) != OggStreamCodec::Opus {
        return Err(String::from("probe_ogg_header_codec が Opus を返しません"));
    }
    let mut dec_44k = OpusDecoder::open_with_quota(SliceReader::new(&ogg_44k), quota)
        .map_err(|_| String::from("44.1kHz OggOpus open 失敗"))?;
    if dec_44k.opus_head().input_sample_rate != 44_100
        || dec_44k.opus_head().output_gain_q8 != 256
        || dec_44k.opus_tags().get_first("ARTIST") != Some("dotrs-audio")
        || dec_44k
            .loop_info()
            .map(|l| (l.start_frame, l.length_frames))
            != Some((480, Some(1_920)))
    {
        return Err(String::from(
            "44.1kHz OpusHead / OpusTags 属性が一致しません",
        ));
    }
    let total_44k = dec_44k.total_frames().unwrap_or(0);
    if !(4_790..=4_810).contains(&total_44k) {
        return Err(format!(
            "44.1kHz->48kHz リサンプル総フレーム数が範囲外: {total_44k}"
        ));
    }
    let landed = dec_44k
        .seek_to_frame(1_200)
        .map_err(|_| String::from("エンコード済み OggOpus シーク失敗"))?;
    if landed != 1_200 {
        return Err(format!("シーク着地位置不一致: got={landed}"));
    }
    let mut dyn_dec = open_decoder_from_bytes(&ogg_44k, &quota)
        .map_err(|_| String::from("open_decoder_from_bytes 失敗"))?;
    let mut tmp = [0.0f32; 64];
    let n_dyn = dyn_dec
        .decode_frames_f32(&mut tmp)
        .map_err(|_| String::from("dyn_dec 復号失敗"))?;
    if n_dyn == 0 {
        return Err(String::from(
            "open_decoder_from_bytes 復号結果が 0 フレーム",
        ));
    }

    // 3. Multistream Family 0 (2ch) / Family 1 (6ch = 5.1ch) / Family 255 (4ch 独立)
    let ms_cases: [(u8, u8); 3] = [(0, 2), (1, 6), (255, 4)];
    let mut ms_pkt = Vec::new();
    for &(family, ch) in &ms_cases {
        let opts = OpusEncodeOptions::new()
            .with_mode_policy(OpusModePolicy::ForceCelt)
            .with_frame_duration(OpusFrameDuration::Ms20);
        let mut menc =
            OpusMultistreamEncoder::create(48_000, ch, family, opts, quota).map_err(|e| {
                format!(
                    "Multistream enc 作成失敗 fam={family} ch={ch}: {}",
                    e.message()
                )
            })?;
        let mut mdec = OpusMultistreamDecoder::create(
            48_000,
            ch,
            menc.stream_count(),
            menc.coupled_count(),
            menc.channel_mapping(),
        )
        .map_err(|e| {
            format!(
                "Multistream dec 作成失敗 fam={family} ch={ch}: {}",
                e.message()
            )
        })?;
        let sig = make_sine(48_000, ch as usize, 960, 440.0f32, 0.35f32);
        let plen = menc
            .encode_frame_f32(&sig, &mut ms_pkt)
            .map_err(|e| format!("Multistream 符号化失敗: {}", e.message()))?;
        if plen == 0 {
            return Err(String::from("Multistream パケット長が 0"));
        }
        let mut mout = vec![0.0f32; 960usize.saturating_mul(ch as usize)];
        let got = mdec
            .decode_packet_f32(&ms_pkt, &mut mout)
            .map_err(|e| format!("Multistream 復号失敗: {}", e.message()))?;
        if got != 960 || !mout.iter().all(|v| v.is_finite()) {
            return Err(format!("Multistream 出力不正 fam={family} ch={ch}"));
        }
    }

    // 4. ファサード（encode_opus_bytes / encode_opus_file / TempDirectory）往復
    let facade_pcm = make_sine(48_000, 1, 2_000, 523.25f32, 0.4f32);
    let facade_ogg = encode_opus_bytes(&facade_pcm, 48_000, 1, &aq)
        .map_err(|e| format!("facade encode_opus_bytes 失敗: {}", e.message()))?;
    if facade_ogg.is_empty() {
        return Err(String::from("facade encode_opus_bytes が空でした"));
    }
    let temp = TempDirectory::create().map_err(|_| String::from("TempDirectory 作成失敗"))?;
    let path = temp.path().join("enc_roundtrip.opus");
    encode_opus_file(&path, &facade_pcm, 48_000, 1, &aq)
        .map_err(|e| format!("facade encode_opus_file 失敗: {}", e.message()))?;
    let (fi, _fl, fp) = decode_opus_file_with_loop(&path, &aq)
        .map_err(|e| format!("facade decode_opus_file_with_loop 失敗: {}", e.message()))?;
    if fi.total_frames != Some(2_000) || fp.len() != 2_000 {
        return Err(format!(
            "ファイル往復フレーム数不一致: {:?}",
            fi.total_frames
        ));
    }
    Ok(())
}

/// 異常パラメータ・RFC 6716 不成立設定・`CodecQuota` 上限超過の非パニック拒否検証です。
pub fn test_opus_encoder_invalid_params_and_quota_defense() -> Result<(), String> {
    let quota = CodecQuota::new()
        .with_max_channels(4)
        .with_max_metadata_bytes(64);
    let base_opts = OpusEncodeOptions::new();

    if OpusPacketEncoder::create(12_345, 1, base_opts, quota).is_ok() {
        return Err(String::from(
            "非対応サンプルレート 12345 Hz が拒否されません",
        ));
    }
    if OpusPacketEncoder::create(0, 1, base_opts, quota).is_ok() {
        return Err(String::from("sample_rate=0 が拒否されません"));
    }
    if OpusPacketEncoder::create(48_000, 0, base_opts, quota).is_ok() {
        return Err(String::from("channels=0 が拒否されません"));
    }
    let bad_silk = OpusEncodeOptions::new()
        .with_mode_policy(OpusModePolicy::ForceSilk)
        .with_frame_duration(OpusFrameDuration::Ms2_5);
    if OpusPacketEncoder::create(16_000, 1, bad_silk, quota).is_ok() {
        return Err(String::from("ForceSilk + Ms2_5 が拒否されません"));
    }
    let bad_hyb = OpusEncodeOptions::new()
        .with_mode_policy(OpusModePolicy::ForceHybrid)
        .with_frame_duration(OpusFrameDuration::Ms60);
    if OpusPacketEncoder::create(48_000, 2, bad_hyb, quota).is_ok() {
        return Err(String::from("ForceHybrid + Ms60 が拒否されません"));
    }
    let bad_hyb_rate = OpusEncodeOptions::new()
        .with_mode_policy(OpusModePolicy::ForceHybrid)
        .with_frame_duration(OpusFrameDuration::Ms20);
    if OpusPacketEncoder::create(8_000, 1, bad_hyb_rate, quota).is_ok() {
        return Err(String::from("ForceHybrid + 8kHz が拒否されません"));
    }
    let bad_celt = OpusEncodeOptions::new()
        .with_mode_policy(OpusModePolicy::ForceCelt)
        .with_frame_duration(OpusFrameDuration::Ms40);
    if OpusPacketEncoder::create(48_000, 2, bad_celt, quota).is_ok() {
        return Err(String::from("ForceCelt + Ms40 が拒否されません"));
    }
    if OpusMultistreamEncoder::create(48_000, 6, 1, base_opts, quota).is_ok() {
        return Err(String::from("Quota 超過チャネル数 6ch が拒否されません"));
    }
    let huge_meta = OggOpusEncodeOptions::new().with_vendor("V".repeat(128));
    if encode_opus_bytes_f32(&[0.0f32; 960], 48_000, 1, &huge_meta, &quota).is_ok() {
        return Err(String::from("Quota 超過 vendor 長が拒否されません"));
    }
    Ok(())
}

/// SILK / Hybrid / CELT / Ogg Opus のエンコード出力とデコード波形の 3 環境 0 ULP 完全一致ダイジェスト検証です。
pub fn test_opus_encoder_three_env_zero_ulp_digests() -> Result<(), String> {
    let quota = CodecQuota::new();
    let mut pkt = Vec::new();

    // 1. SILK WB Mono 20ms
    let silk_opts = OpusEncodeOptions::new()
        .with_application(OpusApplication::Voip)
        .with_mode_policy(OpusModePolicy::ForceSilk)
        .with_bitrate_bps(24_000);
    let mut senc = OpusPacketEncoder::create(16_000, 1, silk_opts, quota)
        .map_err(|_| String::from("SILK digest enc 失敗"))?;
    let mut sdec =
        OpusPacketDecoder::create(16_000, 1).map_err(|_| String::from("SILK digest dec 失敗"))?;
    let s_in = make_sine(16_000, 1, 320, 220.0f32, 0.45f32);
    let _ = senc
        .encode_frame_f32(&s_in, &mut pkt)
        .map_err(|_| String::from("SILK digest encode 失敗"))?;
    let d_silk_enc = digest_bytes(&pkt);
    let mut s_out = vec![0.0f32; 320];
    let _ = sdec
        .decode_packet_f32(&pkt, &mut s_out)
        .map_err(|_| String::from("SILK digest decode 失敗"))?;
    let d_silk_dec = digest_f32(&s_out);

    // 2. Hybrid FB Stereo 20ms
    let hyb_opts = OpusEncodeOptions::new()
        .with_application(OpusApplication::Voip)
        .with_mode_policy(OpusModePolicy::ForceHybrid)
        .with_bitrate_bps(48_000);
    let mut henc = OpusPacketEncoder::create(48_000, 2, hyb_opts, quota)
        .map_err(|_| String::from("Hybrid digest enc 失敗"))?;
    let mut hdec =
        OpusPacketDecoder::create_48k(2).map_err(|_| String::from("Hybrid digest dec 失敗"))?;
    let h_in = make_sine(48_000, 2, 960, 440.0f32, 0.4f32);
    let _ = henc
        .encode_frame_f32(&h_in, &mut pkt)
        .map_err(|_| String::from("Hybrid digest encode 失敗"))?;
    let d_hyb_enc = digest_bytes(&pkt);
    let mut h_out = vec![0.0f32; 960 * 2];
    let _ = hdec
        .decode_packet_f32(&pkt, &mut h_out)
        .map_err(|_| String::from("Hybrid digest decode 失敗"))?;
    let d_hyb_dec = digest_f32(&h_out);

    // 3. CELT FB Stereo 20ms
    let celt_opts = OpusEncodeOptions::new()
        .with_application(OpusApplication::Audio)
        .with_mode_policy(OpusModePolicy::ForceCelt)
        .with_bitrate_bps(96_000);
    let mut cenc = OpusPacketEncoder::create(48_000, 2, celt_opts, quota)
        .map_err(|_| String::from("CELT digest enc 失敗"))?;
    let mut cdec =
        OpusPacketDecoder::create_48k(2).map_err(|_| String::from("CELT digest dec 失敗"))?;
    let c_in = make_sine(48_000, 2, 960, 880.0f32, 0.4f32);
    let _ = cenc
        .encode_frame_f32(&c_in, &mut pkt)
        .map_err(|_| String::from("CELT digest encode 失敗"))?;
    let d_celt_enc = digest_bytes(&pkt);
    let mut c_out = vec![0.0f32; 960 * 2];
    let _ = cdec
        .decode_packet_f32(&pkt, &mut c_out)
        .map_err(|_| String::from("CELT digest decode 失敗"))?;
    let d_celt_dec = digest_f32(&c_out);

    // 4. Ogg Opus 48kHz Stereo
    let ogg_in = make_sine(48_000, 2, 1_920, 440.0f32, 0.35f32);
    let ogg_opts = OggOpusEncodeOptions::new().with_serial_number(0x2026_0109);
    let ogg_bytes = encode_opus_bytes_f32(&ogg_in, 48_000, 2, &ogg_opts, &quota)
        .map_err(|_| String::from("OggOpus digest encode 失敗"))?;
    let d_ogg_enc = digest_bytes(&ogg_bytes);
    let (_, _, ogg_dec) = decode_opus_bytes_f32_with_loop(&ogg_bytes, &quota)
        .map_err(|_| String::from("OggOpus digest decode 失敗"))?;
    let d_ogg_dec = digest_f32(&ogg_dec);

    Console::write_line(&format!(
        "  INFO: ENC SILK=(0x{:08X}, 0x{:016X}) HYB=(0x{:08X}, 0x{:016X})",
        d_silk_enc.0, d_silk_enc.1, d_hyb_enc.0, d_hyb_enc.1
    ));
    Console::write_line(&format!(
        "  INFO: ENC CELT=(0x{:08X}, 0x{:016X}) OGG=(0x{:08X}, 0x{:016X})",
        d_celt_enc.0, d_celt_enc.1, d_ogg_enc.0, d_ogg_enc.1
    ));
    Console::write_line(&format!(
        "  INFO: DEC SILK=(0x{:08X}, 0x{:016X}) HYB=(0x{:08X}, 0x{:016X})",
        d_silk_dec.0, d_silk_dec.1, d_hyb_dec.0, d_hyb_dec.1
    ));
    Console::write_line(&format!(
        "  INFO: DEC CELT=(0x{:08X}, 0x{:016X}) OGG=(0x{:08X}, 0x{:016X})",
        d_celt_dec.0, d_celt_dec.1, d_ogg_dec.0, d_ogg_dec.1
    ));

    const EXP_SILK_ENC: (u32, u64) = (0x2B5A_9021, 0x3027_3383_8B46_A067);
    const EXP_HYB_ENC: (u32, u64) = (0x9E48_CF5F, 0xF4DE_F3F6_4FD5_A384);
    const EXP_CELT_ENC: (u32, u64) = (0x83B2_9391, 0x709B_C203_F8AC_5A1C);
    const EXP_OGG_ENC: (u32, u64) = (0x8687_4DBE, 0x5883_8A48_17FF_BEC7);
    const EXP_SILK_DEC: (u32, u64) = (0xD560_4DC0, 0xEC86_DC22_5748_3D3A);
    const EXP_HYB_DEC: (u32, u64) = (0x3D8E_F626, 0xFBA4_3617_7983_0FD5);
    const EXP_CELT_DEC: (u32, u64) = (0x8856_0F1F, 0x5C45_37BB_4B56_A0A6);
    const EXP_OGG_DEC: (u32, u64) = (0x8AFE_4D3B, 0x0618_6EF1_45C1_E152);

    if d_silk_enc != EXP_SILK_ENC
        || d_hyb_enc != EXP_HYB_ENC
        || d_celt_enc != EXP_CELT_ENC
        || d_ogg_enc != EXP_OGG_ENC
        || d_silk_dec != EXP_SILK_DEC
        || d_hyb_dec != EXP_HYB_DEC
        || d_celt_dec != EXP_CELT_DEC
        || d_ogg_dec != EXP_OGG_DEC
    {
        return Err(String::from("Opus エンコーダダイジェスト確定値が必要です"));
    }
    Ok(())
}
