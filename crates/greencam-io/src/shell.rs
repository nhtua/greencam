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

/// System color scheme polarity reported by the host OS.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SystemAppearance {
    Light,
    Dark,
}

/// Host accessibility display preferences relevant to chrome and motion.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct SystemAccessibility {
    pub reduce_transparency: bool,
    pub reduce_motion: bool,
}

/// Host window-chrome layout metrics applied by [`apply_window_chrome`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowChromeMetrics {
    pub titlebar_leading_inset_pts: f32,
    pub supports_vibrancy: bool,
}

/// Native menu-bar command routed to `greencam-ui` (OS-blind).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ShellCommand {
    Settings,
    SaveLook,
    SaveLookAs,
    RevertLook,
    AddLayer,
    ToggleOutput,
    ToggleDiagnostics,
    ToggleGuides,
    FitWindow,
    OpenModelManager,
    OpenPluginManager,
    OpenHelp,
}

/// Live application snapshot used to refresh the OS tray menu.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TrayQuickState {
    pub status_label: String,
    pub camera_enabled: bool,
    pub output_active: bool,
    pub active_look: String,
    pub saved_looks: Vec<String>,
}

/// Configure platform-specific window attributes before `EventLoop::create_window`.
///
/// macOS configures transparent titlebar, full-size content view, and window
/// translucency; other platforms return `attrs` unchanged.
#[must_use]
pub fn configure_window_attributes(
    attrs: winit::window::WindowAttributes,
    reduce_transparency: bool,
) -> winit::window::WindowAttributes {
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    {
        let fallback = attrs.clone();
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::macos::shell::configure_window_attributes(attrs, reduce_transparency)
        })) {
            Ok(configured) => configured,
            Err(_) => {
                greencam_core::gc_error!(
                    greencam_core::logging::LogChannel::Io,
                    "configure_window_attributes panicked"
                );
                fallback
            }
        }
    }
    #[cfg(not(all(target_os = "macos", feature = "backend-macos")))]
    {
        let _ = reduce_transparency;
        attrs
    }
}

/// Apply host window-chrome styling (vibrancy, DWM dark/backdrop) to the main
/// Studio window and return its layout metrics. Never panics across the seam.
#[must_use]
pub fn apply_window_chrome(
    window: &winit::window::Window,
    appearance: SystemAppearance,
    reduce_transparency: bool,
) -> WindowChromeMetrics {
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    let metrics = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::macos::shell::apply_window_chrome(window, appearance, reduce_transparency)
    })) {
        Ok(metrics) => metrics,
        Err(_) => {
            greencam_core::gc_error!(
                greencam_core::logging::LogChannel::Io,
                "apply_window_chrome panicked"
            );
            WindowChromeMetrics::default()
        }
    };
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    let metrics = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::windows::shell::apply_window_chrome(window, appearance, reduce_transparency)
    })) {
        Ok(metrics) => metrics,
        Err(_) => {
            greencam_core::gc_error!(
                greencam_core::logging::LogChannel::Io,
                "apply_window_chrome panicked"
            );
            WindowChromeMetrics::default()
        }
    };
    #[cfg(not(any(
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows"),
    )))]
    let metrics = {
        let _ = (window, appearance, reduce_transparency);
        WindowChromeMetrics::default()
    };
    metrics
}

/// Query the host OS light/dark appearance polarity.
#[must_use]
pub fn query_system_appearance() -> SystemAppearance {
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    let appearance = std::panic::catch_unwind(crate::macos::shell::query_system_appearance)
        .unwrap_or_else(|_| {
            greencam_core::gc_error!(
                greencam_core::logging::LogChannel::Io,
                "query_system_appearance panicked"
            );
            SystemAppearance::Light
        });
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    let appearance = std::panic::catch_unwind(crate::windows::shell::query_system_appearance)
        .unwrap_or_else(|_| {
            greencam_core::gc_error!(
                greencam_core::logging::LogChannel::Io,
                "query_system_appearance panicked"
            );
            SystemAppearance::Light
        });
    #[cfg(all(target_os = "linux", feature = "backend-linux"))]
    let appearance = std::panic::catch_unwind(crate::linux::shell::query_system_appearance)
        .unwrap_or_else(|_| {
            greencam_core::gc_error!(
                greencam_core::logging::LogChannel::Io,
                "query_system_appearance panicked"
            );
            SystemAppearance::Light
        });
    #[cfg(not(any(
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows"),
        all(target_os = "linux", feature = "backend-linux"),
    )))]
    let appearance = SystemAppearance::Light;
    appearance
}

