use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, File, Path};

use crate::error::{AudioError, AudioErrorKind};
use crate::format::sample_f32_to_i16;
use crate::quota::AudioQuota;
use crate::safety::sanitize_sample_f32;

const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;

fn validate_wav_geometry(
    sample_count: usize,
    sample_rate: u32,
    channels: u16,
    bytes_per_sample: usize,
    header_bytes: usize,
    quota: &AudioQuota,
) -> Result<(usize, usize, u32, u32, u32, u16), AudioError> {
    quota.validate_sample_rate(sample_rate)?;
    quota.validate_channels(channels)?;

    let ch = channels as usize;
    if sample_count % ch != 0 {
        return Err(AudioError::from_kind(AudioErrorKind::InvalidDataLength));
    }
    let frames = sample_count / ch;
    let block_align_usize = ch
        .checked_mul(bytes_per_sample)
        .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    let block_align = u16::try_from(block_align_usize)
        .map_err(|_| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    let byte_rate = sample_rate
        .checked_mul(block_align as u32)
        .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    let data_bytes = sample_count
        .checked_mul(bytes_per_sample)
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

    Ok((
        frames,
        total_bytes,
        riff_size,
        data_size,
        byte_rate,
        block_align,
    ))
}

fn push_pcm16_header(
    out: &mut Vec<u8>,
    riff_size: u32,
    sample_rate: u32,
    channels: u16,
    byte_rate: u32,
    block_align: u16,
    data_size: u32,
) {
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
}

/// 16-bit LPCM（`0x0001`）の最小非圧縮 RIFF WAVE バイト列を生成します。
pub fn encode_wav_pcm16(
    samples: &[i16],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    const HEADER_BYTES: usize = 44;
    let (_, total_bytes, riff_size, data_size, byte_rate, block_align) =
        validate_wav_geometry(samples.len(), sample_rate, channels, 2, HEADER_BYTES, quota)?;
    let mut out = Vec::with_capacity(total_bytes);
    push_pcm16_header(
        &mut out,
        riff_size,
        sample_rate,
        channels,
        byte_rate,
        block_align,
        data_size,
    );
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    Ok(out)
}

/// `f32` サンプル列をサニタイズ・決定論量子化して 16-bit LPCM WAVE バイト列を生成します。
pub fn encode_wav_pcm16_from_f32(
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    const HEADER_BYTES: usize = 44;
    let (_, total_bytes, riff_size, data_size, byte_rate, block_align) =
        validate_wav_geometry(samples.len(), sample_rate, channels, 2, HEADER_BYTES, quota)?;
    let mut out = Vec::with_capacity(total_bytes);
    push_pcm16_header(
        &mut out,
        riff_size,
        sample_rate,
        channels,
        byte_rate,
        block_align,
        data_size,
    );
    for &s in samples {
        out.extend_from_slice(&sample_f32_to_i16(s).to_le_bytes());
    }
    Ok(out)
}

/// 32-bit IEEE Float（`0x0003`、`fact` チャンク付き）の RIFF WAVE バイト列を生成します。
pub fn encode_wav_f32(
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    const HEADER_BYTES: usize = 58;
    let (frames, total_bytes, riff_size, data_size, byte_rate, block_align) =
        validate_wav_geometry(samples.len(), sample_rate, channels, 4, HEADER_BYTES, quota)?;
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
    for &s in samples {
        let clean = sanitize_sample_f32(s);
        out.extend_from_slice(&clean.to_bits().to_le_bytes());
    }
    Ok(out)
}

#[cfg(feature = "fs")]
fn write_bytes_to_path(path: Path<'_>, bytes: &[u8]) -> Result<(), AudioError> {
    File::write_all_bytes(path, bytes).map_err(|_| {
        AudioError::new(
            AudioErrorKind::IoError,
            "WAV ファイルの書き出しに失敗しました",
        )
    })
}

#[cfg(feature = "fs")]
fn write_wav_pcm16_path(
    path: Path<'_>,
    samples: &[i16],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let bytes = encode_wav_pcm16(samples, sample_rate, channels, quota)?;
    write_bytes_to_path(path, &bytes)
}

#[cfg(feature = "fs")]
fn write_wav_pcm16_from_f32_path(
    path: Path<'_>,
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let bytes = encode_wav_pcm16_from_f32(samples, sample_rate, channels, quota)?;
    write_bytes_to_path(path, &bytes)
}

#[cfg(feature = "fs")]
fn write_wav_f32_path(
    path: Path<'_>,
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let bytes = encode_wav_f32(samples, sample_rate, channels, quota)?;
    write_bytes_to_path(path, &bytes)
}

/// 16-bit LPCM WAVE をファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wav_pcm16_file(
    path: impl AsPath,
    samples: &[i16],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_wav_pcm16_path(path.as_path(), samples, sample_rate, channels, quota)
}

/// `f32` サンプル列から 16-bit LPCM WAVE をファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wav_pcm16_from_f32_file(
    path: impl AsPath,
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_wav_pcm16_from_f32_path(path.as_path(), samples, sample_rate, channels, quota)
}

/// 32-bit IEEE Float WAVE をファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_wav_f32_file(
    path: impl AsPath,
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_wav_f32_path(path.as_path(), samples, sample_rate, channels, quota)
}
