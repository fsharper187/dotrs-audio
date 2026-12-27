use alloc::vec::Vec;
use core::ffi::{c_int, c_long, c_uint, c_ulong, c_void};

use crate::backend::{PalError, PalStreamFormat};
use crate::capture::{PalCaptureConfig, PalCaptureMode};
use crate::capture_codec::PcmCaptureEncoding;
use crate::device::{PalDeviceDirection, PalDeviceSelector};
use crate::linux_alsa_devices::enumerate_alsa_devices;
use crate::linux_sys::{DlLibraryGuard, FdGuard, O_CLOEXEC, O_RDONLY, open_path_raw};

const SND_PCM_STREAM_CAPTURE: c_int = 1;
const SND_PCM_NONBLOCK: c_int = 1;
const SND_PCM_ACCESS_RW_INTERLEAVED: c_int = 3;

const SND_PCM_FORMAT_U8: c_int = 1;
const SND_PCM_FORMAT_S16_LE: c_int = 2;
const SND_PCM_FORMAT_S24_LE: c_int = 6;
const SND_PCM_FORMAT_S32_LE: c_int = 10;
const SND_PCM_FORMAT_FLOAT_LE: c_int = 14;
const SND_PCM_FORMAT_S24_3LE: c_int = 32;

const MIC_CANDIDATES: [&[u8]; 3] = [b"default\0", b"plughw:0,0\0", b"hw:0,0\0"];
const LOOPBACK_CANDIDATES: [&[u8]; 4] = [
    b"plughw:Loopback,1,0\0",
    b"hw:Loopback,1,0\0",
    b"plughw:Loopback,0,0\0",
    b"hw:Loopback,0,0\0",
];

const CAPTURE_FORMAT_CANDIDATES: [(c_int, PcmCaptureEncoding); 6] = [
    (SND_PCM_FORMAT_FLOAT_LE, PcmCaptureEncoding::Float32Le),
    (SND_PCM_FORMAT_S16_LE, PcmCaptureEncoding::S16Le),
    (SND_PCM_FORMAT_S32_LE, PcmCaptureEncoding::S32Le),
    (SND_PCM_FORMAT_S24_3LE, PcmCaptureEncoding::S24Packed3Le),
    (SND_PCM_FORMAT_S24_LE, PcmCaptureEncoding::S24In32Le),
    (SND_PCM_FORMAT_U8, PcmCaptureEncoding::U8),
];

#[repr(C)]
struct SndPcm {
    _opaque: [u8; 0],
}

#[repr(C)]
struct SndPcmHwParams {
    _opaque: [u8; 0],
}

type FnPcmOpen = unsafe extern "C" fn(*mut *mut SndPcm, *const u8, c_int, c_int) -> c_int;
type FnPcmClose = unsafe extern "C" fn(*mut SndPcm) -> c_int;
type FnHwParamsMalloc = unsafe extern "C" fn(*mut *mut SndPcmHwParams) -> c_int;
type FnHwParamsFree = unsafe extern "C" fn(*mut SndPcmHwParams);
type FnHwParamsAny = unsafe extern "C" fn(*mut SndPcm, *mut SndPcmHwParams) -> c_int;
type FnHwParamsSetInt = unsafe extern "C" fn(*mut SndPcm, *mut SndPcmHwParams, c_int) -> c_int;
type FnHwParamsSetUintNear =
    unsafe extern "C" fn(*mut SndPcm, *mut SndPcmHwParams, *mut c_uint, *mut c_int) -> c_int;
type FnHwParamsSetBufNear =
    unsafe extern "C" fn(*mut SndPcm, *mut SndPcmHwParams, *mut c_ulong) -> c_int;
type FnHwParamsSetPeriodNear =
    unsafe extern "C" fn(*mut SndPcm, *mut SndPcmHwParams, *mut c_ulong, *mut c_int) -> c_int;
type FnHwParamsApply = unsafe extern "C" fn(*mut SndPcm, *mut SndPcmHwParams) -> c_int;
type FnPcmOp = unsafe extern "C" fn(*mut SndPcm) -> c_int;
type FnPcmPause = unsafe extern "C" fn(*mut SndPcm, c_int) -> c_int;
type FnPcmWait = unsafe extern "C" fn(*mut SndPcm, c_int) -> c_int;
type FnPcmAvailUpdate = unsafe extern "C" fn(*mut SndPcm) -> c_long;
type FnPcmReadi = unsafe extern "C" fn(*mut SndPcm, *mut c_void, c_ulong) -> c_long;
type FnPcmRecover = unsafe extern "C" fn(*mut SndPcm, c_int, c_int) -> c_int;

