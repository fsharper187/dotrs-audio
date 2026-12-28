//! WavPack（`.wv` 可逆／ハイブリッド非可逆 ＋ `.wvc` 補正ストリーム）モジュールです。

use alloc::vec;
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

pub use decoder::{WavPackCorrectionDecoder, WavPackDecoder};
pub use encoder::{WavPackEncoder, WavPackHybridPairEncoder};
pub use encoder_core::{
    WavPackCompressionLevel, WavPackEncodeMode, WavPackEncodeOptions, WavPackSampleFormat,
};
pub use header::{
    WAVPACK_HEADER_BYTES, WAVPACK_MAGIC, WAVPACK_STANDARD_SAMPLE_RATES,
    WAVPACK_TOTAL_SAMPLES_UNKNOWN, WAVPACK_VERSION_ENCODE, WAVPACK_VERSION_MAX,
    WAVPACK_VERSION_MIN, WavPackBlockHeader, wavpack_crc_init, wavpack_crc_update,
};

pub mod block_decode;
pub mod decoder;
pub mod decoder_core;
pub mod decorr;
pub mod encode_options;
pub mod encoder;
pub mod encoder_core;
pub mod entropy;
pub mod extended;
pub mod header;
pub mod subblocks;
pub mod tables;

const RAW_CHUNK_SAMPLES: usize = 1_024;

/// WavPack バイト列を全フレーム `f32` へ一括復号します。
pub fn decode_wavpack_bytes_f32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = WavPackDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

/// WavPack バイト列を全フレーム `i16` へ一括復号します。
pub fn decode_wavpack_bytes_i16(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    let mut dec = WavPackDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i16(&mut dec, quota)?;
    Ok((info, samples))
}

/// WavPack バイト列を全フレーム左詰め `i32` へ一括復号します。
pub fn decode_wavpack_bytes_i32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = WavPackDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i32(&mut dec, quota)?;
    Ok((info, samples))
}

/// WavPack バイト列を宣言ビット幅の右詰め生 `i32` へ一括復号します。
pub fn decode_wavpack_i32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = WavPackDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let ch = info.channels as usize;
    let batch_frames = (RAW_CHUNK_SAMPLES / ch).max(1);
    let mut scratch = vec![0i32; batch_frames.saturating_mul(ch)];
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

/// WavPack Float32 バイト列を生の有限 `f32` ビット（`-0.0` 等保持）へ一括復号します。
pub fn decode_wavpack_raw_f32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = WavPackDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let ch = info.channels as usize;
    let batch_frames = (RAW_CHUNK_SAMPLES / ch).max(1);
    let mut scratch = vec![0.0f32; batch_frames.saturating_mul(ch)];
    let mut out = Vec::new();
    let mut total_frames = 0u64;
    loop {
        let n = dec.decode_raw_f32(&mut scratch)?;
        if n == 0 {
            break;
        }
        let samples = n.saturating_mul(ch);
        total_frames = total_frames
            .checked_add(n as u64)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        quota.validate_frames(total_frames)?;
        if let Some(valid) = scratch.get(..samples) {
            out.extend_from_slice(valid);
        }
    }
    Ok((info, out))
}

/// `.wv` ＋ `.wvc` ペアを完全可逆 `f32` へ一括復号します。
pub fn decode_wavpack_with_correction_f32(
    wv_data: &[u8],
    wvc_data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = WavPackCorrectionDecoder::open(
        SliceReader::new(wv_data),
        SliceReader::new(wvc_data),
        quota,
    )?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

/// `.wv` ＋ `.wvc` ペアを宣言ビット幅の右詰め生 `i32` へ完全可逆一括復号します。
pub fn decode_wavpack_with_correction_i32(
    wv_data: &[u8],
    wvc_data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = WavPackCorrectionDecoder::open(
        SliceReader::new(wv_data),
        SliceReader::new(wvc_data),
        quota,
    )?;
    let info = *dec.stream_info();
    let ch = info.channels as usize;
    let batch_frames = (RAW_CHUNK_SAMPLES / ch).max(1);
    let mut scratch = vec![0i32; batch_frames.saturating_mul(ch)];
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
        if let Some(valid) = scratch.get(..samples) {
            out.extend_from_slice(valid);
        }
    }
    Ok((info, out))
}

