//! OS-blind host facade for the M5 desktop UI (spec §6.1B, plan Task 2).
//!
//! `greencam-ui` talks to the host exclusively through this module: it never
//! sees a `target_os` cfg, a wgpu/egui/winit type, or an OS device handle.
//! Every `#[cfg(target_os)]` split in the crate lives behind these functions
//! (`cfg_scan_only_greencam_io` in `greencam-core` enforces that boundary).
//!
//! Key contracts (spec §6.1B):
//! * [`enumerate_capture_devices`] filters out `v4l2 loopback` nodes and
//!   GreenCam's own virtual-camera output nodes so a capture stream can never
//!   feed back into itself (self-capture feedback-loop prevention).
//! * [`enumerate_output_sinks`] always lists `"preview"` (`SinkKind::Preview`,
//!   `SinkState::Ready`) at index 0, followed by detected or install-needed
//!   platform sinks (`"v4l2loopback"`, optional `"pipewire"`).
//! * The `"mock"` capture device opens on **all** operating systems.
//! * [`vcam_setup_helper_available`] is `false` in M5.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use greencam_core::{
    Capture, CaptureReq, FrameLayout, HostError, HostPlatform, Output, PermissionState, SinkKind,
    SinkState,
};

use crate::LinuxCaptureDevice;

/// Stable `device_id` selecting the built-in mock capture backend (opens on
/// every OS, no permission step).
pub const MOCK_DEVICE_ID: &str = "mock";
/// Sink id of the in-process preview sink (always index 0 of
/// [`enumerate_output_sinks`]).
pub const PREVIEW_SINK_ID: &str = "preview";
/// Sink id of the Linux `v4l2loopback` virtual-camera sink.
pub const V4L2LOOPBACK_SINK_ID: &str = "v4l2loopback";
/// Sink id of the optional Linux PipeWire virtual-camera sink.
pub const PIPEWIRE_SINK_ID: &str = "pipewire";

/// Kernel driver name reported by `v4l2loopback` capture-exposed nodes.
const V4L2LOOPBACK_DRIVER: &str = "v4l2 loopback";

/// OS-blind metadata for one selectable capture device (spec §6.1B).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct CaptureDeviceInfo {
    /// Stable hardware identifier accepted by [`open_capture`] (`bus_info` on
    /// Linux, [`MOCK_DEVICE_ID`] for the built-in mock). Never an integer
    /// index (AM-33).
    pub device_id: String,
    /// Human-readable device name for the UI (camera card name, falling back
    /// to `device_id` when the kernel reports none).
    pub label: String,
    /// `true` when `device_id` selects [`MOCK_DEVICE_ID`] (available on every
    /// OS regardless of hardware).
    pub is_mock: bool,
}

/// OS-blind metadata for one selectable output sink (spec §6.1B).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputSinkDescriptor {
    /// Sink id accepted by [`create_output_sink`] (one of [`PREVIEW_SINK_ID`],
    /// [`V4L2LOOPBACK_SINK_ID`], [`PIPEWIRE_SINK_ID`]).
    pub sink_id: &'static str,
    /// Frozen sink kind (`greencam_core::SinkKind`).
    pub kind: SinkKind,
    /// Availability state for the UI: [`SinkState::Ready`] when usable now,
    /// [`SinkState::NeedsSystemInstall`] with remediation copy when a system
    /// package must be installed first.
    pub state: SinkState,
}

/// Returns the OS this process runs on so downstream crates select
/// OS-specific remediation copy without carrying any `target_os` cfg
/// (`9.7-4`).
pub fn current_platform() -> HostPlatform {
    #[cfg(target_os = "linux")]
    {
        HostPlatform::Linux
    }
    #[cfg(target_os = "macos")]
    {
        HostPlatform::MacOs
    }
    #[cfg(target_os = "windows")]
    {
        HostPlatform::Windows
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        HostPlatform::Unknown
    }
}

/// Lists selectable capture devices, mock first.
///
/// On Linux (with the `backend-linux` feature) this enumerates V4L2 video
/// capture nodes **and applies the self-capture loopback filter**: nodes whose
/// driver is `v4l2 loopback`, or whose path matches one of GreenCam's own
/// virtual-camera output nodes, are excluded so a capture stream can never
/// feed the virtual camera back into itself (spec §6.1B).
pub fn enumerate_capture_devices() -> Vec<CaptureDeviceInfo> {
    let mut devices = vec![mock_capture_device_info()];
    #[cfg(all(target_os = "linux", feature = "backend-linux"))]
    devices.extend(enumerate_linux_capture_devices());
    devices
}

fn mock_capture_device_info() -> CaptureDeviceInfo {
    CaptureDeviceInfo {
        device_id: MOCK_DEVICE_ID.to_owned(),
        label: "GreenCam Mock Camera".to_owned(),
        is_mock: true,
    }
}

