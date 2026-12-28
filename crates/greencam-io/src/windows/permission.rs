//! Read-only Windows camera permission probe via Group Policy and Capability
//! Access Manager ConsentStore registry keys (M8 spec §5.2; Task 12).
//!
//! Never opens a camera device. Missing or unreadable keys return
//! [`PermissionState::Unknown`].

#![allow(unsafe_code)]

use greencam_core::PermissionState;
use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};

use crate::mf_map::{
    capture_open_may_prompt_from_values, consent_permission_state, CONSENT_VALUE_NAME,
    CONSENT_WEBCAM_KEY_PATH, CONSENT_WEBCAM_NON_PACKAGED_KEY_PATH, POLICY_KEY_PATH,
    POLICY_VALUE_NAME,
};

fn encode_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_reg_dword(root: HKEY, subkey: &str, value_name: &str) -> Option<u32> {
    let subkey_w = encode_wide(subkey);
    let value_w = encode_wide(value_name);
    let mut data: u32 = 0;
    let mut data_len: u32 = std::mem::size_of::<u32>() as u32;
    // SAFETY: `subkey_w` and `value_w` are null-terminated UTF-16 buffers, and
    // `data` holds `data_len` writable bytes for the `REG_DWORD` result.
    let status = unsafe {
        RegGetValueW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            PCWSTR(value_w.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut data_len),
        )
    };
    if status == ERROR_SUCCESS {
        Some(data)
    } else {
        None
    }
}

fn read_reg_sz(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let subkey_w = encode_wide(subkey);
    let value_w = encode_wide(value_name);
    let mut byte_len: u32 = 0;
    // SAFETY: `subkey_w` and `value_w` are null-terminated UTF-16 buffers;
    // querying with `pvdata = None` writes only the required byte length.
    let probe = unsafe {
        RegGetValueW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            PCWSTR(value_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut byte_len),
        )
    };
    if probe != ERROR_SUCCESS || byte_len == 0 {
        return None;
    }
    let mut buf = vec![0_u16; (byte_len as usize).div_ceil(2)];
    let mut out_len = (buf.len() * std::mem::size_of::<u16>()) as u32;
    // SAFETY: `buf` has `out_len` writable bytes aligned for `u16`, and
    // `RRF_RT_REG_SZ` guarantees null-termination on `ERROR_SUCCESS`.
    let status = unsafe {
        RegGetValueW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            PCWSTR(value_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut out_len),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let units = ((out_len as usize) / std::mem::size_of::<u16>()).min(buf.len());
    let slice = &buf[..units];
    let end = slice
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(slice.len());
    Some(String::from_utf16_lossy(&slice[..end]))
}

struct RawPermissionValues {
    policy: Option<u32>,
    hklm: Option<String>,
    hkcu: Option<String>,
    hkcu_non_packaged: Option<String>,
}

fn read_permission_values() -> RawPermissionValues {
    RawPermissionValues {
        policy: read_reg_dword(HKEY_LOCAL_MACHINE, POLICY_KEY_PATH, POLICY_VALUE_NAME),
        hklm: read_reg_sz(
            HKEY_LOCAL_MACHINE,
            CONSENT_WEBCAM_KEY_PATH,
            CONSENT_VALUE_NAME,
        ),
        hkcu: read_reg_sz(
            HKEY_CURRENT_USER,
            CONSENT_WEBCAM_KEY_PATH,
            CONSENT_VALUE_NAME,
        ),
        hkcu_non_packaged: read_reg_sz(
            HKEY_CURRENT_USER,
            CONSENT_WEBCAM_NON_PACKAGED_KEY_PATH,
            CONSENT_VALUE_NAME,
        ),
    }
}

/// Probes Group Policy and ConsentStore webcam keys without opening a camera.
pub(crate) fn probe() -> PermissionState {
    let raw = read_permission_values();
    consent_permission_state(
        raw.policy,
        raw.hklm.as_deref(),
        raw.hkcu.as_deref(),
        raw.hkcu_non_packaged.as_deref(),
    )
}

/// Returns `true` only when ConsentStore reports the verified Insider per-app
/// prompt value (standard Windows 11 returns `false`; spec §5.2).
pub(crate) fn capture_open_may_prompt() -> bool {
    let raw = read_permission_values();
    capture_open_may_prompt_from_values(
        raw.policy,
        raw.hklm.as_deref(),
        raw.hkcu.as_deref(),
        raw.hkcu_non_packaged.as_deref(),
    )
}