/// `f32` PCM を WavPack バイト列へ一括エンコードします。
pub fn encode_wavpack_bytes_f32(
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = WavPackEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 生の有限 `f32` PCM を WavPack Float32 バイト列へ一括完全可逆エンコードします。
pub fn encode_wavpack_raw_f32(
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = WavPackEncoder::create(&mut writer, options)?;
        let _ = enc.encode_raw_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// `i16` PCM を WavPack バイト列へ一括エンコードします。
pub fn encode_wavpack_bytes_i16(
    interleaved: &[i16],
    options: &WavPackEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = WavPackEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_i16(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 左詰め `i32` PCM を WavPack バイト列へ一括エンコードします。
pub fn encode_wavpack_bytes_i32(
    interleaved: &[i32],
    options: &WavPackEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = WavPackEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_i32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 宣言ビット幅の右詰め生 `i32` PCM を WavPack バイト列へ一括完全可逆エンコードします。
pub fn encode_wavpack_i32(
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = WavPackEncoder::create(&mut writer, options)?;
        let _ = enc.encode_i32(interleaved_raw)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 右詰め生 `i32` PCM をハイブリッド `.wv` ＋ `.wvc` ペアへ同時エンコードします。
pub fn encode_wavpack_hybrid_pair_i32(
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> CodecResult<(Vec<u8>, Vec<u8>)> {
    let mut wv_w = VecWriter::new(options.quota().max_memory_encode_bytes());
    let mut wvc_w = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = WavPackHybridPairEncoder::create(&mut wv_w, &mut wvc_w, options)?;
        let _ = enc.encode_i32(interleaved_raw)?;
        let _ = enc.finalize()?;
    }
    Ok((wv_w.into_vec(), wvc_w.into_vec()))
}

/// `f32` PCM をハイブリッド `.wv` ＋ `.wvc` ペアへ同時エンコードします。
pub fn encode_wavpack_hybrid_pair_f32(
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> CodecResult<(Vec<u8>, Vec<u8>)> {
    let mut wv_w = VecWriter::new(options.quota().max_memory_encode_bytes());
    let mut wvc_w = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = WavPackHybridPairEncoder::create(&mut wv_w, &mut wvc_w, options)?;
        let _ = enc.encode_frames_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok((wv_w.into_vec(), wvc_w.into_vec()))
}

#[cfg(feature = "fs")]
fn decode_wavpack_file_f32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = WavPackDecoder::open(FileReader::open(path)?, quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_wavpack_file_i32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = WavPackDecoder::open(FileReader::open(path)?, quota)?;
    let info = *dec.stream_info();
    let ch = info.channels as usize;
    let batch_frames = (RAW_CHUNK_SAMPLES / ch).max(1);
    let mut scratch = vec![0i32; batch_frames.saturating_mul(ch)];
    let mut out = Vec::new();
    loop {
        let n = dec.decode_i32(&mut scratch)?;
        if n == 0 {
            break;
        }
        if let Some(valid) = scratch.get(..n.saturating_mul(ch)) {
            out.extend_from_slice(valid);
        }
    }
    Ok((info, out))
}

#[cfg(feature = "fs")]
fn decode_wavpack_files_corr_f32_path(
    wv_path: Path<'_>,
    wvc_path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = WavPackCorrectionDecoder::open(
        FileReader::open(wv_path)?,
        FileReader::open(wvc_path)?,
        quota,
    )?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_wavpack_files_corr_i32_path(
    wv_path: Path<'_>,
    wvc_path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = WavPackCorrectionDecoder::open(
        FileReader::open(wv_path)?,
        FileReader::open(wvc_path)?,
        quota,
    )?;
    let info = *dec.stream_info();
    let ch = info.channels as usize;
    let batch_frames = (RAW_CHUNK_SAMPLES / ch).max(1);
    let mut scratch = vec![0i32; batch_frames.saturating_mul(ch)];
    let mut out = Vec::new();
    loop {
        let n = dec.decode_i32(&mut scratch)?;
        if n == 0 {
            break;
        }
        if let Some(valid) = scratch.get(..n.saturating_mul(ch)) {
            out.extend_from_slice(valid);
        }
    }
    Ok((info, out))
}

#[cfg(feature = "fs")]
fn write_wavpack_file_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> CodecResult<()> {
    let mut enc = WavPackEncoder::create(FileWriter::create(path)?, options)?;
    let _ = enc.encode_frames_f32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_wavpack_file_i32_path(
    path: Path<'_>,
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> CodecResult<()> {
    let mut enc = WavPackEncoder::create(FileWriter::create(path)?, options)?;
    let _ = enc.encode_i32(interleaved_raw)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_wavpack_hybrid_files_f32_path(
    wv_path: Path<'_>,
    wvc_path: Path<'_>,
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> CodecResult<()> {
    let mut enc = WavPackHybridPairEncoder::create(
        FileWriter::create(wv_path)?,
        FileWriter::create(wvc_path)?,
        options,
    )?;
    let _ = enc.encode_frames_f32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_wavpack_hybrid_files_i32_path(
    wv_path: Path<'_>,
    wvc_path: Path<'_>,
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> CodecResult<()> {
    let mut enc = WavPackHybridPairEncoder::create(
        FileWriter::create(wv_path)?,
        FileWriter::create(wvc_path)?,
        options,
    )?;
    let _ = enc.encode_i32(interleaved_raw)?;
    let _ = enc.finalize()?;
    Ok(())
}

/// `.wv` ファイルを全フレーム `f32` へ一括復号します。
#[cfg(feature = "fs")]
pub fn decode_wavpack_file_f32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    decode_wavpack_file_f32_path(path.as_path(), quota)
}

/// `.wv` ファイルを宣言ビット幅の右詰め生 `i32` へ一括復号します。
#[cfg(feature = "fs")]
pub fn decode_wavpack_file_i32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    decode_wavpack_file_i32_path(path.as_path(), quota)
}

/// `.wv` ＋ `.wvc` ファイルペアを `f32` へ完全可逆一括復号します。
#[cfg(feature = "fs")]
pub fn decode_wavpack_files_with_correction_f32(
    wv_path: impl AsPath,
    wvc_path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    decode_wavpack_files_corr_f32_path(wv_path.as_path(), wvc_path.as_path(), quota)
}

/// `.wv` ＋ `.wvc` ファイルペアを右詰め生 `i32` へ完全可逆一括復号します。
#[cfg(feature = "fs")]
pub fn decode_wavpack_files_with_correction_i32(
    wv_path: impl AsPath,
    wvc_path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    decode_wavpack_files_corr_i32_path(wv_path.as_path(), wvc_path.as_path(), quota)
}

/// `f32` PCM を `.wv` ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wavpack_file_f32(
    path: impl AsPath,
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> CodecResult<()> {
    write_wavpack_file_f32_path(path.as_path(), interleaved, options)
}

/// 右詰め生 `i32` PCM を `.wv` ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wavpack_file_i32(
    path: impl AsPath,
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> CodecResult<()> {
    write_wavpack_file_i32_path(path.as_path(), interleaved_raw, options)
}

/// `f32` PCM をハイブリッド `.wv` ＋ `.wvc` ファイルペアへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wavpack_hybrid_files_f32(
    wv_path: impl AsPath,
    wvc_path: impl AsPath,
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> CodecResult<()> {
    write_wavpack_hybrid_files_f32_path(wv_path.as_path(), wvc_path.as_path(), interleaved, options)
}

/// 右詰め生 `i32` PCM をハイブリッド `.wv` ＋ `.wvc` ファイルペアへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wavpack_hybrid_files_i32(
    wv_path: impl AsPath,
    wvc_path: impl AsPath,
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> CodecResult<()> {
    write_wavpack_hybrid_files_i32_path(
        wv_path.as_path(),
        wvc_path.as_path(),
        interleaved_raw,
        options,
    )
}
