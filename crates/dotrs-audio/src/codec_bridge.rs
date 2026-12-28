use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, Path};
#[cfg(feature = "fs")]
use dotrs_audio_codec::decode_file_to_f32;
#[cfg(all(feature = "codec-aiff", feature = "fs"))]
use dotrs_audio_codec::write_aiff_file_f32;
#[cfg(all(feature = "codec-au", feature = "fs"))]
use dotrs_audio_codec::write_au_file_f32;
#[cfg(all(feature = "codec-qoa", feature = "fs"))]
use dotrs_audio_codec::write_qoa_file_f32;
#[cfg(all(feature = "codec-wav", feature = "fs"))]
use dotrs_audio_codec::write_wav_file_f32;
#[cfg(feature = "codec-aiff")]
use dotrs_audio_codec::{AiffEncodeOptions, encode_aiff_bytes_f32};
#[cfg(feature = "codec-au")]
use dotrs_audio_codec::{AuEncodeOptions, encode_au_bytes_f32};
use dotrs_audio_codec::{
    AudioDecoder, AudioStreamInfo, CodecError, CodecErrorKind, CodecQuota, decode_bytes_to_f32,
};
#[cfg(feature = "codec-flac")]
use dotrs_audio_codec::{
    FlacEncodeOptions, FlacStreamInfo, decode_flac_bytes_f32, decode_flac_i32,
    encode_flac_bytes_f32, encode_flac_i32,
};
#[cfg(feature = "codec-mp3")]
use dotrs_audio_codec::{
    Mp3DecodeOptions, Mp3DecodedAudio, decode_mp3_bytes_f32, decode_mp3_bytes_f32_with_gapless,
};
#[cfg(feature = "codec-ogg")]
use dotrs_audio_codec::{
    OggBosInfo, OggDemuxOptions, OggMuxOptions, OggPacket, demux_ogg_bytes, mux_ogg_bytes,
    probe_ogg_bytes,
};
#[cfg(feature = "codec-opus")]
use dotrs_audio_codec::{
    OggOpusEncodeOptions, OpusDecodedAudio, decode_opus_bytes_f32, decode_opus_bytes_f32_with_loop,
    encode_opus_bytes_f32,
};
#[cfg(feature = "codec-qoa")]
use dotrs_audio_codec::{QoaEncodeOptions, encode_qoa_bytes_f32};
#[cfg(feature = "codec-vorbis")]
use dotrs_audio_codec::{
    VorbisDecodedAudio, decode_vorbis_bytes_f32, decode_vorbis_bytes_f32_with_loop,
};
#[cfg(feature = "codec-wav")]
use dotrs_audio_codec::{WavEncodeOptions, encode_wav_bytes_f32};
#[cfg(all(feature = "codec-flac", feature = "fs"))]
use dotrs_audio_codec::{
    decode_flac_file_f32, decode_flac_file_i32, write_flac_file_f32, write_flac_file_i32,
};
#[cfg(all(feature = "codec-mp3", feature = "fs"))]
use dotrs_audio_codec::{decode_mp3_file_f32, decode_mp3_file_f32_with_gapless};
#[cfg(all(feature = "codec-opus", feature = "fs"))]
use dotrs_audio_codec::{
    decode_opus_file_f32, decode_opus_file_f32_with_loop, write_opus_file_f32,
};
#[cfg(all(feature = "codec-vorbis", feature = "fs"))]
use dotrs_audio_codec::{decode_vorbis_file_f32, decode_vorbis_file_f32_with_loop};
#[cfg(all(feature = "codec-ogg", feature = "fs"))]
use dotrs_audio_codec::{demux_ogg_file, probe_ogg_file, write_ogg_file};
use dotrs_audio_core::{AudioError, AudioErrorKind, AudioQuota};

use crate::stream::AudioOutputStream;
use crate::synth_bridge::IntoAudioError;

const PUMP_DECODER_STACK_SAMPLES: usize = 512;

impl IntoAudioError for CodecError {
    fn into_audio_error(self) -> AudioError {
        map_codec_error(self)
    }
}

