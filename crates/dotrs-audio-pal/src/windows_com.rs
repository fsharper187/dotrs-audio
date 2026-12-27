use core::ffi::c_void;
use core::marker::PhantomData;
use core::ptr::NonNull;

use crate::backend::PalError;

pub type Handle = *mut c_void;
pub type HResult = i32;

pub const S_OK: HResult = 0;
pub const S_FALSE: HResult = 1;
pub const COINIT_MULTITHREADED: u32 = 0x0;
pub const CLSCTX_ALL: u32 = 0x17;
pub const RPC_E_CHANGED_MODE: HResult = 0x8001_0106u32 as i32;
pub const E_ACCESSDENIED: HResult = 0x8007_0005u32 as i32;
pub const E_INVALIDARG: HResult = 0x8007_0057u32 as i32;
pub const E_NOTFOUND: HResult = 0x8007_0490u32 as i32;

pub const E_RENDER: u32 = 0;
pub const E_CAPTURE: u32 = 1;
pub const E_CONSOLE: u32 = 0;
pub const AUDCLNT_SHAREMODE_SHARED: u32 = 0;
pub const AUDCLNT_SHAREMODE_EXCLUSIVE: u32 = 1;
pub const AUDCLNT_STREAMFLAGS_LOOPBACK: u32 = 0x0002_0000;
pub const AUDCLNT_STREAMFLAGS_EVENTCALLBACK: u32 = 0x0004_0000;
pub const AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY: u32 = 0x1;
pub const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x2;
pub const AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR: u32 = 0x4;
pub const AUDCLNT_S_BUFFER_EMPTY: HResult = 0x0889_0001;

pub const AUDCLNT_E_DEVICE_INVALIDATED: HResult = 0x8889_0004u32 as i32;
pub const AUDCLNT_E_UNSUPPORTED_FORMAT: HResult = 0x8889_0008u32 as i32;
pub const AUDCLNT_E_DEVICE_IN_USE: HResult = 0x8889_000Au32 as i32;
pub const AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED: HResult = 0x8889_000Eu32 as i32;
pub const AUDCLNT_E_ENDPOINT_CREATE_FAILED: HResult = 0x8889_000Fu32 as i32;
pub const AUDCLNT_E_SERVICE_NOT_RUNNING: HResult = 0x8889_0010u32 as i32;
pub const AUDCLNT_E_CPUUSAGE_EXCEEDED: HResult = 0x8889_0017u32 as i32;
pub const AUDCLNT_E_RESOURCES_INVALIDATED: HResult = 0x8889_0026u32 as i32;

pub const DEVICE_STATE_ACTIVE: u32 = 0x0000_0001;
pub const STGM_READ: u32 = 0x0000_0000;
pub const VT_LPWSTR: u16 = 31;

pub const INFINITE: u32 = 0xFFFF_FFFF;
pub const WAIT_FAILED: u32 = 0xFFFF_FFFF;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ComGuid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

pub const CLSID_MM_DEVICE_ENUMERATOR: ComGuid = ComGuid {
    data1: 0xBCDE_0395,
    data2: 0xE52F,
    data3: 0x467C,
    data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
};

pub const IID_IMM_DEVICE_ENUMERATOR: ComGuid = ComGuid {
    data1: 0xA956_64D2,
    data2: 0x9614,
    data3: 0x4F35,
    data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
};

pub const IID_IAUDIO_CLIENT: ComGuid = ComGuid {
    data1: 0x1CB9_AD4C,
    data2: 0xDBFA,
    data3: 0x4C32,
    data4: [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2],
};

pub const IID_IAUDIO_RENDER_CLIENT: ComGuid = ComGuid {
    data1: 0xF294_ACFC,
    data2: 0x3146,
    data3: 0x4483,
    data4: [0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2],
};

