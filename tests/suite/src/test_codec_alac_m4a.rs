//! M4A / ISO BMFF 往復・複数トラック音声抽出・co64/elst/後置moov・3環境ダイジェスト検証です。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::IO::TempDirectory;
use dotrs::System::Math;
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AlacConfig, AlacEncodeOptions, AlacPacketEncoder, AudioDecoder, CodecErrorKind, CodecQuota,
    ContainerFormat, M4aDecoder, M4aEncodeOptions, SliceReader, decode_m4a_file_to_i32,
    decode_m4a_i32, encode_m4a_i32, probe_container, probe_m4a_tracks_from_bytes,
    write_m4a_i32_file_with_options,
};

fn gen_stereo_i32(frames: usize, bps: u8) -> Vec<i32> {
    let amp = if bps >= 32 {
        800_000_000.0
    } else {
        ((1u64 << (bps.saturating_sub(2) as u32)) as f64) * 0.8
    };
    let mut out = Vec::with_capacity(frames.saturating_mul(2));
    for i in 0..frames {
        let t = i as f64;
        let l = 0.65 * Math::sin(t * 0.047) + 0.25 * Math::sin(t * 0.119);
        let r = 0.60 * Math::sin(t * 0.047 + 0.15) + 0.30 * Math::sin(t * 0.119 - 0.09);
        out.push(Math::round(l * amp) as i32);
        out.push(Math::round(r * amp) as i32);
    }
    out
}

fn hash_i32_xxh64(samples: &[i32]) -> u64 {
    let mut h = XxHash64::new();
    for &s in samples {
        h.update(&s.to_le_bytes());
    }
    h.finalize()
}

fn mk_box(t: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let sz = 8usize.saturating_add(payload.len()) as u32;
    let mut v = Vec::with_capacity(sz as usize);
    v.extend_from_slice(&sz.to_be_bytes());
    v.extend_from_slice(&t);
    v.extend_from_slice(payload);
    v
}

fn mk_full_box(t: [u8; 4], ver: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut pay = Vec::with_capacity(4usize.saturating_add(body.len()));
    pay.extend_from_slice(&((u32::from(ver) << 24) | (flags & 0x00FF_FFFF)).to_be_bytes());
    pay.extend_from_slice(body);
    mk_box(t, &pay)
}

fn mk_dummy_video_trak() -> Vec<u8> {
    let mut tkhd_b = vec![0u8; 80];
    if let Some(d) = tkhd_b.get_mut(8..12) {
        d.copy_from_slice(&99u32.to_be_bytes());
    }
    let tkhd = mk_full_box(*b"tkhd", 0, 3, &tkhd_b);
    let mut hdlr_b = Vec::new();
    hdlr_b.extend_from_slice(&0u32.to_be_bytes());
    hdlr_b.extend_from_slice(b"vide");
    hdlr_b.extend_from_slice(&[0u8; 12]);
    hdlr_b.extend_from_slice(b"VideoHandler\0");
    let hdlr = mk_full_box(*b"hdlr", 0, 0, &hdlr_b);
    let mdia = mk_box(*b"mdia", &hdlr);
    let mut pay = tkhd;
    pay.extend_from_slice(&mdia);
    mk_box(*b"trak", &pay)
}