/// `CodecError` を日本語メッセージを保持したまま `AudioError` へ変換します。
pub const fn map_codec_error(err: CodecError) -> AudioError {
    let kind = match err.kind() {
        CodecErrorKind::ArithmeticOverflow | CodecErrorKind::ContainerSizeOverflow => {
            AudioErrorKind::ArithmeticOverflow
        }
        CodecErrorKind::InvalidBitsPerSample
        | CodecErrorKind::InvalidBlockAlign
        | CodecErrorKind::InvalidParameter
        | CodecErrorKind::SeekOutOfRange
        | CodecErrorKind::SeekUnsupported
        | CodecErrorKind::AlreadyFinalized
        | CodecErrorKind::NotFinalized => AudioErrorKind::InvalidParameter,
        CodecErrorKind::InvalidChannelCount => AudioErrorKind::InvalidChannelCount,
        CodecErrorKind::InvalidDataLength => AudioErrorKind::InvalidDataLength,
        CodecErrorKind::InvalidSampleRate => AudioErrorKind::InvalidSampleRate,
        CodecErrorKind::IoError | CodecErrorKind::UnexpectedEof => AudioErrorKind::IoError,
        CodecErrorKind::QuotaExceeded => AudioErrorKind::QuotaExceeded,
        CodecErrorKind::InvalidMagic
        | CodecErrorKind::CorruptHeader
        | CodecErrorKind::CorruptData
        | CodecErrorKind::ChecksumMismatch
        | CodecErrorKind::UnsupportedContainer
        | CodecErrorKind::UnsupportedEncoding => AudioErrorKind::UnsupportedFormat,
    };
    AudioError::new(kind, err.message())
}

/// `AudioQuota` の上限設定を `CodecQuota` へ変換します。
pub const fn quota_to_codec_quota(quota: &AudioQuota) -> CodecQuota {
    CodecQuota::new()
        .with_max_sample_rate(quota.max_sample_rate())
        .with_max_channels(quota.max_channels())
        .with_max_decode_alloc_bytes(quota.max_wav_bytes())
        .with_max_memory_encode_bytes(quota.max_wav_bytes())
}

/// バイト列を自動判別し、`AudioQuota` 防御付きで全フレームを `f32` へ復号します。
pub fn decode_audio_bytes_to_f32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_bytes_to_f32(data, &cq).map_err(map_codec_error)
}

#[cfg(feature = "fs")]
fn decode_audio_file_to_f32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_file_to_f32(path, &cq).map_err(map_codec_error)
}

/// ファイルを自動判別し、`AudioQuota` 防御付きで全フレームを `f32` へ復号します。
#[cfg(feature = "fs")]
pub fn decode_audio_file_to_f32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_audio_file_to_f32_path(path.as_path(), quota)
}

/// 指定オプションで `f32` サンプル列を AIFF / AIFF-C バイト列へ符号化します。
#[cfg(feature = "codec-aiff")]
pub fn encode_aiff_bytes_with_options(
    interleaved: &[f32],
    options: &AiffEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_aiff_bytes_f32(interleaved, options).map_err(map_codec_error)
}

#[cfg(all(feature = "codec-aiff", feature = "fs"))]
fn write_aiff_file_with_options_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &AiffEncodeOptions,
) -> Result<(), AudioError> {
    write_aiff_file_f32(path, interleaved, options).map_err(map_codec_error)
}

/// 指定オプションで `f32` サンプル列を AIFF / AIFF-C ファイルへ書き出します。
#[cfg(all(feature = "codec-aiff", feature = "fs"))]
pub fn write_aiff_file_with_options(
    path: impl AsPath,
    interleaved: &[f32],
    options: &AiffEncodeOptions,
) -> Result<(), AudioError> {
    write_aiff_file_with_options_path(path.as_path(), interleaved, options)
}

/// 指定オプションで `f32` サンプル列を AU / SND バイト列へ符号化します。
#[cfg(feature = "codec-au")]
pub fn encode_au_bytes_with_options(
    interleaved: &[f32],
    options: &AuEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_au_bytes_f32(interleaved, options).map_err(map_codec_error)
}

#[cfg(all(feature = "codec-au", feature = "fs"))]
fn write_au_file_with_options_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &AuEncodeOptions,
) -> Result<(), AudioError> {
    write_au_file_f32(path, interleaved, options).map_err(map_codec_error)
}