struct AlsaCaptureApi {
    pcm_open: FnPcmOpen,
    pcm_close: FnPcmClose,
    hw_params_malloc: FnHwParamsMalloc,
    hw_params_free: FnHwParamsFree,
    hw_params_any: FnHwParamsAny,
    hw_params_set_access: FnHwParamsSetInt,
    hw_params_set_format: FnHwParamsSetInt,
    hw_params_set_channels_near: FnHwParamsSetUintNear,
    hw_params_set_rate_near: FnHwParamsSetUintNear,
    hw_params_set_buffer_size_near: FnHwParamsSetBufNear,
    hw_params_set_period_size_near: FnHwParamsSetPeriodNear,
    hw_params: FnHwParamsApply,
    pcm_prepare: FnPcmOp,
    pcm_start: FnPcmOp,
    pcm_drop: FnPcmOp,
    pcm_pause: Option<FnPcmPause>,
    pcm_wait: FnPcmWait,
    pcm_avail_update: FnPcmAvailUpdate,
    pcm_readi: FnPcmReadi,
    pcm_recover: FnPcmRecover,
}

unsafe fn load_sym<T: Copy>(lib: &DlLibraryGuard, name: &[u8]) -> Option<T> {
    let ptr = lib.symbol(name);
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { core::mem::transmute_copy::<*mut c_void, T>(&ptr) })
}

impl AlsaCaptureApi {
    fn load(lib: &DlLibraryGuard) -> Option<Self> {
        unsafe {
            Some(Self {
                pcm_open: load_sym(lib, b"snd_pcm_open\0")?,
                pcm_close: load_sym(lib, b"snd_pcm_close\0")?,
                hw_params_malloc: load_sym(lib, b"snd_pcm_hw_params_malloc\0")?,
                hw_params_free: load_sym(lib, b"snd_pcm_hw_params_free\0")?,
                hw_params_any: load_sym(lib, b"snd_pcm_hw_params_any\0")?,
                hw_params_set_access: load_sym(lib, b"snd_pcm_hw_params_set_access\0")?,
                hw_params_set_format: load_sym(lib, b"snd_pcm_hw_params_set_format\0")?,
                hw_params_set_channels_near: load_sym(
                    lib,
                    b"snd_pcm_hw_params_set_channels_near\0",
                )?,
                hw_params_set_rate_near: load_sym(lib, b"snd_pcm_hw_params_set_rate_near\0")?,
                hw_params_set_buffer_size_near: load_sym(
                    lib,
                    b"snd_pcm_hw_params_set_buffer_size_near\0",
                )?,
                hw_params_set_period_size_near: load_sym(
                    lib,
                    b"snd_pcm_hw_params_set_period_size_near\0",
                )?,
                hw_params: load_sym(lib, b"snd_pcm_hw_params\0")?,
                pcm_prepare: load_sym(lib, b"snd_pcm_prepare\0")?,
                pcm_start: load_sym(lib, b"snd_pcm_start\0")?,
                pcm_drop: load_sym(lib, b"snd_pcm_drop\0")?,
                pcm_pause: load_sym(lib, b"snd_pcm_pause\0"),
                pcm_wait: load_sym(lib, b"snd_pcm_wait\0")?,
                pcm_avail_update: load_sym(lib, b"snd_pcm_avail_update\0")?,
                pcm_readi: load_sym(lib, b"snd_pcm_readi\0")?,
                pcm_recover: load_sym(lib, b"snd_pcm_recover\0")?,
            })
        }
    }
}

struct HwParamsGuard<'a> {
    api: &'a AlsaCaptureApi,
    ptr: *mut SndPcmHwParams,
}

impl<'a> HwParamsGuard<'a> {
    fn alloc(api: &'a AlsaCaptureApi) -> Result<Self, PalError> {
        let mut ptr: *mut SndPcmHwParams = core::ptr::null_mut();
        let rc = unsafe { (api.hw_params_malloc)(&mut ptr) };
        if rc < 0 || ptr.is_null() {
            return Err(PalError::DeviceUnavailable);
        }
        Ok(Self { api, ptr })
    }
}

impl Drop for HwParamsGuard<'_> {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                (self.api.hw_params_free)(self.ptr);
            }
            self.ptr = core::ptr::null_mut();
        }
    }
}

