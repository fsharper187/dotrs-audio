use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecReadSeek, read_u32_be};
use crate::quota::CodecQuota;
use crate::types::{AuSampleEncoding, AudioStreamInfo, ContainerFormat};

/// Sun Microsystems / NeXT `.au` / `.snd` のマジック値（`b".snd"`）。
pub const AU_MAGIC: u32 = 0x2E73_6E64;

/// AU ヘッダの最小バイト長。
pub const AU_HEADER_MIN_BYTES: u32 = 24;

/// データサイズ未定（ストリーム終端まで継続）を表す AU 仕様定数。
pub const AU_UNKNOWN_SIZE: u32 = 0xFFFF_FFFF;

/// 解析済み AU / SND ヘッダ情報です。
pub struct ParsedAuHeader {
    pub info: AudioStreamInfo,
    pub au_encoding: AuSampleEncoding,
    pub data_offset: u64,
    pub raw_data_size: u32,
    pub annotation: Vec<u8>,
}

/// ストリーム先頭から `.au` / `.snd` 24 バイト BE ヘッダおよびアノテーションを解析します。
pub fn parse_au_header(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<ParsedAuHeader> {
    let stream_len = reader.stream_len()?;
    if let Some(len) = stream_len {
        quota.validate_stream_bytes(len)?;
    }

    let magic = read_u32_be(reader)?;
    if magic != AU_MAGIC {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidMagic));
    }

    let data_offset_u32 = read_u32_be(reader)?;
    let raw_data_size = read_u32_be(reader)?;
    let encoding_code = read_u32_be(reader)?;
    let sample_rate = read_u32_be(reader)?;
    let channels_u32 = read_u32_be(reader)?;

    if data_offset_u32 < AU_HEADER_MIN_BYTES {
        return Err(CodecError::new(
            CodecErrorKind::CorruptHeader,
            "AU ヘッダの data_offset が 24 バイト未満です",
        ));
    }
    let data_offset = data_offset_u32 as u64;
    let annot_len = data_offset.saturating_sub(AU_HEADER_MIN_BYTES as u64);
    quota.validate_metadata_bytes(annot_len)?;

    let au_encoding = AuSampleEncoding::from_code(encoding_code).ok_or_else(|| {
        CodecError::new(
            CodecErrorKind::UnsupportedEncoding,
            "未対応の AU サンプル符号化コードです",
        )
    })?;
    quota.validate_sample_rate(sample_rate)?;
    if channels_u32 == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::InvalidChannelCount));
    }
    let channels = u16::try_from(channels_u32).map_err(|_| {
        CodecError::new(
            CodecErrorKind::QuotaExceeded,
            "AU チャンネル数が u16 上限を超過しました",
        )
    })?;
    quota.validate_channels(channels)?;

    let block_align = (channels as u32)
        .checked_mul(au_encoding.bytes_per_sample())
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    quota.validate_block_align(block_align)?;

    if let Some(len) = stream_len
        && data_offset > len
    {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    }

    let mut annotation = Vec::new();
    if annot_len > 0 {
        let annot_usize = usize::try_from(annot_len)
            .map_err(|_| CodecError::from_kind(CodecErrorKind::QuotaExceeded))?;
        let mut raw_annot = vec![0u8; annot_usize];
        reader.read_exact_bytes(&mut raw_annot)?;
        while raw_annot.last() == Some(&0) {
            let _ = raw_annot.pop();
        }
        annotation = raw_annot;
    }

    let block_align_u64 = block_align as u64;
    let (total_frames, data_byte_len) = if raw_data_size == AU_UNKNOWN_SIZE {
        if let Some(len) = stream_len {
            let avail = len.saturating_sub(data_offset);
            let frames = avail / block_align_u64;
            quota.validate_frames(frames)?;
            (Some(frames), avail)
        } else {
            (None, 0)
        }
    } else {
        let declared = raw_data_size as u64;
        if let Some(len) = stream_len {
            let avail = len.saturating_sub(data_offset);
            if declared > avail {
                return Err(CodecError::new(
                    CodecErrorKind::UnexpectedEof,
                    "AU のデータ長がストリーム実サイズを超過しています",
                ));
            }
        }
        let frames = declared / block_align_u64;
        quota.validate_frames(frames)?;
        (Some(frames), declared)
    };

    let info = AudioStreamInfo {
        container: ContainerFormat::Au,
        encoding: au_encoding.to_wave_encoding(),
        sample_rate,
        channels,
        bits_per_sample: au_encoding.bits_per_sample(),
        valid_bits_per_sample: au_encoding.bits_per_sample(),
        channel_mask: AudioStreamInfo::default_channel_mask(channels),
        block_align,
        samples_per_block: 1,
        total_frames,
        data_byte_len,
        is_extensible: false,
    };

    Ok(ParsedAuHeader {
        info,
        au_encoding,
        data_offset,
        raw_data_size,
        annotation,
    })
}
