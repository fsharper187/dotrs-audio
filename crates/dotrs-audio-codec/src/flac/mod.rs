//! IETF RFC 9639 標準準拠 FLAC 可逆ストリーミングデコーダ・エンコーダモジュールです。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::{CodecError, CodecErrorKind, CodecResult};
#[cfg(feature = "fs")]
use crate::io::{FileReader, FileWriter};
use crate::io::{SliceReader, VecWriter};
use crate::quota::CodecQuota;
use crate::traits::{AudioEncoder, decode_all_f32, decode_all_f64, decode_all_i16, decode_all_i32};
use crate::types::AudioStreamInfo;

pub use crc_md5::{FlacMd5, flac_crc8, flac_crc8_byte, flac_crc16, flac_crc16_byte};
pub use decoder::{FlacDecodeOptions, FlacDecoder, FlacFrameIndexEntry};
pub use encoder::FlacEncoder;
pub use frame::{FlacChannelAssignment, FlacFrameHeader};
pub use metadata::{
    FLAC_MAGIC, FLAC_SEEKPOINT_BYTES, FLAC_SEEKPOINT_PLACEHOLDER, FLAC_STREAMINFO_BYTES,
    FlacSeekPoint, FlacStreamInfo, FlacVorbisComments, ParsedFlacMetadata, parse_flac_metadata,
};
pub use options::{
    FLAC_DEFAULT_VENDOR_STRING, FLAC_MAX_CHANNELS, FLAC_MAX_METADATA_BLOCK_BYTES,
    FLAC_MAX_SAMPLE_RATE, FlacCompressionLevel, FlacEncodeOptions, FlacStereoMode,
};

pub mod bitreader;
pub mod bitwriter;
pub mod crc_md5;
pub mod decoder;
pub mod encoder;
pub mod frame;
pub mod frame_enc;
pub mod lpc;
pub mod metadata;
pub mod options;
pub mod rice;
pub mod subframe;
pub mod subframe_enc;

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

/// 指定オプションで宣言ビット深度の右詰め生 `i32` サンプル列を FLAC バイト列へ可逆符号化します。
pub fn encode_flac_i32(
    interleaved_raw: &[i32],
    options: &FlacEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = FlacEncoder::create(&mut writer, options)?;
        let _ = enc.encode_i32(interleaved_raw)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `f32` サンプル列を FLAC バイト列へ一括エンコードします。
pub fn encode_flac_bytes_f32(
    interleaved: &[f32],
    options: &FlacEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = FlacEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `i16` サンプル列を FLAC バイト列へ一括エンコードします。
pub fn encode_flac_bytes_i16(
    interleaved: &[i16],
    options: &FlacEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = FlacEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_i16(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで左詰めフルスケール `i32` サンプル列を FLAC バイト列へ一括エンコードします。
pub fn encode_flac_bytes_i32(
    interleaved: &[i32],
    options: &FlacEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = FlacEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_i32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `f64` サンプル列を FLAC バイト列へ一括エンコードします。
pub fn encode_flac_bytes_f64(
    interleaved: &[f64],
    options: &FlacEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = FlacEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_f64(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

#[cfg(feature = "fs")]
fn write_flac_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &FlacEncodeOptions,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = FlacEncoder::create(writer, options)?;
    let _ = enc.encode_frames_f32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_flac_i16_path(
    path: Path<'_>,
    interleaved: &[i16],
    options: &FlacEncodeOptions,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = FlacEncoder::create(writer, options)?;
    let _ = enc.encode_frames_i16(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_flac_i32_path(
    path: Path<'_>,
    interleaved_raw: &[i32],
    options: &FlacEncodeOptions,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = FlacEncoder::create(writer, options)?;
    let _ = enc.encode_i32(interleaved_raw)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_flac_f64_path(
    path: Path<'_>,
    interleaved: &[f64],
    options: &FlacEncodeOptions,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = FlacEncoder::create(writer, options)?;
    let _ = enc.encode_frames_f64(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

/// 指定オプションで `f32` サンプル列を FLAC ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_flac_file_f32(
    path: impl AsPath,
    interleaved: &[f32],
    options: &FlacEncodeOptions,
) -> CodecResult<()> {
    write_flac_f32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで `i16` サンプル列を FLAC ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_flac_file_i16(
    path: impl AsPath,
    interleaved: &[i16],
    options: &FlacEncodeOptions,
) -> CodecResult<()> {
    write_flac_i16_path(path.as_path(), interleaved, options)
}

/// 指定オプションで宣言ビット深度の右詰め生 `i32` サンプル列を FLAC ファイルへ可逆書き出しします。
#[cfg(feature = "fs")]
pub fn write_flac_file_i32(
    path: impl AsPath,
    interleaved_raw: &[i32],
    options: &FlacEncodeOptions,
) -> CodecResult<()> {
    write_flac_i32_path(path.as_path(), interleaved_raw, options)
}

/// 指定オプションで `f64` サンプル列を FLAC ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_flac_file_f64(
    path: impl AsPath,
    interleaved: &[f64],
    options: &FlacEncodeOptions,
) -> CodecResult<()> {
    write_flac_f64_path(path.as_path(), interleaved, options)
}
