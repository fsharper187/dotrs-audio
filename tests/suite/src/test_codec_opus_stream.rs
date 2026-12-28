//! RFC 7845 Ogg Opus ストリーム復号・シーク・自動判別・異常系・3 環境 0 ULP ダイジェスト検証です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::{File, TempDirectory};
use dotrs_audio::codec::{
    AudioDecoder, CodecErrorKind, CodecQuota, ContainerFormat, OggMuxOptions, OggMuxer, OggPage,
    OggPageFlags, OggPageHeader, OggStreamCodec, OpusDecoder, OpusHead, OpusMultistreamDecoder,
    OpusPacketDecoder, OpusTags, SliceReader, VecWriter, WaveSampleEncoding, decode_opus_bytes_f32,
    decode_opus_bytes_f32_with_loop, decode_opus_bytes_i16, decode_opus_file_f32_with_loop,
    open_decoder_from_bytes, opus_q8_gain_to_linear, probe_container, probe_ogg_header_codec,
    probe_stream, pump_decoder_to_stream,
};
use dotrs_audio::{AudioOutputOptions, AudioOutputStream, AudioQuota, OutputTarget};

use crate::test_codec_opus_builder::{
    build_ogg_opus_stream, make_code0_packet, make_multistream_packet, make_opus_head_bytes,
    make_opus_tags_bytes, make_synth_payload,
};

fn build_sample_ogg_opus(
    pre_skip: u16,
    gain_q8: i16,
    packet_count: usize,
    eos_trim: u64,
) -> Result<Vec<u8>, String> {
    let head = make_opus_head_bytes(1, 2, pre_skip, 44_100, gain_q8, 0, 1, 1, &[]);
    let tags = make_opus_tags_bytes(
        "dotrs-audio-test",
        &[
            ("TITLE", "Opus Test Track"),
            ("R128_TRACK_GAIN", "-512"),
            ("R128_ALBUM_GAIN", "256"),
            ("LOOPSTART", "480"),
            ("LOOPLENGTH", "1920"),
            ("DESCRIPTION", &"X".repeat(260)),
        ],
    );
    let mut audio_packets = Vec::with_capacity(packet_count);
    for i in 0..packet_count {
        let pkt = make_code0_packet(31, true, &make_synth_payload(48, 0x1000 + (i as u32) * 17));
        let raw_end = ((i.saturating_add(1)) as u64).saturating_mul(960);
        let granule = if i.saturating_add(1) == packet_count {
            raw_end.saturating_sub(eos_trim)
        } else {
            raw_end
        };
        audio_packets.push((pkt, granule as i64));
    }
    build_ogg_opus_stream(&head, &tags, &audio_packets, 256)
}

