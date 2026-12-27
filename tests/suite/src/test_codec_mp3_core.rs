//! MP3 ヘッダ・2 フレーム同期・ID3v2/v1/APEv2 スキップ・Xing/Info/LAME/VBRI 解析テストです。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs_audio::codec::{
    CodecErrorKind, CodecQuota, MP3_DECODER_DELAY, Mp3ChannelMode, Mp3DecodeOptions, Mp3Decoder,
    Mp3FrameHeader, Mp3VbrHeaderKind, MpegVersion, SliceReader, compute_frame_crc16,
    decode_synchsafe_u32, find_first_sync_in_slice, find_trailing_tag_end, is_valid_id3v2_header,
    skip_leading_id3v2,
};

use crate::test_codec_mp3_builder::{
    SynthGranuleSpec, build_apev2_tag, build_id3v1_tag, build_id3v2_tag,
    build_itun_smpb_comm_payload, build_mp3_frames, build_vbri_frame, build_xing_lame_frame,
    make_mpeg_header_bytes,
};

pub fn test_mp3_headers_all_rates_modes_and_crc() -> Result<(), String> {
    let rates: [(MpegVersion, u8, u32, u32); 9] = [
        (MpegVersion::Mpeg1, 0, 44_100, 417),
        (MpegVersion::Mpeg1, 1, 48_000, 384),
        (MpegVersion::Mpeg1, 2, 32_000, 576),
        (MpegVersion::Mpeg2, 0, 22_050, 208),
        (MpegVersion::Mpeg2, 1, 24_000, 192),
        (MpegVersion::Mpeg2, 2, 16_000, 288),
        (MpegVersion::Mpeg2_5, 0, 11_025, 417),
        (MpegVersion::Mpeg2_5, 1, 12_000, 384),
        (MpegVersion::Mpeg2_5, 2, 8_000, 576),
    ];

    for (ver, sr_idx, expected_sr, expected_len) in rates {
        let br_idx = match ver {
            MpegVersion::Mpeg1 => 9u8,   // 128 kbps
            MpegVersion::Mpeg2 => 8u8,   // 64 kbps
            MpegVersion::Mpeg2_5 => 8u8, // 64 kbps
        };
        let hdr_bytes = make_mpeg_header_bytes(
            ver,
            3,
            false,
            br_idx,
            sr_idx,
            false,
            Mp3ChannelMode::Stereo,
            0,
        );
        let hdr = Mp3FrameHeader::parse_layer3(&hdr_bytes)
            .ok_or_else(|| format!("ヘッダ解析失敗: {expected_sr} Hz"))?;
        if hdr.sample_rate != expected_sr || hdr.frame_bytes != (expected_len as usize) {
            return Err(format!(
                "レート/長不一致: got=({}, {}) exp=({}, {})",
                hdr.sample_rate, hdr.frame_bytes, expected_sr, expected_len
            ));
        }

        let padded_bytes =
            make_mpeg_header_bytes(ver, 3, true, br_idx, sr_idx, true, Mp3ChannelMode::Mono, 0);
        let padded = Mp3FrameHeader::parse_layer3(&padded_bytes)
            .ok_or_else(|| String::from("パディング+CRC ヘッダ解析失敗"))?;
        if padded.frame_bytes != (expected_len as usize).saturating_add(1)
            || !padded.has_crc
            || padded.side_info_offset() != 6
            || padded.channels() != 1
        {
            return Err(String::from("パディング/CRC/Mono 属性が不正です"));
        }
    }

    let modes = [
        (Mp3ChannelMode::Stereo, 2u16, 0u8, false, false),
        (Mp3ChannelMode::JointStereo, 2u16, 0b11u8, true, true),
        (Mp3ChannelMode::DualChannel, 2u16, 0u8, false, false),
        (Mp3ChannelMode::Mono, 1u16, 0u8, false, false),
    ];
    for (mode, exp_ch, ext, exp_ms, exp_is) in modes {
        let b = make_mpeg_header_bytes(MpegVersion::Mpeg1, 3, false, 9, 0, false, mode, ext);
        let h = Mp3FrameHeader::parse_layer3(&b)
            .ok_or_else(|| String::from("チャンネルモードヘッダ解析失敗"))?;
        if h.channels() != exp_ch || h.ms_stereo() != exp_ms || h.intensity_stereo() != exp_is {
            return Err(String::from("チャンネルモード属性不一致"));
        }
    }

    let crc = compute_frame_crc16([0x90, 0x00], &[0u8; 17]);
    if crc == 0 {
        return Err(String::from("CRC-16 算出値が異常に 0 です"));
    }
    Ok(())
}

