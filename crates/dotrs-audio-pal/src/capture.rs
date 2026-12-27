use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::backend::{
    PalActiveBackend, PalBackendStatus, PalDriveMode, PalError, PalLinuxBackendPolicy,
    PalShareMode, PalStreamFormat,
};
use crate::device::{PalDeviceSelector, PalOpenedMeta};

const DEFAULT_MAX_SAMPLE_RATE: u32 = 384_000;
const DEFAULT_MAX_CHANNELS: u16 = 8;

/// 録音入力元バックエンド種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalCaptureTarget {
    Hardware,
    Memory,
    Null,
}

/// 録音入力モードです（通常マイク入力／システム出力ループバック）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalCaptureMode {
    Microphone,
    Loopback,
}

/// ハードウェア録音オープン設定です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PalCaptureConfig {
    format: PalStreamFormat,
    buffer_frames: usize,
    windows_drive_mode: PalDriveMode,
    windows_share_mode: PalShareMode,
    windows_capture_mode: PalCaptureMode,
    windows_exclusive_period_micros: Option<u32>,
    windows_exclusive_fallback_to_shared: bool,
    linux_drive_mode: PalDriveMode,
    linux_backend_policy: PalLinuxBackendPolicy,
    linux_capture_mode: PalCaptureMode,
    device_selector: PalDeviceSelector,
    max_sample_rate: u32,
    max_channels: u16,
}

impl PalCaptureConfig {
    /// 新しいハードウェア録音設定を構築します。
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        format: PalStreamFormat,
        buffer_frames: usize,
        windows_drive_mode: PalDriveMode,
        windows_share_mode: PalShareMode,
        windows_capture_mode: PalCaptureMode,
        linux_drive_mode: PalDriveMode,
        linux_backend_policy: PalLinuxBackendPolicy,
        linux_capture_mode: PalCaptureMode,
    ) -> Self {
        Self {
            format,
            buffer_frames,
            windows_drive_mode,
            windows_share_mode,
            windows_capture_mode,
            windows_exclusive_period_micros: None,
            windows_exclusive_fallback_to_shared: false,
            linux_drive_mode,
            linux_backend_policy,
            linux_capture_mode,
            device_selector: PalDeviceSelector::SystemDefault,
            max_sample_rate: DEFAULT_MAX_SAMPLE_RATE,
            max_channels: DEFAULT_MAX_CHANNELS,
        }
    }

    /// デバイス確定時の許容上限クォータを設定します。
    pub const fn with_quota_limits(mut self, max_sample_rate: u32, max_channels: u16) -> Self {
        self.max_sample_rate = max_sample_rate;
        self.max_channels = max_channels;
        self
    }

    /// 明示デバイス選択条件を設定します。
    pub fn with_device_selector(mut self, selector: PalDeviceSelector) -> Self {
        self.device_selector = selector;
        self
    }

    /// Windows 排他モード時の目標周期（マイクロ秒）を設定します。
    pub const fn with_windows_exclusive_period_micros(mut self, micros: Option<u32>) -> Self {
        self.windows_exclusive_period_micros = micros;
        self
    }

    /// Windows 排他モード失敗時の共有モード自動退避を設定します。
    pub const fn with_windows_exclusive_fallback_to_shared(mut self, allow: bool) -> Self {
        self.windows_exclusive_fallback_to_shared = allow;
        self
    }

    /// 要求ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
    }

    /// 要求バッファフレーム数を返します。
    pub const fn buffer_frames(&self) -> usize {
        self.buffer_frames
    }

    /// Windows 向け駆動方式を返します。
    pub const fn windows_drive_mode(&self) -> PalDriveMode {
        self.windows_drive_mode
    }

    /// Windows 向け共有・排他モードを返します。
    pub const fn windows_share_mode(&self) -> PalShareMode {
        self.windows_share_mode
    }

    /// Windows 向け録音モードを返します。
    pub const fn windows_capture_mode(&self) -> PalCaptureMode {
        self.windows_capture_mode
    }

    /// Windows 排他モード時の目標周期（マイクロ秒）を返します。
    pub const fn windows_exclusive_period_micros(&self) -> Option<u32> {
        self.windows_exclusive_period_micros
    }

    /// Windows 排他モード失敗時の共有モード自動退避設定を返します。
    pub const fn windows_exclusive_fallback_to_shared(&self) -> bool {
        self.windows_exclusive_fallback_to_shared
    }

    /// Linux 向け駆動方式を返します。
    pub const fn linux_drive_mode(&self) -> PalDriveMode {
        self.linux_drive_mode
    }

    /// Linux バックエンド方針を返します。
    pub const fn linux_backend_policy(&self) -> PalLinuxBackendPolicy {
        self.linux_backend_policy
    }

    /// Linux 向け録音モードを返します。
    pub const fn linux_capture_mode(&self) -> PalCaptureMode {
        self.linux_capture_mode
    }

    /// 明示デバイス選択条件を返します。
    pub const fn device_selector(&self) -> &PalDeviceSelector {
        &self.device_selector
    }

    /// デバイス側サンプルレート上限（Hz）を返します。
    pub const fn max_sample_rate(&self) -> u32 {
        self.max_sample_rate
    }

    /// デバイス側チャンネル数上限を返します。
    pub const fn max_channels(&self) -> u16 {
        self.max_channels
    }
}

