//! RFC 3533 / RFC 5334 Ogg コンテナ層テスト（CRC-32・レーシング境界・Granule 規則・BOS 識別）です。

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dotrs_audio::codec::{
    CodecErrorKind, CodecQuota, CodecSeek, ContainerFormat, OGG_CRC32_POLY, OGG_GRANULE_UNKNOWN,
    OggBosInfo, OggDemuxOptions, OggDemuxer, OggMuxOptions, OggMuxer, OggPageFlags, OggPageHeader,
    OggStreamCodec, SliceReader, VecWriter, compute_ogg_page_crc, demux_ogg_bytes,
    identify_ogg_bos_payload, mux_ogg_bytes, ogg_crc32, ogg_crc32_byte, ogg_crc32_update,
    parse_ogg_bos_info, probe_container, probe_ogg_bytes, probe_ogg_stream,
};

fn bitwise_ogg_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &b in bytes {
        crc ^= (b as u32) << 24;
        for _ in 0..8 {
            crc = if (crc & 0x8000_0000) != 0 {
                (crc << 1) ^ OGG_CRC32_POLY
            } else {
                crc << 1
            };
        }
    }
    crc
}

pub(crate) fn make_pattern_bytes(len: usize, seed: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut state = seed;
    for idx in 0..len {
        state = state.wrapping_mul(131).wrapping_add(17);
        out.push(state ^ ((idx & 0xFF) as u8));
    }
    out
}

pub(crate) fn make_opus_head_bos(
    channels: u8,
    pre_skip: u16,
    input_sample_rate: u32,
    output_gain: i16,
    mapping_family: u8,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(19);
    out.extend_from_slice(b"OpusHead");
    out.push(1);
    out.push(channels);
    out.extend_from_slice(&pre_skip.to_le_bytes());
    out.extend_from_slice(&input_sample_rate.to_le_bytes());
    out.extend_from_slice(&output_gain.to_le_bytes());
    out.push(mapping_family);
    out
}

fn make_vorbis_id_bos(channels: u8, sample_rate: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(30);
    out.push(0x01);
    out.extend_from_slice(b"vorbis");
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(channels);
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&128_000i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.push(0xB8);
    out.push(0x01);
    out
}

fn make_ogg_flac_bos(
    header_packets: u16,
    sample_rate: u32,
    channels: u8,
    bits_per_sample: u8,
    total_samples: u64,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(51);
    out.push(0x7F);
    out.extend_from_slice(b"FLAC");
    out.push(0x01);
    out.push(0x00);
    out.extend_from_slice(&header_packets.to_be_bytes());
    out.extend_from_slice(b"fLaC");
    out.push(0x00);
    out.extend_from_slice(&[0x00, 0x00, 34]);
    out.extend_from_slice(&4096u16.to_be_bytes());
    out.extend_from_slice(&4096u16.to_be_bytes());
    out.extend_from_slice(&[0u8; 3]);
    out.extend_from_slice(&[0u8; 3]);
    let packed = ((sample_rate as u64) << 44)
        | (((channels.saturating_sub(1) & 0x07) as u64) << 41)
        | (((bits_per_sample.saturating_sub(1) & 0x1F) as u64) << 36)
        | (total_samples & 0x0000_000F_FFFF_FFFF);
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&[0u8; 16]);
    out
}

