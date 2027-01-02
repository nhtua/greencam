//! Linux V4L2 capture backend and format negotiation.

#[cfg(feature = "backend-linux")]
pub mod cancel;
#[cfg(feature = "backend-linux")]
pub mod capture;
#[cfg(feature = "backend-linux")]
pub mod mjpg;
#[cfg(feature = "sink-pipewire")]
pub mod pipewire_output;
pub mod setup_helper;
#[cfg(all(feature = "backend-linux", feature = "desktop-shell"))]
pub(crate) mod shell;
#[cfg(all(feature = "backend-linux", feature = "desktop-shell"))]
pub(crate) mod tray;
#[cfg(feature = "backend-linux")]
pub mod v4l2_output;
#[cfg(feature = "backend-linux")]
pub mod v4l2_sys;

#[cfg(feature = "backend-linux")]
pub use cancel::{CancelHandle, WaitOutcome};
#[cfg(feature = "backend-linux")]
pub use capture::V4l2Capture;
#[cfg(feature = "backend-linux")]
pub use mjpg::{MjpgDecodeError, MjpgDecoder};
#[cfg(feature = "sink-pipewire")]
pub use pipewire_output::{PipeWireOutput, PIPEWIRE_DAEMON_REMEDIATION, PIPEWIRE_V4L2_HINT};
#[cfg(feature = "backend-linux")]
pub use v4l2_output::{read_max_buffers_sysfs, V4l2LoopbackOutput, V4L2LOOPBACK_REMEDIATION};

#[cfg(feature = "backend-linux")]
use std::borrow::Cow;
#[cfg(feature = "backend-linux")]
use std::fs;
#[cfg(feature = "backend-linux")]
use std::os::fd::AsFd;
#[cfg(feature = "backend-linux")]
use std::path::{Path, PathBuf};

use greencam_core::HostError;
#[cfg(feature = "backend-linux")]
use greencam_core::{DeniedBy, PermissionState};
#[cfg(feature = "backend-linux")]
use nix::errno::Errno;
#[cfg(feature = "backend-linux")]
use nix::fcntl::{open, OFlag};
#[cfg(feature = "backend-linux")]
use nix::sys::stat::Mode;
#[cfg(feature = "backend-linux")]
use nix::unistd::{access, AccessFlags};

use crate::LinuxCaptureDevice;

/// Discovered Linux V4L2 virtual-camera output device metadata (e.g. `v4l2loopback`).
#[cfg(feature = "backend-linux")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinuxOutputDevice {
    pub bus_info: String,
    pub card: String,
    pub driver: String,
    pub path: PathBuf,
}

/// Maps a Linux `errno` value into the frozen seam-facing `HostError` without leaking `std::io::Error`.
#[cfg(feature = "backend-linux")]
pub fn errno_to_host_error(errno: i32) -> HostError {
    match errno {
        libc::EACCES | libc::EPERM => HostError::PermissionDenied {
            denied_by: DeniedBy::Policy,
            remediation: Cow::Borrowed(
                "Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in.",
            ),
        },
        libc::EBUSY => HostError::DeviceBusy,
        libc::ENODEV | libc::ENXIO | libc::ENOENT | libc::EIO | libc::ESHUTDOWN => {
            HostError::DeviceLost
        }
        _ => HostError::DeviceLost,
    }
}

/// Checks whether a `v4l2_capability` represents a streaming video capture node,
/// honoring `V4L2_CAP_DEVICE_CAPS` so metadata sibling nodes are rejected.
#[cfg(feature = "backend-linux")]
pub fn is_video_capture_device(cap: &v4l2_sys::v4l2_capability) -> bool {
    let effective_caps = if (cap.capabilities & v4l2_sys::V4L2_CAP_DEVICE_CAPS) != 0 {
        cap.device_caps
    } else {
        cap.capabilities
    };
    let required = v4l2_sys::V4L2_CAP_VIDEO_CAPTURE | v4l2_sys::V4L2_CAP_STREAMING;
    (effective_caps & required) == required
}

/// Checks whether a `v4l2_capability` represents a streaming video output node,
/// honoring `V4L2_CAP_DEVICE_CAPS` so capture-only siblings are rejected.
#[cfg(feature = "backend-linux")]
pub fn is_video_output_device(cap: &v4l2_sys::v4l2_capability) -> bool {
    let effective_caps = if (cap.capabilities & v4l2_sys::V4L2_CAP_DEVICE_CAPS) != 0 {
        cap.device_caps
    } else {
        cap.capabilities
    };
    let required = v4l2_sys::V4L2_CAP_VIDEO_OUTPUT | v4l2_sys::V4L2_CAP_STREAMING;
    (effective_caps & required) == required
}

