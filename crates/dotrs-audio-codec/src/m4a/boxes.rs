//! ISO/IEC 14496-12（ISO BMFF / M4A）Box / FullBox 解析・`moov` トラック抽出基盤です。

use alloc::vec;
use alloc::vec::Vec;

use crate::alac::AlacConfig;
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecReadSeek, read_fourcc, read_u32_be, read_u64_be};
use crate::quota::CodecQuota;

/// ISO BMFF ボックス最大ネスト深さ上限。
pub const M4A_MAX_BOX_DEPTH: usize = 16;

/// ボックスヘッダ解析結果です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BmffBoxHeader {
    pub box_type: [u8; 4],
    pub start: u64,
    pub payload_start: u64,
    pub end: u64,
}

/// `probe_m4a_tracks` が返す音声トラック情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct M4aTrackInfo {
    pub track_id: u32,
    pub codec_fourcc: [u8; 4],
    pub sample_rate: u32,
    pub channels: u16,
    pub bit_depth: u16,
    pub total_frames: u64,
    pub packet_count: usize,
    pub is_supported: bool,
}

/// `stsc` テーブル 1 エントリです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StscEntry {
    pub first_chunk: u32,
    pub samples_per_chunk: u32,
    pub sample_description_index: u32,
}

/// `stts` テーブル 1 エントリです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SttsEntry {
    pub sample_count: u32,
    pub sample_delta: u32,
}

/// `elst` Edit List 1 エントリです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ElstEntry {
    pub segment_duration: u64,
    pub media_time: i64,
}

/// 解析済み音声トラックの完全なサンプル解決テーブル情報です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedAudioTrack {
    pub info: M4aTrackInfo,
    pub alac_config: Option<AlacConfig>,
    pub packet_offsets: Vec<u64>,
    pub packet_sizes: Vec<u32>,
    pub packet_frames: Vec<u32>,
    pub cum_frames: Vec<u64>,
    pub priming_frames: u64,
    pub valid_frames: u64,
}

/// `moov` ボックスのテーブル解析ヘルパー群（`m4a/boxes.rs` 800 行上限維持用）。
fn read_be_array<const N: usize>(b: &[u8], off: usize) -> CodecResult<[u8; N]> {
    let sub = b
        .get(off..off.saturating_add(N))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
    <[u8; N]>::try_from(sub).map_err(|_| CodecError::from_kind(CodecErrorKind::UnexpectedEof))
}

fn read_u16_be_at(b: &[u8], off: usize) -> CodecResult<u16> {
    Ok(u16::from_be_bytes(read_be_array(b, off)?))
}

fn read_u32_be_at(b: &[u8], off: usize) -> CodecResult<u32> {
    Ok(u32::from_be_bytes(read_be_array(b, off)?))
}

fn read_i32_be_at(b: &[u8], off: usize) -> CodecResult<i32> {
    Ok(read_u32_be_at(b, off)? as i32)
}

fn read_u64_be_at(b: &[u8], off: usize) -> CodecResult<u64> {
    Ok(u64::from_be_bytes(read_be_array(b, off)?))
}

fn read_i64_be_at(b: &[u8], off: usize) -> CodecResult<i64> {
    Ok(read_u64_be_at(b, off)? as i64)
}

/// ストリーム現在位置から ISO BMFF Box ヘッダ（32-bit / 64-bit `largesize` / EOF）を読み取ります。
pub fn read_box_header(
    reader: &mut dyn CodecReadSeek,
    container_end: u64,
) -> CodecResult<Option<BmffBoxHeader>> {
    let start = reader.position()?;
    if start >= container_end {
        return Ok(None);
    }
    if container_end.saturating_sub(start) < 8 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "ISO BMFF ボックスヘッダが 8 バイト未満で切り詰められています",
        ));
    }
    let size32 = read_u32_be(reader)?;
    let box_type = read_fourcc(reader)?;
    let (header_size, box_size) = if size32 == 1 {
        if container_end.saturating_sub(start) < 16 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "ISO BMFF 64-bit largesize ボックスヘッダが切り詰められています",
            ));
        }
        let large = read_u64_be(reader)?;
        if large < 16 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "ISO BMFF largesize が 16 バイト未満です",
            ));
        }
        (16u64, large)
    } else if size32 == 0 {
        let sz = container_end.saturating_sub(start);
        (8u64, sz)
    } else {
        if size32 < 8 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "ISO BMFF ボックスサイズが 8 バイト未満です",
            ));
        }
        (8u64, u64::from(size32))
    };

    let mut payload_start = start
        .checked_add(header_size)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if box_type == *b"uuid" {
        payload_start = payload_start
            .checked_add(16)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    }
    let end = start
        .checked_add(box_size)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if end > container_end || payload_start > end {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "ISO BMFF ボックス境界が親コンテナ範囲を超過しています",
        ));
    }
    Ok(Some(BmffBoxHeader {
        box_type,
        start,
        payload_start,
        end,
    }))
}

