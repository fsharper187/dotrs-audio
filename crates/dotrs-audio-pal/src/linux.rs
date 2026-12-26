use crate::backend::{PalError, PalHardwareConfig, PalStreamFormat};

/// Linux 向けハードウェア出力シンク（v0.0.1 スタブ）です。
pub struct LinuxPalSink {
    format: PalStreamFormat,
    rendered_frames: u64,
}

impl LinuxPalSink {
    /// ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
    }

    /// インターリーブ `f32` フレームを書き込みます（v0.0.1 では常に未利用可能エラー）。
    pub fn write_interleaved_f32(&mut self, _samples: &[f32]) -> Result<usize, PalError> {
        Err(PalError::BackendUnavailable)
    }

    /// 累計レンダリング済みフレーム数を返します。
    pub const fn rendered_frames(&self) -> u64 {
        self.rendered_frames
    }

    /// シンクを閉じます。
    pub fn close(&mut self) {
        self.rendered_frames = self.rendered_frames.saturating_add(0);
    }
}

/// Linux ハードウェア出力を開きます（v0.0.1 ではスタブのため `BackendUnavailable` を返します）。
pub fn open_hardware_sink(config: &PalHardwareConfig) -> Result<LinuxPalSink, PalError> {
    let fmt = config.format();
    if fmt.sample_rate() == 0 || fmt.channels() == 0 || config.buffer_frames() == 0 {
        return Err(PalError::InvalidConfig);
    }
    let _ = (
        config.drive_mode(),
        config.share_mode(),
        config.linux_policy(),
    );
    Err(PalError::BackendUnavailable)
}
