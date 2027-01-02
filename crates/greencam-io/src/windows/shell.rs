//! Windows subprocess hygiene and fatal error dialog (M8 spec §7.2–§7.3; Task 13).

use std::os::windows::process::CommandExt;
use std::process::Command;

/// Win32 process creation flag suppressing console windows for subprocesses
/// spawned from the GUI binary (M8 spec §7.2).
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) fn configure_background_command(cmd: &mut Command) {
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(feature = "desktop-shell")]
#[allow(unsafe_code)]
pub(crate) fn show_fatal_error(title: &str, message: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    let wide_title = to_wide_null(title);
    let wide_message = to_wide_null(message);

    // SAFETY: `wide_title` and `wide_message` are valid NUL-terminated UTF-16
    // slices that outlive the synchronous `MessageBoxW` call. Passing `None`
    // for `hwnd` shows an unowned modal dialog before the Studio window exists.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR::from_raw(wide_message.as_ptr()),
            PCWSTR::from_raw(wide_title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(feature = "desktop-shell")]
const PERSONALIZE_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
#[cfg(feature = "desktop-shell")]
const APPS_USE_LIGHT_THEME_VALUE: &str = "AppsUseLightTheme";
#[cfg(feature = "desktop-shell")]
const ENABLE_TRANSPARENCY_VALUE: &str = "EnableTransparency";

#[cfg(feature = "desktop-shell")]
#[allow(unsafe_code)]
pub(crate) fn apply_window_chrome(
    window: &winit::window::Window,
    appearance: crate::shell::SystemAppearance,
    reduce_transparency: bool,
) -> crate::shell::WindowChromeMetrics {
    use std::ffi::c_void;
    use std::mem::size_of;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMWA_SYSTEMBACKDROP_TYPE,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWM_SYSTEMBACKDROP_TYPE,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    // DXGI swapchains over `SurfaceTarget::WndHandle` force opaque client
    // compositing, so DWM only styles the native frame/titlebar.
    let metrics = crate::shell::WindowChromeMetrics {
        titlebar_leading_inset_pts: 0.0,
        supports_vibrancy: false,
    };

    let Ok(handle) = window.window_handle() else {
        return metrics;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return metrics;
    };
    let hwnd = HWND(win32.hwnd.get() as *mut c_void);

    let dark_mode: i32 = i32::from(appearance == crate::shell::SystemAppearance::Dark);
    let backdrop: DWM_SYSTEMBACKDROP_TYPE = if reduce_transparency {
        DWMSBT_NONE
    } else {
        DWMSBT_MAINWINDOW
    };

    // SAFETY: `hwnd` is borrowed from the live `winit::window::Window`.
    // `dark_mode` is a 4-byte Win32 `BOOL` and `backdrop` is a 4-byte
    // `DWM_SYSTEMBACKDROP_TYPE`; both outlive their synchronous DWM calls.
    // Errors are ignored because pre-Windows 11 builds reject these attributes.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_mode as *const i32).cast::<c_void>(),
            size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&backdrop as *const DWM_SYSTEMBACKDROP_TYPE).cast::<c_void>(),
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        );
    }

    metrics
}

#[cfg(feature = "desktop-shell")]
pub(crate) fn query_system_appearance() -> crate::shell::SystemAppearance {
    parse_apps_use_light_theme(read_hkcu_dword(
        PERSONALIZE_SUBKEY,
        APPS_USE_LIGHT_THEME_VALUE,
    ))
}

#[cfg(feature = "desktop-shell")]
pub(crate) fn query_system_accessibility() -> crate::shell::SystemAccessibility {
    crate::shell::SystemAccessibility {
        reduce_transparency: parse_enable_transparency(read_hkcu_dword(
            PERSONALIZE_SUBKEY,
            ENABLE_TRANSPARENCY_VALUE,
        )),
        reduce_motion: parse_client_area_animation(query_client_area_animation()),
    }
}

#[cfg(feature = "desktop-shell")]
fn parse_apps_use_light_theme(value: Option<u32>) -> crate::shell::SystemAppearance {
    if value == Some(0) {
        crate::shell::SystemAppearance::Dark
    } else {
        crate::shell::SystemAppearance::Light
    }
}

#[cfg(feature = "desktop-shell")]
fn parse_enable_transparency(value: Option<u32>) -> bool {
    value == Some(0)
}

#[cfg(feature = "desktop-shell")]
fn parse_client_area_animation(enabled: Option<i32>) -> bool {
    enabled == Some(0)
}

#[cfg(feature = "desktop-shell")]
#[allow(unsafe_code)]
fn read_hkcu_dword(subkey: &str, value_name: &str) -> Option<u32> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let subkey_w = to_wide_null(subkey);
    let value_w = to_wide_null(value_name);
    let mut data: u32 = 0;
    let mut data_len: u32 = std::mem::size_of::<u32>() as u32;
    // SAFETY: `subkey_w` and `value_w` are NUL-terminated UTF-16 buffers, and
    // `data` holds `data_len` writable bytes for the `REG_DWORD` value.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(subkey_w.as_ptr()),
            PCWSTR::from_raw(value_w.as_ptr()),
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

#[cfg(feature = "desktop-shell")]
#[allow(unsafe_code)]
fn query_client_area_animation() -> Option<i32> {
    use std::ffi::c_void;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let mut enabled: i32 = 1;
    // SAFETY: `SPI_GETCLIENTAREAANIMATION` writes one 4-byte Win32 `BOOL` into
    // `pvparam`, which points to properly aligned `enabled` for the call.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut i32).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok().then_some(enabled)
}

#[cfg(feature = "desktop-shell")]
fn to_wide_null(value: &str) -> Vec<u16> {
    value
        .encode_utf16()
        .filter(|&unit| unit != 0)
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(all(test, feature = "desktop-shell"))]
mod tests {
    use super::{
        parse_apps_use_light_theme, parse_client_area_animation, parse_enable_transparency,
        to_wide_null,
    };
    use crate::shell::SystemAppearance;

    #[test]
    fn to_wide_null_terminates_and_strips_interior_nuls() {
        assert_eq!(to_wide_null(""), vec![0]);
        assert_eq!(
            to_wide_null("A\0B"),
            vec![u16::from(b'A'), u16::from(b'B'), 0]
        );
    }

    #[test]
    fn parse_apps_use_light_theme_maps_zero_to_dark() {
        assert_eq!(parse_apps_use_light_theme(Some(0)), SystemAppearance::Dark);
        assert_eq!(parse_apps_use_light_theme(Some(1)), SystemAppearance::Light);
        assert_eq!(parse_apps_use_light_theme(None), SystemAppearance::Light);
    }

    #[test]
    fn parse_accessibility_values_map_zero_to_reduced() {
        assert!(parse_enable_transparency(Some(0)));
        assert!(!parse_enable_transparency(Some(1)));
        assert!(!parse_enable_transparency(None));

        assert!(parse_client_area_animation(Some(0)));
        assert!(!parse_client_area_animation(Some(1)));
        assert!(!parse_client_area_animation(None));
    }
}
