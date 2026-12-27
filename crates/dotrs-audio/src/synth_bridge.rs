use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, File, Path};
use dotrs_audio_core::{
    AudioError, AudioErrorKind, AudioQuota, encode_wav_f32, encode_wav_pcm16_from_f32,
};
use dotrs_audio_synth::{
    MmlParseError, SynthError, SynthErrorKind, SynthPatch, SynthSource, render_sfx_interleaved,
};

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAV_CHUNK_SAMPLES: usize = 512;

/// `SynthError` を `AudioError` へ変換する拡張トレイトです（孤児ルール回避用）。
pub trait IntoAudioError {
    /// `AudioError` へ変換します。
    fn into_audio_error(self) -> AudioError;
}

impl IntoAudioError for AudioError {
    fn into_audio_error(self) -> AudioError {
        self
    }
}

impl IntoAudioError for SynthError {
    fn into_audio_error(self) -> AudioError {
        map_synth_error(self)
    }
}

impl IntoAudioError for MmlParseError {
    fn into_audio_error(self) -> AudioError {
        map_mml_error(self)
    }
}

/// `MmlParseError` を元の日本語メッセージを保持したまま `AudioError` へ変換します。
pub const fn map_mml_error(err: MmlParseError) -> AudioError {
    let kind = if err.is_limit_exceeded() {
        AudioErrorKind::SequencerLimitExceeded
    } else {
        AudioErrorKind::MmlSyntaxError
    };
    AudioError::new(kind, err.kind().default_message())
}

/// `SynthError` を元の日本語メッセージを保持したまま `AudioError` へ変換します。
pub const fn map_synth_error(err: SynthError) -> AudioError {
    let kind = match err.kind() {
        SynthErrorKind::BufferAlignment => AudioErrorKind::InvalidDataLength,
        SynthErrorKind::DataTooLarge => AudioErrorKind::QuotaExceeded,
        SynthErrorKind::InvalidChannelCount => AudioErrorKind::InvalidChannelCount,
        SynthErrorKind::InvalidFrequency => AudioErrorKind::InvalidFrequency,
        SynthErrorKind::InvalidNote => AudioErrorKind::InvalidNote,
        SynthErrorKind::InvalidParameter => AudioErrorKind::InvalidParameter,
        SynthErrorKind::InvalidSampleRate => AudioErrorKind::InvalidSampleRate,
        SynthErrorKind::MmlSyntaxError => AudioErrorKind::MmlSyntaxError,
        SynthErrorKind::SequencerLimitExceeded => AudioErrorKind::SequencerLimitExceeded,
    };
    AudioError::new(kind, err.message())
}

