//! Windows notification-area (system tray) backend via Win32 `Shell_NotifyIconW`.
//!
//! Runs a dedicated hidden top-level window on its own message-loop thread so
//! it never interferes with winit's `WndProc` and still receives Explorer's
//! `TaskbarCreated` broadcast if `explorer.exe` restarts.

use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use greencam_core::logging::LogChannel;
use greencam_core::HostPlatform;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, TRUE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPV5HEADER, BI_BITFIELDS,
    DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow,
    SetWindowLongPtrW, TrackPopupMenu, TranslateMessage, UnregisterClassW, GWLP_USERDATA, HICON,
    ICONINFO, MF_SEPARATOR, MF_STRING, MSG, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK,
    WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
};

use crate::shell::{tray_menu_spec, TrayEvent, TrayIconData, TrayMenuEntry};

const WM_TRAYICON: u32 = WM_APP + 1;
const TRAY_ICON_ID: u32 = 1;
const CMD_SHOW: usize = 1001;
const CMD_EXIT: usize = 1002;
const CMD_TOGGLE_CAMERA: usize = 1003;

type TrayCallback = Arc<dyn Fn(TrayEvent) + Send + Sync>;

struct TrayWindowState {
    app_name: String,
    nid: NOTIFYICONDATAW,
    hicon: HICON,
    taskbar_created_msg: u32,
    camera_enabled: Arc<AtomicBool>,
    on_event: TrayCallback,
}

/// Active Windows tray handle. Dropping it posts `WM_CLOSE` to the hidden tray
/// window, deletes the notification icon, destroys the `HICON`, and joins the
/// message-loop thread.
pub(crate) struct WindowsTray {
    hwnd: isize,
    camera_enabled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WindowsTray {
    pub(crate) fn set_camera_enabled(&self, enabled: bool) {
        self.camera_enabled.store(enabled, Ordering::Relaxed);
    }
}

impl Drop for WindowsTray {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if self.hwnd != 0 {
            let hwnd = HWND(self.hwnd as *mut c_void);
            // SAFETY: `hwnd` was created on the tray thread and remains valid
            // until that thread processes `WM_CLOSE` and exits.
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

pub(crate) fn install(
    app_name: &str,
    icon: TrayIconData,
    on_event: TrayCallback,
) -> Option<WindowsTray> {
    let app_name = app_name.to_owned();
    let camera_enabled = Arc::new(AtomicBool::new(true));
    let state_camera_enabled = Arc::clone(&camera_enabled);
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Option<isize>>(1);

    let thread = thread::Builder::new()
        .name("greencam-tray".to_owned())
        .spawn(move || run_tray_thread(app_name, icon, state_camera_enabled, on_event, ready_tx))
        .ok()?;

    match ready_rx.recv() {
        Ok(Some(hwnd)) => Some(WindowsTray {
            hwnd,
            camera_enabled,
            thread: Some(thread),
        }),
        _ => {
            let _ = thread.join();
            None
        }
    }
}

#[allow(unsafe_code)]
fn run_tray_thread(
    app_name: String,
    icon: TrayIconData,
    camera_enabled: Arc<AtomicBool>,
    on_event: TrayCallback,
    ready_tx: mpsc::SyncSender<Option<isize>>,
) {
    let hmodule = match unsafe { GetModuleHandleW(None) } {
        Ok(m) => m,
        Err(err) => {
            greencam_core::gc_error!(LogChannel::Io, "Win32 tray GetModuleHandleW failed: {err}");
            let _ = ready_tx.send(None);
            return;
        }
    };
    let hinstance = HINSTANCE(hmodule.0);

    let class_name = to_wide_null(&format!("GreenCamTrayWnd_{}", std::process::id()));
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(tray_wnd_proc),
        hInstance: hinstance,
        lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
        ..Default::default()
    };

    // SAFETY: `wc` is properly initialized and `class_name` is NUL-terminated.
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        greencam_core::gc_error!(LogChannel::Io, "Win32 tray RegisterClassExW failed");
        let _ = ready_tx.send(None);
        return;
    }