pub(crate) fn read_all_raw_pages(data: &[u8]) -> Result<Vec<(OggPageHeader, Vec<u8>)>, String> {
    let mut pos = 0usize;
    let mut pages = Vec::new();
    while pos < data.len() {
        let fixed_end = pos.saturating_add(27);
        let fixed_slice = data
            .get(pos..fixed_end)
            .ok_or_else(|| String::from("固定ヘッダ長が不足しています"))?;
        let fixed_arr = <[u8; 27]>::try_from(fixed_slice)
            .map_err(|_| String::from("固定ヘッダ変換に失敗しました"))?;
        let hdr = OggPageHeader::parse_fixed_header(&fixed_arr, true)
            .map_err(|e| format!("固定ヘッダ解析失敗: {}", e.message()))?;
        let seg_end = fixed_end.saturating_add(hdr.page_segments as usize);
        let seg_slice = data
            .get(fixed_end..seg_end)
            .ok_or_else(|| String::from("セグメントテーブルが不足しています"))?;
        let mut body_len = 0usize;
        for &s in seg_slice {
            body_len = body_len.saturating_add(s as usize);
        }
        let body_end = seg_end.saturating_add(body_len);
        let body = data
            .get(seg_end..body_end)
            .ok_or_else(|| String::from("ページボディが不足しています"))?
            .to_vec();
        let actual_crc = compute_ogg_page_crc(&fixed_arr, seg_slice, &body);
        if actual_crc != hdr.crc_checksum {
            return Err(String::from("生ページの CRC-32 が一致しません"));
        }
        let mut full_hdr = OggPageHeader::create(
            hdr.flags,
            hdr.granule_position,
            hdr.stream_serial,
            hdr.page_sequence,
            seg_slice,
        )
        .map_err(|e| format!("ヘッダ再構築失敗: {}", e.message()))?;
        full_hdr.crc_checksum = hdr.crc_checksum;
        pages.push((full_hdr, body));
        pos = body_end;
    }
    Ok(pages)
}

pub fn test_ogg_direct_crc32_and_page_tamper() -> Result<(), String> {
    for b in 0u16..=255 {
        let byte = b as u8;
        let expected = bitwise_ogg_crc32(&[byte]);
        let got_table = ogg_crc32_byte(0, byte);
        let got_one = ogg_crc32(&[byte]);
        if got_table != expected || got_one != expected {
            return Err(format!(
                "単一バイト 0x{byte:02X} の Ogg CRC-32 不一致: got=0x{got_one:08X} exp=0x{expected:08X}"
            ));
        }
    }

    let check_msg = b"123456789";
    let check_crc = ogg_crc32(check_msg);
    if check_crc != 0x89A1_897F {
        return Err(format!(
            "CRC-32/MPEG-2 標準検査値不一致: got=0x{check_crc:08X} exp=0x89A1897F"
        ));
    }

    let payload = make_pattern_bytes(317, 0x5A);
    let whole = ogg_crc32(&payload);
    let bit_ref = bitwise_ogg_crc32(&payload);
    let mut split = 0u32;
    for chunk in payload.chunks(19) {
        split = ogg_crc32_update(split, chunk);
    }
    if whole != bit_ref || split != bit_ref {
        return Err(String::from("分割更新とビット参照計算の CRC-32 が不一致"));
    }

    let bos_hdr = OggPageHeader::create(OggPageFlags::BOS, 0, 0x0102_0304, 0, &[0u8])
        .map_err(|_| String::from("空 BOS ヘッダ生成失敗"))?;
    let bos_fixed = bos_hdr.encode_fixed_header();
    let bos_crc = compute_ogg_page_crc(&bos_fixed, bos_hdr.segments(), &[]);
    let mut bos_raw = bos_fixed.to_vec();
    bos_raw.push(0x00);
    if bos_crc != bitwise_ogg_crc32(&bos_raw) {
        return Err(String::from("空 BOS ページの CRC-32 計算不一致"));
    }

    let eos_hdr = OggPageHeader::create(OggPageFlags::EOS, 1024, 0x0102_0304, 1, &[0u8])
        .map_err(|_| String::from("空 EOS ヘッダ生成失敗"))?;
    let eos_fixed = eos_hdr.encode_fixed_header();
    let eos_crc = compute_ogg_page_crc(&eos_fixed, eos_hdr.segments(), &[]);
    let mut eos_raw = eos_fixed.to_vec();
    eos_raw.push(0x00);
    if eos_crc != bitwise_ogg_crc32(&eos_raw) {
        return Err(String::from("空 EOS ページの CRC-32 計算不一致"));
    }

    let mux_opts = OggMuxOptions::new().with_stream_serial(42);
    let ogg_bytes = mux_ogg_bytes(
        b"TestBOS",
        &[b"Header"],
        &[(b"PayloadData0123456789", 480)],
        &mux_opts,
    )
    .map_err(|e| format!("テスト用 Ogg 生成失敗: {}", e.message()))?;

    let tamper_positions = [5usize, 27usize, ogg_bytes.len().saturating_sub(1)];
    let demux_opts = OggDemuxOptions::new();
    for pos in tamper_positions {
        let mut tampered = ogg_bytes.clone();
        if let Some(slot) = tampered.get_mut(pos) {
            *slot ^= 0x01;
        }
        let err = demux_ogg_bytes(&tampered, &demux_opts).err();
        if err.map(|e| e.kind()) != Some(CodecErrorKind::ChecksumMismatch) {
            return Err(format!(
                "位置 {pos} の 1-bit 改ざんが ChecksumMismatch で拒否されません"
            ));
        }
    }
    Ok(())
}