/// 指定オプションで `f32` サンプル列を AU / SND ファイルへ書き出します。
#[cfg(all(feature = "codec-au", feature = "fs"))]
pub fn write_au_file_with_options(
    path: impl AsPath,
    interleaved: &[f32],
    options: &AuEncodeOptions,
) -> Result<(), AudioError> {
    write_au_file_with_options_path(path.as_path(), interleaved, options)
}

/// FLAC バイト列を `AudioQuota` 防御付きで全フレーム `f32` へ復号します。
#[cfg(feature = "codec-flac")]
pub fn decode_flac_bytes_to_f32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_flac_bytes_f32(data, &cq).map_err(map_codec_error)
}

/// FLAC バイト列を `AudioQuota` 防御付きで生の符号付き真値 `i32` へ可逆復号します。
#[cfg(feature = "codec-flac")]
pub fn decode_flac_bytes_to_i32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(FlacStreamInfo, Vec<i32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_flac_i32(data, &cq).map_err(map_codec_error)
}

#[cfg(all(feature = "codec-flac", feature = "fs"))]
fn decode_flac_file_to_f32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_flac_file_f32(path, &cq).map_err(map_codec_error)
}

/// FLAC ファイルを `AudioQuota` 防御付きで全フレーム `f32` へ復号します。
#[cfg(all(feature = "codec-flac", feature = "fs"))]
pub fn decode_flac_file_to_f32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_flac_file_to_f32_path(path.as_path(), quota)
}

#[cfg(all(feature = "codec-flac", feature = "fs"))]
fn decode_flac_file_to_i32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(FlacStreamInfo, Vec<i32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_flac_file_i32(path, &cq).map_err(map_codec_error)
}

/// FLAC ファイルを `AudioQuota` 防御付きで生の符号付き真値 `i32` へ可逆復号します。
#[cfg(all(feature = "codec-flac", feature = "fs"))]
pub fn decode_flac_file_to_i32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(FlacStreamInfo, Vec<i32>), AudioError> {
    decode_flac_file_to_i32_path(path.as_path(), quota)
}

/// 指定オプションで `f32` サンプル列を FLAC バイト列へ符号化します。
#[cfg(feature = "codec-flac")]
pub fn encode_flac_bytes_with_options(
    interleaved: &[f32],
    options: &FlacEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_flac_bytes_f32(interleaved, options).map_err(map_codec_error)
}

/// 指定オプションで宣言ビット深度の右詰め生 `i32` サンプル列を FLAC バイト列へ可逆符号化します。
#[cfg(feature = "codec-flac")]
pub fn encode_flac_i32_with_options(
    interleaved_raw: &[i32],
    options: &FlacEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_flac_i32(interleaved_raw, options).map_err(map_codec_error)
}

#[cfg(all(feature = "codec-flac", feature = "fs"))]
fn write_flac_file_with_options_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &FlacEncodeOptions,
) -> Result<(), AudioError> {
    write_flac_file_f32(path, interleaved, options).map_err(map_codec_error)
}

/// 指定オプションで `f32` サンプル列を FLAC ファイルへ書き出します。
#[cfg(all(feature = "codec-flac", feature = "fs"))]
pub fn write_flac_file_with_options(
    path: impl AsPath,
    interleaved: &[f32],
    options: &FlacEncodeOptions,
) -> Result<(), AudioError> {
    write_flac_file_with_options_path(path.as_path(), interleaved, options)
}

#[cfg(all(feature = "codec-flac", feature = "fs"))]
fn write_flac_i32_file_with_options_path(
    path: Path<'_>,
    interleaved_raw: &[i32],
    options: &FlacEncodeOptions,
) -> Result<(), AudioError> {
    write_flac_file_i32(path, interleaved_raw, options).map_err(map_codec_error)
}

/// 指定オプションで宣言ビット深度の右詰め生 `i32` サンプル列を FLAC ファイルへ可逆書き出しします。
#[cfg(all(feature = "codec-flac", feature = "fs"))]
pub fn write_flac_i32_file_with_options(
    path: impl AsPath,
    interleaved_raw: &[i32],
    options: &FlacEncodeOptions,
) -> Result<(), AudioError> {
    write_flac_i32_file_with_options_path(path.as_path(), interleaved_raw, options)
}

