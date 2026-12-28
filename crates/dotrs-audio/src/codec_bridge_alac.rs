//! `dotrs-audio` 統合ファサード向けの ALAC / CAF / M4A ブリッジ関数群です。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};
use dotrs_audio_codec::{
    AudioStreamInfo, CafEncodeOptions, M4aEncodeOptions, M4aTrackInfo, decode_caf_bytes_f32,
    decode_caf_i32, decode_m4a_bytes_f32, decode_m4a_i32, encode_caf_bytes_f32, encode_caf_i32,
    encode_m4a_bytes_f32, encode_m4a_i32, probe_m4a_tracks_from_bytes,
};
#[cfg(feature = "fs")]
use dotrs_audio_codec::{
    decode_caf_file_f32, decode_caf_file_i32, decode_m4a_file_f32, decode_m4a_file_i32,
    probe_m4a_tracks_from_file, write_caf_file_f32, write_caf_file_i32, write_m4a_file_f32,
    write_m4a_file_i32,
};
use dotrs_audio_core::{AudioError, AudioQuota};

use crate::codec_bridge::{map_codec_error, quota_to_codec_quota};

/// CAF バイト列を `AudioQuota` 防御付きで全フレーム `f32` へ復号します。
pub fn decode_caf_bytes(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_caf_bytes_f32(data, &cq).map_err(map_codec_error)
}

/// CAF バイト列を `AudioQuota` 防御付きで全フレーム `f32` へ復号します（別名）。
pub fn decode_caf_bytes_to_f32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_caf_bytes(data, quota)
}

/// CAF バイト列を `AudioQuota` 防御付きで生 `i32` へ可逆復号します。
pub fn decode_caf_bytes_to_i32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_caf_i32(data, &cq).map_err(map_codec_error)
}

/// インターリーブ `f32` PCM を既定オプション（ALAC 16-bit）で CAF バイト列へ符号化します。
pub fn encode_caf_bytes(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    let opts = CafEncodeOptions::new(sample_rate, channels).with_quota(quota_to_codec_quota(quota));
    encode_caf_bytes_f32(interleaved, &opts).map_err(map_codec_error)
}

/// 指定オプションで `f32` PCM を CAF バイト列へ符号化します。
pub fn encode_caf_bytes_with_options(
    interleaved: &[f32],
    options: &CafEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_caf_bytes_f32(interleaved, options).map_err(map_codec_error)
}

/// 指定オプションで生 `i32` PCM を CAF バイト列へ可逆符号化します。
pub fn encode_caf_i32_with_options(
    interleaved_raw: &[i32],
    options: &CafEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_caf_i32(interleaved_raw, options).map_err(map_codec_error)
}

/// M4A バイト列内の音声トラック（`soun`）を列挙します。
pub fn probe_m4a_bytes_with_quota(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<Vec<M4aTrackInfo>, AudioError> {
    let cq = quota_to_codec_quota(quota);
    probe_m4a_tracks_from_bytes(data, &cq).map_err(map_codec_error)
}

/// M4A バイト列を `AudioQuota` 防御付きで全フレーム `f32` へ復号します。
pub fn decode_m4a_bytes(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_m4a_bytes_f32(data, &cq).map_err(map_codec_error)
}

/// M4A バイト列を `AudioQuota` 防御付きで全フレーム `f32` へ復号します（別名）。
pub fn decode_m4a_bytes_to_f32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_m4a_bytes(data, quota)
}

/// M4A バイト列を `AudioQuota` 防御付きで生 `i32` へ可逆復号します。
pub fn decode_m4a_bytes_to_i32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_m4a_i32(data, &cq).map_err(map_codec_error)
}

/// インターリーブ `f32` PCM を既定オプション（ALAC 16-bit）で M4A バイト列へ符号化します。
pub fn encode_m4a_bytes(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    let opts = M4aEncodeOptions::new(sample_rate, channels).with_quota(quota_to_codec_quota(quota));
    encode_m4a_bytes_f32(interleaved, &opts).map_err(map_codec_error)
}

/// 指定オプションで `f32` PCM を M4A バイト列へ符号化します。
pub fn encode_m4a_bytes_with_options(
    interleaved: &[f32],
    options: &M4aEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_m4a_bytes_f32(interleaved, options).map_err(map_codec_error)
}