/// Returns a reference to the first device whose `bus_info` strictly matches `bus_info`.
pub fn find_device_by_bus_info<'a>(
    devices: &'a [LinuxCaptureDevice],
    bus_info: &str,
) -> Option<&'a LinuxCaptureDevice> {
    devices.iter().find(|dev| dev.bus_info == bus_info)
}

/// Selects a Linux capture device strictly by `bus_info` (or the first enumerated device if `None`).
pub fn select_device(
    devices: &[LinuxCaptureDevice],
    device_id: Option<&str>,
) -> Result<LinuxCaptureDevice, HostError> {
    match device_id {
        Some(bus_info) => find_device_by_bus_info(devices, bus_info)
            .cloned()
            .ok_or(HostError::DeviceLost),
        None => devices.first().cloned().ok_or(HostError::DeviceLost),
    }
}

/// Enumerates V4L2 video capture devices under `/dev/video*`, sorted lexicographically.
#[cfg(feature = "backend-linux")]
pub fn enumerate_devices() -> Vec<LinuxCaptureDevice> {
    let mut devices = Vec::new();
    for path in list_video_nodes(Path::new("/dev")) {
        if let Some(dev) = query_capture_device(&path) {
            devices.push(dev);
        }
    }
    devices
}

/// Enumerates V4L2 video output devices (e.g. `v4l2loopback`) under `/dev/video*`,
/// sorted lexicographically, opening each node `O_RDWR | O_NONBLOCK | O_CLOEXEC`.
#[cfg(feature = "backend-linux")]
pub fn enumerate_output_devices() -> Vec<LinuxOutputDevice> {
    output_devices_from(list_video_nodes(Path::new("/dev")), query_output_device)
}

/// Maps enumerated node paths through `probe`, keeping only nodes that yield a device.
/// The `probe` seam keeps enumeration logic unit-testable without real `/dev/video*` nodes.
#[cfg(feature = "backend-linux")]
fn output_devices_from<F>(paths: Vec<PathBuf>, probe: F) -> Vec<LinuxOutputDevice>
where
    F: Fn(&Path) -> Option<LinuxOutputDevice>,
{
    paths.iter().filter_map(|path| probe(path)).collect()
}

/// Probes `/dev/video*` `R_OK | W_OK` permissions before opening a capture stream.
#[cfg(feature = "backend-linux")]
pub fn probe_permission(device_id: Option<&str>) -> PermissionState {
    let nodes = list_video_nodes(Path::new("/dev"));
    if nodes.is_empty() {
        return PermissionState::Unknown;
    }

    let mut saw_denied = false;

    for path in nodes {
        match access(&path, AccessFlags::R_OK | AccessFlags::W_OK) {
            Ok(()) => match device_id {
                None => match open_for_query(&path) {
                    Ok(fd) => {
                        if let Ok(cap) = v4l2_sys::querycap(fd.as_fd()) {
                            if is_video_capture_device(&cap) {
                                return PermissionState::Granted;
                            }
                        }
                    }
                    Err(Errno::EBUSY) => return PermissionState::Granted,
                    Err(Errno::EACCES | Errno::EPERM) => saw_denied = true,
                    Err(_) => {}
                },
                Some(target_bus_info) => {
                    if let Ok(fd) = open_for_query(&path) {
                        if let Ok(cap) = v4l2_sys::querycap(fd.as_fd()) {
                            if is_video_capture_device(&cap)
                                && trimmed_cstr(&cap.bus_info) == target_bus_info
                            {
                                return PermissionState::Granted;
                            }
                        }
                    }
                }
            },
            Err(Errno::EACCES | Errno::EPERM) => {
                saw_denied = true;
            }
            Err(_) => {}
        }
    }

    if saw_denied {
        PermissionState::Denied(DeniedBy::Policy)
    } else {
        PermissionState::Unknown
    }
}

#[cfg(feature = "backend-linux")]
fn list_video_nodes(dev_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dev_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix("video"))
                .is_some_and(|suffix| {
                    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
                })
        })
        .collect();
    paths.sort();
    paths
}