/// 指定オプションで `f32` サンプル列を QOA バイト列へ符号化します。
#[cfg(feature = "codec-qoa")]
pub fn encode_qoa_bytes_with_options(
    interleaved: &[f32],
    options: &QoaEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_qoa_bytes_f32(interleaved, options).map_err(map_codec_error)
}

#[cfg(all(feature = "codec-qoa", feature = "fs"))]
fn write_qoa_file_with_options_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &QoaEncodeOptions,
) -> Result<(), AudioError> {
    write_qoa_file_f32(path, interleaved, options).map_err(map_codec_error)
}

/// 指定オプションで `f32` サンプル列を QOA ファイルへ書き出します。
#[cfg(all(feature = "codec-qoa", feature = "fs"))]
pub fn write_qoa_file_with_options(
    path: impl AsPath,
    interleaved: &[f32],
    options: &QoaEncodeOptions,
) -> Result<(), AudioError> {
    write_qoa_file_with_options_path(path.as_path(), interleaved, options)
}

/// 指定オプションで `f32` サンプル列を WAV / RF64 / Wave64 バイト列へ符号化します。
#[cfg(feature = "codec-wav")]
pub fn encode_wav_bytes_with_options(
    interleaved: &[f32],
    options: &WavEncodeOptions,
) -> Result<Vec<u8>, AudioError> {
    encode_wav_bytes_f32(interleaved, options).map_err(map_codec_error)
}

#[cfg(all(feature = "codec-wav", feature = "fs"))]
fn write_wav_file_with_options_path(
    path: Path<'_>,
    interleaved: &[f32],
    options: &WavEncodeOptions,
) -> Result<(), AudioError> {
    write_wav_file_f32(path, interleaved, options).map_err(map_codec_error)
}

/// 指定オプションで `f32` サンプル列を WAV / RF64 / Wave64 ファイルへ書き出します。
#[cfg(all(feature = "codec-wav", feature = "fs"))]
pub fn write_wav_file_with_options(
    path: impl AsPath,
    interleaved: &[f32],
    options: &WavEncodeOptions,
) -> Result<(), AudioError> {
    write_wav_file_with_options_path(path.as_path(), interleaved, options)
}

