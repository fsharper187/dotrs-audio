use alloc::vec;
use alloc::vec::Vec;

use crate::aiff::ieee80::decode_ieee80_sample_rate;
use crate::aiff::ima4::{IMA4_PACKET_BYTES_PER_CHANNEL, IMA4_SAMPLES_PER_PACKET};
use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecReadSeek, read_fourcc, read_u32_be, skip_bytes};
use crate::quota::CodecQuota;
use crate::types::{AiffSampleEncoding, AudioStreamInfo, ContainerFormat};

/// Apple AIFF-C 仕様の `FVER` バージョン定数（`AIFCVersion1`）。
pub const AIFC_VERSION_1: u32 = 0xA280_5140;

/// 解析済み AIFF / AIFF-C コンテナメタ情報です。
pub struct ParsedAiffContainer {
    pub info: AudioStreamInfo,
    pub aiff_encoding: AiffSampleEncoding,
    pub compression_type: Option<[u8; 4]>,
    pub data_offset: u64,
    pub ssnd_offset_field: u32,
    pub ssnd_block_size: u32,
    pub fver_version: Option<u32>,
}

struct ParsedComm {
    channels: u16,
    num_sample_frames: u32,
    sample_rate: u32,
    aiff_encoding: AiffSampleEncoding,
    compression_type: Option<[u8; 4]>,
    bits_per_sample: u16,
    block_align: u32,
    samples_per_block: u32,
}

fn read_i16_be_slice(bytes: &[u8], off: usize) -> CodecResult<i16> {
    let (Some(&b0), Some(&b1)) = (bytes.get(off), bytes.get(off.saturating_add(1))) else {
        return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
    };
    Ok(i16::from_be_bytes([b0, b1]))
}

fn read_u32_be_slice(bytes: &[u8], off: usize) -> CodecResult<u32> {
    let sub = bytes
        .get(off..off.saturating_add(4))
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
    let arr = <[u8; 4]>::try_from(sub)
        .map_err(|_| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
    Ok(u32::from_be_bytes(arr))
}

fn read_chunk_payload(
    reader: &mut dyn CodecReadSeek,
    size: u64,
    stream_len: Option<u64>,
    quota: &CodecQuota,
) -> CodecResult<Vec<u8>> {
    quota.validate_metadata_bytes(size)?;
    let size_usize =
        usize::try_from(size).map_err(|_| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
    if let Some(len) = stream_len {
        let pos = reader.position()?;
        if size > len.saturating_sub(pos) {
            return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
        }
    }
    let mut buf = vec![0u8; size_usize];
    reader.read_exact_bytes(&mut buf)?;
    Ok(buf)
}

fn decode_aiff_lpcm_encoding(sample_size: i16) -> CodecResult<AiffSampleEncoding> {
    match sample_size {
        8 => Ok(AiffSampleEncoding::LpcmI8),
        16 => Ok(AiffSampleEncoding::LpcmI16Be),
        24 => Ok(AiffSampleEncoding::LpcmI24Be),
        32 => Ok(AiffSampleEncoding::LpcmI32Be),
        _ => Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample)),
    }
}

fn decode_aifc_encoding(fourcc: [u8; 4], sample_size: i16) -> CodecResult<AiffSampleEncoding> {
    match &fourcc {
        b"NONE" | b"twos" => decode_aiff_lpcm_encoding(sample_size),
        b"sowt" => match sample_size {
            8 => Ok(AiffSampleEncoding::LpcmI8),
            16 => Ok(AiffSampleEncoding::LpcmI16Le),
            24 => Ok(AiffSampleEncoding::LpcmI24Le),
            32 => Ok(AiffSampleEncoding::LpcmI32Le),
            _ => Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample)),
        },
        b"raw " => {
            if sample_size != 8 {
                return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
            }
            Ok(AiffSampleEncoding::LpcmU8)
        }
        b"fl32" | b"FL32" => {
            if sample_size != 32 {
                return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
            }
            Ok(AiffSampleEncoding::IeeeFloat32Be)
        }
        b"fl64" | b"FL64" => {
            if sample_size != 64 {
                return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
            }
            Ok(AiffSampleEncoding::IeeeFloat64Be)
        }
        b"ulaw" | b"ULAW" => {
            if sample_size != 8 && sample_size != 16 {
                return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
            }
            Ok(AiffSampleEncoding::G711MuLaw)
        }
        b"alaw" | b"ALAW" => {
            if sample_size != 8 && sample_size != 16 {
                return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
            }
            Ok(AiffSampleEncoding::G711ALaw)
        }
        b"ima4" => {
            if sample_size != 16 && sample_size != 4 {
                return Err(CodecError::from_kind(CodecErrorKind::InvalidBitsPerSample));
            }
            Ok(AiffSampleEncoding::Ima4Adpcm)
        }
        _ => Err(CodecError::new(
            CodecErrorKind::UnsupportedEncoding,
            "未対応の AIFF-C 圧縮 FourCC です",
        )),
    }
}