pub fn test_ogg_lacing_boundaries_and_granule_rules() -> Result<(), String> {
    let bos = make_opus_head_bos(2, 312, 48_000, 0, 0);
    let hdr = make_pattern_bytes(40, 0x11);
    let sizes = [0usize, 1, 127, 254, 255, 256, 510, 65_025, 150_123];
    let mut payloads: Vec<(Vec<u8>, i64)> = Vec::new();
    for (idx, &sz) in sizes.iter().enumerate() {
        payloads.push((
            make_pattern_bytes(sz, (idx as u8).wrapping_add(0x30)),
            ((idx as i64).saturating_add(1)).saturating_mul(960),
        ));
    }

    let mut writer = VecWriter::new(1024 * 1024);
    {
        let mut muxer = OggMuxer::new(
            &mut writer,
            OggMuxOptions::new()
                .with_stream_serial(99)
                .with_max_page_payload_bytes(65_025),
        );
        muxer
            .write_bos_packet(&bos, 0)
            .map_err(|e| format!("BOS 書込失敗: {}", e.message()))?;
        muxer
            .write_header_packet(&hdr)
            .map_err(|e| format!("Header 書込失敗: {}", e.message()))?;
        let last = payloads.len().saturating_sub(1);
        for (idx, (data, granule)) in payloads.iter().enumerate() {
            muxer
                .write_packet(data, *granule, idx == last)
                .map_err(|e| format!("パケット {idx} 書込失敗: {}", e.message()))?;
        }
        if !muxer.is_finished() {
            return Err(String::from(
                "EOS 書込後に is_finished が true になりません",
            ));
        }
        if muxer
            .write_packet(b"after", 99_999, false)
            .err()
            .map(|e| e.kind())
            != Some(CodecErrorKind::AlreadyFinalized)
        {
            return Err(String::from(
                "EOS 確定後の追加書込が AlreadyFinalized で拒否されません",
            ));
        }
    }
    let bytes = writer.into_vec();
    let (_, decoded) = demux_ogg_bytes(&bytes, &OggDemuxOptions::new())
        .map_err(|e| format!("境界テスト Demux 失敗: {}", e.message()))?;
    if decoded.len() != payloads.len().saturating_add(2) {
        return Err(format!(
            "復号パケット件数不一致: got={} exp={}",
            decoded.len(),
            payloads.len().saturating_add(2)
        ));
    }
    let first_pkt = decoded
        .first()
        .ok_or_else(|| String::from("BOS パケットが存在しません"))?;
    if !first_pkt.is_bos || first_pkt.data != bos {
        return Err(String::from("BOS パケット内容またはフラグが不一致"));
    }
    let hdr_pkt = decoded
        .get(1)
        .ok_or_else(|| String::from("ヘッダパケットが存在しません"))?;
    if hdr_pkt.data != hdr || hdr_pkt.granule_position != 0 {
        return Err(String::from("ヘッダパケット内容または Granule が不一致"));
    }
    let last_idx = payloads.len().saturating_sub(1);
    for (idx, (exp_data, _)) in payloads.iter().enumerate() {
        let pkt = decoded
            .get(idx.saturating_add(2))
            .ok_or_else(|| format!("データパケット {idx} が欠落しています"))?;
        if pkt.data != *exp_data {
            return Err(format!(
                "サイズ {} のパケット往復データが不一致",
                exp_data.len()
            ));
        }
        if idx == last_idx && !pkt.is_eos {
            return Err(String::from("最終パケットに EOS フラグがありません"));
        }
        if idx != last_idx && pkt.is_eos {
            return Err(String::from("途中パケットに EOS フラグが付与されています"));
        }
    }

    // ちょうど 65_025 バイトの単独パケットが「255x255 セグメント」＋「次 CONTINUED ページ先頭 0B セグメント」に分離される検証
    let exact_65025 = make_pattern_bytes(65_025, 0x77);
    let exact_bytes = mux_ogg_bytes(
        &bos,
        &[],
        &[(&exact_65025, 4_800)],
        &OggMuxOptions::new()
            .with_stream_serial(12)
            .with_max_page_payload_bytes(65_025),
    )
    .map_err(|_| String::from("65_025B 境界 Mux 失敗"))?;
    let raw_pages = read_all_raw_pages(&exact_bytes)?;
    if raw_pages.len() != 3 {
        return Err(format!(
            "65_025B 単独パケットのページ数が期待 3 と不一致: got={}",
            raw_pages.len()
        ));
    }
    if let (Some((p1_hdr, p1_body)), Some((p2_hdr, p2_body))) = (raw_pages.get(1), raw_pages.get(2))
    {
        if p1_hdr.page_segments != 255
            || p1_body.len() != 65_025
            || p1_hdr.granule_position != OGG_GRANULE_UNKNOWN
        {
            return Err(String::from(
                "65_025B 先頭ページの構造または Granule=-1 が不正",
            ));
        }
        if !p2_hdr.flags.is_continued()
            || !p2_hdr.flags.is_eos()
            || p2_hdr.segments() != [0u8]
            || !p2_body.is_empty()
            || p2_hdr.granule_position != 4_800
        {
            return Err(String::from(
                "65_025B 終端 0B 分離ページのフラグ/セグメント/Granule が不正",
            ));
        }
    }

    // 同一ページ内の複数完了パケットおよび「完了パケット＋次ページ跨ぎパケット同居」ページの Granule 検証
    let mut mixed_writer = VecWriter::new(128 * 1024);
    let big_span = make_pattern_bytes(700, 0x99);
    {
        let mut muxer = OggMuxer::new(
            &mut mixed_writer,
            OggMuxOptions::new()
                .with_stream_serial(55)
                .with_max_page_payload_bytes(300),
        );
        muxer
            .write_bos_packet(&bos, 0)
            .map_err(|_| String::from("mixed BOS 失敗"))?;
        muxer
            .write_packet(b"p1", 100, false)
            .map_err(|_| String::from("mixed p1 失敗"))?;
        muxer
            .write_packet(b"p2", 200, false)
            .map_err(|_| String::from("mixed p2 失敗"))?;
        muxer
            .write_packet(&big_span, 300, true)
            .map_err(|_| String::from("mixed big 失敗"))?;
    }
    let mixed_bytes = mixed_writer.into_vec();
    let mixed_pages = read_all_raw_pages(&mixed_bytes)?;
    let (mixed_p1, _) = mixed_pages
        .get(1)
        .ok_or_else(|| String::from("mixed page1 欠落"))?;
    if mixed_p1.granule_position != 200 {
        return Err(format!(
            "完了パケットと同居跨ぎパケットがあるページの Granule が 200 ではありません: {}",
            mixed_p1.granule_position
        ));
    }
    let (_, mixed_pkts) = demux_ogg_bytes(&mixed_bytes, &OggDemuxOptions::new())
        .map_err(|_| String::from("mixed Demux 失敗"))?;
    if let (Some(p1), Some(p2), Some(p3)) =
        (mixed_pkts.get(1), mixed_pkts.get(2), mixed_pkts.get(3))
    {
        if p1.granule_position != OGG_GRANULE_UNKNOWN
            || p2.granule_position != 200
            || p3.granule_position != 300
            || p3.data != big_span
        {
            return Err(String::from(
                "同一ページ複数完了パケットの Granule 付与規則不一致",
            ));
        }
    } else {
        return Err(String::from("mixed 復号パケット数が不足しています"));
    }

    let mut no_bos = VecWriter::new(1024);
    let mut no_bos_mux = OggMuxer::with_default_options(&mut no_bos);
    if no_bos_mux.write_packet(b"x", 1, false).is_ok() {
        return Err(String::from("BOS 未書込でのデータ書込が拒否されません"));
    }
    Ok(())
}