/// M4A 16/20/24/32-bit 往復・二分探索シーク・ファイル往復検証です。
pub fn test_m4a_roundtrip_seek_and_file_bridge() -> Result<(), String> {
    let quota = CodecQuota::new();
    let aq = AudioQuota::new();
    let frames = 250usize;
    let alac_opts = AlacEncodeOptions::new().with_frame_length(64);

    for bps in [16u8, 20, 24, 32] {
        let pcm = gen_stereo_i32(frames, bps);
        let opts = M4aEncodeOptions::new(48_000, 2)
            .with_bit_depth(bps)
            .with_alac_options(alac_opts)
            .with_quota(quota);
        let m4a = encode_m4a_i32(&pcm, &opts)
            .map_err(|e| format!("M4A({bps}) encode: {}", e.message()))?;
        if probe_container(&m4a) != ContainerFormat::IsoBmff {
            return Err(String::from("probe_container が IsoBmff を返しません"));
        }
        let tracks = probe_m4a_tracks_from_bytes(&m4a, &quota)
            .map_err(|e| format!("M4A({bps}) probe tracks: {}", e.message()))?;
        if tracks.len() != 1 || !tracks.first().map(|t| t.is_supported).unwrap_or(false) {
            return Err(format!("M4A({bps}) トラック検出異常"));
        }
        let (info, dec) = decode_m4a_i32(&m4a, &quota)
            .map_err(|e| format!("M4A({bps}) decode: {}", e.message()))?;
        if info.total_frames != Some(frames as u64) || dec != pcm {
            return Err(format!("M4A({bps}) 完全可逆不一致"));
        }
    }

    // シーク精度 & ファイル往復
    let pcm = gen_stereo_i32(frames, 24);
    let opts = M4aEncodeOptions::new(48_000, 2)
        .with_bit_depth(24)
        .with_alac_options(alac_opts);
    let m4a = encode_m4a_i32(&pcm, &opts).map_err(|e| format!("M4A encode: {}", e.message()))?;
    let mut dec = M4aDecoder::open(SliceReader::new(&m4a), &quota)
        .map_err(|e| format!("M4A open: {}", e.message()))?;
    for target in [0u64, 1, 63, 64, 65, 191, 192, 249, 250] {
        let moved = dec
            .seek_to_frame(target)
            .map_err(|e| format!("M4A seek({target}): {}", e.message()))?;
        if moved != target {
            return Err(format!("M4A seek({target}) 位置不一致: {moved}"));
        }
        let mut buf = [0i32; 16];
        let n = dec
            .decode_i32(&mut buf)
            .map_err(|e| format!("M4A seek({target}) decode: {}", e.message()))?;
        let exp = (frames as u64).saturating_sub(target).min(8) as usize;
        let s = (target as usize).saturating_mul(2);
        let e = s.saturating_add(exp.saturating_mul(2));
        if n != exp || buf.get(..exp.saturating_mul(2)) != pcm.get(s..e) {
            return Err(format!("M4A seek({target}) 波形不一致"));
        }
    }

    let temp = TempDirectory::create().map_err(|_| String::from("TempDirectory 作成失敗"))?;
    let path = temp.path().join("roundtrip.m4a");
    write_m4a_i32_file_with_options(&path, &pcm, &opts)
        .map_err(|e| format!("M4A file write: {}", e.message()))?;
    let (_, file_dec) = decode_m4a_file_to_i32(&path, &aq)
        .map_err(|e| format!("M4A file read: {}", e.message()))?;
    if file_dec != pcm {
        return Err(String::from("M4A ファイル往復波形不一致"));
    }
    Ok(())
}

