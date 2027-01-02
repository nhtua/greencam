//! macOS menu bar extra (`NSStatusBar` / `NSStatusItem`) for close-to-tray.
//!
//! Uses `objc2-app-kit` directly (zero extra crates). Also rebinds the top app
//! menu's `Quit <app>` (`Cmd+Q`) item to [`TrayEvent::Exit`] so `Cmd+Q` always
//! exits while clicking the red close button (`[x]`) or `Cmd+W` hides to the
//! menu bar.

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use greencam_core::logging::LogChannel;
use greencam_core::HostPlatform;
use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass};
use objc2_app_kit::{
    NSApplication, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{
    MainThreadMarker, NSData, NSInteger, NSObject, NSObjectProtocol, NSSize, NSString,
};

use crate::shell::{TrayEvent, TrayIconData, TrayMenuEntry, TrayQuickState};

/// Numeric values of `NSControlStateValueOff` / `NSControlStateValueOn`.
/// Applied via `msg_send!` so `greencam-io` does not depend on the `NSCell`
/// Cargo feature.
const NS_CONTROL_STATE_VALUE_OFF: NSInteger = 0;
const NS_CONTROL_STATE_VALUE_ON: NSInteger = 1;

type TrayCallback = Arc<dyn Fn(TrayEvent) + Send + Sync>;

struct TrayTargetState {
    on_event: TrayCallback,
    saved_looks: Mutex<Vec<String>>,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements and the class does
    // not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "GreenCamTrayMenuTarget"]
    #[ivars = TrayTargetState]
    struct TrayMenuTarget;

    unsafe impl NSObjectProtocol for TrayMenuTarget {}

    impl TrayMenuTarget {
        #[unsafe(method(showApp:))]
        fn show_app(&self, _sender: Option<&NSObject>) {
            let cb = &self.ivars().on_event;
            let _ = catch_unwind(AssertUnwindSafe(|| cb(TrayEvent::Show)));
        }

        #[unsafe(method(toggleOutput:))]
        fn toggle_output(&self, _sender: Option<&NSObject>) {
            let cb = &self.ivars().on_event;
            let _ = catch_unwind(AssertUnwindSafe(|| cb(TrayEvent::ToggleOutput)));
        }

        #[unsafe(method(toggleCamera:))]
        fn toggle_camera(&self, _sender: Option<&NSObject>) {
            let cb = &self.ivars().on_event;
            let _ = catch_unwind(AssertUnwindSafe(|| cb(TrayEvent::ToggleCamera)));
        }

        #[allow(unsafe_code)]
        #[unsafe(method(selectLook:))]
        fn select_look(&self, sender: Option<&NSObject>) {
            let Some(sender) = sender else {
                return;
            };
            if !sender.respondsToSelector(sel!(tag)) {
                return;
            }
            // SAFETY: Guarded by `respondsToSelector(sel!(tag))`; every Quick
            // Look menu item is an `NSMenuItem` whose `tag` holds the look index.
            let tag: NSInteger = unsafe { msg_send![sender, tag] };
            let Ok(idx) = usize::try_from(tag) else {
                return;
            };
            let look_name = self
                .ivars()
                .saved_looks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(idx)
                .cloned();
            if let Some(name) = look_name {
                let cb = &self.ivars().on_event;
                let _ = catch_unwind(AssertUnwindSafe(|| cb(TrayEvent::SelectLook(name))));
            }
        }

        #[unsafe(method(quitApp:))]
        fn quit_app(&self, _sender: Option<&NSObject>) {
            let cb = &self.ivars().on_event;
            let _ = catch_unwind(AssertUnwindSafe(|| cb(TrayEvent::Exit)));
        }
    }
);

impl TrayMenuTarget {
    #[allow(unsafe_code)]
    fn new(on_event: TrayCallback) -> Retained<Self> {
        let state = TrayTargetState {
            on_event,
            saved_looks: Mutex::new(Vec::new()),
        };
        let this = Self::alloc().set_ivars(state);
        // SAFETY: `NSObject`'s `init` on a freshly allocated instance.
        unsafe { msg_send![super(this), init] }
    }
}

/// Active macOS menu bar item. Dropping it removes the item from the system
/// status bar.
pub(crate) struct MacOsTray {
    app_name: String,
    camera_enabled: Arc<AtomicBool>,
    toggle_camera_item: RefCell<Option<Retained<NSMenuItem>>>,
    status_item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    target: Retained<TrayMenuTarget>,
}

impl MacOsTray {
    pub(crate) fn set_camera_enabled(&self, enabled: bool) {
        self.camera_enabled.store(enabled, Ordering::Relaxed);
        if MainThreadMarker::new().is_some() {
            if let Some(item) = self.toggle_camera_item.borrow().as_ref() {
                let label = TrayMenuEntry::ToggleCamera.label_with_state(
                    &self.app_name,
                    HostPlatform::MacOs,
                    enabled,
                );
                item.setTitle(&NSString::from_str(&label));
            }
        }
    }

    pub(crate) fn update_state(&self, state: &TrayQuickState) {
        self.camera_enabled
            .store(state.camera_enabled, Ordering::Relaxed);
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        rebuild_menu(
            mtm,
            &self.menu,
            &self.target,
            &self.app_name,
            state,
            &self.toggle_camera_item,
        );
    }
}

impl Drop for MacOsTray {
    fn drop(&mut self) {
        if let Some(mtm) = MainThreadMarker::new() {
            restore_app_menu_quit(mtm);
            NSStatusBar::systemStatusBar().removeStatusItem(&self.status_item);
        }
    }
}

#[allow(unsafe_code)]
fn new_target_item(
    mtm: MainThreadMarker,
    title: &str,
    selector: Option<Sel>,
    empty_key: &NSString,
    target: Option<&TrayMenuTarget>,
) -> Retained<NSMenuItem> {
    let ns_title = NSString::from_str(title);
    // SAFETY: `selector` is either `None` (header/placeholder) or a selector
    // defined on `TrayMenuTarget`; `mtm` proves we are on the main thread.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), &ns_title, selector, empty_key)
    };
    if let Some(target) = target {
        // SAFETY: `target` is a valid retained `NSObject` subclass on the main
        // thread and outlives `menu` on `MacOsTray`.
        unsafe { item.setTarget(Some(target)) };
    }
    item
}