fn parse_comm_chunk(bytes: &[u8], is_aifc: bool, quota: &CodecQuota) -> CodecResult<ParsedComm> {
    if bytes.len() < 18 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "AIFF COMM チャンク長が 18 バイト未満です",
        ));
    }
    let channels_i16 = read_i16_be_slice(bytes, 0)?;
    if channels_i16 <= 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidChannelCount));
    }
    let channels = channels_i16 as u16;
    quota.validate_channels(channels)?;

    let num_sample_frames = read_u32_be_slice(bytes, 2)?;
    let sample_size = read_i16_be_slice(bytes, 6)?;
    let sr_slice = bytes
        .get(8..18)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
    let sr_arr = <[u8; 10]>::try_from(sr_slice)
        .map_err(|_| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
    let sample_rate = decode_ieee80_sample_rate(&sr_arr, quota)?;

    let (aiff_encoding, compression_type) = if is_aifc {
        if bytes.len() < 23 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "AIFF-C COMM チャンク長が 23 バイト未満です",
            ));
        }
        let fcc_slice = bytes
            .get(18..22)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        let fcc = <[u8; 4]>::try_from(fcc_slice)
            .map_err(|_| CodecError::from_kind(CodecErrorKind::CorruptHeader))?;
        let pstr_len = bytes
            .get(22)
            .copied()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
            as usize;
        let pstr_end = 23usize
            .checked_add(pstr_len)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if bytes.len() < pstr_end {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "AIFF-C COMM の compressionName Pascal 文字列が切り詰められています",
            ));
        }
        (decode_aifc_encoding(fcc, sample_size)?, Some(fcc))
    } else {
        (decode_aiff_lpcm_encoding(sample_size)?, None)
    };

    let wave_enc = aiff_encoding.to_wave_encoding();
    let bits_per_sample = wave_enc.bits_per_sample();
    let (block_align, samples_per_block) = if aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
        let ba = (channels as u32)
            .checked_mul(IMA4_PACKET_BYTES_PER_CHANNEL as u32)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        (ba, IMA4_SAMPLES_PER_PACKET as u32)
    } else {
        let bps = wave_enc.fixed_bytes_per_sample().unwrap_or(1) as u32;
        let ba = (channels as u32)
            .checked_mul(bps)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        (ba, 1)
    };
    quota.validate_block_align(block_align)?;

    Ok(ParsedComm {
        channels,
        num_sample_frames,
        sample_rate,
        aiff_encoding,
        compression_type,
        bits_per_sample,
        block_align,
        samples_per_block,
    })
}

fn resolve_total_frames(
    comm: &ParsedComm,
    ssnd_audio_bytes: u64,
    has_ssnd: bool,
    quota: &CodecQuota,
) -> CodecResult<u64> {
    let comm_frames = comm.num_sample_frames as u64;
    if comm_frames == 0 && !has_ssnd {
        return Ok(0);
    }
    if !has_ssnd {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "AIFF SSND チャンクが見つかりません",
        ));
    }

    let block_align = comm.block_align as u64;
    if block_align == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidBlockAlign));
    }

    let total_frames = if comm.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
        if comm_frames == 0 && ssnd_audio_bytes == 0 {
            return Ok(0);
        }
        let packets = ssnd_audio_bytes / block_align;
        if packets == 0 {
            return Err(CodecError::new(
                CodecErrorKind::UnexpectedEof,
                "AIFF-C ima4 の SSND データが 1 パケット未満です",
            ));
        }
        let spb = IMA4_SAMPLES_PER_PACKET as u64;
        let max_packet_frames = packets
            .checked_mul(spb)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if comm_frames.div_ceil(spb) == packets && !(packets == 1 && comm_frames == 1) {
            comm_frames
        } else if comm_frames == packets {
            max_packet_frames
        } else if comm_frames <= max_packet_frames {
            comm_frames
        } else {
            return Err(CodecError::new(
                CodecErrorKind::UnexpectedEof,
                "AIFF-C ima4 の SSND データ長が不足しています",
            ));
        }
    } else {
        let need_bytes = comm_frames
            .checked_mul(block_align)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if ssnd_audio_bytes < need_bytes {
            return Err(CodecError::new(
                CodecErrorKind::UnexpectedEof,
                "AIFF SSND のサンプルデータが COMM.numSampleFrames に対して不足しています",
            ));
        }
        comm_frames
    };

    quota.validate_frames(total_frames)?;
    Ok(total_frames)
}