/// 非同期ハードウェア録音ワーカースレッドから呼び出されるフレーム受信シンクです。
pub trait PalCaptureSink: Send + 'static {
    /// デバイス側確定フォーマットのインターリーブ `f32` フレーム列を受け取ります。
    fn push_frames_f32(&mut self, device_interleaved: &[f32]);
}

/// 実機確定フォーマットを受け取り、フレーム受信シンクを構築するファクトリ型です。
pub type PalCaptureSinkFactory =
    Box<dyn FnOnce(PalStreamFormat) -> Result<Box<dyn PalCaptureSink>, PalError> + Send + 'static>;

struct DiscardCaptureSink;

impl PalCaptureSink for DiscardCaptureSink {
    fn push_frames_f32(&mut self, _device_interleaved: &[f32]) {}
}

/// ヒープ確保ゼロで無音（`+0.0`）を供給する Null 録音バックエンドです。
pub struct NullCaptureBackend {
    format: PalStreamFormat,
    captured_frames: u64,
    status: PalBackendStatus,
}

impl NullCaptureBackend {
    /// 新しい Null 録音バックエンドを構築します。
    pub const fn new(format: PalStreamFormat) -> Self {
        Self::with_initial_captured_frames(format, 0)
    }

    /// 累計キャプチャ済みフレーム数を引き継いで Null 録音バックエンドを構築します。
    pub const fn with_initial_captured_frames(
        format: PalStreamFormat,
        captured_frames: u64,
    ) -> Self {
        Self {
            format,
            captured_frames,
            status: PalBackendStatus::Running,
        }
    }

    /// ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
    }

    /// 現在の稼働状態を返します。
    pub const fn status(&self) -> PalBackendStatus {
        self.status
    }

    /// 累計キャプチャ済みデバイスフレーム数を返します。
    pub const fn captured_frames(&self) -> u64 {
        self.captured_frames
    }

    /// 要求フレーム分の無音（`+0.0`）を出力バッファへ書き込み、供給フレーム数を返します。
    pub fn read_interleaved_f32(&mut self, out_samples: &mut [f32]) -> Result<usize, PalError> {
        if self.status == PalBackendStatus::Closed || self.status == PalBackendStatus::Disconnected
        {
            return Err(PalError::StreamDisconnected);
        }
        if self.status == PalBackendStatus::Paused {
            return Ok(0);
        }
        let ch = self.format.channels() as usize;
        if ch == 0 {
            return Err(PalError::InvalidConfig);
        }
        let frames = out_samples.len() / ch;
        let used_samples = frames.saturating_mul(ch);
        if let Some(dst) = out_samples.get_mut(..used_samples) {
            for sample in dst.iter_mut() {
                *sample = f32::from_bits(0);
            }
        }
        self.captured_frames = self.captured_frames.saturating_add(frames as u64);
        Ok(frames)
    }

    /// バックエンドを一時停止状態にします。
    pub fn pause(&mut self) {
        if self.status == PalBackendStatus::Running {
            self.status = PalBackendStatus::Paused;
        }
    }

    /// バックエンドを再開状態にします。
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

/// 3 環境共通ヘッドレス E2E 検証用のメモリ入力録音バックエンドです。
pub struct MemoryCaptureBackend {
    format: PalStreamFormat,
    max_memory_samples: usize,
    queue: Vec<f32>,
    read_cursor: usize,
    captured_frames: u64,
    status: PalBackendStatus,
}

