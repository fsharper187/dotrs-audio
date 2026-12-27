use alloc::boxed::Box;
use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::CodecResult;
#[cfg(feature = "fs")]
use crate::io::FileWriter;
use crate::io::{CodecWriteSeek, VecWriter};
use crate::traits::AudioEncoder;
use crate::types::WavEncodeOptions;

pub use adpcm_ima::DEFAULT_IMA_ADPCM_SAMPLES_PER_BLOCK;
pub use adpcm_ms::{DEFAULT_MS_ADPCM_COEFFS, DEFAULT_MS_ADPCM_SAMPLES_PER_BLOCK};
pub use decoder::WavDecoder;
pub use encoder::WavEncoder;
pub use g711::{alaw_decode_i16, alaw_encode_i16, mulaw_decode_i16, mulaw_encode_i16};

pub mod adpcm_ima;
pub mod adpcm_ms;
pub mod container;
pub mod decoder;
pub mod encoder;
pub mod fmt_chunk;
pub mod g711;
pub mod pcm;

/// 指定オプションで `f32` サンプル列を WAV 系コンテナのバイト列へ一括エンコードします。
pub fn encode_wav_bytes_f32(
    interleaved: &[f32],
    options: &WavEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = WavEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `i16` サンプル列を WAV 系コンテナのバイト列へ一括エンコードします。
pub fn encode_wav_bytes_i16(
    interleaved: &[i16],
    options: &WavEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = WavEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_i16(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで左詰め `i32` サンプル列を WAV 系コンテナのバイト列へ一括エンコードします。
pub fn encode_wav_bytes_i32(
    interleaved: &[i32],
    options: &WavEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = WavEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_i32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `f64` サンプル列を WAV 系コンテナのバイト列へ一括エンコードします。
pub fn encode_wav_bytes_f64(
    interleaved: &[f64],
    options: &WavEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = WavEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_f64(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

#[cfg(feature = "fs")]
fn write_wav_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &WavEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = WavEncoder::create(writer, options)?;
    let _ = enc.encode_frames_f32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_wav_i16_path(
    path: Path<'_>,
    interleaved: &[i16],
    options: &WavEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = WavEncoder::create(writer, options)?;
    let _ = enc.encode_frames_i16(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_wav_i32_path(
    path: Path<'_>,
    interleaved: &[i32],
    options: &WavEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = WavEncoder::create(writer, options)?;
    let _ = enc.encode_frames_i32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_wav_f64_path(
    path: Path<'_>,
    interleaved: &[f64],
    options: &WavEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = WavEncoder::create(writer, options)?;
    let _ = enc.encode_frames_f64(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

/// 指定オプションで `f32` サンプル列を WAV 系ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wav_file_f32(
    path: impl AsPath,
    interleaved: &[f32],
    options: &WavEncodeOptions,
) -> CodecResult<()> {
    write_wav_f32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで `i16` サンプル列を WAV 系ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wav_file_i16(
    path: impl AsPath,
    interleaved: &[i16],
    options: &WavEncodeOptions,
) -> CodecResult<()> {
    write_wav_i16_path(path.as_path(), interleaved, options)
}

/// 指定オプションで左詰め `i32` サンプル列を WAV 系ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wav_file_i32(
    path: impl AsPath,
    interleaved: &[i32],
    options: &WavEncodeOptions,
) -> CodecResult<()> {
    write_wav_i32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで `f64` サンプル列を WAV 系ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wav_file_f64(
    path: impl AsPath,
    interleaved: &[f64],
    options: &WavEncodeOptions,
) -> CodecResult<()> {
    write_wav_f64_path(path.as_path(), interleaved, options)
}