fn read_box_payload_slice(
    data: &[u8],
    off: &mut usize,
    end: usize,
) -> CodecResult<([u8; 4], usize, usize)> {
    let start = *off;
    if start >= end {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    }
    if end.saturating_sub(start) < 8 {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    }
    let size32 = read_u32_be_at(data, start)?;
    let t = data
        .get(start.saturating_add(4)..start.saturating_add(8))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
    let [t0, t1, t2, t3] = *t else {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    };
    let box_type = [t0, t1, t2, t3];
    let (hdr_len, box_size) = if size32 == 1 {
        let large = read_u64_be_at(data, start.saturating_add(8))?;
        if large < 16 {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
        }
        let sz = usize::try_from(large)
            .map_err(|_| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        (16usize, sz)
    } else if size32 == 0 {
        (8usize, end.saturating_sub(start))
    } else {
        if size32 < 8 {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
        }
        (8usize, size32 as usize)
    };
    let mut pay_start = start
        .checked_add(hdr_len)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if box_type == *b"uuid" {
        pay_start = pay_start
            .checked_add(16)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    }
    let box_end = start
        .checked_add(box_size)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if box_end > end || pay_start > box_end {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    }
    *off = box_end;
    Ok((box_type, pay_start, box_end))
}

fn find_cookie_in_sample_entry(
    entry_tail: &[u8],
    quota: &CodecQuota,
    depth: usize,
) -> CodecResult<Option<AlacConfig>> {
    if depth > M4A_MAX_BOX_DEPTH {
        return Err(CodecError::new(
            CodecErrorKind::QuotaExceeded,
            "ISO BMFF ボックスネスト深さ上限を超過しました",
        ));
    }
    let mut off = 0usize;
    let end = entry_tail.len();
    let mut count = 0usize;
    while off < end {
        count = count.saturating_add(1);
        quota.validate_chunk_count(count)?;
        let (btype, ps, pe) = read_box_payload_slice(entry_tail, &mut off, end)?;
        let body = entry_tail.get(ps..pe).unwrap_or(&[]);
        if btype == *b"alac" {
            let full = entry_tail.get(ps.saturating_sub(8)..pe).unwrap_or(body);
            let cfg = AlacConfig::parse_magic_cookie(full, quota)?;
            return Ok(Some(cfg));
        }
        if btype == *b"wave"
            && let Some(cfg) = find_cookie_in_sample_entry(body, quota, depth.saturating_add(1))?
        {
            return Ok(Some(cfg));
        }
    }
    Ok(None)
}

fn parse_stsd(
    body: &[u8],
    quota: &CodecQuota,
) -> CodecResult<([u8; 4], u32, u16, u16, Option<AlacConfig>)> {
    if body.len() < 8 {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    }
    let entry_count = read_u32_be_at(body, 4)?;
    if entry_count == 0 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "stsd ボックスにサンプルエントリが存在しません",
        ));
    }
    let mut off = 8usize;
    let (fourcc, ps, pe) = read_box_payload_slice(body, &mut off, body.len())?;
    let entry = body.get(ps..pe).unwrap_or(&[]);
    if entry.len() < 28 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "AudioSampleEntry が 28 バイト未満です",
        ));
    }
    // AudioSampleEntry v0 (payload 相対):
    // 0..6 reserved, 6..8 data_ref_idx, 8..10 version, 10..12 rev, 12..16 vendor,
    // 16..18 channels, 18..20 sample_size, 20..22 comp_id, 22..24 pkt_size, 24..28 sample_rate(16.16)
    let version = read_u16_be_at(entry, 8)?;
    let channels = read_u16_be_at(entry, 16)?;
    let sample_size = read_u16_be_at(entry, 18)?;
    let sr_fixed = read_u32_be_at(entry, 24)?;
    let sample_rate = sr_fixed >> 16;

    let ext_header_len = match version {
        0 => 28usize,
        1 => 44usize, // +16B QuickTime v1 拡張
        2 => 64usize, // +36B QuickTime v2 拡張
        _ => 28usize,
    };
    let tail = entry.get(ext_header_len..).unwrap_or(&[]);
    let alac_config = if fourcc == *b"alac" {
        find_cookie_in_sample_entry(tail, quota, 1)?
    } else {
        None
    };

    if let Some(cfg) = alac_config {
        Ok((
            fourcc,
            cfg.sample_rate,
            u16::from(cfg.num_channels),
            u16::from(cfg.bit_depth),
            Some(cfg),
        ))
    } else {
        Ok((fourcc, sample_rate, channels, sample_size, None))
    }
}