/// Query host OS accessibility display preferences (reduce transparency / motion).
#[must_use]
pub fn query_system_accessibility() -> SystemAccessibility {
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    let a11y = std::panic::catch_unwind(crate::macos::shell::query_system_accessibility)
        .unwrap_or_else(|_| {
            greencam_core::gc_error!(
                greencam_core::logging::LogChannel::Io,
                "query_system_accessibility panicked"
            );
            SystemAccessibility::default()
        });
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    let a11y = std::panic::catch_unwind(crate::windows::shell::query_system_accessibility)
        .unwrap_or_else(|_| {
            greencam_core::gc_error!(
                greencam_core::logging::LogChannel::Io,
                "query_system_accessibility panicked"
            );
            SystemAccessibility::default()
        });
    #[cfg(all(target_os = "linux", feature = "backend-linux"))]
    let a11y = std::panic::catch_unwind(crate::linux::shell::query_system_accessibility)
        .unwrap_or_else(|_| {
            greencam_core::gc_error!(
                greencam_core::logging::LogChannel::Io,
                "query_system_accessibility panicked"
            );
            SystemAccessibility::default()
        });
    #[cfg(not(any(
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows"),
        all(target_os = "linux", feature = "backend-linux"),
    )))]
    let a11y = SystemAccessibility::default();
    a11y
}

/// Install the expanded native Studio menu bar (File/Edit/View/Layer/Output/Window/Help).
///
/// macOS routes menu item activations to `on_cmd`; other platforms are no-ops.
/// Never panics across the seam.
pub fn install_studio_menus(app_name: &str, on_cmd: impl Fn(ShellCommand) + Send + Sync + 'static) {
    let cb: std::sync::Arc<dyn Fn(ShellCommand) + Send + Sync> = std::sync::Arc::new(on_cmd);
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::macos::shell::install_studio_menus(app_name, cb);
        }))
        .is_err()
        {
            greencam_core::gc_error!(
                greencam_core::logging::LogChannel::Io,
                "studio menus install panicked"
            );
        }
    }
    #[cfg(not(all(target_os = "macos", feature = "backend-macos")))]
    let _ = (app_name, cb);
}

/// User action triggered from the OS system tray / menu bar icon.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum TrayEvent {
    /// Restore and focus the main Studio window.
    Show,
    /// Toggle the active camera on or off (disconnect/pause for power saving).
    ToggleCamera,
    /// Start or stop virtual-camera output.
    ToggleOutput,
    /// Switch to the named saved Look.
    SelectLook(String),
    /// Exit the application completely (triggers the unsaved-Look check if dirty).
    Exit,
}

/// Platform-neutral icon payload passed to [`install_tray`].
///
/// Carries both decoded RGBA pixels (Linux StatusNotifierItem ARGB32 pixmap
/// and Windows Win32 `HICON`) and the encoded PNG bytes (macOS `NSImage`).
#[derive(Clone, Debug)]
pub struct TrayIconData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub png_bytes: &'static [u8],
}

/// One system-tray context-menu entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TrayMenuEntry {
    /// Restore the main Studio window ("Show <app>").
    ShowApp,
    /// Toggle the camera ("Turn off camera" / "Turn on camera").
    ToggleCamera,
    /// Visual separator.
    Separator,
    /// Exit the application completely ("Quit <app>" on macOS, "Exit" elsewhere).
    ExitApp,
}

impl TrayMenuEntry {
    /// Visible menu label for `app_name` and `platform` (assumes camera is on).
    #[must_use]
    pub fn label(self, app_name: &str, platform: greencam_core::HostPlatform) -> String {
        self.label_with_state(app_name, platform, true)
    }