pub const IID_IAUDIO_CAPTURE_CLIENT: ComGuid = ComGuid {
    data1: 0xC8AD_BD64,
    data2: 0xE71E,
    data3: 0x48A0,
    data4: [0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17],
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PropertyKey {
    pub fmtid: ComGuid,
    pub pid: u32,
}

pub const PKEY_DEVICE_FRIENDLY_NAME: PropertyKey = PropertyKey {
    fmtid: ComGuid {
        data1: 0xA45C_254E,
        data2: 0xDF1C,
        data3: 0x4EFD,
        data4: [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0],
    },
    pid: 14,
};

#[repr(C)]
pub struct PropVariant {
    pub vt: u16,
    pub reserved1: u16,
    pub reserved2: u16,
    pub reserved3: u16,
    pub ptr: *mut c_void,
    pub extra: u64,
}

impl PropVariant {
    pub const fn zeroed() -> Self {
        Self {
            vt: 0,
            reserved1: 0,
            reserved2: 0,
            reserved3: 0,
            ptr: core::ptr::null_mut(),
            extra: 0,
        }
    }
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(pv_reserved: *const c_void, dw_co_init: u32) -> HResult;
    fn CoUninitialize();
    pub fn CoCreateInstance(
        rclsid: *const ComGuid,
        p_unk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const ComGuid,
        ppv: *mut *mut c_void,
    ) -> HResult;
    fn CoTaskMemFree(pv: *mut c_void);
    pub fn PropVariantClear(pvar: *mut PropVariant) -> HResult;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(
        lp_event_attributes: *mut c_void,
        b_manual_reset: i32,
        b_initial_state: i32,
        lp_name: *const u16,
    ) -> Handle;
    fn SetEvent(h_event: Handle) -> i32;
    fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: u32) -> u32;
    pub fn WaitForMultipleObjects(
        n_count: u32,
        lp_handles: *const Handle,
        b_wait_all: i32,
        dw_milliseconds: u32,
    ) -> u32;
    pub fn CreateThread(
        lp_thread_attributes: *mut c_void,
        dw_stack_size: usize,
        lp_start_address: unsafe extern "system" fn(*mut c_void) -> u32,
        lp_parameter: *mut c_void,
        dw_creation_flags: u32,
        lp_thread_id: *mut u32,
    ) -> Handle;
    fn CloseHandle(h_object: Handle) -> i32;
}

/// HRESULT が成功（非負）かどうかを判定します。
pub const fn hr_succeeded(hr: HResult) -> bool {
    hr >= 0
}

/// WASAPI / COM HRESULT を `PalError` へ変換します。
pub const fn map_hresult_to_pal_error(hr: HResult) -> PalError {
    match hr {
        AUDCLNT_E_UNSUPPORTED_FORMAT => PalError::UnsupportedFormat,
        AUDCLNT_E_DEVICE_IN_USE => PalError::DeviceInUse,
        AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED | AUDCLNT_E_CPUUSAGE_EXCEEDED => {
            PalError::ExclusiveModeUnavailable
        }
        E_INVALIDARG => PalError::InvalidConfig,
        E_ACCESSDENIED
        | E_NOTFOUND
        | AUDCLNT_E_DEVICE_INVALIDATED
        | AUDCLNT_E_ENDPOINT_CREATE_FAILED
        | AUDCLNT_E_SERVICE_NOT_RUNNING
        | AUDCLNT_E_RESOURCES_INVALIDATED => PalError::DeviceUnavailable,
        _ => PalError::DeviceUnavailable,
    }
}

/// `IUnknown` 最小 vtable です。
#[repr(C)]
pub struct IUnknownVtbl {
    pub query_interface: unsafe extern "system" fn(
        this: *mut c_void,
        riid: *const ComGuid,
        ppv: *mut *mut c_void,
    ) -> HResult,
    pub add_ref: unsafe extern "system" fn(this: *mut c_void) -> u32,
    pub release: unsafe extern "system" fn(this: *mut c_void) -> u32,
}

/// `IMMDeviceEnumerator` 最小 vtable です（スロット 0..=7）。
#[repr(C)]
pub struct IMMDeviceEnumeratorVtbl {
    pub base: IUnknownVtbl,
    pub enum_audio_endpoints: unsafe extern "system" fn(
        this: *mut c_void,
        data_flow: u32,
        dw_state_mask: u32,
        pp_devices: *mut *mut c_void,
    ) -> HResult,
    pub get_default_audio_endpoint: unsafe extern "system" fn(
        this: *mut c_void,
        data_flow: u32,
        role: u32,
        pp_endpoint: *mut *mut c_void,
    ) -> HResult,
    pub get_device: unsafe extern "system" fn(
        this: *mut c_void,
        pwstr_id: *const u16,
        pp_device: *mut *mut c_void,
    ) -> HResult,
    pub register_endpoint_notification_callback: *const c_void,
    pub unregister_endpoint_notification_callback: *const c_void,
}

/// `IMMDeviceCollection` 最小 vtable です（スロット 0..=4）。
#[repr(C)]
pub struct IMMDeviceCollectionVtbl {
    pub base: IUnknownVtbl,
    pub get_count: unsafe extern "system" fn(this: *mut c_void, pc_devices: *mut u32) -> HResult,
    pub item: unsafe extern "system" fn(
        this: *mut c_void,
        n_device: u32,
        pp_device: *mut *mut c_void,
    ) -> HResult,
}

/// `IPropertyStore` 最小 vtable です（スロット 0..=5）。
#[repr(C)]
pub struct IPropertyStoreVtbl {
    pub base: IUnknownVtbl,
    pub get_count: unsafe extern "system" fn(this: *mut c_void, c_props: *mut u32) -> HResult,
    pub get_at: *const c_void,
    pub get_value: unsafe extern "system" fn(
        this: *mut c_void,
        key: *const PropertyKey,
        pv: *mut PropVariant,
    ) -> HResult,
}