fn parse_stts(body: &[u8], quota: &CodecQuota) -> CodecResult<Vec<SttsEntry>> {
    if body.len() < 8 {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    }
    let count = read_u32_be_at(body, 4)? as usize;
    let needed = count
        .checked_mul(8)
        .and_then(|v| v.checked_add(8))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
    if needed > body.len() {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "stts entry_count がボックス実長を超過しています",
        ));
    }
    quota.validate_metadata_bytes(needed as u64)?;
    let mut out = Vec::with_capacity(count.min(4_096));
    let mut off = 8usize;
    for _ in 0..count {
        let sc = read_u32_be_at(body, off)?;
        let sd = read_u32_be_at(body, off.saturating_add(4))?;
        out.push(SttsEntry {
            sample_count: sc,
            sample_delta: sd,
        });
        off = off.saturating_add(8);
    }
    Ok(out)
}

fn parse_stsc(body: &[u8], quota: &CodecQuota) -> CodecResult<Vec<StscEntry>> {
    if body.len() < 8 {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    }
    let count = read_u32_be_at(body, 4)? as usize;
    let needed = count
        .checked_mul(12)
        .and_then(|v| v.checked_add(8))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
    if needed > body.len() {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "stsc entry_count がボックス実長を超過しています",
        ));
    }
    quota.validate_metadata_bytes(needed as u64)?;
    let mut out = Vec::with_capacity(count.min(4_096));
    let mut off = 8usize;
    for _ in 0..count {
        let fc = read_u32_be_at(body, off)?;
        let spc = read_u32_be_at(body, off.saturating_add(4))?;
        let sdi = read_u32_be_at(body, off.saturating_add(8))?;
        if fc == 0 || spc == 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "stsc に 0 の first_chunk または samples_per_chunk が含まれています",
            ));
        }
        out.push(StscEntry {
            first_chunk: fc,
            samples_per_chunk: spc,
            sample_description_index: sdi,
        });
        off = off.saturating_add(12);
    }
    Ok(out)
}

fn parse_stsz(body: &[u8], quota: &CodecQuota) -> CodecResult<(u32, Vec<u32>)> {
    if body.len() < 12 {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    }
    let default_size = read_u32_be_at(body, 4)?;
    let count = read_u32_be_at(body, 8)? as usize;
    if default_size > 0 {
        if count > quota.max_chunks().saturating_mul(64).max(65_536) {
            return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
        }
        return Ok((default_size, vec![default_size; count]));
    }
    let needed = count
        .checked_mul(4)
        .and_then(|v| v.checked_add(12))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
    if needed > body.len() {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "stsz sample_count がボックス実長を超過しています",
        ));
    }
    quota.validate_metadata_bytes(needed as u64)?;
    let mut out = Vec::with_capacity(count.min(4_096));
    let mut off = 12usize;
    for _ in 0..count {
        out.push(read_u32_be_at(body, off)?);
        off = off.saturating_add(4);
    }
    Ok((0, out))
}