pub fn test_mp3_sync_lock_false_sync_and_errors() -> Result<(), String> {
    let hdr = make_mpeg_header_bytes(
        MpegVersion::Mpeg1,
        3,
        false,
        9,
        0,
        false,
        Mp3ChannelMode::Mono,
        0,
    );
    let specs = [
        SynthGranuleSpec::long(160, 1, (1, 0)),
        SynthGranuleSpec::long(160, 1, (1, 0)),
    ];
    let valid_frames = build_mp3_frames(&[hdr, hdr], &specs, false)?;

    // 先頭ジャンク＋単発偽同期バイト（0xFF 0xFB 0x90 0x00 の後に無関係バイト）
    let mut noisy = Vec::new();
    noisy.extend_from_slice(b"JUNK_BYTES!");
    noisy.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
    noisy.extend_from_slice(&[0xAA; 16]);
    noisy.extend_from_slice(&valid_frames);
    let expected_off = noisy.len().saturating_sub(valid_frames.len());

    let (found, _) = find_first_sync_in_slice(&noisy, 0, noisy.len(), 1024)
        .map_err(|e| format!("偽同期スキップ失敗: {}", e.message()))?;
    if found != expected_off {
        return Err(format!(
            "2 フレーム同期ロック位置不一致: got={found} exp={expected_off}"
        ));
    }

    // Layer I / Layer II は UnsupportedEncoding で安全拒否
    let l1_hdr = make_mpeg_header_bytes(
        MpegVersion::Mpeg1,
        1,
        false,
        9,
        0,
        false,
        Mp3ChannelMode::Stereo,
        0,
    );
    let l2_hdr = make_mpeg_header_bytes(
        MpegVersion::Mpeg1,
        2,
        false,
        9,
        0,
        false,
        Mp3ChannelMode::Stereo,
        0,
    );
    let l1_len = 312usize;
    let mut l1_stream = vec![0u8; l1_len.saturating_mul(2)];
    if let Some(d) = l1_stream.get_mut(0..4) {
        d.copy_from_slice(&l1_hdr);
    }
    if let Some(d) = l1_stream.get_mut(l1_len..l1_len.saturating_add(4)) {
        d.copy_from_slice(&l1_hdr);
    }
    let l2_len = 522usize;
    let mut l2_stream = vec![0u8; l2_len.saturating_mul(2)];
    if let Some(d) = l2_stream.get_mut(0..4) {
        d.copy_from_slice(&l2_hdr);
    }
    if let Some(d) = l2_stream.get_mut(l2_len..l2_len.saturating_add(4)) {
        d.copy_from_slice(&l2_hdr);
    }
    let quota = CodecQuota::new();
    if Mp3Decoder::open_with_quota(SliceReader::new(&l1_stream), quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::UnsupportedEncoding)
    {
        return Err(String::from(
            "Layer I が UnsupportedEncoding で拒否されません",
        ));
    }
    if Mp3Decoder::open_with_quota(SliceReader::new(&l2_stream), quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::UnsupportedEncoding)
    {
        return Err(String::from(
            "Layer II が UnsupportedEncoding で拒否されません",
        ));
    }

    // 予約バージョン / 不正ビットレート (0, 15)
    let bad_br0 = [0xFF, 0xFB, 0x00, 0x00];
    let bad_br15 = [0xFF, 0xFB, 0xF0, 0x00];
    let bad_ver = [0xFF, 0xEA, 0x90, 0x00];
    if Mp3FrameHeader::parse_layer3(&bad_br0).is_some()
        || Mp3FrameHeader::parse_layer3(&bad_br15).is_some()
        || Mp3FrameHeader::parse_layer3(&bad_ver).is_some()
    {
        return Err(String::from("不正 MP3 ヘッダが受理されました"));
    }

    // 巨大 ID3v2 タグに対するクォータ防御
    let big_id3 = build_id3v2_tag(4, false, &[(b"TIT2", &[0x41u8; 256])], 0);
    let tight = CodecQuota::new().with_max_metadata_bytes(128);
    if skip_leading_id3v2(
        &mut SliceReader::new(&big_id3),
        big_id3.len() as u64,
        &tight,
    )
    .err()
    .map(|e| e.kind())
        != Some(CodecErrorKind::QuotaExceeded)
    {
        return Err(String::from("ID3v2 クォータ超過が拒否されません"));
    }
    Ok(())
}