/// Ogg バイト列の BOS ページを `AudioQuota` 防御付きで検査します。
#[cfg(feature = "codec-ogg")]
pub fn probe_ogg_bytes_with_quota(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<OggBosInfo, AudioError> {
    let cq = quota_to_codec_quota(quota);
    probe_ogg_bytes(data, &cq).map_err(map_codec_error)
}

/// Ogg バイト列をデマルチプレクスし、主 BOS 情報と全パケット列を返します。
#[cfg(feature = "codec-ogg")]
pub fn demux_ogg_bytes_with_quota(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(OggBosInfo, Vec<OggPacket>), AudioError> {
    let options = OggDemuxOptions::new().with_quota(quota_to_codec_quota(quota));
    demux_ogg_bytes(data, &options).map_err(map_codec_error)
}

/// BOS・ヘッダ群・データパケット列をインメモリ Ogg バイト列へマルチプレクスします。
#[cfg(feature = "codec-ogg")]
pub fn mux_ogg_bytes_with_options(
    bos_payload: &[u8],
    header_packets: &[&[u8]],
    data_packets: &[(&[u8], i64)],
    options: &OggMuxOptions,
) -> Result<Vec<u8>, AudioError> {
    mux_ogg_bytes(bos_payload, header_packets, data_packets, options).map_err(map_codec_error)
}

#[cfg(all(feature = "codec-ogg", feature = "fs"))]
fn probe_ogg_file_with_quota_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<OggBosInfo, AudioError> {
    let cq = quota_to_codec_quota(quota);
    probe_ogg_file(path, &cq).map_err(map_codec_error)
}

/// Ogg ファイルの BOS ページを `AudioQuota` 防御付きで検査します。
#[cfg(all(feature = "codec-ogg", feature = "fs"))]
pub fn probe_ogg_file_with_quota(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<OggBosInfo, AudioError> {
    probe_ogg_file_with_quota_path(path.as_path(), quota)
}

#[cfg(all(feature = "codec-ogg", feature = "fs"))]
fn demux_ogg_file_with_quota_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(OggBosInfo, Vec<OggPacket>), AudioError> {
    let options = OggDemuxOptions::new().with_quota(quota_to_codec_quota(quota));
    demux_ogg_file(path, &options).map_err(map_codec_error)
}

/// Ogg ファイルをデマルチプレクスし、主 BOS 情報と全パケット列を返します。
#[cfg(all(feature = "codec-ogg", feature = "fs"))]
pub fn demux_ogg_file_with_quota(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(OggBosInfo, Vec<OggPacket>), AudioError> {
    demux_ogg_file_with_quota_path(path.as_path(), quota)
}

#[cfg(all(feature = "codec-ogg", feature = "fs"))]
fn write_ogg_file_with_options_path(
    path: Path<'_>,
    bos_payload: &[u8],
    header_packets: &[&[u8]],
    data_packets: &[(&[u8], i64)],
    options: &OggMuxOptions,
) -> Result<(), AudioError> {
    write_ogg_file(path, bos_payload, header_packets, data_packets, options)
        .map_err(map_codec_error)
}

/// BOS・ヘッダ群・データパケット列を `.ogg` ファイルへ書き出します。
#[cfg(all(feature = "codec-ogg", feature = "fs"))]
pub fn write_ogg_file_with_options(
    path: impl AsPath,
    bos_payload: &[u8],
    header_packets: &[&[u8]],
    data_packets: &[(&[u8], i64)],
    options: &OggMuxOptions,
) -> Result<(), AudioError> {
    write_ogg_file_with_options_path(
        path.as_path(),
        bos_payload,
        header_packets,
        data_packets,
        options,
    )
}

/// Ogg Vorbis バイト列を `AudioQuota` 防御付きで全フレーム `f32` へ復号します。
#[cfg(feature = "codec-vorbis")]
pub fn decode_vorbis_bytes_to_f32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_vorbis_bytes_f32(data, &cq).map_err(map_codec_error)
}

/// Ogg Vorbis バイト列を `AudioQuota` 防御・ループタグ情報付きで全フレーム `f32` へ復号します。
#[cfg(feature = "codec-vorbis")]
pub fn decode_vorbis_bytes_with_loop(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<VorbisDecodedAudio<f32>, AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_vorbis_bytes_f32_with_loop(data, &cq).map_err(map_codec_error)
}

#[cfg(all(feature = "codec-vorbis", feature = "fs"))]
fn decode_vorbis_file_to_f32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_vorbis_file_f32(path, &cq).map_err(map_codec_error)
}

/// Ogg Vorbis ファイルを `AudioQuota` 防御付きで全フレーム `f32` へ復号します。
#[cfg(all(feature = "codec-vorbis", feature = "fs"))]
pub fn decode_vorbis_file_to_f32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_vorbis_file_to_f32_path(path.as_path(), quota)
}

#[cfg(all(feature = "codec-vorbis", feature = "fs"))]
fn decode_vorbis_file_with_loop_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<VorbisDecodedAudio<f32>, AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_vorbis_file_f32_with_loop(path, &cq).map_err(map_codec_error)
}

/// Ogg Vorbis ファイルを `AudioQuota` 防御・ループタグ情報付きで全フレーム `f32` へ復号します。
#[cfg(all(feature = "codec-vorbis", feature = "fs"))]
pub fn decode_vorbis_file_with_loop(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<VorbisDecodedAudio<f32>, AudioError> {
    decode_vorbis_file_with_loop_path(path.as_path(), quota)
}

/// Ogg Opus バイト列を `AudioQuota` 防御付きで全フレーム `f32`（48 kHz）へ復号します。
#[cfg(feature = "codec-opus")]
pub fn decode_opus_bytes_to_f32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_opus_bytes_f32(data, &cq).map_err(map_codec_error)
}

/// Ogg Opus バイト列を `AudioQuota` 防御・ループタグ情報付きで全フレーム `f32`（48 kHz）へ復号します。
#[cfg(feature = "codec-opus")]
pub fn decode_opus_bytes_with_loop(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<OpusDecodedAudio<f32>, AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_opus_bytes_f32_with_loop(data, &cq).map_err(map_codec_error)
}

#[cfg(all(feature = "codec-opus", feature = "fs"))]
fn decode_opus_file_to_f32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_opus_file_f32(path, &cq).map_err(map_codec_error)
}

