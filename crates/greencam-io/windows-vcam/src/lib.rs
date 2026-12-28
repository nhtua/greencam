//! Isolated Media Foundation virtual camera COM media source DLL (M9 spec §6.1–§6.2).
//!
//! Loaded lazily by Windows Camera Frame Server (`svchost.exe -k Camera`,
//! Session 0, `NT AUTHORITY\LOCAL SERVICE`). Shares the pure `#[repr(C)]` IPC
//! layout directly with `greencam-io` via `#[path = "../../src/vcam_shm.rs"]`.

#![allow(unsafe_code)]

#[path = "../../src/vcam_shm.rs"]
#[allow(dead_code)]
mod vcam_shm;

mod activate;
mod ipc;
mod media_source;
mod media_stream;

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, E_FAIL, E_POINTER, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
    ERROR_SUCCESS, HMODULE, S_FALSE, S_OK,
};
use windows::Win32::System::LibraryLoader::{DisableThreadLibraryCalls, GetModuleFileNameW};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
};
use windows::core::{GUID, HRESULT, PCWSTR};

const DLL_PROCESS_ATTACH: u32 = 1;
const MAX_PATH_W: usize = 32_768;

/// Custom `IMFSample` UINT64 attribute carrying producer capture `pts_ns` for
/// end-to-end glass-to-glass latency measurement (spec §6.1).
pub(crate) const GREENCAM_ATTR_PTS_NS: GUID =
    GUID::from_u128(0x9d4e_1c8a_5b72_4f31_a6e0_2c8b_7f4d_9103);

/// Live COM objects plus `IClassFactory::LockServer` counts for `DllCanUnloadNow`.
pub(crate) static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static MODULE_HANDLE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn obj_add() {
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn obj_sub() {
    LIVE_OBJECTS.fetch_sub(1, Ordering::Release);
}

pub(crate) fn greencam_vcam_clsid() -> GUID {
    let (d1, d2, d3, d4) = vcam_shm::GREENCAM_VCAM_CLSID_PARTS;
    GUID::from_values(d1, d2, d3, d4)
}

pub(crate) fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_bytes(w: &[u16]) -> &[u8] {
    // SAFETY: `u16` has no padding bytes and the returned slice is bounded by `w`'s length.
    unsafe { std::slice::from_raw_parts(w.as_ptr().cast::<u8>(), std::mem::size_of_val(w)) }
}

fn clsid_subkey() -> String {
    format!(
        "SOFTWARE\\Classes\\CLSID\\{}",
        vcam_shm::GREENCAM_VCAM_CLSID_STR
    )
}

fn write_reg_sz(key: HKEY, value_name: Option<&str>, value: &str) -> Result<(), HRESULT> {
    let name_w = value_name.map(wide_null);
    let name_ptr = name_w
        .as_deref()
        .map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr()));
    let val_w = wide_null(value);
    // SAFETY: `key` is a valid open registry key; `name_ptr` and `val_w` are NUL-terminated.
    let err = unsafe { RegSetValueExW(key, name_ptr, None, REG_SZ, Some(wide_bytes(&val_w))) };
    if err == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(HRESULT::from_win32(err.0))
    }
}

fn create_reg_key(parent: HKEY, subkey: &str) -> Result<HKEY, HRESULT> {
    let subkey_w = wide_null(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: `parent` is a valid registry key handle; `subkey_w` is NUL-terminated.
    let err = unsafe {
        RegCreateKeyExW(
            parent,
            PCWSTR(subkey_w.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if err == ERROR_SUCCESS {
        Ok(hkey)
    } else {
        Err(HRESULT::from_win32(err.0))
    }
}

fn get_module_path() -> Result<String, HRESULT> {
    let raw = MODULE_HANDLE.load(Ordering::Acquire);
    if raw == 0 {
        return Err(E_FAIL);
    }
    let hmod = HMODULE(raw as *mut c_void);
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: `hmod` is the module handle recorded in `DllMain`; `buf` is writable.
        let len = unsafe { GetModuleFileNameW(Some(hmod), &mut buf) } as usize;
        if len == 0 {
            return Err(E_FAIL);
        }
        if len < buf.len() {
            return String::from_utf16(&buf[..len]).map_err(|_| E_FAIL);
        }
        if buf.len() >= MAX_PATH_W {
            return Err(E_FAIL);
        }
        buf.resize((buf.len() * 2).min(MAX_PATH_W), 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(hinst: HMODULE, reason: u32, _reserved: *mut c_void) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if reason == DLL_PROCESS_ATTACH {
            MODULE_HANDLE.store(hinst.0 as usize, Ordering::Release);
            // SAFETY: called during `DLL_PROCESS_ATTACH` with our valid module handle.
            let _ = unsafe { DisableThreadLibraryCalls(hinst) };
        }
        1
    }))
    .unwrap_or(0)
}

/// COM class factory entry point for GreenCam's virtual camera media source.
///
/// # Safety
/// `rclsid`, `riid`, and `ppv` must each be either null or valid, properly
/// aligned pointers for the duration of the call (`ppv` writable).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if ppv.is_null() {
            return E_POINTER;
        }
        // SAFETY: `ppv` was verified non-null.
        unsafe { *ppv = std::ptr::null_mut() };
        if rclsid.is_null() || riid.is_null() {
            return E_POINTER;
        }
        // SAFETY: `rclsid` and `riid` were verified non-null.
        let clsid = unsafe { *rclsid };
        if clsid != greencam_vcam_clsid() {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        activate::create_class_factory(riid, ppv)
    }))
    .unwrap_or(E_FAIL)
}

#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
            S_OK
        } else {
            S_FALSE
        }
    }))
    .unwrap_or(S_FALSE)
}

/// Dev-only COM registration into 64-bit `HKLM\SOFTWARE\Classes\CLSID\{...}`.
/// Production installs register declaratively via WiX v5 MSI (spec §6.2).
#[unsafe(no_mangle)]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let dll_path = match get_module_path() {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        let base = clsid_subkey();
        let clsid_key = match create_reg_key(HKEY_LOCAL_MACHINE, &base) {
            Ok(k) => k,
            Err(hr) => return hr,
        };
        let res = (|| {
            write_reg_sz(clsid_key, None, vcam_shm::GREENCAM_VCAM_FRIENDLY_NAME)?;
            let inproc_key = create_reg_key(clsid_key, "InprocServer32")?;
            let inner = (|| {
                write_reg_sz(inproc_key, None, &dll_path)?;
                write_reg_sz(inproc_key, Some("ThreadingModel"), "Both")
            })();
            // SAFETY: `inproc_key` was opened by `create_reg_key`.
            let _ = unsafe { RegCloseKey(inproc_key) };
            inner
        })();
        // SAFETY: `clsid_key` was opened by `create_reg_key`.
        let _ = unsafe { RegCloseKey(clsid_key) };
        match res {
            Ok(()) => S_OK,
            Err(hr) => hr,
        }
    }))
    .unwrap_or(E_FAIL)
}

/// Dev-only COM unregistration from 64-bit `HKLM\SOFTWARE\Classes\CLSID\{...}`.
#[unsafe(no_mangle)]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let subkey_w = wide_null(&clsid_subkey());
        // SAFETY: `HKEY_LOCAL_MACHINE` is a predefined root key; `subkey_w` is NUL-terminated.
        let err = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(subkey_w.as_ptr())) };
        if err == ERROR_SUCCESS || err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
            S_OK
        } else {
            HRESULT::from_win32(err.0)
        }
    }))
    .unwrap_or(E_FAIL)
}
