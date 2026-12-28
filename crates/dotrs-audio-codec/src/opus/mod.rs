//! IETF RFC 6716 / RFC 8251 Opus デコーダおよび RFC 7845 Ogg Opus ストリーミングデコーダです。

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

pub use celt_cwrs::{cwrs_ncwrs_v, cwrs_unrank_pulses, normalize_pvq_pulses};
pub use celt_mdct::{imdct_celt_fast_f32, imdct_celt_reference_f32};
pub use header::{
    OPUS_HEAD_MAGIC, OPUS_HEAD_MIN_BYTES, OPUS_TAGS_MAGIC, OpusHead, OpusTagEntry, OpusTags,
    opus_q8_gain_to_linear,
};
pub use multistream::OpusMultistreamDecoder;
pub use ogg_decoder::{OpusDecodeOptions, OpusDecoder};
pub use packet::{
    parse_opus_frame_length, parse_opus_packet, parse_opus_packet_self_delimiting,
    split_multistream_packet,
};
pub use packet_decoder::OpusPacketDecoder;
pub use range_coder::{RangeDecoder, ec_ilog};
pub use types::{
    OPUS_DEFAULT_SAMPLE_RATE, OPUS_MAX_FRAME_SAMPLES_48K, OPUS_MAX_FRAMES_PER_PACKET,
    OPUS_MAX_PACKET_SAMPLES_48K, OPUS_PREROLL_SAMPLES_48K, OpusBandwidth, OpusFrameDuration,
    OpusFrameInfo, OpusGaplessInfo, OpusLoopInfo, OpusMode, OpusPacketToc, OpusParsedPacket,
    OpusSampleRate,
};

pub mod header;
pub mod multistream;
pub mod ogg_decoder;
pub mod packet;
pub mod packet_decoder;
pub mod range_coder;
pub mod types;

mod celt_bands;
mod celt_cwrs;
mod celt_energy;
mod celt_mdct;
mod celt_plc;
mod celt_tables;
mod ogg_decoder_core;
mod packet_decoder_core;
mod silk_excitation;
mod silk_nlsf;
mod silk_plc;
mod silk_resampler;
mod silk_synth;
mod silk_tables_icdf;
mod silk_tables_nlsf;

/// 一括デコード時にストリーム情報・ループタグ情報・PCM 波形をまとめた戻り値型です。
pub type OpusDecodedAudio<T> = (AudioStreamInfo, Option<OpusLoopInfo>, Vec<T>);

/// Ogg Opus バイト列を全フレーム `f32`（48 kHz）へ一括デコードします。
pub fn decode_opus_bytes_f32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = OpusDecoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

/// Ogg Opus バイト列をループタグ情報付きで全フレーム `f32` へ一括デコードします。
pub fn decode_opus_bytes_f32_with_loop(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<OpusDecodedAudio<f32>> {
    let mut dec = OpusDecoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let loop_info = dec.loop_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, loop_info, samples))
}

/// Ogg Opus バイト列を全フレーム `i16`（48 kHz）へ一括デコードします。
pub fn decode_opus_bytes_i16(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    let mut dec = OpusDecoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i16(&mut dec, quota)?;
    Ok((info, samples))
}

/// Ogg Opus バイト列を全フレーム左詰めフルスケール `i32`（48 kHz）へ一括デコードします。
pub fn decode_opus_bytes_i32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = OpusDecoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i32(&mut dec, quota)?;
    Ok((info, samples))
}

/// Ogg Opus バイト列を全フレーム `f64`（48 kHz）へ一括デコードします。
pub fn decode_opus_bytes_f64(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f64>)> {
    let mut dec = OpusDecoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f64(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_opus_file_f32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = OpusDecoder::open_with_quota(FileReader::open(path)?, *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_opus_file_f32_with_loop_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<OpusDecodedAudio<f32>> {
    let mut dec = OpusDecoder::open_with_quota(FileReader::open(path)?, *quota)?;
    let info = *dec.stream_info();
    let loop_info = dec.loop_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, loop_info, samples))
}

/// Ogg Opus ファイルを全フレーム `f32`（48 kHz）へ一括デコードします。
#[cfg(feature = "fs")]
pub fn decode_opus_file_f32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    decode_opus_file_f32_path(path.as_path(), quota)
}

/// Ogg Opus ファイルをループタグ情報付きで全フレーム `f32` へ一括デコードします。
#[cfg(feature = "fs")]
pub fn decode_opus_file_f32_with_loop(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<OpusDecodedAudio<f32>> {
    decode_opus_file_f32_with_loop_path(path.as_path(), quota)
}
