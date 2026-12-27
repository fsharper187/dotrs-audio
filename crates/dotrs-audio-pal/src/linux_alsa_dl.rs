use alloc::vec::Vec;
use core::ffi::{c_int, c_long, c_uint, c_ulong, c_void};

use crate::backend::{PalError, PalHardwareConfig, PalSampleFormat, PalStreamFormat};
use crate::device::{PalDeviceDirection, PalDeviceSelector};
use crate::linux_alsa_devices::enumerate_alsa_devices;
use crate::linux_sys::{DlLibraryGuard, PollFd};

const SND_PCM_STREAM_PLAYBACK: c_int = 0;
const SND_PCM_NONBLOCK: c_int = 1;
const SND_PCM_ACCESS_RW_INTERLEAVED: c_int = 3;

const SND_PCM_FORMAT_S16_LE: c_int = 2;
const SND_PCM_FORMAT_S32_LE: c_int = 10;
const SND_PCM_FORMAT_FLOAT_LE: c_int = 14;
const SND_PCM_FORMAT_S24_3LE: c_int = 32;

const SND_PCM_STATE_PREPARED: c_int = 2;
const SND_PCM_STATE_RUNNING: c_int = 3;

const DEFAULT_CANDIDATES: [&[u8]; 4] =
    [b"default\0", b"sysdefault\0", b"plughw:0,0\0", b"hw:0,0\0"];

const FORMAT_CANDIDATES: [(c_int, PalSampleFormat, usize); 4] = [
    (SND_PCM_FORMAT_FLOAT_LE, PalSampleFormat::F32, 4),
    (SND_PCM_FORMAT_S16_LE, PalSampleFormat::I16, 2),
    (SND_PCM_FORMAT_S32_LE, PalSampleFormat::I32, 4),
    (SND_PCM_FORMAT_S24_3LE, PalSampleFormat::I24, 3),
];

#[repr(C)]
pub struct SndPcm {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct SndPcmHwParams {
    _opaque: [u8; 0],
}

type FnPcmOpen = unsafe extern "C" fn(*mut *mut SndPcm, *const u8, c_int, c_int) -> c_int;
type FnPcmClose = unsafe extern "C" fn(*mut SndPcm) -> c_int;
type FnPcmNonblock = unsafe extern "C" fn(*mut SndPcm, c_int) -> c_int;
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
type FnPcmAvailUpdate = unsafe extern "C" fn(*mut SndPcm) -> c_long;
type FnPcmWritei = unsafe extern "C" fn(*mut SndPcm, *const c_void, c_ulong) -> c_long;
type FnPcmRecover = unsafe extern "C" fn(*mut SndPcm, c_int, c_int) -> c_int;
type FnPcmPollCount = unsafe extern "C" fn(*mut SndPcm) -> c_int;
type FnPcmPollDescriptors = unsafe extern "C" fn(*mut SndPcm, *mut PollFd, c_uint) -> c_int;
type FnPcmPollRevents = unsafe extern "C" fn(*mut SndPcm, *mut PollFd, c_uint, *mut u16) -> c_int;
type FnPcmState = unsafe extern "C" fn(*mut SndPcm) -> c_int;

struct AlsaApi {
    pcm_open: FnPcmOpen,
    pcm_close: FnPcmClose,
    pcm_nonblock: Option<FnPcmNonblock>,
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
    pcm_pause: FnPcmPause,
    pcm_avail_update: FnPcmAvailUpdate,
    pcm_writei: FnPcmWritei,
    pcm_recover: FnPcmRecover,
    pcm_poll_descriptors_count: FnPcmPollCount,
    pcm_poll_descriptors: FnPcmPollDescriptors,
    pcm_poll_descriptors_revents: Option<FnPcmPollRevents>,
    pcm_state: Option<FnPcmState>,
}

unsafe fn load_sym<T: Copy>(lib: &DlLibraryGuard, name: &[u8]) -> Option<T> {
    let ptr = lib.symbol(name);
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { core::mem::transmute_copy::<*mut c_void, T>(&ptr) })
}

