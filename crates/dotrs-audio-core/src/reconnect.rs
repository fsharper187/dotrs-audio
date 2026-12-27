use crate::options::DeviceFallbackPolicy;

const MAX_RECONNECT_ATTEMPTS: u32 = 64;
const MAX_RETRY_INTERVAL_MS: u32 = 10_000;

/// ストリーム切断検知時の自動再接続モードです。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ReconnectMode {
    #[default]
    Disabled,
    SameDevice,
    SameDeviceThenDefault,
    SystemDefaultOnly,
}

/// ストリーム切断時の自動復旧ポリシーです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReconnectPolicy {
    mode: ReconnectMode,
    max_attempts: u32,
    retry_interval_ms: u32,
    exhausted_fallback: DeviceFallbackPolicy,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl ReconnectPolicy {
    /// 既定値（自動再接続無効 / 最大 3 回 / 100ms / 枯渇時 `ReturnError`）で構築します。
    pub const fn new() -> Self {
        Self {
            mode: ReconnectMode::Disabled,
            max_attempts: 3,
            retry_interval_ms: 100,
            exhausted_fallback: DeviceFallbackPolicy::ReturnError,
        }
    }

    /// 同一デバイス再試行後、不在時にシステム既定へ切り替えるプリセットです。
    pub const fn same_or_default() -> Self {
        Self {
            mode: ReconnectMode::SameDeviceThenDefault,
            max_attempts: 5,
            retry_interval_ms: 100,
            exhausted_fallback: DeviceFallbackPolicy::ReturnError,
        }
    }

    /// 切断前と同一デバイスのみへ再接続するプリセットです。
    pub const fn same_device() -> Self {
        Self {
            mode: ReconnectMode::SameDevice,
            max_attempts: 5,
            retry_interval_ms: 100,
            exhausted_fallback: DeviceFallbackPolicy::ReturnError,
        }
    }

    /// 切断検知時に即座にシステム既定デバイスへ切り替えるプリセットです。
    pub const fn system_default() -> Self {
        Self {
            mode: ReconnectMode::SystemDefaultOnly,
            max_attempts: 5,
            retry_interval_ms: 100,
            exhausted_fallback: DeviceFallbackPolicy::ReturnError,
        }
    }

    /// 自動再接続モードを設定します。
    pub const fn with_mode(mut self, mode: ReconnectMode) -> Self {
        self.mode = mode;
        self
    }

    /// 最大再試行回数を設定します（上限 64 回でクランプ）。
    pub const fn with_max_attempts(mut self, max_attempts: u32) -> Self {
        self.max_attempts = if max_attempts > MAX_RECONNECT_ATTEMPTS {
            MAX_RECONNECT_ATTEMPTS
        } else {
            max_attempts
        };
        self
    }

    /// 非ブロッキング再試行間隔（ミリ秒）を設定します（上限 10,000ms でクランプ、`0` は即時試行）。
    pub const fn with_retry_interval_ms(mut self, retry_interval_ms: u32) -> Self {
        self.retry_interval_ms = if retry_interval_ms > MAX_RETRY_INTERVAL_MS {
            MAX_RETRY_INTERVAL_MS
        } else {
            retry_interval_ms
        };
        self
    }

    /// 最大試行回数枯渇時のフォールバック方針を設定します。
    pub const fn with_exhausted_fallback(mut self, fallback: DeviceFallbackPolicy) -> Self {
        self.exhausted_fallback = fallback;
        self
    }

    /// 自動再接続モードを返します。
    pub const fn mode(&self) -> ReconnectMode {
        self.mode
    }

    /// 最大再試行回数を返します。
    pub const fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    /// 非ブロッキング再試行間隔（ミリ秒）を返します。
    pub const fn retry_interval_ms(&self) -> u32 {
        self.retry_interval_ms
    }

    /// 最大試行回数枯渇時のフォールバック方針を返します。
    pub const fn exhausted_fallback(&self) -> DeviceFallbackPolicy {
        self.exhausted_fallback
    }

    /// 再接続が有効かどうかを返します。
    pub const fn is_enabled(&self) -> bool {
        !matches!(self.mode, ReconnectMode::Disabled) && self.max_attempts > 0
    }
}
