//! ISO/IEC 11172-3 / 13818-3 / MPEG-2.5 Layer III（MP3）ストリーミングデコーダです。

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

pub use bitreader::{MP3_BIT_RESERVOIR_BYTES, Mp3BitReader, Mp3BitReservoir};
pub use decoder::{Mp3DecodeOptions, Mp3Decoder};
pub use header::{
    MP3_HEADER_BYTES, MPEG1_FRAME_SAMPLES, MPEG2_FRAME_SAMPLES, Mp3ChannelMode, Mp3FrameHeader,
    MpegVersion, compute_frame_crc16, find_first_sync_in_slice, is_trailing_tag_prefix,
};
pub use huffman::{compute_region_bounds, decode_big_values_pair, decode_count1_quad};
pub use huffman_tables::{
    COUNT1_A_HCOD, COUNT1_A_HLEN, COUNT1_A_LUT, HUFF_LINBITS, HUFF_TAB_INDEX, HUFF_TABS,
};
pub use requant::{
    apply_alias_reduction, apply_joint_stereo, reorder_short_block, requantize_channel,
    requantize_sample,
};
pub use side_info::{
    GranuleInfo, Mp3SideInfo, ScaleFactors, decode_scalefactors_lsf, decode_scalefactors_mpeg1,
    parse_side_info,
};
pub use synth::{
    Mp3ChannelSynthState, hybrid_synthesize_channel, imdct_36_windowed, imdct_short_windowed,
    polyphase_synth_step, synthesize_granule_channel,
};
pub use synth_tables::{Mp3SynthTables, synth_window_d};
pub use tables::{
    ALIAS_C, NR_OF_SFB_BLOCK, PRETAB, SFB_LONG_BOUNDS, SFB_SHORT_BOUNDS, SLEN1_MPEG1, SLEN2_MPEG1,
    alias_cs_ca, mixed_long_lines, mixed_long_sfb_count, mixed_long_subbands, mpeg1_is_ratios,
    sample_rate_table_index, sfb_long_table, sfb_short_table,
};
pub use tags::{
    Id3v2SkipResult, ItunSmpbInfo, MP3_DECODER_DELAY, Mp3GaplessInfo, Mp3VbrHeaderKind,
    VbrTagParseResult, decode_synchsafe_u32, find_trailing_tag_end, is_valid_id3v2_header,
    parse_vbr_header_frame, skip_leading_id3v2,
};

pub mod bitreader;
pub mod decoder;
pub mod header;
pub mod huffman;
pub mod huffman_tables;
pub mod requant;
pub mod side_info;
pub mod synth;
pub mod synth_tables;
pub mod tables;
pub mod tags;

mod decoder_core;
mod decoder_sync;
mod frame_decode;

/// 一括デコード時にストリーム情報・ギャップレス情報・PCM 波形をまとめた戻り値型です。
pub type Mp3DecodedAudio<T> = (AudioStreamInfo, Mp3GaplessInfo, Vec<T>);

/// MP3 バイト列を全フレーム `f32` へ一括デコードします（ギャップレストリム既定有効）。
pub fn decode_mp3_bytes_f32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = Mp3Decoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

/// MP3 バイト列をギャップレス情報付きで全フレーム `f32` へ一括デコードします。
pub fn decode_mp3_bytes_f32_with_gapless(
    data: &[u8],
    options: &Mp3DecodeOptions,
) -> CodecResult<Mp3DecodedAudio<f32>> {
    let mut dec = Mp3Decoder::open_with_options(SliceReader::new(data), options)?;
    let info = *dec.stream_info();
    let gapless = *dec.gapless_info();
    let samples = decode_all_f32(&mut dec, &options.quota())?;
    Ok((info, gapless, samples))
}

/// MP3 バイト列を全フレーム `i16` へ一括デコードします。
pub fn decode_mp3_bytes_i16(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    let mut dec = Mp3Decoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i16(&mut dec, quota)?;
    Ok((info, samples))
}

/// MP3 バイト列を全フレーム左詰めフルスケール `i32` へ一括デコードします。
pub fn decode_mp3_bytes_i32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<i32>)> {
    let mut dec = Mp3Decoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_i32(&mut dec, quota)?;
    Ok((info, samples))
}

/// MP3 バイト列を全フレーム `f64` へ一括デコードします。
pub fn decode_mp3_bytes_f64(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f64>)> {
    let mut dec = Mp3Decoder::open_with_quota(SliceReader::new(data), *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f64(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_mp3_file_f32_path(
    path: Path<'_>,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = Mp3Decoder::open_with_quota(FileReader::open(path)?, *quota)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, quota)?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn decode_mp3_file_f32_with_gapless_path(
    path: Path<'_>,
    options: &Mp3DecodeOptions,
) -> CodecResult<Mp3DecodedAudio<f32>> {
    let mut dec = Mp3Decoder::open_with_options(FileReader::open(path)?, options)?;
    let info = *dec.stream_info();
    let gapless = *dec.gapless_info();
    let samples = decode_all_f32(&mut dec, &options.quota())?;
    Ok((info, gapless, samples))
}

/// MP3 ファイルを全フレーム `f32` へ一括デコードします。
#[cfg(feature = "fs")]
pub fn decode_mp3_file_f32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    decode_mp3_file_f32_path(path.as_path(), quota)
}

/// MP3 ファイルをギャップレス情報付きで全フレーム `f32` へ一括デコードします。
#[cfg(feature = "fs")]
pub fn decode_mp3_file_f32_with_gapless(
    path: impl AsPath,
    options: &Mp3DecodeOptions,
) -> CodecResult<Mp3DecodedAudio<f32>> {
    decode_mp3_file_f32_with_gapless_path(path.as_path(), options)
}