#[cfg(feature = "backend-linux")]
fn open_for_query(path: &Path) -> Result<std::os::fd::OwnedFd, Errno> {
    open(
        path,
        OFlag::O_RDONLY | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
}

#[cfg(feature = "backend-linux")]
fn query_capture_device(path: &Path) -> Option<LinuxCaptureDevice> {
    let fd = open_for_query(path).ok()?;
    let cap = v4l2_sys::querycap(fd.as_fd()).ok()?;
    if !is_video_capture_device(&cap) {
        return None;
    }
    Some(LinuxCaptureDevice {
        bus_info: trimmed_cstr(&cap.bus_info),
        card: trimmed_cstr(&cap.card),
        driver: trimmed_cstr(&cap.driver),
        path: path.to_path_buf(),
    })
}

#[cfg(feature = "backend-linux")]
fn open_for_output(path: &Path) -> Result<std::os::fd::OwnedFd, Errno> {
    open(
        path,
        OFlag::O_RDWR | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
}

#[cfg(feature = "backend-linux")]
fn query_output_device(path: &Path) -> Option<LinuxOutputDevice> {
    let fd = open_for_output(path).ok()?;
    let cap = v4l2_sys::querycap(fd.as_fd()).ok()?;
    if !is_video_output_device(&cap) {
        return None;
    }
    Some(LinuxOutputDevice {
        bus_info: trimmed_cstr(&cap.bus_info),
        card: trimmed_cstr(&cap.card),
        driver: trimmed_cstr(&cap.driver),
        path: path.to_path_buf(),
    })
}

#[cfg(feature = "backend-linux")]
fn trimmed_cstr(bytes: &[u8]) -> String {
    let nul_pos = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..nul_pos]).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn sample_devices() -> Vec<LinuxCaptureDevice> {
        vec![
            LinuxCaptureDevice {
                bus_info: "usb-0000:00:14.0-1".to_owned(),
                card: "Integrated Camera".to_owned(),
                driver: "uvcvideo".to_owned(),
                path: PathBuf::from("/dev/video0"),
            },
            LinuxCaptureDevice {
                bus_info: "usb-0000:00:14.0-2".to_owned(),
                card: "Logitech Brio".to_owned(),
                driver: "uvcvideo".to_owned(),
                path: PathBuf::from("/dev/video2"),
            },
        ]
    }

    #[test]
    fn select_device_matches_strictly_on_bus_info() {
        let devices = sample_devices();

        let matched = select_device(&devices, Some("usb-0000:00:14.0-2")).unwrap();
        assert_eq!(matched.path, PathBuf::from("/dev/video2"));
        assert_eq!(
            find_device_by_bus_info(&devices, "usb-0000:00:14.0-1").map(|d| d.card.as_str()),
            Some("Integrated Camera")
        );

        // Card name or /dev/video* path must NOT match when bus_info is required.
        assert_eq!(
            select_device(&devices, Some("/dev/video0")).unwrap_err(),
            HostError::DeviceLost
        );
        assert_eq!(
            select_device(&devices, Some("Logitech Brio")).unwrap_err(),
            HostError::DeviceLost
        );

        // `None` picks the first enumerated device, or `DeviceLost` when empty.
        assert_eq!(
            select_device(&devices, None).unwrap().path,
            PathBuf::from("/dev/video0")
        );
        assert_eq!(select_device(&[], None).unwrap_err(), HostError::DeviceLost);
    }

    #[cfg(feature = "backend-linux")]
    #[test]
    fn device_caps_filters_out_meta_capture_sibling() {
        use v4l2_sys::{
            v4l2_capability, V4L2_CAP_DEVICE_CAPS, V4L2_CAP_META_CAPTURE, V4L2_CAP_STREAMING,
            V4L2_CAP_VIDEO_CAPTURE,
        };

        // Typical UVC /dev/video0: VIDEO_CAPTURE | STREAMING in device_caps.
        let video_cap = v4l2_capability {
            capabilities: V4L2_CAP_VIDEO_CAPTURE
                | V4L2_CAP_META_CAPTURE
                | V4L2_CAP_STREAMING
                | V4L2_CAP_DEVICE_CAPS,
            device_caps: V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING,
            ..Default::default()
        };
        assert!(is_video_capture_device(&video_cap));

        // Typical UVC /dev/video1 sibling: capabilities still advertises VIDEO_CAPTURE,
        // but device_caps only has META_CAPTURE | STREAMING.
        let meta_cap = v4l2_capability {
            capabilities: V4L2_CAP_VIDEO_CAPTURE
                | V4L2_CAP_META_CAPTURE
                | V4L2_CAP_STREAMING
                | V4L2_CAP_DEVICE_CAPS,
            device_caps: V4L2_CAP_META_CAPTURE | V4L2_CAP_STREAMING,
            ..Default::default()
        };
        assert!(!is_video_capture_device(&meta_cap));

        // Legacy driver without V4L2_CAP_DEVICE_CAPS falls back to `capabilities`.
        let legacy_cap = v4l2_capability {
            capabilities: V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING,
            device_caps: 0,
            ..Default::default()
        };
        assert!(is_video_capture_device(&legacy_cap));

        // Missing STREAMING is rejected.
        let no_streaming = v4l2_capability {
            capabilities: V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_DEVICE_CAPS,
            device_caps: V4L2_CAP_VIDEO_CAPTURE,
            ..Default::default()
        };
        assert!(!is_video_capture_device(&no_streaming));
    }

    #[cfg(feature = "backend-linux")]
    #[test]
    fn device_caps_filters_out_non_output_siblings() {
        use v4l2_sys::{
            v4l2_capability, V4L2_CAP_DEVICE_CAPS, V4L2_CAP_META_CAPTURE, V4L2_CAP_STREAMING,
            V4L2_CAP_VIDEO_CAPTURE, V4L2_CAP_VIDEO_OUTPUT,
        };

        // Typical v4l2loopback node with exclusive_caps=1: OUTPUT | STREAMING in device_caps.
        let loopback_cap = v4l2_capability {
            capabilities: V4L2_CAP_VIDEO_OUTPUT | V4L2_CAP_STREAMING | V4L2_CAP_DEVICE_CAPS,
            device_caps: V4L2_CAP_VIDEO_OUTPUT | V4L2_CAP_STREAMING,
            ..Default::default()
        };
        assert!(is_video_output_device(&loopback_cap));

        // Typical UVC node: capabilities still advertises VIDEO_OUTPUT via sibling caps,
        // but device_caps only has VIDEO_CAPTURE | STREAMING.
        let capture_sibling = v4l2_capability {
            capabilities: V4L2_CAP_VIDEO_CAPTURE
                | V4L2_CAP_VIDEO_OUTPUT
                | V4L2_CAP_META_CAPTURE
                | V4L2_CAP_STREAMING
                | V4L2_CAP_DEVICE_CAPS,
            device_caps: V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING,
            ..Default::default()
        };
        assert!(!is_video_output_device(&capture_sibling));

        // Legacy driver without V4L2_CAP_DEVICE_CAPS falls back to `capabilities`.
        let legacy_cap = v4l2_capability {
            capabilities: V4L2_CAP_VIDEO_OUTPUT | V4L2_CAP_STREAMING,
            device_caps: 0,
            ..Default::default()
        };
        assert!(is_video_output_device(&legacy_cap));

        // Missing STREAMING is rejected.
        let no_streaming = v4l2_capability {
            capabilities: V4L2_CAP_VIDEO_OUTPUT | V4L2_CAP_DEVICE_CAPS,
            device_caps: V4L2_CAP_VIDEO_OUTPUT,
            ..Default::default()
        };
        assert!(!is_video_output_device(&no_streaming));
    }

    #[cfg(feature = "backend-linux")]
    #[test]
    fn enumerate_output_devices_keeps_only_probed_output_nodes() {
        let paths = vec![
            PathBuf::from("/dev/video0"),
            PathBuf::from("/dev/video10"),
            PathBuf::from("/dev/video11"),
        ];
        let loopback = LinuxOutputDevice {
            bus_info: "v4l2_loopback-0".to_owned(),
            card: "v4l2loopback".to_owned(),
            driver: "v4l2loopback".to_owned(),
            path: PathBuf::from("/dev/video10"),
        };
        // Mock probe: only /dev/video10 is a video output node.
        let devices = output_devices_from(paths, |path| {
            if path == Path::new("/dev/video10") {
                Some(loopback.clone())
            } else {
                None
            }
        });
        assert_eq!(devices, vec![loopback]);
    }

    #[cfg(feature = "backend-linux")]
    #[test]
    fn errno_to_host_error_maps_all_required_errnos() {
        assert_eq!(
            errno_to_host_error(libc::EACCES),
            HostError::PermissionDenied {
                denied_by: DeniedBy::Policy,
                remediation: Cow::Borrowed(
                    "Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in.",
                ),
            }
        );
        assert_eq!(
            errno_to_host_error(libc::EPERM),
            HostError::PermissionDenied {
                denied_by: DeniedBy::Policy,
                remediation: Cow::Borrowed(
                    "Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in.",
                ),
            }
        );
        assert_eq!(errno_to_host_error(libc::EBUSY), HostError::DeviceBusy);
        assert_eq!(errno_to_host_error(libc::ENODEV), HostError::DeviceLost);
        assert_eq!(errno_to_host_error(libc::ENXIO), HostError::DeviceLost);
        assert_eq!(errno_to_host_error(libc::ENOENT), HostError::DeviceLost);
        assert_eq!(errno_to_host_error(libc::EIO), HostError::DeviceLost);
        assert_eq!(errno_to_host_error(libc::ESHUTDOWN), HostError::DeviceLost);
        assert_eq!(errno_to_host_error(libc::EINVAL), HostError::DeviceLost);
    }
}
