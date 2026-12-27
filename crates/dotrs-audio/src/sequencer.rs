use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, File, Path};
use dotrs_audio_core::{
    AudioError, AudioErrorKind, AudioQuota, map_frame_channels, sample_f32_to_i16,
};
use dotrs_audio_synth::{
    ChiptuneSequencer, MmlParseError, SequencerLoopMode, SequencerQuota, SongScore, SynthSequencer,
    parse_mml_song,
};

use crate::stream::AudioOutputStream;
use crate::synth_bridge::{map_mml_error, map_synth_error};

const STREAM_STACK_SAMPLES: usize = 512;
const WAV_CHUNK_SAMPLES: usize = 512;
const WAVE_FORMAT_PCM: u16 = 0x0001;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;

/// `AudioQuota` の MML / シーケンサ上限 5 項目を `SequencerQuota` へ変換します。
pub const fn quota_to_sequencer_quota(quota: &AudioQuota) -> SequencerQuota {
    SequencerQuota::new()
        .with_max_mml_source_bytes(quota.max_mml_source_bytes())
        .with_max_sequencer_tracks(quota.max_sequencer_tracks())
        .with_max_events_per_track(quota.max_events_per_track())
        .with_max_mml_loop_depth(quota.max_mml_loop_depth())
        .with_max_mml_loop_iterations(quota.max_mml_loop_iterations())
}

/// `AudioQuota` を適用して MML を解析し、`SongScore`（エラー時は `AudioError`）を返します。
pub fn parse_mml_song_with_quota(mml: &str, quota: &AudioQuota) -> Result<SongScore, AudioError> {
    parse_mml_song_detailed(mml, quota).map_err(map_mml_error)
}

/// `AudioQuota` を適用して MML を解析し、位置情報付き `MmlParseError` を保持したまま返します。
pub fn parse_mml_song_detailed(mml: &str, quota: &AudioQuota) -> Result<SongScore, MmlParseError> {
    let seq_quota = quota_to_sequencer_quota(quota);
    parse_mml_song(mml, &seq_quota)
}

/// `ChiptuneSequencer` から指定フレーム数をヒープ確保ゼロで `AudioOutputStream` へ送出します。
pub fn render_chiptune_sequencer_to_stream(
    sequencer: &mut ChiptuneSequencer,
    stream: &mut AudioOutputStream,
    frames: usize,
) -> Result<usize, AudioError> {
    if frames == 0 {
        return Ok(0);
    }
    let stream_ch = stream.app_format().channels() as usize;
    if stream_ch == 0 {
        return Err(AudioError::from_kind(AudioErrorKind::InvalidChannelCount));
    }
    let max_batch_frames = STREAM_STACK_SAMPLES / stream_ch;
    if max_batch_frames == 0 {
        return Err(AudioError::from_kind(AudioErrorKind::InvalidChannelCount));
    }

    let mut stereo_buf = [0.0f32; STREAM_STACK_SAMPLES];
    let mut out_buf = [0.0f32; STREAM_STACK_SAMPLES];
    let mut remaining = stream.available_write_frames().min(frames);
    let mut total_written = 0usize;

    while remaining > 0 {
        let batch_frames = remaining
            .min(max_batch_frames)
            .min(STREAM_STACK_SAMPLES / 2);
        let stereo_len = batch_frames.saturating_mul(2);
        let out_len = batch_frames.saturating_mul(stream_ch);
        let Some(src_slice) = stereo_buf.get_mut(..stereo_len) else {
            return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
        };
        let Some(dst_slice) = out_buf.get_mut(..out_len) else {
            return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
        };
        let _ = sequencer.render_stereo(src_slice);
        if stream_ch == 2 {
            dst_slice.copy_from_slice(src_slice);
        } else {
            for (src_frame, dst_frame) in src_slice
                .chunks_exact(2)
                .zip(dst_slice.chunks_exact_mut(stream_ch))
            {
                map_frame_channels(src_frame, dst_frame);
            }
        }
        let written = stream.write_frames_f32(dst_slice)?;
        total_written = total_written.saturating_add(written);
        if written < batch_frames {
            break;
        }
        remaining = remaining.saturating_sub(batch_frames);
    }
    Ok(total_written)
}

/// `AudioOutputStream` の空き容量分を `ChiptuneSequencer` から補充します。
pub fn fill_stream_from_chiptune_sequencer(
    sequencer: &mut ChiptuneSequencer,
    stream: &mut AudioOutputStream,
) -> Result<usize, AudioError> {
    let free = stream.available_write_frames();
    render_chiptune_sequencer_to_stream(sequencer, stream, free)
}