fn format_card_id_path(card: u8, out: &mut [u8; 32]) -> usize {
    let prefix = b"/sys/class/sound/card";
    let suffix = b"/id\0";
    let mut pos = 0usize;
    if let Some(dst) = out.get_mut(..prefix.len()) {
        dst.copy_from_slice(prefix);
        pos = prefix.len();
    }
    if card >= 10 {
        if let Some(slot) = out.get_mut(pos) {
            *slot = b'0'.saturating_add(card / 10);
            pos = pos.saturating_add(1);
        }
    }
    if let Some(slot) = out.get_mut(pos) {
        *slot = b'0'.saturating_add(card % 10);
        pos = pos.saturating_add(1);
    }
    let end = pos.saturating_add(suffix.len());
    if let Some(dst) = out.get_mut(pos..end) {
        dst.copy_from_slice(suffix);
        pos = end;
    }
    pos
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let limit = haystack.len().saturating_sub(needle.len());
    let mut i = 0usize;
    while i <= limit {
        if haystack.get(i..i.saturating_add(needle.len())) == Some(needle) {
            return true;
        }
        i = i.saturating_add(1);
    }
    false
}

/// カーネル `snd-aloop`（ID `"Loopback"`）のカード番号を検査します。
/// ループバック録音時に物理マイクを誤オープンしないためのガードです。
pub(crate) fn find_aloop_card_index() -> Option<u8> {
    let mut path_buf = [0u8; 32];
    let mut id_buf = [0u8; 64];
    let mut card = 0u8;
    while card < 16 {
        let len = format_card_id_path(card, &mut path_buf);
        if let Some(c_path) = path_buf.get(..len)
            && let Some(fd) = FdGuard::from_raw(open_path_raw(c_path, O_RDONLY | O_CLOEXEC))
        {
            let n = fd.read_bytes(&mut id_buf);
            if n > 0
                && let Some(raw) = id_buf.get(..(n as usize))
                && let Ok(text) = core::str::from_utf8(raw)
                && text.trim() == "Loopback"
            {
                return Some(card);
            }
        }
        card = card.saturating_add(1);
    }

    // sysfs 非マウント環境向け `/proc/asound/cards` フォールバック
    if let Some(fd) =
        FdGuard::from_raw(open_path_raw(b"/proc/asound/cards\0", O_RDONLY | O_CLOEXEC))
    {
        let mut proc_buf = [0u8; 2_048];
        let n = fd.read_bytes(&mut proc_buf);
        if n > 0
            && let Some(raw) = proc_buf.get(..(n as usize))
            && let Ok(text) = core::str::from_utf8(raw)
        {
            for line in text.lines() {
                let trimmed = line.trim_start();
                if contains_bytes(trimmed.as_bytes(), b"Loopback")
                    && let Some(tok) = trimmed.split_whitespace().next()
                    && let Ok(num) = tok.parse::<u8>()
                {
                    return Some(num);
                }
            }
        }
    }
    None
}

/// Tier 1：`libasound.so.2` を `dlopen` して開いた ALSA 録音デバイスです。
/// `Drop` で必ず `snd_pcm_drop` → `snd_pcm_close` を完了した後に `_lib` が `dlclose` されます。
pub struct AlsaCaptureDlDevice {
    pcm: *mut SndPcm,
    api: AlsaCaptureApi,
    _lib: DlLibraryGuard,
    pub stream_format: PalStreamFormat,
    pub encoding: PcmCaptureEncoding,
    pub frame_bytes: usize,
    pub period_frames: usize,
}

unsafe impl Send for AlsaCaptureDlDevice {}

impl AlsaCaptureDlDevice {
    /// 読み取り可能なフレーム数を照会します。
    pub fn avail_update(&self) -> c_long {
        unsafe { (self.api.pcm_avail_update)(self.pcm) }
    }

    /// 期間データ準備イベントを指定タイムアウト（ms）で待機します。
    pub fn wait(&self, timeout_ms: c_int) -> c_int {
        unsafe { (self.api.pcm_wait)(self.pcm, timeout_ms) }
    }

    /// 非ブロッキングでインターリーブ PCM フレームを読み出します。
    pub fn readi(&self, dst_bytes: &mut [u8], frames: usize) -> c_long {
        unsafe {
            (self.api.pcm_readi)(
                self.pcm,
                dst_bytes.as_mut_ptr().cast::<c_void>(),
                frames as c_ulong,
            )
        }
    }