/// `IMMDevice` 最小 vtable です（スロット 0..=6）。
#[repr(C)]
pub struct IMMDeviceVtbl {
    pub base: IUnknownVtbl,
    pub activate: unsafe extern "system" fn(
        this: *mut c_void,
        iid: *const ComGuid,
        dw_cls_ctx: u32,
        p_activation_params: *mut c_void,
        pp_interface: *mut *mut c_void,
    ) -> HResult,
    pub open_property_store: unsafe extern "system" fn(
        this: *mut c_void,
        stgm_access: u32,
        pp_properties: *mut *mut c_void,
    ) -> HResult,
    pub get_id: unsafe extern "system" fn(this: *mut c_void, ppstr_id: *mut *mut u16) -> HResult,
    pub get_state: unsafe extern "system" fn(this: *mut c_void, pdw_state: *mut u32) -> HResult,
}

/// `IAudioClient` 最小 vtable です（スロット 0..=14）。
#[repr(C)]
pub struct IAudioClientVtbl {
    pub base: IUnknownVtbl,
    pub initialize: unsafe extern "system" fn(
        this: *mut c_void,
        share_mode: u32,
        stream_flags: u32,
        hns_buffer_duration: i64,
        hns_periodicity: i64,
        p_format: *const c_void,
        audio_session_guid: *const ComGuid,
    ) -> HResult,
    pub get_buffer_size:
        unsafe extern "system" fn(this: *mut c_void, p_num_buffer_frames: *mut u32) -> HResult,
    pub get_stream_latency: *const c_void,
    pub get_current_padding:
        unsafe extern "system" fn(this: *mut c_void, p_num_padding_frames: *mut u32) -> HResult,
    pub is_format_supported: unsafe extern "system" fn(
        this: *mut c_void,
        share_mode: u32,
        p_format: *const c_void,
        pp_closest_match: *mut *mut c_void,
    ) -> HResult,
    pub get_mix_format:
        unsafe extern "system" fn(this: *mut c_void, pp_device_format: *mut *mut c_void) -> HResult,
    pub get_device_period: unsafe extern "system" fn(
        this: *mut c_void,
        phns_default_device_period: *mut i64,
        phns_minimum_device_period: *mut i64,
    ) -> HResult,
    pub start: unsafe extern "system" fn(this: *mut c_void) -> HResult,
    pub stop: unsafe extern "system" fn(this: *mut c_void) -> HResult,
    pub reset: unsafe extern "system" fn(this: *mut c_void) -> HResult,
    pub set_event_handle:
        unsafe extern "system" fn(this: *mut c_void, event_handle: Handle) -> HResult,
    pub get_service: unsafe extern "system" fn(
        this: *mut c_void,
        riid: *const ComGuid,
        ppv: *mut *mut c_void,
    ) -> HResult,
}

/// `IAudioRenderClient` 最小 vtable です（スロット 0..=4）。
#[repr(C)]
pub struct IAudioRenderClientVtbl {
    pub base: IUnknownVtbl,
    pub get_buffer: unsafe extern "system" fn(
        this: *mut c_void,
        num_frames_requested: u32,
        pp_data: *mut *mut u8,
    ) -> HResult,
    pub release_buffer: unsafe extern "system" fn(
        this: *mut c_void,
        num_frames_written: u32,
        dw_flags: u32,
    ) -> HResult,
}

/// `IAudioCaptureClient` 最小 vtable です（スロット 0..=5）。
#[repr(C)]
pub struct IAudioCaptureClientVtbl {
    pub base: IUnknownVtbl,
    pub get_buffer: unsafe extern "system" fn(
        this: *mut c_void,
        pp_data: *mut *mut u8,
        p_num_frames_to_read: *mut u32,
        pdw_flags: *mut u32,
        pu64_device_position: *mut u64,
        pu64_qpc_position: *mut u64,
    ) -> HResult,
    pub release_buffer:
        unsafe extern "system" fn(this: *mut c_void, num_frames_read: u32) -> HResult,
    pub get_next_packet_size: unsafe extern "system" fn(
        this: *mut c_void,
        p_num_frames_in_next_packet: *mut u32,
    ) -> HResult,
}

/// ワーカースレッド内専用の COM アパートメントスコープ RAII ガードです。
pub struct ComScope {
    need_uninit: bool,
    _not_send_sync: PhantomData<*mut c_void>,
}