fn parse_stz2(body: &[u8], quota: &CodecQuota) -> CodecResult<Vec<u32>> {
    if body.len() < 12 {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    }
    let field_size = body.get(7).copied().unwrap_or(0);
    let count = read_u32_be_at(body, 8)? as usize;
    let data_bytes = match field_size {
        4 => count.div_ceil(2),
        8 => count,
        16 => count
            .checked_mul(2)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?,
        _ => {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "stz2 field_size が不正です（4 / 8 / 16 のみ対応）",
            ));
        }
    };
    let needed = data_bytes
        .checked_add(12)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
    if needed > body.len() {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "stz2 sample_count がボックス実長を超過しています",
        ));
    }
    quota.validate_metadata_bytes(needed as u64)?;
    let mut out = Vec::with_capacity(count.min(4_096));
    for i in 0..count {
        let val = match field_size {
            4 => {
                let byte = body
                    .get(12usize.saturating_add(i / 2))
                    .copied()
                    .unwrap_or(0);
                if (i & 1) == 0 {
                    u32::from(byte >> 4)
                } else {
                    u32::from(byte & 0x0F)
                }
            }
            8 => u32::from(body.get(12usize.saturating_add(i)).copied().unwrap_or(0)),
            16 => u32::from(read_u16_be_at(
                body,
                12usize.saturating_add(i.saturating_mul(2)),
            )?),
            _ => 0,
        };
        out.push(val);
    }
    Ok(out)
}

fn parse_stco(body: &[u8], quota: &CodecQuota) -> CodecResult<Vec<u64>> {
    if body.len() < 8 {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    }
    let count = read_u32_be_at(body, 4)? as usize;
    let needed = count
        .checked_mul(4)
        .and_then(|v| v.checked_add(8))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
    if needed > body.len() {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "stco entry_count がボックス実長を超過しています",
        ));
    }
    quota.validate_metadata_bytes(needed as u64)?;
    let mut out = Vec::with_capacity(count.min(4_096));
    let mut off = 8usize;
    for _ in 0..count {
        out.push(u64::from(read_u32_be_at(body, off)?));
        off = off.saturating_add(4);
    }
    Ok(out)
}

fn parse_co64(body: &[u8], quota: &CodecQuota) -> CodecResult<Vec<u64>> {
    if body.len() < 8 {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    }
    let count = read_u32_be_at(body, 4)? as usize;
    let needed = count
        .checked_mul(8)
        .and_then(|v| v.checked_add(8))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
    if needed > body.len() {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "co64 entry_count がボックス実長を超過しています",
        ));
    }
    quota.validate_metadata_bytes(needed as u64)?;
    let mut out = Vec::with_capacity(count.min(4_096));
    let mut off = 8usize;
    for _ in 0..count {
        out.push(read_u64_be_at(body, off)?);
        off = off.saturating_add(8);
    }
    Ok(out)
}

fn parse_elst(body: &[u8], quota: &CodecQuota) -> CodecResult<Vec<ElstEntry>> {
    if body.len() < 8 {
        return Ok(Vec::new());
    }
    let version = body.first().copied().unwrap_or(0);
    let count = read_u32_be_at(body, 4)? as usize;
    let entry_len = if version == 1 { 20usize } else { 12usize };
    let needed = count
        .checked_mul(entry_len)
        .and_then(|v| v.checked_add(8))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
    if needed > body.len() {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    }
    quota.validate_metadata_bytes(needed as u64)?;
    let mut out = Vec::with_capacity(count.min(64));
    let mut off = 8usize;
    for _ in 0..count {
        let (seg_dur, media_time) = if version == 1 {
            (
                read_u64_be_at(body, off)?,
                read_i64_be_at(body, off.saturating_add(8))?,
            )
        } else {
            (
                u64::from(read_u32_be_at(body, off)?),
                i64::from(read_i32_be_at(body, off.saturating_add(4))?),
            )
        };
        out.push(ElstEntry {
            segment_duration: seg_dur,
            media_time,
        });
        off = off.saturating_add(entry_len);
    }
    Ok(out)
}

