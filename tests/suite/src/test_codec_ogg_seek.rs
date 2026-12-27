//! RFC 3533 Ogg テスト（Granule 二分探索シーク・多重化/連鎖・再同期/Quota 防御・3 環境ダイジェスト）です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    CodecErrorKind, CodecQuota, OGG_GRANULE_UNKNOWN, OggDemuxOptions, OggDemuxer, OggMuxOptions,
    OggMuxer, OggPageFlags, OggPageHeader, OggStreamCodec, SliceReader, VecWriter,
    compute_ogg_page_crc, demux_ogg_bytes, demux_ogg_file_with_quota, mux_ogg_bytes,
    probe_ogg_file_with_quota, write_ogg_file_with_options,
};

use crate::test_codec_ogg::{make_opus_head_bos, make_pattern_bytes, read_all_raw_pages};

fn build_raw_page_bytes(
    flags: OggPageFlags,
    granule: i64,
    serial: u32,
    seq: u32,
    segments: &[u8],
    body: &[u8],
) -> Vec<u8> {
    let Ok(hdr) = OggPageHeader::create(flags, granule, serial, seq, segments) else {
        return Vec::new();
    };
    let mut fixed = hdr.encode_fixed_header();
    let crc = compute_ogg_page_crc(&fixed, segments, body);
    if let Some(dst) = fixed.get_mut(22..26) {
        dst.copy_from_slice(&crc.to_le_bytes());
    }
    let mut out = Vec::with_capacity(
        fixed
            .len()
            .saturating_add(segments.len())
            .saturating_add(body.len()),
    );
    out.extend_from_slice(&fixed);
    out.extend_from_slice(segments);
    out.extend_from_slice(body);
    out
}