pub fn test_opus_ogg_preskip_trim_gain_and_tags() -> Result<(), String> {
    let pre_skip = 312u16;
    let eos_trim = 200u64;
    let packet_count = 8usize;
    let expected_frames = (packet_count as u64)
        .saturating_mul(960)
        .saturating_sub(pre_skip as u64)
        .saturating_sub(eos_trim);

    let ogg_gain0 = build_sample_ogg_opus(pre_skip, 0, packet_count, eos_trim)?;
    let ogg_gain_m6 = build_sample_ogg_opus(pre_skip, -1_536, packet_count, eos_trim)?;

    let quota = CodecQuota::new();
    let (info0, loop0, pcm0) = decode_opus_bytes_f32_with_loop(&ogg_gain0, &quota)
        .map_err(|e| format!("Ogg Opus 復号失敗: {}", e.message()))?;
    if info0.sample_rate != 48_000
        || info0.channels != 2
        || info0.encoding != WaveSampleEncoding::Opus
        || info0.total_frames != Some(expected_frames)
    {
        return Err(String::from("Ogg Opus AudioStreamInfo が期待値と不一致"));
    }
    let got_frames = (pcm0.len() / 2) as u64;
    if got_frames != expected_frames {
        return Err(format!(
            "pre_skip/EOS トリム後フレーム数不一致: got={got_frames} exp={expected_frames}"
        ));
    }
    if loop0.map(|l| (l.start_frame, l.end_frame, l.length_frames))
        != Some((480, Some(2_400), Some(1_920)))
    {
        return Err(String::from("OpusTags ゲーム用ループ情報不一致"));
    }

    // Q7.8 output_gain (-6.02 dB ≒ 0.5x および +2.0 dB) 検証
    let ogg_gain_p2 = build_sample_ogg_opus(pre_skip, 512, packet_count, eos_trim)?;
    let (_, pcm_m6) = decode_opus_bytes_f32(&ogg_gain_m6, &quota)
        .map_err(|_| String::from("gain -6dB 復号失敗"))?;
    let (_, pcm_p2) = decode_opus_bytes_f32(&ogg_gain_p2, &quota)
        .map_err(|_| String::from("gain +2dB 復号失敗"))?;
    let expected_ratio = opus_q8_gain_to_linear(-1_536);
    let expected_p2 = opus_q8_gain_to_linear(512);
    if (opus_q8_gain_to_linear(0) - 1.0f32).abs() > 1e-7f32 {
        return Err(String::from("output_gain_q8=0 が厳密 1.0 ではありません"));
    }
    let mut e0 = 0.0f32;
    let mut em6 = 0.0f32;
    for (&a, &b) in pcm0.iter().zip(pcm_m6.iter()) {
        e0 += a * a;
        em6 += b * b;
    }
    if e0 > 1e-6f32 {
        let ratio_sq = em6 / e0;
        let exp_sq = expected_ratio * expected_ratio;
        if (ratio_sq - exp_sq).abs() > 0.05f32 {
            return Err(format!(
                "output_gain_q8 (-6dB) 比率不一致: got={ratio_sq} exp={exp_sq}"
            ));
        }
        // +2.0 dB はサニタイズクランプ込みでサンプル単位の完全一致を検証
        let mut max_p2_err = 0.0f32;
        for (&a, &c) in pcm0.iter().zip(pcm_p2.iter()) {
            let exp_c = (a * expected_p2).clamp(-1.0f32, 1.0f32);
            let err = (c - exp_c).abs();
            if err > max_p2_err {
                max_p2_err = err;
            }
        }
        if max_p2_err > 1e-5f32 {
            return Err(format!(
                "output_gain_q8 (+2dB) 誤差超過: max_err={max_p2_err}"
            ));
        }
    }

    // LOOPEND タグ検証
    let head_end = make_opus_head_bytes(1, 2, pre_skip, 48_000, 0, 0, 1, 1, &[]);
    let tags_end = make_opus_tags_bytes("dotrs-test", &[("LOOPSTART", "240"), ("LOOPEND", "1920")]);
    let ogg_end = build_ogg_opus_stream(
        &head_end,
        &tags_end,
        &[(
            make_code0_packet(31, true, &make_synth_payload(40, 0x2222)),
            960,
        )],
        256,
    )?;
    let (_, loop_end, _) = decode_opus_bytes_f32_with_loop(&ogg_end, &quota)
        .map_err(|_| String::from("LOOPEND ストリーム復号失敗"))?;
    if loop_end.map(|l| (l.start_frame, l.end_frame, l.length_frames))
        != Some((240, Some(1_920), Some(1_680)))
    {
        return Err(String::from("LOOPEND ゲーム用ループ情報不一致"));
    }

    // OpusTags 詳細 + GaplessInfo 検証
    let dec = OpusDecoder::open_with_quota(SliceReader::new(&ogg_gain0), quota)
        .map_err(|_| String::from("OpusDecoder open 失敗"))?;
    if dec.vendor() != "dotrs-audio-test"
        || dec.opus_tags().r128_track_gain_q8() != Some(-512)
        || dec.opus_tags().r128_album_gain_q8() != Some(256)
        || dec.gapless_info().encoder_delay() != pre_skip
    {
        return Err(String::from("OpusTags / GaplessInfo 属性不一致"));
    }
    Ok(())
}

