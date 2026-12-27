use alloc::boxed::Box;
use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::CodecResult;
#[cfg(feature = "fs")]
use crate::io::FileWriter;
use crate::io::{CodecWriteSeek, VecWriter};
use crate::traits::AudioEncoder;

pub use decoder::AuDecoder;
pub use encoder::{AuEncodeOptions, AuEncoder};
pub use header::{AU_HEADER_MIN_BYTES, AU_MAGIC, AU_UNKNOWN_SIZE, ParsedAuHeader, parse_au_header};

pub mod decoder;
pub mod encoder;
pub mod header;

/// 指定オプションで `f32` サンプル列を AU / SND バイト列へ一括エンコードします。
pub fn encode_au_bytes_f32(interleaved: &[f32], options: &AuEncodeOptions) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = AuEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `i16` サンプル列を AU / SND バイト列へ一括エンコードします。
pub fn encode_au_bytes_i16(interleaved: &[i16], options: &AuEncodeOptions) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = AuEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_i16(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで左詰め `i32` サンプル列を AU / SND バイト列へ一括エンコードします。
pub fn encode_au_bytes_i32(interleaved: &[i32], options: &AuEncodeOptions) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = AuEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_i32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `f64` サンプル列を AU / SND バイト列へ一括エンコードします。
pub fn encode_au_bytes_f64(interleaved: &[f64], options: &AuEncodeOptions) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = AuEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_f64(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

#[cfg(feature = "fs")]
fn write_au_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &AuEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = AuEncoder::create(writer, options)?;
    let _ = enc.encode_frames_f32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_au_i16_path(
    path: Path<'_>,
    interleaved: &[i16],
    options: &AuEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = AuEncoder::create(writer, options)?;
    let _ = enc.encode_frames_i16(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_au_i32_path(
    path: Path<'_>,
    interleaved: &[i32],
    options: &AuEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = AuEncoder::create(writer, options)?;
    let _ = enc.encode_frames_i32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_au_f64_path(
    path: Path<'_>,
    interleaved: &[f64],
    options: &AuEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = AuEncoder::create(writer, options)?;
    let _ = enc.encode_frames_f64(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

/// 指定オプションで `f32` サンプル列を AU / SND ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_au_file_f32(
    path: impl AsPath,
    interleaved: &[f32],
    options: &AuEncodeOptions,
) -> CodecResult<()> {
    write_au_f32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで `i16` サンプル列を AU / SND ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_au_file_i16(
    path: impl AsPath,
    interleaved: &[i16],
    options: &AuEncodeOptions,
) -> CodecResult<()> {
    write_au_i16_path(path.as_path(), interleaved, options)
}

/// 指定オプションで左詰め `i32` サンプル列を AU / SND ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_au_file_i32(
    path: impl AsPath,
    interleaved: &[i32],
    options: &AuEncodeOptions,
) -> CodecResult<()> {
    write_au_i32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで `f64` サンプル列を AU / SND ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_au_file_f64(
    path: impl AsPath,
    interleaved: &[f64],
    options: &AuEncodeOptions,
) -> CodecResult<()> {
    write_au_f64_path(path.as_path(), interleaved, options)
}