    let window_title = to_wide_null(&app_name);
    // SAFETY: `class_name` is registered and `window_title` is NUL-terminated.
    // Top-level hidden window (not HWND_MESSAGE) so Explorer's `TaskbarCreated`
    // broadcast reaches it.
    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR::from_raw(class_name.as_ptr()),
            PCWSTR::from_raw(window_title.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(err) => {
            greencam_core::gc_error!(LogChannel::Io, "Win32 tray CreateWindowExW failed: {err}");
            // SAFETY: `class_name` was registered above.
            unsafe {
                let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), Some(hinstance));
            }
            let _ = ready_tx.send(None);
            return;
        }
    };

    let Some(hicon) = create_hicon_from_rgba(&icon) else {
        greencam_core::gc_error!(LogChannel::Io, "Win32 tray icon creation failed");
        // SAFETY: `hwnd` and `class_name` were created above.
        unsafe {
            let _ = DestroyWindow(hwnd);
            let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), Some(hinstance));
        }
        let _ = ready_tx.send(None);
        return;
    };

    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAYICON,
        hIcon: hicon,
        ..Default::default()
    };
    write_tooltip(&mut nid.szTip, &app_name);

    // SAFETY: `nid` has valid `cbSize`, `hWnd`, and `hIcon`.
    if !unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
        greencam_core::gc_error!(LogChannel::Io, "Win32 Shell_NotifyIconW(NIM_ADD) failed");
        // SAFETY: clean up GDI icon, window, and class on failure.
        unsafe {
            let _ = DestroyIcon(hicon);
            let _ = DestroyWindow(hwnd);
            let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), Some(hinstance));
        }
        let _ = ready_tx.send(None);
        return;
    }

    let taskbar_msg_name = to_wide_null("TaskbarCreated");
    // SAFETY: `taskbar_msg_name` is a valid NUL-terminated UTF-16 string.
    let taskbar_created_msg =
        unsafe { RegisterWindowMessageW(PCWSTR::from_raw(taskbar_msg_name.as_ptr())) };

    let state = Box::new(TrayWindowState {
        app_name,
        nid,
        hicon,
        taskbar_created_msg,
        camera_enabled,
        on_event,
    });
    let state_ptr = Box::into_raw(state);
    // SAFETY: `hwnd` was created on this thread; `state_ptr` is reclaimed after
    // the message loop exits.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
    }

    let _ = ready_tx.send(Some(hwnd.0 as isize));

    let mut msg = MSG::default();
    // SAFETY: standard Win32 message loop for the thread-owned hidden window.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), Some(hinstance));
        drop(Box::from_raw(state_ptr));
    }
}

#[allow(unsafe_code)]
unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: reads the `TrayWindowState` pointer stored in `GWLP_USERDATA`.
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut TrayWindowState;
        if let Some(state) = unsafe { ptr.as_ref() } {
            if msg == WM_TRAYICON {
                let mouse_msg = (lparam.0 as u32) & 0xFFFF;
                match mouse_msg {
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        show_context_menu(hwnd, state);
                        return LRESULT(0);
                    }
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        (state.on_event)(TrayEvent::Show);
                        return LRESULT(0);
                    }
                    _ => {}
                }
            } else if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
                // SAFETY: Explorer restarted; re-register the notification icon.
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_ADD, &state.nid);
                }
                return LRESULT(0);
            } else if msg == WM_DESTROY {
                // SAFETY: remove the tray icon and destroy the GDI icon before exiting.
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &state.nid);
                    let _ = DestroyIcon(state.hicon);
                    PostQuitMessage(0);
                }
                return LRESULT(0);
            }
        }
        if msg == WM_CLOSE {
            // SAFETY: destroys the hidden tray window, triggering `WM_DESTROY`.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        // SAFETY: default Win32 window procedure for unhandled messages.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }));

    result.unwrap_or(LRESULT(0))
}

