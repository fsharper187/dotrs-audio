use core::ffi::{c_int, c_long, c_ulong, c_void};

use crate::backend::{PalError, PalStreamFormat};
use crate::capture::{PalCaptureConfig, PalCaptureMode};
use crate::capture_codec::PcmCaptureEncoding;
use crate::device::PalDeviceSelector;
use crate::linux_alsa_capture_dl::find_aloop_card_index;
use crate::linux_alsa_devices::parse_alsa_hw_card_dev;
use crate::linux_alsa_ioctl::{
    ACCESS_RW_INTERLEAVED, INTERVAL_BUFFER_SIZE, INTERVAL_CHANNELS, INTERVAL_PERIOD_SIZE,
    INTERVAL_RATE, MASK_ACCESS, MASK_FORMAT, SNDRV_PCM_IOCTL_DROP, SNDRV_PCM_IOCTL_PAUSE,
    SNDRV_PCM_IOCTL_PREPARE, SNDRV_PCM_IOCTL_PVERSION, SNDRV_PCM_IOCTL_RESUME,
    SNDRV_PCM_IOCTL_START, SndPcmHwParams, SndXferi, hw_commit, hw_refine, ior,
    try_refine_single_interval,
};
use crate::linux_sys::{
    EINVAL, FdGuard, O_CLOEXEC, O_NONBLOCK, O_RDONLY, O_RDWR, last_errno, open_path_raw,
    sys_ioctl_none, sys_ioctl_ptr,
};

const SNDRV_PCM_IOCTL_READI_FRAMES: c_ulong = ior::<SndXferi>(b'A', 0x51);
const MAX_CARDS: u8 = 8;
const MAX_DEVS: u8 = 4;

const IOCTL_CAPTURE_FORMATS: [(u32, PcmCaptureEncoding); 6] = [
    (14, PcmCaptureEncoding::Float32Le),
    (2, PcmCaptureEncoding::S16Le),
    (10, PcmCaptureEncoding::S32Le),
    (32, PcmCaptureEncoding::S24Packed3Le),
    (6, PcmCaptureEncoding::S24In32Le),
    (1, PcmCaptureEncoding::U8),
];

/// Tier 2：`/dev/snd/pcmC*D*c` カーネル `ioctl` 直結 ALSA 録音デバイスです。
pub struct AlsaCaptureIoctlDevice {
    fd: FdGuard,
    pub stream_format: PalStreamFormat,
    pub encoding: PcmCaptureEncoding,
    pub frame_bytes: usize,
    pub period_frames: usize,
}

impl AlsaCaptureIoctlDevice {
    pub const fn raw_fd(&self) -> i32 {
        self.fd.raw()
    }

    /// 非ブロッキングでインターリーブ PCM フレームを読み出します（失敗時は `-errno`）。
    pub fn readi(&self, dst_bytes: &mut [u8], frames: usize) -> c_long {
        let mut xfer = SndXferi {
            result: 0,
            buf: dst_bytes.as_mut_ptr().cast::<c_void>(),
            frames: frames as c_ulong,
        };
        let rc = sys_ioctl_ptr(
            self.fd.raw(),
            SNDRV_PCM_IOCTL_READI_FRAMES,
            (&mut xfer as *mut SndXferi).cast::<c_void>(),
        );
        if rc < 0 {
            -(last_errno() as c_long)
        } else {
            xfer.result
        }
    }

    pub fn prepare(&self) -> c_int {
        if sys_ioctl_none(self.fd.raw(), SNDRV_PCM_IOCTL_PREPARE) < 0 {
            -last_errno()
        } else {
            0
        }
    }

    pub fn start(&self) -> c_int {
        if sys_ioctl_none(self.fd.raw(), SNDRV_PCM_IOCTL_START) < 0 {
            -last_errno()
        } else {
            0
        }
    }

    pub fn drop_stream(&self) -> c_int {
        if sys_ioctl_none(self.fd.raw(), SNDRV_PCM_IOCTL_DROP) < 0 {
            -last_errno()
        } else {
            0
        }
    }

    pub fn pause(&self, paused: bool) -> c_int {
        let mut enable: c_int = if paused { 1 } else { 0 };
        let rc = sys_ioctl_ptr(
            self.fd.raw(),
            SNDRV_PCM_IOCTL_PAUSE,
            (&mut enable as *mut c_int).cast::<c_void>(),
        );
        if rc < 0 { -last_errno() } else { 0 }
    }

    pub fn resume_hw(&self) -> c_int {
        if sys_ioctl_none(self.fd.raw(), SNDRV_PCM_IOCTL_RESUME) < 0 {
            -last_errno()
        } else {
            0
        }
    }
}