/// 複数トラック抽出（`vide`+`soun`）・前置 `moov`・`co64`・`largesize`・`elst`・異常系防御検証です。
pub fn test_m4a_multitrack_co64_elst_and_defense() -> Result<(), String> {
    let quota = CodecQuota::new();
    let cfg = AlacConfig::new(48_000, 1, 16).with_frame_length(32);
    let alac_opts = AlacEncodeOptions::new().with_frame_length(32);
    let mut enc = AlacPacketEncoder::create(cfg, &alac_opts)
        .map_err(|e| format!("enc create: {}", e.message()))?;
    let pcm: Vec<i32> = (0..64).map(|i| i * 100).collect();
    let mut p0 = Vec::new();
    let mut p1 = Vec::new();
    enc.encode_packet_i32(pcm.get(0..32).unwrap_or(&[]), &mut p0)
        .map_err(|_| String::from("p0 encode"))?;
    enc.encode_packet_i32(pcm.get(32..64).unwrap_or(&[]), &mut p1)
        .map_err(|_| String::from("p1 encode"))?;

    // 前置 moov + vide trak + soun trak (co64, stsc, elst media_time=10, seg_dur=40)
    let ftyp = mk_box(*b"ftyp", b"M4A \0\0\0\0M4A isom");
    let mut mvhd_b = vec![0u8; 96];
    if let Some(d) = mvhd_b.get_mut(8..12) {
        d.copy_from_slice(&48_000u32.to_be_bytes());
    }
    let mvhd = mk_full_box(*b"mvhd", 0, 0, &mvhd_b);
    let video_trak = mk_dummy_video_trak();

    // build_audio_trak helper inline
    let build_soun = |data_off: u64, is_aac: bool| -> Vec<u8> {
        let mut tkhd_b = vec![0u8; 80];
        if let Some(d) = tkhd_b.get_mut(8..12) {
            d.copy_from_slice(&2u32.to_be_bytes());
        }
        let tkhd = mk_full_box(*b"tkhd", 0, 3, &tkhd_b);
        let mut elst_b = Vec::new();
        elst_b.extend_from_slice(&1u32.to_be_bytes());
        elst_b.extend_from_slice(&40u32.to_be_bytes()); // segment_duration
        elst_b.extend_from_slice(&10i32.to_be_bytes()); // media_time (priming 10)
        elst_b.extend_from_slice(&1u16.to_be_bytes());
        elst_b.extend_from_slice(&0u16.to_be_bytes());
        let edts = mk_box(*b"edts", &mk_full_box(*b"elst", 0, 0, &elst_b));

        let mut mdhd_b = vec![0u8; 20];
        if let Some(d) = mdhd_b.get_mut(8..12) {
            d.copy_from_slice(&48_000u32.to_be_bytes());
        }
        let mdhd = mk_full_box(*b"mdhd", 0, 0, &mdhd_b);
        let mut hdlr_b = Vec::new();
        hdlr_b.extend_from_slice(&0u32.to_be_bytes());
        hdlr_b.extend_from_slice(b"soun");
        hdlr_b.extend_from_slice(&[0u8; 12]);
        hdlr_b.extend_from_slice(b"Sound\0");
        let hdlr = mk_full_box(*b"hdlr", 0, 0, &hdlr_b);

        let entry = if is_aac {
            let eb = vec![0u8; 28];
            mk_box(*b"mp4a", &eb)
        } else {
            let mut eb = vec![0u8; 28];
            if let Some(d) = eb.get_mut(16..18) {
                d.copy_from_slice(&1u16.to_be_bytes());
            }
            if let Some(d) = eb.get_mut(18..20) {
                d.copy_from_slice(&16u16.to_be_bytes());
            }
            if let Some(d) = eb.get_mut(24..28) {
                d.copy_from_slice(&(48_000u32 << 16).to_be_bytes());
            }
            eb.extend_from_slice(&cfg.encode_mp4_alac_box());
            mk_box(*b"alac", &eb)
        };
        let mut stsd_b = Vec::new();
        stsd_b.extend_from_slice(&1u32.to_be_bytes());
        stsd_b.extend_from_slice(&entry);
        let stsd = mk_full_box(*b"stsd", 0, 0, &stsd_b);

        let mut stts_b = Vec::new();
        stts_b.extend_from_slice(&1u32.to_be_bytes());
        stts_b.extend_from_slice(&2u32.to_be_bytes());
        stts_b.extend_from_slice(&32u32.to_be_bytes());
        let stts = mk_full_box(*b"stts", 0, 0, &stts_b);

        let mut stsc_b = Vec::new();
        stsc_b.extend_from_slice(&1u32.to_be_bytes());
        stsc_b.extend_from_slice(&1u32.to_be_bytes());
        stsc_b.extend_from_slice(&2u32.to_be_bytes());
        stsc_b.extend_from_slice(&1u32.to_be_bytes());
        let stsc = mk_full_box(*b"stsc", 0, 0, &stsc_b);

        let mut stsz_b = Vec::new();
        stsz_b.extend_from_slice(&0u32.to_be_bytes());
        stsz_b.extend_from_slice(&2u32.to_be_bytes());
        stsz_b.extend_from_slice(&(p0.len() as u32).to_be_bytes());
        stsz_b.extend_from_slice(&(p1.len() as u32).to_be_bytes());
        let stsz = mk_full_box(*b"stsz", 0, 0, &stsz_b);

        let mut co64_b = Vec::new();
        co64_b.extend_from_slice(&1u32.to_be_bytes());
        co64_b.extend_from_slice(&data_off.to_be_bytes());
        let co64 = mk_full_box(*b"co64", 0, 0, &co64_b);

        let mut stbl_p = stsd;
        stbl_p.extend_from_slice(&stts);
        stbl_p.extend_from_slice(&stsc);
        stbl_p.extend_from_slice(&stsz);
        stbl_p.extend_from_slice(&co64);
        let minf = mk_box(*b"minf", &mk_box(*b"stbl", &stbl_p));
        let mut mdia_p = mdhd;
        mdia_p.extend_from_slice(&hdlr);
        mdia_p.extend_from_slice(&minf);
        let mdia = mk_box(*b"mdia", &mdia_p);
        let mut trak_p = tkhd;
        trak_p.extend_from_slice(&edts);
        trak_p.extend_from_slice(&mdia);
        mk_box(*b"trak", &trak_p)
    };

    let moov_dummy = {
        let mut p = mvhd.clone();
        p.extend_from_slice(&video_trak);
        p.extend_from_slice(&build_soun(0, false));
        mk_box(*b"moov", &p)
    };
    // 64-bit largesize mdat ヘッダ (16 バイト)
    let mdat_payload_off = (ftyp.len() + moov_dummy.len() + 16) as u64;
    let mut moov_real_p = mvhd;
    moov_real_p.extend_from_slice(&video_trak);
    moov_real_p.extend_from_slice(&build_soun(mdat_payload_off, false));
    let moov_real = mk_box(*b"moov", &moov_real_p);

    let mut file = ftyp.clone();
    file.extend_from_slice(&moov_real);
    let mdat_large = 16u64
        .saturating_add(p0.len() as u64)
        .saturating_add(p1.len() as u64);
    file.extend_from_slice(&1u32.to_be_bytes());
    file.extend_from_slice(b"mdat");
    file.extend_from_slice(&mdat_large.to_be_bytes());
    file.extend_from_slice(&p0);
    file.extend_from_slice(&p1);

    let tracks = probe_m4a_tracks_from_bytes(&file, &quota)
        .map_err(|e| format!("multi probe: {}", e.message()))?;
    if tracks.len() != 1 || tracks.first().map(|t| t.total_frames) != Some(40) {
        return Err(String::from("複数トラック抽出または elst トリミング不一致"));
    }
    let (info, dec) =
        decode_m4a_i32(&file, &quota).map_err(|e| format!("multi decode: {}", e.message()))?;
    if info.total_frames != Some(40) || dec.get(..) != pcm.get(10..50) {
        return Err(String::from(
            "前置 moov / co64 / largesize / elst 波形不一致",
        ));
    }

    // 未対応 mp4a (AAC) 拒否
    let mut aac_file = ftyp;
    let mut aac_moov_p = mk_full_box(*b"mvhd", 0, 0, &vec![0u8; 96]);
    aac_moov_p.extend_from_slice(&build_soun(0, true));
    aac_file.extend_from_slice(&mk_box(*b"moov", &aac_moov_p));
    match M4aDecoder::open(SliceReader::new(&aac_file), &quota) {
        Err(e) if e.kind() == CodecErrorKind::UnsupportedEncoding => {}
        _ => return Err(String::from("未対応 mp4a トラックが拒否されません")),
    }
    Ok(())
}

