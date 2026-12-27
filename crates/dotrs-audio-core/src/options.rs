use crate::device::{AudioDeviceId, DeviceSelector};
use crate::quota::AudioQuota;
use crate::reconnect::ReconnectPolicy;
use crate::virtual_bus::VirtualDeviceBus;

/// 現在実際に選択・稼働している出力バックエンド種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActiveBackend {
    Null,
    Memory,
    Wasapi,
    PulseSocket,
    AlsaLib,
    AlsaIoctl,
}

/// 出力ターゲット種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputTarget {
    Hardware,
    Memory,
    Null,
}

/// 出力駆動モードです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriveMode {
    EventAsync,
    Polling,
}

/// デバイス不在・切断時のフォールバック方針です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceFallbackPolicy {
    ReturnError,
    FallbackToNull,
}

/// 共有・排他モードです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShareMode {
    Shared,
    Exclusive,
}

/// Windows 向けオーディオバックエンド種別です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowsBackend {
    Wasapi,
}

/// Linux 向けオーディオバックエンド選択方針です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinuxBackendPolicy {
    PulseThenAlsa,
    AlsaThenPulse,
    PulseSocketOnly,
    AlsaOnly,
}

/// Windows 固有のオプションです（全 OS で常時コンパイル可能）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowsOutputOptions {
    backend: WindowsBackend,
    share_mode: ShareMode,
    drive_mode_override: Option<DriveMode>,
    exclusive_period_micros: Option<u32>,
    exclusive_fallback_to_shared: bool,
}

impl Default for WindowsOutputOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsOutputOptions {
    /// 既定値（WASAPI / Shared / 駆動モード上書きなし / 排他自動退避無効）で構築します。
    pub const fn new() -> Self {
        Self {
            backend: WindowsBackend::Wasapi,
            share_mode: ShareMode::Shared,
            drive_mode_override: None,
            exclusive_period_micros: None,
            exclusive_fallback_to_shared: false,
        }
    }

    /// Windows バックエンドを設定します。
    pub const fn with_backend(mut self, backend: WindowsBackend) -> Self {
        self.backend = backend;
        self
    }

    /// 共有・排他モードを設定します。
    pub const fn with_share_mode(mut self, share_mode: ShareMode) -> Self {
        self.share_mode = share_mode;
        self
    }

    /// 駆動モードの Windows 向け上書きを設定します。
    pub const fn with_drive_mode_override(mut self, drive_mode: DriveMode) -> Self {
        self.drive_mode_override = Some(drive_mode);
        self
    }

    /// 駆動モードの Windows 向け上書きを解除します。
    pub const fn clear_drive_mode_override(mut self) -> Self {
        self.drive_mode_override = None;
        self
    }

    /// 排他モード時の目標バッファ周期（マイクロ秒）を設定します。
    pub const fn with_exclusive_period_micros(mut self, micros: u32) -> Self {
        self.exclusive_period_micros = Some(micros);
        self
    }

    /// 排他モード時の目標バッファ周期指定を解除します。
    pub const fn clear_exclusive_period_micros(mut self) -> Self {
        self.exclusive_period_micros = None;
        self
    }

    /// 排他モード初期化失敗時に共有モードへ自動退避するかどうかを設定します。
    pub const fn with_exclusive_fallback_to_shared(mut self, allow: bool) -> Self {
        self.exclusive_fallback_to_shared = allow;
        self
    }

    /// Windows バックエンドを返します。
    pub const fn backend(&self) -> WindowsBackend {
        self.backend
    }

    /// 共有・排他モードを返します。
    pub const fn share_mode(&self) -> ShareMode {
        self.share_mode
    }

    /// 駆動モードの上書き設定を返します。
    pub const fn drive_mode_override(&self) -> Option<DriveMode> {
        self.drive_mode_override
    }

    /// 排他モード時の目標バッファ周期（マイクロ秒）を返します。
    pub const fn exclusive_period_micros(&self) -> Option<u32> {
        self.exclusive_period_micros
    }

    /// 排他モード失敗時の共有モード自動退避設定を返します。
    pub const fn exclusive_fallback_to_shared(&self) -> bool {
        self.exclusive_fallback_to_shared
    }

    /// 共通駆動モードに上書きを適用した実効駆動モードを返します。
    pub const fn effective_drive_mode(&self, default_mode: DriveMode) -> DriveMode {
        match self.drive_mode_override {
            Some(mode) => mode,
            None => default_mode,
        }
    }
}