/// `moov` ボックス本文から `soun` 音声トラック群をすべて解析します。
pub fn parse_moov_audio_tracks(
    moov_body: &[u8],
    quota: &CodecQuota,
) -> CodecResult<Vec<ParsedAudioTrack>> {
    let mut off = 0usize;
    let end = moov_body.len();
    let mut movie_timescale = 1_000u32;
    let mut trak_slices = Vec::new();
    let mut box_cnt = 0usize;

    while off < end {
        box_cnt = box_cnt.saturating_add(1);
        quota.validate_chunk_count(box_cnt)?;
        let (btype, ps, pe) = read_box_payload_slice(moov_body, &mut off, end)?;
        let body = moov_body.get(ps..pe).unwrap_or(&[]);
        if btype == *b"mvhd" && body.len() >= 20 {
            let ver = body.first().copied().unwrap_or(0);
            let ts_off = if ver == 1 { 20usize } else { 12usize };
            if let Ok(ts) = read_u32_be_at(body, ts_off)
                && ts > 0
            {
                movie_timescale = ts;
            }
        } else if btype == *b"trak" {
            trak_slices.push(body);
        }
    }

    let mut tracks = Vec::new();
    for trak_body in trak_slices {
        if let Some(parsed) = parse_single_trak(trak_body, movie_timescale, quota)? {
            tracks.push(parsed);
        }
    }
    Ok(tracks)
}

