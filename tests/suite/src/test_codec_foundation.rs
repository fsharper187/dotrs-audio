use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs_audio::codec::{
    CodecErrorKind, CodecQuota, ContainerFormat, GUID_W64_RIFF, GUID_W64_WAVE, WavContainerMode,
    WavEncodeOptions, WaveSampleEncoding, decode_bytes_to_f32, encode_wav_bytes_f32,
    open_decoder_from_bytes, probe_container,
};

fn build_w64_prefix() -> [u8; 40] {
    let mut buf = [0u8; 40];
    if let Some(dst) = buf.get_mut(0..16) {
        dst.copy_from_slice(&GUID_W64_RIFF);
    }
    if let Some(dst) = buf.get_mut(16..24) {
        dst.copy_from_slice(&40u64.to_le_bytes());
    }
    if let Some(dst) = buf.get_mut(24..40) {
        dst.copy_from_slice(&GUID_W64_WAVE);
    }
    buf
}

fn push_chunk(out: &mut Vec<u8>, id: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if (payload.len() & 1) == 1 {
        out.push(0);
    }
}

pub fn test_probe_all_magic_bytes_and_unsupported() -> Result<(), String> {
    let w64 = build_w64_prefix();
    let cases: [(&[u8], ContainerFormat); 17] = [
        (b"RIFF\x24\x00\x00\x00WAVE", ContainerFormat::Wav),
        (b"RF64\xFF\xFF\xFF\xFFWAVE", ContainerFormat::Rf64),
        (b"BW64\xFF\xFF\xFF\xFFWAVE", ContainerFormat::Rf64),
        (&w64, ContainerFormat::Wave64),
        (b"FORM\x00\x00\x00\x10AIFF", ContainerFormat::Aiff),
        (b"FORM\x00\x00\x00\x10AIFC", ContainerFormat::Aifc),
        (b".snd\x00\x00\x00\x18", ContainerFormat::Au),
        (b"qoaf\x00\x00\x00\x00", ContainerFormat::Qoa),
        (b"fLaC\x00\x00\x00\x22", ContainerFormat::Flac),
        (b"OggS\x00\x02\x00\x00", ContainerFormat::Ogg),
        (b"ID3\x04\x00\x00\x00\x00", ContainerFormat::Mp3),
        (&[0xFF, 0xFB, 0x90, 0x00], ContainerFormat::Mp3),
        (b"caff\x00\x01\x00\x00", ContainerFormat::Caf),
        (b"\x00\x00\x00\x18ftypM4A ", ContainerFormat::IsoBmff),
        (b"wvpk\x00\x00\x00\x00", ContainerFormat::WavPack),
        (b"MThd\x00\x00\x00\x06", ContainerFormat::Smf),
        (b"NOPE", ContainerFormat::Unknown),
    ];

    for (bytes, expected) in cases {
        let got = probe_container(bytes);
        if got != expected {
            return Err(String::from("マジックバイト判別結果が期待値と一致しません"));
        }
    }

    if probe_container(b"RI") != ContainerFormat::Unknown {
        return Err(String::from("短尺入力が Unknown として判定されません"));
    }
    if probe_container(&[0xFF, 0xE2, 0xF0, 0x00]) != ContainerFormat::Unknown {
        return Err(String::from("不正な MPEG フレーム同期が拒否されません"));
    }

    let quota = CodecQuota::new();
    match open_decoder_from_bytes(b"OggS\x00\x02\x00\x00dummy", &quota) {
        Err(err) if err.kind() == CodecErrorKind::UnsupportedContainer => {}
        _ => {
            return Err(String::from(
                "未実装コンテナが UnsupportedContainer で拒否されません",
            ));
        }
    }
    match open_decoder_from_bytes(b"NOT_AUDIO_DATA", &quota) {
        Err(err) if err.kind() == CodecErrorKind::InvalidMagic => {}
        _ => {
            return Err(String::from("未知マジックが InvalidMagic で拒否されません"));
        }
    }
    Ok(())
}

