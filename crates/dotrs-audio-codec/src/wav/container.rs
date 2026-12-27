use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{
    CodecReadSeek, CodecWrite, read_fourcc, read_guid16, read_u32_le, read_u64_le, skip_bytes,
};
use crate::probe::{GUID_W64_RIFF, GUID_W64_WAVE};
use crate::quota::CodecQuota;
use crate::types::{AudioStreamInfo, ContainerFormat};
use crate::wav::fmt_chunk::{read_u32_from_slice, read_u64_from_slice};

pub use crate::wav::fmt_chunk::{
    ParsedFmt, build_fmt_payload, make_subformat_guid, parse_fmt_chunk,
};

/// Sony Wave64 `fmt ` GUID。
pub const GUID_W64_FMT: [u8; 16] = [
    0x66, 0x6D, 0x74, 0x20, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A,
];

/// Sony Wave64 `fact` GUID。
pub const GUID_W64_FACT: [u8; 16] = [
    0x66, 0x61, 0x63, 0x74, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A,
];

/// Sony Wave64 `data` GUID。
pub const GUID_W64_DATA: [u8; 16] = [
    0x64, 0x61, 0x74, 0x61, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A,
];

/// Sony Wave64 `junk` GUID。
pub const GUID_W64_JUNK: [u8; 16] = [
    0x6A, 0x75, 0x6E, 0x6B, 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A,
];

/// Wave64 チャンクサイズに対する 8 バイト境界パディング長を返します。
pub const fn w64_pad_len(chunk_size: u64) -> u64 {
    let rem = chunk_size % 8;
    if rem == 0 { 0 } else { 8 - rem }
}

/// 解析済み WAV / RF64 / Wave64 コンテナメタ情報です。
pub struct ParsedWavContainer {
    pub info: AudioStreamInfo,
    pub data_offset: u64,
    pub ms_coeffs: Vec<(i16, i16)>,
}

struct Ds64Info {
    riff_size: u64,
    data_size: u64,
    sample_count: u64,
    table: Vec<([u8; 4], u64)>,
}

impl Ds64Info {
    fn lookup_chunk(&self, id: [u8; 4]) -> Option<u64> {
        for &(cid, size) in &self.table {
            if cid == id {
                return Some(size);
            }
        }
        None
    }
}

fn parse_ds64_chunk(bytes: &[u8], quota: &CodecQuota) -> CodecResult<Ds64Info> {
    if bytes.len() < 28 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "RF64 ds64 チャンク長が 28 バイト未満です",
        ));
    }
    let riff_size = read_u64_from_slice(bytes, 0)?;
    let data_size = read_u64_from_slice(bytes, 8)?;
    let sample_count = read_u64_from_slice(bytes, 16)?;
    let table_len = read_u32_from_slice(bytes, 24)? as usize;
    quota.validate_chunk_count(table_len)?;

    let need_bytes = 28usize
        .checked_add(
            table_len
                .checked_mul(12)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?,
        )
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if bytes.len() < need_bytes {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "RF64 ds64 拡張サイズテーブルが切り詰められています",
        ));
    }

    let mut table = Vec::with_capacity(table_len.min(256));
    let mut off = 28usize;
    for _ in 0..table_len {
        let cid_slice = bytes
            .get(off..off.saturating_add(4))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        let cid = <[u8; 4]>::try_from(cid_slice)
            .map_err(|_| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        let sz = read_u64_from_slice(bytes, off.saturating_add(4))?;
        table.push((cid, sz));
        off = off.saturating_add(12);
    }

    Ok(Ds64Info {
        riff_size,
        data_size,
        sample_count,
        table,
    })
}