pub fn test_ogg_bos_codec_identification_and_probe() -> Result<(), String> {
    let vorbis_bos = make_vorbis_id_bos(2, 44_100);
    let opus_bos = make_opus_head_bos(2, 312, 44_100, -128, 0);
    let flac_bos = make_ogg_flac_bos(3, 96_000, 2, 24, 123_456);
    let speex_bos = b"Speex   1.2.1".as_slice();
    let theora_bos = [0x80u8, b't', b'h', b'e', b'o', b'r', b'a'];
    let skeleton_bos = b"fishead\0\x04\x00".as_slice();
    let unknown_bos = b"CUSTOM!!\x01\x02".as_slice();

    let cases: [(&[u8], OggStreamCodec); 7] = [
        (&vorbis_bos, OggStreamCodec::Vorbis),
        (&opus_bos, OggStreamCodec::Opus),
        (&flac_bos, OggStreamCodec::Flac),
        (speex_bos, OggStreamCodec::Speex),
        (&theora_bos, OggStreamCodec::Theora),
        (skeleton_bos, OggStreamCodec::Skeleton),
        (unknown_bos, OggStreamCodec::Unknown),
    ];
    for (payload, expected) in cases {
        if identify_ogg_bos_payload(payload) != expected {
            return Err(format!("BOS 識別不一致: expected={}", expected.as_str()));
        }
    }

    let vinfo = parse_ogg_bos_info(1, &vorbis_bos);
    if vinfo.codec != OggStreamCodec::Vorbis
        || vinfo.codec_version != Some(0)
        || vinfo.channels != Some(2)
        || vinfo.sample_rate != Some(44_100)
    {
        return Err(String::from("Vorbis BOS 属性抽出が不一致"));
    }

    let oinfo = parse_ogg_bos_info(2, &opus_bos);
    if oinfo.codec != OggStreamCodec::Opus
        || oinfo.channels != Some(2)
        || oinfo.pre_skip != Some(312)
        || oinfo.input_sample_rate != Some(44_100)
        || oinfo.sample_rate != Some(48_000)
        || oinfo.output_gain != Some(-128)
        || oinfo.mapping_family != Some(0)
    {
        return Err(String::from("Opus BOS 属性抽出が不一致"));
    }

    let finfo = parse_ogg_bos_info(3, &flac_bos);
    if finfo.codec != OggStreamCodec::Flac
        || finfo.flac_header_packets != Some(3)
        || finfo.sample_rate != Some(96_000)
        || finfo.channels != Some(2)
        || finfo.bits_per_sample != Some(24)
        || finfo.total_samples != Some(123_456)
    {
        return Err(String::from("Ogg FLAC BOS 属性抽出が不一致"));
    }

    let ogg_bytes = mux_ogg_bytes(
        &opus_bos,
        &[b"OpusTags"],
        &[(b"frame0", 960)],
        &OggMuxOptions::new().with_stream_serial(77),
    )
    .map_err(|_| String::from("probe 用 Ogg 生成失敗"))?;
    if probe_container(&ogg_bytes) != ContainerFormat::Ogg {
        return Err(String::from("probe_container が Ogg を返しません"));
    }
    let quota = CodecQuota::new();
    let probed = probe_ogg_bytes(&ogg_bytes, &quota)
        .map_err(|e| format!("probe_ogg_bytes 失敗: {}", e.message()))?;
    if probed != with_serial(oinfo, 77) {
        return Err(String::from("probe_ogg_bytes の解析結果が不一致"));
    }

    let mut reader = SliceReader::new(&ogg_bytes);
    let _ =
        probe_ogg_stream(&mut reader, &quota).map_err(|_| String::from("probe_ogg_stream 失敗"))?;
    if reader.position().unwrap_or(99) != 0 {
        return Err(String::from(
            "probe_ogg_stream がリーダー位置を復元していません",
        ));
    }
    let mut demux = OggDemuxer::open(reader, OggDemuxOptions::new())
        .map_err(|_| String::from("probe 後 Demux open 失敗"))?;
    let first = demux
        .next_packet()
        .map_err(|_| String::from("probe 後 next_packet 失敗"))?;
    if first.map(|p| p.data) != Some(opus_bos) {
        return Err(String::from("probe 後の BOS パケットが一致しません"));
    }
    Ok(())
}

fn with_serial(mut info: OggBosInfo, serial: u32) -> OggBosInfo {
    info.stream_serial = serial;
    info
}
