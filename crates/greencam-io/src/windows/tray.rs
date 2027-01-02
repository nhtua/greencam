//! Windows notification-area (system tray) backend via Win32 `Shell_NotifyIconW`.
//!
//! Runs a dedicated hidden top-level window on its own message-loop thread so
//! it never interferes with winit's `WndProc` and still receives Explorer's
//! `TaskbarCreated` broadcast if `explorer.exe` restarts.

use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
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
    ICONINFO, MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE,
    WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
};

use crate::shell::{TrayEvent, TrayIconData, TrayMenuEntry, TrayQuickState};

const WM_TRAYICON: u32 = WM_APP + 1;
const TRAY_ICON_ID: u32 = 1;
const CMD_SHOW: usize = 1001;
const CMD_EXIT: usize = 1002;
const CMD_TOGGLE_CAMERA: usize = 1003;
const CMD_TOGGLE_OUTPUT: usize = 1004;
const CMD_LOOK_BASE: usize = 2000;
const MAX_QUICK_LOOKS: usize = 64;

type TrayCallback = Arc<dyn Fn(TrayEvent) + Send + Sync>;

#[derive(Clone, Debug, Eq, PartialEq)]
enum TrayMenuItemPlan {
    Header(String),
    Action {
        cmd_id: usize,
        label: String,
        checked: bool,
        event: TrayEvent,
    },
    Separator,
}

struct TrayWindowState {
    app_name: String,
    nid: NOTIFYICONDATAW,
    hicon: HICON,
    taskbar_created_msg: u32,
    quick_state: Arc<Mutex<TrayQuickState>>,
    on_event: TrayCallback,
}

/// Active Windows tray handle. Dropping it posts `WM_CLOSE` to the hidden tray
/// window, deletes the notification icon, destroys the `HICON`, and joins the
/// message-loop thread.
pub(crate) struct WindowsTray {
    hwnd: isize,
    quick_state: Arc<Mutex<TrayQuickState>>,
    thread: Option<JoinHandle<()>>,
}

impl WindowsTray {
    pub(crate) fn set_camera_enabled(&self, enabled: bool) {
        lock_quick_state(&self.quick_state).camera_enabled = enabled;
    }

    pub(crate) fn update_state(&self, state: &TrayQuickState) {
        *lock_quick_state(&self.quick_state) = state.clone();
    }
}

