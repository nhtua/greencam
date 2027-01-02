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

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use greencam_core::logging::LogChannel;
use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceName, NSAppearanceNameAqua,
    NSAppearanceNameDarkAqua, NSApplication, NSAutoresizingMaskOptions, NSColor,
    NSEventModifierFlags, NSMenu, NSMenuItem, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow, NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSInteger, NSObject, NSObjectProtocol, NSString,
};
use winit::platform::macos::{EventLoopBuilderExtMacOS, WindowAttributesExtMacOS};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowAttributes};

use crate::shell::{
    app_menu_spec, window_menu_spec, MenuAction, MenuItemSpec, ShellCommand, SystemAccessibility,
    SystemAppearance, WindowChromeMetrics,
};

/// Leading inset reserved for macOS window traffic lights inside the full-size
/// transparent titlebar (points).
const TITLEBAR_LEADING_INSET_PTS: f32 = 78.0;

/// Identifier applied to the managed `NSVisualEffectView` backdrop inserted
/// below `WinitView` inside `NSThemeFrame`.
const VIBRANCY_IDENTIFIER: &str = "com.greencam.vibrancy-backdrop";

/// Numeric value of `NSWindowOrderingMode::Below` (`NSWindowBelow`). Used via
/// `msg_send!` so `greencam-io` does not depend on the `NSGraphics` feature.
const NS_WINDOW_BELOW: NSInteger = -1;

type StudioMenuCallback = Arc<dyn Fn(ShellCommand) + Send + Sync>;

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements and the class does
    // not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "GreenCamStudioMenuTarget"]
    #[ivars = StudioMenuCallback]
    struct StudioMenuTarget;

    unsafe impl NSObjectProtocol for StudioMenuTarget {}

    impl StudioMenuTarget {
        #[allow(unsafe_code)]
        #[unsafe(method(dispatchStudioCommand:))]
        fn dispatch_studio_command(&self, sender: Option<&NSObject>) {
            let Some(sender) = sender else {
                return;
            };
            if !sender.respondsToSelector(sel!(tag)) {
                return;
            }
            // SAFETY: Guarded by `respondsToSelector(sel!(tag))`; every item
            // targeting `StudioMenuTarget` is an `NSMenuItem` whose `tag`
            // returns `NSInteger`.
            let tag: NSInteger = unsafe { msg_send![sender, tag] };
            let Some(cmd) = shell_command_from_tag(tag) else {
                return;
            };
            let cb = self.ivars();
            let _ = catch_unwind(AssertUnwindSafe(|| cb(cmd)));
        }
    }
);

impl StudioMenuTarget {
    #[allow(unsafe_code)]
    fn new(on_cmd: StudioMenuCallback) -> Retained<Self> {
        let this = Self::alloc().set_ivars(on_cmd);
        // SAFETY: `NSObject`'s `init` on a freshly allocated instance.
        unsafe { msg_send![super(this), init] }
    }
}

