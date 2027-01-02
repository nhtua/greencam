//! Linux system tray backend via freedesktop/KDE StatusNotifierItem + DBusMenu
//! (`ksni` over `zbus`, pure Rust, zero GTK3/AppIndicator C dependencies).

#![forbid(unsafe_code)]

use std::sync::Arc;

use greencam_core::logging::LogChannel;
use greencam_core::HostPlatform;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{MenuItem, RadioGroup, RadioItem, StandardItem, SubMenu};
use ksni::{Icon, ToolTip, Tray};

use crate::shell::{TrayEvent, TrayIconData, TrayMenuEntry, TrayQuickState};

const OUTPUT_START_LABEL: &str = "Start Output";
const OUTPUT_STOP_LABEL: &str = "Stop Output";
const QUICK_LOOK_SUBMENU_LABEL: &str = "Quick Look";

struct GreenCamTray {
    app_name: String,
    icon: Option<Icon>,
    quick_state: TrayQuickState,
    on_event: Arc<dyn Fn(TrayEvent) + Send + Sync>,
}

impl Tray for GreenCamTray {
    fn id(&self) -> String {
        "greencam".to_owned()
    }

    fn title(&self) -> String {
        self.app_name.clone()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icon.clone().into_iter().collect()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: self.app_name.clone(),
            description: self.quick_state.status_label.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        (self.on_event)(TrayEvent::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        build_menu(&self.app_name, &self.quick_state)
    }
}

fn build_menu(app_name: &str, state: &TrayQuickState) -> Vec<MenuItem<GreenCamTray>> {
    let mut items: Vec<MenuItem<GreenCamTray>> = Vec::with_capacity(8);

    if !state.status_label.is_empty() {
        items.push(
            StandardItem {
                label: state.status_label.clone(),
                enabled: false,
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
    }

    items.push(
        StandardItem {
            label: if state.output_active {
                OUTPUT_STOP_LABEL
            } else {
                OUTPUT_START_LABEL
            }
            .to_owned(),
            activate: Box::new(|this: &mut GreenCamTray| {
                (this.on_event)(TrayEvent::ToggleOutput);
            }),
            ..Default::default()
        }
        .into(),
    );

    items.push(
        StandardItem {
            label: TrayMenuEntry::ToggleCamera.label_with_state(
                app_name,
                HostPlatform::Linux,
                state.camera_enabled,
            ),
            activate: Box::new(|this: &mut GreenCamTray| {
                (this.on_event)(TrayEvent::ToggleCamera);
            }),
            ..Default::default()
        }
        .into(),
    );

    if !state.saved_looks.is_empty() {
        let selected = state
            .saved_looks
            .iter()
            .position(|name| name == &state.active_look)
            .unwrap_or(usize::MAX);
        let options = state
            .saved_looks
            .iter()
            .map(|name| RadioItem {
                label: name.clone(),
                ..Default::default()
            })
            .collect();
        let look_names = state.saved_looks.clone();
        items.push(MenuItem::Separator);
        items.push(
            SubMenu {
                label: QUICK_LOOK_SUBMENU_LABEL.to_owned(),
                submenu: vec![RadioGroup {
                    selected,
                    select: Box::new(move |this: &mut GreenCamTray, idx: usize| {
                        if let Some(name) = look_names.get(idx) {
                            (this.on_event)(TrayEvent::SelectLook(name.clone()));
                        }
                    }),
                    options,
                }
                .into()],
                ..Default::default()
            }
            .into(),
        );
    }

    items.push(MenuItem::Separator);

    items.push(
        StandardItem {
            label: TrayMenuEntry::ShowApp.label_with_state(
                app_name,
                HostPlatform::Linux,
                state.camera_enabled,
            ),
            activate: Box::new(|this: &mut GreenCamTray| {
                (this.on_event)(TrayEvent::Show);
            }),
            ..Default::default()
        }
        .into(),
    );

    items.push(
        StandardItem {
            label: TrayMenuEntry::ExitApp.label_with_state(
                app_name,
                HostPlatform::Linux,
                state.camera_enabled,
            ),
            activate: Box::new(|this: &mut GreenCamTray| {
                (this.on_event)(TrayEvent::Exit);
            }),
            ..Default::default()
        }
        .into(),
    );

    items
}

/// Active Linux StatusNotifierItem tray handle. Dropping it unregisters the
/// D-Bus service cleanly.
pub(crate) struct LinuxTray {
    handle: Option<Handle<GreenCamTray>>,
}

impl LinuxTray {
    pub(crate) fn set_camera_enabled(&self, enabled: bool) {
        if let Some(handle) = self.handle.as_ref() {
            handle.update(|tray| {
                tray.quick_state.camera_enabled = enabled;
            });
        }
    }

    pub(crate) fn update_state(&self, state: &TrayQuickState) {
        if let Some(handle) = self.handle.as_ref() {
            let next = state.clone();
            handle.update(|tray| {
                tray.quick_state = next;
            });
        }
    }
}

impl Drop for LinuxTray {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.shutdown().wait();
        }
    }
}

/// Convert straight RGBA8 pixels into the ARGB32 network-byte-order `Icon`
/// required by StatusNotifierItem. Returns `None` on empty or malformed input.
fn rgba_to_sni_icon(icon: &TrayIconData) -> Option<Icon> {
    let width = i32::try_from(icon.width).ok().filter(|&w| w > 0)?;
    let height = i32::try_from(icon.height).ok().filter(|&h| h > 0)?;
    let expected = (icon.width as usize)
        .checked_mul(icon.height as usize)?
        .checked_mul(4)?;
    if icon.rgba.len() != expected {
        return None;
    }
    let mut data = icon.rgba.clone();
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.rotate_right(1);
    }
    Some(Icon {
        width,
        height,
        data,
    })
}