impl ComScope {
    /// 現在のスレッドを MTA で初期化します（`RPC_E_CHANGED_MODE` 時は解除なしで継続）。
    pub fn enter_mta() -> Result<Self, PalError> {
        let hr = unsafe { CoInitializeEx(core::ptr::null(), COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            return Ok(Self {
                need_uninit: true,
                _not_send_sync: PhantomData,
            });
        }
        if hr == RPC_E_CHANGED_MODE {
            return Ok(Self {
                need_uninit: false,
                _not_send_sync: PhantomData,
            });
        }
        Err(map_hresult_to_pal_error(hr))
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.need_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// スレッド内限定の COM インターフェースポインタ RAII ラッパーです。
pub struct ComPtr<V> {
    raw: NonNull<c_void>,
    _vtbl: PhantomData<*const V>,
}

impl<V> ComPtr<V> {
    /// 生ポインタから `ComPtr` を構築します（null の場合は `None`）。
    pub fn from_raw(ptr: *mut c_void) -> Option<Self> {
        NonNull::new(ptr).map(|raw| Self {
            raw,
            _vtbl: PhantomData,
        })
    }

    /// 生インターフェースポインタを返します。
    pub fn as_ptr(&self) -> *mut c_void {
        self.raw.as_ptr()
    }

    /// vtable 参照を返します（呼び出し側は有効な COM オブジェクトであることを保証すること）。
    pub unsafe fn vtbl(&self) -> &V {
        let vtbl_slot = self.raw.as_ptr() as *const *const V;
        unsafe { &*(*vtbl_slot) }
    }
}

impl<V> Drop for ComPtr<V> {
    fn drop(&mut self) {
        unsafe {
            let vtbl_slot = self.raw.as_ptr() as *const *const IUnknownVtbl;
            let vtbl = &*(*vtbl_slot);
            let _ = (vtbl.release)(self.raw.as_ptr());
        }
    }
}

/// `CoTaskMemFree` で自動解放されるポインタ RAII ラッパーです。
pub struct CoTaskMemGuard {
    raw: *mut c_void,
    _not_send_sync: PhantomData<*mut c_void>,
}

impl CoTaskMemGuard {
    /// 生ポインタを所有します。
    pub fn from_raw(raw: *mut c_void) -> Self {
        Self {
            raw,
            _not_send_sync: PhantomData,
        }
    }

    /// 保持している生ポインタを返します。
    pub fn as_ptr(&self) -> *mut c_void {
        self.raw
    }
}

impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                CoTaskMemFree(self.raw);
            }
            self.raw = core::ptr::null_mut();
        }
    }
}

/// Win32 イベントハンドル RAII ラッパーです。
pub struct HandleGuard {
    handle: Handle,
}

unsafe impl Send for HandleGuard {}
unsafe impl Sync for HandleGuard {}

impl HandleGuard {
    /// 無名の Win32 イベントオブジェクトを作成します。
    pub fn create_event(manual_reset: bool) -> Result<Self, PalError> {
        let flag = if manual_reset { 1 } else { 0 };
        let handle = unsafe { CreateEventW(core::ptr::null_mut(), flag, 0, core::ptr::null()) };
        if handle.is_null() {
            return Err(PalError::DeviceUnavailable);
        }
        Ok(Self { handle })
    }

    /// 生ハンドル値を返します。
    pub fn raw(&self) -> Handle {
        self.handle
    }

    /// イベントをシグナル状態に設定します。
    pub fn set(&self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = SetEvent(self.handle);
            }
        }
    }

    /// 指定タイムアウト（ms）でイベントを待機します。
    pub fn wait(&self, timeout_ms: u32) -> u32 {
        if self.handle.is_null() {
            return WAIT_FAILED;
        }
        unsafe { WaitForSingleObject(self.handle, timeout_ms) }
    }
}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
            self.handle = core::ptr::null_mut();
        }
    }
}

/// ワーカースレッドハンドル RAII ラッパーです。
pub struct WorkerThreadGuard {
    handle: Handle,
}

unsafe impl Send for WorkerThreadGuard {}
unsafe impl Sync for WorkerThreadGuard {}

impl WorkerThreadGuard {
    /// `CreateThread` の戻り値ハンドルを所有します。
    pub fn from_raw(handle: Handle) -> Option<Self> {
        if handle.is_null() {
            None
        } else {
            Some(Self { handle })
        }
    }

    /// スレッド終了を待機し、ハンドルを解放します。
    pub fn join_and_close(&mut self) {
        self.join_and_close_timeout(INFINITE);
    }

    /// 指定タイムアウト（ms）上限でスレッド終了を待機し、ハンドルを解放します。
    pub fn join_and_close_timeout(&mut self, timeout_ms: u32) {
        if !self.handle.is_null() {
            unsafe {
                let _ = WaitForSingleObject(self.handle, timeout_ms);
                let _ = CloseHandle(self.handle);
            }
            self.handle = core::ptr::null_mut();
        }
    }
}

impl Drop for WorkerThreadGuard {
    fn drop(&mut self) {
        self.join_and_close();
    }
}