pub fn test_codec_quota_malicious_headers() -> Result<(), String> {
    let quota = CodecQuota::new().with_max_chunks(16);

    // 1. 切り詰め偽装 RF64（巨大 data_size と sampleCount）
    let mut fake_rf64 = Vec::new();
    fake_rf64.extend_from_slice(b"RF64");
    fake_rf64.extend_from_slice(&u32::MAX.to_le_bytes());
    fake_rf64.extend_from_slice(b"WAVE");
    let mut ds64 = Vec::new();
    ds64.extend_from_slice(&0xFFFF_FFFF_FFFF_0000u64.to_le_bytes());
    ds64.extend_from_slice(&0xFFFF_FFFF_FFFF_0000u64.to_le_bytes());
    ds64.extend_from_slice(&u64::MAX.to_le_bytes());
    ds64.extend_from_slice(&0u32.to_le_bytes());
    push_chunk(&mut fake_rf64, b"ds64", &ds64);
    let fmt16 = [
        0x01, 0x00, 0x01, 0x00, 0x44, 0xAC, 0x00, 0x00, 0x88, 0x58, 0x01, 0x00, 0x02, 0x00, 0x10,
        0x00,
    ];
    push_chunk(&mut fake_rf64, b"fmt ", &fmt16);
    fake_rf64.extend_from_slice(b"data");
    fake_rf64.extend_from_slice(&u32::MAX.to_le_bytes());
    fake_rf64.extend_from_slice(&[0u8; 8]);
    if let Ok((_, decoded)) = decode_bytes_to_f32(&fake_rf64, &quota)
        && decoded.len() > 8
    {
        return Err(String::from(
            "偽装巨大 RF64 で実データ量を超える出力が行われました",
        ));
    }

    // 2. sample_rate = 0 / クォータ超過
    let mut bad_sr = Vec::new();
    bad_sr.extend_from_slice(b"RIFF");
    bad_sr.extend_from_slice(&36u32.to_le_bytes());
    bad_sr.extend_from_slice(b"WAVE");
    let mut fmt_sr0 = fmt16;
    if let Some(dst) = fmt_sr0.get_mut(4..8) {
        dst.copy_from_slice(&0u32.to_le_bytes());
    }
    push_chunk(&mut bad_sr, b"fmt ", &fmt_sr0);
    push_chunk(&mut bad_sr, b"data", &[0u8; 4]);
    if open_decoder_from_bytes(&bad_sr, &quota).is_ok() {
        return Err(String::from("sample_rate = 0 が拒否されません"));
    }

    // 3. block_align = 0
    let mut bad_ba = Vec::new();
    bad_ba.extend_from_slice(b"RIFF");
    bad_ba.extend_from_slice(&36u32.to_le_bytes());
    bad_ba.extend_from_slice(b"WAVE");
    let mut fmt_ba0 = fmt16;
    if let Some(dst) = fmt_ba0.get_mut(12..14) {
        dst.copy_from_slice(&0u16.to_le_bytes());
    }
    push_chunk(&mut bad_ba, b"fmt ", &fmt_ba0);
    push_chunk(&mut bad_ba, b"data", &[0u8; 4]);
    if open_decoder_from_bytes(&bad_ba, &quota).is_ok() {
        return Err(String::from("block_align = 0 が拒否されません"));
    }

    // 4. Wave64 chunk_size < 24 アンダーフロー攻撃
    let mut bad_w64 = Vec::new();
    bad_w64.extend_from_slice(&build_w64_prefix());
    bad_w64.extend_from_slice(&[0x11u8; 16]);
    bad_w64.extend_from_slice(&8u64.to_le_bytes());
    if open_decoder_from_bytes(&bad_w64, &quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::CorruptHeader)
    {
        return Err(String::from(
            "Wave64 chunk_size < 24 アンダーフロー攻撃が拒否されません",
        ));
    }

    // 5. MS ADPCM 範囲外 bPredictor = 99
    let ms_opts = WavEncodeOptions::new(22_050, 1, WaveSampleEncoding::MsAdpcm);
    let wave = vec![0.0f32; 64];
    let mut ms_wav = encode_wav_bytes_f32(&wave, &ms_opts)
        .map_err(|_| String::from("テスト用 MS ADPCM 生成に失敗しました"))?;
    if let Some(data_pos) = ms_wav.windows(4).position(|w| w == b"data") {
        let pred_pos = data_pos.saturating_add(8);
        if let Some(slot) = ms_wav.get_mut(pred_pos) {
            *slot = 99;
        }
    }
    if decode_bytes_to_f32(&ms_wav, &quota).is_ok() {
        return Err(String::from("MS ADPCM bPredictor = 99 が拒否されません"));
    }

    // 6. max_chunks 超過の JUNK チャンク洪水
    let mut flood = Vec::new();
    flood.extend_from_slice(b"RIFF");
    flood.extend_from_slice(&0u32.to_le_bytes());
    flood.extend_from_slice(b"WAVE");
    for _ in 0..24 {
        push_chunk(&mut flood, b"JUNK", &[0u8; 2]);
    }
    push_chunk(&mut flood, b"fmt ", &fmt16);
    push_chunk(&mut flood, b"data", &[0u8; 4]);
    if open_decoder_from_bytes(&flood, &quota)
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::QuotaExceeded)
    {
        return Err(String::from("JUNK チャンク洪水が拒否されません"));
    }

    // 7. WavContainerMode 超過 channels / sample_rate
    let high_sr = WavEncodeOptions::new(999_999, 1, WaveSampleEncoding::LpcmI16Le)
        .with_container_mode(WavContainerMode::Wav)
        .with_quota(CodecQuota::new());
    if encode_wav_bytes_f32(&[0.0f32], &high_sr).is_ok() {
        return Err(String::from("クォータ超過サンプルレートが拒否されません"));
    }
    let high_ch = WavEncodeOptions::new(48_000, 64, WaveSampleEncoding::LpcmI16Le);
    if encode_wav_bytes_f32(&[0.0f32; 64], &high_ch).is_ok() {
        return Err(String::from("クォータ超過チャンネル数が拒否されません"));
    }
    Ok(())
}
