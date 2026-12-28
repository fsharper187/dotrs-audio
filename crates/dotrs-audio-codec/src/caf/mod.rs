//! Apple Core Audio Format（`.caf`）コンテナモジュールです。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::{CodecError, CodecErrorKind, CodecResult};
#[cfg(feature = "fs")]
use crate::io::{FileReader, FileWriter};
use crate::io::{SliceReader, VecWriter};
use crate::quota::CodecQuota;
use crate::traits::{AudioDecoder, AudioEncoder, decode_all_f32, decode_all_i16, decode_all_i32};
use crate::types::AudioStreamInfo;

pub use chunks::{
    CAF_DESC_CHUNK_BYTES, CAF_LPCM_FLAG_IS_FLOAT, CAF_LPCM_FLAG_IS_LITTLE_ENDIAN, CAF_MAGIC,
    CAF_PAKT_HEADER_BYTES, CAF_VARINT_MAX_BYTES, CAF_VERSION, CafAudioDescription, CafPacketTable,
    ParsedCafContainer, encode_caf_varint_u64, parse_caf_container, parse_caf_pakt,
    read_caf_varint_u64,
};
pub use decoder::CafDecoder;
pub use encoder::CafEncoder;
pub use encoder_core::{CafEncodeOptions, CafOutputEncoding};

pub mod chunks;
pub mod decoder;
pub mod decoder_core;
pub mod encoder;
pub mod encoder_core;

const RAW_CHUNK_SAMPLES: usize = 1_024;

/// CAF バイト列を全フレーム `f32` へ一括復号します。
pub fn decode_caf_bytes_f32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = CafDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

/// CAF バイト列を全フレーム `i16` へ一括復号します。
pub fn decode_caf_bytes_i16(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    let mut dec = CafDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i16(&mut dec, quota)?;
    Ok((info, samples))
}

/// CAF バイト列を全フレーム左詰め `i32` へ一括復号します。
pub fn decode_caf_bytes_i32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = CafDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i32(&mut dec, quota)?;
    Ok((info, samples))
}

/// CAF バイト列を ALAC 右詰め生 `i32`（LPCM 時は左詰め `i32`）へ一括可逆復号します。
pub fn decode_caf_i32(data: &[u8], quota: &CodecQuota) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = CafDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let ch = info.channels as usize;
    let batch_frames = (RAW_CHUNK_SAMPLES / ch).max(1);
    let mut scratch = alloc::vec![0i32; batch_frames.saturating_mul(ch)];
    let mut out = Vec::new();
    let mut total_frames = 0u64;
    loop {
        let n = dec.decode_i32(&mut scratch)?;
        if n == 0 {
            break;
        }
        let samples = n.saturating_mul(ch);
        total_frames = total_frames
            .checked_add(n as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_frames(total_frames)?;
        let next_bytes = out
            .len()
            .checked_add(samples)
            .and_then(|v| v.checked_mul(4))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_decode_alloc_bytes(next_bytes)?;
        if let Some(valid) = scratch.get(..samples) {
            out.extend_from_slice(valid);
        }
    }
    Ok((info, out))
}

/// 指定オプションで `f32` サンプル列を CAF バイト列へ一括エンコードします。
pub fn encode_caf_bytes_f32(
    interleaved: &[f32],
    options: &CafEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = CafEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `i16` サンプル列を CAF バイト列へ一括エンコードします。
pub fn encode_caf_bytes_i16(
    interleaved: &[i16],
    options: &CafEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = CafEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_i16(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで右詰め生 `i32` サンプル列を CAF バイト列へ一括可逆エンコードします。
pub fn encode_caf_i32(interleaved_raw: &[i32], options: &CafEncodeOptions) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = CafEncoder::create(&mut writer, options)?;
        let _ = enc.encode_i32(interleaved_raw)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

#[cfg(feature = "fs")]
fn decode_caf_file_f32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = CafDecoder::open(FileReader::open(path)?, quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_caf_file_i32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = CafDecoder::open(FileReader::open(path)?, quota)?;
    let info = *dec.stream_info();
    let ch = info.channels as usize;
    let batch_frames = (RAW_CHUNK_SAMPLES / ch).max(1);
    let mut scratch = alloc::vec![0i32; batch_frames.saturating_mul(ch)];
    let mut out = Vec::new();
    let mut total_frames = 0u64;
    loop {
        let n = dec.decode_i32(&mut scratch)?;
        if n == 0 {
            break;
        }
        let samples = n.saturating_mul(ch);
        total_frames = total_frames
            .checked_add(n as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_frames(total_frames)?;
        let next_bytes = out
            .len()
            .checked_add(samples)
            .and_then(|v| v.checked_mul(4))
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_decode_alloc_bytes(next_bytes)?;
        if let Some(valid) = scratch.get(..samples) {
            out.extend_from_slice(valid);
        }
    }
    Ok((info, out))
}

#[cfg(feature = "fs")]
fn write_caf_file_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &CafEncodeOptions,
) -> CodecResult<()> {
    let mut enc = CafEncoder::create(FileWriter::create(path)?, options)?;
    let _ = enc.encode_frames_f32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_caf_file_i32_path(
    path: Path<'_>,
    interleaved_raw: &[i32],
    options: &CafEncodeOptions,
) -> CodecResult<()> {
    let mut enc = CafEncoder::create(FileWriter::create(path)?, options)?;
    let _ = enc.encode_i32(interleaved_raw)?;
    let _ = enc.finalize()?;
    Ok(())
}

/// CAF ファイルを全フレーム `f32` へ一括復号します。
#[cfg(feature = "fs")]
pub fn decode_caf_file_f32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    decode_caf_file_f32_path(path.as_path(), quota)
}

/// CAF ファイルを ALAC 右詰め生 `i32` へ一括可逆復号します。
#[cfg(feature = "fs")]
pub fn decode_caf_file_i32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    decode_caf_file_i32_path(path.as_path(), quota)
}

/// 指定オプションで `f32` サンプル列を CAF ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_caf_file_f32(
    path: impl AsPath,
    interleaved: &[f32],
    options: &CafEncodeOptions,
) -> CodecResult<()> {
    write_caf_file_f32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで右詰め生 `i32` サンプル列を CAF ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_caf_file_i32(
    path: impl AsPath,
    interleaved_raw: &[i32],
    options: &CafEncodeOptions,
) -> CodecResult<()> {
    write_caf_file_i32_path(path.as_path(), interleaved_raw, options)
}