#[allow(unsafe_code)]
fn show_context_menu(hwnd: HWND, state: &TrayWindowState) {
    // SAFETY: standard Win32 popup menu sequence for notification area icons.
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        let camera_enabled = state.camera_enabled.load(Ordering::Relaxed);
        for &entry in tray_menu_spec() {
            match entry {
                TrayMenuEntry::Separator => {
                    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
                }
                TrayMenuEntry::ShowApp | TrayMenuEntry::ToggleCamera | TrayMenuEntry::ExitApp => {
                    let cmd_id = match entry {
                        TrayMenuEntry::ShowApp => CMD_SHOW,
                        TrayMenuEntry::ToggleCamera => CMD_TOGGLE_CAMERA,
                        TrayMenuEntry::ExitApp => CMD_EXIT,
                        TrayMenuEntry::Separator => unreachable!(),
                    };
                    let label = to_wide_null(&entry.label_with_state(
                        &state.app_name,
                        HostPlatform::Windows,
                        camera_enabled,
                    ));
                    let _ = AppendMenuW(hmenu, MF_STRING, cmd_id, PCWSTR::from_raw(label.as_ptr()));
                }
            }
        }
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let _ = SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                hmenu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            match cmd.0 as usize {
                CMD_SHOW => (state.on_event)(TrayEvent::Show),
                CMD_TOGGLE_CAMERA => (state.on_event)(TrayEvent::ToggleCamera),
                CMD_EXIT => (state.on_event)(TrayEvent::Exit),
                _ => {}
            }
        }
        let _ = DestroyMenu(hmenu);
    }
}

#[allow(unsafe_code)]
fn create_hicon_from_rgba(icon: &TrayIconData) -> Option<HICON> {
    let width = i32::try_from(icon.width).ok().filter(|&w| w > 0)?;
    let height = i32::try_from(icon.height).ok().filter(|&h| h > 0)?;
    let expected = (icon.width as usize)
        .checked_mul(icon.height as usize)?
        .checked_mul(4)?;
    if icon.rgba.len() != expected {
        return None;
    }

    let header = BITMAPV5HEADER {
        bV5Size: size_of::<BITMAPV5HEADER>() as u32,
        bV5Width: width,
        bV5Height: -height, // top-down DIB
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: `BITMAPV5HEADER` starts with `BITMAPINFOHEADER`, so passing its
    // pointer as `*const BITMAPINFO` with `DIB_RGB_COLORS` is the documented
    // Win32 pattern for 32-bit alpha DIB sections.
    let hbm_color = unsafe {
        CreateDIBSection(
            None,
            (&header as *const BITMAPV5HEADER).cast::<BITMAPINFO>(),
            DIB_RGB_COLORS,
            &mut bits_ptr,
            None,
            0,
        )
    }
    .ok()?;
    if bits_ptr.is_null() {
        // SAFETY: release the bitmap handle on unexpected null buffer.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        }
        return None;
    }

    // SAFETY: `CreateDIBSection` allocated `width * height * 4` bytes for a
    // 32-bit BGRA bitmap.
    let dst = unsafe { std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), expected) };
    rgba_to_bgra(&icon.rgba, dst);

    // SAFETY: 1-bpp monochrome mask bitmap; all-zero mask lets the 32-bit alpha
    // channel drive transparency.
    let hbm_mask = unsafe { CreateBitmap(width, height, 1, 1, None) };
    if hbm_mask.is_invalid() {
        // SAFETY: release `hbm_color` before returning.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        }
        return None;
    }

    let info = ICONINFO {
        fIcon: TRUE,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    // SAFETY: `CreateIconIndirect` copies the bitmaps, so both GDI bitmaps are
    // deleted immediately afterward.
    let hicon = unsafe { CreateIconIndirect(&info) }.ok();
    unsafe {
        let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
    }
    hicon
}

fn rgba_to_bgra(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0)
    {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
}

fn write_tooltip(buf: &mut [u16; 128], text: &str) {
    buf.fill(0);
    for (slot, unit) in buf.iter_mut().take(127).zip(text.encode_utf16()) {
        *slot = unit;
    }
}

fn to_wide_null(value: &str) -> Vec<u16> {
    value
        .encode_utf16()
        .filter(|&unit| unit != 0)
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_to_bgra_swaps_red_and_blue_channels() {
        let src = [10, 20, 30, 255, 1, 2, 3, 128];
        let mut dst = [0u8; 8];
        rgba_to_bgra(&src, &mut dst);
        assert_eq!(dst, [30, 20, 10, 255, 3, 2, 1, 128]);
    }

    #[test]
    fn write_tooltip_truncates_and_nul_terminates() {
        let mut buf = [1u16; 128];
        let long = "G".repeat(200);
        write_tooltip(&mut buf, &long);
        assert_eq!(buf[127], 0);
        assert_eq!(buf[126], u16::from(b'G'));
    }
}