fn lock_quick_state(mutex: &Mutex<TrayQuickState>) -> MutexGuard<'_, TrayQuickState> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    let quick_state = Arc::new(Mutex::new(TrayQuickState {
        camera_enabled: true,
        ..Default::default()
    }));
    let state_quick_state = Arc::clone(&quick_state);
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Option<isize>>(1);

    let thread = thread::Builder::new()
        .name("greencam-tray".to_owned())
        .spawn(move || run_tray_thread(app_name, icon, state_quick_state, on_event, ready_tx))
        .ok()?;

    match ready_rx.recv() {
        Ok(Some(hwnd)) => Some(WindowsTray {
            hwnd,
            quick_state,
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
    quick_state: Arc<Mutex<TrayQuickState>>,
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
        quick_state,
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
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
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

fn build_tray_menu_items(app_name: &str, state: &TrayQuickState) -> Vec<TrayMenuItemPlan> {
    let mut items = Vec::with_capacity(6 + state.saved_looks.len().min(MAX_QUICK_LOOKS));
    let status = state.status_label.trim();
    if !status.is_empty() {
        items.push(TrayMenuItemPlan::Header(status.to_owned()));
        items.push(TrayMenuItemPlan::Separator);
    }

    items.push(TrayMenuItemPlan::Action {
        cmd_id: CMD_TOGGLE_OUTPUT,
        label: if state.output_active {
            "Stop Output"
        } else {
            "Start Output"
        }
        .to_owned(),
        checked: false,
        event: TrayEvent::ToggleOutput,
    });
    items.push(TrayMenuItemPlan::Action {
        cmd_id: CMD_TOGGLE_CAMERA,
        label: TrayMenuEntry::ToggleCamera.label_with_state(
            app_name,
            HostPlatform::Windows,
            state.camera_enabled,
        ),
        checked: false,
        event: TrayEvent::ToggleCamera,
    });

    if !state.saved_looks.is_empty() {
        items.push(TrayMenuItemPlan::Separator);
        for (idx, look) in state.saved_looks.iter().take(MAX_QUICK_LOOKS).enumerate() {
            items.push(TrayMenuItemPlan::Action {
                cmd_id: CMD_LOOK_BASE + idx,
                label: look.clone(),
                checked: !state.active_look.is_empty() && look == &state.active_look,
                event: TrayEvent::SelectLook(look.clone()),
            });
        }
    }

    items.push(TrayMenuItemPlan::Separator);
    items.push(TrayMenuItemPlan::Action {
        cmd_id: CMD_SHOW,
        label: TrayMenuEntry::ShowApp.label_with_state(
            app_name,
            HostPlatform::Windows,
            state.camera_enabled,
        ),
        checked: false,
        event: TrayEvent::Show,
    });
    items.push(TrayMenuItemPlan::Action {
        cmd_id: CMD_EXIT,
        label: TrayMenuEntry::ExitApp.label_with_state(
            app_name,
            HostPlatform::Windows,
            state.camera_enabled,
        ),
        checked: false,
        event: TrayEvent::Exit,
    });
    items
}

fn escape_win32_mnemonic(label: &str) -> String {
    label.replace('&', "&&")
}

#[allow(unsafe_code)]
fn show_context_menu(hwnd: HWND, state: &TrayWindowState) {
    // Snapshot state and release the lock before entering the modal menu loop
    // so callbacks can safely call `update_state` or `set_camera_enabled`.
    let snapshot = lock_quick_state(&state.quick_state).clone();
    let items = build_tray_menu_items(&state.app_name, &snapshot);

    // SAFETY: standard Win32 popup menu sequence for notification area icons.
    // Each NUL-terminated UTF-16 label outlives its `AppendMenuW` call.
    let selected_cmd = unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return;
        };
        for item in &items {
            match item {
                TrayMenuItemPlan::Separator => {
                    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
                }
                TrayMenuItemPlan::Header(text) => {
                    let label = to_wide_null(&escape_win32_mnemonic(text));
                    let _ = AppendMenuW(
                        hmenu,
                        MF_STRING | MF_GRAYED | MF_DISABLED,
                        0,
                        PCWSTR::from_raw(label.as_ptr()),
                    );
                }
                TrayMenuItemPlan::Action {
                    cmd_id,
                    label,
                    checked,
                    ..
                } => {
                    let check_flag = if *checked { MF_CHECKED } else { MF_UNCHECKED };
                    let wide_label = to_wide_null(&escape_win32_mnemonic(label));
                    let _ = AppendMenuW(
                        hmenu,
                        MF_STRING | check_flag,
                        *cmd_id,
                        PCWSTR::from_raw(wide_label.as_ptr()),
                    );
                }
            }
        }
        let mut pt = POINT::default();
        let cmd = if GetCursorPos(&mut pt).is_ok() {
            let _ = SetForegroundWindow(hwnd);
            let chosen = TrackPopupMenu(
                hmenu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            (chosen.0 > 0).then_some(chosen.0 as usize)
        } else {
            None
        };
        let _ = DestroyMenu(hmenu);
        cmd
    };

    if let Some(cmd_id) = selected_cmd {
        if let Some(TrayMenuItemPlan::Action { event, .. }) = items.into_iter().find(
            |item| matches!(item, TrayMenuItemPlan::Action { cmd_id: id, .. } if *id == cmd_id),
        ) {
            (state.on_event)(event);
        }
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

    #[test]
    fn build_tray_menu_items_includes_status_output_camera_looks_show_and_exit() {
        let state = TrayQuickState {
            status_label: "Live · 1080p".to_owned(),
            camera_enabled: true,
            output_active: true,
            active_look: "Studio".to_owned(),
            saved_looks: vec!["Default".to_owned(), "Studio".to_owned()],
        };
        let items = build_tray_menu_items("GreenCam", &state);
        assert_eq!(
            items,
            vec![
                TrayMenuItemPlan::Header("Live · 1080p".to_owned()),
                TrayMenuItemPlan::Separator,
                TrayMenuItemPlan::Action {
                    cmd_id: CMD_TOGGLE_OUTPUT,
                    label: "Stop Output".to_owned(),
                    checked: false,
                    event: TrayEvent::ToggleOutput,
                },
                TrayMenuItemPlan::Action {
                    cmd_id: CMD_TOGGLE_CAMERA,
                    label: "Turn off camera".to_owned(),
                    checked: false,
                    event: TrayEvent::ToggleCamera,
                },
                TrayMenuItemPlan::Separator,
                TrayMenuItemPlan::Action {
                    cmd_id: CMD_LOOK_BASE,
                    label: "Default".to_owned(),
                    checked: false,
                    event: TrayEvent::SelectLook("Default".to_owned()),
                },
                TrayMenuItemPlan::Action {
                    cmd_id: CMD_LOOK_BASE + 1,
                    label: "Studio".to_owned(),
                    checked: true,
                    event: TrayEvent::SelectLook("Studio".to_owned()),
                },
                TrayMenuItemPlan::Separator,
                TrayMenuItemPlan::Action {
                    cmd_id: CMD_SHOW,
                    label: "Show GreenCam".to_owned(),
                    checked: false,
                    event: TrayEvent::Show,
                },
                TrayMenuItemPlan::Action {
                    cmd_id: CMD_EXIT,
                    label: "Exit".to_owned(),
                    checked: false,
                    event: TrayEvent::Exit,
                },
            ]
        );
    }

    #[test]
    fn build_tray_menu_items_omits_empty_header_and_looks() {
        let state = TrayQuickState {
            status_label: "   ".to_owned(),
            camera_enabled: false,
            output_active: false,
            active_look: String::new(),
            saved_looks: Vec::new(),
        };
        let items = build_tray_menu_items("GreenCam", &state);
        assert_eq!(
            items,
            vec![
                TrayMenuItemPlan::Action {
                    cmd_id: CMD_TOGGLE_OUTPUT,
                    label: "Start Output".to_owned(),
                    checked: false,
                    event: TrayEvent::ToggleOutput,
                },
                TrayMenuItemPlan::Action {
                    cmd_id: CMD_TOGGLE_CAMERA,
                    label: "Turn on camera".to_owned(),
                    checked: false,
                    event: TrayEvent::ToggleCamera,
                },
                TrayMenuItemPlan::Separator,
                TrayMenuItemPlan::Action {
                    cmd_id: CMD_SHOW,
                    label: "Show GreenCam".to_owned(),
                    checked: false,
                    event: TrayEvent::Show,
                },
                TrayMenuItemPlan::Action {
                    cmd_id: CMD_EXIT,
                    label: "Exit".to_owned(),
                    checked: false,
                    event: TrayEvent::Exit,
                },
            ]
        );
    }

    #[test]
    fn escape_win32_mnemonic_doubles_ampersands() {
        assert_eq!(escape_win32_mnemonic("Black & White"), "Black && White");
        assert_eq!(escape_win32_mnemonic("Studio"), "Studio");
    }
}