pub fn test_opus_multistream_families() -> Result<(), String> {
    // 1. Family 1: 6ch 5.1 surround (4 streams, 2 coupled)
    let map6: [u8; 6] = [0, 4, 1, 2, 3, 5];
    let head6 = make_opus_head_bytes(1, 6, 0, 48_000, 0, 1, 4, 2, &map6);
    let tags = make_opus_tags_bytes("dotrs", &[]);
    let ms_pkt6 = make_multistream_packet(4, 2, 0x3333);
    let ogg6 = build_ogg_opus_stream(&head6, &tags, &[(ms_pkt6.clone(), 960)], 512)?;
    let (info6, pcm6) = decode_opus_bytes_f32(&ogg6, &CodecQuota::new())
        .map_err(|e| format!("Family 1 6ch 復号失敗: {}", e.message()))?;
    if info6.channels != 6 || pcm6.len() != 960 * 6 {
        return Err(String::from("Family 1 6ch 出力長不一致"));
    }

    // 2. Family 255: 4ch 離散 + 無音チャネル 255 が厳密 0.0 出力
    let map4: [u8; 4] = [0, 255, 1, 255];
    let mut ms_dec = OpusMultistreamDecoder::create(48_000, 4, 1, 1, &map4)
        .map_err(|_| String::from("Family 255 デコーダ作成失敗"))?;
    let pkt_stereo = make_code0_packet(31, true, &make_synth_payload(48, 0x4444));
    let mut out4 = vec![0.0f32; 960 * 4];
    let got4 = ms_dec
        .decode_packet_f32(&pkt_stereo, &mut out4)
        .map_err(|_| String::from("Family 255 復号失敗"))?;
    if got4 != 960 {
        return Err(String::from("Family 255 フレーム数不一致"));
    }
    for f in 0..960 {
        let ch1 = out4.get(f * 4 + 1).copied().unwrap_or(1.0);
        let ch3 = out4.get(f * 4 + 3).copied().unwrap_or(1.0);
        if ch1 != 0.0f32 || ch3 != 0.0f32 {
            return Err(String::from(
                "mapping=255 無音チャネルが 0.0 ではありません",
            ));
        }
    }
    let _ = ms_pkt6;
    Ok(())
}

pub fn test_opus_seek_probe_and_file_bridge() -> Result<(), String> {
    // 10 パケット (9600 raw frames, pre_skip=312 -> 9288 logical frames)
    let ogg = build_sample_ogg_opus(312, 0, 10, 0)?;
    let quota = CodecQuota::new();

    // 1. 自動判別（probe_container / probe_ogg_header_codec / probe_stream / open_decoder_from_bytes）
    if probe_container(&ogg) != ContainerFormat::Ogg {
        return Err(String::from("probe_container が Ogg を返しません"));
    }
    if probe_ogg_header_codec(&ogg) != OggStreamCodec::Opus {
        return Err(String::from("probe_ogg_header_codec が Opus を返しません"));
    }
    // Ogg Vorbis BOS ページとの誤判定なし確認
    let vorbis_bos = b"\x01vorbis\x00\x00\x00\x00\x02\x80\xBB\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xB8\x01";
    let mut vw = VecWriter::new(4096);
    {
        let mut vm = OggMuxer::new(&mut vw, OggMuxOptions::new().with_stream_serial(9));
        vm.write_bos_packet(vorbis_bos, 0)
            .map_err(|_| String::from("Vorbis BOS 作成失敗"))?;
    }
    if probe_ogg_header_codec(&vw.into_vec()) != OggStreamCodec::Vorbis {
        return Err(String::from(
            "probe_ogg_header_codec が Vorbis を誤識別しました",
        ));
    }
    let probed_info = probe_stream(&mut SliceReader::new(&ogg), &quota)
        .map_err(|_| String::from("probe_stream 失敗"))?;
    if probed_info.encoding != WaveSampleEncoding::Opus || probed_info.sample_rate != 48_000 {
        return Err(String::from("probe_stream が Opus 情報を返しません"));
    }
    let mut dyn_dec = open_decoder_from_bytes(&ogg, &quota)
        .map_err(|_| String::from("open_decoder_from_bytes 失敗"))?;
    let stream_opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_target(OutputTarget::Memory);
    let mut out_stream = AudioOutputStream::create(&stream_opts)
        .map_err(|e| format!("AudioOutputStream 作成失敗: {}", e.message()))?;
    let pumped = pump_decoder_to_stream(dyn_dec.as_mut(), &mut out_stream, 512)
        .map_err(|e| format!("pump_decoder_to_stream 失敗: {}", e.message()))?;
    out_stream.close();
    if pumped == 0 {
        return Err(String::from("pump_decoder_to_stream が 0 フレームでした"));
    }

    // 2. 80ms プリロール付き seek_to_frame（0 / 1500 / 5000［>3840］/ 末尾付近 / EOF）
    let mut dec = OpusDecoder::open_with_quota(SliceReader::new(&ogg), quota)
        .map_err(|_| String::from("OpusDecoder open 失敗"))?;
    let total = dec.total_frames().unwrap_or(0);
    for target in [
        0u64,
        1_500,
        5_000,
        total.saturating_sub(200),
        total.saturating_add(500),
    ] {
        let landed = dec
            .seek_to_frame(target)
            .map_err(|_| format!("seek_to_frame({target}) 失敗"))?;
        let exp = target.min(total);
        if landed != exp || dec.position_frames() != exp {
            return Err(format!(
                "seek_to_frame({target}) 着地不一致: got={landed} exp={exp}"
            ));
        }
        if exp < total {
            let mut tmp = [0.0f32; 64];
            let got = dec
                .decode_frames_f32(&mut tmp)
                .map_err(|_| String::from("シーク後復号失敗"))?;
            if got == 0 || !tmp.iter().all(|v| v.is_finite()) {
                return Err(format!("シーク後({target}) 復号不正"));
            }
        }
    }

    // 3. TempDirectory 経由のファイルブリッジ検証
    let temp_dir = TempDirectory::create().map_err(|_| String::from("TempDirectory 作成失敗"))?;
    let file_path = temp_dir.path().join("sample.opus");
    File::write_all_bytes(&file_path, &ogg).map_err(|_| String::from("一時 .opus 書込失敗"))?;
    let (f_info, f_loop, f_pcm) = decode_opus_file_f32_with_loop(&file_path, &quota)
        .map_err(|_| String::from("decode_opus_file_f32_with_loop 失敗"))?;
    let _ = dotrs_audio::codec::decode_opus_file_to_f32(&file_path, &AudioQuota::new())
        .map_err(|_| String::from("facade decode_opus_file_to_f32 失敗"))?;
    if f_info.total_frames != Some(total) || f_loop.is_none() || (f_pcm.len() / 2) as u64 != total {
        return Err(String::from("ファイルデコード結果不一致"));
    }
    Ok(())
}

