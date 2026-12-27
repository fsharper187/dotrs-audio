//! Xiph.Org Vorbis I 仕様準拠の Ogg Vorbis I ストリーミングデコーダおよびループタグ解析です。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::CodecResult;
#[cfg(feature = "fs")]
use crate::io::FileReader;
use crate::io::SliceReader;
use crate::quota::CodecQuota;
use crate::traits::{AudioDecoder, decode_all_f32, decode_all_f64, decode_all_i16, decode_all_i32};
use crate::types::AudioStreamInfo;

pub use bitreader::{VorbisBitReader, lookup1_values, vorbis_float32_unpack, vorbis_ilog};
pub use codebook::{VORBIS_CODEBOOK_SYNC, VorbisCodebook, VorbisLookupType};
pub use comment::{VORBIS_PACKET_COMMENT, VorbisComment, VorbisCommentEntry, VorbisLoopInfo};
pub use decoder::{VorbisDecodeOptions, VorbisDecoder};
pub use floor0::VorbisFloor0;
pub use floor1::{
    FLOOR1_INVERSE_DB_TABLE, VORBIS_FLOOR1_MAX_POSTS, VorbisFloor1, floor1_render_line,
    floor1_render_point,
};
pub use header::{
    VORBIS_PACKET_IDENTIFICATION, VORBIS_PACKET_SETUP, VorbisIdentHeader, VorbisSetup,
};
pub use imdct::{
    VorbisImdct, VorbisOverlapState, VorbisWindow, compute_vorbis_window_slope, imdct_reference_f32,
};
pub use mapping::{VorbisCouplingStep, VorbisFloor, VorbisMapping, VorbisMode};
pub use residue::{VorbisResidue, VorbisResidueType};

pub mod bitreader;
pub mod codebook;
pub mod comment;
pub mod decoder;
pub mod floor0;
pub mod floor1;
pub mod floor1_table;
pub mod header;
pub mod imdct;
pub mod mapping;
pub mod residue;

mod decoder_core;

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
