//! Xiph.Org Vorbis I 仕様準拠の Ogg Vorbis I ストリーミングエンコーダ・デコーダおよびループタグ解析です。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::CodecResult;
#[cfg(feature = "fs")]
use crate::io::{FileReader, FileWriter};
use crate::io::{SliceReader, VecWriter};
use crate::quota::CodecQuota;
use crate::traits::{
    AudioDecoder, AudioEncoder, decode_all_f32, decode_all_f64, decode_all_i16, decode_all_i32,
};
use crate::types::AudioStreamInfo;

pub use bitreader::{VorbisBitReader, lookup1_values, vorbis_float32_unpack, vorbis_ilog};
pub use bitwriter::{VorbisBitWriter, vorbis_float32_pack, vorbis_ilog_u32};
pub use codebook::{VORBIS_CODEBOOK_SYNC, VorbisCodebook, VorbisLookupType};
pub use comment::{VORBIS_PACKET_COMMENT, VorbisComment, VorbisCommentEntry, VorbisLoopInfo};
pub use decoder::{VorbisDecodeOptions, VorbisDecoder};
pub use enc_codebooks::{
    CB_FLOOR1_DELTA, CB_RESIDUE_CLASS, CB_RESIDUE_COARSE, CB_RESIDUE_FINE, CB_RESIDUE_MEDIUM,
    EncCodebook, LATTICE_BASE, LATTICE_ENTRIES, VORBIS_ENC_CODEBOOK_COUNT,
    assign_canonical_codes_msb, build_encoder_codebooks,
};
pub use enc_types::{
    VORBIS_DEFAULT_BLOCKSIZE_0, VORBIS_DEFAULT_BLOCKSIZE_1, VORBIS_DEFAULT_QUALITY,
    VORBIS_DEFAULT_VENDOR_STRING, VORBIS_MAX_ENCODE_CHANNELS, VORBIS_MAX_ENCODE_SAMPLE_RATE,
    VORBIS_MAX_QUALITY, VORBIS_MIN_QUALITY, VorbisBlockMode, VorbisEncodeOptions,
};
pub use floor0::VorbisFloor0;
pub use floor1::{
    FLOOR1_INVERSE_DB_TABLE, VORBIS_FLOOR1_MAX_POSTS, VorbisFloor1, floor1_render_line,
    floor1_render_point,
};
pub use floor1_enc::{Floor1Encoder, floor1_fold_delta, floor1_quantize_amp_ceil};
pub use header::{
    VORBIS_PACKET_IDENTIFICATION, VORBIS_PACKET_SETUP, VorbisIdentHeader, VorbisSetup,
};
pub use headers_enc::{build_comment_packet, build_ident_packet, build_setup_packet};
pub use imdct::{
    VorbisImdct, VorbisOverlapState, VorbisWindow, compute_vorbis_window_slope, imdct_reference_f32,
};
pub use mapping::{VorbisCouplingStep, VorbisFloor, VorbisMapping, VorbisMode};
pub use mdct_enc::{
    VorbisMdct, apply_vorbis_hybrid_window, detect_transient_in_window, forward_mdct_reference_f32,
};
pub use ogg_encoder::{OggVorbisEncoder, VorbisEncoder};
pub use residue::{VorbisResidue, VorbisResidueType};
pub use residue_enc::{
    RESIDUE_ENC_PARTITION_SIZE, ResidueEncoder, encode_residue_packet, vorbis_stereo_couple,
    vorbis_stereo_decouple,
};

pub mod bitreader;
pub mod bitwriter;
pub mod codebook;
pub mod comment;
pub mod decoder;
pub mod enc_codebooks;
pub mod enc_types;
pub mod floor0;
pub mod floor1;
pub mod floor1_enc;
pub mod floor1_table;
pub mod header;
pub mod headers_enc;
pub mod imdct;
pub mod mapping;
pub mod mdct_enc;
pub mod ogg_encoder;
pub mod residue;
pub mod residue_enc;

mod decoder_core;
mod ogg_encoder_core;

/// 一括デコード時にストリーム情報・ループタグ情報・PCM 波形をまとめた戻り値型です。
pub type VorbisDecodedAudio<T> = (AudioStreamInfo, Option<VorbisLoopInfo>, Vec<T>);

/// Ogg Vorbis バイト列を全フレーム `f32` へ一括デコードします。
pub fn decode_vorbis_bytes_f32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = VorbisDecoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

/// Ogg Vorbis バイト列をループタグ情報付きで全フレーム `f32` へ一括デコードします。
pub fn decode_vorbis_bytes_f32_with_loop(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<VorbisDecodedAudio<f32>> {
    let mut dec = VorbisDecoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let loop_info = dec.loop_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, loop_info, samples))
}