pub fn test_opus_malicious_headers_and_quota() -> Result<(), String> {
    let quota = CodecQuota::new()
        .with_max_channels(8)
        .with_max_metadata_bytes(128);

    // 1. 不正バージョン (0, 16, 255)
    for ver in [0u8, 16u8, 255u8] {
        let h = make_opus_head_bytes(ver, 2, 0, 48_000, 0, 0, 1, 1, &[]);
        if OpusHead::parse_packet(&h, &quota).is_ok() {
            return Err(format!("OpusHead version={ver} が拒否されません"));
        }
    }
    // 2. channels == 0
    if OpusHead::parse_packet(
        &make_opus_head_bytes(1, 0, 0, 48_000, 0, 0, 1, 0, &[]),
        &quota,
    )
    .is_ok()
    {
        return Err(String::from("channels=0 が拒否されません"));
    }
    // 3. Family 0 で channels == 3
    if OpusHead::parse_packet(
        &make_opus_head_bytes(1, 3, 0, 48_000, 0, 0, 1, 0, &[]),
        &quota,
    )
    .is_ok()
    {
        return Err(String::from("Family 0 channels=3 が拒否されません"));
    }
    // 4. 未定義 mapping_family (2, 99)
    for fam in [2u8, 99u8] {
        let h = make_opus_head_bytes(1, 2, 0, 48_000, 0, fam, 1, 1, &[0, 1]);
        if OpusHead::parse_packet(&h, &quota).is_ok() {
            return Err(format!("mapping_family={fam} が拒否されません"));
        }
    }
    // 5. 範囲外ストリームインデックス
    if OpusHead::parse_packet(
        &make_opus_head_bytes(1, 2, 0, 48_000, 0, 1, 1, 0, &[0, 5]),
        &quota,
    )
    .is_ok()
    {
        return Err(String::from("範囲外 mapping が拒否されません"));
    }
    // 6. CodecQuota チャネル数超過・巨大 OpusTags
    if OpusHead::parse_packet(
        &make_opus_head_bytes(1, 16, 0, 48_000, 0, 255, 16, 0, &[0u8; 16]),
        &quota,
    )
    .err()
    .map(|e| e.kind())
        != Some(CodecErrorKind::QuotaExceeded)
    {
        return Err(String::from("チャネル数クォータ超過が拒否されません"));
    }
    let big_tags = make_opus_tags_bytes(&"V".repeat(256), &[]);
    if OpusTags::parse_packet(&big_tags, &quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::QuotaExceeded)
    {
        return Err(String::from("巨大 OpusTags クォータ超過が拒否されません"));
    }

    // 7. BOS ページに OpusTags が同居（RFC 7845 §3 違反）
    let head = make_opus_head_bytes(1, 1, 0, 48_000, 0, 0, 1, 0, &[]);
    let tags = make_opus_tags_bytes("v", &[]);
    let audio_pkt = make_code0_packet(31, false, &[1, 2, 3]);
    let mut bos_body = Vec::new();
    bos_body.extend_from_slice(&head);
    bos_body.extend_from_slice(&tags);
    let bos_hdr = OggPageHeader::create(
        OggPageFlags::BOS,
        0,
        1,
        0,
        &[head.len() as u8, tags.len() as u8],
    )
    .map_err(|_| String::from("mixed BOS ヘッダ作成失敗"))?;
    let bos_page = OggPage {
        offset: 0,
        header: bos_hdr,
        body: bos_body,
    };
    let mut mixed_bytes = bos_page.encode_bytes();
    let audio_hdr = OggPageHeader::create(OggPageFlags::EOS, 960, 1, 1, &[audio_pkt.len() as u8])
        .map_err(|_| String::from("mixed audio ヘッダ作成失敗"))?;
    mixed_bytes.extend_from_slice(
        &OggPage {
            offset: 0,
            header: audio_hdr,
            body: audio_pkt.clone(),
        }
        .encode_bytes(),
    );
    if OpusDecoder::open_with_quota(SliceReader::new(&mixed_bytes), CodecQuota::new()).is_ok() {
        return Err(String::from("BOS ページへの OpusTags 同居が拒否されません"));
    }

    // 7b. OpusTags ページに音声パケットが同居（RFC 7845 §3 違反）
    let p0_hdr = OggPageHeader::create(OggPageFlags::BOS, 0, 10, 0, &[head.len() as u8])
        .map_err(|_| String::from("tags+audio BOS ヘッダ作成失敗"))?;
    let mut tags_audio_body = Vec::new();
    tags_audio_body.extend_from_slice(&tags);
    tags_audio_body.extend_from_slice(&audio_pkt);
    let p1_hdr = OggPageHeader::create(
        OggPageFlags::EOS,
        0,
        10,
        1,
        &[tags.len() as u8, audio_pkt.len() as u8],
    )
    .map_err(|_| String::from("tags+audio page1 ヘッダ作成失敗"))?;
    let mut tags_mixed = OggPage {
        offset: 0,
        header: p0_hdr,
        body: head.clone(),
    }
    .encode_bytes();
    tags_mixed.extend_from_slice(
        &OggPage {
            offset: 0,
            header: p1_hdr,
            body: tags_audio_body,
        }
        .encode_bytes(),
    );
    if OpusDecoder::open_with_quota(SliceReader::new(&tags_mixed), CodecQuota::new()).is_ok() {
        return Err(String::from(
            "OpusTags ページへの音声パケット同居が拒否されません",
        ));
    }

    // 7c. ページ CRC 1 ビット破損の拒否
    let mut crc_bad = build_ogg_opus_stream(&head, &tags, &[(audio_pkt.clone(), 960)], 256)?;
    let last_idx = crc_bad.len().saturating_sub(1);
    if let Some(b) = crc_bad.get_mut(last_idx) {
        *b ^= 0x01;
    }
    let mut crc_res = OpusDecoder::open_with_quota(SliceReader::new(&crc_bad), CodecQuota::new());
    let crc_rejected = match crc_res {
        Err(_) => true,
        Ok(ref mut d) => {
            let mut tmp = [0.0f32; 960];
            d.decode_frames_f32(&mut tmp).is_err()
        }
    };
    if !crc_rejected {
        return Err(String::from("Ogg ページ CRC 1 ビット破損が拒否されません"));
    }

    // 8. OpusTags 欠落
    let mut no_tags_w = VecWriter::new(65_536);
    {
        let mut mx = OggMuxer::new(&mut no_tags_w, OggMuxOptions::new().with_stream_serial(2));
        mx.write_bos_packet(&head, 0)
            .map_err(|_| String::from("no_tags BOS 失敗"))?;
        mx.write_packet(&audio_pkt, 960, true)
            .map_err(|_| String::from("no_tags audio 失敗"))?;
    }
    if OpusDecoder::open_with_quota(SliceReader::new(&no_tags_w.into_vec()), CodecQuota::new())
        .is_ok()
    {
        return Err(String::from("OpusTags 欠落が拒否されません"));
    }

    // 9. eos_granule < pre_skip
    let bad_eos = build_ogg_opus_stream(
        &make_opus_head_bytes(1, 1, 1_500, 48_000, 0, 0, 1, 0, &[]),
        &tags,
        &[(make_code0_packet(31, false, &[1, 2, 3]), 960)],
        256,
    )?;
    if OpusDecoder::open_with_quota(SliceReader::new(&bad_eos), CodecQuota::new()).is_ok() {
        return Err(String::from("eos_granule < pre_skip が拒否されません"));
    }
    // 10. 初回非 EOS 音声ページの granule < page_samples（独立ページで確実に検証）
    let bg_p0 = make_code0_packet(31, false, &[1, 2, 3, 4]);
    let bg_p1 = make_code0_packet(31, false, &[5, 6, 7, 8]);
    let mut bad_g = OggPage {
        offset: 0,
        header: OggPageHeader::create(OggPageFlags::BOS, 0, 20, 0, &[head.len() as u8])
            .map_err(|_| String::from("bad_g BOS 作成失敗"))?,
        body: head.clone(),
    }
    .encode_bytes();
    bad_g.extend_from_slice(
        &OggPage {
            offset: 0,
            header: OggPageHeader::create(OggPageFlags::NONE, 0, 20, 1, &[tags.len() as u8])
                .map_err(|_| String::from("bad_g tags 作成失敗"))?,
            body: tags.clone(),
        }
        .encode_bytes(),
    );
    bad_g.extend_from_slice(
        &OggPage {
            offset: 0,
            header: OggPageHeader::create(OggPageFlags::NONE, 100, 20, 2, &[bg_p0.len() as u8])
                .map_err(|_| String::from("bad_g audio0 作成失敗"))?,
            body: bg_p0,
        }
        .encode_bytes(),
    );
    bad_g.extend_from_slice(
        &OggPage {
            offset: 0,
            header: OggPageHeader::create(OggPageFlags::EOS, 1_920, 20, 3, &[bg_p1.len() as u8])
                .map_err(|_| String::from("bad_g audio1 作成失敗"))?,
            body: bg_p1,
        }
        .encode_bytes(),
    );
    let mut bad_g_dec = OpusDecoder::open_with_quota(SliceReader::new(&bad_g), CodecQuota::new())
        .map_err(|_| String::from("bad_g open 失敗"))?;
    let mut sink = [0.0f32; 960];
    if bad_g_dec.decode_frames_f32(&mut sink).is_ok() {
        return Err(String::from(
            "初回音声ページ granule < samples が拒否されません",
        ));
    }

    Ok(())
}

