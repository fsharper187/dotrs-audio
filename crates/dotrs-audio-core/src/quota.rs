use crate::error::{AudioError, AudioErrorKind};

/// オーディオ処理全体のリソース上限設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioQuota {
    max_sample_rate: u32,
    max_channels: u16,
    max_ring_buffer_frames: usize,
    max_wav_bytes: usize,
    max_mixer_voices: usize,
    max_mixer_patches: usize,
    max_mixer_clips: usize,
    max_clip_samples: usize,
    max_mixer_command_capacity: usize,
}

impl Default for AudioQuota {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioQuota {
    /// 既定の上限値（384 kHz / 8ch / 1,048,576 フレーム / 256 MiB / ミキサー上限群）で構築します。
    pub const fn new() -> Self {
        Self {
            max_sample_rate: 384_000,
            max_channels: 8,
            max_ring_buffer_frames: 1_048_576,
            max_wav_bytes: 268_435_456,
            max_mixer_voices: 128,
            max_mixer_patches: 1_024,
            max_mixer_clips: 1_024,
            max_clip_samples: 33_554_432,
            max_mixer_command_capacity: 16_384,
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

    /// ミキサーの最大ボイス数を設定します。
    pub const fn with_max_mixer_voices(mut self, max_mixer_voices: usize) -> Self {
        self.max_mixer_voices = max_mixer_voices;
        self
    }

    /// ミキサーの最大パッチ登録数を設定します。
    pub const fn with_max_mixer_patches(mut self, max_mixer_patches: usize) -> Self {
        self.max_mixer_patches = max_mixer_patches;
        self
    }

    /// ミキサーの最大 PCM クリップ登録数を設定します。
    pub const fn with_max_mixer_clips(mut self, max_mixer_clips: usize) -> Self {
        self.max_mixer_clips = max_mixer_clips;
        self
    }

    /// 単一 PCM クリップの最大サンプル数を設定します。
    pub const fn with_max_clip_samples(mut self, max_clip_samples: usize) -> Self {
        self.max_clip_samples = max_clip_samples;
        self
    }

    /// ミキサーコマンドキューの最大容量を設定します。
    pub const fn with_max_mixer_command_capacity(
        mut self,
        max_mixer_command_capacity: usize,
    ) -> Self {
        self.max_mixer_command_capacity = max_mixer_command_capacity;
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

    /// ミキサーの最大ボイス数を返します。
    pub const fn max_mixer_voices(&self) -> usize {
        self.max_mixer_voices
    }

    /// ミキサーの最大パッチ登録数を返します。
    pub const fn max_mixer_patches(&self) -> usize {
        self.max_mixer_patches
    }

    /// ミキサーの最大 PCM クリップ登録数を返します。
    pub const fn max_mixer_clips(&self) -> usize {
        self.max_mixer_clips
    }

    /// 単一 PCM クリップの最大サンプル数を返します。
    pub const fn max_clip_samples(&self) -> usize {
        self.max_clip_samples
    }

    /// ミキサーコマンドキューの最大容量を返します。
    pub const fn max_mixer_command_capacity(&self) -> usize {
        self.max_mixer_command_capacity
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

    /// ミキサーボイス数がクォータ以内かを検証します。
    pub const fn validate_mixer_voices(&self, voices: usize) -> Result<(), AudioError> {
        if voices > self.max_mixer_voices {
            return Err(AudioError::new(
                AudioErrorKind::QuotaExceeded,
                "ミキサーのボイス数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// ミキサーのパッチ登録数がクォータ以内かを検証します。
    pub const fn validate_mixer_patches(&self, patches: usize) -> Result<(), AudioError> {
        if patches > self.max_mixer_patches {
            return Err(AudioError::new(
                AudioErrorKind::QuotaExceeded,
                "ミキサーのパッチ登録数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// ミキサーの PCM クリップ登録数がクォータ以内かを検証します。
    pub const fn validate_mixer_clips(&self, clips: usize) -> Result<(), AudioError> {
        if clips > self.max_mixer_clips {
            return Err(AudioError::new(
                AudioErrorKind::QuotaExceeded,
                "ミキサーのクリップ登録数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// PCM クリップのサンプル数が妥当かつクォータ以内かを検証します。
    pub const fn validate_clip_samples(&self, samples: usize) -> Result<(), AudioError> {
        if samples == 0 {
            return Err(AudioError::new(
                AudioErrorKind::InvalidDataLength,
                "PCM クリップのサンプル数は 1 以上である必要があります",
            ));
        }
        if samples > self.max_clip_samples {
            return Err(AudioError::new(
                AudioErrorKind::QuotaExceeded,
                "PCM クリップのサンプル数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// ミキサーコマンドキュー容量が妥当かつクォータ以内かを検証します。
    pub const fn validate_mixer_command_capacity(&self, capacity: usize) -> Result<(), AudioError> {
        if capacity == 0 {
            return Err(AudioError::new(
                AudioErrorKind::InvalidParameter,
                "ミキサーコマンドキュー容量は 1 以上である必要があります",
            ));
        }
        if capacity > self.max_mixer_command_capacity {
            return Err(AudioError::new(
                AudioErrorKind::QuotaExceeded,
                "ミキサーコマンドキュー容量がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }
}