/// Ogg Vorbis バイト列を全フレーム `i16` へ一括デコードします。
pub fn decode_vorbis_bytes_i16(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    let mut dec = VorbisDecoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i16(&mut dec, quota)?;
    Ok((info, samples))
}

/// Ogg Vorbis バイト列を全フレーム左詰めフルスケール `i32` へ一括デコードします。
pub fn decode_vorbis_bytes_i32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = VorbisDecoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i32(&mut dec, quota)?;
    Ok((info, samples))
}

/// Ogg Vorbis バイト列を全フレーム `f64` へ一括デコードします。
pub fn decode_vorbis_bytes_f64(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f64>)> {
    let mut dec = VorbisDecoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f64(&mut dec, quota)?;
    Ok((info, samples))
}

/// インターリーブ `f32` PCM を Ogg Vorbis バイト列へ一括エンコードします。
pub fn encode_vorbis_bytes_f32(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &VorbisEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = OggVorbisEncoder::create(&mut writer, sample_rate, channels, options)?;
        let _ = enc.encode_frames_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// インターリーブ `i16` PCM を Ogg Vorbis バイト列へ一括エンコードします。
pub fn encode_vorbis_bytes_i16(
    interleaved: &[i16],
    sample_rate: u32,
    channels: u16,
    options: &VorbisEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = OggVorbisEncoder::create(&mut writer, sample_rate, channels, options)?;
        let _ = enc.encode_frames_i16(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// インターリーブ左詰め `i32` PCM を Ogg Vorbis バイト列へ一括エンコードします。
pub fn encode_vorbis_bytes_i32(
    interleaved: &[i32],
    sample_rate: u32,
    channels: u16,
    options: &VorbisEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = OggVorbisEncoder::create(&mut writer, sample_rate, channels, options)?;
        let _ = enc.encode_frames_i32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// インターリーブ `f64` PCM を Ogg Vorbis バイト列へ一括エンコードします。
pub fn encode_vorbis_bytes_f64(
    interleaved: &[f64],
    sample_rate: u32,
    channels: u16,
    options: &VorbisEncodeOptions,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(options.quota().max_memory_encode_bytes());
    {
        let mut enc = OggVorbisEncoder::create(&mut writer, sample_rate, channels, options)?;
        let _ = enc.encode_frames_f64(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

#[cfg(feature = "fs")]
fn decode_vorbis_file_f32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = VorbisDecoder::open_with_quota(FileReader::open(path)?, *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_vorbis_file_f32_with_loop_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<VorbisDecodedAudio<f32>> {
    let mut dec = VorbisDecoder::open_with_quota(FileReader::open(path)?, *quota)?;
    let info = *dec.stream_info();
    let loop_info = dec.loop_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, loop_info, samples))
}

#[cfg(feature = "fs")]
fn write_vorbis_file_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &VorbisEncodeOptions,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = OggVorbisEncoder::create(writer, sample_rate, channels, options)?;
    let _ = enc.encode_frames_f32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_vorbis_file_i16_path(
    path: Path<'_>,
    interleaved: &[i16],
    sample_rate: u32,
    channels: u16,
    options: &VorbisEncodeOptions,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = OggVorbisEncoder::create(writer, sample_rate, channels, options)?;
    let _ = enc.encode_frames_i16(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

/// Ogg Vorbis ファイルを全フレーム `f32` へ一括デコードします。
#[cfg(feature = "fs")]
pub fn decode_vorbis_file_f32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    decode_vorbis_file_f32_path(path.as_path(), quota)
}

/// Ogg Vorbis ファイルをループタグ情報付きで全フレーム `f32` へ一括デコードします。
#[cfg(feature = "fs")]
pub fn decode_vorbis_file_f32_with_loop(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<VorbisDecodedAudio<f32>> {
    decode_vorbis_file_f32_with_loop_path(path.as_path(), quota)
}

/// インターリーブ `f32` PCM を Ogg Vorbis ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_vorbis_file_f32(
    path: impl AsPath,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &VorbisEncodeOptions,
) -> CodecResult<()> {
    write_vorbis_file_f32_path(path.as_path(), interleaved, sample_rate, channels, options)
}

/// インターリーブ `i16` PCM を Ogg Vorbis ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_vorbis_file_i16(
    path: impl AsPath,
    interleaved: &[i16],
    sample_rate: u32,
    channels: u16,
    options: &VorbisEncodeOptions,
) -> CodecResult<()> {
    write_vorbis_file_i16_path(path.as_path(), interleaved, sample_rate, channels, options)
}