    /// Visible menu label for `app_name`, `platform`, and camera enabled state.
    #[must_use]
    pub fn label_with_state(
        self,
        app_name: &str,
        platform: greencam_core::HostPlatform,
        camera_enabled: bool,
    ) -> String {
        match self {
            Self::ShowApp => format!("Show {app_name}"),
            Self::ToggleCamera => if camera_enabled {
                "Turn off camera"
            } else {
                "Turn on camera"
            }
            .to_owned(),
            Self::Separator => String::new(),
            Self::ExitApp => match platform {
                greencam_core::HostPlatform::MacOs => format!("Quit {app_name}"),
                _ => "Exit".to_owned(),
            },
        }
    }

    /// Event emitted when the user activates this entry (`None` for separators).
    #[must_use]
    pub const fn event(self) -> Option<TrayEvent> {
        match self {
            Self::ShowApp => Some(TrayEvent::Show),
            Self::ToggleCamera => Some(TrayEvent::ToggleCamera),
            Self::Separator => None,
            Self::ExitApp => Some(TrayEvent::Exit),
        }
    }
}

const TRAY_MENU: [TrayMenuEntry; 4] = [
    TrayMenuEntry::ShowApp,
    TrayMenuEntry::ToggleCamera,
    TrayMenuEntry::Separator,
    TrayMenuEntry::ExitApp,
];

/// Pure description of the system-tray context menu, top to bottom.
#[must_use]
pub fn tray_menu_spec() -> &'static [TrayMenuEntry] {
    &TRAY_MENU
}

/// Opaque RAII handle for an active OS system tray / menu bar icon.
///
/// Dropping this handle removes the tray icon and stops any background tray
/// event thread cleanly.
pub struct TrayHandle {
    #[cfg(all(target_os = "linux", feature = "backend-linux"))]
    inner: crate::linux::tray::LinuxTray,
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    inner: crate::macos::tray::MacOsTray,
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    inner: crate::windows::tray::WindowsTray,
    #[cfg(not(any(
        all(target_os = "linux", feature = "backend-linux"),
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows"),
    )))]
    _inner: (),
}

impl TrayHandle {
    /// Update the `"Turn on/off camera"` menu item label to match live state.
    pub fn set_camera_enabled(&self, enabled: bool) {
        #[cfg(any(
            all(target_os = "linux", feature = "backend-linux"),
            all(target_os = "macos", feature = "backend-macos"),
            all(target_os = "windows", feature = "backend-windows"),
        ))]
        self.inner.set_camera_enabled(enabled);
        #[cfg(not(any(
            all(target_os = "linux", feature = "backend-linux"),
            all(target_os = "macos", feature = "backend-macos"),
            all(target_os = "windows", feature = "backend-windows"),
        )))]
        let _ = enabled;
    }

    /// Refresh the tray menu snapshot (status header, output state, saved Looks).
    pub fn update_state(&self, state: &TrayQuickState) {
        #[cfg(any(
            all(target_os = "linux", feature = "backend-linux"),
            all(target_os = "macos", feature = "backend-macos"),
            all(target_os = "windows", feature = "backend-windows"),
        ))]
        self.inner.update_state(state);
        #[cfg(not(any(
            all(target_os = "linux", feature = "backend-linux"),
            all(target_os = "macos", feature = "backend-macos"),
            all(target_os = "windows", feature = "backend-windows"),
        )))]
        let _ = state;
    }
}

/// Install the OS system tray / menu bar icon.
///
/// Returns `None` when no tray host is available (for example headless CI or a
/// Linux desktop without a `StatusNotifierWatcher`) or if initialization fails.
/// Callers should only intercept window close-to-tray when this returns `Some`.
pub fn install_tray(
    app_name: &str,
    icon: TrayIconData,
    on_event: impl Fn(TrayEvent) + Send + Sync + 'static,
) -> Option<TrayHandle> {
    let cb: std::sync::Arc<dyn Fn(TrayEvent) + Send + Sync> = std::sync::Arc::new(on_event);
    #[cfg(all(target_os = "linux", feature = "backend-linux"))]
    {
        return match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::linux::tray::install(app_name, icon, cb)
        })) {
            Ok(Some(inner)) => Some(TrayHandle { inner }),
            Ok(None) => None,
            Err(_) => {
                greencam_core::gc_error!(
                    greencam_core::logging::LogChannel::Io,
                    "Linux tray install panicked"
                );
                None
            }
        };
    }
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    {
        return match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::macos::tray::install(app_name, icon, cb)
        })) {
            Ok(Some(inner)) => Some(TrayHandle { inner }),
            Ok(None) => None,
            Err(_) => {
                greencam_core::gc_error!(
                    greencam_core::logging::LogChannel::Io,
                    "macOS menu bar tray install panicked"
                );
                None
            }
        };
    }
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    {
        return match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::windows::tray::install(app_name, icon, cb)
        })) {
            Ok(Some(inner)) => Some(TrayHandle { inner }),
            Ok(None) => None,
            Err(_) => {
                greencam_core::gc_error!(
                    greencam_core::logging::LogChannel::Io,
                    "Windows tray install panicked"
                );
                None
            }
        };
    }
    #[cfg(not(any(
        all(target_os = "linux", feature = "backend-linux"),
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows"),
    )))]
    {
        let _ = (app_name, icon, cb);
        None
    }
}