/// `SynthSequencer` から指定フレーム数をヒープ確保ゼロで `AudioOutputStream` へ送出します。
pub fn render_synth_sequencer_to_stream(
    sequencer: &mut SynthSequencer,
    stream: &mut AudioOutputStream,
    frames: usize,
) -> Result<usize, AudioError> {
    if frames == 0 {
        return Ok(0);
    }
    let stream_ch = stream.app_format().channels() as usize;
    if stream_ch == 0 {
        return Err(AudioError::from_kind(AudioErrorKind::InvalidChannelCount));
    }
    let max_batch_frames = STREAM_STACK_SAMPLES / stream_ch;
    if max_batch_frames == 0 {
        return Err(AudioError::from_kind(AudioErrorKind::InvalidChannelCount));
    }

    let mut stereo_buf = [0.0f32; STREAM_STACK_SAMPLES];
    let mut out_buf = [0.0f32; STREAM_STACK_SAMPLES];
    let mut remaining = stream.available_write_frames().min(frames);
    let mut total_written = 0usize;

    while remaining > 0 {
        let batch_frames = remaining
            .min(max_batch_frames)
            .min(STREAM_STACK_SAMPLES / 2);
        let stereo_len = batch_frames.saturating_mul(2);
        let out_len = batch_frames.saturating_mul(stream_ch);
        let Some(src_slice) = stereo_buf.get_mut(..stereo_len) else {
            return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
        };
        let Some(dst_slice) = out_buf.get_mut(..out_len) else {
            return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
        };
        let _ = sequencer.render_stereo(src_slice);
        if stream_ch == 2 {
            dst_slice.copy_from_slice(src_slice);
        } else {
            for (src_frame, dst_frame) in src_slice
                .chunks_exact(2)
                .zip(dst_slice.chunks_exact_mut(stream_ch))
            {
                map_frame_channels(src_frame, dst_frame);
            }
        }
        let written = stream.write_frames_f32(dst_slice)?;
        total_written = total_written.saturating_add(written);
        if written < batch_frames {
            break;
        }
        remaining = remaining.saturating_sub(batch_frames);
    }
    Ok(total_written)
}

/// `AudioOutputStream` の空き容量分を `SynthSequencer` から補充します。
pub fn fill_stream_from_synth_sequencer(
    sequencer: &mut SynthSequencer,
    stream: &mut AudioOutputStream,
) -> Result<usize, AudioError> {
    let free = stream.available_write_frames();
    render_synth_sequencer_to_stream(sequencer, stream, free)
}

enum BuiltSequencer {
    Chiptune(ChiptuneSequencer),
    Synth(SynthSequencer),
}

impl BuiltSequencer {
    fn from_score(score: SongScore, sample_rate: u32) -> Result<Self, AudioError> {
        if !score.has_chiptune_tracks() && score.has_synth_tracks() {
            let seq = SynthSequencer::create(score, sample_rate, SequencerLoopMode::Infinite)
                .map_err(map_synth_error)?;
            Ok(Self::Synth(seq))
        } else {
            let seq = ChiptuneSequencer::create(score, sample_rate, SequencerLoopMode::Infinite)
                .map_err(map_synth_error)?;
            Ok(Self::Chiptune(seq))
        }
    }

    fn render_stereo(&mut self, buf: &mut [f32]) {
        match self {
            Self::Chiptune(s) => {
                let _ = s.render_stereo(buf);
            }
            Self::Synth(s) => {
                let _ = s.render_stereo(buf);
            }
        }
    }
}

