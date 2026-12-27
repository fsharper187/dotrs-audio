use core::ffi::{c_int, c_long, c_ulong, c_void};
use core::mem::size_of;

use crate::backend::{PalError, PalHardwareConfig, PalSampleFormat, PalStreamFormat};
use crate::device::PalDeviceSelector;
use crate::linux_alsa_devices::parse_alsa_hw_card_dev;
use crate::linux_sys::{
    EACCES, FdGuard, O_CLOEXEC, O_NONBLOCK, O_RDWR, O_WRONLY, last_errno, open_path_raw,
    sys_ioctl_none, sys_ioctl_ptr,
};

const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;
const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;

const IOC_NONE: u32 = 0;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const fn ioc(dir: u32, kind: u8, nr: u8, size: usize) -> c_ulong {
    ((dir << IOC_DIRSHIFT)
        | ((kind as u32) << IOC_TYPESHIFT)
        | ((nr as u32) << IOC_NRSHIFT)
        | ((size as u32) << IOC_SIZESHIFT)) as c_ulong
}

const fn io(kind: u8, nr: u8) -> c_ulong {
    ioc(IOC_NONE, kind, nr, 0)
}

pub(crate) const fn ior<T>(kind: u8, nr: u8) -> c_ulong {
    ioc(IOC_READ, kind, nr, size_of::<T>())
}

const fn iow<T>(kind: u8, nr: u8) -> c_ulong {
    ioc(IOC_WRITE, kind, nr, size_of::<T>())
}

const fn iowr<T>(kind: u8, nr: u8) -> c_ulong {
    ioc(IOC_READ | IOC_WRITE, kind, nr, size_of::<T>())
}

pub(crate) const SNDRV_PCM_IOCTL_PVERSION: c_ulong = ior::<c_int>(b'A', 0x00);
const SNDRV_PCM_IOCTL_HW_REFINE: c_ulong = iowr::<SndPcmHwParams>(b'A', 0x10);
const SNDRV_PCM_IOCTL_HW_PARAMS: c_ulong = iowr::<SndPcmHwParams>(b'A', 0x11);
pub(crate) const SNDRV_PCM_IOCTL_PREPARE: c_ulong = io(b'A', 0x40);
pub(crate) const SNDRV_PCM_IOCTL_START: c_ulong = io(b'A', 0x42);
pub(crate) const SNDRV_PCM_IOCTL_DROP: c_ulong = io(b'A', 0x43);
pub(crate) const SNDRV_PCM_IOCTL_PAUSE: c_ulong = iow::<c_int>(b'A', 0x45);
pub(crate) const SNDRV_PCM_IOCTL_RESUME: c_ulong = io(b'A', 0x47);
const SNDRV_PCM_IOCTL_WRITEI_FRAMES: c_ulong = iow::<SndXferi>(b'A', 0x50);

pub(crate) const MASK_ACCESS: usize = 0;
pub(crate) const MASK_FORMAT: usize = 1;
pub(crate) const INTERVAL_CHANNELS: usize = 2;
pub(crate) const INTERVAL_RATE: usize = 3;
pub(crate) const INTERVAL_PERIOD_SIZE: usize = 5;
pub(crate) const INTERVAL_BUFFER_SIZE: usize = 9;

const INTERVAL_FLAG_OPENMIN: u32 = 1 << 0;
const INTERVAL_FLAG_OPENMAX: u32 = 1 << 1;
const INTERVAL_FLAG_INTEGER: u32 = 1 << 2;
const INTERVAL_FLAG_EMPTY: u32 = 1 << 3;

pub(crate) const ACCESS_RW_INTERLEAVED: u32 = 3;
const FORMAT_CANDIDATES: [(u32, PalSampleFormat, usize); 4] = [
    (14, PalSampleFormat::F32, 4), // FLOAT_LE
    (2, PalSampleFormat::I16, 2),  // S16_LE
    (10, PalSampleFormat::I32, 4), // S32_LE
    (32, PalSampleFormat::I24, 3), // S24_3LE
];