fn validate_synth_wav_geometry(
    sample_rate: u32,
    channels: u16,
    frames: usize,
    bytes_per_sample: usize,
    header_bytes: usize,
    quota: &AudioQuota,
) -> Result<(usize, u32, u32, u32, u16), AudioError> {
    quota.validate_sample_rate(sample_rate)?;
    quota.validate_channels(channels)?;

    let ch = channels as usize;
    let block_align_usize = ch
        .checked_mul(bytes_per_sample)
        .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    let block_align = u16::try_from(block_align_usize)
        .map_err(|_| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    let byte_rate = sample_rate
        .checked_mul(block_align as u32)
        .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    let data_bytes = frames
        .checked_mul(block_align_usize)
        .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    let total_bytes = header_bytes
        .checked_add(data_bytes)
        .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    quota.validate_wav_bytes(total_bytes)?;

    let riff_size_usize = total_bytes
        .checked_sub(8)
        .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    let riff_size = u32::try_from(riff_size_usize)
        .map_err(|_| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    let data_size = u32::try_from(data_bytes)
        .map_err(|_| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;

    Ok((total_bytes, riff_size, data_size, byte_rate, block_align))
}

fn encode_synth_wav_pcm16_dyn(
    synth: &mut dyn SynthSource,
    frames: usize,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    const HEADER_BYTES: usize = 44;
    let sample_rate = synth.sample_rate();
    let channels = synth.channels();
    let (total_bytes, riff_size, data_size, byte_rate, block_align) =
        validate_synth_wav_geometry(sample_rate, channels, frames, 2, HEADER_BYTES, quota)?;

    let mut out = Vec::with_capacity(total_bytes);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&WAVE_FORMAT_PCM.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());

    let ch = channels as usize;
    let max_chunk_frames = WAV_CHUNK_SAMPLES / ch;
    let mut chunk_buf = [0i16; WAV_CHUNK_SAMPLES];
    let mut remaining = frames;
    while remaining > 0 {
        let batch_frames = remaining.min(max_chunk_frames);
        let batch_samples = batch_frames.saturating_mul(ch);
        let Some(slice) = chunk_buf.chunks_mut(batch_samples).next() else {
            return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
        };
        synth.render_frames_i16(slice).map_err(map_synth_error)?;
        for &s in slice.iter() {
            out.extend_from_slice(&s.to_le_bytes());
        }
        remaining = remaining.saturating_sub(batch_frames);
    }
    Ok(out)
}

fn encode_synth_wav_f32_dyn(
    synth: &mut dyn SynthSource,
    frames: usize,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    const HEADER_BYTES: usize = 58;
    let sample_rate = synth.sample_rate();
    let channels = synth.channels();
    let (total_bytes, riff_size, data_size, byte_rate, block_align) =
        validate_synth_wav_geometry(sample_rate, channels, frames, 4, HEADER_BYTES, quota)?;
    let fact_sample_length = u32::try_from(frames)
        .map_err(|_| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;

    let mut out = Vec::with_capacity(total_bytes);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&18u32.to_le_bytes());
    out.extend_from_slice(&WAVE_FORMAT_IEEE_FLOAT.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(b"fact");
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&fact_sample_length.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());

    let ch = channels as usize;
    let max_chunk_frames = WAV_CHUNK_SAMPLES / ch;
    let mut chunk_buf = [0.0f32; WAV_CHUNK_SAMPLES];
    let mut remaining = frames;
    while remaining > 0 {
        let batch_frames = remaining.min(max_chunk_frames);
        let batch_samples = batch_frames.saturating_mul(ch);
        let Some(slice) = chunk_buf.chunks_mut(batch_samples).next() else {
            return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
        };
        synth.render_frames_f32(slice).map_err(map_synth_error)?;
        for &s in slice.iter() {
            out.extend_from_slice(&s.to_bits().to_le_bytes());
        }
        remaining = remaining.saturating_sub(batch_frames);
    }
    Ok(out)
}

/// 任意の `SynthSource` から 16-bit LPCM WAVE バイト列を直接生成します（クォータ事前検証済み）。
pub fn encode_synth_wav_pcm16(
    synth: &mut impl SynthSource,
    frames: usize,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    encode_synth_wav_pcm16_dyn(synth, frames, quota)
}

/// 任意の `SynthSource` から 32-bit IEEE Float WAVE バイト列（`fact` チャンク付き）を直接生成します。
pub fn encode_synth_wav_f32(
    synth: &mut impl SynthSource,
    frames: usize,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    encode_synth_wav_f32_dyn(synth, frames, quota)
}

/// `AudioQuota` を事前検証した上でワンショット SE パッチを `f32` PCM へ描画します。
pub fn render_sfx_with_quota(
    patch: &SynthPatch,
    sample_rate: u32,
    channels: u16,
    max_frames: usize,
    quota: &AudioQuota,
) -> Result<Vec<f32>, AudioError> {
    quota.validate_sample_rate(sample_rate)?;
    quota.validate_channels(channels)?;
    let _ = validate_synth_wav_geometry(sample_rate, channels, max_frames, 4, 58, quota)?;
    render_sfx_interleaved(patch, sample_rate, channels, max_frames).map_err(map_synth_error)
}

/// `AudioQuota` を事前検証し、ワンショット SE パッチから 16-bit LPCM WAVE バイト列を生成します。
pub fn encode_sfx_wav_pcm16(
    patch: &SynthPatch,
    sample_rate: u32,
    channels: u16,
    max_frames: usize,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    quota.validate_sample_rate(sample_rate)?;
    quota.validate_channels(channels)?;
    let _ = validate_synth_wav_geometry(sample_rate, channels, max_frames, 2, 44, quota)?;
    let pcm = render_sfx_interleaved(patch, sample_rate, channels, max_frames)
        .map_err(map_synth_error)?;
    encode_wav_pcm16_from_f32(&pcm, sample_rate, channels, quota)
}

/// `AudioQuota` を事前検証し、ワンショット SE パッチから 32-bit IEEE Float WAVE バイト列を生成します。
pub fn encode_sfx_wav_f32(
    patch: &SynthPatch,
    sample_rate: u32,
    channels: u16,
    max_frames: usize,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    quota.validate_sample_rate(sample_rate)?;
    quota.validate_channels(channels)?;
    let _ = validate_synth_wav_geometry(sample_rate, channels, max_frames, 4, 58, quota)?;
    let pcm = render_sfx_interleaved(patch, sample_rate, channels, max_frames)
        .map_err(map_synth_error)?;
    encode_wav_f32(&pcm, sample_rate, channels, quota)
}

#[cfg(feature = "fs")]
fn write_synth_bytes_to_path(path: Path<'_>, bytes: &[u8]) -> Result<(), AudioError> {
    File::write_all_bytes(path, bytes).map_err(|_| {
        AudioError::new(
            AudioErrorKind::IoError,
            "シンセ WAV ファイルの書き出しに失敗しました",
        )
    })
}

#[cfg(feature = "fs")]
fn write_synth_wav_pcm16_path(
    path: Path<'_>,
    synth: &mut dyn SynthSource,
    frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let bytes = encode_synth_wav_pcm16_dyn(synth, frames, quota)?;
    write_synth_bytes_to_path(path, &bytes)
}

#[cfg(feature = "fs")]
fn write_synth_wav_f32_path(
    path: Path<'_>,
    synth: &mut dyn SynthSource,
    frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let bytes = encode_synth_wav_f32_dyn(synth, frames, quota)?;
    write_synth_bytes_to_path(path, &bytes)
}

/// 任意の `SynthSource` の波形を 16-bit LPCM WAVE ファイルへ直接書き出します。
#[cfg(feature = "fs")]
pub fn write_synth_wav_pcm16_file(
    path: impl AsPath,
    synth: &mut impl SynthSource,
    frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_synth_wav_pcm16_path(path.as_path(), synth, frames, quota)
}

/// 任意の `SynthSource` の波形を 32-bit IEEE Float WAVE ファイルへ直接書き出します。
#[cfg(feature = "fs")]
pub fn write_synth_wav_f32_file(
    path: impl AsPath,
    synth: &mut impl SynthSource,
    frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_synth_wav_f32_path(path.as_path(), synth, frames, quota)
}

#[cfg(feature = "fs")]
fn write_sfx_wav_pcm16_path(
    path: Path<'_>,
    patch: &SynthPatch,
    sample_rate: u32,
    channels: u16,
    max_frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let bytes = encode_sfx_wav_pcm16(patch, sample_rate, channels, max_frames, quota)?;
    write_synth_bytes_to_path(path, &bytes)
}

#[cfg(feature = "fs")]
fn write_sfx_wav_f32_path(
    path: Path<'_>,
    patch: &SynthPatch,
    sample_rate: u32,
    channels: u16,
    max_frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let bytes = encode_sfx_wav_f32(patch, sample_rate, channels, max_frames, quota)?;
    write_synth_bytes_to_path(path, &bytes)
}

/// ワンショット SE パッチを 16-bit LPCM WAVE ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_sfx_wav_pcm16_file(
    path: impl AsPath,
    patch: &SynthPatch,
    sample_rate: u32,
    channels: u16,
    max_frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_sfx_wav_pcm16_path(
        path.as_path(),
        patch,
        sample_rate,
        channels,
        max_frames,
        quota,
    )
}

/// ワンショット SE パッチを 32-bit IEEE Float WAVE ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_sfx_wav_f32_file(
    path: impl AsPath,
    patch: &SynthPatch,
    sample_rate: u32,
    channels: u16,
    max_frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_sfx_wav_f32_path(
        path.as_path(),
        patch,
        sample_rate,
        channels,
        max_frames,
        quota,
    )
}
