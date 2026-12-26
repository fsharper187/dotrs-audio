use crate::backend::{PalError, PalHardwareConfig, PalStreamFormat};

/// Windows 向けハードウェア出力シンク（v0.0.1 スタブ）です。
pub struct WindowsPalSink {
    format: PalStreamFormat,
    rendered_frames: u64,
}

impl WindowsPalSink {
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

/// Windows ハードウェア出力を開きます（v0.0.1 ではスタブのため `BackendUnavailable` を返します）。
pub fn open_hardware_sink(config: &PalHardwareConfig) -> Result<WindowsPalSink, PalError> {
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

/// Windows のリンク監査用 cdylib で標準エントリシンボルを提供します。
#[cfg(feature = "cdylib-probe")]
#[unsafe(no_mangle)]
pub extern "system" fn _DllMainCRTStartup(
    _instance: *const core::ffi::c_void,
    _reason: u32,
    _reserved: *const core::ffi::c_void,
) -> i32 {
    1
}
