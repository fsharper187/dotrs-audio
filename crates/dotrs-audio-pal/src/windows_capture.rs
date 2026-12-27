use crate::backend::{PalBackendStatus, PalError, PalShareMode, PalStreamFormat};
use crate::capture::PalCaptureConfig;

/// Windows WASAPI 録音バックエンド（v0.0.9 スタブ）。
pub struct WindowsCaptureBackend {
    format: PalStreamFormat,
    status: PalBackendStatus,
}

impl WindowsCaptureBackend {
    /// ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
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

/// Windows ハードウェア録音を開きます（v0.0.9 は実機スタブのため `BackendUnavailable`）。
pub fn open_hardware_capture(config: &PalCaptureConfig) -> Result<WindowsCaptureBackend, PalError> {
    let fmt = config.format();
    if fmt.sample_rate() == 0 || fmt.channels() == 0 || config.buffer_frames() == 0 {
        return Err(PalError::InvalidConfig);
    }
    if fmt.sample_rate() > config.max_sample_rate() || fmt.channels() > config.max_channels() {
        return Err(PalError::QuotaExceeded);
    }
    if config.windows_share_mode() == PalShareMode::Exclusive {
        return Err(PalError::UnsupportedFormat);
    }
    let _drive_mode = config.windows_drive_mode();
    let _capture_mode = config.windows_capture_mode();
    Err(PalError::BackendUnavailable)
}