pub fn test_ogg_granule_binary_seek_and_preroll() -> Result<(), String> {
    let bos = make_opus_head_bos(2, 312, 48_000, 0, 0);
    let hdr = make_pattern_bytes(32, 0x05);
    let mut data_packets: Vec<(Vec<u8>, i64)> = Vec::new();
    let mut granule = 0i64;
    let mut spanning_target_granule = 0u64;

    // 240 パケット（通常小パケット＋ページ末尾開始で複数 granule=-1 ページを跨ぐ巨大パケット混在）
    for idx in 0..240usize {
        granule = granule.saturating_add(960);
        let size = if idx == 60 || idx == 120 || idx == 180 {
            if idx == 120 {
                spanning_target_granule = granule as u64;
            }
            1_650usize
        } else {
            90usize.saturating_add((idx.wrapping_mul(37)) % 180)
        };
        data_packets.push((make_pattern_bytes(size, (idx & 0xFF) as u8), granule));
    }
    let total_expected = granule as u64;

    let mut writer = VecWriter::new(2 * 1024 * 1024);
    {
        let mut muxer = OggMuxer::new(
            &mut writer,
            OggMuxOptions::new()
                .with_stream_serial(101)
                .with_max_page_payload_bytes(320),
        );
        muxer
            .write_bos_packet(&bos, 0)
            .map_err(|_| String::from("seek テスト BOS 書込失敗"))?;
        muxer
            .write_header_packet(&hdr)
            .map_err(|_| String::from("seek テスト Header 書込失敗"))?;
        let last = data_packets.len().saturating_sub(1);
        for (idx, (pkt, g)) in data_packets.iter().enumerate() {
            muxer
                .write_packet(pkt, *g, idx == last)
                .map_err(|_| String::from("seek テストデータ書込失敗"))?;
        }
    }
    let ogg_bytes = writer.into_vec();
    let pages = read_all_raw_pages(&ogg_bytes)?;
    if pages.len() < 200 {
        return Err(format!(
            "シークテストのページ数が不足しています: {}",
            pages.len()
        ));
    }
    if !pages
        .iter()
        .any(|(h, _)| h.granule_position == OGG_GRANULE_UNKNOWN)
    {
        return Err(String::from(
            "シークテストに granule=-1 中間ページが含まれていません",
        ));
    }

    let (_, full_packets) = demux_ogg_bytes(&ogg_bytes, &OggDemuxOptions::new())
        .map_err(|e| format!("通し Demux 失敗: {}", e.message()))?;
    let mut demux = OggDemuxer::open(SliceReader::new(&ogg_bytes), OggDemuxOptions::new())
        .map_err(|_| String::from("シーク用 Demux open 失敗"))?;
    let got_total = demux
        .total_granules()
        .map_err(|e| format!("total_granules 失敗: {}", e.message()))?;
    if got_total != Some(total_expected) {
        return Err(format!(
            "total_granules 不一致: got={got_total:?} exp=Some({total_expected})"
        ));
    }

    let targets = [
        0u64,
        960,
        2_500,
        spanning_target_granule,
        spanning_target_granule.saturating_add(300),
        total_expected.saturating_sub(1_920),
        total_expected,
        total_expected.saturating_add(50_000),
    ];
    let prerolls = [0u64, 3_840u64];

    for target in targets {
        for preroll in prerolls {
            let res = demux
                .seek_to_granule(target, preroll)
                .map_err(|e| format!("seek({target}, {preroll}) 失敗: {}", e.message()))?;
            let mut after = Vec::new();
            while let Some(pkt) = demux
                .next_packet()
                .map_err(|e| format!("seek 後 next_packet 失敗: {}", e.message()))?
            {
                after.push(pkt);
            }

            let Some(exp_start_idx) = full_packets
                .iter()
                .skip(2)
                .position(|p| {
                    p.granule_position >= 0 && (p.granule_position as u64) > res.base_granule
                })
                .map(|rel| rel.saturating_add(2))
            else {
                if !after.is_empty() {
                    return Err(format!(
                        "終端付近 seek({target}, {preroll}) で余分なパケットが出現しました"
                    ));
                }
                continue;
            };
            let expected_tail = full_packets.get(exp_start_idx..).unwrap_or(&[]);
            if after.len() < expected_tail.len() {
                return Err(format!(
                    "seek({target}, {preroll}) 後のパケット数が不足: got={} exp_min={}",
                    after.len(),
                    expected_tail.len()
                ));
            }
            let trim = after.len().saturating_sub(expected_tail.len());
            if let Some(aligned_after) = after.get(trim..)
                && aligned_after != expected_tail
            {
                return Err(format!(
                    "seek({target}, {preroll}) 後のパケット列が先頭通し結果と不一致 (base={})",
                    res.base_granule
                ));
            }
        }
    }
    Ok(())
}

