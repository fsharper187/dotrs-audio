use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use dotrs::System::Threading::Mutex;

use crate::device::{AudioDeviceId, AudioDeviceInfo, DeviceDirection, DeviceSelector};
use crate::error::{AudioError, AudioErrorKind};
use crate::format::sample_i16_to_f32;
use crate::options::ActiveBackend;

struct VirtualDeviceEntry {
    info: AudioDeviceInfo,
    online: bool,
    plug_epoch: u64,
    output_samples: Vec<f32>,
    capture_queue: Vec<f32>,
    capture_read_pos: usize,
}

impl VirtualDeviceEntry {
    fn new(info: AudioDeviceInfo) -> Self {
        Self {
            info,
            online: true,
            plug_epoch: 1,
            output_samples: Vec::new(),
            capture_queue: Vec::new(),
            capture_read_pos: 0,
        }
    }

    fn pending_capture_samples(&self) -> usize {
        self.capture_queue
            .len()
            .saturating_sub(self.capture_read_pos)
    }

    fn compact_capture_queue(&mut self) {
        if self.capture_read_pos == 0 {
            return;
        }
        let remain = self.pending_capture_samples();
        if remain == 0 {
            self.capture_queue.clear();
            self.capture_read_pos = 0;
            return;
        }
        if self.capture_read_pos.saturating_mul(2) >= self.capture_queue.len() {
            let mut dst = 0usize;
            while dst < remain {
                let src = self.capture_read_pos.saturating_add(dst);
                let Some(val) = self.capture_queue.get(src).copied() else {
                    break;
                };
                if let Some(slot) = self.capture_queue.get_mut(dst) {
                    *slot = val;
                }
                dst = dst.saturating_add(1);
            }
            self.capture_queue.truncate(dst);
            self.capture_read_pos = 0;
        }
    }
}

struct VirtualBusInner {
    devices: Vec<VirtualDeviceEntry>,
}

impl VirtualBusInner {
    const fn new() -> Self {
        Self {
            devices: Vec::new(),
        }
    }
}

/// 3 環境共通ヘッドレス検証用のスレッド安全な仮想ホットプラグ・デバイスバスです。
#[derive(Clone)]
pub struct VirtualDeviceBus {
    inner: Arc<Mutex<VirtualBusInner>>,
}

impl fmt::Debug for VirtualDeviceBus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VirtualDeviceBus")
    }
}