pub fn test_mp3_tags_id3_ape_xing_lame_and_vbri() -> Result<(), String> {
    if decode_synchsafe_u32([0x00, 0x00, 0x02, 0x01]) != Some(257)
        || decode_synchsafe_u32([0x80, 0x00, 0x00, 0x00]).is_some()
    {
        return Err(String::from("Synchsafe 整数復号が不正です"));
    }
    if !is_valid_id3v2_header(b"ID3\x04\x00\x00\x00\x00\x00\x00")
        || is_valid_id3v2_header(b"ID3\xFF\x00\x00\x00\x00\x00\x00")
        || is_valid_id3v2_header(b"ID3\x04\x00\x00\x80\x00\x00\x00")
    {
        return Err(String::from("ID3v2 ヘッダ検証が不正です"));
    }

    // 連続 ID3v2.3 + ID3v2.4(Footer + iTunSMPB) + Xing/LAME + 2 音声フレーム + APEv2 + ID3v1
    let comm = build_itun_smpb_comm_payload(576, 1080, 648);
    let id3_a = build_id3v2_tag(3, false, &[(b"TIT2", b"\x00Track")], 4);
    let id3_b = build_id3v2_tag(4, true, &[(b"COMM", &comm)], 2);
    let hdr = make_mpeg_header_bytes(
        MpegVersion::Mpeg1,
        3,
        false,
        9,
        0,
        false,
        Mp3ChannelMode::Stereo,
        0,
    );
    let xing = build_xing_lame_frame(
        hdr,
        b"Xing",
        Some(2),
        Some(834),
        Some((b"LAME3.100", 576, 1080)),
    )?;
    let audio = build_mp3_frames(
        &[hdr, hdr],
        &[
            SynthGranuleSpec::long(160, 1, (1, 1)),
            SynthGranuleSpec::long(160, 1, (1, 1)),
        ],
        false,
    )?;
    let ape = build_apev2_tag(b"ARTIST\0dotrs", true);
    let id3v1 = build_id3v1_tag(b"dotrs-audio");

    let mut full = Vec::new();
    full.extend_from_slice(&id3_a);
    full.extend_from_slice(&id3_b);
    let audio_start = full.len() as u64;
    full.extend_from_slice(&xing);
    full.extend_from_slice(&audio);
    let audio_end_exp = full.len() as u64;
    full.extend_from_slice(&ape);
    full.extend_from_slice(&id3v1);

    let quota = CodecQuota::new();
    let skip = skip_leading_id3v2(&mut SliceReader::new(&full), full.len() as u64, &quota)
        .map_err(|e| format!("ID3v2 スキップ失敗: {}", e.message()))?;
    if skip.audio_start_offset != audio_start || skip.tag_count != 2 {
        return Err(format!(
            "ID3v2 連続スキップ不一致: off={} exp={} count={}",
            skip.audio_start_offset, audio_start, skip.tag_count
        ));
    }
    let Some(itun) = skip.itun_smpb else {
        return Err(String::from("iTunSMPB が抽出できませんでした"));
    };
    if itun.encoder_delay != 576
        || itun.encoder_padding != 1080
        || itun.valid_pcm_frames != Some(648)
    {
        return Err(String::from("iTunSMPB フィールド値が一致しません"));
    }

    let got_end =
        find_trailing_tag_end(&mut SliceReader::new(&full), audio_start, full.len() as u64)
            .map_err(|e| format!("末尾タグ境界検査失敗: {}", e.message()))?;
    if got_end != audio_end_exp {
        return Err(format!(
            "末尾タグ境界不一致: got={got_end} exp={audio_end_exp}"
        ));
    }

    let opts = Mp3DecodeOptions::new().with_gapless_trim(true);
    let dec = Mp3Decoder::open_with_options(SliceReader::new(&full), &opts)
        .map_err(|e| format!("Xing/LAME MP3 open 失敗: {}", e.message()))?;
    let g = dec.gapless_info();
    if g.vbr_header != Mp3VbrHeaderKind::Xing
        || !g.has_gapless_tag
        || g.encoder_delay != 576
        || g.encoder_padding != 1080
        || g.decoder_delay != MP3_DECODER_DELAY
        || g.lead_in_trim_frames != 576 + 529
        || g.tail_trim_frames != 1080 - 529
        || dec.indexed_frame_count() != 2
    {
        return Err(format!("Xing/LAME ギャップレス情報不一致: {g:?}"));
    }

    // Info (CBR) ＆ VBRI 検証（メタデータフレーム非音声除外確認）
    let info_frame = build_xing_lame_frame(hdr, b"Info", Some(2), Some(834), None)?;
    let mut info_stream = Vec::new();
    info_stream.extend_from_slice(&info_frame);
    info_stream.extend_from_slice(&audio);
    let idec = Mp3Decoder::open_with_quota(SliceReader::new(&info_stream), quota)
        .map_err(|e| format!("Info MP3 open 失敗: {}", e.message()))?;
    if idec.gapless_info().vbr_header != Mp3VbrHeaderKind::Info || idec.indexed_frame_count() != 2 {
        return Err(String::from("Info メタデータフレーム除外が不正です"));
    }

    let vbri = build_vbri_frame(hdr, 90, 834, 2)?;
    let mut vbri_stream = Vec::new();
    vbri_stream.extend_from_slice(&vbri);
    vbri_stream.extend_from_slice(&audio);
    let vdec = Mp3Decoder::open_with_quota(SliceReader::new(&vbri_stream), quota)
        .map_err(|e| format!("VBRI MP3 open 失敗: {}", e.message()))?;
    if vdec.gapless_info().vbr_header != Mp3VbrHeaderKind::Vbri
        || vdec.gapless_info().vbr_frames != Some(2)
        || vdec.indexed_frame_count() != 2
    {
        return Err(String::from("VBRI ヘッダ解析または除外が不正です"));
    }
    Ok(())
}
