//! macOS menu bar extra (`NSStatusBar` / `NSStatusItem`) for close-to-tray.
//!
//! Uses `objc2-app-kit` directly (zero extra crates). Also rebinds the top app
//! menu's `Quit <app>` (`Cmd+Q`) item to [`TrayEvent::Exit`] so `Cmd+Q` always
//! exits while clicking the red close button (`[x]`) or `Cmd+W` hides to the
//! menu bar.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use greencam_core::logging::LogChannel;
use greencam_core::HostPlatform;
use objc2::rc::Retained;
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass};
use objc2_app_kit::{
    NSApplication, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{MainThreadMarker, NSData, NSObject, NSObjectProtocol, NSSize, NSString};

use crate::shell::{tray_menu_spec, TrayEvent, TrayIconData, TrayMenuEntry};

type TrayCallback = Arc<dyn Fn(TrayEvent) + Send + Sync>;

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements and the class does
    // not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "GreenCamTrayMenuTarget"]
    #[ivars = TrayCallback]
    struct TrayMenuTarget;

    unsafe impl NSObjectProtocol for TrayMenuTarget {}

    impl TrayMenuTarget {
        #[unsafe(method(showApp:))]
        fn show_app(&self, _sender: Option<&NSObject>) {
            let cb = self.ivars();
            let _ = catch_unwind(AssertUnwindSafe(|| cb(TrayEvent::Show)));
        }

        #[unsafe(method(toggleCamera:))]
        fn toggle_camera(&self, _sender: Option<&NSObject>) {
            let cb = self.ivars();
            let _ = catch_unwind(AssertUnwindSafe(|| cb(TrayEvent::ToggleCamera)));
        }

        #[unsafe(method(quitApp:))]
        fn quit_app(&self, _sender: Option<&NSObject>) {
            let cb = self.ivars();
            let _ = catch_unwind(AssertUnwindSafe(|| cb(TrayEvent::Exit)));
        }
    }
);

impl TrayMenuTarget {
    #[allow(unsafe_code)]
    fn new(on_event: TrayCallback) -> Retained<Self> {
        let this = Self::alloc().set_ivars(on_event);
        // SAFETY: `NSObject`'s `init` on a freshly allocated instance.
        unsafe { msg_send![super(this), init] }
    }
}

/// Active macOS menu bar item. Dropping it removes the item from the system
/// status bar.
pub(crate) struct MacOsTray {
    app_name: String,
    camera_enabled: Arc<AtomicBool>,
    toggle_item: Option<Retained<NSMenuItem>>,
    status_item: Retained<NSStatusItem>,
    _menu: Retained<NSMenu>,
    _target: Retained<TrayMenuTarget>,
}

impl MacOsTray {
    pub(crate) fn set_camera_enabled(&self, enabled: bool) {
        self.camera_enabled.store(enabled, Ordering::Relaxed);
        if MainThreadMarker::new().is_some() {
            if let Some(item) = &self.toggle_item {
                let label = TrayMenuEntry::ToggleCamera.label_with_state(
                    &self.app_name,
                    HostPlatform::MacOs,
                    enabled,
                );
                item.setTitle(&NSString::from_str(&label));
            }
        }
    }
}

impl Drop for MacOsTray {
    fn drop(&mut self) {
        if MainThreadMarker::new().is_some() {
            NSStatusBar::systemStatusBar().removeStatusItem(&self.status_item);
        }
    }
}

#[allow(unsafe_code)]
pub(crate) fn install(
    app_name: &str,
    icon: TrayIconData,
    on_event: TrayCallback,
) -> Option<MacOsTray> {
    let Some(mtm) = MainThreadMarker::new() else {
        greencam_core::gc_error!(
            LogChannel::Io,
            "macOS menu bar icon not installed: called off the main thread"
        );
        return None;
    };

    let status_item =
        NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = status_item.button(mtm) {
        if !icon.png_bytes.is_empty() {
            let data = NSData::with_bytes(icon.png_bytes);
            if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
                image.setSize(NSSize::new(18.0, 18.0));
                button.setImage(Some(&image));
            }
        }
        button.setToolTip(Some(&NSString::from_str(app_name)));
    }

    let target = TrayMenuTarget::new(on_event);
    let menu = NSMenu::new(mtm);
    let empty_key = NSString::from_str("");

    let camera_enabled = Arc::new(AtomicBool::new(true));
    let mut toggle_item = None;
    for &entry in tray_menu_spec() {
        match entry {
            TrayMenuEntry::Separator => {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            TrayMenuEntry::ShowApp | TrayMenuEntry::ToggleCamera | TrayMenuEntry::ExitApp => {
                let title = NSString::from_str(&entry.label_with_state(
                    app_name,
                    HostPlatform::MacOs,
                    camera_enabled.load(Ordering::Relaxed),
                ));
                let selector = match entry {
                    TrayMenuEntry::ShowApp => sel!(showApp:),
                    TrayMenuEntry::ToggleCamera => sel!(toggleCamera:),
                    TrayMenuEntry::ExitApp => sel!(quitApp:),
                    TrayMenuEntry::Separator => unreachable!(),
                };
                // SAFETY: `selector` is defined on `TrayMenuTarget` above and
                // `target` is retained for the lifetime of `MacOsTray`.
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        mtm.alloc(),
                        &title,
                        Some(selector),
                        &empty_key,
                    )
                };
                // SAFETY: `target` is a valid retained `NSObject` subclass on the
                // main thread and outlives `menu`.
                unsafe { item.setTarget(Some(&target)) };
                if entry == TrayMenuEntry::ToggleCamera {
                    toggle_item = Some(item.clone());
                }
                menu.addItem(&item);
            }
        }
    }

    status_item.setMenu(Some(&menu));
    rebind_app_menu_quit(mtm, &target);

    Some(MacOsTray {
        app_name: app_name.to_owned(),
        camera_enabled,
        toggle_item,
        status_item,
        _menu: menu,
        _target: target,
    })
}

/// Rebind the top app menu's `Quit <app>` (`Cmd+Q`) item to `TrayMenuTarget::quitApp:`
/// so `Cmd+Q` always requests a full exit rather than hiding to the menu bar.
#[allow(unsafe_code)]
fn rebind_app_menu_quit(mtm: MainThreadMarker, target: &TrayMenuTarget) {
    let app = NSApplication::sharedApplication(mtm);
    let Some(menu_bar) = app.mainMenu() else {
        return;
    };
    let Some(app_menu_item) = menu_bar.itemAtIndex(0) else {
        return;
    };
    let Some(app_menu) = app_menu_item.submenu() else {
        return;
    };
    let count = app_menu.numberOfItems();
    for idx in 0..count {
        let Some(item) = app_menu.itemAtIndex(idx) else {
            continue;
        };
        if item.action() == Some(sel!(performClose:)) {
            // SAFETY: `quitApp:` is a valid selector on `TrayMenuTarget`, which
            // is retained by `MacOsTray` for the rest of the app lifetime.
            unsafe {
                item.setAction(Some(sel!(quitApp:)));
                item.setTarget(Some(target));
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_tray_off_main_thread_returns_none_without_panicking() {
        let handle = std::thread::spawn(|| {
            assert!(MainThreadMarker::new().is_none());
            crate::shell::install_tray(
                "GreenCam",
                TrayIconData {
                    width: 0,
                    height: 0,
                    rgba: Vec::new(),
                    png_bytes: &[],
                },
                |_| {},
            )
            .is_none()
        });
        assert!(handle.join().expect("thread join"));
    }
}
