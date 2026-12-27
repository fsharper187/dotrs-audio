use alloc::string::String;
use core::fmt;

use crate::error::{AudioError, AudioErrorKind};
use crate::options::ActiveBackend;
use crate::quota::AudioQuota;

/// オーディオデバイスの入出力方向です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceDirection {
    Output,
    Capture,
}

fn validate_device_text(text: &str, quota: &AudioQuota) -> Result<(), AudioError> {
    quota.validate_device_id_bytes(text.len())?;
    for &b in text.as_bytes() {
        if b == 0 || b < 0x20 || b == 0x7F {
            return Err(AudioError::new(
                AudioErrorKind::InvalidParameter,
                "デバイス識別子または検索文字列に制御文字は含められません",
            ));
        }
    }
    Ok(())
}

fn sanitize_device_name(name: &str, fallback_id: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    let mut prev_space = false;
    for ch in name.chars() {
        let code = ch as u32;
        if ch == '\t' || ch == '\n' || ch == '\r' || ch == ' ' {
            if !prev_space && !cleaned.is_empty() {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if code < 0x20 || code == 0x7F {
            continue;
        }
        cleaned.push(ch);
        prev_space = false;
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        String::from(fallback_id)
    } else if trimmed.len() == cleaned.len() {
        cleaned
    } else {
        String::from(trimmed)
    }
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

/// 検証済みのオーディオデバイス識別子です。
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AudioDeviceId {
    value: String,
}

impl AudioDeviceId {
    /// 既定クォータで検証してデバイス識別子を構築します。
    pub fn create(id: &str) -> Result<Self, AudioError> {
        let quota = AudioQuota::new();
        Self::create_with_quota(id, &quota)
    }

    /// 指定クォータで検証してデバイス識別子を構築します。
    pub fn create_with_quota(id: &str, quota: &AudioQuota) -> Result<Self, AudioError> {
        validate_device_text(id, quota)?;
        Ok(Self {
            value: String::from(id),
        })
    }

    /// 内部の識別子文字列を返します。
    pub fn as_str(&self) -> &str {
        self.value.as_str()
    }
}

impl fmt::Display for AudioDeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.value.as_str())
    }
}

/// 列挙されたオーディオデバイスのメタ情報です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AudioDeviceInfo {
    id: AudioDeviceId,
    name: String,
    direction: DeviceDirection,
    backend: ActiveBackend,
    is_default: bool,
    preferred_sample_rate: Option<u32>,
    preferred_channels: Option<u16>,
    supports_exclusive: bool,
}

impl AudioDeviceInfo {
    /// 検証済み ID からデバイス情報を構築します（表示名の制御文字は自動除去されます）。
    pub fn new(
        id: AudioDeviceId,
        name: &str,
        direction: DeviceDirection,
        backend: ActiveBackend,
    ) -> Self {
        let clean_name = sanitize_device_name(name, id.as_str());
        Self {
            id,
            name: clean_name,
            direction,
            backend,
            is_default: false,
            preferred_sample_rate: None,
            preferred_channels: None,
            supports_exclusive: false,
        }
    }

    /// 既定クォータで ID を検証してデバイス情報を構築します。
    pub fn create(
        id: &str,
        name: &str,
        direction: DeviceDirection,
        backend: ActiveBackend,
    ) -> Result<Self, AudioError> {
        let quota = AudioQuota::new();
        Self::create_with_quota(id, name, direction, backend, &quota)
    }

    /// 指定クォータで ID を検証してデバイス情報を構築します。
    pub fn create_with_quota(
        id: &str,
        name: &str,
        direction: DeviceDirection,
        backend: ActiveBackend,
        quota: &AudioQuota,
    ) -> Result<Self, AudioError> {
        let device_id = AudioDeviceId::create_with_quota(id, quota)?;
        Ok(Self::new(device_id, name, direction, backend))
    }

    /// システム既定デバイスかどうかを設定します。
    pub const fn with_default(mut self, is_default: bool) -> Self {
        self.is_default = is_default;
        self
    }

    /// 推奨サンプルレート（Hz）と推奨チャンネル数をまとめて設定します。
    pub const fn with_preferred_format(mut self, sample_rate: u32, channels: u16) -> Self {
        self.preferred_sample_rate = Some(sample_rate);
        self.preferred_channels = Some(channels);
        self
    }

