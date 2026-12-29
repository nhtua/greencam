//! Desktop-shell facade (M8 spec §6, decision D6; feature `desktop-shell`).
//!
//! Window-shell hooks `winit` does not abstract. Signatures use only
//! cross-platform `winit` types — never AppKit/Win32 types, never
//! egui/wgpu/UI state — so `greencam-ui` calls them with no `cfg`. On macOS
//! the bodies dispatch to `macos::shell`; elsewhere they are no-ops.
//!
//! The app menu is described once, purely, by [`app_menu_spec`]; the macOS
//! backend turns it into `NSMenu`/`NSMenuItem`s. Quit maps to
//! [`MenuAction::CloseMainWindow`], never to `terminate:`, so Cmd+Q reaches
//! `WindowEvent::CloseRequested` and the unsaved-Look modal (spec §6.3).
//! [`bind_quit_target`] binds that action to the main Studio window after it
//! exists, so a focused popup cannot accidentally become the Quit target.

/// Menu item label. Text is built by [`MenuTitle::text`] when the menu is
/// installed (once, outside the frame loop), so the static spec carries no
/// app name.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MenuTitle {
    /// "About <app>".
    AboutApp,
    /// "Hide <app>".
    HideApp,
    /// "Hide Others".
    HideOthers,
    /// "Show All".
    ShowAll,
    /// "Quit <app>".
    QuitApp,
    /// "Close" in the Window menu.
    CloseWindow,
    /// Separator line; empty text.
    Separator,
}

impl MenuTitle {
    /// Visible label for `app_name` (English, matching the macOS system menus).
    #[must_use]
    pub fn text(self, app_name: &str) -> String {
        match self {
            Self::AboutApp => format!("About {app_name}"),
            Self::HideApp => format!("Hide {app_name}"),
            Self::HideOthers => "Hide Others".to_owned(),
            Self::ShowAll => "Show All".to_owned(),
            Self::QuitApp => format!("Quit {app_name}"),
            Self::CloseWindow => "Close".to_owned(),
            Self::Separator => String::new(),
        }
    }
}

/// What a menu item does. There is deliberately no terminate action.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MenuAction {
    /// Standard About panel.
    About,
    /// Hide this app.
    Hide,
    /// Hide other apps.
    HideOthers,
    /// Unhide all apps.
    ShowAll,
    /// Separator line; no action.
    Separator,
    /// Close the main window (`performClose:` on macOS), which `winit`
    /// reports as `WindowEvent::CloseRequested`.
    CloseMainWindow,
    /// Close the key window through the Window menu. With no explicit target,
    /// AppKit sends `performClose:` to whichever window is key; winit routes
    /// the resulting event by its `WindowId`.
    CloseWindow,
}

/// One app-menu item. `key` is the Cmd-shortcut character, lowercase.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct MenuItemSpec {
    pub title: MenuTitle,
    pub action: MenuAction,
    pub key: Option<char>,
}

const fn item(title: MenuTitle, action: MenuAction, key: Option<char>) -> MenuItemSpec {
    MenuItemSpec { title, action, key }
}

const SEPARATOR: MenuItemSpec = item(MenuTitle::Separator, MenuAction::Separator, None);

const APP_MENU: [MenuItemSpec; 7] = [
    item(MenuTitle::AboutApp, MenuAction::About, None),
    SEPARATOR,
    item(MenuTitle::HideApp, MenuAction::Hide, Some('h')),
    item(MenuTitle::HideOthers, MenuAction::HideOthers, None),
    item(MenuTitle::ShowAll, MenuAction::ShowAll, None),
    SEPARATOR,
    item(MenuTitle::QuitApp, MenuAction::CloseMainWindow, Some('q')),
];

const WINDOW_MENU: [MenuItemSpec; 1] = [item(
    MenuTitle::CloseWindow,
    MenuAction::CloseWindow,
    Some('w'),
)];

/// Pure description of the app menu, top to bottom; the same on every OS.
/// `app_name` is applied by [`MenuTitle::text`] at install time.
/// `key` is the Cmd-shortcut character only: the macOS backend adds Option to
/// Hide Others (Cmd+Opt+H, the AppKit standard), which this spec leaves `None`.
#[must_use]
pub fn app_menu_spec(app_name: &str) -> &'static [MenuItemSpec] {
    let _ = app_name;
    &APP_MENU
}

/// The macOS Window menu. Close deliberately has no explicit target: AppKit
/// performs it on the key window, and winit delivers `CloseRequested` for that
/// window's ID. Other platforms do not install this menu.
#[must_use]
pub fn window_menu_spec() -> &'static [MenuItemSpec] {
    &WINDOW_MENU
}