fn read_chunk_payload(
    reader: &mut dyn CodecReadSeek,
    size: u64,
    quota: &CodecQuota,
) -> CodecResult<Vec<u8>> {
    quota.validate_metadata_bytes(size)?;
    let size_usize =
        usize::try_from(size).map_err(|_| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
    if let Some(len) = reader.stream_len()? {
        let pos = reader.position()?;
        let avail = len.saturating_sub(pos);
        if size > avail {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
    }
    let mut buf = vec![0u8; size_usize];
    reader.read_exact_bytes(&mut buf)?;
    Ok(buf)
}

fn compute_total_frames(
    fmt: &ParsedFmt,
    data_size: u64,
    fact_frames: Option<u64>,
    quota: &CodecQuota,
) -> CodecResult<u64> {
    let block_align = fmt.block_align as u64;
    if block_align == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidBlockAlign));
    }
    let max_frames_from_data = if fmt.encoding.is_adpcm() {
        let full_blocks = data_size / block_align;
        full_blocks
            .checked_mul(fmt.samples_per_block as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?
    } else {
        data_size / block_align
    };
    let frames = match fact_frames {
        Some(f) if f <= max_frames_from_data => f,
        Some(f) => {
            if f > quota.max_frames() {
                return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
            }
            max_frames_from_data
        }
        None => max_frames_from_data,
    };
    quota.validate_frames(frames)?;
    Ok(frames)
}

fn parse_riff_or_rf64(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<ParsedWavContainer> {
    let stream_len = reader.stream_len()?;
    if let Some(len) = stream_len {
        quota.validate_stream_bytes(len)?;
    }
    let root_tag = read_fourcc(reader)?;
    let _root_size_u32 = read_u32_le(reader)?;
    let form_type = read_fourcc(reader)?;
    if &form_type != b"WAVE" {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidMagic));
    }

    let container = match &root_tag {
        b"RIFF" => ContainerFormat::Wav,
        b"RF64" | b"BW64" => ContainerFormat::Rf64,
        _ => return Err(CodecError::from_kind(CodecErrorKind::InvalidMagic)),
    };

    let mut ds64: Option<Ds64Info> = None;
    let mut fmt: Option<ParsedFmt> = None;
    let mut fact_frames: Option<u64> = None;
    let mut data_offset: Option<u64> = None;
    let mut data_size: Option<u64> = None;
    let mut chunk_count = 0usize;

    loop {
        let cur = reader.position()?;
        if let Some(len) = stream_len
            && cur >= len
        {
            break;
        }
        let cid = match read_fourcc(reader) {
            Ok(id) => id,
            Err(e) if e.kind() == CodecErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        };
        chunk_count = chunk_count.saturating_add(1);
        quota.validate_chunk_count(chunk_count)?;
        let raw_size = read_u32_le(reader)? as u64;
        let effective_size = if raw_size == (u32::MAX as u64)
            && container == ContainerFormat::Rf64
            && let Some(info) = ds64.as_ref()
        {
            if &cid == b"data" {
                info.data_size
            } else {
                info.lookup_chunk(cid).unwrap_or(raw_size)
            }
        } else {
            raw_size
        };

        let payload_pos = reader.position()?;
        match &cid {
            b"ds64" => {
                let bytes = read_chunk_payload(reader, effective_size, quota)?;
                let parsed = parse_ds64_chunk(&bytes, quota)?;
                if parsed.sample_count > 0 {
                    fact_frames = Some(parsed.sample_count);
                }
                ds64 = Some(parsed);
            }
            b"fmt " => {
                let bytes = read_chunk_payload(reader, effective_size, quota)?;
                fmt = Some(parse_fmt_chunk(&bytes, quota)?);
            }
            b"fact" => {
                let bytes = read_chunk_payload(reader, effective_size, quota)?;
                if bytes.len() >= 4 {
                    let count = read_u32_from_slice(&bytes, 0)? as u64;
                    if container != ContainerFormat::Rf64
                        || fact_frames.is_none()
                        || count != (u32::MAX as u64)
                    {
                        fact_frames = Some(count);
                    }
                }
            }
            b"data" => {
                data_offset = Some(payload_pos);
                data_size = Some(effective_size);
                if let Some(len) = stream_len {
                    let avail = len.saturating_sub(payload_pos);
                    if effective_size > avail {
                        let _ = reader.seek_abs(len)?;
                    } else {
                        skip_bytes(reader, effective_size)?;
                    }
                } else {
                    break;
                }
            }
            _ => {
                if let Some(len) = stream_len {
                    let avail = len.saturating_sub(payload_pos);
                    if effective_size > avail {
                        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
                    }
                }
                skip_bytes(reader, effective_size)?;
            }
        }

        if (effective_size & 1) == 1 {
            let after = reader.position()?;
            if stream_len.is_none_or(|len| after < len) {
                skip_bytes(reader, 1)?;
            }
        }

        if fmt.is_some() && data_offset.is_some() && stream_len.is_none() {
            break;
        }
    }

    let parsed_fmt = fmt.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "fmt チャンクが見つかりません",
        )
    })?;
    let data_pos = data_offset.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "data チャンクが見つかりません",
        )
    })?;
    let declared_data_len = data_size.unwrap_or(0);
    let actual_data_len = match stream_len {
        Some(len) => declared_data_len.min(len.saturating_sub(data_pos)),
        None => declared_data_len,
    };
    let _ = ds64.as_ref().map(|d| d.riff_size);

    let total_frames = if declared_data_len != actual_data_len {
        let block_align = parsed_fmt.block_align as u64;
        if block_align == 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidBlockAlign));
        }
        let usable = if parsed_fmt.encoding.is_adpcm() {
            (actual_data_len / block_align).saturating_mul(parsed_fmt.samples_per_block as u64)
        } else {
            actual_data_len / block_align
        };
        if let Some(ff) = fact_frames {
            ff.min(usable)
        } else {
            usable
        }
    } else {
        compute_total_frames(&parsed_fmt, actual_data_len, fact_frames, quota)?
    };
    quota.validate_frames(total_frames)?;

    Ok(ParsedWavContainer {
        info: AudioStreamInfo {
            container,
            encoding: parsed_fmt.encoding,
            sample_rate: parsed_fmt.sample_rate,
            channels: parsed_fmt.channels,
            bits_per_sample: parsed_fmt.bits_per_sample,
            valid_bits_per_sample: parsed_fmt.valid_bits_per_sample,
            channel_mask: parsed_fmt.channel_mask,
            block_align: parsed_fmt.block_align,
            samples_per_block: parsed_fmt.samples_per_block,
            total_frames: Some(total_frames),
            data_byte_len: actual_data_len,
            is_extensible: parsed_fmt.is_extensible,
        },
        data_offset: data_pos,
        ms_coeffs: parsed_fmt.ms_coeffs,
    })
}