/// 指定オプションで生 `i32` PCM を M4A バイト列へ可逆符号化します。
pub fn encode_m4a_i32_with_options(
    interleaved_raw: &[i32],
    options: &M4aEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_m4a_i32(interleaved_raw, options).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn decode_caf_file_f32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_caf_file_f32(path, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn decode_caf_file_i32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_caf_file_i32(path, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn write_caf_file_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &CafEncodeOptions,
) -> Result<(), AudioError> {
    write_caf_file_f32(path, interleaved, options).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn write_caf_file_i32_path(
    path: Path<'_>,
    interleaved_raw: &[i32],
    options: &CafEncodeOptions,
) -> Result<(), AudioError> {
    write_caf_file_i32(path, interleaved_raw, options).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn probe_m4a_file_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<Vec<M4aTrackInfo>, AudioError> {
    let cq = quota_to_codec_quota(quota);
    probe_m4a_tracks_from_file(path, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn decode_m4a_file_f32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_m4a_file_f32(path, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn decode_m4a_file_i32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_m4a_file_i32(path, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn write_m4a_file_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &M4aEncodeOptions,
) -> Result<(), AudioError> {
    write_m4a_file_f32(path, interleaved, options).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn write_m4a_file_i32_path(
    path: Path<'_>,
    interleaved_raw: &[i32],
    options: &M4aEncodeOptions,
) -> Result<(), AudioError> {
    write_m4a_file_i32(path, interleaved_raw, options).map_err(map_codec_error)
}

/// CAF ファイルを全フレーム `f32` へ復号します。
#[cfg(feature = "fs")]
pub fn decode_caf_file(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_caf_file_f32_path(path.as_path(), quota)
}

/// CAF ファイルを全フレーム `f32` へ復号します（別名）。
#[cfg(feature = "fs")]
pub fn decode_caf_file_to_f32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_caf_file_f32_path(path.as_path(), quota)
}

/// CAF ファイルを生 `i32` へ可逆復号します。
#[cfg(feature = "fs")]
pub fn decode_caf_file_to_i32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    decode_caf_file_i32_path(path.as_path(), quota)
}

/// インターリーブ `f32` PCM を既定オプションで CAF ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn encode_caf_file(
    path: impl AsPath,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let opts = CafEncodeOptions::new(sample_rate, channels).with_quota(quota_to_codec_quota(quota));
    write_caf_file_f32_path(path.as_path(), interleaved, &opts)
}

/// 指定オプションで `f32` PCM を CAF ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_caf_file_with_options(
    path: impl AsPath,
    interleaved: &[f32],
    options: &CafEncodeOptions,
) -> Result<(), AudioError> {
    write_caf_file_f32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで生 `i32` PCM を CAF ファイルへ可逆書き出しします。
#[cfg(feature = "fs")]
pub fn write_caf_i32_file_with_options(
    path: impl AsPath,
    interleaved_raw: &[i32],
    options: &CafEncodeOptions,
) -> Result<(), AudioError> {
    write_caf_file_i32_path(path.as_path(), interleaved_raw, options)
}

/// M4A ファイル内の音声トラック（`soun`）を列挙します。
#[cfg(feature = "fs")]
pub fn probe_m4a_file_with_quota(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<Vec<M4aTrackInfo>, AudioError> {
    probe_m4a_file_path(path.as_path(), quota)
}

/// M4A ファイルを全フレーム `f32` へ復号します。
#[cfg(feature = "fs")]
pub fn decode_m4a_file(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_m4a_file_f32_path(path.as_path(), quota)
}

/// M4A ファイルを全フレーム `f32` へ復号します（別名）。
#[cfg(feature = "fs")]
pub fn decode_m4a_file_to_f32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_m4a_file_f32_path(path.as_path(), quota)
}

/// M4A ファイルを生 `i32` へ可逆復号します。
#[cfg(feature = "fs")]
pub fn decode_m4a_file_to_i32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    decode_m4a_file_i32_path(path.as_path(), quota)
}

/// インターリーブ `f32` PCM を既定オプションで M4A ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn encode_m4a_file(
    path: impl AsPath,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let opts = M4aEncodeOptions::new(sample_rate, channels).with_quota(quota_to_codec_quota(quota));
    write_m4a_file_f32_path(path.as_path(), interleaved, &opts)
}

/// 指定オプションで `f32` PCM を M4A ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_m4a_file_with_options(
    path: impl AsPath,
    interleaved: &[f32],
    options: &M4aEncodeOptions,
) -> Result<(), AudioError> {
    write_m4a_file_f32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで生 `i32` PCM を M4A ファイルへ可逆書き出しします。
#[cfg(feature = "fs")]
pub fn write_m4a_i32_file_with_options(
    path: impl AsPath,
    interleaved_raw: &[i32],
    options: &M4aEncodeOptions,
) -> Result<(), AudioError> {
    write_m4a_file_i32_path(path.as_path(), interleaved_raw, options)
}