thread_local! {
    /// Retains the active menu target on the main thread because AppKit menu
    /// items hold an unretained reference to their target.
    static STUDIO_MENU_TARGET: RefCell<Option<Retained<StudioMenuTarget>>> =
        const { RefCell::new(None) };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StudioMenuEntry {
    Command {
        title: &'static str,
        cmd: ShellCommand,
        key: Option<char>,
        modifiers: Option<NSEventModifierFlags>,
    },
    Separator,
}

const fn cmd_item(
    title: &'static str,
    cmd: ShellCommand,
    key: Option<char>,
    modifiers: Option<NSEventModifierFlags>,
) -> StudioMenuEntry {
    StudioMenuEntry::Command {
        title,
        cmd,
        key,
        modifiers,
    }
}

const STUDIO_COMMAND_TAGS: [(NSInteger, ShellCommand); 12] = [
    (1, ShellCommand::Settings),
    (2, ShellCommand::SaveLook),
    (3, ShellCommand::SaveLookAs),
    (4, ShellCommand::RevertLook),
    (5, ShellCommand::AddLayer),
    (6, ShellCommand::ToggleOutput),
    (7, ShellCommand::ToggleDiagnostics),
    (8, ShellCommand::ToggleGuides),
    (9, ShellCommand::FitWindow),
    (10, ShellCommand::OpenModelManager),
    (11, ShellCommand::OpenPluginManager),
    (12, ShellCommand::OpenHelp),
];

fn shell_command_tag(cmd: ShellCommand) -> NSInteger {
    for (tag, candidate) in STUDIO_COMMAND_TAGS {
        if candidate == cmd {
            return tag;
        }
    }
    0
}

fn shell_command_from_tag(tag: NSInteger) -> Option<ShellCommand> {
    for (candidate_tag, cmd) in STUDIO_COMMAND_TAGS {
        if candidate_tag == tag {
            return Some(cmd);
        }
    }
    None
}

fn file_menu_spec() -> [StudioMenuEntry; 3] {
    [
        cmd_item("Save Look", ShellCommand::SaveLook, Some('s'), None),
        cmd_item(
            "Save Look As\u{2026}",
            ShellCommand::SaveLookAs,
            Some('s'),
            Some(NSEventModifierFlags::Command | NSEventModifierFlags::Shift),
        ),
        cmd_item("Revert Look", ShellCommand::RevertLook, None, None),
    ]
}

fn view_menu_spec() -> [StudioMenuEntry; 4] {
    [
        cmd_item(
            "Toggle Diagnostics",
            ShellCommand::ToggleDiagnostics,
            Some('d'),
            Some(NSEventModifierFlags::Command | NSEventModifierFlags::Option),
        ),
        cmd_item("Toggle Guides", ShellCommand::ToggleGuides, Some('g'), None),
        StudioMenuEntry::Separator,
        cmd_item("Fit Window", ShellCommand::FitWindow, Some('0'), None),
    ]
}

fn layer_menu_spec() -> [StudioMenuEntry; 4] {
    [
        cmd_item("Add Layer\u{2026}", ShellCommand::AddLayer, Some('n'), None),
        StudioMenuEntry::Separator,
        cmd_item(
            "Model Manager\u{2026}",
            ShellCommand::OpenModelManager,
            None,
            None,
        ),
        cmd_item(
            "Plugin Manager\u{2026}",
            ShellCommand::OpenPluginManager,
            None,
            None,
        ),
    ]
}

fn output_menu_spec() -> [StudioMenuEntry; 1] {
    [cmd_item(
        "Start/Stop Output",
        ShellCommand::ToggleOutput,
        None,
        None,
    )]
}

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

/// Configure macOS full-size transparent titlebar and window translucency
/// attributes before `EventLoop::create_window`.
pub(crate) fn configure_window_attributes(
    attrs: WindowAttributes,
    reduce_transparency: bool,
) -> WindowAttributes {
    attrs
        .with_titlebar_transparent(true)
        .with_fullsize_content_view(true)
        .with_title_hidden(true)
        .with_transparent(!reduce_transparency)
}

#[allow(unsafe_code)]
fn ns_appearance_for(appearance: SystemAppearance) -> Option<Retained<NSAppearance>> {
    // SAFETY: `NSAppearanceNameAqua` and `NSAppearanceNameDarkAqua` are
    // immutable AppKit string constants available since macOS 10.14.
    let name = unsafe {
        match appearance {
            SystemAppearance::Dark => NSAppearanceNameDarkAqua,
            SystemAppearance::Light => NSAppearanceNameAqua,
        }
    };
    NSAppearance::appearanceNamed(name)
}

#[allow(unsafe_code)]
fn appearance_from_ns(appearance: &NSAppearance) -> SystemAppearance {
    // SAFETY: `NSAppearanceNameAqua` and `NSAppearanceNameDarkAqua` are
    // immutable AppKit string constants available since macOS 10.14.
    let (aqua, dark_aqua) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    let names: Retained<NSArray<NSAppearanceName>> = NSArray::from_slice(&[aqua, dark_aqua]);
    let matched = appearance.bestMatchFromAppearancesWithNames(&names);
    if matched
        .as_deref()
        .is_some_and(|name| name.isEqualToString(dark_aqua))
    {
        SystemAppearance::Dark
    } else {
        SystemAppearance::Light
    }
}

#[allow(unsafe_code)]
fn find_vibrancy_backdrop(superview: &NSView) -> Option<Retained<NSVisualEffectView>> {
    let target = NSString::from_str(VIBRANCY_IDENTIFIER);
    for subview in superview.subviews() {
        let Ok(effect) = subview.downcast::<NSVisualEffectView>() else {
            continue;
        };
        // SAFETY: Every `NSView` conforms to `NSUserInterfaceItemIdentification`
        // (macOS 10.7+); `identifier` returns a nullable `NSString*`.
        let ident: Option<Retained<NSString>> = unsafe { msg_send![&*effect, identifier] };
        if ident.as_deref().is_some_and(|s| s.isEqualToString(&target)) {
            return Some(effect);
        }
    }
    None
}

/// Apply macOS window appearance, translucency, and a behind-window
/// `NSVisualEffectView` inside `NSThemeFrame` strictly below `contentView`.
///
/// Never replaces `contentView` (`winit 0.30` unconditionally casts it to
/// `WinitView`) and never adds the effect view as a child of `WinitView`
/// (which would occlude `CAMetalLayer`).
#[allow(unsafe_code)]
pub(crate) fn apply_window_chrome(
    window: &Window,
    appearance: SystemAppearance,
    reduce_transparency: bool,
) -> WindowChromeMetrics {
    let Some(mtm) = MainThreadMarker::new() else {
        greencam_core::gc_error!(
            LogChannel::Io,
            "window chrome not applied: called off the main thread"
        );
        return WindowChromeMetrics {
            titlebar_leading_inset_pts: TITLEBAR_LEADING_INSET_PTS,
            supports_vibrancy: false,
        };
    };

    window.set_transparent(!reduce_transparency);

    let Some(main_window) = appkit_window(window) else {
        greencam_core::gc_error!(
            LogChannel::Io,
            "window chrome not applied: no AppKit window handle"
        );
        return WindowChromeMetrics {
            titlebar_leading_inset_pts: TITLEBAR_LEADING_INSET_PTS,
            supports_vibrancy: false,
        };
    };

    let ns_appearance = ns_appearance_for(appearance);
    main_window.setAppearance(ns_appearance.as_deref());
    main_window.setOpaque(reduce_transparency);
    if !reduce_transparency {
        let clear = NSColor::clearColor();
        main_window.setBackgroundColor(Some(&clear));
    }

    let Some(content_view) = main_window.contentView() else {
        return WindowChromeMetrics {
            titlebar_leading_inset_pts: TITLEBAR_LEADING_INSET_PTS,
            supports_vibrancy: false,
        };
    };
    // SAFETY: `content_view` belongs to a live `NSWindow` on the main thread;
    // its superview (`NSThemeFrame`) lives as long as the window itself.
    let Some(superview) = (unsafe { content_view.superview() }) else {
        return WindowChromeMetrics {
            titlebar_leading_inset_pts: TITLEBAR_LEADING_INSET_PTS,
            supports_vibrancy: false,
        };
    };

    let existing = find_vibrancy_backdrop(&superview);
    if reduce_transparency {
        if let Some(view) = existing {
            view.setHidden(true);
            view.removeFromSuperview();
        }
        return WindowChromeMetrics {
            titlebar_leading_inset_pts: TITLEBAR_LEADING_INSET_PTS,
            supports_vibrancy: false,
        };
    }

    let effect_view = if let Some(view) = existing {
        view
    } else {
        let view = NSVisualEffectView::initWithFrame(mtm.alloc(), superview.bounds());
        let ident = NSString::from_str(VIBRANCY_IDENTIFIER);
        // SAFETY: Every `NSView` conforms to `NSUserInterfaceItemIdentification`
        // (macOS 10.7+); `setIdentifier:` copies `ident`.
        let _: () = unsafe { msg_send![&*view, setIdentifier: &*ident] };
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        // SAFETY: `superview` (`NSThemeFrame`), `view`, and `content_view` are
        // live AppKit views on the main thread. Inserting strictly `Below`
        // `content_view` never replaces `WinitView` or occludes `CAMetalLayer`.
        let _: () = unsafe {
            msg_send![
                &*superview,
                addSubview: &*view,
                positioned: NS_WINDOW_BELOW,
                relativeTo: &*content_view
            ]
        };
        view
    };

    effect_view.setFrame(superview.bounds());
    effect_view.setMaterial(NSVisualEffectMaterial::UnderWindowBackground);
    effect_view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    effect_view.setState(NSVisualEffectState::FollowsWindowActiveState);
    effect_view.setAppearance(ns_appearance.as_deref());
    effect_view.setHidden(false);

    WindowChromeMetrics {
        titlebar_leading_inset_pts: TITLEBAR_LEADING_INSET_PTS,
        supports_vibrancy: true,
    }
}

/// Query `NSApplication::sharedApplication(mtm).effectiveAppearance()`.
/// Returns [`SystemAppearance::Light`] off the main thread.
pub(crate) fn query_system_appearance() -> SystemAppearance {
    let Some(mtm) = MainThreadMarker::new() else {
        return SystemAppearance::Light;
    };
    let appearance = NSApplication::sharedApplication(mtm).effectiveAppearance();
    appearance_from_ns(&appearance)
}

/// Query `NSWorkspace` reduce-transparency and reduce-motion preferences.
/// Returns [`SystemAccessibility::default()`] off the main thread.
#[allow(unsafe_code)]
pub(crate) fn query_system_accessibility() -> SystemAccessibility {
    if MainThreadMarker::new().is_none() {
        return SystemAccessibility::default();
    }
    let workspace = NSWorkspace::sharedWorkspace();
    // SAFETY: `NSWorkspace` implements `NSWorkspaceAccessibilityDisplay` on
    // macOS 10.10+ (`accessibilityDisplayShouldReduceTransparency`) and
    // macOS 10.12+ (`accessibilityDisplayShouldReduceMotion`); both take no
    // arguments and return `BOOL`.
    let reduce_transparency: bool =
        unsafe { msg_send![&*workspace, accessibilityDisplayShouldReduceTransparency] };
    // SAFETY: Same as above (`NSWorkspaceAccessibilityDisplay`, macOS 10.12+).
    let reduce_motion: bool =
        unsafe { msg_send![&*workspace, accessibilityDisplayShouldReduceMotion] };
    SystemAccessibility {
        reduce_transparency,
        reduce_motion,
    }
}

/// Install the expanded Studio menu bar (`<app>`, `File`, `Edit`, `View`,
/// `Layer`, `Output`, `Window`, `Help`).
///
/// Keeps `Quit` (`sel!(performClose:)`) as the sole `performClose:` item in
/// submenu 0 so `bind_quit_target` binds safely to the main Studio window, and
/// keeps `Window -> Close` (`Cmd+W`, nil target) targeting the key window.
pub(crate) fn install_studio_menus(app_name: &str, on_cmd: StudioMenuCallback) {
    let Some(mtm) = MainThreadMarker::new() else {
        greencam_core::gc_error!(
            LogChannel::Io,
            "studio menus not installed: called off the main thread"
        );
        return;
    };

    let target = StudioMenuTarget::new(on_cmd);
    let menubar = NSMenu::new(mtm);

    // Submenu 0: Application menu (Quit remains the sole `performClose:` item).
    let app_menu = NSMenu::new(mtm);
    for spec in app_menu_spec(app_name) {
        app_menu.addItem(&menu_item(mtm, spec, app_name));
        if spec.action == MenuAction::About {
            app_menu.addItem(&NSMenuItem::separatorItem(mtm));
            app_menu.addItem(&command_menu_item(
                mtm,
                "Settings\u{2026}",
                ShellCommand::Settings,
                Some(','),
                None,
                &target,
            ));
        }
    }
    let app_menu_item = NSMenuItem::new(mtm);
    if !app_name.is_empty() {
        let title = NSString::from_str(app_name);
        app_menu.setTitle(&title);
        app_menu_item.setTitle(&title);
    }
    app_menu_item.setSubmenu(Some(&app_menu));
    menubar.addItem(&app_menu_item);

    // Submenu 1: File
    add_command_submenu(mtm, &menubar, "File", &file_menu_spec(), &target);

    // Submenu 2: Edit (nil target so AppKit routes through the responder chain).
    let edit_menu = NSMenu::new(mtm);
    edit_menu.addItem(&responder_menu_item(
        mtm,
        "Undo",
        sel!(undo:),
        Some('z'),
        None,
    ));
    edit_menu.addItem(&responder_menu_item(
        mtm,
        "Redo",
        sel!(redo:),
        Some('z'),
        Some(NSEventModifierFlags::Command | NSEventModifierFlags::Shift),
    ));
    edit_menu.addItem(&NSMenuItem::separatorItem(mtm));
    edit_menu.addItem(&responder_menu_item(
        mtm,
        "Cut",
        sel!(cut:),
        Some('x'),
        None,
    ));
    edit_menu.addItem(&responder_menu_item(
        mtm,
        "Copy",
        sel!(copy:),
        Some('c'),
        None,
    ));
    edit_menu.addItem(&responder_menu_item(
        mtm,
        "Paste",
        sel!(paste:),
        Some('v'),
        None,
    ));
    edit_menu.addItem(&responder_menu_item(
        mtm,
        "Select All",
        sel!(selectAll:),
        Some('a'),
        None,
    ));
    add_submenu(mtm, &menubar, "Edit", &edit_menu);

    // Submenu 3: View
    add_command_submenu(mtm, &menubar, "View", &view_menu_spec(), &target);

    // Submenu 4: Layer
    add_command_submenu(mtm, &menubar, "Layer", &layer_menu_spec(), &target);

    // Submenu 5: Output
    add_command_submenu(mtm, &menubar, "Output", &output_menu_spec(), &target);

    // Submenu 6: Window (`Close`, Cmd+W, nil target).
    let window_menu = NSMenu::new(mtm);
    for spec in window_menu_spec() {
        window_menu.addItem(&menu_item(mtm, spec, app_name));
    }
    add_submenu(mtm, &menubar, "Window", &window_menu);

    // Submenu 7: Help
    let help_title = if app_name.is_empty() {
        "Help".to_owned()
    } else {
        format!("{app_name} Help")
    };
    let help_menu = NSMenu::new(mtm);
    help_menu.addItem(&command_menu_item(
        mtm,
        &help_title,
        ShellCommand::OpenHelp,
        None,
        None,
        &target,
    ));
    add_submenu(mtm, &menubar, "Help", &help_menu);

    NSApplication::sharedApplication(mtm).setMainMenu(Some(&menubar));
    STUDIO_MENU_TARGET.with(|slot| {
        *slot.borrow_mut() = Some(target);
    });
}

fn add_submenu(mtm: MainThreadMarker, menubar: &NSMenu, title: &str, submenu: &NSMenu) {
    let ns_title = NSString::from_str(title);
    submenu.setTitle(&ns_title);
    let item = NSMenuItem::new(mtm);
    item.setTitle(&ns_title);
    item.setSubmenu(Some(submenu));
    menubar.addItem(&item);
}

fn add_command_submenu(
    mtm: MainThreadMarker,
    menubar: &NSMenu,
    title: &str,
    entries: &[StudioMenuEntry],
    target: &StudioMenuTarget,
) {
    let submenu = NSMenu::new(mtm);
    for entry in entries {
        match *entry {
            StudioMenuEntry::Separator => submenu.addItem(&NSMenuItem::separatorItem(mtm)),
            StudioMenuEntry::Command {
                title,
                cmd,
                key,
                modifiers,
            } => submenu.addItem(&command_menu_item(mtm, title, cmd, key, modifiers, target)),
        }
    }
    add_submenu(mtm, menubar, title, &submenu);
}

#[allow(unsafe_code)]
fn command_menu_item(
    mtm: MainThreadMarker,
    title: &str,
    cmd: ShellCommand,
    key: Option<char>,
    modifiers: Option<NSEventModifierFlags>,
    target: &StudioMenuTarget,
) -> Retained<NSMenuItem> {
    let ns_title = NSString::from_str(title);
    let ns_key = NSString::from_str(&key.map(String::from).unwrap_or_default());
    // SAFETY: `dispatchStudioCommand:` is defined on `StudioMenuTarget` and
    // `mtm` proves we are on the main thread.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &ns_title,
            Some(sel!(dispatchStudioCommand:)),
            &ns_key,
        )
    };
    if let Some(mask) = modifiers {
        item.setKeyEquivalentModifierMask(mask);
    }
    item.setTag(shell_command_tag(cmd));
    // SAFETY: `target` is retained in `STUDIO_MENU_TARGET` for as long as the
    // menu bar is installed on the main thread.
    unsafe { item.setTarget(Some(target)) };
    item
}

