//! IETF RFC 6716 / RFC 8251 Opus エンコーダ・デコーダおよび RFC 7845 Ogg Opus ストリーミング層です。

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

pub use celt_cwrs::{cwrs_encode_pulses, cwrs_ncwrs_v, cwrs_unrank_pulses, normalize_pvq_pulses};
pub use celt_mdct::{imdct_celt_fast_f32, imdct_celt_reference_f32};
pub use enc_types::{
    OPUS_DEFAULT_MONO_BITRATE_BPS, OPUS_DEFAULT_PRESKIP_48K, OPUS_DEFAULT_STEREO_BITRATE_BPS,
    OPUS_DEFAULT_VENDOR_STRING, OPUS_LOWDELAY_PRESKIP_48K, OPUS_MAX_BITRATE_BPS,
    OPUS_MIN_BITRATE_BPS, OggOpusEncodeOptions, OpusApplication, OpusBitrateMode,
    OpusEncodeOptions, OpusModePolicy,
};
pub use header::{
    OPUS_HEAD_MAGIC, OPUS_HEAD_MIN_BYTES, OPUS_TAGS_MAGIC, OpusHead, OpusTagEntry, OpusTags,
    opus_q8_gain_to_linear,
};
pub use multistream::OpusMultistreamDecoder;
pub use multistream_enc::OpusMultistreamEncoder;
pub use ogg_decoder::{OpusDecodeOptions, OpusDecoder};
pub use ogg_encoder::OggOpusEncoder;
pub use packet::{
    parse_opus_frame_length, parse_opus_packet, parse_opus_packet_self_delimiting,
    split_multistream_packet,
};
pub use packet_decoder::OpusPacketDecoder;
pub use packet_encoder::OpusPacketEncoder;
pub use range_coder::{RangeDecoder, ec_ilog};
pub use range_encoder::OpusRangeEncoder;
pub use types::{
    OPUS_DEFAULT_SAMPLE_RATE, OPUS_MAX_FRAME_SAMPLES_48K, OPUS_MAX_FRAMES_PER_PACKET,
    OPUS_MAX_PACKET_SAMPLES_48K, OPUS_PREROLL_SAMPLES_48K, OpusBandwidth, OpusFrameDuration,
    OpusFrameInfo, OpusGaplessInfo, OpusLoopInfo, OpusMode, OpusPacketToc, OpusParsedPacket,
    OpusSampleRate,
};

pub mod enc_types;
pub mod header;
pub mod multistream;
pub mod multistream_enc;
pub mod ogg_decoder;
pub mod ogg_encoder;
pub mod packet;
pub mod packet_decoder;
pub mod packet_encoder;
pub mod range_coder;
pub mod range_encoder;
pub mod types;

mod celt_analysis;
mod celt_bands;
mod celt_bands_enc;
mod celt_cwrs;
mod celt_energy;
mod celt_mdct;
mod celt_plc;
mod celt_tables;
mod ogg_decoder_core;
mod ogg_encoder_core;
mod packet_decoder_core;
mod silk_encoder;
mod silk_excitation;
mod silk_lpc_enc;
mod silk_nlsf;
mod silk_pitch_enc;
mod silk_plc;
mod silk_pulses_enc;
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

/// インターリーブ `f32` PCM を Ogg Opus バイト列へ一括エンコードします。
pub fn encode_opus_bytes_f32(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &OggOpusEncodeOptions,
    quota: &CodecQuota,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(quota.max_memory_encode_bytes());
    {
        let mut enc =
            OggOpusEncoder::create(&mut writer, sample_rate, channels, options.clone(), *quota)?;
        let _ = enc.encode_frames_f32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// インターリーブ `i16` PCM を Ogg Opus バイト列へ一括エンコードします。
pub fn encode_opus_bytes_i16(
    interleaved: &[i16],
    sample_rate: u32,
    channels: u16,
    options: &OggOpusEncodeOptions,
    quota: &CodecQuota,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(quota.max_memory_encode_bytes());
    {
        let mut enc =
            OggOpusEncoder::create(&mut writer, sample_rate, channels, options.clone(), *quota)?;
        let _ = enc.encode_frames_i16(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// インターリーブ左詰め `i32` PCM を Ogg Opus バイト列へ一括エンコードします。
pub fn encode_opus_bytes_i32(
    interleaved: &[i32],
    sample_rate: u32,
    channels: u16,
    options: &OggOpusEncodeOptions,
    quota: &CodecQuota,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(quota.max_memory_encode_bytes());
    {
        let mut enc =
            OggOpusEncoder::create(&mut writer, sample_rate, channels, options.clone(), *quota)?;
        let _ = enc.encode_frames_i32(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

/// インターリーブ `f64` PCM を Ogg Opus バイト列へ一括エンコードします。
pub fn encode_opus_bytes_f64(
    interleaved: &[f64],
    sample_rate: u32,
    channels: u16,
    options: &OggOpusEncodeOptions,
    quota: &CodecQuota,
) -> CodecResult<Vec<u8>> {
    let mut writer = VecWriter::new(quota.max_memory_encode_bytes());
    {
        let mut enc =
            OggOpusEncoder::create(&mut writer, sample_rate, channels, options.clone(), *quota)?;
        let _ = enc.encode_frames_f64(interleaved)?;
        let _ = enc.finalize()?;
    }
    Ok(writer.into_vec())
}

#[cfg(feature = "fs")]
fn write_opus_file_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &OggOpusEncodeOptions,
    quota: &CodecQuota,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = OggOpusEncoder::create(writer, sample_rate, channels, options.clone(), *quota)?;
    let _ = enc.encode_frames_f32(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

#[cfg(feature = "fs")]
fn write_opus_file_i16_path(
    path: Path<'_>,
    interleaved: &[i16],
    sample_rate: u32,
    channels: u16,
    options: &OggOpusEncodeOptions,
    quota: &CodecQuota,
) -> CodecResult<()> {
    let writer = FileWriter::create(path)?;
    let mut enc = OggOpusEncoder::create(writer, sample_rate, channels, options.clone(), *quota)?;
    let _ = enc.encode_frames_i16(interleaved)?;
    let _ = enc.finalize()?;
    Ok(())
}

/// インターリーブ `f32` PCM を Ogg Opus ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_opus_file_f32(
    path: impl AsPath,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &OggOpusEncodeOptions,
    quota: &CodecQuota,
) -> CodecResult<()> {
    write_opus_file_f32_path(
        path.as_path(),
        interleaved,
        sample_rate,
        channels,
        options,
        quota,
    )
}

/// インターリーブ `i16` PCM を Ogg Opus ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_opus_file_i16(
    path: impl AsPath,
    interleaved: &[i16],
    sample_rate: u32,
    channels: u16,
    options: &OggOpusEncodeOptions,
    quota: &CodecQuota,
) -> CodecResult<()> {
    write_opus_file_i16_path(
        path.as_path(),
        interleaved,
        sample_rate,
        channels,
        options,
        quota,
    )
}
