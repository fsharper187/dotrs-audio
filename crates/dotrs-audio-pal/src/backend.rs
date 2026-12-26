use alloc::vec::Vec;

#[cfg(target_os = "linux")]
use crate::linux;
#[cfg(windows)]
use crate::windows;

/// プラットフォーム抽象層のサンプル形式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalSampleFormat {
    F32,
    I16,
}

/// プラットフォーム抽象層のストリーム形式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PalStreamFormat {
    sample_rate: u32,
    channels: u16,
    sample_format: PalSampleFormat,
}

impl PalStreamFormat {
    /// 新しいストリーム形式値を構築します。
    pub const fn new(sample_rate: u32, channels: u16, sample_format: PalSampleFormat) -> Self {
        Self {
            sample_rate,
            channels,
            sample_format,
        }
    }

    /// サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// サンプル形式を返します。
    pub const fn sample_format(&self) -> PalSampleFormat {
        self.sample_format
    }
}

/// 出力先バックエンド種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalTarget {
    Hardware,
    Memory,
    Null,
}

/// 出力駆動方式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalDriveMode {
    EventAsync,
    Polling,
}

/// 共有・排他モードです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalShareMode {
    Shared,
    Exclusive,
}

/// Linux 側バックエンド選択方針です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalLinuxBackendPolicy {
    PulseThenAlsa,
    AlsaThenPulse,
    PulseSocketOnly,
    AlsaOnly,
}

/// ハードウェア出力オープン設定です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PalHardwareConfig {
    format: PalStreamFormat,
    buffer_frames: usize,
    drive_mode: PalDriveMode,
    share_mode: PalShareMode,
    linux_policy: PalLinuxBackendPolicy,
}

impl PalHardwareConfig {
    /// 新しいハードウェア出力設定を構築します。
    pub const fn new(
        format: PalStreamFormat,
        buffer_frames: usize,
        drive_mode: PalDriveMode,
        share_mode: PalShareMode,
        linux_policy: PalLinuxBackendPolicy,
    ) -> Self {
        Self {
            format,
            buffer_frames,
            drive_mode,
            share_mode,
            linux_policy,
        }
    }

    /// 要求ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
    }

    /// 要求バッファフレーム数を返します。
    pub const fn buffer_frames(&self) -> usize {
        self.buffer_frames
    }

    /// 駆動方式を返します。
    pub const fn drive_mode(&self) -> PalDriveMode {
        self.drive_mode
    }

    /// 共有・排他モードを返します。
    pub const fn share_mode(&self) -> PalShareMode {
        self.share_mode
    }

    /// Linux バックエンド方針を返します。
    pub const fn linux_policy(&self) -> PalLinuxBackendPolicy {
        self.linux_policy
    }
}

/// プラットフォーム抽象層のエラー種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalError {
    BackendUnavailable,
    DeviceUnavailable,
    InvalidConfig,
    StreamDisconnected,
}

/// 出力を破棄しつつフレーム数だけ計測する Null シンクです。
pub struct NullPalSink {
    format: PalStreamFormat,
    rendered_frames: u64,
    closed: bool,
}

impl NullPalSink {
    /// 新しい Null シンクを構築します。
    pub const fn new(format: PalStreamFormat) -> Self {
        Self {
            format,
            rendered_frames: 0,
            closed: false,
        }
    }

    /// ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
    }

    /// インターリーブ `f32` フレームを破棄しつつ累計フレーム数を加算します。
    pub fn write_interleaved_f32(&mut self, samples: &[f32]) -> Result<usize, PalError> {
        if self.closed {
            return Err(PalError::StreamDisconnected);
        }
        let ch = self.format.channels() as usize;
        if ch == 0 {
            return Err(PalError::InvalidConfig);
        }
        let frames = samples.len() / ch;
        self.rendered_frames = self.rendered_frames.saturating_add(frames as u64);
        Ok(frames)
    }

    /// 累計レンダリング済みフレーム数を返します。
    pub const fn rendered_frames(&self) -> u64 {
        self.rendered_frames
    }

    /// シンクを閉じます。
    pub fn close(&mut self) {
        self.closed = true;
    }
}

/// 出力サンプルをメモリへ保持するテスト・ヘッドレス用シンクです。
pub struct MemoryPalSink {
    format: PalStreamFormat,
    rendered_frames: u64,
    captured: Vec<f32>,
    closed: bool,
}

impl MemoryPalSink {
    /// 新しい Memory シンクを構築します。
    pub const fn new(format: PalStreamFormat) -> Self {
        Self {
            format,
            rendered_frames: 0,
            captured: Vec::new(),
            closed: false,
        }
    }