impl MemoryCaptureBackend {
    /// 新しい Memory 録音バックエンドを構築します。
    pub const fn new(format: PalStreamFormat, max_memory_samples: usize) -> Self {
        Self {
            format,
            max_memory_samples,
            queue: Vec::new(),
            read_cursor: 0,
            captured_frames: 0,
            status: PalBackendStatus::Running,
        }
    }

    /// ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        self.format
    }

    /// 現在の稼働状態を返します。
    pub const fn status(&self) -> PalBackendStatus {
        self.status
    }

    /// 累計キャプチャ済みデバイスフレーム数を返します。
    pub const fn captured_frames(&self) -> u64 {
        self.captured_frames
    }

    /// キュー内に未消費のまま残っているサンプル数を返します。
    pub fn pending_samples(&self) -> usize {
        self.queue.len().saturating_sub(self.read_cursor)
    }

    /// キュー内に未消費のまま残っているフレーム数を返します。
    pub fn pending_frames(&self) -> usize {
        let ch = self.format.channels() as usize;
        if ch == 0 {
            return 0;
        }
        self.pending_samples() / ch
    }

    fn compact_queue(&mut self) {
        if self.read_cursor == 0 {
            return;
        }
        let remaining = self.pending_samples();
        if remaining == 0 {
            self.queue.clear();
            self.read_cursor = 0;
            return;
        }
        if self.read_cursor.saturating_mul(2) >= self.queue.len() {
            let mut dst = 0usize;
            while dst < remaining {
                let src = self.read_cursor.saturating_add(dst);
                let Some(val) = self.queue.get(src).copied() else {
                    break;
                };
                if let Some(slot) = self.queue.get_mut(dst) {
                    *slot = val;
                }
                dst = dst.saturating_add(1);
            }
            self.queue.truncate(dst);
            self.read_cursor = 0;
        }
    }

    fn check_injectable(&self, sample_len: usize) -> Result<usize, PalError> {
        if self.status == PalBackendStatus::Closed || self.status == PalBackendStatus::Disconnected
        {
            return Err(PalError::StreamDisconnected);
        }
        let ch = self.format.channels() as usize;
        if ch == 0 || sample_len % ch != 0 {
            return Err(PalError::InvalidConfig);
        }
        let next_pending = self
            .pending_samples()
            .checked_add(sample_len)
            .ok_or(PalError::QuotaExceeded)?;
        if next_pending > self.max_memory_samples {
            return Err(PalError::QuotaExceeded);
        }
        Ok(sample_len / ch)
    }

    /// シミュレートされたデバイス入力 `f32` フレームを FIFO キューへ注入します。
    pub fn inject_interleaved_f32(&mut self, samples: &[f32]) -> Result<usize, PalError> {
        let frames = self.check_injectable(samples.len())?;
        self.compact_queue();
        self.queue.extend_from_slice(samples);
        Ok(frames)
    }

    /// シミュレートされたデバイス入力 `i16` フレームを `f32` 変換して FIFO キューへ注入します。
    pub fn inject_interleaved_i16(&mut self, samples: &[i16]) -> Result<usize, PalError> {
        let frames = self.check_injectable(samples.len())?;
        self.compact_queue();
        self.queue.reserve(samples.len());
        for &sample in samples {
            let converted = if sample == 0 {
                f32::from_bits(0)
            } else {
                (sample as f32) * (1.0f32 / 32768.0f32)
            };
            self.queue.push(converted);
        }
        Ok(frames)
    }

    /// FIFO キューから残存フレーム分のみを出力バッファへコピーして返します。
    pub fn read_interleaved_f32(&mut self, out_samples: &mut [f32]) -> Result<usize, PalError> {
        if self.status == PalBackendStatus::Closed || self.status == PalBackendStatus::Disconnected
        {
            return Err(PalError::StreamDisconnected);
        }
        if self.status == PalBackendStatus::Paused {
            return Ok(0);
        }
        let ch = self.format.channels() as usize;
        if ch == 0 {
            return Err(PalError::InvalidConfig);
        }
        let requested_frames = out_samples.len() / ch;
        let available_frames = self.pending_frames();
        let take_frames = requested_frames.min(available_frames);
        if take_frames == 0 {
            return Ok(0);
        }
        let take_samples = take_frames.saturating_mul(ch);
        let start = self.read_cursor;
        let end = start.saturating_add(take_samples);
        if let (Some(src), Some(dst)) = (
            self.queue.get(start..end),
            out_samples.get_mut(..take_samples),
        ) {
            dst.copy_from_slice(src);
        } else {
            return Err(PalError::InvalidConfig);
        }
        self.read_cursor = end;
        if self.read_cursor >= self.queue.len() {
            self.queue.clear();
            self.read_cursor = 0;
        }
        self.captured_frames = self.captured_frames.saturating_add(take_frames as u64);
        Ok(take_frames)
    }

    /// バックエンドを一時停止状態にします。
    pub fn pause(&mut self) {
        if self.status == PalBackendStatus::Running {
            self.status = PalBackendStatus::Paused;
        }
    }

    /// バックエンドを再開状態にします。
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

