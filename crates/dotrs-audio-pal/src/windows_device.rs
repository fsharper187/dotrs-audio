use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;

use crate::backend::{PalActiveBackend, PalError};
use crate::device::{PalDeviceDirection, PalDeviceInfo, PalDeviceSelector};
use crate::windows_com::{
    CLSCTX_ALL, CLSID_MM_DEVICE_ENUMERATOR, CoCreateInstance, CoTaskMemGuard, ComPtr, ComScope,
    DEVICE_STATE_ACTIVE, E_CAPTURE, E_CONSOLE, E_RENDER, IAudioClientVtbl, IID_IAUDIO_CLIENT,
    IID_IMM_DEVICE_ENUMERATOR, IMMDeviceCollectionVtbl, IMMDeviceEnumeratorVtbl, IMMDeviceVtbl,
    IPropertyStoreVtbl, PKEY_DEVICE_FRIENDLY_NAME, PropVariant, PropVariantClear, STGM_READ,
    VT_LPWSTR, hr_succeeded, map_hresult_to_pal_error,
};
use crate::windows_format::parse_mix_format_ptr;

const MAX_UTF16_UNITS: usize = 512;

struct PropVariantGuard {
    value: PropVariant,
}

impl PropVariantGuard {
    const fn new() -> Self {
        Self {
            value: PropVariant::zeroed(),
        }
    }

    fn as_mut_ptr(&mut self) -> *mut PropVariant {
        &mut self.value
    }

    fn as_lpwstr(&self) -> Option<*const u16> {
        if self.value.vt == VT_LPWSTR && !self.value.ptr.is_null() {
            Some(self.value.ptr.cast::<u16>().cast_const())
        } else {
            None
        }
    }
}

impl Drop for PropVariantGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = PropVariantClear(&mut self.value);
        }
    }
}

unsafe fn utf16_ptr_to_string(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut units = Vec::new();
    let mut idx = 0usize;
    while idx < MAX_UTF16_UNITS {
        let ch = unsafe { *ptr.add(idx) };
        if ch == 0 {
            break;
        }
        units.push(ch);
        idx = idx.saturating_add(1);
    }
    if units.is_empty() {
        return None;
    }
    Some(String::from_utf16_lossy(&units))
}

fn str_to_utf16_nul(text: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(text.len().saturating_add(1));
    for unit in text.encode_utf16() {
        if unit != 0 {
            out.push(unit);
        }
    }
    out.push(0);
    out
}

pub(crate) fn read_device_id(device: &ComPtr<IMMDeviceVtbl>) -> Option<String> {
    let mut raw_id: *mut u16 = core::ptr::null_mut();
    let hr = unsafe { (device.vtbl().get_id)(device.as_ptr(), &mut raw_id) };
    if !hr_succeeded(hr) || raw_id.is_null() {
        return None;
    }
    let _guard = CoTaskMemGuard::from_raw(raw_id.cast::<c_void>());
    unsafe { utf16_ptr_to_string(raw_id.cast_const()) }
}

pub(crate) fn read_device_friendly_name(
    device: &ComPtr<IMMDeviceVtbl>,
    fallback_id: &str,
) -> String {
    let mut raw_store: *mut c_void = core::ptr::null_mut();
    let hr =
        unsafe { (device.vtbl().open_property_store)(device.as_ptr(), STGM_READ, &mut raw_store) };
    if !hr_succeeded(hr) {
        return String::from(fallback_id);
    }
    let Some(store) = ComPtr::<IPropertyStoreVtbl>::from_raw(raw_store) else {
        return String::from(fallback_id);
    };
    let mut pv = PropVariantGuard::new();
    let hr = unsafe {
        (store.vtbl().get_value)(store.as_ptr(), &PKEY_DEVICE_FRIENDLY_NAME, pv.as_mut_ptr())
    };
    if !hr_succeeded(hr) {
        return String::from(fallback_id);
    }
    if let Some(wptr) = pv.as_lpwstr()
        && let Some(name) = unsafe { utf16_ptr_to_string(wptr) }
    {
        return name;
    }
    String::from(fallback_id)
}