    /// ストリームを `PREPARED` 状態へ初期化します。
    pub fn prepare(&self) -> c_int {
        unsafe { (self.api.pcm_prepare)(self.pcm) }
    }

    /// キャプチャを開始します。
    pub fn start(&self) -> c_int {
        unsafe { (self.api.pcm_start)(self.pcm) }
    }

    /// ストリームを即時停止し残余バッファを破棄します。
    pub fn drop_stream(&self) -> c_int {
        unsafe { (self.api.pcm_drop)(self.pcm) }
    }

    /// 一時停止または再開を要求します。
    pub fn pause(&self, paused: bool) -> c_int {
        if let Some(pause_fn) = self.api.pcm_pause {
            return unsafe { pause_fn(self.pcm, if paused { 1 } else { 0 }) };
        }
        -1
    }

    /// オーバーラン等のエラーをサイレント復旧します。
    pub fn recover(&self, err: c_int) -> c_int {
        unsafe { (self.api.pcm_recover)(self.pcm, err, 1) }
    }
}

impl Drop for AlsaCaptureDlDevice {
    fn drop(&mut self) {
        if !self.pcm.is_null() {
            unsafe {
                let _ = (self.api.pcm_drop)(self.pcm);
                let _ = (self.api.pcm_close)(self.pcm);
            }
            self.pcm = core::ptr::null_mut();
        }
    }
}

fn configure_capture_hw_params(
    api: &AlsaCaptureApi,
    pcm: *mut SndPcm,
    config: &PalCaptureConfig,
) -> Result<(PalStreamFormat, PcmCaptureEncoding, usize, usize), PalError> {
    let params = HwParamsGuard::alloc(api)?;
    let mut selected: Option<PcmCaptureEncoding> = None;

    for &(alsa_fmt, enc) in &CAPTURE_FORMAT_CANDIDATES {
        if unsafe { (api.hw_params_any)(pcm, params.ptr) } < 0 {
            return Err(PalError::DeviceUnavailable);
        }
        if unsafe { (api.hw_params_set_access)(pcm, params.ptr, SND_PCM_ACCESS_RW_INTERLEAVED) } < 0
        {
            return Err(PalError::UnsupportedFormat);
        }
        if unsafe { (api.hw_params_set_format)(pcm, params.ptr, alsa_fmt) } >= 0 {
            selected = Some(enc);
            break;
        }
    }
    let Some(encoding) = selected else {
        return Err(PalError::UnsupportedFormat);
    };

    let mut channels: c_uint = config.format().channels() as c_uint;
    let mut ch_dir: c_int = 0;
    if unsafe { (api.hw_params_set_channels_near)(pcm, params.ptr, &mut channels, &mut ch_dir) } < 0
    {
        return Err(PalError::UnsupportedFormat);
    }
    if channels == 0 {
        return Err(PalError::InvalidConfig);
    }
    if channels > (config.max_channels() as c_uint) {
        return Err(PalError::QuotaExceeded);
    }

    let mut rate: c_uint = config.format().sample_rate();
    let mut rate_dir: c_int = 0;
    if unsafe { (api.hw_params_set_rate_near)(pcm, params.ptr, &mut rate, &mut rate_dir) } < 0 {
        return Err(PalError::UnsupportedFormat);
    }
    if rate == 0 {
        return Err(PalError::InvalidConfig);
    }
    if rate > config.max_sample_rate() {
        return Err(PalError::QuotaExceeded);
    }

    let target_buf = config.buffer_frames().max(256);
    let mut period_frames = (config.buffer_frames() / 4).clamp(64, 1_024) as c_ulong;
    let mut period_dir: c_int = 0;
    if unsafe {
        (api.hw_params_set_period_size_near)(pcm, params.ptr, &mut period_frames, &mut period_dir)
    } < 0
        || period_frames == 0
    {
        period_frames = 256;
    }

    let mut buffer_frames = target_buf.max((period_frames as usize).saturating_mul(2)) as c_ulong;
    let _ = unsafe { (api.hw_params_set_buffer_size_near)(pcm, params.ptr, &mut buffer_frames) };

    if unsafe { (api.hw_params)(pcm, params.ptr) } < 0 {
        return Err(PalError::DeviceUnavailable);
    }
    if unsafe { (api.pcm_prepare)(pcm) } < 0 {
        return Err(PalError::DeviceUnavailable);
    }
    if unsafe { (api.pcm_start)(pcm) } < 0 {
        return Err(PalError::DeviceUnavailable);
    }

    let frame_bytes = (channels as usize)
        .checked_mul(encoding.bytes_per_sample())
        .ok_or(PalError::QuotaExceeded)?;
    if frame_bytes == 0 {
        return Err(PalError::InvalidConfig);
    }

    let actual_fmt = PalStreamFormat::new(rate, channels as u16, encoding.to_pal_sample_format());
    let actual_period = (period_frames as usize).clamp(1, 16_384);
    Ok((actual_fmt, encoding, frame_bytes, actual_period))
}