/// Call before `EventLoopBuilder::build`. macOS: disables `winit`'s default
/// menu (its Quit calls `terminate:`). Elsewhere: no-op.
pub fn configure_event_loop<T: 'static>(builder: &mut winit::event_loop::EventLoopBuilder<T>) {
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    crate::macos::shell::configure_event_loop(builder);
    #[cfg(not(all(target_os = "macos", feature = "backend-macos")))]
    let _ = builder;
}

/// Call after the main window exists (in `resumed`). macOS: installs the
/// GreenCam app menu from [`app_menu_spec`]. Elsewhere: no-op. Never panics
/// across the seam.
pub fn install_app_menu(app_name: &str) {
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    {
        if std::panic::catch_unwind(|| crate::macos::shell::install_app_menu(app_name)).is_err() {
            greencam_core::gc_error!(
                greencam_core::logging::LogChannel::Io,
                "app menu install panicked"
            );
        }
    }
    #[cfg(not(all(target_os = "macos", feature = "backend-macos")))]
    let _ = app_name;
}

/// Bind the app menu's Quit item to `window` after the main Studio window
/// exists. This prevents a focused preview popup from becoming the Cmd+Q
/// target. The facade is a no-op on every other platform.
pub fn bind_quit_target(window: &winit::window::Window) {
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::macos::shell::bind_quit_target(window);
        }))
        .is_err()
        {
            greencam_core::gc_error!(
                greencam_core::logging::LogChannel::Io,
                "app menu Quit target binding panicked"
            );
        }
    }
    #[cfg(not(all(target_os = "macos", feature = "backend-macos")))]
    let _ = window;
}

/// Displays a fatal startup error before the main window exists. On Windows
/// this opens a Win32 error dialog (spec §7.3, Task 13); elsewhere it writes
/// to stderr.
pub fn show_fatal_error(title: &str, message: &str) {
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    crate::windows::shell::show_fatal_error(title, message);
    #[cfg(not(all(target_os = "windows", feature = "backend-windows")))]
    eprintln!("{title}: {message}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_menu_spec_has_safe_quit() {
        let spec = app_menu_spec("GreenCam");
        let quit: Vec<_> = spec.iter().filter(|i| i.key == Some('q')).collect();
        assert_eq!(quit.len(), 1, "exactly one Cmd+Q item");
        assert_eq!(quit[0].title, MenuTitle::QuitApp);
        assert_eq!(quit[0].action, MenuAction::CloseMainWindow);
        assert_eq!(quit[0].title.text("GreenCam"), "Quit GreenCam");
        // The enum has no terminate action; the Quit title maps only to close.
        assert!(spec
            .iter()
            .filter(|i| i.title == MenuTitle::QuitApp)
            .all(|i| i.action == MenuAction::CloseMainWindow));
    }

    /// Off macOS both facade calls return without touching the builder or
    /// any window system (the builder is never built; no display needed).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn shell_facade_is_noop_off_macos() {
        let mut builder = winit::event_loop::EventLoop::<()>::with_user_event();
        configure_event_loop(&mut builder);
        install_app_menu("GreenCam");
        install_app_menu("");
    }

    #[test]
    fn window_menu_spec_has_explicit_cmd_w_close() {
        let spec = window_menu_spec();
        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0].title, MenuTitle::CloseWindow);
        assert_eq!(spec[0].action, MenuAction::CloseWindow);
        assert_eq!(spec[0].key, Some('w'));
        assert_eq!(spec[0].title.text("GreenCam"), "Close");
    }

    #[test]
    fn app_menu_spec_lists_standard_items_in_order() {
        let spec = app_menu_spec("GreenCam");
        let order: Vec<_> = spec.iter().map(|i| (i.title, i.action, i.key)).collect();
        assert_eq!(
            order,
            [
                (MenuTitle::AboutApp, MenuAction::About, None),
                (MenuTitle::Separator, MenuAction::Separator, None),
                (MenuTitle::HideApp, MenuAction::Hide, Some('h')),
                (MenuTitle::HideOthers, MenuAction::HideOthers, None),
                (MenuTitle::ShowAll, MenuAction::ShowAll, None),
                (MenuTitle::Separator, MenuAction::Separator, None),
                (MenuTitle::QuitApp, MenuAction::CloseMainWindow, Some('q')),
            ]
        );
        assert_eq!(MenuTitle::AboutApp.text("GreenCam"), "About GreenCam");
        assert_eq!(MenuTitle::HideApp.text("GreenCam"), "Hide GreenCam");
        assert_eq!(MenuTitle::Separator.text("GreenCam"), "");
    }
}
