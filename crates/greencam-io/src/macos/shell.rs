//! macOS desktop shell: the GreenCam app menu (M8 spec §6, decision D6).
//!
//! * [`configure_event_loop`] turns off `winit`'s default menu, whose Quit
//!   sends `terminate:` and so skips the unsaved-Look modal.
//! * [`install_app_menu`] builds the menu bar from
//!   [`crate::shell::app_menu_spec`]. Quit sends `performClose:` with a nil
//!   target: the responder chain delivers it to the key window, and `winit`'s
//!   `windowShouldClose:` turns it into `WindowEvent::CloseRequested`.
//!
//! Parity with `winit` 0.30.13's default menu (`platform_impl/macos/menu.rs`):
//! kept About, Hide (Cmd+H), Hide Others (Cmd+Opt+H), Show All, Quit (Cmd+Q);
//! dropped the empty Services submenu (spec §6.3 does not list it). `winit`
//! installs no Edit or Window menu, so none is added: egui-winit handles
//! Cmd+C/X/V/A from key events, not from menu actions.
//!
//! Every action uses a nil target, as `winit` does: `NSApplication` handles
//! About/Hide/Hide Others/Show All through the responder chain, and an item
//! whose action nobody handles is disabled by menu validation, not raised as
//! an Objective-C exception.

use greencam_core::logging::LogChannel;
use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::sel;
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::{MainThreadMarker, NSString};
use winit::platform::macos::EventLoopBuilderExtMacOS;

use crate::shell::{app_menu_spec, MenuAction, MenuItemSpec};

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
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&menubar));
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
        MenuAction::CloseMainWindow => (sel!(performClose:), spec.key, None),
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
