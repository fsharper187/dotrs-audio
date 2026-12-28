//! `dotrs-audio` 統合ファサード向けの SMF（`.mid`）パース・書き出し・内蔵シンセレンダリングブリッジです。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};
use dotrs_audio_codec::{
    AudioStreamInfo, SliceReader, SmfDecodeOptions, SmfDecoder, SmfFile, decode_smf_bytes_f32,
    decode_smf_bytes_f32_with_options, encode_smf_bytes, parse_smf_bytes,
};
#[cfg(feature = "fs")]
use dotrs_audio_codec::{
    decode_smf_file_f32, decode_smf_file_f32_with_options, parse_smf_file, write_smf_file,
};
#[cfg(feature = "fs")]
use dotrs_audio_core::write_wav_f32_file;
use dotrs_audio_core::{AudioError, AudioQuota, encode_wav_f32, encode_wav_pcm16_from_f32};

use crate::codec_bridge::{map_codec_error, pump_decoder_to_stream, quota_to_codec_quota};
use crate::stream::AudioOutputStream;

/// `.mid` バイト列を `AudioQuota` 防御付きでパースします。
pub fn parse_smf_bytes_with_quota(data: &[u8], quota: &AudioQuota) -> Result<SmfFile, AudioError> {
    let cq = quota_to_codec_quota(quota);
    parse_smf_bytes(data, &cq).map_err(map_codec_error)
}

/// `SmfFile` を `AudioQuota` 防御付きで `.mid` バイト列へ書き出します。
pub fn encode_smf_bytes_with_quota(
    smf: &SmfFile,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    let cq = quota_to_codec_quota(quota);
    encode_smf_bytes(smf, &cq).map_err(map_codec_error)
}

/// `.mid` バイト列を既定設定（48 kHz / `GeneralSynth`）で `f32` ステレオ PCM へレンダリングします。
pub fn render_smf_bytes_to_f32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_smf_bytes_f32(data, &cq).map_err(map_codec_error)
}

/// `.mid` バイト列を指定設定（`GeneralSynth` / `ChiptuneNes` 等）で `f32` ステレオ PCM へレンダリングします。
pub fn render_smf_bytes_with_options(
    data: &[u8],
    options: &SmfDecodeOptions,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_smf_bytes_f32_with_options(data, options).map_err(map_codec_error)
}

/// `.mid` バイト列を内蔵シンセでストリーミング再生し、`AudioOutputStream` へ供給します。
pub fn pump_smf_to_stream(
    smf_data: &[u8],
    options: &SmfDecodeOptions,
    stream: &mut AudioOutputStream,
    max_frames: usize,
) -> Result<usize, AudioError> {
    let mut dec = SmfDecoder::open_with_options(SliceReader::new(smf_data), options)
        .map_err(map_codec_error)?;
    pump_decoder_to_stream(&mut dec, stream, max_frames)
}

/// `.mid` バイト列を 16-bit LPCM WAVE バイト列へオフライン変換します。
pub fn encode_smf_to_wav_pcm16(
    smf_data: &[u8],
    options: &SmfDecodeOptions,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    let (info, pcm) =
        decode_smf_bytes_f32_with_options(smf_data, options).map_err(map_codec_error)?;
    encode_wav_pcm16_from_f32(&pcm, info.sample_rate, info.channels, quota)
}

/// `.mid` バイト列を 32-bit IEEE Float WAVE バイト列へオフライン変換します。
pub fn encode_smf_to_wav_f32(
    smf_data: &[u8],
    options: &SmfDecodeOptions,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    let (info, pcm) =
        decode_smf_bytes_f32_with_options(smf_data, options).map_err(map_codec_error)?;
    encode_wav_f32(&pcm, info.sample_rate, info.channels, quota)
}

#[cfg(feature = "fs")]
fn parse_smf_file_path(path: Path<'_>, quota: &AudioQuota) -> Result<SmfFile, AudioError> {
    let cq = quota_to_codec_quota(quota);
    parse_smf_file(path, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn write_smf_file_path(
    path: Path<'_>,
    smf: &SmfFile,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let cq = quota_to_codec_quota(quota);
    write_smf_file(path, smf, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn render_smf_file_f32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_smf_file_f32(path, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn render_smf_file_with_options_path(
    path: Path<'_>,
    options: &SmfDecodeOptions,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_smf_file_f32_with_options(path, options).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn convert_smf_bytes_to_wav_file_path(
    wav_path: Path<'_>,
    smf_data: &[u8],
    options: &SmfDecodeOptions,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let (info, pcm) =
        decode_smf_bytes_f32_with_options(smf_data, options).map_err(map_codec_error)?;
    write_wav_f32_file(wav_path, &pcm, info.sample_rate, info.channels, quota)
}

#[cfg(feature = "fs")]
fn convert_smf_file_to_wav_file_path(
    smf_path: Path<'_>,
    wav_path: Path<'_>,
    options: &SmfDecodeOptions,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let (info, pcm) =
        decode_smf_file_f32_with_options(smf_path, options).map_err(map_codec_error)?;
    write_wav_f32_file(wav_path, &pcm, info.sample_rate, info.channels, quota)
}

/// `.mid` ファイルを `AudioQuota` 防御付きでパースします。
#[cfg(feature = "fs")]
pub fn parse_smf_file_with_quota(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<SmfFile, AudioError> {
    parse_smf_file_path(path.as_path(), quota)
}

/// `SmfFile` を `.mid` ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_smf_file_with_quota(
    path: impl AsPath,
    smf: &SmfFile,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_smf_file_path(path.as_path(), smf, quota)
}

/// `.mid` ファイルを既定設定で `f32` ステレオ PCM へレンダリングします。
#[cfg(feature = "fs")]
pub fn render_smf_file_to_f32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    render_smf_file_f32_path(path.as_path(), quota)
}

/// `.mid` ファイルを指定設定で `f32` ステレオ PCM へレンダリングします。
#[cfg(feature = "fs")]
pub fn render_smf_file_with_options(
    path: impl AsPath,
    options: &SmfDecodeOptions,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    render_smf_file_with_options_path(path.as_path(), options)
}

/// `.mid` バイト列をレンダリングし、32-bit IEEE Float `.wav` ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn convert_smf_bytes_to_wav_file(
    wav_path: impl AsPath,
    smf_data: &[u8],
    options: &SmfDecodeOptions,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    convert_smf_bytes_to_wav_file_path(wav_path.as_path(), smf_data, options, quota)
}

/// `.mid` ファイルをレンダリングし、32-bit IEEE Float `.wav` ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn convert_smf_file_to_wav_file(
    smf_path: impl AsPath,
    wav_path: impl AsPath,
    options: &SmfDecodeOptions,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    convert_smf_file_to_wav_file_path(smf_path.as_path(), wav_path.as_path(), options, quota)
}
