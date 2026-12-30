//! macOS desktop shell: the GreenCam app menu (M8 spec §6, decision D6).
//!
//! * [`configure_event_loop`] turns off `winit`'s default menu, whose Quit
//!   sends `terminate:` and so skips the unsaved-Look modal.
//! * [`install_app_menu`] builds the menu bar from
//!   [`crate::shell::app_menu_spec`]. [`bind_quit_target`] then binds Quit to
//!   the main Studio `NSWindow`; `winit`'s `windowShouldClose:` turns the
//!   resulting action into `WindowEvent::CloseRequested`.
//!
//! Parity with `winit` 0.30.13's default menu (`platform_impl/macos/menu.rs`):
//! kept About, Hide (Cmd+H), Hide Others (Cmd+Opt+H), Show All, Quit (Cmd+Q);
//! dropped the empty Services submenu (spec §6.3 does not list it). `winit`
//! installs no Edit menu, so none is added: egui-winit handles Cmd+C/X/V/A
//! from key events, not from menu actions. M10 adds a Window menu with an
//! explicit Cmd+W Close item; its nil target closes the key window, and winit
//! routes the resulting CloseRequested event by WindowId.
//!
//! About/Hide/Hide Others/Show All use a nil target, as `winit` does:
//! `NSApplication` handles them through the responder chain. Quit is rebound
//! to the main Studio window after startup; the Window menu's Cmd+W Close item
//! remains the native key-window close action and therefore closes only the
//! focused popup or Studio window.

use greencam_core::logging::LogChannel;
use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::sel;
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem, NSView, NSWindow};
use objc2_foundation::{MainThreadMarker, NSString};
use winit::platform::macos::EventLoopBuilderExtMacOS;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::shell::{app_menu_spec, window_menu_spec, MenuAction, MenuItemSpec};

/// Before `EventLoopBuilder::build`: no `winit` default menu.
pub(crate) fn configure_event_loop<T: 'static>(
    builder: &mut winit::event_loop::EventLoopBuilder<T>,
) {
    builder.with_default_menu(false);
}

/// After the main window exists. Off the main thread it does nothing: AppKit
/// menus are main-thread only.
pub(crate) fn install_app_menu(app_name: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        greencam_core::gc_error!(
            LogChannel::Io,
            "app menu not installed: called off the main thread"
        );
        return;
    };
    let app_menu = NSMenu::new(mtm);
    for spec in app_menu_spec(app_name) {
        app_menu.addItem(&menu_item(mtm, spec, app_name));
    }
    let app_menu_item = NSMenuItem::new(mtm);
    app_menu_item.setSubmenu(Some(&app_menu));
    let menubar = NSMenu::new(mtm);
    menubar.addItem(&app_menu_item);

    let window_menu = NSMenu::new(mtm);
    for spec in window_menu_spec() {
        window_menu.addItem(&menu_item(mtm, spec, app_name));
    }
    let window_menu_item = NSMenuItem::new(mtm);
    window_menu_item.setTitle(&NSString::from_str("Window"));
    window_menu_item.setSubmenu(Some(&window_menu));
    menubar.addItem(&window_menu_item);
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&menubar));
}

/// Resolve the main Studio `NSWindow` from winit's AppKit view handle.
#[allow(unsafe_code)]
fn appkit_window(window: &Window) -> Option<Retained<NSWindow>> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: `WindowHandle` guarantees that `ns_view` is a live AppKit view
    // pointer. Retaining it keeps the view alive while we ask for its window;
    // this function is called on AppKit's main thread.
    let view: Retained<NSView> = unsafe { Retained::retain(handle.ns_view.as_ptr().cast()) }?;
    view.window()
}