fn parse_single_trak(
    trak_body: &[u8],
    movie_timescale: u32,
    quota: &CodecQuota,
) -> CodecResult<Option<ParsedAudioTrack>> {
    let mut track_id = 0u32;
    let mut media_timescale = 0u32;
    let mut is_audio = false;
    let mut elst = Vec::new();
    let mut stbl_body: Option<&[u8]> = None;

    let mut off = 0usize;
    while off < trak_body.len() {
        let (btype, ps, pe) = read_box_payload_slice(trak_body, &mut off, trak_body.len())?;
        let body = trak_body.get(ps..pe).unwrap_or(&[]);
        match &btype {
            b"tkhd" => {
                if body.len() >= 24 {
                    let ver = body.first().copied().unwrap_or(0);
                    let id_off = if ver == 1 { 20usize } else { 12usize };
                    track_id = read_u32_be_at(body, id_off).unwrap_or(0);
                }
            }
            b"edts" => {
                let mut eo = 0usize;
                while eo < body.len() {
                    let (et, eps, epe) = read_box_payload_slice(body, &mut eo, body.len())?;
                    if et == *b"elst" {
                        elst = parse_elst(body.get(eps..epe).unwrap_or(&[]), quota)?;
                    }
                }
            }
            b"mdia" => {
                let mut mo = 0usize;
                while mo < body.len() {
                    let (mt, mps, mpe) = read_box_payload_slice(body, &mut mo, body.len())?;
                    let mb = body.get(mps..mpe).unwrap_or(&[]);
                    match &mt {
                        b"mdhd" => {
                            if mb.len() >= 20 {
                                let ver = mb.first().copied().unwrap_or(0);
                                let ts_off = if ver == 1 { 20usize } else { 12usize };
                                media_timescale = read_u32_be_at(mb, ts_off).unwrap_or(0);
                            }
                        }
                        b"hdlr" => {
                            if mb.len() >= 12 && mb.get(8..12) == Some(b"soun") {
                                is_audio = true;
                            }
                        }
                        b"minf" => {
                            let mut no = 0usize;
                            while no < mb.len() {
                                let (nt, nps, npe) = read_box_payload_slice(mb, &mut no, mb.len())?;
                                if nt == *b"stbl" {
                                    stbl_body = mb.get(nps..npe);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    if !is_audio {
        return Ok(None);
    }
    let stbl = stbl_body.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "ISO BMFF 音声トラックに stbl ボックスが存在しません",
        )
    })?;

    let mut stsd_info: Option<([u8; 4], u32, u16, u16, Option<AlacConfig>)> = None;
    let mut stts = Vec::new();
    let mut stsc = Vec::new();
    let mut sample_sizes = Vec::new();
    let mut chunk_offsets = Vec::new();

    let mut so = 0usize;
    while so < stbl.len() {
        let (st, sps, spe) = read_box_payload_slice(stbl, &mut so, stbl.len())?;
        let sb = stbl.get(sps..spe).unwrap_or(&[]);
        match &st {
            b"stsd" => stsd_info = Some(parse_stsd(sb, quota)?),
            b"stts" => stts = parse_stts(sb, quota)?,
            b"stsc" => stsc = parse_stsc(sb, quota)?,
            b"stsz" => sample_sizes = parse_stsz(sb, quota)?.1,
            b"stz2" => sample_sizes = parse_stz2(sb, quota)?,
            b"stco" => chunk_offsets = parse_stco(sb, quota)?,
            b"co64" => chunk_offsets = parse_co64(sb, quota)?,
            _ => {}
        }
    }

    let (codec_fourcc, sr, ch, bit_depth, alac_config) = stsd_info.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "ISO BMFF 音声トラックに stsd ボックスが存在しません",
        )
    })?;
    let packet_count = sample_sizes.len();
    let mut packet_offsets = Vec::with_capacity(packet_count.min(4_096));
    let mut packet_frames = Vec::with_capacity(packet_count.min(4_096));
    let mut cum_frames = Vec::with_capacity(packet_count.min(4_096));

    // stts 展開
    let mut raw_total_frames = 0u64;
    for entry in &stts {
        for _ in 0..entry.sample_count {
            if packet_frames.len() >= packet_count {
                break;
            }
            cum_frames.push(raw_total_frames);
            packet_frames.push(entry.sample_delta);
            raw_total_frames = raw_total_frames
                .checked_add(u64::from(entry.sample_delta))
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        }
    }
    while packet_frames.len() < packet_count {
        let def_fl = alac_config.map(|c| c.frame_length).unwrap_or(0);
        cum_frames.push(raw_total_frames);
        packet_frames.push(def_fl);
        raw_total_frames = raw_total_frames.saturating_add(u64::from(def_fl));
    }

    // stsc + stco/co64 + stsz による各パケット絶対ファイルオフセット解決
    let mut sample_idx = 0usize;
    for (c_idx, &chunk_off) in chunk_offsets.iter().enumerate() {
        let chunk_num = (c_idx.saturating_add(1)) as u32;
        let mut spc = 0u32;
        for entry in &stsc {
            if entry.first_chunk <= chunk_num {
                spc = entry.samples_per_chunk;
            } else {
                break;
            }
        }
        let mut cur_off = chunk_off;
        for _ in 0..spc {
            if sample_idx >= packet_count {
                break;
            }
            let sz = sample_sizes.get(sample_idx).copied().unwrap_or(0);
            packet_offsets.push(cur_off);
            cur_off = cur_off
                .checked_add(u64::from(sz))
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
            sample_idx = sample_idx.saturating_add(1);
        }
    }
    if packet_offsets.len() != packet_count {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "stsc / stco テーブルから全サンプルオフセットを解決できませんでした",
        ));
    }

    // Edit List (elst) トリミング計算
    let mut priming_frames = 0u64;
    let mut valid_frames = raw_total_frames;
    if let Some(first_edit) = elst.iter().find(|e| e.media_time >= 0) {
        priming_frames = (first_edit.media_time as u64).min(raw_total_frames);
        if first_edit.segment_duration > 0 && movie_timescale > 0 && media_timescale > 0 {
            let num =
                u128::from(first_edit.segment_duration).saturating_mul(u128::from(media_timescale));
            let dur_media = (num / u128::from(movie_timescale)) as u64;
            valid_frames = dur_media.min(raw_total_frames.saturating_sub(priming_frames));
        } else {
            valid_frames = raw_total_frames.saturating_sub(priming_frames);
        }
    }

    let is_supported = alac_config.is_some();
    Ok(Some(ParsedAudioTrack {
        info: M4aTrackInfo {
            track_id,
            codec_fourcc,
            sample_rate: sr,
            channels: ch,
            bit_depth,
            total_frames: valid_frames,
            packet_count,
            is_supported,
        },
        alac_config,
        packet_offsets,
        packet_sizes: sample_sizes,
        packet_frames,
        cum_frames,
        priming_frames,
        valid_frames,
    }))
}