impl PartialEq for VirtualDeviceBus {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for VirtualDeviceBus {}

impl Default for VirtualDeviceBus {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualDeviceBus {
    /// 空の仮想デバイスバスを構築します。
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(VirtualBusInner::new())),
        }
    }

    /// 仮想デバイス情報を登録し、割り当てられたデバイス ID を返します。
    pub fn register_device(&self, info: AudioDeviceInfo) -> Result<AudioDeviceId, AudioError> {
        let id = info.id().clone();
        let direction = info.direction();
        let make_default = info.is_default();
        let mut guard = self.inner.lock();
        if guard.devices.iter().any(|d| d.info.id() == &id) {
            return Err(AudioError::new(
                AudioErrorKind::InvalidParameter,
                "同一 ID の仮想デバイスが既に登録されています",
            ));
        }
        if make_default {
            for entry in &mut guard.devices {
                if entry.info.direction() == direction && entry.info.is_default() {
                    entry.info = entry.info.clone().with_default(false);
                }
            }
        }
        guard.devices.push(VirtualDeviceEntry::new(info));
        Ok(id)
    }

    /// 仮想再生デバイスを登録します。
    pub fn register_output_device(
        &self,
        id: &str,
        name: &str,
        sample_rate: u32,
        channels: u16,
        is_default: bool,
    ) -> Result<AudioDeviceId, AudioError> {
        let info =
            AudioDeviceInfo::create(id, name, DeviceDirection::Output, ActiveBackend::Memory)?
                .with_default(is_default)
                .with_preferred_format(sample_rate, channels)
                .with_supports_exclusive(true);
        self.register_device(info)
    }

    /// 仮想録音デバイスを登録します。
    pub fn register_capture_device(
        &self,
        id: &str,
        name: &str,
        sample_rate: u32,
        channels: u16,
        is_default: bool,
    ) -> Result<AudioDeviceId, AudioError> {
        let info =
            AudioDeviceInfo::create(id, name, DeviceDirection::Capture, ActiveBackend::Memory)?
                .with_default(is_default)
                .with_preferred_format(sample_rate, channels)
                .with_supports_exclusive(true);
        self.register_device(info)
    }

    /// 指定 ID の仮想デバイスを抜去状態にし、稼働中セッションを切断させます。
    pub fn unplug_device(&self, id: &AudioDeviceId) -> bool {
        let mut guard = self.inner.lock();
        if let Some(entry) = guard.devices.iter_mut().find(|d| d.info.id() == id) {
            entry.online = false;
            entry.plug_epoch = entry.plug_epoch.saturating_add(1);
            return true;
        }
        false
    }

    /// 指定 ID の仮想デバイスをオンライン状態へ復帰させます。
    pub fn replug_device(&self, id: &AudioDeviceId) -> bool {
        let mut guard = self.inner.lock();
        if let Some(entry) = guard.devices.iter_mut().find(|d| d.info.id() == id) {
            entry.online = true;
            return true;
        }
        false
    }

    /// 指定 ID の仮想デバイスを同方向の既定デバイスに設定します。
    pub fn set_default_device(&self, id: &AudioDeviceId) -> bool {
        let mut guard = self.inner.lock();
        let Some(direction) = guard
            .devices
            .iter()
            .find(|d| d.info.id() == id)
            .map(|d| d.info.direction())
        else {
            return false;
        };
        for entry in &mut guard.devices {
            if entry.info.direction() == direction {
                let is_target = entry.info.id() == id;
                entry.info = entry.info.clone().with_default(is_target);
            }
        }
        true
    }

    /// 指定 ID の仮想デバイスが現在オンラインかを返します。
    pub fn is_device_online(&self, id: &AudioDeviceId) -> bool {
        let guard = self.inner.lock();
        guard
            .devices
            .iter()
            .find(|d| d.info.id() == id)
            .map(|d| d.online)
            .unwrap_or(false)
    }

    /// 指定 ID・世代エポックの仮想セッションが生存しているかを返します。
    pub fn is_session_alive(&self, id: &AudioDeviceId, epoch: u64) -> bool {
        let guard = self.inner.lock();
        guard
            .devices
            .iter()
            .find(|d| d.info.id() == id)
            .map(|d| d.online && d.plug_epoch == epoch)
            .unwrap_or(false)
    }

    /// 指定方向のオンライン仮想デバイス一覧を返します。
    pub fn enumerate_devices(&self, direction: DeviceDirection) -> Vec<AudioDeviceInfo> {
        let guard = self.inner.lock();
        let mut out = Vec::new();
        for entry in &guard.devices {
            if entry.online && entry.info.direction() == direction {
                out.push(entry.info.clone());
            }
        }
        out
    }

    /// 指定方向のオンライン既定仮想デバイスを返します。
    pub fn default_device(&self, direction: DeviceDirection) -> Option<AudioDeviceInfo> {
        let guard = self.inner.lock();
        guard
            .devices
            .iter()
            .find(|d| d.online && d.info.direction() == direction && d.info.is_default())
            .map(|d| d.info.clone())
    }

    /// 方向とセレクタに基づいてオンライン仮想デバイスと現在の接続エポックを解決します。
    pub fn resolve_device(
        &self,
        direction: DeviceDirection,
        selector: &DeviceSelector,
    ) -> Result<(AudioDeviceInfo, u64), AudioError> {
        let guard = self.inner.lock();
        for entry in &guard.devices {
            if entry.online && entry.info.direction() == direction && selector.matches(&entry.info)
            {
                return Ok((entry.info.clone(), entry.plug_epoch));
            }
        }
        match selector {
            DeviceSelector::SystemDefault => {
                Err(AudioError::from_kind(AudioErrorKind::DeviceUnavailable))
            }
            DeviceSelector::ById(_) | DeviceSelector::ByNameSubstring(_) => {
                Err(AudioError::from_kind(AudioErrorKind::DeviceNotFound))
            }
        }
    }

    /// 仮想再生デバイスの捕捉バッファへサンプル列を追記します（切断時は `StreamDisconnected`）。
    pub fn append_output_samples(
        &self,
        id: &AudioDeviceId,
        epoch: u64,
        samples: &[f32],
    ) -> Result<(), AudioError> {
        let mut guard = self.inner.lock();
        let Some(entry) = guard.devices.iter_mut().find(|d| d.info.id() == id) else {
            return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
        };
        if !entry.online || entry.plug_epoch != epoch {
            return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
        }
        entry.output_samples.extend_from_slice(samples);
        Ok(())
    }

    /// 仮想再生デバイスへ出力された全サンプル列の複製を返します。
    pub fn captured_output_samples(&self, id: &AudioDeviceId) -> Vec<f32> {
        let guard = self.inner.lock();
        guard
            .devices
            .iter()
            .find(|d| d.info.id() == id)
            .map(|d| d.output_samples.clone())
            .unwrap_or_default()
    }

    /// 仮想再生デバイスへ出力されたサンプル列を取り出して空にします。
    pub fn take_captured_output_samples(&self, id: &AudioDeviceId) -> Vec<f32> {
        let mut guard = self.inner.lock();
        guard
            .devices
            .iter_mut()
            .find(|d| d.info.id() == id)
            .map(|d| core::mem::take(&mut d.output_samples))
            .unwrap_or_default()
    }

    /// 仮想録音デバイスへ `f32` フレームを注入します。
    pub fn inject_capture_frames_f32(
        &self,
        id: &AudioDeviceId,
        samples: &[f32],
    ) -> Result<usize, AudioError> {
        let mut guard = self.inner.lock();
        let Some(entry) = guard
            .devices
            .iter_mut()
            .find(|d| d.info.id() == id && d.info.direction() == DeviceDirection::Capture)
        else {
            return Err(AudioError::from_kind(AudioErrorKind::DeviceNotFound));
        };
        let ch = entry.info.preferred_channels().unwrap_or(1) as usize;
        if ch == 0 || samples.len() % ch != 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidDataLength));
        }
        entry.compact_capture_queue();
        entry.capture_queue.extend_from_slice(samples);
        Ok(samples.len() / ch)
    }

    /// 仮想録音デバイスへ `i16` フレームを注入します。
    pub fn inject_capture_frames_i16(
        &self,
        id: &AudioDeviceId,
        samples: &[i16],
    ) -> Result<usize, AudioError> {
        let mut guard = self.inner.lock();
        let Some(entry) = guard
            .devices
            .iter_mut()
            .find(|d| d.info.id() == id && d.info.direction() == DeviceDirection::Capture)
        else {
            return Err(AudioError::from_kind(AudioErrorKind::DeviceNotFound));
        };
        let ch = entry.info.preferred_channels().unwrap_or(1) as usize;
        if ch == 0 || samples.len() % ch != 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidDataLength));
        }
        entry.compact_capture_queue();
        entry.capture_queue.reserve(samples.len());
        for &s in samples {
            entry.capture_queue.push(sample_i16_to_f32(s));
        }
        Ok(samples.len() / ch)
    }

    /// 仮想録音デバイスからサンプル列を読み出します（切断時は `StreamDisconnected`）。
    pub fn read_capture_samples(
        &self,
        id: &AudioDeviceId,
        epoch: u64,
        out: &mut [f32],
    ) -> Result<usize, AudioError> {
        let mut guard = self.inner.lock();
        let Some(entry) = guard.devices.iter_mut().find(|d| d.info.id() == id) else {
            return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
        };
        if !entry.online || entry.plug_epoch != epoch {
            return Err(AudioError::from_kind(AudioErrorKind::StreamDisconnected));
        }
        let ch = entry.info.preferred_channels().unwrap_or(1) as usize;
        if ch == 0 {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidChannelCount));
        }
        let avail_frames = entry.pending_capture_samples() / ch;
        let req_frames = out.len() / ch;
        let take_frames = avail_frames.min(req_frames);
        if take_frames == 0 {
            return Ok(0);
        }
        let take_samples = take_frames.saturating_mul(ch);
        let start = entry.capture_read_pos;
        let end = start.saturating_add(take_samples);
        if let (Some(src), Some(dst)) = (
            entry.capture_queue.get(start..end),
            out.get_mut(..take_samples),
        ) {
            dst.copy_from_slice(src);
        } else {
            return Err(AudioError::from_kind(AudioErrorKind::InvalidDataLength));
        }
        entry.capture_read_pos = end;
        if entry.capture_read_pos >= entry.capture_queue.len() {
            entry.capture_queue.clear();
            entry.capture_read_pos = 0;
        }
        Ok(take_frames)
    }

    /// 仮想録音デバイスの未読フレーム数を返します。
    pub fn pending_capture_frames(&self, id: &AudioDeviceId) -> usize {
        let guard = self.inner.lock();
        guard
            .devices
            .iter()
            .find(|d| d.info.id() == id)
            .map(|d| {
                let ch = d.info.preferred_channels().unwrap_or(1) as usize;
                if ch == 0 {
                    0
                } else {
                    d.pending_capture_samples() / ch
                }
            })
            .unwrap_or(0)
    }
}