/// Ogg Opus ファイルを `AudioQuota` 防御付きで全フレーム `f32`（48 kHz）へ復号します。
#[cfg(all(feature = "codec-opus", feature = "fs"))]
pub fn decode_opus_file_to_f32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_opus_file_to_f32_path(path.as_path(), quota)
}

#[cfg(all(feature = "codec-opus", feature = "fs"))]
fn decode_opus_file_with_loop_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<OpusDecodedAudio<f32>, AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_opus_file_f32_with_loop(path, &cq).map_err(map_codec_error)
}

/// Ogg Opus ファイルを `AudioQuota` 防御・ループタグ情報付きで全フレーム `f32`（48 kHz）へ復号します。
#[cfg(all(feature = "codec-opus", feature = "fs"))]
pub fn decode_opus_file_with_loop(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<OpusDecodedAudio<f32>, AudioError> {
    decode_opus_file_with_loop_path(path.as_path(), quota)
}

/// インターリーブ `f32` PCM を既定オプションで Ogg Opus バイト列へ符号化します。
#[cfg(feature = "codec-opus")]
pub fn encode_opus_bytes(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    let opts = OggOpusEncodeOptions::new();
    encode_opus_bytes_with_options(interleaved, sample_rate, channels, &opts, quota)
}

/// インターリーブ `f32` PCM を指定オプションで Ogg Opus バイト列へ符号化します。
#[cfg(feature = "codec-opus")]
pub fn encode_opus_bytes_with_options(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &OggOpusEncodeOptions,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    let cq = quota_to_codec_quota(quota);
    encode_opus_bytes_f32(interleaved, sample_rate, channels, options, &cq).map_err(map_codec_error)
}

#[cfg(all(feature = "codec-opus", feature = "fs"))]
fn write_opus_file_with_options_path(
    path: Path<'_>,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &OggOpusEncodeOptions,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let cq = quota_to_codec_quota(quota);
    write_opus_file_f32(path, interleaved, sample_rate, channels, options, &cq)
        .map_err(map_codec_error)
}

/// インターリーブ `f32` PCM を既定オプションで Ogg Opus ファイルへ書き出します。
#[cfg(all(feature = "codec-opus", feature = "fs"))]
pub fn encode_opus_file(
    path: impl AsPath,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let opts = OggOpusEncodeOptions::new();
    write_opus_file_with_options_path(
        path.as_path(),
        interleaved,
        sample_rate,
        channels,
        &opts,
        quota,
    )
}

/// インターリーブ `f32` PCM を指定オプションで Ogg Opus ファイルへ書き出します。
#[cfg(all(feature = "codec-opus", feature = "fs"))]
pub fn write_opus_file_with_options(
    path: impl AsPath,
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    options: &OggOpusEncodeOptions,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_opus_file_with_options_path(
        path.as_path(),
        interleaved,
        sample_rate,
        channels,
        options,
        quota,
    )
}

/// MP3 バイト列を `AudioQuota` 防御付きで全フレーム `f32` へ復号します。
#[cfg(feature = "codec-mp3")]
pub fn decode_mp3_bytes_to_f32(
    data: &[u8],
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_mp3_bytes_f32(data, &cq).map_err(map_codec_error)
}

/// MP3 バイト列を `AudioQuota` 防御・ギャップレス情報付きで全フレーム `f32` へ復号します。
#[cfg(feature = "codec-mp3")]
pub fn decode_mp3_bytes_with_gapless(
    data: &[u8],
    gapless_trim: bool,
    quota: &AudioQuota,
) -> Result<Mp3DecodedAudio<f32>, AudioError> {
    let opts = Mp3DecodeOptions::new()
        .with_gapless_trim(gapless_trim)
        .with_quota(quota_to_codec_quota(quota));
    decode_mp3_bytes_f32_with_gapless(data, &opts).map_err(map_codec_error)
}

#[cfg(all(feature = "codec-mp3", feature = "fs"))]
fn decode_mp3_file_to_f32_path(
    path: Path<'_>,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    let cq = quota_to_codec_quota(quota);
    decode_mp3_file_f32(path, &cq).map_err(map_codec_error)
}

/// MP3 ファイルを `AudioQuota` 防御付きで全フレーム `f32` へ復号します。
#[cfg(all(feature = "codec-mp3", feature = "fs"))]
pub fn decode_mp3_file_to_f32(
    path: impl AsPath,
    quota: &AudioQuota,
) -> Result<(AudioStreamInfo, Vec<f32>), AudioError> {
    decode_mp3_file_to_f32_path(path.as_path(), quota)
}

#[cfg(all(feature = "codec-mp3", feature = "fs"))]
fn decode_mp3_file_with_gapless_path(
    path: Path<'_>,
    gapless_trim: bool,
    quota: &AudioQuota,
) -> Result<Mp3DecodedAudio<f32>, AudioError> {
    let opts = Mp3DecodeOptions::new()
        .with_gapless_trim(gapless_trim)
        .with_quota(quota_to_codec_quota(quota));
    decode_mp3_file_f32_with_gapless(path, &opts).map_err(map_codec_error)
}

/// MP3 ファイルを `AudioQuota` 防御・ギャップレス情報付きで全フレーム `f32` へ復号します。
#[cfg(all(feature = "codec-mp3", feature = "fs"))]
pub fn decode_mp3_file_with_gapless(
    path: impl AsPath,
    gapless_trim: bool,
    quota: &AudioQuota,
) -> Result<Mp3DecodedAudio<f32>, AudioError> {
    decode_mp3_file_with_gapless_path(path.as_path(), gapless_trim, quota)
}

/// `AudioDecoder` からヒープ確保ゼロの固定長スタックチャンク経由で `AudioOutputStream` へ供給します。
pub fn pump_decoder_to_stream(
    decoder: &mut dyn AudioDecoder,
    stream: &mut AudioOutputStream,
    max_frames: usize,
) -> Result<usize, AudioError> {
    let dec_ch = decoder.stream_info().channels;
    if dec_ch != stream.app_format().channels() {
        return Err(AudioError::new(
            AudioErrorKind::InvalidChannelCount,
            "デコーダ出力チャンネル数と出力ストリームのアプリ側チャンネル数が一致しません",
        ));
    }
    let ch = dec_ch as usize;
    if ch == 0 || max_frames == 0 {
        return Ok(0);
    }
    let max_batch_frames = PUMP_DECODER_STACK_SAMPLES / ch;
    if max_batch_frames == 0 {
        return Err(AudioError::from_kind(AudioErrorKind::InvalidChannelCount));
    }
    let mut scratch = [0.0f32; PUMP_DECODER_STACK_SAMPLES];
    let mut remaining = stream.available_write_frames().min(max_frames);
    let mut total_written = 0usize;

    while remaining > 0 {
        let batch_frames = remaining.min(max_batch_frames);
        let batch_samples = batch_frames.saturating_mul(ch);
        let Some(slice) = scratch.get_mut(..batch_samples) else {
            return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
        };
        let decoded = decoder.decode_frames_f32(slice).map_err(map_codec_error)?;
        if decoded == 0 {
            break;
        }
        let valid_samples = decoded.saturating_mul(ch);
        let Some(valid) = slice.get(..valid_samples) else {
            return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
        };
        let written = stream.write_frames_f32(valid)?;
        total_written = total_written.saturating_add(written);
        if written < decoded {
            break;
        }
        remaining = remaining.saturating_sub(decoded);
    }
    Ok(total_written)
}

/// 現在の滞留フレーム数が目標値に満たない場合、不足分を `AudioDecoder` から自動補充します。
pub fn fill_stream_from_decoder(
    decoder: &mut dyn AudioDecoder,
    stream: &mut AudioOutputStream,
    target_buffered_frames: usize,
) -> Result<usize, AudioError> {
    if decoder.stream_info().channels != stream.app_format().channels() {
        return Err(AudioError::new(
            AudioErrorKind::InvalidChannelCount,
            "デコーダ出力チャンネル数と出力ストリームのアプリ側チャンネル数が一致しません",
        ));
    }
    let buffered = stream.buffered_frames();
    if buffered >= target_buffered_frames {
        return Ok(0);
    }
    let deficit = target_buffered_frames.saturating_sub(buffered);
    pump_decoder_to_stream(decoder, stream, deficit)
}
