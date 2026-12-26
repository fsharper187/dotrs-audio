use crate::backend::{
    PalBackendStatus, PalError, PalHardwareConfig, PalSourceFactory, PalStreamFormat,
};

/// Linux 向けハードウェア出力シンク（v0.0.2 スタブ）です。
pub struct LinuxPalSink {
    format: PalStreamFormat,
    rendered_frames: u64,
    status: PalBackendStatus,
}

impl LinuxPalSink {
    /// ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
    }

    /// 現在の稼働状態を返します。
    pub const fn status(&self) -> PalBackendStatus {
        self.status
    }

    /// インターリーブ `f32` フレームを書き込みます（v0.0.2 では常に未利用可能エラー）。
    pub fn write_interleaved_f32(&mut self, _samples: &[f32]) -> Result<usize, PalError> {
        Err(PalError::BackendUnavailable)
    }

    /// 累計レンダリング済みフレーム数を返します。
    pub const fn rendered_frames(&self) -> u64 {
        self.rendered_frames
    }

    /// シンクを一時停止します。
    pub fn pause(&mut self) {
        if self.status == PalBackendStatus::Running {
            self.status = PalBackendStatus::Paused;
        }
    }

    /// シンクを再開します。
    pub fn resume(&mut self) {
        if self.status == PalBackendStatus::Paused {
            self.status = PalBackendStatus::Running;
        }
    }

    /// シンクを閉じます。
    pub fn close(&mut self) {
        self.status = PalBackendStatus::Closed;
        self.rendered_frames = self.rendered_frames.saturating_add(0);
    }
}

/// Linux ハードウェア出力を開きます（v0.0.2 ではスタブのため `BackendUnavailable` を返します）。
pub fn open_hardware_sink_with_source(
    config: &PalHardwareConfig,
    build_source: PalSourceFactory,
) -> Result<LinuxPalSink, PalError> {
    let fmt = config.format();
    if fmt.sample_rate() == 0 || fmt.channels() == 0 || config.buffer_frames() == 0 {
        return Err(PalError::InvalidConfig);
    }
    let _ = (
        config.drive_mode(),
        config.share_mode(),
        config.linux_policy(),
        config.max_sample_rate(),
        config.max_channels(),
        build_source,
    );
    Err(PalError::BackendUnavailable)
}
