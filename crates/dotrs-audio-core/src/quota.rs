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
    max_mml_source_bytes: usize,
    max_sequencer_tracks: usize,
    max_events_per_track: usize,
    max_mml_loop_depth: usize,
    max_mml_loop_iterations: u32,
    max_capture_memory_frames: usize,
    max_device_id_bytes: usize,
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
            max_mml_source_bytes: 262_144,
            max_sequencer_tracks: 16,
            max_events_per_track: 65_536,
            max_mml_loop_depth: 8,
            max_mml_loop_iterations: 256,
            max_capture_memory_frames: 1_048_576,
            max_device_id_bytes: 512,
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

    /// MML ソースの最大バイト数を設定します。
    pub const fn with_max_mml_source_bytes(mut self, max_mml_source_bytes: usize) -> Self {
        self.max_mml_source_bytes = max_mml_source_bytes;
        self
    }

    /// シーケンサの最大トラック数を設定します。
    pub const fn with_max_sequencer_tracks(mut self, max_sequencer_tracks: usize) -> Self {
        self.max_sequencer_tracks = max_sequencer_tracks;
        self
    }

    /// 単一トラックあたりの最大イベント数を設定します。
    pub const fn with_max_events_per_track(mut self, max_events_per_track: usize) -> Self {
        self.max_events_per_track = max_events_per_track;
        self
    }

    /// MML リピート構文の最大ネスト深さを設定します。
    pub const fn with_max_mml_loop_depth(mut self, max_mml_loop_depth: usize) -> Self {
        self.max_mml_loop_depth = max_mml_loop_depth;
        self
    }

    /// 単一 MML リピート構文の最大反復回数を設定します。
    pub const fn with_max_mml_loop_iterations(mut self, max_mml_loop_iterations: u32) -> Self {
        self.max_mml_loop_iterations = max_mml_loop_iterations;
        self
    }

    /// 録音 Memory バックエンドの最大保持フレーム数を設定します。
    pub const fn with_max_capture_memory_frames(
        mut self,
        max_capture_memory_frames: usize,
    ) -> Self {
        self.max_capture_memory_frames = max_capture_memory_frames;
        self
    }

    /// デバイス ID および検索クエリの最大バイト数を設定します。
    pub const fn with_max_device_id_bytes(mut self, max_device_id_bytes: usize) -> Self {
        self.max_device_id_bytes = max_device_id_bytes;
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

    /// MML ソースの最大バイト数を返します。
    pub const fn max_mml_source_bytes(&self) -> usize {
        self.max_mml_source_bytes
    }

    /// シーケンサの最大トラック数を返します。
    pub const fn max_sequencer_tracks(&self) -> usize {
        self.max_sequencer_tracks
    }

    /// 単一トラックあたりの最大イベント数を返します。
    pub const fn max_events_per_track(&self) -> usize {
        self.max_events_per_track
    }

    /// MML リピート構文の最大ネスト深さを返します。
    pub const fn max_mml_loop_depth(&self) -> usize {
        self.max_mml_loop_depth
    }

    /// 単一 MML リピート構文の最大反復回数を返します。
    pub const fn max_mml_loop_iterations(&self) -> u32 {
        self.max_mml_loop_iterations
    }

    /// 録音 Memory バックエンドの最大保持フレーム数を返します。
    pub const fn max_capture_memory_frames(&self) -> usize {
        self.max_capture_memory_frames
    }

    /// デバイス ID および検索クエリの最大バイト数を返します。
    pub const fn max_device_id_bytes(&self) -> usize {
        self.max_device_id_bytes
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

    /// MML ソースバイト数がクォータ以内かを検証します。
    pub const fn validate_mml_source_bytes(&self, bytes: usize) -> Result<(), AudioError> {
        if bytes > self.max_mml_source_bytes {
            return Err(AudioError::new(
                AudioErrorKind::SequencerLimitExceeded,
                "MML ソースサイズがクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// シーケンサのトラック数がクォータ以内かを検証します。
    pub const fn validate_sequencer_tracks(&self, tracks: usize) -> Result<(), AudioError> {
        if tracks > self.max_sequencer_tracks {
            return Err(AudioError::new(
                AudioErrorKind::SequencerLimitExceeded,
                "シーケンサのトラック数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// 単一トラックのイベント数がクォータ以内かを検証します。
    pub const fn validate_events_per_track(&self, events: usize) -> Result<(), AudioError> {
        if events > self.max_events_per_track {
            return Err(AudioError::new(
                AudioErrorKind::SequencerLimitExceeded,
                "トラックあたりのイベント数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// MML リピートネスト深さがクォータ以内かを検証します。
    pub const fn validate_mml_loop_depth(&self, depth: usize) -> Result<(), AudioError> {
        if depth > self.max_mml_loop_depth {
            return Err(AudioError::new(
                AudioErrorKind::SequencerLimitExceeded,
                "MML リピートのネスト深さがクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// MML リピート反復回数がクォータ以内かを検証します。
    pub const fn validate_mml_loop_iterations(&self, iterations: u32) -> Result<(), AudioError> {
        if iterations == 0 {
            return Err(AudioError::new(
                AudioErrorKind::MmlSyntaxError,
                "MML リピート回数は 1 以上である必要があります",
            ));
        }
        if iterations > self.max_mml_loop_iterations {
            return Err(AudioError::new(
                AudioErrorKind::SequencerLimitExceeded,
                "MML リピート回数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// 録音 Memory バックエンドの保持フレーム数がクォータ以内かを検証します。
    pub const fn validate_capture_memory_frames(&self, frames: usize) -> Result<(), AudioError> {
        if frames > self.max_capture_memory_frames {
            return Err(AudioError::new(
                AudioErrorKind::QuotaExceeded,
                "録音メモリ入力フレーム数がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }

    /// デバイス ID または検索文字列のバイト長が妥当かつクォータ以内かを検証します。
    pub const fn validate_device_id_bytes(&self, bytes: usize) -> Result<(), AudioError> {
        if bytes == 0 {
            return Err(AudioError::new(
                AudioErrorKind::InvalidParameter,
                "デバイス識別子または検索文字列は空にできません",
            ));
        }
        if bytes > self.max_device_id_bytes {
            return Err(AudioError::new(
                AudioErrorKind::QuotaExceeded,
                "デバイス識別子または検索文字列がクォータ上限を超過しました",
            ));
        }
        Ok(())
    }
}
