//! `dotrs-audio` 統合ファサード向けの WavPack（`.wv` / `.wvc`）ブリッジ関数群です。

use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};
use dotrs_audio_codec::{
    AudioStreamInfo, SliceReader, WavPackDecoder, WavPackEncodeOptions, decode_wavpack_bytes_f32,
    decode_wavpack_i32, decode_wavpack_with_correction_f32, decode_wavpack_with_correction_i32,
    encode_wavpack_bytes_f32, encode_wavpack_hybrid_pair_f32, encode_wavpack_hybrid_pair_i32,
    encode_wavpack_i32,
};
#[cfg(feature = "fs")]
use dotrs_audio_codec::{
    decode_wavpack_file_f32, decode_wavpack_file_i32, decode_wavpack_files_with_correction_f32,
    decode_wavpack_files_with_correction_i32, write_wavpack_file_f32, write_wavpack_file_i32,
    write_wavpack_hybrid_files_f32, write_wavpack_hybrid_files_i32,
};
use dotrs_audio_core::{AudioError, AudioQuota};

use crate::codec_bridge::{map_codec_error, pump_decoder_to_stream, quota_to_codec_quota};
use crate::stream::AudioOutputStream;

/// `.wv` バイト列を `AudioQuota` 防御付きで全フレーム `f32` へ復号します。
pub fn decode_wavpack_bytes(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_wavpack_bytes_f32(data, &cq).map_err(map_codec_error)
}

/// `.wv` バイト列を `AudioQuota` 防御付きで全フレーム `f32` へ復号します（別名）。
pub fn decode_wavpack_bytes_to_f32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_wavpack_bytes(data, quota)
}

/// `.wv` バイト列を宣言ビット幅の右詰め生 `i32` へ復号します。
pub fn decode_wavpack_bytes_to_i32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_wavpack_i32(data, &cq).map_err(map_codec_error)
}

/// `.wv` ＋ `.wvc` 補正バイト列ペアを完全可逆 `f32` へ復号します。
pub fn decode_wavpack_bytes_with_correction_to_f32(
    wv_data: &[u8],
    wvc_data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_wavpack_with_correction_f32(wv_data, wvc_data, &cq).map_err(map_codec_error)
}

/// `.wv` ＋ `.wvc` 補正バイト列ペアを右詰め生 `i32` へ完全可逆復号します。
pub fn decode_wavpack_bytes_with_correction_to_i32(
    wv_data: &[u8],
    wvc_data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_wavpack_with_correction_i32(wv_data, wvc_data, &cq).map_err(map_codec_error)
}

/// インターリーブ `f32` PCM を既定可逆 16-bit WavPack バイト列へ符号化します。
pub fn encode_wavpack_bytes(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    let opts =
        WavPackEncodeOptions::new(sample_rate, channels).with_quota(quota_to_codec_quota(quota));
    encode_wavpack_bytes_f32(interleaved, &opts).map_err(map_codec_error)
}

/// 指定オプションで `f32` PCM を WavPack バイト列へ符号化します。
pub fn encode_wavpack_bytes_with_options(
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_wavpack_bytes_f32(interleaved, options).map_err(map_codec_error)
}

/// 指定オプションで右詰め生 `i32` PCM を WavPack バイト列へ可逆符号化します。
pub fn encode_wavpack_i32_with_options(
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_wavpack_i32(interleaved_raw, options).map_err(map_codec_error)
}