const MAX_CARDS: u8 = 8;
const MAX_DEVS: u8 = 4;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SndMask {
    bits: [u32; 8],
}

impl SndMask {
    const fn any() -> Self {
        Self {
            bits: [0xFFFF_FFFF; 8],
        }
    }

    const fn empty() -> Self {
        Self { bits: [0u32; 8] }
    }

    pub(crate) fn contains(&self, bit_index: u32) -> bool {
        let word = (bit_index as usize) / 32;
        let shift = bit_index % 32;
        match self.bits.get(word) {
            Some(&val) => (val & (1u32 << shift)) != 0,
            None => false,
        }
    }

    pub(crate) fn set_only(&mut self, bit_index: u32) {
        *self = Self::empty();
        let word = (bit_index as usize) / 32;
        let shift = bit_index % 32;
        if let Some(slot) = self.bits.get_mut(word) {
            *slot = 1u32 << shift;
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SndInterval {
    min: u32,
    max: u32,
    flags: u32,
}

impl SndInterval {
    const fn any() -> Self {
        Self {
            min: 0,
            max: u32::MAX,
            flags: 0,
        }
    }

    pub(crate) const fn effective_min(&self) -> u32 {
        if (self.flags & INTERVAL_FLAG_OPENMIN) != 0 {
            self.min.saturating_add(1)
        } else {
            self.min
        }
    }

    pub(crate) const fn effective_max(&self) -> u32 {
        if (self.flags & INTERVAL_FLAG_OPENMAX) != 0 {
            self.max.saturating_sub(1)
        } else {
            self.max
        }
    }

    pub(crate) fn set_single(&mut self, value: u32) {
        self.min = value;
        self.max = value;
        self.flags = INTERVAL_FLAG_INTEGER;
    }

    const fn is_empty(&self) -> bool {
        (self.flags & INTERVAL_FLAG_EMPTY) != 0
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SndPcmHwParams {
    flags: u32,
    pub(crate) masks: [SndMask; 3],
    mres: [SndMask; 5],
    pub(crate) intervals: [SndInterval; 12],
    ires: [SndInterval; 9],
    rmask: u32,
    cmask: u32,
    info: u32,
    msbits: u32,
    pub(crate) rate_num: u32,
    pub(crate) rate_den: u32,
    fifo_size: c_ulong,
    reserved: [u8; 64],
}

impl SndPcmHwParams {
    pub(crate) const fn any() -> Self {
        Self {
            flags: 0,
            masks: [SndMask::any(); 3],
            mres: [SndMask::empty(); 5],
            intervals: [SndInterval::any(); 12],
            ires: [SndInterval {
                min: 0,
                max: 0,
                flags: 0,
            }; 9],
            rmask: u32::MAX,
            cmask: 0,
            info: 0,
            msbits: 0,
            rate_num: 0,
            rate_den: 0,
            fifo_size: 0,
            reserved: [0u8; 64],
        }
    }
}

#[repr(C)]
pub(crate) struct SndXferi {
    pub(crate) result: c_long,
    pub(crate) buf: *mut c_void,
    pub(crate) frames: c_ulong,
}

#[cfg(target_pointer_width = "64")]
const _: [(); 32] = [(); size_of::<SndMask>()];
#[cfg(target_pointer_width = "64")]
const _: [(); 12] = [(); size_of::<SndInterval>()];
#[cfg(target_pointer_width = "64")]
const _: [(); 608] = [(); size_of::<SndPcmHwParams>()];
#[cfg(target_pointer_width = "64")]
const _: [(); 24] = [(); size_of::<SndXferi>()];

/// Tier 2：`/dev/snd/pcmC*D*p` カーネル `ioctl` 直結 ALSA PCM デバイスです。
pub struct AlsaIoctlDevice {
    fd: FdGuard,
    pub stream_format: PalStreamFormat,
    pub frame_bytes: usize,
    pub period_frames: usize,
}

impl AlsaIoctlDevice {
    /// 生 FD 値を返します（`poll` 待機用）。
    pub const fn raw_fd(&self) -> i32 {
        self.fd.raw()
    }

    /// 非ブロッキングでインターリーブ PCM フレームを書き込みます。
    /// 成功時は書き込んだフレーム数、失敗時は `-errno` を返します。
    pub fn writei(&self, bytes: &[u8], frames: usize) -> c_long {
        let mut xfer = SndXferi {
            result: 0,
            buf: bytes.as_ptr() as *mut c_void,
            frames: frames as c_ulong,
        };
        let rc = sys_ioctl_ptr(
            self.fd.raw(),
            SNDRV_PCM_IOCTL_WRITEI_FRAMES,
            (&mut xfer as *mut SndXferi).cast::<c_void>(),
        );
        if rc < 0 {
            -(last_errno() as c_long)
        } else {
            xfer.result
        }
    }

    /// ストリームを `PREPARED` 状態へ初期化します。
    pub fn prepare(&self) -> c_int {
        if sys_ioctl_none(self.fd.raw(), SNDRV_PCM_IOCTL_PREPARE) < 0 {
            -last_errno()
        } else {
            0
        }
    }

    /// ストリームを開始します。
    pub fn start(&self) -> c_int {
        if sys_ioctl_none(self.fd.raw(), SNDRV_PCM_IOCTL_START) < 0 {
            -last_errno()
        } else {
            0
        }
    }

    /// ストリームを即時停止してバッファを破棄します。
    pub fn drop_stream(&self) -> c_int {
        if sys_ioctl_none(self.fd.raw(), SNDRV_PCM_IOCTL_DROP) < 0 {
            -last_errno()
        } else {
            0
        }
    }

    /// 一時停止（`true`）または再開（`false`）を要求します。
    pub fn pause(&self, paused: bool) -> c_int {
        let mut enable: c_int = if paused { 1 } else { 0 };
        let rc = sys_ioctl_ptr(
            self.fd.raw(),
            SNDRV_PCM_IOCTL_PAUSE,
            (&mut enable as *mut c_int).cast::<c_void>(),
        );
        if rc < 0 { -last_errno() } else { 0 }
    }

    /// サスペンドからの再開を試みます。
    pub fn resume_hw(&self) -> c_int {
        if sys_ioctl_none(self.fd.raw(), SNDRV_PCM_IOCTL_RESUME) < 0 {
            -last_errno()
        } else {
            0
        }
    }
}

impl Drop for AlsaIoctlDevice {
    fn drop(&mut self) {
        let _ = self.drop_stream();
    }
}

pub(crate) fn hw_refine(fd: i32, params: &mut SndPcmHwParams) -> bool {
    params.rmask = u32::MAX;
    sys_ioctl_ptr(
        fd,
        SNDRV_PCM_IOCTL_HW_REFINE,
        (params as *mut SndPcmHwParams).cast::<c_void>(),
    ) >= 0
}

pub(crate) fn hw_commit(fd: i32, params: &mut SndPcmHwParams) -> bool {
    params.rmask = u32::MAX;
    sys_ioctl_ptr(
        fd,
        SNDRV_PCM_IOCTL_HW_PARAMS,
        (params as *mut SndPcmHwParams).cast::<c_void>(),
    ) >= 0
}

fn format_pcm_node_path(card: u8, dev: u8, out: &mut [u8; 32]) -> usize {
    let prefix = b"/dev/snd/pcmC";
    let mut pos = 0usize;
    if let Some(dst) = out.get_mut(..prefix.len()) {
        dst.copy_from_slice(prefix);
        pos = prefix.len();
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'0'.saturating_add(card);
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'D';
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'0'.saturating_add(dev);
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'p';
        pos = pos.saturating_add(1);
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = 0;
        pos = pos.saturating_add(1);
    }
    pos
}

pub(crate) fn try_refine_single_interval(
    fd: i32,
    params: &mut SndPcmHwParams,
    idx: usize,
    target: u32,
) {
    let mut trial = *params;
    if let Some(interval) = trial.intervals.get_mut(idx) {
        if interval.is_empty() {
            return;
        }
        let lo = interval.effective_min();
        let hi = interval.effective_max();
        if lo > hi {
            return;
        }
        interval.set_single(target.clamp(lo, hi));
        if hw_refine(fd, &mut trial) {
            *params = trial;
        }
    }
}

fn negotiate_ioctl_params(
    fd: i32,
    config: &PalHardwareConfig,
) -> Result<(PalStreamFormat, usize, usize), PalError> {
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

    let mut chosen_fmt: Option<(PalSampleFormat, usize)> = None;
    for &(fmt_bit, pal_fmt, sample_bytes) in &FORMAT_CANDIDATES {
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
            chosen_fmt = Some((pal_fmt, sample_bytes));
            break;
        }
    }
    let Some((sample_format, sample_bytes)) = chosen_fmt else {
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
        .checked_mul(sample_bytes)
        .ok_or(PalError::QuotaExceeded)?;
    if frame_bytes == 0 {
        return Err(PalError::InvalidConfig);
    }

    Ok((
        PalStreamFormat::new(actual_rate, actual_ch as u16, sample_format),
        frame_bytes,
        period_frames,
    ))
}

fn open_pcm_char_device(path_with_nul: &[u8]) -> Option<FdGuard> {
    let mut raw_fd = open_path_raw(path_with_nul, O_RDWR | O_NONBLOCK | O_CLOEXEC);
    if raw_fd < 0 && last_errno() == EACCES {
        raw_fd = open_path_raw(path_with_nul, O_WRONLY | O_NONBLOCK | O_CLOEXEC);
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

/// Tier 2：`/dev/snd/pcmC*D*p` を直接探索・`ioctl` 初期化して ALSA デバイスを開きます。
pub fn open_alsa_ioctl_device(config: &PalHardwareConfig) -> Result<AlsaIoctlDevice, PalError> {
    let mut path_buf = [0u8; 32];
    if let PalDeviceSelector::ById(target) = config.device_selector() {
        let Some((card, dev)) = parse_alsa_hw_card_dev(target.as_str()) else {
            return Err(PalError::DeviceNotFound);
        };
        let path_len = format_pcm_node_path(card, dev, &mut path_buf);
        let c_path = path_buf.get(..path_len).ok_or(PalError::InvalidConfig)?;
        let fd = open_pcm_char_device(c_path).ok_or(PalError::DeviceNotFound)?;
        let (stream_format, frame_bytes, period_frames) = negotiate_ioctl_params(fd.raw(), config)?;
        return Ok(AlsaIoctlDevice {
            fd,
            stream_format,
            frame_bytes,
            period_frames,
        });
    }
    let mut last_err = PalError::DeviceUnavailable;

    let mut card = 0u8;
    while card < MAX_CARDS {
        let mut dev = 0u8;
        while dev < MAX_DEVS {
            let path_len = format_pcm_node_path(card, dev, &mut path_buf);
            if let Some(c_path) = path_buf.get(..path_len)
                && let Some(fd) = open_pcm_char_device(c_path)
            {
                match negotiate_ioctl_params(fd.raw(), config) {
                    Ok((stream_format, frame_bytes, period_frames)) => {
                        return Ok(AlsaIoctlDevice {
                            fd,
                            stream_format,
                            frame_bytes,
                            period_frames,
                        });
                    }
                    Err(err) => {
                        if err == PalError::QuotaExceeded {
                            return Err(err);
                        }
                        last_err = err;
                    }
                }
            }
            dev = dev.saturating_add(1);
        }
        card = card.saturating_add(1);
    }
    Err(last_err)
}