#[allow(unsafe_code)]
fn responder_menu_item(
    mtm: MainThreadMarker,
    title: &str,
    selector: Sel,
    key: Option<char>,
    modifiers: Option<NSEventModifierFlags>,
) -> Retained<NSMenuItem> {
    let ns_title = NSString::from_str(title);
    let ns_key = NSString::from_str(&key.map(String::from).unwrap_or_default());
    // SAFETY: `selector` comes from `sel!` on a standard AppKit responder
    // action name; `mtm` proves we are on the main thread.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &ns_title,
            Some(selector),
            &ns_key,
        )
    };
    if let Some(mask) = modifiers {
        item.setKeyEquivalentModifierMask(mask);
    }
    item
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
    fn install_studio_menus_off_main_thread_is_noop() {
        let handle = std::thread::spawn(|| {
            assert!(MainThreadMarker::new().is_none());
            crate::shell::install_studio_menus("GreenCam OSS", |_| {});
        });
        assert!(handle.join().is_ok());
    }

    #[test]
    fn system_queries_off_main_thread_return_defaults() {
        let handle = std::thread::spawn(|| {
            assert!(MainThreadMarker::new().is_none());
            assert_eq!(query_system_appearance(), SystemAppearance::Light);
            assert_eq!(query_system_accessibility(), SystemAccessibility::default());
        });
        assert!(handle.join().is_ok());
    }

    #[test]
    fn studio_command_tags_round_trip_and_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for (tag, cmd) in STUDIO_COMMAND_TAGS {
            assert!(tag > 0);
            assert!(seen.insert(tag), "duplicate tag {tag}");
            assert_eq!(shell_command_tag(cmd), tag);
            assert_eq!(shell_command_from_tag(tag), Some(cmd));
        }
        assert_eq!(shell_command_from_tag(0), None);
        assert_eq!(shell_command_from_tag(-1), None);
    }

    #[test]
    fn studio_menu_specs_cover_all_commands_and_keep_single_app_quit_close() {
        let mut commands = vec![ShellCommand::Settings, ShellCommand::OpenHelp];
        for entry in file_menu_spec()
            .into_iter()
            .chain(view_menu_spec())
            .chain(layer_menu_spec())
            .chain(output_menu_spec())
        {
            if let StudioMenuEntry::Command { cmd, .. } = entry {
                commands.push(cmd);
            }
        }
        let expected: std::collections::HashSet<_> =
            STUDIO_COMMAND_TAGS.iter().map(|&(_, cmd)| cmd).collect();
        let actual: std::collections::HashSet<_> = commands.into_iter().collect();
        assert_eq!(actual, expected);

        let perform_close_count = app_menu_spec("GreenCam OSS")
            .iter()
            .filter_map(appkit_action)
            .filter(|(sel, _, _)| *sel == sel!(performClose:))
            .count();
        assert_eq!(perform_close_count, 1);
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
