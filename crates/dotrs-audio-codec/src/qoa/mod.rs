use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::CodecResult;
#[cfg(feature = "fs")]
use crate::io::FileWriter;
use crate::io::{SliceReader, VecWriter};
use crate::quota::CodecQuota;
use crate::traits::{
    AudioDecoder, AudioEncoder, decode_all_f32, decode_all_f64, decode_all_i16, decode_all_i32,
};
use crate::types::AudioStreamInfo;

pub use decoder::QoaDecoder;
pub use encoder::{QoaEncodeOptions, QoaEncoder};
pub use header::{
    ParsedQoaStream, QOA_FILE_HEADER_BYTES, QOA_FRAME_HEADER_BYTES, QOA_FRAME_LEN,
    QOA_LMS_BYTES_PER_CHANNEL, QOA_LMS_LEN, QOA_MAGIC, QOA_MAX_CHANNELS, QOA_MAX_SAMPLE_RATE,
    QOA_SLICE_BYTES, QOA_SLICE_LEN, QOA_SLICES_PER_FRAME, QoaFrameHeader, QoaFrameIndexEntry,
    expected_qoa_frame_bytes, full_qoa_frame_bytes, parse_qoa_stream,
};
pub use lms::{QOA_INITIAL_WEIGHTS, QOA_WEIGHTS_SQ_LIMIT, QoaLms};
pub use tables::{
    QOA_DEQUANT_TAB, QOA_QUANT_TAB, QOA_RECIPROCAL_TAB, QOA_SCALEFACTOR_TAB, pack_qoa_slice,
    qoa_dequant, qoa_dequant_row, qoa_div, qoa_quant, qoa_scalefactor, unpack_qoa_slice,
};

pub mod decoder;
pub mod encoder;
pub mod header;
pub mod lms;
pub mod tables;

/// 指定オプションで `f32` サンプル列を QOA バイト列へ一括エンコードします。
pub fn encode_qoa_bytes_f32(
    interleaved: &[f32],
    options: &QoaEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = QoaEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `i16` サンプル列を QOA バイト列へ一括エンコードします。
pub fn encode_qoa_bytes_i16(
    interleaved: &[i16],
    options: &QoaEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = QoaEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_i16(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで左詰め `i32` サンプル列を QOA バイト列へ一括エンコードします。
pub fn encode_qoa_bytes_i32(
    interleaved: &[i32],
    options: &QoaEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = QoaEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_i32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `f64` サンプル列を QOA バイト列へ一括エンコードします。
pub fn encode_qoa_bytes_f64(
    interleaved: &[f64],
    options: &QoaEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = QoaEncoder::create(&mut writer, options)?;
        let _ = enc.encode_frames_f64(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// QOA バイト列を全フレーム `f32` へ一括デコードします。
pub fn decode_qoa_bytes_f32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = QoaDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

/// QOA バイト列を全フレーム `i16` へ一括デコードします。
pub fn decode_qoa_bytes_i16(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    let mut dec = QoaDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i16(&mut dec, quota)?;
    Ok((info, samples))
}

/// QOA バイト列を全フレーム左詰め `i32` へ一括デコードします。
pub fn decode_qoa_bytes_i32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = QoaDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i32(&mut dec, quota)?;
    Ok((info, samples))
}

/// QOA バイト列を全フレーム `f64` へ一括デコードします。
pub fn decode_qoa_bytes_f64(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f64>)> {
    let mut dec = QoaDecoder::open(SliceReader::new(data), quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f64(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn write_qoa_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &QoaEncodeOptions,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = QoaEncoder::create(writer, options)?;
    let _ = enc.encode_frames_f32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_qoa_i16_path(
    path: Path<'_>,
    interleaved: &[i16],
    options: &QoaEncodeOptions,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = QoaEncoder::create(writer, options)?;
    let _ = enc.encode_frames_i16(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_qoa_i32_path(
    path: Path<'_>,
    interleaved: &[i32],
    options: &QoaEncodeOptions,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = QoaEncoder::create(writer, options)?;
    let _ = enc.encode_frames_i32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_qoa_f64_path(
    path: Path<'_>,
    interleaved: &[f64],
    options: &QoaEncodeOptions,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = QoaEncoder::create(writer, options)?;
    let _ = enc.encode_frames_f64(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

/// 指定オプションで `f32` サンプル列を QOA ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_qoa_file_f32(
    path: impl AsPath,
    interleaved: &[f32],
    options: &QoaEncodeOptions,
) -> CodecResult<()> {
    write_qoa_f32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで `i16` サンプル列を QOA ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_qoa_file_i16(
    path: impl AsPath,
    interleaved: &[i16],
    options: &QoaEncodeOptions,
) -> CodecResult<()> {
    write_qoa_i16_path(path.as_path(), interleaved, options)
}

/// 指定オプションで左詰め `i32` サンプル列を QOA ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_qoa_file_i32(
    path: impl AsPath,
    interleaved: &[i32],
    options: &QoaEncodeOptions,
) -> CodecResult<()> {
    write_qoa_i32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで `f64` サンプル列を QOA ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_qoa_file_f64(
    path: impl AsPath,
    interleaved: &[f64],
    options: &QoaEncodeOptions,
) -> CodecResult<()> {
    write_qoa_f64_path(path.as_path(), interleaved, options)
}
