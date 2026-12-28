use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};
use dotrs_audio_codec::{
    AudioStreamInfo, VorbisDecodedAudio, VorbisEncodeOptions, decode_vorbis_bytes_f32,
    decode_vorbis_bytes_f32_with_loop, encode_vorbis_bytes_f32,
};
#[cfg(feature = "fs")]
use dotrs_audio_codec::{
    decode_vorbis_file_f32, decode_vorbis_file_f32_with_loop, write_vorbis_file_f32,
};
use dotrs_audio_core::{AudioError, AudioQuota};

use crate::codec_bridge::{map_codec_error, quota_to_codec_quota};

/// Ogg Vorbis バイト列を `AudioQuota` 防御付きで全フレーム `f32` へ復号します。
pub fn decode_vorbis_bytes_to_f32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_vorbis_bytes_f32(data, &cq).map_err(map_codec_error)
}

/// Ogg Vorbis バイト列を `AudioQuota` 防御・ループタグ情報付きで全フレーム `f32` へ復号します。
pub fn decode_vorbis_bytes_with_loop(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<VorbisDecodedAudio<f32>, AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_vorbis_bytes_f32_with_loop(data, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn decode_vorbis_file_to_f32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_vorbis_file_f32(path, &cq).map_err(map_codec_error)
}

/// Ogg Vorbis ファイルを `AudioQuota` 防御付きで全フレーム `f32` へ復号します。
#[cfg(feature = "fs")]
pub fn decode_vorbis_file_to_f32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_vorbis_file_to_f32_path(path.as_path(), quota)
}

#[cfg(feature = "fs")]
fn decode_vorbis_file_with_loop_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<VorbisDecodedAudio<f32>, AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_vorbis_file_f32_with_loop(path, &cq).map_err(map_codec_error)
}

/// Ogg Vorbis ファイルを `AudioQuota` 防御・ループタグ情報付きで全フレーム `f32` へ復号します。
#[cfg(feature = "fs")]
pub fn decode_vorbis_file_with_loop(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<VorbisDecodedAudio<f32>, AudioError> {
    decode_vorbis_file_with_loop_path(path.as_path(), quota)
}

/// インターリーブ `f32` PCM を既定オプションで Ogg Vorbis バイト列へ符号化します。
pub fn encode_vorbis_bytes(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    let opts = VorbisEncodeOptions::new();
    encode_vorbis_bytes_with_options(interleaved, sample_rate, channels, &opts, quota)
}

/// インターリーブ `f32` PCM を指定オプションで Ogg Vorbis バイト列へ符号化します。
pub fn encode_vorbis_bytes_with_options(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &VorbisEncodeOptions,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    let eff_opts = options.clone().with_quota(quota_to_codec_quota(quota));
    encode_vorbis_bytes_f32(interleaved, sample_rate, channels, &eff_opts).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn write_vorbis_file_with_options_path(
    path: Path<'_>,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &VorbisEncodeOptions,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let eff_opts = options.clone().with_quota(quota_to_codec_quota(quota));
    write_vorbis_file_f32(path, interleaved, sample_rate, channels, &eff_opts)
        .map_err(map_codec_error)
}

/// インターリーブ `f32` PCM を既定オプションで Ogg Vorbis ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn encode_vorbis_file(
    path: impl AsPath,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let opts = VorbisEncodeOptions::new();
    write_vorbis_file_with_options_path(
        path.as_path(),
        interleaved,
        sample_rate,
        channels,
        &opts,
        quota,
    )
}

/// インターリーブ `f32` PCM を指定オプションで Ogg Vorbis ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_vorbis_file_with_options(
    path: impl AsPath,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &VorbisEncodeOptions,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_vorbis_file_with_options_path(
        path.as_path(),
        interleaved,
        sample_rate,
        channels,
        options,
        quota,
    )
}
