use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::device::{PalDeviceSelector, PalOpenedMeta};
#[cfg(target_os = "linux")]
use crate::linux;
#[cfg(windows)]
use crate::windows;

/// 現在のターゲット OS で Linux ALSA 出力バックエンドが実装済みかどうかを返します。
pub const fn is_alsa_output_implemented() -> bool {
    #[cfg(target_os = "linux")]
    {
        true
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// 現在のターゲット OS でネイティブ出力バックエンドが実装済みかどうかを返します。
pub const fn is_native_output_implemented() -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    {
        true
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// 現在のターゲット OS で Linux PulseAudio UNIX ソケット出力バックエンドが実装済みかどうかを返します。
pub const fn is_pulse_output_implemented() -> bool {
    #[cfg(target_os = "linux")]
    {
        true
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// 現在のターゲット OS で Windows WASAPI 出力バックエンドが実装済みかどうかを返します。
pub const fn is_wasapi_output_implemented() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// プラットフォーム抽象層のサンプル形式です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalSampleFormat {
    F32,
    I16,
    I24,
    I32,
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

/// 実際に選択・稼働しているバックエンド種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalActiveBackend {
    Null,
    Memory,
    Wasapi,
    PulseSocket,
    AlsaLib,
    AlsaIoctl,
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

/// バックエンド側の稼働状態です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalBackendStatus {
    Running,
    Paused,
    Disconnected,
    Closed,
}

/// 既定の上限サンプルレート（Hz）です。
const DEFAULT_MAX_SAMPLE_RATE: u32 = 384_000;
/// 既定の上限チャンネル数です。
const DEFAULT_MAX_CHANNELS: u16 = 8;

/// ハードウェア出力オープン設定です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PalHardwareConfig {
    format: PalStreamFormat,
    buffer_frames: usize,
    windows_drive_mode: PalDriveMode,
    windows_share_mode: PalShareMode,
    windows_exclusive_period_micros: Option<u32>,
    windows_exclusive_fallback_to_shared: bool,
    linux_drive_mode: PalDriveMode,
    linux_backend_policy: PalLinuxBackendPolicy,
    device_selector: PalDeviceSelector,
    max_sample_rate: u32,
    max_channels: u16,
}

impl PalHardwareConfig {
    /// 新しいハードウェア出力設定を構築します。
    pub const fn new(
        format: PalStreamFormat,
        buffer_frames: usize,
        windows_drive_mode: PalDriveMode,
        windows_share_mode: PalShareMode,
        linux_drive_mode: PalDriveMode,
        linux_backend_policy: PalLinuxBackendPolicy,
    ) -> Self {
        Self {
            format,
            buffer_frames,
            windows_drive_mode,
            windows_share_mode,
            windows_exclusive_period_micros: None,
            windows_exclusive_fallback_to_shared: false,
            linux_drive_mode,
            linux_backend_policy,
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

    /// Windows 排他モード時の周期（マイクロ秒）を設定します。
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

/// プラットフォーム抽象層のエラー種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalError {
    BackendUnavailable,
    DeviceInUse,
    DeviceNotFound,
    DeviceUnavailable,
    ExclusiveModeUnavailable,
    InvalidConfig,
    QuotaExceeded,
    StreamDisconnected,
    UnsupportedFormat,
}

/// 非同期ハードウェアワーカースレッドから呼び出されるフレーム供給元トレイトです。
pub trait PalFrameSource: Send + 'static {
    /// 事前確保されたインターリーブ `f32` 出力バッファをインプレースで埋めます。
    fn render_frames_f32(&mut self, out_interleaved: &mut [f32]);
}

/// 実機確定フォーマットを受け取り、フレーム供給元を構築するファクトリ型です。
pub type PalSourceFactory =
    Box<dyn FnOnce(PalStreamFormat) -> Result<Box<dyn PalFrameSource>, PalError> + Send + 'static>;

struct SilenceFrameSource;

impl PalFrameSource for SilenceFrameSource {
    fn render_frames_f32(&mut self, out_interleaved: &mut [f32]) {
        for sample in out_interleaved.iter_mut() {
            *sample = f32::from_bits(0);
        }
    }
}

/// 出力を破棄しつつフレーム数だけ計測する Null シンクです。
pub struct NullPalSink {
    format: PalStreamFormat,
    rendered_frames: u64,
    status: PalBackendStatus,
}

impl NullPalSink {
    /// 新しい Null シンクを構築します。
    pub const fn new(format: PalStreamFormat) -> Self {
        Self::with_initial_rendered_frames(format, 0)
    }

    /// 累計レンダリング済みフレーム数を引き継いで Null シンクを構築します。
    pub const fn with_initial_rendered_frames(
        format: PalStreamFormat,
        rendered_frames: u64,
    ) -> Self {
        Self {
            format,
            rendered_frames,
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

    /// インターリーブ `f32` フレームを破棄しつつ累計フレーム数を加算します。
    pub fn write_interleaved_f32(&mut self, samples: &[f32]) -> Result<usize, PalError> {
        if self.status == PalBackendStatus::Closed {
            return Err(PalError::StreamDisconnected);
        }
        if self.status == PalBackendStatus::Paused {
            return Ok(0);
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

    /// シンクを一時停止状態にします。
    pub fn pause(&mut self) {
        if self.status == PalBackendStatus::Running {
            self.status = PalBackendStatus::Paused;
        }
    }

    /// シンクを再開状態にします。
    pub fn resume(&mut self) {
        if self.status == PalBackendStatus::Paused {
            self.status = PalBackendStatus::Running;
        }
    }

    /// シンクを閉じます。
    pub fn close(&mut self) {
        self.status = PalBackendStatus::Closed;
    }
}

/// 出力サンプルをメモリへ保持するテスト・ヘッドレス用シンクです。
pub struct MemoryPalSink {
    format: PalStreamFormat,
    rendered_frames: u64,
    captured: Vec<f32>,
    status: PalBackendStatus,
}

impl MemoryPalSink {
    /// 新しい Memory シンクを構築します。
    pub const fn new(format: PalStreamFormat) -> Self {
        Self {
            format,
            rendered_frames: 0,
            captured: Vec::new(),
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

    /// インターリーブ `f32` フレームを捕捉バッファへ追記します。
    pub fn write_interleaved_f32(&mut self, samples: &[f32]) -> Result<usize, PalError> {
        if self.status == PalBackendStatus::Closed {
            return Err(PalError::StreamDisconnected);
        }
        if self.status == PalBackendStatus::Paused {
            return Ok(0);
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

    /// シンクを一時停止状態にします。
    pub fn pause(&mut self) {
        if self.status == PalBackendStatus::Running {
            self.status = PalBackendStatus::Paused;
        }
    }

    /// シンクを再開状態にします。
    pub fn resume(&mut self) {
        if self.status == PalBackendStatus::Paused {
            self.status = PalBackendStatus::Running;
        }
    }

    /// シンクを閉じます。
    pub fn close(&mut self) {
        self.status = PalBackendStatus::Closed;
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
    /// 実機確定フォーマット向けファクトリを受け取りハードウェア出力シンクを開きます。
    pub fn open_hardware_with_source(
        config: &PalHardwareConfig,
        build_source: PalSourceFactory,
    ) -> Result<Self, PalError> {
        #[cfg(windows)]
        {
            return windows::open_hardware_sink_with_source(config, build_source)
                .map(Self::Windows);
        }
        #[cfg(target_os = "linux")]
        {
            return linux::open_hardware_sink_with_source(config, build_source).map(Self::Linux);
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = (config, build_source);
            Err(PalError::BackendUnavailable)
        }
    }

    /// 無音供給元を用いてハードウェア出力シンクを開きます。
    pub fn open_hardware(config: &PalHardwareConfig) -> Result<Self, PalError> {
        let factory: PalSourceFactory =
            Box::new(|_actual_fmt| Ok(Box::new(SilenceFrameSource) as Box<dyn PalFrameSource>));
        Self::open_hardware_with_source(config, factory)
    }

    /// Memory シンクを構築します。
    pub const fn new_memory(format: PalStreamFormat) -> Self {
        Self::Memory(MemoryPalSink::new(format))
    }

    /// Null シンクを構築します。
    pub const fn new_null(format: PalStreamFormat) -> Self {
        Self::Null(NullPalSink::new(format))
    }

    /// 累計レンダリング済みフレーム数を引き継いだ Null シンクを構築します。
    pub const fn new_null_with_rendered(format: PalStreamFormat, rendered_frames: u64) -> Self {
        Self::Null(NullPalSink::with_initial_rendered_frames(
            format,
            rendered_frames,
        ))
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

    /// 現在実際に稼働しているバックエンド種別を返します。
    pub const fn active_backend(&self) -> PalActiveBackend {
        match self {
            Self::Memory(_) => PalActiveBackend::Memory,
            Self::Null(_) => PalActiveBackend::Null,
            #[cfg(windows)]
            Self::Windows(_) => PalActiveBackend::Wasapi,
            #[cfg(target_os = "linux")]
            Self::Linux(s) => s.active_backend(),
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

    /// 現在のバックエンド稼働状態を返します。
    pub fn status(&self) -> PalBackendStatus {
        match self {
            Self::Memory(s) => s.status(),
            Self::Null(s) => s.status(),
            #[cfg(windows)]
            Self::Windows(s) => s.status(),
            #[cfg(target_os = "linux")]
            Self::Linux(s) => s.status(),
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
    pub fn rendered_frames(&self) -> u64 {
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

    /// シンクを一時停止します。
    pub fn pause(&mut self) {
        match self {
            Self::Memory(s) => s.pause(),
            Self::Null(s) => s.pause(),
            #[cfg(windows)]
            Self::Windows(s) => s.pause(),
            #[cfg(target_os = "linux")]
            Self::Linux(s) => s.pause(),
        }
    }

    /// シンクを再開します。
    pub fn resume(&mut self) {
        match self {
            Self::Memory(s) => s.resume(),
            Self::Null(s) => s.resume(),
            #[cfg(windows)]
            Self::Windows(s) => s.resume(),
            #[cfg(target_os = "linux")]
            Self::Linux(s) => s.resume(),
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

    /// オープン時に確定したデバイス・共有モードメタ情報を返します。
    pub fn opened_meta(&self) -> PalOpenedMeta {
        match self {
            Self::Memory(_) | Self::Null(_) => PalOpenedMeta::new(),
            #[cfg(windows)]
            Self::Windows(s) => s.opened_meta().clone(),
            #[cfg(target_os = "linux")]
            Self::Linux(s) => s.opened_meta().clone(),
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