/// 各プラットフォームの録音バックエンドを統一的に扱う列挙体です。
pub enum PalCaptureBackend {
    Memory(MemoryCaptureBackend),
    Null(NullCaptureBackend),
    #[cfg(windows)]
    Windows(crate::windows_capture::WindowsCaptureBackend),
    #[cfg(target_os = "linux")]
    Linux(crate::linux_capture::LinuxCaptureBackend),
}

impl PalCaptureBackend {
    /// 実機確定フォーマット向けファクトリを受け取りハードウェア録音バックエンドを開きます。
    pub fn open_hardware_with_sink(
        config: &PalCaptureConfig,
        build_sink: PalCaptureSinkFactory,
    ) -> Result<Self, PalError> {
        #[cfg(windows)]
        {
            return crate::windows_capture::open_hardware_capture_with_sink(config, build_sink)
                .map(Self::Windows);
        }
        #[cfg(target_os = "linux")]
        {
            return crate::linux_capture::open_hardware_capture_with_sink(config, build_sink)
                .map(Self::Linux);
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = (config, build_sink);
            Err(PalError::BackendUnavailable)
        }
    }

    /// 受信フレームを破棄する既定シンクでハードウェア録音バックエンドを開きます。
    pub fn open_hardware(config: &PalCaptureConfig) -> Result<Self, PalError> {
        let factory: PalCaptureSinkFactory =
            Box::new(|_actual_fmt| Ok(Box::new(DiscardCaptureSink) as Box<dyn PalCaptureSink>));
        Self::open_hardware_with_sink(config, factory)
    }

    /// Memory 録音バックエンドを構築します。
    pub const fn new_memory(format: PalStreamFormat, max_memory_samples: usize) -> Self {
        Self::Memory(MemoryCaptureBackend::new(format, max_memory_samples))
    }

    /// Null 録音バックエンドを構築します。
    pub const fn new_null(format: PalStreamFormat) -> Self {
        Self::Null(NullCaptureBackend::new(format))
    }

    /// 累計キャプチャ済みフレーム数を引き継いだ Null 録音バックエンドを構築します。
    pub const fn new_null_with_captured(format: PalStreamFormat, captured_frames: u64) -> Self {
        Self::Null(NullCaptureBackend::with_initial_captured_frames(
            format,
            captured_frames,
        ))
    }

    /// 現在の入力ターゲット種別を返します。
    pub const fn target(&self) -> PalCaptureTarget {
        match self {
            Self::Memory(_) => PalCaptureTarget::Memory,
            Self::Null(_) => PalCaptureTarget::Null,
            #[cfg(windows)]
            Self::Windows(_) => PalCaptureTarget::Hardware,
            #[cfg(target_os = "linux")]
            Self::Linux(_) => PalCaptureTarget::Hardware,
        }
    }

    /// 現在実際に稼働しているバックエンド種別を返します。
    pub const fn active_backend(&self) -> PalActiveBackend {
        match self {
            Self::Memory(_) => PalActiveBackend::Memory,
            Self::Null(_) => PalActiveBackend::Null,
            #[cfg(windows)]
            Self::Windows(_) => PalActiveBackend::Wasapi,
            #[cfg(target_os = "linux")]
            Self::Linux(b) => b.active_backend(),
        }
    }

    /// ストリーム形式を返します。
    pub const fn format(&self) -> PalStreamFormat {
        match self {
            Self::Memory(b) => b.format(),
            Self::Null(b) => b.format(),
            #[cfg(windows)]
            Self::Windows(b) => b.format(),
            #[cfg(target_os = "linux")]
            Self::Linux(b) => b.format(),
        }
    }