/// Linux 固有のオプションです（全 OS で常時コンパイル可能）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LinuxOutputOptions {
    backend: LinuxBackendPolicy,
    drive_mode_override: Option<DriveMode>,
}

impl Default for LinuxOutputOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxOutputOptions {
    /// 既定値（PulseThenAlsa / 駆動モード上書きなし）で構築します。
    pub const fn new() -> Self {
        Self {
            backend: LinuxBackendPolicy::PulseThenAlsa,
            drive_mode_override: None,
        }
    }

    /// Linux バックエンド方針を設定します。
    pub const fn with_backend(mut self, backend: LinuxBackendPolicy) -> Self {
        self.backend = backend;
        self
    }

    /// 駆動モードの Linux 向け上書きを設定します。
    pub const fn with_drive_mode_override(mut self, drive_mode: DriveMode) -> Self {
        self.drive_mode_override = Some(drive_mode);
        self
    }

    /// 駆動モードの Linux 向け上書きを解除します。
    pub const fn clear_drive_mode_override(mut self) -> Self {
        self.drive_mode_override = None;
        self
    }

    /// Linux バックエンド方針を返します。
    pub const fn backend(&self) -> LinuxBackendPolicy {
        self.backend
    }

    /// 駆動モードの上書き設定を返します。
    pub const fn drive_mode_override(&self) -> Option<DriveMode> {
        self.drive_mode_override
    }

    /// 共通駆動モードに上書きを適用した実効駆動モードを返します。
    pub const fn effective_drive_mode(&self, default_mode: DriveMode) -> DriveMode {
        match self.drive_mode_override {
            Some(mode) => mode,
            None => default_mode,
        }
    }
}

/// アプリ側に OS 分岐を書かせない 2 層オーディオ出力オプションです。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AudioOutputOptions {
    sample_rate: u32,
    channels: u16,
    buffer_frames: usize,
    target: OutputTarget,
    drive_mode: DriveMode,
    fallback_policy: DeviceFallbackPolicy,
    declick_decay_frames: usize,
    quota: AudioQuota,
    windows: WindowsOutputOptions,
    linux: LinuxOutputOptions,
    simulated_device_format: Option<(u32, u16)>,
    device: DeviceSelector,
    reconnect_policy: ReconnectPolicy,
    virtual_bus: Option<VirtualDeviceBus>,
}

