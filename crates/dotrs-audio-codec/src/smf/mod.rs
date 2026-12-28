//! Standard MIDI File（SMF 1.0 Format 0 / 1）パーサ・ライター ＆ `dotrs-audio-synth` 内蔵レンダリングモジュールです。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};

use crate::error::CodecResult;
#[cfg(feature = "fs")]
use crate::io::FileReader;
use crate::io::SliceReader;
use crate::quota::CodecQuota;
use crate::traits::{AudioDecoder, decode_all_f32, decode_all_i16};
use crate::types::AudioStreamInfo;

pub use decoder::SmfDecoder;
pub use events::{
    MidiChannelEvent, SMF_DEFAULT_TEMPO_US_PER_QN, SMF_HEADER_MAGIC, SMF_TRACK_MAGIC, SMF_VLQ_MAX,
    SmfDecodeOptions, SmfEventKind, SmfFile, SmfFormat, SmfLoopInfo, SmfMetaEvent,
    SmfTimbreProfile, SmfTimeDivision, SmfTrack, SmfTrackEvent,
};
pub use parser::{parse_smf_bytes, parse_smf_reader, read_vlq_u32};
pub use timeline::{
    ScheduledMidiEvent, SmfTimeline, TimedSmfEvent, build_smf_timeline,
    smf_tick_to_frame_single_tempo,
};
#[cfg(feature = "fs")]
pub use writer::write_smf_file;
pub use writer::{encode_smf_bytes, write_smf_to_writer, write_vlq_u32};

pub mod decoder;
pub mod events;
pub mod gm_patches;
pub mod parser;
pub mod renderer;
pub mod timeline;
pub mod voice;
pub mod writer;

/// SMF バイト列を既定設定（48 kHz / `GeneralSynth`）で全フレーム `f32` ステレオ PCM へレンダリングします。
pub fn decode_smf_bytes_f32(
    data: &[u8],
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let opts = SmfDecodeOptions::new().with_quota(*quota);
    decode_smf_bytes_f32_with_options(data, &opts)
}

/// SMF バイト列を指定設定で全フレーム `f32` ステレオ PCM へレンダリングします。
pub fn decode_smf_bytes_f32_with_options(
    data: &[u8],
    options: &SmfDecodeOptions,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = SmfDecoder::open_with_options(SliceReader::new(data), options)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, &options.quota())?;
    Ok((info, samples))
}

/// SMF バイト列を指定設定で全フレーム `i16` ステレオ PCM へレンダリングします。
pub fn decode_smf_bytes_i16(
    data: &[u8],
    options: &SmfDecodeOptions,
) -> CodecResult<(AudioStreamInfo, Vec<i16>)> {
    let mut dec = SmfDecoder::open_with_options(SliceReader::new(data), options)?;
    let info = *dec.stream_info();
    let samples = decode_all_i16(&mut dec, &options.quota())?;
    Ok((info, samples))
}

#[cfg(feature = "fs")]
fn parse_smf_file_path(path: Path<'_>, quota: &CodecQuota) -> CodecResult<SmfFile> {
    let mut reader = FileReader::open(path)?;
    parse_smf_reader(&mut reader, quota)
}

#[cfg(feature = "fs")]
fn decode_smf_file_f32_with_options_path(
    path: Path<'_>,
    options: &SmfDecodeOptions,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let mut dec = SmfDecoder::open_with_options(FileReader::open(path)?, options)?;
    let info = *dec.stream_info();
    let samples = decode_all_f32(&mut dec, &options.quota())?;
    Ok((info, samples))
}

/// `.mid` ファイルをパースして `SmfFile` を返します。
#[cfg(feature = "fs")]
pub fn parse_smf_file(path: impl AsPath, quota: &CodecQuota) -> CodecResult<SmfFile> {
    parse_smf_file_path(path.as_path(), quota)
}

/// `.mid` ファイルを既定設定で全フレーム `f32` ステレオ PCM へレンダリングします。
#[cfg(feature = "fs")]
pub fn decode_smf_file_f32(
    path: impl AsPath,
    quota: &CodecQuota,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    let opts = SmfDecodeOptions::new().with_quota(*quota);
    decode_smf_file_f32_with_options_path(path.as_path(), &opts)
}

/// `.mid` ファイルを指定設定で全フレーム `f32` ステレオ PCM へレンダリングします。
#[cfg(feature = "fs")]
pub fn decode_smf_file_f32_with_options(
    path: impl AsPath,
    options: &SmfDecodeOptions,
) -> CodecResult<(AudioStreamInfo, Vec<f32>)> {
    decode_smf_file_f32_with_options_path(path.as_path(), options)
}