fn read_device_preferred_format(device: &ComPtr<IMMDeviceVtbl>) -> (Option<u32>, Option<u16>) {
    let mut raw_client: *mut c_void = core::ptr::null_mut();
    let hr = unsafe {
        (device.vtbl().activate)(
            device.as_ptr(),
            &IID_IAUDIO_CLIENT,
            CLSCTX_ALL,
            core::ptr::null_mut(),
            &mut raw_client,
        )
    };
    if !hr_succeeded(hr) {
        return (None, None);
    }
    let Some(client) = ComPtr::<IAudioClientVtbl>::from_raw(raw_client) else {
        return (None, None);
    };
    let mut raw_mix: *mut c_void = core::ptr::null_mut();
    let hr = unsafe { (client.vtbl().get_mix_format)(client.as_ptr(), &mut raw_mix) };
    if !hr_succeeded(hr) || raw_mix.is_null() {
        return (None, None);
    }
    let guard = CoTaskMemGuard::from_raw(raw_mix);
    match unsafe { parse_mix_format_ptr(guard.as_ptr(), 384_000, 16) } {
        Ok(parsed) => (
            Some(parsed.stream_format.sample_rate()),
            Some(parsed.stream_format.channels()),
        ),
        Err(_) => (None, None),
    }
}

fn create_device_enumerator() -> Result<ComPtr<IMMDeviceEnumeratorVtbl>, PalError> {
    let mut raw_enum: *mut c_void = core::ptr::null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            core::ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut raw_enum,
        )
    };
    if !hr_succeeded(hr) {
        return Err(map_hresult_to_pal_error(hr));
    }
    ComPtr::<IMMDeviceEnumeratorVtbl>::from_raw(raw_enum).ok_or(PalError::DeviceUnavailable)
}

fn query_default_device_id(
    enumerator: &ComPtr<IMMDeviceEnumeratorVtbl>,
    data_flow: u32,
) -> Option<String> {
    let mut raw_dev: *mut c_void = core::ptr::null_mut();
    let hr = unsafe {
        (enumerator.vtbl().get_default_audio_endpoint)(
            enumerator.as_ptr(),
            data_flow,
            E_CONSOLE,
            &mut raw_dev,
        )
    };
    if !hr_succeeded(hr) {
        return None;
    }
    let dev = ComPtr::<IMMDeviceVtbl>::from_raw(raw_dev)?;
    read_device_id(&dev)
}