/// Point the existing Quit menu item at the main Studio window. The menu is
/// installed before startup; this companion call runs once the window exists.
#[allow(unsafe_code)]
pub(crate) fn bind_quit_target(window: &Window) {
    let Some(mtm) = MainThreadMarker::new() else {
        greencam_core::gc_error!(
            LogChannel::Io,
            "app menu Quit target not bound: called off the main thread"
        );
        return;
    };
    let Some(main_window) = appkit_window(window) else {
        greencam_core::gc_error!(
            LogChannel::Io,
            "app menu Quit target not bound: no AppKit window handle"
        );
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(menu_bar) = app.mainMenu() else {
        greencam_core::gc_error!(
            LogChannel::Io,
            "app menu Quit target not bound: no menu bar"
        );
        return;
    };
    let Some(app_menu_item) = menu_bar.itemAtIndex(0) else {
        greencam_core::gc_error!(
            LogChannel::Io,
            "app menu Quit target not bound: no app menu"
        );
        return;
    };
    let Some(app_menu) = app_menu_item.submenu() else {
        greencam_core::gc_error!(
            LogChannel::Io,
            "app menu Quit target not bound: no app submenu"
        );
        return;
    };
    let item_count = app_menu.numberOfItems();
    for index in 0..item_count {
        let Some(item) = app_menu.itemAtIndex(index) else {
            continue;
        };
        if item.action() != Some(sel!(performClose:)) {
            continue;
        }
        // SAFETY: the target is a retained AppKit window on the main thread;
        // `performClose:` is the selector installed for `CloseMainWindow`.
        unsafe { item.setTarget(Some(&main_window)) };
        return;
    }
    greencam_core::gc_error!(
        LogChannel::Io,
        "app menu Quit target not bound: Quit item not found"
    );
}

/// Bring the app to the foreground when restoring from the menu bar.
pub(crate) fn activate_app() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
}

/// AppKit selector, key equivalent, and extra modifier mask for one item;
/// `None` for a separator. Hide Others shares `h` with Hide (Cmd+Opt+H, the
/// macOS standard); the pure spec carries only Cmd-shortcut characters, so
/// that Option variant lives here.
fn appkit_action(spec: &MenuItemSpec) -> Option<(Sel, Option<char>, Option<NSEventModifierFlags>)> {
    Some(match spec.action {
        MenuAction::Separator => return None,
        MenuAction::About => (sel!(orderFrontStandardAboutPanel:), spec.key, None),
        MenuAction::Hide => (sel!(hide:), spec.key, None),
        MenuAction::HideOthers => (
            sel!(hideOtherApplications:),
            Some('h'),
            Some(NSEventModifierFlags::Command | NSEventModifierFlags::Option),
        ),
        MenuAction::ShowAll => (sel!(unhideAllApplications:), spec.key, None),
        MenuAction::CloseMainWindow | MenuAction::CloseWindow => {
            (sel!(performClose:), spec.key, None)
        }
    })
}

#[allow(unsafe_code)]
fn menu_item(mtm: MainThreadMarker, spec: &MenuItemSpec, app_name: &str) -> Retained<NSMenuItem> {
    let Some((selector, key, mask)) = appkit_action(spec) else {
        return NSMenuItem::separatorItem(mtm);
    };
    let title = NSString::from_str(&spec.title.text(app_name));
    let key = NSString::from_str(&key.map(String::from).unwrap_or_default());
    // SAFETY: `selector` comes from `sel!` on a literal AppKit action name, so
    // it is a valid selector; `mtm` proves we are on the main thread.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), &title, Some(selector), &key)
    };
    if let Some(mask) = mask {
        item.setKeyEquivalentModifierMask(mask);
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Off the main thread the facade returns without touching AppKit and
    /// without panicking or crashing the process.
    #[test]
    fn install_app_menu_off_main_thread_is_noop() {
        let handle = std::thread::spawn(|| {
            assert!(MainThreadMarker::new().is_none());
            crate::shell::install_app_menu("GreenCam");
        });
        assert!(handle.join().is_ok());
    }

    #[test]
    fn window_close_maps_to_perform_close_with_cmd_w() {
        let (selector, key, mask) = appkit_action(&window_menu_spec()[0]).unwrap();
        assert_eq!(
            (selector, key, mask),
            (sel!(performClose:), Some('w'), None)
        );
    }

    #[test]
    fn quit_maps_to_perform_close_not_terminate() {
        for spec in app_menu_spec("GreenCam") {
            if let Some((selector, _, _)) = appkit_action(spec) {
                assert_ne!(selector, sel!(terminate:));
            }
            if spec.action == MenuAction::CloseMainWindow {
                let (selector, key, mask) = appkit_action(spec).unwrap();
                assert_eq!(
                    (selector, key, mask),
                    (sel!(performClose:), Some('q'), None)
                );
            }
        }
    }
}