/// M4A ALAC の 3 環境完全一致ダイジェスト検証です。
pub fn test_m4a_three_env_deterministic_digests() -> Result<(), String> {
    let quota = CodecQuota::new();
    let pcm = gen_stereo_i32(256, 24);
    let opts = M4aEncodeOptions::new(48_000, 2)
        .with_bit_depth(24)
        .with_alac_options(AlacEncodeOptions::new().with_frame_length(64));
    let m4a =
        encode_m4a_i32(&pcm, &opts).map_err(|e| format!("M4A digest encode: {}", e.message()))?;
    let (_, dec) =
        decode_m4a_i32(&m4a, &quota).map_err(|e| format!("M4A digest decode: {}", e.message()))?;
    if dec != pcm {
        return Err(String::from("M4A digest 可逆一致失敗"));
    }

    let crc = Crc32::hash_to_u32(&m4a);
    let xxh_b = XxHash64::hash_to_u64(&m4a);
    let xxh_s = hash_i32_xxh64(&dec);
    Console::write_line(&format!(
        "  INFO: M4A_ALAC len={} crc32=0x{crc:08X} bytes_xxh64=0x{xxh_b:016X} i32_xxh64=0x{xxh_s:016X}",
        m4a.len()
    ));

    const EXP_LEN: usize = 1_773;
    const EXP_CRC: u32 = 0xAFF5_FB86;
    const EXP_XXH_B: u64 = 0x95B6_DEBA_80C1_9B37;
    const EXP_XXH_S: u64 = 0x09F0_BB5F_5C0F_CFA2;
    if m4a.len() != EXP_LEN || crc != EXP_CRC || xxh_b != EXP_XXH_B || xxh_s != EXP_XXH_S {
        return Err(String::from("M4A ダイジェスト確定値が必要です"));
    }
    Ok(())
}
