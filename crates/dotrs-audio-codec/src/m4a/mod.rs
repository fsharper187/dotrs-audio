//! ISO BMFF / M4A（`.m4a`）音声トラック抽出・ALAC エンコードモジュールです。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::io::{CodecReadSeek, SliceReader, VecWriter};
#[cfg(feature = "fs")]
use crate::io::{FileReader, FileWriter};
use crate::quota::CodecQuota;
use crate::traits::{AudioDecoder, AudioEncoder, decode_all_f32, decode_all_i16, decode_all_i32};
use crate::types::AudioStreamInfo;

pub use boxes::{
    BmffBoxHeader, ElstEntry, M4A_MAX_BOX_DEPTH, M4aTrackInfo, ParsedAudioTrack, StscEntry,
    SttsEntry, parse_moov_audio_tracks, read_box_header,
};
pub use decoder::M4aDecoder;
pub use decoder_core::probe_m4a_tracks_core;
pub use encoder::M4aEncoder;
pub use encoder_core::M4aEncodeOptions;

pub mod boxes;
pub mod decoder;
pub mod decoder_core;
pub mod encoder;
pub mod encoder_core;

const RAW_CHUNK_SAMPLES: usize = 1_024;

/// シーク可能 ISO BMFF ストリーム内の全音声トラック（`soun`）を列挙します。
pub fn probe_m4a_tracks(
    reader: &mut dyn CodecReadSeek,
    quota: &CodecQuota,
) -> CodecResult<Vec<M4aTrackInfo>> {
    probe_m4a_tracks_core(reader, quota)
}

/// ISO BMFF バイト列内の全音声トラック（`soun`）を列挙します。
pub fn probe_m4a_tracks_from_bytes(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<Vec<M4aTrackInfo>> {
    let mut reader = SliceReader::new(data);
    probe_m4a_tracks_core(&mut reader, quota)
}

/// M4A バイト列を全フレーム `f32` へ一括復号します。
pub fn decode_m4a_bytes_f32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = M4aDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

/// M4A バイト列を全フレーム `i16` へ一括復号します。
pub fn decode_m4a_bytes_i16(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    let mut dec = M4aDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i16(&mut dec, quota)?;
    Ok((info, samples))
}

/// M4A バイト列を全フレーム左詰め `i32` へ一括復号します。
pub fn decode_m4a_bytes_i32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = M4aDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i32(&mut dec, quota)?;
    Ok((info, samples))
}

/// M4A バイト列を ALAC 右詰め生 `i32` へ一括可逆復号します。
pub fn decode_m4a_i32(data: &[u8], quota: &CodecQuota) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = M4aDecoder::open(SliceReader::new(data), quota)?;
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

/// 指定オプションで `f32` サンプル列を M4A バイト列へ一括エンコードします。
pub fn encode_m4a_bytes_f32(
    interleaved: &[f32],
    options: &M4aEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = M4aEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `i16` サンプル列を M4A バイト列へ一括エンコードします。
pub fn encode_m4a_bytes_i16(
    interleaved: &[i16],
    options: &M4aEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = M4aEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_i16(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで右詰め生 `i32` サンプル列を M4A バイト列へ一括可逆エンコードします。
pub fn encode_m4a_i32(interleaved_raw: &[i32], options: &M4aEncodeOptions) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = M4aEncoder::create(&mut writer, options)?;
        let _ = enc.encode_i32(interleaved_raw)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

#[cfg(feature = "fs")]
fn probe_m4a_tracks_file_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<Vec<M4aTrackInfo>> {
    let mut reader = FileReader::open(path)?;
    probe_m4a_tracks_core(&mut reader, quota)
}

#[cfg(feature = "fs")]
fn decode_m4a_file_f32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = M4aDecoder::open(FileReader::open(path)?, quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_m4a_file_i32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = M4aDecoder::open(FileReader::open(path)?, quota)?;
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
fn write_m4a_file_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &M4aEncodeOptions,
) -> CodecResult<()> {
    let mut enc = M4aEncoder::create(FileWriter::create(path)?, options)?;
    let _ = enc.encode_frames_f32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_m4a_file_i32_path(
    path: Path<'_>,
    interleaved_raw: &[i32],
    options: &M4aEncodeOptions,
) -> CodecResult<()> {
    let mut enc = M4aEncoder::create(FileWriter::create(path)?, options)?;
    let _ = enc.encode_i32(interleaved_raw)?;
    let _ = enc.finalize()?;
    Ok(())
}

/// ISO BMFF ファイル内の全音声トラック（`soun`）を列挙します。
#[cfg(feature = "fs")]
pub fn probe_m4a_tracks_from_file(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<Vec<M4aTrackInfo>> {
    probe_m4a_tracks_file_path(path.as_path(), quota)
}

/// M4A ファイルを全フレーム `f32` へ一括復号します。
#[cfg(feature = "fs")]
pub fn decode_m4a_file_f32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    decode_m4a_file_f32_path(path.as_path(), quota)
}

/// M4A ファイルを ALAC 右詰め生 `i32` へ一括可逆復号します。
#[cfg(feature = "fs")]
pub fn decode_m4a_file_i32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    decode_m4a_file_i32_path(path.as_path(), quota)
}

/// 指定オプションで `f32` サンプル列を M4A ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_m4a_file_f32(
    path: impl AsPath,
    interleaved: &[f32],
    options: &M4aEncodeOptions,
) -> CodecResult<()> {
    write_m4a_file_f32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで右詰め生 `i32` サンプル列を M4A ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_m4a_file_i32(
    path: impl AsPath,
    interleaved_raw: &[i32],
    options: &M4aEncodeOptions,
) -> CodecResult<()> {
    write_m4a_file_i32_path(path.as_path(), interleaved_raw, options)
}
