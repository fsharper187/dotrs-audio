use alloc::boxed::Box;
use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::CodecResult;
#[cfg(feature = "fs")]
use crate::io::FileWriter;
use crate::io::{CodecWriteSeek, VecWriter};
use crate::traits::AudioEncoder;

pub use container::{AIFC_VERSION_1, ParsedAiffContainer, parse_aiff_container};
pub use decoder::AiffDecoder;
pub use encoder::{AiffEncodeOptions, AiffEncoder};
pub use ieee80::{
    decode_ieee80_f64, decode_ieee80_sample_rate, encode_ieee80_f64, encode_ieee80_u32,
};
pub use ima4::{
    IMA4_PACKET_BYTES_PER_CHANNEL, IMA4_SAMPLES_PER_PACKET, Ima4EncoderState, decode_ima4_packet,
};

pub mod container;
pub mod decoder;
pub mod encoder;
pub mod ieee80;
pub mod ima4;

/// 指定オプションで `f32` サンプル列を AIFF / AIFF-C バイト列へ一括エンコードします。
pub fn encode_aiff_bytes_f32(
    interleaved: &[f32],
    options: &AiffEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = AiffEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `i16` サンプル列を AIFF / AIFF-C バイト列へ一括エンコードします。
pub fn encode_aiff_bytes_i16(
    interleaved: &[i16],
    options: &AiffEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = AiffEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_i16(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで左詰め `i32` サンプル列を AIFF / AIFF-C バイト列へ一括エンコードします。
pub fn encode_aiff_bytes_i32(
    interleaved: &[i32],
    options: &AiffEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = AiffEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_i32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// 指定オプションで `f64` サンプル列を AIFF / AIFF-C バイト列へ一括エンコードします。
pub fn encode_aiff_bytes_f64(
    interleaved: &[f64],
    options: &AiffEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let boxed: Box<dyn CodecWriteSeek + '_> = Box::new(&mut writer);
        let mut enc = AiffEncoder::create(boxed, options)?;
        let _ = enc.encode_frames_f64(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

#[cfg(feature = "fs")]
fn write_aiff_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &AiffEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = AiffEncoder::create(writer, options)?;
    let _ = enc.encode_frames_f32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_aiff_i16_path(
    path: Path<'_>,
    interleaved: &[i16],
    options: &AiffEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = AiffEncoder::create(writer, options)?;
    let _ = enc.encode_frames_i16(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_aiff_i32_path(
    path: Path<'_>,
    interleaved: &[i32],
    options: &AiffEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = AiffEncoder::create(writer, options)?;
    let _ = enc.encode_frames_i32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_aiff_f64_path(
    path: Path<'_>,
    interleaved: &[f64],
    options: &AiffEncodeOptions,
) -> CodecResult<()> {
    let writer: Box<dyn CodecWriteSeek> = Box::new(FileWriter::create(path)?);
    let mut enc = AiffEncoder::create(writer, options)?;
    let _ = enc.encode_frames_f64(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

/// 指定オプションで `f32` サンプル列を AIFF / AIFF-C ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_aiff_file_f32(
    path: impl AsPath,
    interleaved: &[f32],
    options: &AiffEncodeOptions,
) -> CodecResult<()> {
    write_aiff_f32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで `i16` サンプル列を AIFF / AIFF-C ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_aiff_file_i16(
    path: impl AsPath,
    interleaved: &[i16],
    options: &AiffEncodeOptions,
) -> CodecResult<()> {
    write_aiff_i16_path(path.as_path(), interleaved, options)
}

/// 指定オプションで左詰め `i32` サンプル列を AIFF / AIFF-C ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_aiff_file_i32(
    path: impl AsPath,
    interleaved: &[i32],
    options: &AiffEncodeOptions,
) -> CodecResult<()> {
    write_aiff_i32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで `f64` サンプル列を AIFF / AIFF-C ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_aiff_file_f64(
    path: impl AsPath,
    interleaved: &[f64],
    options: &AiffEncodeOptions,
) -> CodecResult<()> {
    write_aiff_f64_path(path.as_path(), interleaved, options)
}