/// Self-capture loopback filter predicate (spec §6.1B): a node is excluded
/// when its V4L2 driver is `v4l2 loopback` **or** its path is one of
/// GreenCam's own virtual-camera output nodes.
fn is_self_capture_node(driver: &str, path: &Path, own_output_nodes: &[PathBuf]) -> bool {
    driver.eq_ignore_ascii_case(V4L2LOOPBACK_DRIVER)
        || own_output_nodes
            .iter()
            .any(|own_node| own_node.as_path() == path)
}

/// Maps enumerated V4L2 capture devices through the loopback filter into the
/// OS-blind [`CaptureDeviceInfo`] view (pure: unit-testable without `/dev`).
fn capture_device_infos(
    devices: &[LinuxCaptureDevice],
    own_output_nodes: &[PathBuf],
) -> Vec<CaptureDeviceInfo> {
    devices
        .iter()
        .filter(|device| !is_self_capture_node(&device.driver, &device.path, own_output_nodes))
        .map(|device| CaptureDeviceInfo {
            device_id: device.bus_info.clone(),
            label: if device.card.is_empty() {
                device.bus_info.clone()
            } else {
                device.card.clone()
            },
            is_mock: false,
        })
        .collect()
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn enumerate_linux_capture_devices() -> Vec<CaptureDeviceInfo> {
    let own_output_nodes: Vec<PathBuf> = crate::linux::enumerate_output_devices()
        .into_iter()
        .map(|device| device.path)
        .collect();
    capture_device_infos(&crate::linux::enumerate_devices(), &own_output_nodes)
}

/// Lists selectable output sinks. `"preview"` (`SinkKind::Preview`,
/// `SinkState::Ready`) is **always** index 0; platform sinks follow in
/// [`V4L2LOOPBACK_SINK_ID`] → [`PIPEWIRE_SINK_ID`] order, each `Ready` when
/// live or `NeedsSystemInstall(V4L2LOOPBACK_REMEDIATION)` when the system
/// package is missing (spec §6.1B, plan Task 2).
pub fn enumerate_output_sinks() -> Vec<OutputSinkDescriptor> {
    #[cfg(all(target_os = "linux", feature = "backend-linux"))]
    let v4l2loopback_state = Some(if crate::linux::enumerate_output_devices().is_empty() {
        SinkState::NeedsSystemInstall {
            remediation: Cow::Borrowed(crate::V4L2LOOPBACK_REMEDIATION),
        }
    } else {
        SinkState::Ready
    });
    #[cfg(not(all(target_os = "linux", feature = "backend-linux")))]
    let v4l2loopback_state: Option<SinkState> = None;

    #[cfg(all(target_os = "linux", feature = "sink-pipewire"))]
    let pipewire_available = true;
    #[cfg(not(all(target_os = "linux", feature = "sink-pipewire")))]
    let pipewire_available = false;

    output_sink_descriptors(v4l2loopback_state, pipewire_available)
}

/// Pure ordering/availability core of [`enumerate_output_sinks`]: preview is
/// always first and `Ready`; `v4l2loopback_state` is `None` when the sink is
/// not offered on this build, otherwise its live/needs-install state.
fn output_sink_descriptors(
    v4l2loopback_state: Option<SinkState>,
    pipewire_available: bool,
) -> Vec<OutputSinkDescriptor> {
    let mut sinks = vec![OutputSinkDescriptor {
        sink_id: PREVIEW_SINK_ID,
        kind: SinkKind::Preview,
        state: SinkState::Ready,
    }];
    if let Some(state) = v4l2loopback_state {
        sinks.push(OutputSinkDescriptor {
            sink_id: V4L2LOOPBACK_SINK_ID,
            kind: SinkKind::VirtualCamera,
            state,
        });
    }
    if pipewire_available {
        sinks.push(OutputSinkDescriptor {
            sink_id: PIPEWIRE_SINK_ID,
            kind: SinkKind::VirtualCamera,
            // Daemon liveness is re-checked at `Output::start`; the descriptor
            // only gates menu availability.
            state: SinkState::Ready,
        });
    }
    sinks
}

/// Probes camera permission before any open (so the UI prompts deliberately,
/// §9.1). Linux inspects `/dev/video*` access; other platforms report
/// [`PermissionState::Unknown`] until their backend lands.
pub fn probe_capture_permission() -> PermissionState {
    platform_probe_capture_permission()
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn platform_probe_capture_permission() -> PermissionState {
    crate::linux::probe_permission(None)
}

#[cfg(not(all(target_os = "linux", feature = "backend-linux")))]
fn platform_probe_capture_permission() -> PermissionState {
    PermissionState::Unknown
}

/// Opens a capture device and returns it already open with the negotiated
/// frame layout.
///
/// `device_id == Some("mock")` opens [`greencam_core::mock::MockCapture`] on
/// **every** OS (hardware-free, no permission step). On Linux any other id
/// opens the V4L2 backend; other platforms report
/// [`HostError::NeedsSystemInstall`] until their backend lands.
pub fn open_capture(req: CaptureReq) -> Result<(Box<dyn Capture>, FrameLayout), HostError> {
    if req.device_id.as_deref() == Some(MOCK_DEVICE_ID) {
        return open_mock_capture(req);
    }
    platform_open_capture(req)
}

fn open_mock_capture(req: CaptureReq) -> Result<(Box<dyn Capture>, FrameLayout), HostError> {
    let mut capture = crate::mock::MockCapture::new();
    let layout = capture.open(req)?;
    Ok((Box::new(capture), layout))
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn platform_open_capture(req: CaptureReq) -> Result<(Box<dyn Capture>, FrameLayout), HostError> {
    let mut capture = crate::linux::V4l2Capture::new();
    let layout = capture.open(req)?;
    Ok((Box::new(capture), layout))
}

#[cfg(not(all(target_os = "linux", feature = "backend-linux")))]
fn platform_open_capture(_req: CaptureReq) -> Result<(Box<dyn Capture>, FrameLayout), HostError> {
    Err(HostError::NeedsSystemInstall {
        remediation: Cow::Borrowed(
            "The GreenCam camera backend for this platform is not available in this build.",
        ),
    })
}

/// Creates the output sink named by `sink_id` (one of the ids returned by
/// [`enumerate_output_sinks`]). The sink starts in
/// [`SinkState::ProducerNotConnected`] until the Output Thread calls
/// [`Output::start`]; preview is [`SinkState::Ready`] immediately.
pub fn create_output_sink(sink_id: &str) -> Result<Box<dyn Output>, HostError> {
    match sink_id {
        PREVIEW_SINK_ID => Ok(Box::new(crate::preview::PreviewSink::new())),
        V4L2LOOPBACK_SINK_ID => create_v4l2loopback_sink(),
        PIPEWIRE_SINK_ID => create_pipewire_sink(),
        // Stale enumeration: the sink vanished before the Output Thread
        // could rebuild it (05 §5 retry ladder).
        _ => Err(HostError::DeviceLost),
    }
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn create_v4l2loopback_sink() -> Result<Box<dyn Output>, HostError> {
    Ok(Box::new(crate::linux::V4l2LoopbackOutput::new(None)))
}

#[cfg(not(all(target_os = "linux", feature = "backend-linux")))]
fn create_v4l2loopback_sink() -> Result<Box<dyn Output>, HostError> {
    Err(HostError::NeedsSystemInstall {
        remediation: Cow::Borrowed(
            "The v4l2loopback virtual-camera sink is not available in this build.",
        ),
    })
}

#[cfg(all(target_os = "linux", feature = "sink-pipewire"))]
fn create_pipewire_sink() -> Result<Box<dyn Output>, HostError> {
    Ok(Box::new(crate::linux::PipeWireOutput::new()))
}

#[cfg(not(all(target_os = "linux", feature = "sink-pipewire")))]
fn create_pipewire_sink() -> Result<Box<dyn Output>, HostError> {
    Err(HostError::NeedsSystemInstall {
        remediation: Cow::Borrowed(
            "The PipeWire virtual-camera sink is not available in this build.",
        ),
    })
}

/// Whether the external "Set Up Virtual Camera…" helper is available.
/// M5 ships without the helper (plan Task 2): always `false` until it lands.
pub fn vcam_setup_helper_available() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use greencam_core::{FrameFormat, HostError};

    use super::*;

    fn sample_v4l2_devices() -> Vec<LinuxCaptureDevice> {
        vec![
            LinuxCaptureDevice {
                bus_info: "usb-0000:00:14.0-1".to_owned(),
                card: "Integrated Camera".to_owned(),
                driver: "uvcvideo".to_owned(),
                path: PathBuf::from("/dev/video0"),
            },
            LinuxCaptureDevice {
                bus_info: "v4l2_loopback-0".to_owned(),
                card: "GreenCam Virtual Camera".to_owned(),
                driver: "v4l2 loopback".to_owned(),
                path: PathBuf::from("/dev/video10"),
            },
            LinuxCaptureDevice {
                bus_info: "pci-0000:01:00.0".to_owned(),
                card: "Capture Bridge".to_owned(),
                driver: "uvcvideo".to_owned(),
                path: PathBuf::from("/dev/video11"),
            },
        ]
    }

    #[test]
    fn loopback_filter_excludes_virtual_camera_nodes() {
        let devices = sample_v4l2_devices();

        // Driver-based filter: the `v4l2 loopback` node never appears, even
        // when exclusive_caps=0 exposes it as a capture node.
        let infos = capture_device_infos(&devices, &[]);
        let ids: Vec<&str> = infos.iter().map(|info| info.device_id.as_str()).collect();
        assert_eq!(ids, vec!["usb-0000:00:14.0-1", "pci-0000:01:00.0"]);

        // Path-based filter: GreenCam's own output node is excluded even when
        // its driver string differs from `v4l2 loopback`.
        let own_output_nodes = vec![PathBuf::from("/dev/video11")];
        let infos = capture_device_infos(&devices, &own_output_nodes);
        let ids: Vec<&str> = infos.iter().map(|info| info.device_id.as_str()).collect();
        assert_eq!(ids, vec!["usb-0000:00:14.0-1"]);
        assert!(infos.iter().all(|info| !info.is_mock));
    }

    #[test]
    fn enumerate_capture_devices_lists_mock_first() {
        let devices = enumerate_capture_devices();
        let mock = devices.first().expect("mock device always listed");
        assert_eq!(mock.device_id, MOCK_DEVICE_ID);
        assert!(mock.is_mock);
    }

    #[test]
    fn preview_sink_is_always_first_and_ready() {
        let sinks = enumerate_output_sinks();
        let preview = sinks.first().expect("preview sink always listed");
        assert_eq!(preview.sink_id, PREVIEW_SINK_ID);
        assert_eq!(preview.kind, SinkKind::Preview);
        assert_eq!(preview.state, SinkState::Ready);
    }

    #[test]
    fn output_sink_descriptors_order_preview_first_then_platform_sinks() {
        let sinks = output_sink_descriptors(Some(SinkState::Ready), true);
        let ids: Vec<&str> = sinks.iter().map(|sink| sink.sink_id).collect();
        assert_eq!(
            ids,
            vec![PREVIEW_SINK_ID, V4L2LOOPBACK_SINK_ID, PIPEWIRE_SINK_ID]
        );
        assert!(sinks[1..]
            .iter()
            .all(|sink| sink.kind == SinkKind::VirtualCamera));

        // No platform sinks offered: only preview remains.
        let sinks = output_sink_descriptors(None, false);
        assert_eq!(sinks.len(), 1);
        assert_eq!(sinks[0].sink_id, PREVIEW_SINK_ID);

        // Missing v4l2loopback package: listed with the remediation state.
        #[cfg(all(target_os = "linux", feature = "backend-linux"))]
        {
            let sinks = output_sink_descriptors(
                Some(SinkState::NeedsSystemInstall {
                    remediation: Cow::Borrowed(crate::V4L2LOOPBACK_REMEDIATION),
                }),
                false,
            );
            assert_eq!(sinks[1].sink_id, V4L2LOOPBACK_SINK_ID);
            assert_eq!(
                sinks[1].state,
                SinkState::NeedsSystemInstall {
                    remediation: Cow::Borrowed(crate::V4L2LOOPBACK_REMEDIATION),
                }
            );
        }
    }

    #[test]
    fn mock_capture_opens_on_all_platforms() {
        let (mut capture, layout) = open_capture(CaptureReq {
            device_id: Some(MOCK_DEVICE_ID.to_owned()),
            width: 640,
            height: 480,
            fps: 30,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
        })
        .expect("mock capture opens on every OS");
        assert_eq!(layout.width, 640);
        assert_eq!(layout.height, 480);
        assert_eq!(capture.permission(), PermissionState::NotRequired);

        let mut buf = vec![0u8; layout.byte_len()];
        let meta = capture
            .poll(&mut buf)
            .expect("mock poll")
            .expect("mock frame metadata");
        assert_eq!(meta.layout, layout);
    }

    #[test]
    fn create_output_sink_accepts_preview_and_rejects_unknown_ids() {
        let preview = create_output_sink(PREVIEW_SINK_ID).expect("preview sink");
        assert_eq!(preview.kind(), SinkKind::Preview);
        assert_eq!(preview.state(), SinkState::Ready);

        assert_eq!(
            create_output_sink("no-such-sink").err().unwrap(),
            HostError::DeviceLost
        );
    }

    #[test]
    fn vcam_setup_helper_is_unavailable_in_m5() {
        assert!(!vcam_setup_helper_available());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn current_platform_is_linux_on_linux() {
        assert_eq!(current_platform(), HostPlatform::Linux);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn current_platform_is_macos_on_macos() {
        assert_eq!(current_platform(), HostPlatform::MacOs);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn current_platform_is_windows_on_windows() {
        assert_eq!(current_platform(), HostPlatform::Windows);
    }
}