pub fn test_ogg_multiplexed_and_chained_streams() -> Result<(), String> {
    let skel_bos = b"fishead\0\x04\x00".as_slice();
    let opus_bos = make_opus_head_bos(2, 312, 48_000, 0, 0);
    let skel_data = b"skel_meta_0";
    let opus_p1 = make_pattern_bytes(60, 0x22);
    let opus_p2 = make_pattern_bytes(90, 0x44);

    let mut muxed = Vec::new();
    muxed.extend_from_slice(&build_raw_page_bytes(
        OggPageFlags::BOS,
        0,
        10,
        0,
        &[skel_bos.len() as u8],
        skel_bos,
    ));
    muxed.extend_from_slice(&build_raw_page_bytes(
        OggPageFlags::BOS,
        0,
        20,
        0,
        &[opus_bos.len() as u8],
        &opus_bos,
    ));
    muxed.extend_from_slice(&build_raw_page_bytes(
        OggPageFlags::EOS,
        0,
        10,
        1,
        &[skel_data.len() as u8],
        skel_data,
    ));
    muxed.extend_from_slice(&build_raw_page_bytes(
        OggPageFlags::NONE,
        960,
        20,
        1,
        &[opus_p1.len() as u8],
        &opus_p1,
    ));
    muxed.extend_from_slice(&build_raw_page_bytes(
        OggPageFlags::EOS,
        1_920,
        20,
        2,
        &[opus_p2.len() as u8],
        &opus_p2,
    ));

    let mut demux = OggDemuxer::open(SliceReader::new(&muxed), OggDemuxOptions::new())
        .map_err(|_| String::from("多重化 Demux open 失敗"))?;
    if demux.active_serial() != Some(20) {
        return Err(String::from(
            "非 Skeleton の主音声シリアル 20 が自動選択されません",
        ));
    }
    if demux.streams().len() != 2 {
        return Err(format!(
            "検出ストリーム数が 2 ではありません: {}",
            demux.streams().len()
        ));
    }
    let mut audio_pkts = Vec::new();
    while let Some(pkt) = demux
        .next_packet()
        .map_err(|_| String::from("多重化 next_packet 失敗"))?
    {
        audio_pkts.push(pkt);
    }
    if audio_pkts.len() != 3 {
        return Err(format!(
            "主音声パケット数が 3 ではありません: {}",
            audio_pkts.len()
        ));
    }
    let seek_res = demux
        .seek_to_granule(1_920, 0)
        .map_err(|_| String::from("多重化 seek 失敗"))?;
    if seek_res.base_granule != 960 {
        return Err(format!(
            "多重化 seek base_granule 不一致: {}",
            seek_res.base_granule
        ));
    }
    let skel_opts = OggDemuxOptions::new().with_target_serial(Some(10));
    let (skel_info, skel_pkts) = demux_ogg_bytes(&muxed, &skel_opts)
        .map_err(|_| String::from("target_serial=10 Demux 失敗"))?;
    if skel_info.codec != OggStreamCodec::Skeleton || skel_pkts.len() != 2 {
        return Err(String::from("target_serial=10 抽出結果が不一致"));
    }

    // 2 連鎖ストリーム（BOS..EOS 連続）
    let mut cw = VecWriter::new(16 * 1024);
    {
        let mut cmux = OggMuxer::new(&mut cw, OggMuxOptions::new().with_stream_serial(1));
        cmux.write_bos_packet(&opus_bos, 0)
            .map_err(|_| String::from("chain1 BOS 失敗"))?;
        cmux.write_packet(b"chain1_data", 480, true)
            .map_err(|_| String::from("chain1 EOS 失敗"))?;
        cmux.begin_chained_stream(2)
            .map_err(|_| String::from("begin_chained_stream 失敗"))?;
        cmux.write_bos_packet(&opus_bos, 0)
            .map_err(|_| String::from("chain2 BOS 失敗"))?;
        cmux.write_packet(b"chain2_data", 960, true)
            .map_err(|_| String::from("chain2 EOS 失敗"))?;
    }
    let chained = cw.into_vec();
    let (_, no_chain) = demux_ogg_bytes(
        &chained,
        &OggDemuxOptions::new().with_allow_chained_streams(false),
    )
    .map_err(|_| String::from("allow_chained=false 失敗"))?;
    let (_, with_chain) = demux_ogg_bytes(
        &chained,
        &OggDemuxOptions::new().with_allow_chained_streams(true),
    )
    .map_err(|_| String::from("allow_chained=true 失敗"))?;
    if no_chain.len() != 2 || with_chain.len() != 4 {
        return Err(format!(
            "連鎖ストリーム抽出件数不一致: no_chain={} with_chain={}",
            no_chain.len(),
            with_chain.len()
        ));
    }
    Ok(())
}