impl Default for AudioOutputOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioOutputOptions {
    /// 既定値で出力オプションを構築します。
    pub const fn new() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            buffer_frames: 2_048,
            target: OutputTarget::Hardware,
            drive_mode: DriveMode::EventAsync,
            fallback_policy: DeviceFallbackPolicy::ReturnError,
            declick_decay_frames: 64,
            quota: AudioQuota::new(),
            windows: WindowsOutputOptions::new(),
            linux: LinuxOutputOptions::new(),
            simulated_device_format: None,
            device: DeviceSelector::new(),
            reconnect_policy: ReconnectPolicy::new(),
            virtual_bus: None,
        }
    }

    /// アプリ側サンプルレート（Hz）を設定します。
    pub const fn with_sample_rate(mut self, sample_rate: u32) -> Self {
        self.sample_rate = sample_rate;
        self
    }

    /// アプリ側チャンネル数を設定します。
    pub const fn with_channels(mut self, channels: u16) -> Self {
        self.channels = channels;
        self
    }

    /// リングバッファの最小要求フレーム数を設定します。
    pub const fn with_buffer_frames(mut self, buffer_frames: usize) -> Self {
        self.buffer_frames = buffer_frames;
        self
    }

    /// 出力ターゲットを設定します。
    pub const fn with_target(mut self, target: OutputTarget) -> Self {
        self.target = target;
        self
    }

    /// 共通駆動モードを設定します。
    pub const fn with_drive_mode(mut self, drive_mode: DriveMode) -> Self {
        self.drive_mode = drive_mode;
        self
    }

    /// デバイス不在・切断時のフォールバック方針を設定します。
    pub const fn with_fallback_policy(mut self, fallback_policy: DeviceFallbackPolicy) -> Self {
        self.fallback_policy = fallback_policy;
        self
    }

    /// 枯渇時脱クリック減衰のフレーム数を設定します。
    pub const fn with_declick_decay_frames(mut self, declick_decay_frames: usize) -> Self {
        self.declick_decay_frames = declick_decay_frames;
        self
    }

    /// リソース上限クォータを設定します。
    pub const fn with_quota(mut self, quota: AudioQuota) -> Self {
        self.quota = quota;
        self
    }

    /// Windows 固有オプションを設定します。
    pub const fn with_windows(mut self, windows: WindowsOutputOptions) -> Self {
        self.windows = windows;
        self
    }

    /// Linux 固有オプションを設定します。
    pub const fn with_linux(mut self, linux: LinuxOutputOptions) -> Self {
        self.linux = linux;
        self
    }

    /// ヘッドレス検証用にデバイス側要求フォーマットをシミュレートします。
    pub const fn with_simulated_device_format(mut self, sample_rate: u32, channels: u16) -> Self {
        self.simulated_device_format = Some((sample_rate, channels));
        self
    }

    /// シミュレートされたデバイス側要求フォーマット指定を解除します。
    pub const fn clear_simulated_device_format(mut self) -> Self {
        self.simulated_device_format = None;
        self
    }

    /// 出力先デバイス選択条件を設定します。
    pub fn with_device(mut self, selector: DeviceSelector) -> Self {
        self.device = selector;
        self
    }

    /// 検証済みデバイス ID で出力先デバイスを明示指定します。
    pub fn with_device_id(mut self, id: AudioDeviceId) -> Self {
        self.device = DeviceSelector::from_id(id);
        self
    }

    /// デバイス選択条件を `SystemDefault` に戻します。
    pub fn clear_device(mut self) -> Self {
        self.device = DeviceSelector::SystemDefault;
        self
    }

    /// ストリーム切断時の自動再接続ポリシーを設定します。
    pub const fn with_reconnect_policy(mut self, policy: ReconnectPolicy) -> Self {
        self.reconnect_policy = policy;
        self
    }

    /// 決定論検証用の仮想ホットプラグ・デバイスバスを接続します。
    pub fn with_virtual_bus(mut self, bus: VirtualDeviceBus) -> Self {
        self.virtual_bus = Some(bus);
        self
    }

    /// 仮想ホットプラグ・デバイスバスの接続を解除します。
    pub fn clear_virtual_bus(mut self) -> Self {
        self.virtual_bus = None;
        self
    }

    /// アプリ側サンプルレート（Hz）を返します。
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// アプリ側チャンネル数を返します。
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// 要求バッファフレーム数を返します。
    pub const fn buffer_frames(&self) -> usize {
        self.buffer_frames
    }

    /// 出力ターゲットを返します。
    pub const fn target(&self) -> OutputTarget {
        self.target
    }

    /// 共通駆動モードを返します。
    pub const fn drive_mode(&self) -> DriveMode {
        self.drive_mode
    }

    /// フォールバック方針を返します。
    pub const fn fallback_policy(&self) -> DeviceFallbackPolicy {
        self.fallback_policy
    }

    /// 脱クリック減衰フレーム数を返します。
    pub const fn declick_decay_frames(&self) -> usize {
        self.declick_decay_frames
    }

    /// クォータ設定を返します。
    pub const fn quota(&self) -> AudioQuota {
        self.quota
    }

    /// Windows 固有オプションを返します。
    pub const fn windows(&self) -> WindowsOutputOptions {
        self.windows
    }

    /// Linux 固有オプションを返します。
    pub const fn linux(&self) -> LinuxOutputOptions {
        self.linux
    }

    /// シミュレートされたデバイス側要求フォーマットを返します。
    pub const fn simulated_device_format(&self) -> Option<(u32, u16)> {
        self.simulated_device_format
    }

    /// 現在のデバイス選択条件を返します。
    pub const fn device(&self) -> &DeviceSelector {
        &self.device
    }

    /// 現在の自動再接続ポリシーを返します。
    pub const fn reconnect_policy(&self) -> &ReconnectPolicy {
        &self.reconnect_policy
    }

    /// 接続中の仮想デバイスバスへの参照を返します。
    pub const fn virtual_bus(&self) -> Option<&VirtualDeviceBus> {
        self.virtual_bus.as_ref()
    }

    /// Windows 向けの上書き設定を適用した実効駆動モードを返します。
    pub const fn effective_windows_drive_mode(&self) -> DriveMode {
        self.windows.effective_drive_mode(self.drive_mode)
    }

    /// Linux 向けの上書き設定を適用した実効駆動モードを返します。
    pub const fn effective_linux_drive_mode(&self) -> DriveMode {
        self.linux.effective_drive_mode(self.drive_mode)
    }
}