fn parse_wave64(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<ParsedWavContainer> {
    let stream_len = reader.stream_len()?;
    if let Some(len) = stream_len {
        quota.validate_stream_bytes(len)?;
    }
    let root_guid = read_guid16(reader)?;
    let root_size = read_u64_le(reader)?;
    let wave_guid = read_guid16(reader)?;
    if root_guid != GUID_W64_RIFF || wave_guid != GUID_W64_WAVE {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidMagic));
    }
    if root_size < 40 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "Wave64 の最上位チャンクサイズが 40 バイト未満です",
        ));
    }

    let mut fmt: Option<ParsedFmt> = None;
    let mut fact_frames: Option<u64> = None;
    let mut data_offset: Option<u64> = None;
    let mut data_size: Option<u64> = None;
    let mut chunk_count = 0usize;

    loop {
        let cur = reader.position()?;
        if let Some(len) = stream_len
            && cur >= len
        {
            break;
        }
        let cid = match read_guid16(reader) {
            Ok(g) => g,
            Err(e) if e.kind() == CodecErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        };
        chunk_count = chunk_count.saturating_add(1);
        quota.validate_chunk_count(chunk_count)?;
        let chunk_size = read_u64_le(reader)?;
        let payload_size = chunk_size.checked_sub(24).ok_or_else(|| {
            CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Wave64 チャンクサイズがヘッダ長（24 バイト）未満です",
            )
        })?;
        let pad = w64_pad_len(chunk_size);
        let payload_pos = reader.position()?;

        if cid == GUID_W64_FMT {
            let bytes = read_chunk_payload(reader, payload_size, quota)?;
            fmt = Some(parse_fmt_chunk(&bytes, quota)?);
        } else if cid == GUID_W64_FACT {
            let bytes = read_chunk_payload(reader, payload_size, quota)?;
            if bytes.len() >= 8 {
                fact_frames = Some(read_u64_from_slice(&bytes, 0)?);
            }
        } else if cid == GUID_W64_DATA {
            data_offset = Some(payload_pos);
            data_size = Some(payload_size);
            if let Some(len) = stream_len {
                let avail = len.saturating_sub(payload_pos);
                if payload_size > avail {
                    let _ = reader.seek_abs(len)?;
                } else {
                    skip_bytes(reader, payload_size)?;
                }
            } else {
                break;
            }
        } else {
            if let Some(len) = stream_len {
                let avail = len.saturating_sub(payload_pos);
                if payload_size > avail {
                    return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
                }
            }
            skip_bytes(reader, payload_size)?;
        }

        if pad > 0 {
            let after = reader.position()?;
            if stream_len.is_none_or(|len| after < len) {
                let to_skip = match stream_len {
                    Some(len) => pad.min(len.saturating_sub(after)),
                    None => pad,
                };
                skip_bytes(reader, to_skip)?;
            }
        }
        if fmt.is_some() && data_offset.is_some() && stream_len.is_none() {
            break;
        }
    }

    let parsed_fmt = fmt.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "Wave64 の fmt チャンクが見つかりません",
        )
    })?;
    let data_pos = data_offset.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "Wave64 の data チャンクが見つかりません",
        )
    })?;
    let declared_data_len = data_size.unwrap_or(0);
    let actual_data_len = match stream_len {
        Some(len) => declared_data_len.min(len.saturating_sub(data_pos)),
        None => declared_data_len,
    };
    let total_frames = compute_total_frames(&parsed_fmt, actual_data_len, fact_frames, quota)?;

    Ok(ParsedWavContainer {
        info: AudioStreamInfo {
            container: ContainerFormat::Wave64,
            encoding: parsed_fmt.encoding,
            sample_rate: parsed_fmt.sample_rate,
            channels: parsed_fmt.channels,
            bits_per_sample: parsed_fmt.bits_per_sample,
            valid_bits_per_sample: parsed_fmt.valid_bits_per_sample,
            channel_mask: parsed_fmt.channel_mask,
            block_align: parsed_fmt.block_align,
            samples_per_block: parsed_fmt.samples_per_block,
            total_frames: Some(total_frames),
            data_byte_len: actual_data_len,
            is_extensible: parsed_fmt.is_extensible,
        },
        data_offset: data_pos,
        ms_coeffs: parsed_fmt.ms_coeffs,
    })
}

/// ストリーム先頭から WAV / RF64 / BW64 / Wave64 コンテナヘッダを解析します。
pub fn parse_wav_container(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<ParsedWavContainer> {
    let mut head = [0u8; 4];
    reader.read_exact_bytes(&mut head)?;
    let _ = reader.seek_abs(0)?;
    if &head == b"RIFF" || &head == b"RF64" || &head == b"BW64" {
        parse_riff_or_rf64(reader, quota)
    } else if &head == b"riff" {
        parse_wave64(reader, quota)
    } else {
        Err(CodecError::from_kind(CodecErrorKind::InvalidMagic))
    }
}

/// 28 バイトの `ds64` チャンク payload をライターへ書き出します。
pub fn write_ds64_payload(
    writer: &mut dyn CodecWrite,
    riff_size: u64,
    data_size: u64,
    sample_count: u64,
) -> CodecResult<()> {
    writer.write_all_bytes(&riff_size.to_le_bytes())?;
    writer.write_all_bytes(&data_size.to_le_bytes())?;
    writer.write_all_bytes(&sample_count.to_le_bytes())?;
    writer.write_all_bytes(&0u32.to_le_bytes())?;
    Ok(())
}