pub fn test_ogg_resync_corrupt_and_quota_defense() -> Result<(), String> {
    let bos = make_opus_head_bos(1, 0, 48_000, 0, 0);
    let good = mux_ogg_bytes(
        &bos,
        &[],
        &[(b"valid_audio_packet", 960)],
        &OggMuxOptions::new().with_stream_serial(7),
    )
    .map_err(|_| String::from("再同期テスト用 Ogg 生成失敗"))?;

    // 先頭ゴミ＋偽 OggS（version==0 かつ CRC 不正の偽ヘッダ）
    let mut dirty = Vec::from(b"GARBAGE_PREFIX_12345OggS".as_slice());
    dirty.extend_from_slice(&[0x00, 0x02]);
    dirty.extend_from_slice(&[0u8; 20]);
    dirty.push(1);
    dirty.push(4);
    dirty.extend_from_slice(b"FAKE");
    dirty.extend_from_slice(&good);

    let resync_opts = OggDemuxOptions::new().with_resync_corrupt_pages(true);
    let (_, recovered) = demux_ogg_bytes(&dirty, &resync_opts)
        .map_err(|e| format!("再同期 Demux 失敗: {}", e.message()))?;
    if recovered.len() != 2
        || recovered.get(1).map(|p| p.data.as_slice()) != Some(b"valid_audio_packet")
    {
        return Err(String::from("偽 OggS スキップ再同期結果が不一致"));
    }

    if let Some(trunc) = good.get(..good.len().saturating_sub(3))
        && demux_ogg_bytes(trunc, &OggDemuxOptions::new())
            .err()
            .map(|e| e.kind())
            != Some(CodecErrorKind::UnexpectedEof)
    {
        return Err(String::from(
            "切り詰めページが UnexpectedEof で拒否されません",
        ));
    }

    let mut bad_ver = good.clone();
    if let Some(slot) = bad_ver.get_mut(4) {
        *slot = 1;
    }
    if demux_ogg_bytes(&bad_ver, &OggDemuxOptions::new())
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::UnsupportedContainer)
    {
        return Err(String::from(
            "version != 0 が UnsupportedContainer で拒否されません",
        ));
    }

    let mut bad_flag = good.clone();
    if let Some(slot) = bad_flag.get_mut(5) {
        *slot |= 0x08;
    }
    if demux_ogg_bytes(&bad_flag, &OggDemuxOptions::new())
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::CorruptHeader)
    {
        return Err(String::from("予約フラグが CorruptHeader で拒否されません"));
    }

    let mut bad_cont = Vec::new();
    bad_cont.extend_from_slice(&build_raw_page_bytes(
        OggPageFlags::BOS,
        0,
        7,
        0,
        &[bos.len() as u8],
        &bos,
    ));
    bad_cont.extend_from_slice(&build_raw_page_bytes(
        OggPageFlags::CONTINUED.union(OggPageFlags::EOS),
        960,
        7,
        1,
        &[3],
        b"abc",
    ));
    if demux_ogg_bytes(&bad_cont, &OggDemuxOptions::new())
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::CorruptHeader)
    {
        return Err(String::from(
            "不正 CONTINUED フラグが CorruptHeader で拒否されません",
        ));
    }

    let mut bad_seq = Vec::new();
    bad_seq.extend_from_slice(&build_raw_page_bytes(
        OggPageFlags::BOS,
        0,
        7,
        0,
        &[bos.len() as u8],
        &bos,
    ));
    bad_seq.extend_from_slice(&build_raw_page_bytes(
        OggPageFlags::EOS,
        960,
        7,
        5,
        &[3],
        b"abc",
    ));
    if demux_ogg_bytes(&bad_seq, &OggDemuxOptions::new())
        .err()
        .map(|e| e.kind())
        != Some(CodecErrorKind::CorruptData)
    {
        return Err(String::from("連番欠落が CorruptData で拒否されません"));
    }

    // 255 セグメント無限連続パケット爆弾の Quota 防御
    let mut bomb = Vec::new();
    bomb.extend_from_slice(&build_raw_page_bytes(
        OggPageFlags::BOS,
        0,
        9,
        0,
        &[bos.len() as u8],
        &bos,
    ));
    let segs_4 = [255u8; 4];
    let body_4 = vec![0xABu8; 255 * 4];
    for seq in 1..=4u32 {
        let flags = if seq == 1 {
            OggPageFlags::NONE
        } else {
            OggPageFlags::CONTINUED
        };
        bomb.extend_from_slice(&build_raw_page_bytes(
            flags,
            OGG_GRANULE_UNKNOWN,
            9,
            seq,
            &segs_4,
            &body_4,
        ));
    }
    let tight_opts = OggDemuxOptions::new()
        .with_max_packet_bytes(2_000)
        .with_quota(CodecQuota::new().with_max_decode_alloc_bytes(2_000));
    if demux_ogg_bytes(&bomb, &tight_opts).err().map(|e| e.kind())
        != Some(CodecErrorKind::QuotaExceeded)
    {
        return Err(String::from(
            "255 セグメント巨大パケット爆弾が QuotaExceeded で拒否されません",
        ));
    }
    Ok(())
}