fn resolve_capture_dl_candidates(config: &PalCaptureConfig) -> Result<Vec<Vec<u8>>, PalError> {
    match config.device_selector() {
        PalDeviceSelector::SystemDefault => {
            let defaults: &[&[u8]] = match config.linux_capture_mode() {
                PalCaptureMode::Loopback => {
                    if find_aloop_card_index().is_none() {
                        return Err(PalError::DeviceUnavailable);
                    }
                    &LOOPBACK_CANDIDATES
                }
                PalCaptureMode::Microphone => &MIC_CANDIDATES,
            };
            Ok(defaults.iter().map(|s| s.to_vec()).collect())
        }
        PalDeviceSelector::ById(id) => {
            if id.starts_with("pulse:") {
                return Err(PalError::DeviceNotFound);
            }
            let raw = id.strip_prefix("alsa:").unwrap_or(id.as_str());
            if raw.is_empty() || raw.contains('\0') {
                return Err(PalError::DeviceNotFound);
            }
            let mut c = Vec::with_capacity(raw.len().saturating_add(1));
            c.extend_from_slice(raw.as_bytes());
            c.push(0);
            let mut out = Vec::with_capacity(1);
            out.push(c);
            Ok(out)
        }
        PalDeviceSelector::ByNameSubstring(_) => {
            let list = enumerate_alsa_devices(PalDeviceDirection::Capture);
            for dev in list {
                if config.device_selector().matches_info(&dev) {
                    let raw = dev.id.strip_prefix("alsa:").unwrap_or(dev.id.as_str());
                    if raw.is_empty() || raw.contains('\0') {
                        continue;
                    }
                    let mut c = Vec::with_capacity(raw.len().saturating_add(1));
                    c.extend_from_slice(raw.as_bytes());
                    c.push(0);
                    let mut out = Vec::with_capacity(1);
                    out.push(c);
                    return Ok(out);
                }
            }
            Err(PalError::DeviceNotFound)
        }
    }
}

/// Tier 1：`libasound.so.2` を実行時 `dlopen`（`RTLD_LAZY | RTLD_LOCAL`）して ALSA 録音を開きます。
pub fn open_alsa_capture_dl_device(
    config: &PalCaptureConfig,
) -> Result<AlsaCaptureDlDevice, PalError> {
    let candidates = resolve_capture_dl_candidates(config)?;

    let lib = DlLibraryGuard::open_lazy(b"libasound.so.2\0").ok_or(PalError::DeviceUnavailable)?;
    let api = AlsaCaptureApi::load(&lib).ok_or(PalError::DeviceUnavailable)?;
    let mut last_err = if config.device_selector().is_explicit() {
        PalError::DeviceNotFound
    } else {
        PalError::DeviceUnavailable
    };

    for name in &candidates {
        let mut pcm: *mut SndPcm = core::ptr::null_mut();
        let rc = unsafe {
            (api.pcm_open)(
                &mut pcm,
                name.as_ptr(),
                SND_PCM_STREAM_CAPTURE,
                SND_PCM_NONBLOCK,
            )
        };
        if rc < 0 || pcm.is_null() {
            continue;
        }
        match configure_capture_hw_params(&api, pcm, config) {
            Ok((stream_format, encoding, frame_bytes, period_frames)) => {
                return Ok(AlsaCaptureDlDevice {
                    pcm,
                    api,
                    _lib: lib,
                    stream_format,
                    encoding,
                    frame_bytes,
                    period_frames,
                });
            }
            Err(err) => {
                unsafe {
                    let _ = (api.pcm_close)(pcm);
                }
                if err == PalError::QuotaExceeded {
                    return Err(err);
                }
                last_err = err;
            }
        }
    }
    Err(last_err)
}