    /// 現在の稼働状態を返します。
    pub fn status(&self) -> PalBackendStatus {
        match self {
            Self::Memory(b) => b.status(),
            Self::Null(b) => b.status(),
            #[cfg(windows)]
            Self::Windows(b) => b.status(),
            #[cfg(target_os = "linux")]
            Self::Linux(b) => b.status(),
        }
    }

    /// 累計キャプチャ済みデバイスフレーム数を返します。
    pub fn captured_frames(&self) -> u64 {
        match self {
            Self::Memory(b) => b.captured_frames(),
            Self::Null(b) => b.captured_frames(),
            #[cfg(windows)]
            Self::Windows(b) => b.captured_frames(),
            #[cfg(target_os = "linux")]
            Self::Linux(b) => b.captured_frames(),
        }
    }

    /// Memory バックエンド内の未消費デバイスフレーム数を返します（他は `0`）。
    pub fn pending_memory_frames(&self) -> usize {
        match self {
            Self::Memory(b) => b.pending_frames(),
            Self::Null(_) => 0,
            #[cfg(windows)]
            Self::Windows(_) => 0,
            #[cfg(target_os = "linux")]
            Self::Linux(_) => 0,
        }
    }

    /// Memory バックエンドへ `f32` デバイスフレームを注入します。
    pub fn inject_memory_f32(&mut self, samples: &[f32]) -> Result<usize, PalError> {
        match self {
            Self::Memory(b) => b.inject_interleaved_f32(samples),
            Self::Null(_) => Err(PalError::InvalidConfig),
            #[cfg(windows)]
            Self::Windows(_) => Err(PalError::InvalidConfig),
            #[cfg(target_os = "linux")]
            Self::Linux(_) => Err(PalError::InvalidConfig),
        }
    }

    /// Memory バックエンドへ `i16` デバイスフレームを注入します。
    pub fn inject_memory_i16(&mut self, samples: &[i16]) -> Result<usize, PalError> {
        match self {
            Self::Memory(b) => b.inject_interleaved_i16(samples),
            Self::Null(_) => Err(PalError::InvalidConfig),
            #[cfg(windows)]
            Self::Windows(_) => Err(PalError::InvalidConfig),
            #[cfg(target_os = "linux")]
            Self::Linux(_) => Err(PalError::InvalidConfig),
        }
    }

    /// デバイスからインターリーブ `f32` フレームを読み出します。
    pub fn read_interleaved_f32(&mut self, out_samples: &mut [f32]) -> Result<usize, PalError> {
        match self {
            Self::Memory(b) => b.read_interleaved_f32(out_samples),
            Self::Null(b) => b.read_interleaved_f32(out_samples),
            #[cfg(windows)]
            Self::Windows(b) => b.read_interleaved_f32(out_samples),
            #[cfg(target_os = "linux")]
            Self::Linux(b) => b.read_interleaved_f32(out_samples),
        }
    }

    /// バックエンドを一時停止します。
    pub fn pause(&mut self) {
        match self {
            Self::Memory(b) => b.pause(),
            Self::Null(b) => b.pause(),
            #[cfg(windows)]
            Self::Windows(b) => b.pause(),
            #[cfg(target_os = "linux")]
            Self::Linux(b) => b.pause(),
        }
    }

    /// バックエンドを再開します。
    pub fn resume(&mut self) {
        match self {
            Self::Memory(b) => b.resume(),
            Self::Null(b) => b.resume(),
            #[cfg(windows)]
            Self::Windows(b) => b.resume(),
            #[cfg(target_os = "linux")]
            Self::Linux(b) => b.resume(),
        }
    }

    /// バックエンドを閉じます。
    pub fn close(&mut self) {
        match self {
            Self::Memory(b) => b.close(),
            Self::Null(b) => b.close(),
            #[cfg(windows)]
            Self::Windows(b) => b.close(),
            #[cfg(target_os = "linux")]
            Self::Linux(b) => b.close(),
        }
    }

    /// オープン時に確定したデバイス・共有モードメタ情報を返します。
    pub fn opened_meta(&self) -> PalOpenedMeta {
        match self {
            Self::Memory(_) | Self::Null(_) => PalOpenedMeta::new(),
            #[cfg(windows)]
            Self::Windows(b) => b.opened_meta().clone(),
            #[cfg(target_os = "linux")]
            Self::Linux(b) => b.opened_meta().clone(),
        }
    }
}