fn digest_f32(samples: &[f32]) -> (u32, u64) {
    let mut bytes = Vec::with_capacity(samples.len().saturating_mul(4));
    for &s in samples {
        bytes.extend_from_slice(&s.to_bits().to_le_bytes());
    }
    (Crc32::hash_to_u32(&bytes), XxHash64::hash_to_u64(&bytes))
}

fn digest_i16(samples: &[i16]) -> (u32, u64) {
    let mut bytes = Vec::with_capacity(samples.len().saturating_mul(2));
    for &s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    (Crc32::hash_to_u32(&bytes), XxHash64::hash_to_u64(&bytes))
}

pub fn test_opus_three_env_zero_ulp_digests() -> Result<(), String> {
    let mut dec = OpusPacketDecoder::create_48k(2)
        .map_err(|_| String::from("ダイジェスト用デコーダ作成失敗"))?;

    // SILK WB Stereo 20ms
    let mut silk_out = vec![0.0f32; 960 * 2];
    let _ = dec
        .decode_packet_f32(
            &make_code0_packet(9, true, &make_synth_payload(56, 0xCAFE_0001)),
            &mut silk_out,
        )
        .map_err(|_| String::from("SILK ダイジェスト復号失敗"))?;
    let d_silk = digest_f32(&silk_out);

    // Hybrid FB Stereo 20ms
    let mut hyb_out = vec![0.0f32; 960 * 2];
    let _ = dec
        .decode_packet_f32(
            &make_code0_packet(15, true, &make_synth_payload(64, 0xCAFE_0002)),
            &mut hyb_out,
        )
        .map_err(|_| String::from("Hybrid ダイジェスト復号失敗"))?;
    let d_hyb = digest_f32(&hyb_out);

    // CELT FB Stereo 20ms
    let mut celt_out = vec![0.0f32; 960 * 2];
    let _ = dec
        .decode_packet_f32(
            &make_code0_packet(31, true, &make_synth_payload(72, 0xCAFE_0003)),
            &mut celt_out,
        )
        .map_err(|_| String::from("CELT ダイジェスト復号失敗"))?;
    let d_celt = digest_f32(&celt_out);

    // PLC 20ms
    let mut plc_out = vec![0.0f32; 960 * 2];
    let _ = dec
        .conceal_packet_f32(960, &mut plc_out)
        .map_err(|_| String::from("PLC ダイジェスト復号失敗"))?;
    let d_plc = digest_f32(&plc_out);

    // Ogg Opus i16
    let ogg = build_sample_ogg_opus(312, 512, 4, 120)?;
    let (_, ogg_i16) = decode_opus_bytes_i16(&ogg, &CodecQuota::new())
        .map_err(|_| String::from("Ogg Opus i16 ダイジェスト復号失敗"))?;
    let d_ogg = digest_i16(&ogg_i16);

    const EXP_SILK: (u32, u64) = (0xF81F_64F6, 0x8FAC_DBDC_A53E_4CD7);
    const EXP_HYB: (u32, u64) = (0x2A71_85A6, 0x737E_D709_B359_D0F1);
    const EXP_CELT: (u32, u64) = (0x1127_D72C, 0xAE1C_B2F1_6DD5_03F5);
    const EXP_PLC: (u32, u64) = (0x737A_A8A8, 0x4860_18E7_0418_B9F5);
    const EXP_OGG: (u32, u64) = (0x36D7_54C9, 0x5FC2_9D6C_0FA1_10EA);

    Console::write_line(&format!(
        "  INFO: Opus SILK=(0x{:08X}, 0x{:016X}) HYB=(0x{:08X}, 0x{:016X}) CELT=(0x{:08X}, 0x{:016X})",
        d_silk.0, d_silk.1, d_hyb.0, d_hyb.1, d_celt.0, d_celt.1
    ));
    Console::write_line(&format!(
        "  INFO: Opus PLC=(0x{:08X}, 0x{:016X}) OGG=(0x{:08X}, 0x{:016X})",
        d_plc.0, d_plc.1, d_ogg.0, d_ogg.1
    ));

    if d_silk != EXP_SILK
        || d_hyb != EXP_HYB
        || d_celt != EXP_CELT
        || d_plc != EXP_PLC
        || d_ogg != EXP_OGG
    {
        return Err(format!(
            "Opus ダイジェスト確定値表示: SILK=(0x{:08X},0x{:016X}) HYB=(0x{:08X},0x{:016X}) CELT=(0x{:08X},0x{:016X}) PLC=(0x{:08X},0x{:016X}) OGG=(0x{:08X},0x{:016X})",
            d_silk.0,
            d_silk.1,
            d_hyb.0,
            d_hyb.1,
            d_celt.0,
            d_celt.1,
            d_plc.0,
            d_plc.1,
            d_ogg.0,
            d_ogg.1
        ));
    }
    Ok(())
}