pub fn test_ogg_file_bridge_and_three_env_digests() -> Result<(), String> {
    let bos = make_opus_head_bos(2, 312, 48_000, 0, 0);
    let hdr_bytes = b"OpusTags\x05\x00\x00\x00dotrs\x00\x00\x00\x00";
    let hdrs: [&[u8]; 1] = [hdr_bytes];
    let p0 = make_pattern_bytes(0, 0x10);
    let p1 = make_pattern_bytes(255, 0x20);
    let p2 = make_pattern_bytes(510, 0x30);
    let p3 = make_pattern_bytes(1_200, 0x40);
    let p4 = make_pattern_bytes(48, 0x50);
    let data: [(&[u8], i64); 5] = [
        (&p0, 960),
        (&p1, 1_920),
        (&p2, 2_880),
        (&p3, 3_840),
        (&p4, 4_800),
    ];
    let mux_opts = OggMuxOptions::new()
        .with_stream_serial(0x2026_0105)
        .with_max_page_payload_bytes(512);
    let ogg_bytes = mux_ogg_bytes(&bos, &hdrs, &data, &mux_opts)
        .map_err(|_| String::from("ダイジェスト用 Ogg 生成失敗"))?;

    let temp = TempDirectory::create().map_err(|_| String::from("一時ディレクトリ作成失敗"))?;
    let path = temp.path().join("sample.ogg");
    write_ogg_file_with_options(&path, &bos, &hdrs, &data, &mux_opts)
        .map_err(|_| String::from("Ogg ファイル書込失敗"))?;
    let aq = AudioQuota::new();
    let pinfo = probe_ogg_file_with_quota(&path, &aq)
        .map_err(|_| String::from("Ogg ファイルプローブ失敗"))?;
    if pinfo.codec != OggStreamCodec::Opus || pinfo.stream_serial != 0x2026_0105 {
        return Err(String::from("Ogg ファイルプローブ情報が不一致"));
    }
    let (_, file_pkts) = demux_ogg_file_with_quota(&path, &aq)
        .map_err(|_| String::from("Ogg ファイル Demux 失敗"))?;
    if file_pkts.len() != 7 {
        return Err(format!(
            "Ogg ファイル復号パケット数不一致: {}",
            file_pkts.len()
        ));
    }

    let crc = Crc32::hash_to_u32(&ogg_bytes);
    let xxh = XxHash64::hash_to_u64(&ogg_bytes);
    Console::write_line(&format!(
        "  INFO: OGG len={} crc32=0x{crc:08X} xxh64=0x{xxh:016X}",
        ogg_bytes.len()
    ));

    const EXP_LEN: usize = 2229;
    const EXP_CRC32: u32 = 0xA1BC_545F;
    const EXP_XXH64: u64 = 0x6454_6160_BDB6_9EED;
    if ogg_bytes.len() != EXP_LEN || crc != EXP_CRC32 || xxh != EXP_XXH64 {
        return Err(format!(
            "OGG 3環境ダイジェスト不一致: got=(len={}, crc=0x{crc:08X}, xxh=0x{xxh:016X})",
            ogg_bytes.len()
        ));
    }
    Ok(())
}