pub(crate) fn install(
    app_name: &str,
    icon: TrayIconData,
    on_event: Arc<dyn Fn(TrayEvent) + Send + Sync>,
) -> Option<LinuxTray> {
    let tray = GreenCamTray {
        app_name: app_name.to_owned(),
        icon: rgba_to_sni_icon(&icon),
        quick_state: TrayQuickState {
            camera_enabled: true,
            ..Default::default()
        },
        on_event,
    };
    // `assume_sni_available` is `false` by default in `ksni`, so desktops
    // without `org.kde.StatusNotifierWatcher` (e.g. headless CI or stock GNOME
    // without an AppIndicator extension) return `Err` here and the window falls
    // back to normal close instead of hiding into an unreachable process.
    match tray.spawn() {
        Ok(handle) => Some(LinuxTray {
            handle: Some(handle),
        }),
        Err(err) => {
            greencam_core::gc_info!(
                LogChannel::Io,
                "system tray unavailable ({err}); window close will exit normally"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    fn test_tray(state: TrayQuickState) -> (GreenCamTray, Arc<Mutex<Vec<TrayEvent>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let tray = GreenCamTray {
            app_name: "GreenCam".to_owned(),
            icon: None,
            quick_state: state,
            on_event: Arc::new(move |ev| sink.lock().unwrap().push(ev)),
        };
        (tray, events)
    }

    #[test]
    fn build_menu_exposes_status_output_camera_looks_show_and_exit() {
        let state = TrayQuickState {
            status_label: "Live · 1080p".to_owned(),
            camera_enabled: true,
            output_active: true,
            active_look: "Studio".to_owned(),
            saved_looks: vec!["Default".to_owned(), "Studio".to_owned(), "Warm".to_owned()],
        };
        let (mut tray, events) = test_tray(state);
        let menu = tray.menu();

        // Status, Sep, Stop Output, Turn off camera, Sep, Quick Look, Sep, Show, Exit
        assert_eq!(menu.len(), 9);

        match &menu[0] {
            MenuItem::Standard(item) => {
                assert_eq!(item.label, "Live · 1080p");
                assert!(!item.enabled);
            }
            other => panic!("expected disabled status header, got {other:?}"),
        }
        assert!(matches!(menu[1], MenuItem::Separator));

        match &menu[2] {
            MenuItem::Standard(item) => {
                assert_eq!(item.label, "Stop Output");
                assert!(item.enabled);
                (item.activate)(&mut tray);
            }
            other => panic!("expected Stop Output item, got {other:?}"),
        }

        match &menu[3] {
            MenuItem::Standard(item) => {
                assert_eq!(item.label, "Turn off camera");
                (item.activate)(&mut tray);
            }
            other => panic!("expected camera toggle item, got {other:?}"),
        }

        assert!(matches!(menu[4], MenuItem::Separator));

        match &menu[5] {
            MenuItem::SubMenu(sub) => {
                assert_eq!(sub.label, "Quick Look");
                assert_eq!(sub.submenu.len(), 1);
                match &sub.submenu[0] {
                    MenuItem::RadioGroup(group) => {
                        assert_eq!(group.selected, 1);
                        let labels: Vec<&str> =
                            group.options.iter().map(|o| o.label.as_str()).collect();
                        assert_eq!(labels, vec!["Default", "Studio", "Warm"]);
                        (group.select)(&mut tray, 2);
                        // Out-of-bounds index is ignored cleanly.
                        (group.select)(&mut tray, 99);
                    }
                    other => panic!("expected RadioGroup, got {other:?}"),
                }
            }
            other => panic!("expected Quick Look submenu, got {other:?}"),
        }

        assert!(matches!(menu[6], MenuItem::Separator));

        match &menu[7] {
            MenuItem::Standard(item) => {
                assert_eq!(item.label, "Show GreenCam");
                (item.activate)(&mut tray);
            }
            other => panic!("expected Show item, got {other:?}"),
        }

        match &menu[8] {
            MenuItem::Standard(item) => {
                assert_eq!(item.label, "Exit");
                (item.activate)(&mut tray);
            }
            other => panic!("expected Exit item, got {other:?}"),
        }

        assert_eq!(
            *events.lock().unwrap(),
            vec![
                TrayEvent::ToggleOutput,
                TrayEvent::ToggleCamera,
                TrayEvent::SelectLook("Warm".to_owned()),
                TrayEvent::Show,
                TrayEvent::Exit,
            ]
        );
    }

    #[test]
    fn build_menu_handles_idle_no_looks_and_unknown_active_look() {
        let idle = TrayQuickState {
            status_label: String::new(),
            camera_enabled: false,
            output_active: false,
            active_look: String::new(),
            saved_looks: Vec::new(),
        };
        let (tray, _) = test_tray(idle);
        let menu = tray.menu();

        // Start Output, Turn on camera, Sep, Show, Exit
        assert_eq!(menu.len(), 5);
        match &menu[0] {
            MenuItem::Standard(item) => assert_eq!(item.label, "Start Output"),
            other => panic!("expected Start Output item, got {other:?}"),
        }
        match &menu[1] {
            MenuItem::Standard(item) => assert_eq!(item.label, "Turn on camera"),
            other => panic!("expected Turn on camera item, got {other:?}"),
        }
        assert!(matches!(menu[2], MenuItem::Separator));
        match &menu[3] {
            MenuItem::Standard(item) => assert_eq!(item.label, "Show GreenCam"),
            other => panic!("expected Show item, got {other:?}"),
        }
        match &menu[4] {
            MenuItem::Standard(item) => assert_eq!(item.label, "Exit"),
            other => panic!("expected Exit item, got {other:?}"),
        }

        let unmatched = TrayQuickState {
            status_label: "Idle".to_owned(),
            camera_enabled: true,
            output_active: false,
            active_look: "Unsaved".to_owned(),
            saved_looks: vec!["Default".to_owned()],
        };
        let (tray, _) = test_tray(unmatched);
        let menu = tray.menu();
        match &menu[5] {
            MenuItem::SubMenu(sub) => match &sub.submenu[0] {
                MenuItem::RadioGroup(group) => {
                    assert_eq!(group.selected, usize::MAX);
                }
                other => panic!("expected RadioGroup, got {other:?}"),
            },
            other => panic!("expected Quick Look submenu, got {other:?}"),
        }
    }

    #[test]
    fn rgba_to_sni_icon_swaps_to_argb_and_rejects_bad_dims() {
        let icon = TrayIconData {
            width: 2,
            height: 1,
            rgba: vec![10, 20, 30, 255, 1, 2, 3, 128],
            png_bytes: &[],
        };
        let sni = rgba_to_sni_icon(&icon).expect("valid 2x1 icon");
        assert_eq!(sni.width, 2);
        assert_eq!(sni.height, 1);
        assert_eq!(sni.data, vec![255, 10, 20, 30, 128, 1, 2, 3]);

        let bad_len = TrayIconData {
            width: 2,
            height: 2,
            rgba: vec![0; 4],
            png_bytes: &[],
        };
        assert!(rgba_to_sni_icon(&bad_len).is_none());

        let zero_dim = TrayIconData {
            width: 0,
            height: 1,
            rgba: Vec::new(),
            png_bytes: &[],
        };
        assert!(rgba_to_sni_icon(&zero_dim).is_none());
    }
}