    /// 推奨サンプルレート（Hz）を設定します。
    pub const fn with_preferred_sample_rate(mut self, sample_rate: Option<u32>) -> Self {
        self.preferred_sample_rate = sample_rate;
        self
    }

    /// 推奨チャンネル数を設定します。
    pub const fn with_preferred_channels(mut self, channels: Option<u16>) -> Self {
        self.preferred_channels = channels;
        self
    }

    /// 排他モード対応可否フラグを設定します。
    pub const fn with_supports_exclusive(mut self, supports_exclusive: bool) -> Self {
        self.supports_exclusive = supports_exclusive;
        self
    }

    /// デバイス ID を返します。
    pub const fn id(&self) -> &AudioDeviceId {
        &self.id
    }

    /// 人間可読な表示名を返します。
    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    /// 入出力方向を返します。
    pub const fn direction(&self) -> DeviceDirection {
        self.direction
    }

    /// デバイスを提供するバックエンド種別を返します。
    pub const fn backend(&self) -> ActiveBackend {
        self.backend
    }

    /// システム既定デバイスかどうかを返します。
    pub const fn is_default(&self) -> bool {
        self.is_default
    }

    /// 取得可能な場合の推奨サンプルレート（Hz）を返します。
    pub const fn preferred_sample_rate(&self) -> Option<u32> {
        self.preferred_sample_rate
    }

    /// 取得可能な場合の推奨チャンネル数を返します。
    pub const fn preferred_channels(&self) -> Option<u16> {
        self.preferred_channels
    }

    /// 排他モード対応可否を返します。
    pub const fn supports_exclusive(&self) -> bool {
        self.supports_exclusive
    }
}

/// ストリーム作成時のデバイス選択指定です。
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DeviceSelector {
    SystemDefault,
    ById(AudioDeviceId),
    ByNameSubstring(String),
}

impl Default for DeviceSelector {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceSelector {
    /// 既定値（`SystemDefault`）を構築します。
    pub const fn new() -> Self {
        Self::SystemDefault
    }

    /// 検証済み `AudioDeviceId` による明示選択を構築します。
    pub const fn from_id(id: AudioDeviceId) -> Self {
        Self::ById(id)
    }

    /// 既定クォータで検証し、デバイス ID 完全一致セレクタを構築します。
    pub fn create_by_id(id: &str) -> Result<Self, AudioError> {
        let quota = AudioQuota::new();
        Self::create_by_id_with_quota(id, &quota)
    }

    /// 指定クォータで検証し、デバイス ID 完全一致セレクタを構築します。
    pub fn create_by_id_with_quota(id: &str, quota: &AudioQuota) -> Result<Self, AudioError> {
        let device_id = AudioDeviceId::create_with_quota(id, quota)?;
        Ok(Self::ById(device_id))
    }

    /// 既定クォータで検証し、表示名／ID 部分一致セレクタを構築します。
    pub fn create_by_name(query: &str) -> Result<Self, AudioError> {
        let quota = AudioQuota::new();
        Self::create_by_name_with_quota(query, &quota)
    }

    /// 指定クォータで検証し、表示名／ID 部分一致セレクタを構築します。
    pub fn create_by_name_with_quota(query: &str, quota: &AudioQuota) -> Result<Self, AudioError> {
        validate_device_text(query, quota)?;
        Ok(Self::ByNameSubstring(String::from(query)))
    }

    /// 対象のデバイス情報がこの選択条件に合致するかを決定論的に判定します。
    pub fn matches(&self, info: &AudioDeviceInfo) -> bool {
        match self {
            Self::SystemDefault => info.is_default(),
            Self::ById(target) => {
                let id_str = info.id().as_str();
                let target_str = target.as_str();
                if id_str == target_str {
                    return true;
                }
                if let Some(raw) = id_str.strip_prefix("pulse:")
                    && raw == target_str
                {
                    return true;
                }
                if let Some(raw) = id_str.strip_prefix("alsa:")
                    && raw == target_str
                {
                    return true;
                }
                false
            }
            Self::ByNameSubstring(query) => {
                if query.is_empty() {
                    return false;
                }
                contains_ignore_ascii_case(info.name(), query.as_str())
                    || contains_ignore_ascii_case(info.id().as_str(), query.as_str())
            }
        }
    }
}