/// Windows WASAPI アクティブエンドポイント一覧を非パニックで列挙します。
pub fn enumerate_wasapi_devices(direction: PalDeviceDirection) -> Vec<PalDeviceInfo> {
    let Ok(_com) = ComScope::enter_mta() else {
        return Vec::new();
    };
    let Ok(enumerator) = create_device_enumerator() else {
        return Vec::new();
    };
    let data_flow = match direction {
        PalDeviceDirection::Output => E_RENDER,
        PalDeviceDirection::Capture => E_CAPTURE,
    };
    let default_id = query_default_device_id(&enumerator, data_flow);

    let mut raw_col: *mut c_void = core::ptr::null_mut();
    let hr = unsafe {
        (enumerator.vtbl().enum_audio_endpoints)(
            enumerator.as_ptr(),
            data_flow,
            DEVICE_STATE_ACTIVE,
            &mut raw_col,
        )
    };
    if !hr_succeeded(hr) {
        return Vec::new();
    }
    let Some(collection) = ComPtr::<IMMDeviceCollectionVtbl>::from_raw(raw_col) else {
        return Vec::new();
    };
    let mut count: u32 = 0;
    let hr = unsafe { (collection.vtbl().get_count)(collection.as_ptr(), &mut count) };
    if !hr_succeeded(hr) {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut idx = 0u32;
    while idx < count {
        let mut raw_item: *mut c_void = core::ptr::null_mut();
        let hr = unsafe { (collection.vtbl().item)(collection.as_ptr(), idx, &mut raw_item) };
        idx = idx.saturating_add(1);
        if !hr_succeeded(hr) {
            continue;
        }
        let Some(dev) = ComPtr::<IMMDeviceVtbl>::from_raw(raw_item) else {
            continue;
        };
        let Some(id) = read_device_id(&dev) else {
            continue;
        };
        let name = read_device_friendly_name(&dev, id.as_str());
        let is_default = default_id.as_deref() == Some(id.as_str());
        let (preferred_sample_rate, preferred_channels) = read_device_preferred_format(&dev);
        out.push(PalDeviceInfo {
            id,
            name,
            direction,
            backend: PalActiveBackend::Wasapi,
            is_default,
            preferred_sample_rate,
            preferred_channels,
            supports_exclusive: true,
        });
    }
    out
}

/// セレクタに基づいて WASAPI エンドポイント（`IMMDevice`・ID・表示名）を解決します。
pub(crate) fn resolve_wasapi_endpoint(
    enumerator: &ComPtr<IMMDeviceEnumeratorVtbl>,
    data_flow: u32,
    selector: &PalDeviceSelector,
) -> Result<(ComPtr<IMMDeviceVtbl>, String, String), PalError> {
    match selector {
        PalDeviceSelector::SystemDefault => {
            let mut raw_dev: *mut c_void = core::ptr::null_mut();
            let hr = unsafe {
                (enumerator.vtbl().get_default_audio_endpoint)(
                    enumerator.as_ptr(),
                    data_flow,
                    E_CONSOLE,
                    &mut raw_dev,
                )
            };
            if !hr_succeeded(hr) {
                return Err(map_hresult_to_pal_error(hr));
            }
            let dev =
                ComPtr::<IMMDeviceVtbl>::from_raw(raw_dev).ok_or(PalError::DeviceUnavailable)?;
            let id = read_device_id(&dev).unwrap_or_default();
            let name = read_device_friendly_name(&dev, id.as_str());
            Ok((dev, id, name))
        }
        PalDeviceSelector::ById(target_id) => {
            let wide = str_to_utf16_nul(target_id.as_str());
            let mut raw_dev: *mut c_void = core::ptr::null_mut();
            let hr = unsafe {
                (enumerator.vtbl().get_device)(enumerator.as_ptr(), wide.as_ptr(), &mut raw_dev)
            };
            if !hr_succeeded(hr) {
                return Err(PalError::DeviceNotFound);
            }
            let dev = ComPtr::<IMMDeviceVtbl>::from_raw(raw_dev).ok_or(PalError::DeviceNotFound)?;
            let mut state: u32 = 0;
            let state_hr = unsafe { (dev.vtbl().get_state)(dev.as_ptr(), &mut state) };
            if !hr_succeeded(state_hr) || state != DEVICE_STATE_ACTIVE {
                return Err(PalError::DeviceNotFound);
            }
            let id = read_device_id(&dev).unwrap_or_else(|| target_id.clone());
            let name = read_device_friendly_name(&dev, id.as_str());
            Ok((dev, id, name))
        }
        PalDeviceSelector::ByNameSubstring(_) => {
            let default_id = query_default_device_id(enumerator, data_flow);
            let mut raw_col: *mut c_void = core::ptr::null_mut();
            let hr = unsafe {
                (enumerator.vtbl().enum_audio_endpoints)(
                    enumerator.as_ptr(),
                    data_flow,
                    DEVICE_STATE_ACTIVE,
                    &mut raw_col,
                )
            };
            if !hr_succeeded(hr) {
                return Err(PalError::DeviceNotFound);
            }
            let collection = ComPtr::<IMMDeviceCollectionVtbl>::from_raw(raw_col)
                .ok_or(PalError::DeviceNotFound)?;
            let mut count: u32 = 0;
            let hr = unsafe { (collection.vtbl().get_count)(collection.as_ptr(), &mut count) };
            if !hr_succeeded(hr) {
                return Err(PalError::DeviceNotFound);
            }
            let mut idx = 0u32;
            while idx < count {
                let mut raw_item: *mut c_void = core::ptr::null_mut();
                let hr =
                    unsafe { (collection.vtbl().item)(collection.as_ptr(), idx, &mut raw_item) };
                idx = idx.saturating_add(1);
                if !hr_succeeded(hr) {
                    continue;
                }
                let Some(dev) = ComPtr::<IMMDeviceVtbl>::from_raw(raw_item) else {
                    continue;
                };
                let Some(id) = read_device_id(&dev) else {
                    continue;
                };
                let name = read_device_friendly_name(&dev, id.as_str());
                let is_default = default_id.as_deref() == Some(id.as_str());
                if selector.matches_fields(id.as_str(), name.as_str(), is_default) {
                    return Ok((dev, id, name));
                }
            }
            Err(PalError::DeviceNotFound)
        }
    }
}
