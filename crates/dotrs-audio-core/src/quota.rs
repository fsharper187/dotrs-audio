use crate::error::{AudioError, AudioErrorKind};

/// オーディオ処理全体のリソース上限設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioQuota {
    max_sample_rate: u32,
    max_channels: u16,
    max_ring_buffer_frames: usize,
    max_wav_bytes: usize,
}

impl Default for AudioQuota {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioQuota {
    /// 既定の上限値（384 kHz / 8ch / 1,048,576 フレーム / 256 MiB）で構築します。
    pub const fn new() -> Self {
        Self {
            max_sample_rate: 384_000,
            max_channels: 8,
            max_ring_buffer_frames: 1_048_576,
            max_wav_bytes: 268_435_456,
        }
    }

    /// 最大サンプルレート（Hz）を設定します。
    pub const fn with_max_sample_rate(mut self, max_sample_rate: u32) -> Self {
        self.max_sample_rate = max_sample_rate;
        self
    }

    /// 最大チャンネル数を設定します。
    pub const fn with_max_channels(mut self, max_channels: u16) -> Self {
        self.max_channels = max_channels;
        self
    }

    /// 最大リングバッファフレーム数を設定します。
    pub const fn with_max_ring_buffer_frames(mut self, max_ring_buffer_frames: usize) -> Self {
        self.max_ring_buffer_frames = max_ring_buffer_frames;
        self
    }

    /// 最大 WAV 出力バイト数を設定します。
    pub const fn with_max_wav_bytes(mut self, max_wav_bytes: usize) -> Self {
        self.max_wav_bytes = max_wav_bytes;
        self
    }

    /// 最大サンプルレート（Hz）を返します。
    pub const fn max_sample_rate(&self) -> u32 {
        self.max_sample_rate
    }

    /// 最大チャンネル数を返します。
    pub const fn max_channels(&self) -> u16 {
        self.max_channels
    }

    /// 最大リングバッファフレーム数を返します。
    pub const fn max_ring_buffer_frames(&self) -> usize {
        self.max_ring_buffer_frames
    }

    /// 最大 WAV 出力バイト数を返します。
    pub const fn max_wav_bytes(&self) -> usize {
        self.max_wav_bytes
    }

    /// サンプルレートが妥当かつクォータ以内かを検証します。
    pub const fn validate_sample_rate(&self, sample_rate: u32) -> Result<(), AudioError> {
        if sample_rate == 0 {
            return Err(AudioError::new(
                AudioErrorKind::InvalidSampleRate,
                "サンプルレートは 1 以上である必要があります",
            ));
        }
        if sample_rate > self.max_sample_rate {
            return Err(AudioError::new(
                AudioErrorKind::QuotaExceeded,
                "サンプルレートがクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// チャンネル数が妥当かつクォータ以内かを検証します。
    pub const fn validate_channels(&self, channels: u16) -> Result<(), AudioError> {
        if channels == 0 {
            return Err(AudioError::new(
                AudioErrorKind::InvalidChannelCount,
                "チャンネル数は 1 以上である必要があります",
            ));
        }
        if channels > self.max_channels {
            return Err(AudioError::new(
                AudioErrorKind::QuotaExceeded,
                "チャンネル数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// リングバッファフレーム数が妥当かつクォータ以内かを検証します。
    pub const fn validate_ring_frames(&self, frames: usize) -> Result<(), AudioError> {
        if frames == 0 {
            return Err(AudioError::new(
                AudioErrorKind::InvalidBufferFrames,
                "バッファフレーム数は 1 以上である必要があります",
            ));
        }
        if frames > self.max_ring_buffer_frames {
            return Err(AudioError::new(
                AudioErrorKind::QuotaExceeded,
                "リングバッファフレーム数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// WAV 総バイト数がクォータ以内かを検証します。
    pub const fn validate_wav_bytes(&self, total_bytes: usize) -> Result<(), AudioError> {
        if total_bytes > self.max_wav_bytes {
            return Err(AudioError::new(
                AudioErrorKind::QuotaExceeded,
                "WAV 出力サイズがクォータ上限を超過しました",
            ));
        }
        Ok(())
    }
}
