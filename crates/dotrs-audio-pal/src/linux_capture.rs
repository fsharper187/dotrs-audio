use crate::backend::{PalActiveBackend, PalBackendStatus, PalError, PalStreamFormat};
use crate::capture::{PalCaptureConfig, PalCaptureSinkFactory};

/// Linux PulseSocket / ALSA 録音バックエンド（v0.0.9 スタブ）。
pub struct LinuxCaptureBackend {
    format: PalStreamFormat,
    active_backend: PalActiveBackend,
    status: PalBackendStatus,
}

impl LinuxCaptureBackend {
    /// ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
    }

    /// 稼働バックエンド種別を返します。
    pub const fn active_backend(&self) -> PalActiveBackend {
        self.active_backend
    }

    /// 現在の稼働状態を返します。
    pub const fn status(&self) -> PalBackendStatus {
        self.status
    }

    /// 累計キャプチャ済みフレーム数を返します。
    pub const fn captured_frames(&self) -> u64 {
        0
    }

    /// 実機未実装スタブのためエラーを返します。
    pub fn read_interleaved_f32(&mut self, _out_samples: &mut [f32]) -> Result<usize, PalError> {
        Err(PalError::BackendUnavailable)
    }

    /// 一時停止要求を処理します。
    pub fn pause(&mut self) {
        if self.status == PalBackendStatus::Running {
            self.status = PalBackendStatus::Paused;
        }
    }

    /// 再開要求を処理します。
    pub fn resume(&mut self) {
        if self.status == PalBackendStatus::Paused {
            self.status = PalBackendStatus::Running;
        }
    }

    /// バックエンドを閉じます。
    pub fn close(&mut self) {
        self.status = PalBackendStatus::Closed;
    }
}

/// Linux ハードウェア録音を開きます（v0.0.10 は実機スタブのため `BackendUnavailable`）。
pub fn open_hardware_capture_with_sink(
    config: &PalCaptureConfig,
    build_sink: PalCaptureSinkFactory,
) -> Result<LinuxCaptureBackend, PalError> {
    let _ = build_sink;
    open_hardware_capture(config)
}

/// Linux ハードウェア録音を開きます（v0.0.10 は実機スタブのため `BackendUnavailable`）。
pub fn open_hardware_capture(config: &PalCaptureConfig) -> Result<LinuxCaptureBackend, PalError> {
    let fmt = config.format();
    if fmt.sample_rate() == 0 || fmt.channels() == 0 || config.buffer_frames() == 0 {
        return Err(PalError::InvalidConfig);
    }
    if fmt.sample_rate() > config.max_sample_rate() || fmt.channels() > config.max_channels() {
        return Err(PalError::QuotaExceeded);
    }
    let _drive_mode = config.linux_drive_mode();
    let _backend_policy = config.linux_backend_policy();
    let _capture_mode = config.linux_capture_mode();
    Err(PalError::BackendUnavailable)
}