/// 指定ハイブリッドオプションで `f32` PCM を `.wv` ＋ `.wvc` ペアへ同時符号化します。
pub fn encode_wavpack_hybrid_pair_bytes_with_options(
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> Result<(Vec<u8>, Vec<u8>), AudioError> {
    encode_wavpack_hybrid_pair_f32(interleaved, options).map_err(map_codec_error)
}

/// 指定ハイブリッドオプションで右詰め生 `i32` PCM を `.wv` ＋ `.wvc` ペアへ同時符号化します。
pub fn encode_wavpack_hybrid_pair_i32_with_options(
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> Result<(Vec<u8>, Vec<u8>), AudioError> {
    encode_wavpack_hybrid_pair_i32(interleaved_raw, options).map_err(map_codec_error)
}

/// `.wv` バイト列を `AudioOutputStream` へ直接ストリーミング供給します。
pub fn pump_wavpack_bytes_to_stream(
    wv_data: &[u8],
    stream: &mut AudioOutputStream,
    max_frames: usize,
    quota: &AudioQuota,
) -> Result<usize, AudioError> {
    let cq = quota_to_codec_quota(quota);
    let mut dec = WavPackDecoder::open(SliceReader::new(wv_data), &cq).map_err(map_codec_error)?;
    pump_decoder_to_stream(&mut dec, stream, max_frames)
}

#[cfg(feature = "fs")]
fn decode_wavpack_file_f32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_wavpack_file_f32(path, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn decode_wavpack_file_i32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_wavpack_file_i32(path, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn decode_wavpack_files_corr_f32_path(
    wv_path: Path<'_>,
    wvc_path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_wavpack_files_with_correction_f32(wv_path, wvc_path, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn decode_wavpack_files_corr_i32_path(
    wv_path: Path<'_>,
    wvc_path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_wavpack_files_with_correction_i32(wv_path, wvc_path, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn write_wavpack_file_f32_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> Result<(), AudioError> {
    write_wavpack_file_f32(path, interleaved, options).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn write_wavpack_file_i32_path(
    path: Path<'_>,
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> Result<(), AudioError> {
    write_wavpack_file_i32(path, interleaved_raw, options).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn write_wavpack_hybrid_files_f32_path(
    wv_path: Path<'_>,
    wvc_path: Path<'_>,
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> Result<(), AudioError> {
    write_wavpack_hybrid_files_f32(wv_path, wvc_path, interleaved, options).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn write_wavpack_hybrid_files_i32_path(
    wv_path: Path<'_>,
    wvc_path: Path<'_>,
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> Result<(), AudioError> {
    write_wavpack_hybrid_files_i32(wv_path, wvc_path, interleaved_raw, options)
        .map_err(map_codec_error)
}

/// `.wv` ファイルを全フレーム `f32` へ復号します。
#[cfg(feature = "fs")]
pub fn decode_wavpack_file_to_f32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_wavpack_file_f32_path(path.as_path(), quota)
}

/// `.wv` ファイルを右詰め生 `i32` へ復号します。
#[cfg(feature = "fs")]
pub fn decode_wavpack_file_to_i32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    decode_wavpack_file_i32_path(path.as_path(), quota)
}

/// `.wv` ＋ `.wvc` ファイルペアを完全可逆 `f32` へ復号します。
#[cfg(feature = "fs")]
pub fn decode_wavpack_files_with_correction_to_f32(
    wv_path: impl AsPath,
    wvc_path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_wavpack_files_corr_f32_path(wv_path.as_path(), wvc_path.as_path(), quota)
}

/// `.wv` ＋ `.wvc` ファイルペアを右詰め生 `i32` へ完全可逆復号します。
#[cfg(feature = "fs")]
pub fn decode_wavpack_files_with_correction_to_i32(
    wv_path: impl AsPath,
    wvc_path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<i32>), AudioError> {
    decode_wavpack_files_corr_i32_path(wv_path.as_path(), wvc_path.as_path(), quota)
}

/// インターリーブ `f32` PCM を既定オプションで `.wv` ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn encode_wavpack_file(
    path: impl AsPath,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let opts =
        WavPackEncodeOptions::new(sample_rate, channels).with_quota(quota_to_codec_quota(quota));
    write_wavpack_file_f32_path(path.as_path(), interleaved, &opts)
}

/// 指定オプションで `f32` PCM を `.wv` ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wavpack_file_with_options(
    path: impl AsPath,
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> Result<(), AudioError> {
    write_wavpack_file_f32_path(path.as_path(), interleaved, options)
}

/// 指定オプションで右詰め生 `i32` PCM を `.wv` ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wavpack_i32_file_with_options(
    path: impl AsPath,
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> Result<(), AudioError> {
    write_wavpack_file_i32_path(path.as_path(), interleaved_raw, options)
}

/// 指定ハイブリッドオプションで `f32` PCM を `.wv` ＋ `.wvc` ファイルペアへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wavpack_hybrid_files_with_options(
    wv_path: impl AsPath,
    wvc_path: impl AsPath,
    interleaved: &[f32],
    options: &WavPackEncodeOptions,
) -> Result<(), AudioError> {
    write_wavpack_hybrid_files_f32_path(wv_path.as_path(), wvc_path.as_path(), interleaved, options)
}

/// 指定ハイブリッドオプションで右詰め生 `i32` PCM を `.wv` ＋ `.wvc` ファイルペアへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wavpack_hybrid_i32_files_with_options(
    wv_path: impl AsPath,
    wvc_path: impl AsPath,
    interleaved_raw: &[i32],
    options: &WavPackEncodeOptions,
) -> Result<(), AudioError> {
    write_wavpack_hybrid_files_i32_path(
        wv_path.as_path(),
        wvc_path.as_path(),
        interleaved_raw,
        options,
    )
}