impl AlsaApi {
    fn load(lib: &DlLibraryGuard) -> Option<Self> {
        unsafe {
            Some(Self {
                pcm_open: load_sym(lib, b"snd_pcm_open\0")?,
                pcm_close: load_sym(lib, b"snd_pcm_close\0")?,
                pcm_nonblock: load_sym(lib, b"snd_pcm_nonblock\0"),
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
                pcm_pause: load_sym(lib, b"snd_pcm_pause\0")?,
                pcm_avail_update: load_sym(lib, b"snd_pcm_avail_update\0")?,
                pcm_writei: load_sym(lib, b"snd_pcm_writei\0")?,
                pcm_recover: load_sym(lib, b"snd_pcm_recover\0")?,
                pcm_poll_descriptors_count: load_sym(lib, b"snd_pcm_poll_descriptors_count\0")?,
                pcm_poll_descriptors: load_sym(lib, b"snd_pcm_poll_descriptors\0")?,
                pcm_poll_descriptors_revents: load_sym(lib, b"snd_pcm_poll_descriptors_revents\0"),
                pcm_state: load_sym(lib, b"snd_pcm_state\0"),
            })
        }
    }
}

struct HwParamsGuard<'a> {
    api: &'a AlsaApi,
    ptr: *mut SndPcmHwParams,
}