fn validate_wav_geometry(
    sample_rate: u32,
    channels: u16,
    frames: usize,
    bytes_per_sample: usize,
    header_bytes: usize,
    quota: &AudioQuota,
) -> Result<(usize, u32, u32, u32, u16), AudioError> {
    quota.validate_sample_rate(sample_rate)?;
    quota.validate_channels(channels)?;
    if channels != 1 && channels != 2 {
        return Err(AudioError::new(
            AudioErrorKind::InvalidChannelCount,
            "MML WAV 書き出しのチャンネル数は 1 または 2 のみ指定できます",
        ));
    }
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
    let riff_size = u32::try_from(
        total_bytes
            .checked_sub(8)
            .ok_or_else(|| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?,
    )
    .map_err(|_| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    let data_size = u32::try_from(data_bytes)
        .map_err(|_| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    Ok((total_bytes, riff_size, data_size, byte_rate, block_align))
}

/// MML をオフラインレンダリングし、16-bit LPCM WAVE バイト列を生成します。
pub fn encode_mml_wav_pcm16(
    mml: &str,
    sample_rate: u32,
    channels: u16,
    frames: usize,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    const HEADER_BYTES: usize = 44;
    let (total_bytes, riff_size, data_size, byte_rate, block_align) =
        validate_wav_geometry(sample_rate, channels, frames, 2, HEADER_BYTES, quota)?;
    let score = parse_mml_song_with_quota(mml, quota)?;
    let mut seq = BuiltSequencer::from_score(score, sample_rate)?;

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

    let mut stereo_buf = [0.0f32; WAV_CHUNK_SAMPLES];
    let max_chunk_frames = WAV_CHUNK_SAMPLES / 2;
    let mut remaining = frames;
    while remaining > 0 {
        let batch_frames = remaining.min(max_chunk_frames);
        let stereo_len = batch_frames.saturating_mul(2);
        let Some(slice) = stereo_buf.get_mut(..stereo_len) else {
            return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
        };
        seq.render_stereo(slice);
        if channels == 1 {
            for pair in slice.chunks_exact(2) {
                let l = pair.first().copied().unwrap_or(0.0f32);
                let r = pair.get(1).copied().unwrap_or(0.0f32);
                out.extend_from_slice(&sample_f32_to_i16(0.5f32 * (l + r)).to_le_bytes());
            }
        } else {
            for &s in slice.iter() {
                out.extend_from_slice(&sample_f32_to_i16(s).to_le_bytes());
            }
        }
        remaining = remaining.saturating_sub(batch_frames);
    }
    Ok(out)
}

/// MML をオフラインレンダリングし、32-bit IEEE Float WAVE バイト列（`fact` チャンク付き）を生成します。
pub fn encode_mml_wav_f32(
    mml: &str,
    sample_rate: u32,
    channels: u16,
    frames: usize,
    quota: &AudioQuota,
) -> Result<Vec<u8>, AudioError> {
    const HEADER_BYTES: usize = 58;
    let (total_bytes, riff_size, data_size, byte_rate, block_align) =
        validate_wav_geometry(sample_rate, channels, frames, 4, HEADER_BYTES, quota)?;
    let fact_sample_length = u32::try_from(frames)
        .map_err(|_| AudioError::from_kind(AudioErrorKind::ArithmeticOverflow))?;
    let score = parse_mml_song_with_quota(mml, quota)?;
    let mut seq = BuiltSequencer::from_score(score, sample_rate)?;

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

    let mut stereo_buf = [0.0f32; WAV_CHUNK_SAMPLES];
    let max_chunk_frames = WAV_CHUNK_SAMPLES / 2;
    let mut remaining = frames;
    while remaining > 0 {
        let batch_frames = remaining.min(max_chunk_frames);
        let stereo_len = batch_frames.saturating_mul(2);
        let Some(slice) = stereo_buf.get_mut(..stereo_len) else {
            return Err(AudioError::from_kind(AudioErrorKind::ArithmeticOverflow));
        };
        seq.render_stereo(slice);
        if channels == 1 {
            for pair in slice.chunks_exact(2) {
                let l = pair.first().copied().unwrap_or(0.0f32);
                let r = pair.get(1).copied().unwrap_or(0.0f32);
                let mono = 0.5f32 * (l + r);
                out.extend_from_slice(&mono.to_bits().to_le_bytes());
            }
        } else {
            for &s in slice.iter() {
                out.extend_from_slice(&s.to_bits().to_le_bytes());
            }
        }
        remaining = remaining.saturating_sub(batch_frames);
    }
    Ok(out)
}

#[cfg(feature = "fs")]
fn write_mml_wav_pcm16_path(
    path: Path<'_>,
    mml: &str,
    sample_rate: u32,
    channels: u16,
    frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let bytes = encode_mml_wav_pcm16(mml, sample_rate, channels, frames, quota)?;
    File::write_all_bytes(path, &bytes).map_err(|_| {
        AudioError::new(
            AudioErrorKind::IoError,
            "MML WAV ファイルの書き出しに失敗しました",
        )
    })
}

#[cfg(feature = "fs")]
fn write_mml_wav_f32_path(
    path: Path<'_>,
    mml: &str,
    sample_rate: u32,
    channels: u16,
    frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    let bytes = encode_mml_wav_f32(mml, sample_rate, channels, frames, quota)?;
    File::write_all_bytes(path, &bytes).map_err(|_| {
        AudioError::new(
            AudioErrorKind::IoError,
            "MML WAV ファイルの書き出しに失敗しました",
        )
    })
}

/// MML をオフラインレンダリングし、16-bit LPCM WAVE ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_mml_wav_pcm16_file(
    path: impl AsPath,
    mml: &str,
    sample_rate: u32,
    channels: u16,
    frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_mml_wav_pcm16_path(path.as_path(), mml, sample_rate, channels, frames, quota)
}

/// MML をオフラインレンダリングし、32-bit IEEE Float WAVE ファイルへ書き出します。
#[cfg(feature = "fs")]
pub fn write_mml_wav_f32_file(
    path: impl AsPath,
    mml: &str,
    sample_rate: u32,
    channels: u16,
    frames: usize,
    quota: &AudioQuota,
) -> Result<(), AudioError> {
    write_mml_wav_f32_path(path.as_path(), mml, sample_rate, channels, frames, quota)
}