/// ストリーム先頭から AIFF / AIFF-C コンテナヘッダを解析します。
pub fn parse_aiff_container(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<ParsedAiffContainer> {
    let stream_len = reader.stream_len()?;
    if let Some(len) = stream_len {
        quota.validate_stream_bytes(len)?;
    }

    let root_tag = read_fourcc(reader)?;
    let form_size = read_u32_be(reader)?;
    let form_type = read_fourcc(reader)?;
    if &root_tag != b"FORM" {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidMagic));
    }
    if form_size < 4 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "AIFF FORM チャンクサイズが 4 バイト未満です",
        ));
    }
    let container = match &form_type {
        b"AIFF" => ContainerFormat::Aiff,
        b"AIFC" => ContainerFormat::Aifc,
        _ => return Err(CodecError::from_kind(CodecErrorKind::InvalidMagic)),
    };
    let is_aifc = container == ContainerFormat::Aifc;

    let mut fver_version: Option<u32> = None;
    let mut comm: Option<ParsedComm> = None;
    let mut ssnd_info: Option<(u64, u64, u32, u32)> = None;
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
        let ck_size = read_u32_be(reader)? as u64;
        let payload_pos = reader.position()?;

        if let Some(len) = stream_len {
            let avail = len.saturating_sub(payload_pos);
            if ck_size > avail {
                return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
            }
        }

        match &cid {
            b"FVER" => {
                if ck_size < 4 {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "AIFF-C FVER チャンク長が 4 バイト未満です",
                    ));
                }
                let bytes = read_chunk_payload(reader, ck_size, stream_len, quota)?;
                fver_version = Some(read_u32_be_slice(&bytes, 0)?);
            }
            b"COMM" => {
                if comm.is_some() {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "AIFF COMM チャンクが重複しています",
                    ));
                }
                let bytes = read_chunk_payload(reader, ck_size, stream_len, quota)?;
                comm = Some(parse_comm_chunk(&bytes, is_aifc, quota)?);
            }
            b"SSND" => {
                if ssnd_info.is_some() {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "AIFF SSND チャンクが重複しています",
                    ));
                }
                if ck_size < 8 {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "AIFF SSND チャンク長が 8 バイト未満です",
                    ));
                }
                let offset = read_u32_be(reader)?;
                let block_size = read_u32_be(reader)?;
                let body_bytes = ck_size.saturating_sub(8);
                let offset_u64 = offset as u64;
                if offset_u64 > body_bytes {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "AIFF SSND.offset がチャンク長を超過しています",
                    ));
                }
                quota.validate_metadata_bytes(offset_u64)?;
                let data_pos = payload_pos
                    .checked_add(8)
                    .and_then(|v| v.checked_add(offset_u64))
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                let audio_bytes = body_bytes.saturating_sub(offset_u64);
                ssnd_info = Some((data_pos, audio_bytes, offset, block_size));
                skip_bytes(reader, body_bytes)?;
            }
            _ => {
                skip_bytes(reader, ck_size)?;
            }
        }

        if (ck_size & 1) == 1 {
            let after = reader.position()?;
            if stream_len.is_none_or(|len| after < len) {
                skip_bytes(reader, 1)?;
            }
        }
    }

    let parsed_comm = comm.ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::CorruptHeader,
            "AIFF COMM チャンクが見つかりません",
        )
    })?;
    let (data_offset, ssnd_audio_bytes, ssnd_offset_field, ssnd_block_size, has_ssnd) =
        match ssnd_info {
            Some((pos, ab, off, blk)) => (pos, ab, off, blk, true),
            None => (0u64, 0u64, 0u32, 0u32, false),
        };

    let total_frames = resolve_total_frames(&parsed_comm, ssnd_audio_bytes, has_ssnd, quota)?;
    let wave_encoding = parsed_comm.aiff_encoding.to_wave_encoding();
    let effective_data_len = if parsed_comm.aiff_encoding == AiffSampleEncoding::Ima4Adpcm {
        ssnd_audio_bytes
    } else {
        total_frames.saturating_mul(parsed_comm.block_align as u64)
    };

    Ok(ParsedAiffContainer {
        info: AudioStreamInfo {
            container,
            encoding: wave_encoding,
            sample_rate: parsed_comm.sample_rate,
            channels: parsed_comm.channels,
            bits_per_sample: parsed_comm.bits_per_sample,
            valid_bits_per_sample: parsed_comm.bits_per_sample,
            channel_mask: AudioStreamInfo::default_channel_mask(parsed_comm.channels),
            block_align: parsed_comm.block_align,
            samples_per_block: parsed_comm.samples_per_block,
            total_frames: Some(total_frames),
            data_byte_len: effective_data_len,
            is_extensible: false,
        },
        aiff_encoding: parsed_comm.aiff_encoding,
        compression_type: parsed_comm.compression_type,
        data_offset,
        ssnd_offset_field,
        ssnd_block_size,
        fver_version,
    })
}
