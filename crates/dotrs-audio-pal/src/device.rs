use alloc::string::String;
use alloc::vec::Vec;

use crate::backend::{PalActiveBackend, PalLinuxBackendPolicy, PalShareMode};

/// PAL 層でのデバイス入出力方向です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PalDeviceDirection {
    Output,
    Capture,
}

/// PAL 層でのデバイス選択条件です。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum PalDeviceSelector {
    #[default]
    SystemDefault,
    ById(String),
    ByNameSubstring(String),
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || n.len() > h.len() {
        return false;
    }
    let limit = h.len().saturating_sub(n.len());
    let mut i = 0usize;
    while i <= limit {
        let end = i.saturating_add(n.len());
        if let Some(sub) = h.get(i..end)
            && sub.eq_ignore_ascii_case(n)
        {
            return true;
        }
        i = i.saturating_add(1);
    }
    false
}

impl PalDeviceSelector {
    /// デバイス情報（ID・表示名・既定フラグ）がこの選択条件に一致するか判定します。
    pub fn matches_fields(&self, id: &str, name: &str, is_default: bool) -> bool {
        match self {
            Self::SystemDefault => is_default,
            Self::ById(target) => {
                if id == target.as_str() {
                    return true;
                }
                if let Some(raw) = id.strip_prefix("pulse:")
                    && raw == target.as_str()
                {
                    return true;
                }
                if let Some(raw) = id.strip_prefix("alsa:")
                    && raw == target.as_str()
                {
                    return true;
                }
                false
            }
            Self::ByNameSubstring(query) => {
                if query.is_empty() {
                    return false;
                }
                contains_ignore_ascii_case(name, query.as_str())
                    || contains_ignore_ascii_case(id, query.as_str())
            }
        }
    }

    /// `PalDeviceInfo` に対して選択条件一致を判定します。
    pub fn matches_info(&self, info: &PalDeviceInfo) -> bool {
        self.matches_fields(info.id.as_str(), info.name.as_str(), info.is_default)
    }

    /// 明示デバイスが指定されているか（`SystemDefault` 以外か）を返します。
    pub const fn is_explicit(&self) -> bool {
        !matches!(self, Self::SystemDefault)
    }
}

/// PAL 層で列挙されたハードウェアデバイス情報です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PalDeviceInfo {
    pub id: String,
    pub name: String,
    pub direction: PalDeviceDirection,
    pub backend: PalActiveBackend,
    pub is_default: bool,
    pub preferred_sample_rate: Option<u32>,
    pub preferred_channels: Option<u16>,
    pub supports_exclusive: bool,
}

/// オープン済みバックエンドが確定した実デバイス・共有モード情報です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PalOpenedMeta {
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub effective_share_mode: PalShareMode,
    pub hardware_buffer_frames: Option<u32>,
}

impl Default for PalOpenedMeta {
    fn default() -> Self {
        Self::new()
    }
}

impl PalOpenedMeta {
    /// 既定値（メタ情報なし・共有モード）で構築します。
    pub const fn new() -> Self {
        Self {
            device_id: None,
            device_name: None,
            effective_share_mode: PalShareMode::Shared,
            hardware_buffer_frames: None,
        }
    }
}

/// 実 OS のオーディオエンドポイント一覧を非パニックで列挙します。
/// デバイス不在・サウンドサーバー未起動時は空ベクタを返します。
pub fn enumerate_hardware_devices(
    direction: PalDeviceDirection,
    linux_policy: PalLinuxBackendPolicy,
) -> Vec<PalDeviceInfo> {
    #[cfg(windows)]
    {
        let _ = linux_policy;
        crate::windows_device::enumerate_wasapi_devices(direction)
    }
    #[cfg(target_os = "linux")]
    {
        let mut out = Vec::new();
        match linux_policy {
            PalLinuxBackendPolicy::PulseSocketOnly => {
                out.extend(crate::linux_pulse_devices::enumerate_pulse_devices(
                    direction,
                ));
            }
            PalLinuxBackendPolicy::AlsaOnly => {
                out.extend(crate::linux_alsa_devices::enumerate_alsa_devices(direction));
            }
            PalLinuxBackendPolicy::PulseThenAlsa => {
                out.extend(crate::linux_pulse_devices::enumerate_pulse_devices(
                    direction,
                ));
                out.extend(crate::linux_alsa_devices::enumerate_alsa_devices(direction));
            }
            PalLinuxBackendPolicy::AlsaThenPulse => {
                out.extend(crate::linux_alsa_devices::enumerate_alsa_devices(direction));
                out.extend(crate::linux_pulse_devices::enumerate_pulse_devices(
                    direction,
                ));
            }
        }
        out
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (direction, linux_policy);
        Vec::new()
    }
}