    /// ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
    }

    /// インターリーブ `f32` フレームを捕捉バッファへ追記します。
    pub fn write_interleaved_f32(&mut self, samples: &[f32]) -> Result<usize, PalError> {
        if self.closed {
            return Err(PalError::StreamDisconnected);
        }
        let ch = self.format.channels() as usize;
        if ch == 0 {
            return Err(PalError::InvalidConfig);
        }
        let frames = samples.len() / ch;
        let used = frames.saturating_mul(ch);
        if let Some(slice) = samples.get(..used) {
            self.captured.extend_from_slice(slice);
        }
        self.rendered_frames = self.rendered_frames.saturating_add(frames as u64);
        Ok(frames)
    }

    /// 累計レンダリング済みフレーム数を返します。
    pub const fn rendered_frames(&self) -> u64 {
        self.rendered_frames
    }

    /// 捕捉済みインターリーブサンプル列を返します。
    pub fn captured_samples(&self) -> &[f32] {
        self.captured.as_slice()
    }

    /// 捕捉済みインターリーブサンプル列を取り出して空にします。
    pub fn take_captured_samples(&mut self) -> Vec<f32> {
        core::mem::take(&mut self.captured)
    }

    /// 捕捉バッファをクリアします。
    pub fn clear_captured(&mut self) {
        self.captured.clear();
    }

    /// シンクを閉じます。
    pub fn close(&mut self) {
        self.closed = true;
    }
}

/// 各プラットフォームの出力シンクを統一的に扱う列挙体です。
pub enum PalSink {
    Memory(MemoryPalSink),
    Null(NullPalSink),
    #[cfg(windows)]
    Windows(windows::WindowsPalSink),
    #[cfg(target_os = "linux")]
    Linux(linux::LinuxPalSink),
}

impl PalSink {
    /// ハードウェア出力シンクを開きます（v0.0.1 ではスタブのため `BackendUnavailable` を返します）。
    pub fn open_hardware(config: &PalHardwareConfig) -> Result<Self, PalError> {
        #[cfg(windows)]
        {
            return windows::open_hardware_sink(config).map(Self::Windows);
        }
        #[cfg(target_os = "linux")]
        {
            return linux::open_hardware_sink(config).map(Self::Linux);
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = config;
            Err(PalError::BackendUnavailable)
        }
    }

    /// Memory シンクを構築します。
    pub const fn new_memory(format: PalStreamFormat) -> Self {
        Self::Memory(MemoryPalSink::new(format))
    }

    /// Null シンクを構築します。
    pub const fn new_null(format: PalStreamFormat) -> Self {
        Self::Null(NullPalSink::new(format))
    }

    /// 現在の出力ターゲット種別を返します。
    pub const fn target(&self) -> PalTarget {
        match self {
            Self::Memory(_) => PalTarget::Memory,
            Self::Null(_) => PalTarget::Null,
            #[cfg(windows)]
            Self::Windows(_) => PalTarget::Hardware,
            #[cfg(target_os = "linux")]
            Self::Linux(_) => PalTarget::Hardware,
        }
    }

    /// ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        match self {
            Self::Memory(s) => s.format(),
            Self::Null(s) => s.format(),
            #[cfg(windows)]
            Self::Windows(s) => s.format(),
            #[cfg(target_os = "linux")]
            Self::Linux(s) => s.format(),
        }
    }

    /// インターリーブ `f32` フレームを書き込みます。
    pub fn write_interleaved_f32(&mut self, samples: &[f32]) -> Result<usize, PalError> {
        match self {
            Self::Memory(s) => s.write_interleaved_f32(samples),
            Self::Null(s) => s.write_interleaved_f32(samples),
            #[cfg(windows)]
            Self::Windows(s) => s.write_interleaved_f32(samples),
            #[cfg(target_os = "linux")]
            Self::Linux(s) => s.write_interleaved_f32(samples),
        }
    }

    /// 累計レンダリング済みフレーム数を返します。
    pub const fn rendered_frames(&self) -> u64 {
        match self {
            Self::Memory(s) => s.rendered_frames(),
            Self::Null(s) => s.rendered_frames(),
            #[cfg(windows)]
            Self::Windows(s) => s.rendered_frames(),
            #[cfg(target_os = "linux")]
            Self::Linux(s) => s.rendered_frames(),
        }
    }

    /// 捕捉済みサンプル列への参照を返します（Memory 以外は空スライス）。
    pub fn captured_samples(&self) -> &[f32] {
        match self {
            Self::Memory(s) => s.captured_samples(),
            Self::Null(_) => &[],
            #[cfg(windows)]
            Self::Windows(_) => &[],
            #[cfg(target_os = "linux")]
            Self::Linux(_) => &[],
        }
    }

    /// 捕捉済みサンプル列を取り出します（Memory 以外は空ベクタ）。
    pub fn take_captured_samples(&mut self) -> Vec<f32> {
        match self {
            Self::Memory(s) => s.take_captured_samples(),
            Self::Null(_) => Vec::new(),
            #[cfg(windows)]
            Self::Windows(_) => Vec::new(),
            #[cfg(target_os = "linux")]
            Self::Linux(_) => Vec::new(),
        }
    }

    /// シンクを閉じます。
    pub fn close(&mut self) {
        match self {
            Self::Memory(s) => s.close(),
            Self::Null(s) => s.close(),
            #[cfg(windows)]
            Self::Windows(s) => s.close(),
            #[cfg(target_os = "linux")]
            Self::Linux(s) => s.close(),
        }
    }
}

/// リンク監査用 cdylib プローブが `alloc` の参照グラフを保持するためのアンカー関数です。
#[cfg(feature = "cdylib-probe")]
#[unsafe(no_mangle)]
pub extern "C" fn dotrs_audio_cdylib_probe_anchor(cap: usize) -> usize {
    let buf: Vec<u8> = Vec::with_capacity(cap);
    buf.capacity()
}