impl Drop for AlsaCaptureIoctlDevice {
    fn drop(&mut self) {
        let _ = self.drop_stream();
    }
}

fn format_capture_node_path(card: u8, dev: u8, out: &mut [u8; 32]) -> usize {
    let prefix = b"/dev/snd/pcmC";
    let mut pos = 0usize;
    if let Some(dst) = out.get_mut(..prefix.len()) {
        dst.copy_from_slice(prefix);
        pos = prefix.len();
    }
    if card >= 10
        && let Some(slot) = out.get_mut(pos)
    {
        *slot = b'0'.saturating_add(card / 10);
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'0'.saturating_add(card % 10);
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'D';
        pos = pos.saturating_add(1);
    }
    if dev >= 10
        && let Some(slot) = out.get_mut(pos)
    {
        *slot = b'0'.saturating_add(dev / 10);
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'0'.saturating_add(dev % 10);
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'c';
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = 0;
        pos = pos.saturating_add(1);
    }
    pos
}

fn open_capture_char_device(path_with_nul: &[u8]) -> Option<FdGuard> {
    let mut raw_fd = open_path_raw(path_with_nul, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
    if raw_fd < 0 && last_errno() == EINVAL {
        raw_fd = open_path_raw(path_with_nul, O_RDWR | O_NONBLOCK | O_CLOEXEC);
    }
    let fd = FdGuard::from_raw(raw_fd)?;
    let mut pversion: c_int = 0;
    let rc = sys_ioctl_ptr(
        fd.raw(),
        SNDRV_PCM_IOCTL_PVERSION,
        (&mut pversion as *mut c_int).cast::<c_void>(),
    );
    if rc < 0 {
        return None;
    }
    Some(fd)
}

fn negotiate_capture_ioctl_params(
    fd: i32,
    config: &PalCaptureConfig,
) -> Result<(PalStreamFormat, PcmCaptureEncoding, usize, usize), PalError> {
    let mut params = SndPcmHwParams::any();
    if !hw_refine(fd, &mut params) {
        return Err(PalError::DeviceUnavailable);
    }
    if let Some(access_mask) = params.masks.get_mut(MASK_ACCESS) {
        access_mask.set_only(ACCESS_RW_INTERLEAVED);
    }
    if !hw_refine(fd, &mut params) {
        return Err(PalError::UnsupportedFormat);
    }

    let mut chosen: Option<PcmCaptureEncoding> = None;
    for &(fmt_bit, enc) in &IOCTL_CAPTURE_FORMATS {
        let supported = params
            .masks
            .get(MASK_FORMAT)
            .map(|m| m.contains(fmt_bit))
            .unwrap_or(false);
        if !supported {
            continue;
        }
        let mut trial = params;
        if let Some(fmt_mask) = trial.masks.get_mut(MASK_FORMAT) {
            fmt_mask.set_only(fmt_bit);
        }
        if hw_refine(fd, &mut trial) {
            params = trial;
            chosen = Some(enc);
            break;
        }
    }
    let Some(encoding) = chosen else {
        return Err(PalError::UnsupportedFormat);
    };

    let ch_interval = params
        .intervals
        .get(INTERVAL_CHANNELS)
        .copied()
        .ok_or(PalError::UnsupportedFormat)?;
    let ch_min = ch_interval.effective_min().max(1);
    let ch_max = ch_interval.effective_max();
    if ch_min > ch_max {
        return Err(PalError::UnsupportedFormat);
    }
    let target_ch = (config.format().channels() as u32).clamp(ch_min, ch_max);
    if target_ch > (config.max_channels() as u32) {
        return Err(PalError::QuotaExceeded);
    }
    if let Some(slot) = params.intervals.get_mut(INTERVAL_CHANNELS) {
        slot.set_single(target_ch);
    }
    if !hw_refine(fd, &mut params) {
        return Err(PalError::UnsupportedFormat);
    }

    let rate_interval = params
        .intervals
        .get(INTERVAL_RATE)
        .copied()
        .ok_or(PalError::UnsupportedFormat)?;
    let rate_min = rate_interval.effective_min().max(1);
    let rate_max = rate_interval.effective_max();
    if rate_min > rate_max {
        return Err(PalError::UnsupportedFormat);
    }
    let target_rate = config.format().sample_rate().clamp(rate_min, rate_max);
    if target_rate > config.max_sample_rate() {
        return Err(PalError::QuotaExceeded);
    }
    try_refine_single_interval(fd, &mut params, INTERVAL_RATE, target_rate);

    let target_period = (config.buffer_frames() / 4).clamp(64, 1_024) as u32;
    try_refine_single_interval(fd, &mut params, INTERVAL_PERIOD_SIZE, target_period);

    let target_buffer = config
        .buffer_frames()
        .max((target_period as usize).saturating_mul(2)) as u32;
    try_refine_single_interval(fd, &mut params, INTERVAL_BUFFER_SIZE, target_buffer);

    if !hw_commit(fd, &mut params) {
        return Err(PalError::DeviceUnavailable);
    }
    if sys_ioctl_none(fd, SNDRV_PCM_IOCTL_PREPARE) < 0 {
        return Err(PalError::DeviceUnavailable);
    }
    if sys_ioctl_none(fd, SNDRV_PCM_IOCTL_START) < 0 {
        return Err(PalError::DeviceUnavailable);
    }

    let actual_ch = params
        .intervals
        .get(INTERVAL_CHANNELS)
        .map(|i| i.effective_min())
        .unwrap_or(target_ch);
    let actual_rate = if params.rate_den > 0 {
        params.rate_num / params.rate_den
    } else {
        params
            .intervals
            .get(INTERVAL_RATE)
            .map(|i| i.effective_min())
            .unwrap_or(target_rate)
    };
    if actual_ch == 0 || actual_rate == 0 {
        return Err(PalError::InvalidConfig);
    }
    if actual_ch > (config.max_channels() as u32) || actual_rate > config.max_sample_rate() {
        return Err(PalError::QuotaExceeded);
    }

    let period_frames = params
        .intervals
        .get(INTERVAL_PERIOD_SIZE)
        .map(|i| i.effective_min() as usize)
        .unwrap_or(target_period as usize)
        .clamp(1, 16_384);
    let frame_bytes = (actual_ch as usize)
        .checked_mul(encoding.bytes_per_sample())
        .ok_or(PalError::QuotaExceeded)?;
    if frame_bytes == 0 {
        return Err(PalError::InvalidConfig);
    }

    Ok((
        PalStreamFormat::new(
            actual_rate,
            actual_ch as u16,
            encoding.to_pal_sample_format(),
        ),
        encoding,
        frame_bytes,
        period_frames,
    ))
}

fn try_open_ioctl_node(
    card: u8,
    dev: u8,
    config: &PalCaptureConfig,
    path_buf: &mut [u8; 32],
) -> Result<AlsaCaptureIoctlDevice, PalError> {
    let path_len = format_capture_node_path(card, dev, path_buf);
    let c_path = path_buf.get(..path_len).ok_or(PalError::InvalidConfig)?;
    let fd = open_capture_char_device(c_path).ok_or(PalError::DeviceUnavailable)?;
    let (stream_format, encoding, frame_bytes, period_frames) =
        negotiate_capture_ioctl_params(fd.raw(), config)?;
    Ok(AlsaCaptureIoctlDevice {
        fd,
        stream_format,
        encoding,
        frame_bytes,
        period_frames,
    })
}

/// Tier 2：`/dev/snd/pcmC*D*c` を探索・`ioctl` 初期化して ALSA 録音デバイスを開きます。
pub fn open_alsa_capture_ioctl_device(
    config: &PalCaptureConfig,
) -> Result<AlsaCaptureIoctlDevice, PalError> {
    let mut path_buf = [0u8; 32];
    if let PalDeviceSelector::ById(target) = config.device_selector() {
        let Some((card, dev)) = parse_alsa_hw_card_dev(target.as_str()) else {
            return Err(PalError::DeviceNotFound);
        };
        return match try_open_ioctl_node(card, dev, config, &mut path_buf) {
            Ok(d) => Ok(d),
            Err(PalError::QuotaExceeded) => Err(PalError::QuotaExceeded),
            Err(_) => Err(PalError::DeviceNotFound),
        };
    }

    if config.linux_capture_mode() == PalCaptureMode::Loopback {
        let Some(card) = find_aloop_card_index() else {
            return Err(PalError::DeviceUnavailable);
        };
        for dev in [1u8, 0u8] {
            match try_open_ioctl_node(card, dev, config, &mut path_buf) {
                Ok(dev_obj) => return Ok(dev_obj),
                Err(PalError::QuotaExceeded) => return Err(PalError::QuotaExceeded),
                Err(_) => continue,
            }
        }
        return Err(PalError::DeviceUnavailable);
    }

    let mut card = 0u8;
    while card < MAX_CARDS {
        let mut dev = 0u8;
        while dev < MAX_DEVS {
            match try_open_ioctl_node(card, dev, config, &mut path_buf) {
                Ok(dev_obj) => return Ok(dev_obj),
                Err(PalError::QuotaExceeded) => return Err(PalError::QuotaExceeded),
                Err(_) => {}
            }
            dev = dev.saturating_add(1);
        }
        card = card.saturating_add(1);
    }
    Err(PalError::DeviceUnavailable)
}
