//! Linux system tray backend via freedesktop/KDE StatusNotifierItem + DBusMenu
//! (`ksni` over `zbus`, pure Rust, zero GTK3/AppIndicator C dependencies).

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use greencam_core::logging::LogChannel;
use greencam_core::HostPlatform;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{MenuItem, StandardItem};
use ksni::{Icon, ToolTip, Tray};

use crate::shell::{tray_menu_spec, TrayEvent, TrayIconData, TrayMenuEntry};

struct GreenCamTray {
    app_name: String,
    icon: Option<Icon>,
    camera_enabled: Arc<AtomicBool>,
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
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        (self.on_event)(TrayEvent::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let camera_enabled = self.camera_enabled.load(Ordering::Relaxed);
        tray_menu_spec()
            .iter()
            .map(|&entry| match entry {
                TrayMenuEntry::Separator => MenuItem::Separator,
                TrayMenuEntry::ShowApp | TrayMenuEntry::ToggleCamera | TrayMenuEntry::ExitApp => {
                    let event = entry.event().expect("non-separator tray entry has event");
                    StandardItem {
                        label: entry.label_with_state(
                            &self.app_name,
                            HostPlatform::Linux,
                            camera_enabled,
                        ),
                        activate: Box::new(move |this: &mut Self| {
                            (this.on_event)(event);
                        }),
                        ..Default::default()
                    }
                    .into()
                }
            })
            .collect()
    }
}

/// Active Linux StatusNotifierItem tray handle. Dropping it unregisters the
/// D-Bus service cleanly.
pub(crate) struct LinuxTray {
    handle: Option<Handle<GreenCamTray>>,
    camera_enabled: Arc<AtomicBool>,
}

impl LinuxTray {
    pub(crate) fn set_camera_enabled(&self, enabled: bool) {
        self.camera_enabled.store(enabled, Ordering::Relaxed);
        if let Some(handle) = self.handle.as_ref() {
            handle.update(|_| {});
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
    let camera_enabled = Arc::new(AtomicBool::new(true));
    let tray = GreenCamTray {
        app_name: app_name.to_owned(),
        icon: rgba_to_sni_icon(&icon),
        camera_enabled: Arc::clone(&camera_enabled),
        on_event,
    };
    // `assume_sni_available` is `false` by default in `ksni`, so desktops
    // without `org.kde.StatusNotifierWatcher` (e.g. headless CI or stock GNOME
    // without an AppIndicator extension) return `Err` here and the window falls
    // back to normal close instead of hiding into an unreachable process.
    match tray.spawn() {
        Ok(handle) => Some(LinuxTray {
            handle: Some(handle),
            camera_enabled,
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
    use super::*;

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
