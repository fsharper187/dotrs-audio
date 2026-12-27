//! IETF RFC 9639 標準準拠 FLAC 可逆ストリーミングデコーダモジュールです。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::{CodecError, CodecErrorKind, CodecResult};
#[cfg(feature = "fs")]
use crate::io::FileReader;
use crate::io::SliceReader;
use crate::quota::CodecQuota;
use crate::traits::{decode_all_f32, decode_all_f64, decode_all_i16, decode_all_i32};
use crate::types::AudioStreamInfo;

pub use crc_md5::{FlacMd5, flac_crc8, flac_crc8_byte, flac_crc16, flac_crc16_byte};
pub use decoder::{FlacDecodeOptions, FlacDecoder, FlacFrameIndexEntry};
pub use frame::{FlacChannelAssignment, FlacFrameHeader};
pub use metadata::{
    FLAC_MAGIC, FLAC_SEEKPOINT_BYTES, FLAC_SEEKPOINT_PLACEHOLDER, FLAC_STREAMINFO_BYTES,
    FlacSeekPoint, FlacStreamInfo, FlacVorbisComments, ParsedFlacMetadata, parse_flac_metadata,
};

pub mod bitreader;
pub mod crc_md5;
pub mod decoder;
pub mod frame;
pub mod metadata;
pub mod subframe;

const RAW_DECODE_CHUNK_SAMPLES: usize = 1_024;

/// FLAC バイト列をオプション指定付きで生の符号付き真値 `i32` へ一括可逆復号します。
pub fn decode_flac_i32_with_options(
    data: &[u8],
    options: &FlacDecodeOptions,
) -> CodecResult<(FlacStreamInfo, Vec<i32>)> {
    let mut dec = FlacDecoder::open_seekable(SliceReader::new(data), options)?;
    let info = *dec.flac_stream_info();
    let ch = info.channels as usize;
    let batch_frames = RAW_DECODE_CHUNK_SAMPLES / ch;
    if batch_frames == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
    }
    let batch_samples = batch_frames.saturating_mul(ch);
    let mut out: Vec<i32> = Vec::new();
    let mut scratch = [0i32; RAW_DECODE_CHUNK_SAMPLES];
    let mut total_frames = 0u64;
    let quota = options.quota();

    loop {
        let Some(slice) = scratch.get_mut(..batch_samples) else {
            return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
        };
        let n = dec.decode_i32(slice)?;
        if n == 0 {
            break;
        }
        let got_samples = n.saturating_mul(ch);
        let next_frames = total_frames
            .checked_add(n as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_frames(next_frames)?;
        let next_bytes = out
            .len()
            .checked_add(got_samples)
            .and_then(|s| s.checked_mul(4))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_decode_alloc_bytes(next_bytes)?;
        if let Some(valid) = slice.get(..got_samples) {
            out.extend_from_slice(valid);
        }
        total_frames = next_frames;
    }

    Ok((info, out))
}

/// FLAC バイト列を既定オプション（MD5 検証有効）で生の符号付き真値 `i32` へ一括可逆復号します。
pub fn decode_flac_i32(data: &[u8], quota: &CodecQuota) -> CodecResult<(FlacStreamInfo, Vec<i32>)> {
    let options = FlacDecodeOptions::new().with_quota(*quota);
    decode_flac_i32_with_options(data, &options)
}

/// FLAC バイト列を全フレーム `f32` へ一括復号します。
pub fn decode_flac_bytes_f32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let options = FlacDecodeOptions::new().with_quota(*quota);
    let mut dec = FlacDecoder::open_seekable(SliceReader::new(data), &options)?;
    let info = dec.stream_info_copy();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

/// FLAC バイト列を全フレーム `i16` へ一括復号します。
pub fn decode_flac_bytes_i16(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    let options = FlacDecodeOptions::new().with_quota(*quota);
    let mut dec = FlacDecoder::open_seekable(SliceReader::new(data), &options)?;
    let info = dec.stream_info_copy();
    let samples = decode_all_i16(&mut dec, quota)?;
    Ok((info, samples))
}

/// FLAC バイト列を全フレーム左詰めフルスケール `i32` へ一括復号します。
pub fn decode_flac_bytes_i32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let options = FlacDecodeOptions::new().with_quota(*quota);
    let mut dec = FlacDecoder::open_seekable(SliceReader::new(data), &options)?;
    let info = dec.stream_info_copy();
    let samples = decode_all_i32(&mut dec, quota)?;
    Ok((info, samples))
}

/// FLAC バイト列を全フレーム `f64` へ一括復号します。
pub fn decode_flac_bytes_f64(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f64>)> {
    let options = FlacDecodeOptions::new().with_quota(*quota);
    let mut dec = FlacDecoder::open_seekable(SliceReader::new(data), &options)?;
    let info = dec.stream_info_copy();
    let samples = decode_all_f64(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_flac_file_f32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let options = FlacDecodeOptions::new().with_quota(*quota);
    let mut dec = FlacDecoder::open_seekable(FileReader::open(path)?, &options)?;
    let info = dec.stream_info_copy();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_flac_file_i16_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    let options = FlacDecodeOptions::new().with_quota(*quota);
    let mut dec = FlacDecoder::open_seekable(FileReader::open(path)?, &options)?;
    let info = dec.stream_info_copy();
    let samples = decode_all_i16(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_flac_file_i32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(FlacStreamInfo, Vec<i32>)> {
    let options = FlacDecodeOptions::new().with_quota(*quota);
    let mut dec = FlacDecoder::open_seekable(FileReader::open(path)?, &options)?;
    let info = *dec.flac_stream_info();
    let ch = info.channels as usize;
    let batch_frames = RAW_DECODE_CHUNK_SAMPLES / ch;
    if batch_frames == 0 {
        return Err(CodecError::from_kind(CodecErrorKind::QuotaExceeded));
    }
    let batch_samples = batch_frames.saturating_mul(ch);
    let mut out: Vec<i32> = Vec::new();
    let mut scratch = [0i32; RAW_DECODE_CHUNK_SAMPLES];
    let mut total_frames = 0u64;
    loop {
        let Some(slice) = scratch.get_mut(..batch_samples) else {
            return Err(CodecError::from_kind(CodecErrorKind::ArithmeticOverflow));
        };
        let n = dec.decode_i32(slice)?;
        if n == 0 {
            break;
        }
        let got_samples = n.saturating_mul(ch);
        let next_frames = total_frames
            .checked_add(n as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_frames(next_frames)?;
        let next_bytes = out
            .len()
            .checked_add(got_samples)
            .and_then(|s| s.checked_mul(4))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_decode_alloc_bytes(next_bytes)?;
        if let Some(valid) = slice.get(..got_samples) {
            out.extend_from_slice(valid);
        }
        total_frames = next_frames;
    }
    Ok((info, out))
}

/// FLAC ファイルを全フレーム `f32` へ一括復号します。
#[cfg(feature = "fs")]
pub fn decode_flac_file_f32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    decode_flac_file_f32_path(path.as_path(), quota)
}

/// FLAC ファイルを全フレーム `i16` へ一括復号します。
#[cfg(feature = "fs")]
pub fn decode_flac_file_i16(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    decode_flac_file_i16_path(path.as_path(), quota)
}

/// FLAC ファイルを生の符号付き真値 `i32` へ一括可逆復号します。
#[cfg(feature = "fs")]
pub fn decode_flac_file_i32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(FlacStreamInfo, Vec<i32>)> {
    decode_flac_file_i32_path(path.as_path(), quota)
}