/// Bring the application to the foreground after restoring from the tray.
///
/// On macOS this activates `NSApplication` so the restored window surfaces
/// above other apps; elsewhere it is a no-op (winit's `focus_window` handles it).
pub fn activate_app() {
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    {
        let _ = std::panic::catch_unwind(crate::macos::shell::activate_app);
    }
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
        let attrs = winit::window::Window::default_attributes();
        let _ = configure_window_attributes(attrs, false);
        install_app_menu("GreenCam");
        install_app_menu("");
        install_studio_menus("GreenCam", |_| {});
    }

    #[test]
    fn shell_redesign_types_and_queries_are_safe() {
        let _ = query_system_appearance();
        let _ = query_system_accessibility();
        let metrics = WindowChromeMetrics::default();
        assert_eq!(metrics.titlebar_leading_inset_pts, 0.0);
        assert!(!metrics.supports_vibrancy);

        let state = TrayQuickState {
            status_label: "Live".to_owned(),
            camera_enabled: true,
            output_active: true,
            active_look: "Studio".to_owned(),
            saved_looks: vec!["Studio".to_owned()],
        };
        assert_eq!(state.active_look, "Studio");
        assert_eq!(
            TrayEvent::SelectLook("Studio".to_owned()),
            TrayEvent::SelectLook("Studio".to_owned())
        );
        assert_eq!(TrayEvent::ToggleOutput, TrayEvent::ToggleOutput);
        let _ = ShellCommand::Settings;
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

    #[test]
    fn tray_menu_spec_has_show_toggle_separator_and_platform_exit_labels() {
        let spec = tray_menu_spec();
        assert_eq!(
            spec,
            [
                TrayMenuEntry::ShowApp,
                TrayMenuEntry::ToggleCamera,
                TrayMenuEntry::Separator,
                TrayMenuEntry::ExitApp,
            ]
        );
        assert_eq!(TrayMenuEntry::ShowApp.event(), Some(TrayEvent::Show));
        assert_eq!(
            TrayMenuEntry::ToggleCamera.event(),
            Some(TrayEvent::ToggleCamera)
        );
        assert_eq!(TrayMenuEntry::Separator.event(), None);
        assert_eq!(TrayMenuEntry::ExitApp.event(), Some(TrayEvent::Exit));
        assert_eq!(
            TrayMenuEntry::ShowApp.label("GreenCam", greencam_core::HostPlatform::Linux),
            "Show GreenCam"
        );
        assert_eq!(
            TrayMenuEntry::ToggleCamera.label_with_state(
                "GreenCam",
                greencam_core::HostPlatform::Linux,
                true
            ),
            "Turn off camera"
        );
        assert_eq!(
            TrayMenuEntry::ToggleCamera.label_with_state(
                "GreenCam",
                greencam_core::HostPlatform::Linux,
                false
            ),
            "Turn on camera"
        );
        assert_eq!(
            TrayMenuEntry::ExitApp.label("GreenCam", greencam_core::HostPlatform::Linux),
            "Exit"
        );
        assert_eq!(
            TrayMenuEntry::ExitApp.label("GreenCam", greencam_core::HostPlatform::Windows),
            "Exit"
        );
        assert_eq!(
            TrayMenuEntry::ExitApp.label("GreenCam", greencam_core::HostPlatform::MacOs),
            "Quit GreenCam"
        );
    }
}