#[allow(unsafe_code)]
fn set_item_checked(item: &NSMenuItem, checked: bool) {
    let state = if checked {
        NS_CONTROL_STATE_VALUE_ON
    } else {
        NS_CONTROL_STATE_VALUE_OFF
    };
    // SAFETY: `setState:` is a standard `NSMenuItem` method taking
    // `NSControlStateValue` (`NSInteger`).
    let _: () = unsafe { msg_send![item, setState: state] };
}

fn rebuild_menu(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    target: &TrayMenuTarget,
    app_name: &str,
    state: &TrayQuickState,
    toggle_camera_item: &RefCell<Option<Retained<NSMenuItem>>>,
) {
    menu.removeAllItems();
    let empty_key = NSString::from_str("");

    // 1. Disabled status header.
    let status_text = if state.status_label.trim().is_empty() {
        "Ready"
    } else {
        state.status_label.as_str()
    };
    let status_item = new_target_item(mtm, status_text, None, &empty_key, None);
    status_item.setEnabled(false);
    menu.addItem(&status_item);
    menu.addItem(&NSMenuItem::separatorItem(mtm));

    // 2. Start/Stop Output toggle.
    let output_label = if state.output_active {
        "Stop Output"
    } else {
        "Start Output"
    };
    menu.addItem(&new_target_item(
        mtm,
        output_label,
        Some(sel!(toggleOutput:)),
        &empty_key,
        Some(target),
    ));

    // 3. Camera toggle (retained so `set_camera_enabled` can update it in place).
    let camera_label = TrayMenuEntry::ToggleCamera.label_with_state(
        app_name,
        HostPlatform::MacOs,
        state.camera_enabled,
    );
    let camera_item = new_target_item(
        mtm,
        &camera_label,
        Some(sel!(toggleCamera:)),
        &empty_key,
        Some(target),
    );
    *toggle_camera_item.borrow_mut() = Some(camera_item.clone());
    menu.addItem(&camera_item);

    // 4. Quick Look submenu with radio/checkmark indicator on `active_look`.
    {
        let mut looks = target
            .ivars()
            .saved_looks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        looks.clone_from(&state.saved_looks);
    }
    let looks_submenu = NSMenu::new(mtm);
    if state.saved_looks.is_empty() {
        let empty_item = new_target_item(mtm, "No saved looks", None, &empty_key, None);
        empty_item.setEnabled(false);
        looks_submenu.addItem(&empty_item);
    } else {
        for (idx, look_name) in state.saved_looks.iter().enumerate() {
            let Ok(tag) = NSInteger::try_from(idx) else {
                continue;
            };
            let item = new_target_item(
                mtm,
                look_name,
                Some(sel!(selectLook:)),
                &empty_key,
                Some(target),
            );
            item.setTag(tag);
            set_item_checked(&item, look_name == &state.active_look);
            looks_submenu.addItem(&item);
        }
    }
    let looks_root = new_target_item(mtm, "Quick Look", None, &empty_key, None);
    looks_root.setSubmenu(Some(&looks_submenu));
    menu.addItem(&looks_root);

    menu.addItem(&NSMenuItem::separatorItem(mtm));

    // 5. Show <app>.
    let show_label = TrayMenuEntry::ShowApp.label_with_state(
        app_name,
        HostPlatform::MacOs,
        state.camera_enabled,
    );
    menu.addItem(&new_target_item(
        mtm,
        &show_label,
        Some(sel!(showApp:)),
        &empty_key,
        Some(target),
    ));

    // 6. Quit <app>.
    let quit_label = TrayMenuEntry::ExitApp.label_with_state(
        app_name,
        HostPlatform::MacOs,
        state.camera_enabled,
    );
    menu.addItem(&new_target_item(
        mtm,
        &quit_label,
        Some(sel!(quitApp:)),
        &empty_key,
        Some(target),
    ));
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
    let camera_enabled = Arc::new(AtomicBool::new(true));
    let toggle_camera_item = RefCell::new(None);
    let initial_state = TrayQuickState {
        status_label: app_name.to_owned(),
        camera_enabled: true,
        output_active: false,
        active_look: String::new(),
        saved_looks: Vec::new(),
    };
    rebuild_menu(
        mtm,
        &menu,
        &target,
        app_name,
        &initial_state,
        &toggle_camera_item,
    );

    status_item.setMenu(Some(&menu));
    rebind_app_menu_quit(mtm, &target);

    Some(MacOsTray {
        app_name: app_name.to_owned(),
        camera_enabled,
        toggle_camera_item,
        status_item,
        menu,
        target,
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
            // is retained by `MacOsTray` until `Drop` restores the menu item.
            unsafe {
                item.setAction(Some(sel!(quitApp:)));
                item.setTarget(Some(target));
            }
            return;
        }
    }
}

/// Restore the top app menu's `Quit <app>` item before `TrayMenuTarget` is dropped.
#[allow(unsafe_code)]
fn restore_app_menu_quit(mtm: MainThreadMarker) {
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
        if item.action() == Some(sel!(quitApp:)) {
            // SAFETY: clears the unretained `TrayMenuTarget` pointer before drop
            // and restores the default `performClose:` selector on the main thread.
            unsafe {
                item.setTarget(None);
                item.setAction(Some(sel!(performClose:)));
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