impl<'a> HwParamsGuard<'a> {
    fn alloc(api: &'a AlsaApi) -> Result<Self, PalError> {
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

/// 実行時 `dlopen("libasound.so.2")` で開いた ALSA PCM デバイスです。
/// `Drop` で必ず `snd_pcm_close` 完了後に `dlclose` されるよう寿命を保護します。
pub struct AlsaDlDevice {
    pcm: *mut SndPcm,
    api: AlsaApi,
    _lib: DlLibraryGuard,
    pub stream_format: PalStreamFormat,
    pub frame_bytes: usize,
    pub period_frames: usize,
}

unsafe impl Send for AlsaDlDevice {}

impl AlsaDlDevice {
    /// 空き書き込み可能フレーム数を照会します（負値は ALSA エラーコード）。
    pub fn avail_update(&self) -> c_long {
        unsafe { (self.api.pcm_avail_update)(self.pcm) }
    }

    /// インターリーブ PCM フレームを書き込みます（戻り値は書けたフレーム数または負エラー）。
    pub fn writei(&self, bytes: &[u8], frames: usize) -> c_long {
        unsafe {
            (self.api.pcm_writei)(self.pcm, bytes.as_ptr().cast::<c_void>(), frames as c_ulong)
        }
    }

    /// ストリームを開始します。
    pub fn start(&self) -> c_int {
        unsafe { (self.api.pcm_start)(self.pcm) }
    }

    /// ストリームを `PREPARED` 状態へ初期化します。
    pub fn prepare(&self) -> c_int {
        unsafe { (self.api.pcm_prepare)(self.pcm) }
    }

    /// ストリームを即時停止し残余バッファを破棄します。
    pub fn drop_stream(&self) -> c_int {
        unsafe { (self.api.pcm_drop)(self.pcm) }
    }

    /// 一時停止（`true`）または再開（`false`）を要求します。
    pub fn pause(&self, paused: bool) -> c_int {
        unsafe { (self.api.pcm_pause)(self.pcm, if paused { 1 } else { 0 }) }
    }

    /// XRUN やサスペンド等の負エラーをサイレント復帰させます。
    pub fn recover(&self, err: c_int) -> c_int {
        unsafe { (self.api.pcm_recover)(self.pcm, err, 1) }
    }

    /// 現在の PCM 状態が `PREPARED` かどうかを確認します。
    pub fn is_prepared(&self) -> bool {
        if let Some(state_fn) = self.api.pcm_state {
            return unsafe { state_fn(self.pcm) == SND_PCM_STATE_PREPARED };
        }
        false
    }

    /// 現在の PCM 状態が `RUNNING` かどうかを確認します。
    pub fn is_running(&self) -> bool {
        if let Some(state_fn) = self.api.pcm_state {
            return unsafe { state_fn(self.pcm) == SND_PCM_STATE_RUNNING };
        }
        false
    }

    /// ALSA 側の `pollfd` 数を返します。
    pub fn poll_descriptor_count(&self) -> usize {
        let count = unsafe { (self.api.pcm_poll_descriptors_count)(self.pcm) };
        if count <= 0 { 0 } else { count as usize }
    }

    /// ALSA 側の `pollfd` 群を指定スライスへ書き込みます。
    pub fn fill_poll_descriptors(&self, pfds: &mut [PollFd]) -> usize {
        if pfds.is_empty() {
            return 0;
        }
        let filled = unsafe {
            (self.api.pcm_poll_descriptors)(self.pcm, pfds.as_mut_ptr(), pfds.len() as c_uint)
        };
        if filled <= 0 { 0 } else { filled as usize }
    }

    /// `dmix` プラグイン等に対応した `revents` 正規化値を取得します。
    pub fn decode_revents(&self, pfds: &mut [PollFd]) -> Option<u16> {
        let revents_fn = self.api.pcm_poll_descriptors_revents?;
        let mut revents: u16 = 0;
        let rc = unsafe {
            revents_fn(
                self.pcm,
                pfds.as_mut_ptr(),
                pfds.len() as c_uint,
                &mut revents,
            )
        };
        if rc < 0 { None } else { Some(revents) }
    }
}

impl Drop for AlsaDlDevice {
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

fn configure_pcm_hw_params(
    api: &AlsaApi,
    pcm: *mut SndPcm,
    config: &PalHardwareConfig,
) -> Result<(PalStreamFormat, usize, usize), PalError> {
    let params = HwParamsGuard::alloc(api)?;
    let mut selected: Option<(PalSampleFormat, usize)> = None;

    for &(alsa_fmt, pal_fmt, sample_bytes) in &FORMAT_CANDIDATES {
        if unsafe { (api.hw_params_any)(pcm, params.ptr) } < 0 {
            return Err(PalError::DeviceUnavailable);
        }
        if unsafe { (api.hw_params_set_access)(pcm, params.ptr, SND_PCM_ACCESS_RW_INTERLEAVED) } < 0
        {
            return Err(PalError::UnsupportedFormat);
        }
        if unsafe { (api.hw_params_set_format)(pcm, params.ptr, alsa_fmt) } >= 0 {
            selected = Some((pal_fmt, sample_bytes));
            break;
        }
    }
    let Some((sample_format, sample_bytes)) = selected else {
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

    let frame_bytes = (channels as usize)
        .checked_mul(sample_bytes)
        .ok_or(PalError::QuotaExceeded)?;
    if frame_bytes == 0 {
        return Err(PalError::InvalidConfig);
    }

    let actual_fmt = PalStreamFormat::new(rate, channels as u16, sample_format);
    let actual_period = (period_frames as usize).clamp(1, 16_384);
    Ok((actual_fmt, frame_bytes, actual_period))
}

fn try_open_pcm(api: &AlsaApi, name: &[u8]) -> Option<*mut SndPcm> {
    let mut pcm: *mut SndPcm = core::ptr::null_mut();
    let rc = unsafe {
        (api.pcm_open)(
            &mut pcm,
            name.as_ptr(),
            SND_PCM_STREAM_PLAYBACK,
            SND_PCM_NONBLOCK,
        )
    };
    if rc >= 0 && !pcm.is_null() {
        return Some(pcm);
    }
    pcm = core::ptr::null_mut();
    let rc2 = unsafe { (api.pcm_open)(&mut pcm, name.as_ptr(), SND_PCM_STREAM_PLAYBACK, 0) };
    if rc2 < 0 || pcm.is_null() {
        return None;
    }
    if let Some(nonblock_fn) = api.pcm_nonblock {
        let _ = unsafe { nonblock_fn(pcm, 1) };
    }
    Some(pcm)
}

fn resolve_dl_candidates(selector: &PalDeviceSelector) -> Result<Vec<Vec<u8>>, PalError> {
    match selector {
        PalDeviceSelector::SystemDefault => {
            Ok(DEFAULT_CANDIDATES.iter().map(|s| s.to_vec()).collect())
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
            let list = enumerate_alsa_devices(PalDeviceDirection::Output);
            for dev in list {
                if selector.matches_info(&dev) {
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

/// Tier 1：`libasound.so.2` を実行時 `dlopen` して ALSA 再生デバイスを開きます。
pub fn open_alsa_dl_device(config: &PalHardwareConfig) -> Result<AlsaDlDevice, PalError> {
    let candidates = resolve_dl_candidates(config.device_selector())?;
    let lib = DlLibraryGuard::open(b"libasound.so.2\0").ok_or(PalError::DeviceUnavailable)?;
    let api = AlsaApi::load(&lib).ok_or(PalError::DeviceUnavailable)?;
    let mut last_err = if config.device_selector().is_explicit() {
        PalError::DeviceNotFound
    } else {
        PalError::DeviceUnavailable
    };

    for candidate in &candidates {
        let Some(pcm) = try_open_pcm(&api, candidate) else {
            continue;
        };
        match configure_pcm_hw_params(&api, pcm, config) {
            Ok((stream_format, frame_bytes, period_frames)) => {
                return Ok(AlsaDlDevice {
                    pcm,
                    api,
                    _lib: lib,
                    stream_format,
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
