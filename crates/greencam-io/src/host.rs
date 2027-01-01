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
use std::path::Path;
use std::path::PathBuf;

use greencam_core::{
    Capture, CaptureReq, FrameFormat, FrameLayout, HostError, HostPlatform, Output,
    PermissionState, SinkKind, SinkState,
};

#[cfg(any(test, all(target_os = "linux", feature = "backend-linux")))]
use crate::LinuxCaptureDevice;
use crate::RawCaptureFormat;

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
/// Sink id of the Windows Media Foundation virtual-camera sink.
pub const MF_VIRTUAL_CAMERA_SINK_ID: &str = "mf-virtual-camera";

/// Kernel driver name reported by `v4l2loopback` capture-exposed nodes.
#[cfg(any(test, all(target_os = "linux", feature = "backend-linux")))]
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
    #[cfg_attr(
        not(any(
            all(target_os = "linux", feature = "backend-linux"),
            all(target_os = "macos", feature = "backend-macos"),
            all(target_os = "windows", feature = "backend-windows")
        )),
        allow(unused_mut)
    )]
    let mut devices = vec![mock_capture_device_info()];
    #[cfg(all(target_os = "linux", feature = "backend-linux"))]
    devices.extend(enumerate_linux_capture_devices());
    // M8 spec §5.4: AVFoundation devices. M10: apply the self-capture filter
    // here once GreenCam ships its own macOS virtual camera.
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    devices.extend(crate::macos::capture::enumerate_devices());
    // M8/M9 spec §6.5: Media Foundation devices (self-capture filter lands with M9).
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    devices.extend(crate::windows::capture::enumerate_devices());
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
#[cfg(any(test, all(target_os = "linux", feature = "backend-linux")))]
fn is_self_capture_node(driver: &str, path: &Path, own_output_nodes: &[PathBuf]) -> bool {
    driver.eq_ignore_ascii_case(V4L2LOOPBACK_DRIVER)
        || own_output_nodes
            .iter()
            .any(|own_node| own_node.as_path() == path)
}

/// Finding 10 (spec §6.1B): resolve the capture target for
/// [`platform_open_capture`] through the SAME self-capture loopback filter
/// enumeration applies, so opening can never feed a virtual camera back into
/// itself. An explicit `v4l2 loopback` (or own-output) id is rejected with
/// [`HostError::DeviceLost`]; `None` resolves to the first non-filtered device.
/// Pure and self-contained: unit-testable without `/dev` and on any OS.
#[cfg(any(test, all(target_os = "linux", feature = "backend-linux")))]
fn resolve_open_device(
    devices: &[LinuxCaptureDevice],
    device_id: Option<&str>,
    own_output_nodes: &[PathBuf],
) -> Result<LinuxCaptureDevice, HostError> {
    let mut filtered = devices
        .iter()
        .filter(|device| !is_self_capture_node(&device.driver, &device.path, own_output_nodes));
    let selected = match device_id {
        Some(bus_info) => filtered.find(|device| device.bus_info == bus_info),
        None => filtered.next(),
    };
    selected.cloned().ok_or(HostError::DeviceLost)
}

/// Maps enumerated V4L2 capture devices through the loopback filter into the
/// OS-blind [`CaptureDeviceInfo`] view (pure: unit-testable without `/dev`).
#[cfg(any(test, all(target_os = "linux", feature = "backend-linux")))]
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

/// Finding 42 (spec §6.1B): pure availability state for the `v4l2loopback`
/// sink. `Ready` only when a node with the actual `v4l2 loopback` kernel
/// driver exists; `NeedsSystemInstall` otherwise — including when the only
/// output nodes belong to unrelated drivers (an output-capable bridge is not a
/// virtual camera). Pure: unit-testable without `/dev`.
#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn v4l2loopback_sink_state(output_devices: &[crate::linux::LinuxOutputDevice]) -> SinkState {
    if output_devices
        .iter()
        .any(|device| device.driver.eq_ignore_ascii_case(V4L2LOOPBACK_DRIVER))
    {
        SinkState::Ready
    } else {
        SinkState::NeedsSystemInstall {
            remediation: Cow::Borrowed(crate::V4L2LOOPBACK_REMEDIATION),
        }
    }
}

/// Finding 42: a cheap PipeWire daemon liveness probe. The daemon exposes its
/// IPC socket (`pipewire-0`) under `$XDG_RUNTIME_DIR`; no socket means the
/// daemon is not running, so the sink advertises named remediation instead of
/// a false `Ready`. The authoritative connection check still runs at
/// `Output::start`.
#[cfg(all(target_os = "linux", feature = "sink-pipewire"))]
fn pipewire_daemon_available() -> bool {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(runtime_dir) => pipewire_daemon_running_under(Path::new(&runtime_dir)),
        None => false,
    }
}

/// Pure: whether the PipeWire daemon socket exists under `runtime_dir`.
/// Unit-testable without a real daemon.
#[cfg(all(target_os = "linux", feature = "sink-pipewire"))]
fn pipewire_daemon_running_under(runtime_dir: &Path) -> bool {
    runtime_dir.join("pipewire-0").exists()
}

/// Lists selectable output sinks. `"preview"` (`SinkKind::Preview`,
/// `SinkState::Ready`) is **always** index 0; platform sinks follow in
/// [`V4L2LOOPBACK_SINK_ID`] → [`PIPEWIRE_SINK_ID`] → [`MF_VIRTUAL_CAMERA_SINK_ID`]
/// order, each `Ready` when live or a named remediation state when it is not
/// usable yet (spec §6.1B, Windows M9 spec §6.5, plan Task 20).
pub fn enumerate_output_sinks() -> Vec<OutputSinkDescriptor> {
    #[cfg(all(target_os = "linux", feature = "backend-linux"))]
    let v4l2loopback_state = Some(v4l2loopback_sink_state(
        &crate::linux::enumerate_output_devices(),
    ));
    #[cfg(not(all(target_os = "linux", feature = "backend-linux")))]
    let v4l2loopback_state: Option<SinkState> = None;

    // Finding 42: PipeWire is offered whenever the feature is compiled in, but
    // only `Ready` when the daemon is actually live; an absent daemon surfaces
    // named remediation, never a false `Ready`.
    #[cfg(all(target_os = "linux", feature = "sink-pipewire"))]
    let pipewire_state = Some(if pipewire_daemon_available() {
        SinkState::Ready
    } else {
        SinkState::NeedsSystemInstall {
            remediation: Cow::Borrowed(crate::PIPEWIRE_DAEMON_REMEDIATION),
        }
    });
    #[cfg(not(all(target_os = "linux", feature = "sink-pipewire")))]
    let pipewire_state: Option<SinkState> = None;

    #[cfg(all(target_os = "windows", feature = "sink-mf-vcam"))]
    let mf_vcam_state = Some(crate::windows::mf_output::probe_output_sink_state());
    #[cfg(not(all(target_os = "windows", feature = "sink-mf-vcam")))]
    let mf_vcam_state: Option<SinkState> = None;

    output_sink_descriptors(v4l2loopback_state, pipewire_state, mf_vcam_state)
}

/// Pure ordering/availability core of [`enumerate_output_sinks`]: preview is
/// always first and `Ready`; each platform sink is `None` when it is not
/// offered on this build, otherwise its live/needs-install state.
fn output_sink_descriptors(
    v4l2loopback_state: Option<SinkState>,
    pipewire_state: Option<SinkState>,
    mf_vcam_state: Option<SinkState>,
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
    if let Some(state) = pipewire_state {
        sinks.push(OutputSinkDescriptor {
            sink_id: PIPEWIRE_SINK_ID,
            kind: SinkKind::VirtualCamera,
            state,
        });
    }
    if let Some(state) = mf_vcam_state {
        sinks.push(OutputSinkDescriptor {
            sink_id: MF_VIRTUAL_CAMERA_SINK_ID,
            kind: SinkKind::VirtualCamera,
            state,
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

#[cfg(all(target_os = "macos", feature = "backend-macos"))]
fn platform_probe_capture_permission() -> PermissionState {
    crate::macos::permission::probe()
}

#[cfg(all(target_os = "windows", feature = "backend-windows"))]
fn platform_probe_capture_permission() -> PermissionState {
    crate::windows::permission::probe()
}

#[cfg(not(any(
    all(target_os = "linux", feature = "backend-linux"),
    all(target_os = "macos", feature = "backend-macos"),
    all(target_os = "windows", feature = "backend-windows")
)))]
fn platform_probe_capture_permission() -> PermissionState {
    PermissionState::Unknown
}

/// `true` when [`open_capture`] on a real camera would show an OS permission
/// prompt and wait for the answer (macOS: camera access not yet determined).
/// Never prompts itself: the prompt stays inside `open` (§9.2). `false` on
/// Linux and on builds without a camera backend.
pub fn capture_open_may_prompt() -> bool {
    platform_capture_open_may_prompt()
}

#[cfg(all(target_os = "macos", feature = "backend-macos"))]
fn platform_capture_open_may_prompt() -> bool {
    crate::macos::permission::probe() == PermissionState::Unknown
}

#[cfg(all(target_os = "windows", feature = "backend-windows"))]
fn platform_capture_open_may_prompt() -> bool {
    crate::windows::permission::capture_open_may_prompt()
}

#[cfg(not(any(
    all(target_os = "macos", feature = "backend-macos"),
    all(target_os = "windows", feature = "backend-windows")
)))]
fn platform_capture_open_may_prompt() -> bool {
    false
}

/// Result of a successful [`open_capture`]: the capture device, already
/// open, plus the negotiated frame layout and the wire codec the device
/// actually negotiated (finding 17 / ui-ux §4.1 "negotiated/requested format
/// & rate"). `wire_format` is `None` on mock captures and on backends that do
/// not report one — the display layer must treat `None` as "unknown", never
/// as a raw-codec claim.
pub struct OpenedCapture {
    /// The capture device, already open.
    pub capture: Box<dyn Capture>,
    /// The frame layout negotiated at open time (decoded pipeline format).
    pub layout: FrameLayout,
    /// The wire codec the device negotiated (`Mjpg` survives decoding only
    /// here; the layout always reports the decoded format).
    pub wire_format: Option<RawCaptureFormat>,
    /// Resolved stable identifier of the opened device (`bus_info` on Linux,
    /// `uniqueID` on macOS, symbolic link on Windows, [`MOCK_DEVICE_ID`] for
    /// mock) so reopens of the same exclusive device release it first.
    pub device_id: Option<String>,
}

/// Opens a capture device and returns it already open with the negotiated
/// frame layout.
///
/// `device_id == Some("mock")` opens [`greencam_core::mock::MockCapture`] on
/// **every** OS (hardware-free, no permission step). On Linux any other id
/// opens the V4L2 backend; other platforms report
/// [`HostError::NeedsSystemInstall`] until their backend lands.
pub fn open_capture(req: CaptureReq) -> Result<OpenedCapture, HostError> {
    if req.device_id.as_deref() == Some(MOCK_DEVICE_ID) {
        return open_mock_capture(req);
    }
    platform_open_capture(req)
}

fn open_mock_capture(req: CaptureReq) -> Result<OpenedCapture, HostError> {
    let mut capture = crate::mock::MockCapture::new();
    let layout = capture.open(req)?;
    Ok(OpenedCapture {
        capture: Box::new(capture),
        layout,
        wire_format: None,
        device_id: Some(MOCK_DEVICE_ID.to_owned()),
    })
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn platform_open_capture(req: CaptureReq) -> Result<OpenedCapture, HostError> {
    // Finding 10 (spec §6.1B): the self-capture loopback filter applies at
    // OPEN, not just enumeration. Resolve the target through the same filter;
    // a loopback/own-output id is rejected and `None` picks the first
    // non-loopback device, so a capture stream can never feed the virtual
    // camera back into itself.
    let own_output_nodes: Vec<PathBuf> = crate::linux::enumerate_output_devices()
        .into_iter()
        .map(|device| device.path)
        .collect();
    let selected = resolve_open_device(
        &crate::linux::enumerate_devices(),
        req.device_id.as_deref(),
        &own_output_nodes,
    )?;
    let mut req = req;
    let device_id = selected.bus_info.clone();
    req.device_id = Some(selected.bus_info);
    let mut capture = crate::linux::V4l2Capture::new();
    let layout = capture.open(req)?;
    // Finding 17: the wire codec the device actually negotiated (Mjpg vs raw)
    // is carried out of the open for the negotiated-mode display.
    let wire_format = capture.diagnostics().map(|diag| diag.raw_format);
    Ok(OpenedCapture {
        capture: Box::new(capture),
        layout,
        wire_format,
        device_id: Some(device_id),
    })
}

#[cfg(all(target_os = "macos", feature = "backend-macos"))]
fn platform_open_capture(req: CaptureReq) -> Result<OpenedCapture, HostError> {
    crate::macos::capture::open(req)
}

#[cfg(all(target_os = "windows", feature = "backend-windows"))]
fn platform_open_capture(req: CaptureReq) -> Result<OpenedCapture, HostError> {
    crate::windows::capture::open(req)
}

#[cfg(not(any(
    all(target_os = "linux", feature = "backend-linux"),
    all(target_os = "macos", feature = "backend-macos"),
    all(target_os = "windows", feature = "backend-windows")
)))]
fn platform_open_capture(_req: CaptureReq) -> Result<OpenedCapture, HostError> {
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
        MF_VIRTUAL_CAMERA_SINK_ID => create_mf_virtual_camera_sink(),
        // Stale enumeration: the sink vanished before the Output Thread
        // could rebuild it (05 §5 retry ladder).
        _ => Err(HostError::DeviceLost),
    }
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn create_v4l2loopback_sink() -> Result<Box<dyn Output>, HostError> {
    // Finding 42: pass the exact `v4l2 loopback` node's path. The previous
    // `None` auto-selected the first `V4L2_CAP_VIDEO_OUTPUT` node, which could
    // be an unrelated output device rather than the virtual camera; with no
    // loopback node present, surface the named remediation state.
    let devices = crate::linux::enumerate_output_devices();
    match devices
        .iter()
        .find(|device| device.driver.eq_ignore_ascii_case(V4L2LOOPBACK_DRIVER))
    {
        Some(node) => Ok(Box::new(crate::linux::V4l2LoopbackOutput::new(Some(
            node.path.clone(),
        )))),
        None => Err(HostError::NeedsSystemInstall {
            remediation: Cow::Borrowed(crate::V4L2LOOPBACK_REMEDIATION),
        }),
    }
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

#[cfg(all(target_os = "windows", feature = "sink-mf-vcam"))]
fn create_mf_virtual_camera_sink() -> Result<Box<dyn Output>, HostError> {
    Ok(Box::new(
        crate::windows::mf_output::MfVirtualCameraOutput::new(),
    ))
}

#[cfg(not(all(target_os = "windows", feature = "sink-mf-vcam")))]
fn create_mf_virtual_camera_sink() -> Result<Box<dyn Output>, HostError> {
    Err(HostError::NeedsSystemInstall {
        remediation: Cow::Borrowed(
            "The Windows Media Foundation virtual-camera sink is not available in this build.",
        ),
    })
}

/// Whether the user-initiated system dependencies setup helper is available.
/// Returns `true` on Linux when `sudo` or `pkexec` is installed.
pub fn vcam_setup_helper_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        crate::linux::setup_helper::sudo_available()
            || crate::linux::setup_helper::pkexec_available()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Diagnoses the OS-aware dependency report (spec §7.3): OS label, virtual
/// camera (Linux), ONNX Runtime, Python 3, ONNX tools, and the package manager.
pub fn diagnose_system_deps() -> crate::setup_helper::SystemDepsReport {
    #[cfg(target_os = "linux")]
    {
        crate::linux::setup_helper::diagnose_system_deps()
    }
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    {
        crate::macos::setup_helper::diagnose_system_deps()
    }
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    {
        crate::windows::setup_helper::diagnose_system_deps()
    }
    #[cfg(not(any(
        target_os = "linux",
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows")
    )))]
    {
        crate::setup_helper::SystemDepsReport::empty(current_platform())
    }
}

/// Runs the user-initiated system dependency installer, streaming progress & log lines.
pub fn run_system_deps_setup_streaming(
    password: Option<String>,
    #[cfg_attr(
        any(
            target_os = "linux",
            all(target_os = "macos", feature = "backend-macos"),
            all(target_os = "windows", feature = "backend-windows")
        ),
        allow(unused_mut)
    )]
    mut on_event: impl FnMut(crate::setup_helper::SetupEvent),
) {
    #[cfg(target_os = "linux")]
    {
        crate::linux::setup_helper::run_system_deps_setup_streaming(password, on_event);
    }
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    {
        crate::macos::setup_helper::run_system_deps_setup_streaming(password, on_event);
    }
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    {
        crate::windows::setup_helper::run_system_deps_setup_streaming(password, on_event);
    }
    #[cfg(not(any(
        target_os = "linux",
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows")
    )))]
    {
        let _ = password;
        on_event(crate::setup_helper::SetupEvent::Finished(
            crate::setup_helper::SetupResult::Unsupported {
                message: "Automated system dependency setup is not available in this build."
                    .to_owned(),
            },
        ));
    }
}

/// Runs the user-initiated polkit-gated system dependency installer.
pub fn run_system_deps_setup() -> crate::setup_helper::SetupResult {
    #[cfg(target_os = "linux")]
    {
        crate::linux::setup_helper::run_system_deps_setup()
    }
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    {
        crate::macos::setup_helper::run_system_deps_setup()
    }
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    {
        crate::windows::setup_helper::run_system_deps_setup()
    }
    #[cfg(not(any(
        target_os = "linux",
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows")
    )))]
    {
        crate::setup_helper::SetupResult::Unsupported {
            message: "Automated system dependency setup is not available in this build.".to_owned(),
        }
    }
}

/// ONNX Runtime shared library for `greencam_ai::ep::set_runtime_library_hint`
/// (spec §7.4, Windows §8.4): `ORT_DYLIB_PATH` when it names a file, then the
/// platform folders (Linux: the installer's `ORT_SEARCH_DIRS`; macOS:
/// `$ORT_HOME/lib`, then the Homebrew prefixes; Windows: `%ORT_HOME%\lib`,
/// then `<exe_dir>`). `None` when not found.
pub fn onnxruntime_library_path() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        crate::linux::setup_helper::onnxruntime_library_path()
    }
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    {
        crate::macos::setup_helper::onnxruntime_library_path()
    }
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    {
        crate::windows::setup_helper::onnxruntime_library_path()
    }
    #[cfg(not(any(
        target_os = "linux",
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows")
    )))]
    {
        None
    }
}

/// Python 3 interpreter for `ModelManager::with_python_exe` (spec §7.4,
/// Windows §8.4): the onnxsim venv interpreter first, then platform
/// interpreters. `None` makes the Model Manager error name the Dependencies
/// Installer.
/// macOS: Homebrew, then `/usr/bin/python3` only with the Command Line Tools;
/// Linux: `python3` resolved on `PATH` (no spawning);
/// Windows: D7 venv, `py.exe -3.12`/`-3`, `PATH` (excluding WindowsApps
/// stubs), then `%LOCALAPPDATA%\Programs\Python\Python3*`.
pub fn python3_path() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        use crate::setup_helper::{find_on_path, is_executable, python3_lookup};
        python3_lookup(
            crate::python_tools::onnxsim_venv_dir().as_deref(),
            is_executable,
            || {
                find_on_path(
                    "python3",
                    std::env::var_os("PATH").as_deref(),
                    is_executable,
                )
            },
        )
    }
    #[cfg(all(target_os = "macos", feature = "backend-macos"))]
    {
        crate::macos::setup_helper::python3_path()
    }
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    {
        crate::windows::setup_helper::python3_path()
    }
    #[cfg(not(any(
        target_os = "linux",
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows")
    )))]
    {
        None
    }
}

/// Configures a child command so it does not flash a console window when
/// spawned from a GUI process on Windows (`CREATE_NO_WINDOW`, spec §7.2).
/// No-op on other platforms.
pub fn configure_background_command(cmd: &mut std::process::Command) {
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    crate::windows::shell::configure_background_command(cmd);
    #[cfg(not(all(target_os = "windows", feature = "backend-windows")))]
    let _ = cmd;
}

/// Prepares the directory holding `lib_path` before dynamic loading
/// (Windows: preloads companion DLLs by absolute path to bypass inbox
/// `System32` copies, spec §8.4). No-op on other platforms.
pub fn prepare_runtime_library_dir(lib_path: &Path) {
    #[cfg(all(target_os = "windows", feature = "backend-windows"))]
    crate::windows::setup_helper::prepare_runtime_library_dir(lib_path);
    #[cfg(not(all(target_os = "windows", feature = "backend-windows")))]
    let _ = lib_path;
}

/// Whether `greencam-ai` may fall back to loading ONNX Runtime by bare
/// library name when no explicit path is found. `false` on Windows to
/// avoid picking up the older inbox `System32\onnxruntime.dll` (spec §8.4).
pub fn allow_bare_onnxruntime_fallback() -> bool {
    !cfg!(target_os = "windows")
}

/// Default packed wire format for virtual-camera `Output::start` requests.
/// Windows Media Foundation virtual camera accepts `Nv12` (`stride = width`);
/// other desktop backends default to `Yuyv` (`stride = width * 2`).
pub const fn default_output_format() -> FrameFormat {
    if cfg!(target_os = "windows") {
        FrameFormat::Nv12
    } else {
        FrameFormat::Yuyv
    }
}

/// Restricts filesystem permissions on a private secret file (e.g. TLS key
/// `key.pem`) to owner read/write (`0o600`) on Unix. No-op on non-Unix
/// platforms; best-effort so callers never fail solely on restricted filesystems.
pub fn restrict_private_file_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            let mut perms = meta.permissions();
            perms.set_mode(0o600);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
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

    /// Finding 10 (BLOCKER, spec §6.1B): the self-capture loopback filter must
    /// apply when OPENING a capture device, not only when enumerating. The open
    /// target is resolved through the same predicate: an explicit `v4l2 loopback`
    /// (or own-output) id is rejected, and `None` picks the first non-loopback
    /// device so a stream can never feed the virtual camera back into itself.
    #[test]
    fn open_target_resolution_applies_the_loopback_filter() {
        let devices = sample_v4l2_devices();

        // An explicit loopback id is rejected at open — it is never a valid
        // capture source, even though the node physically exists.
        assert_eq!(
            resolve_open_device(&devices, Some("v4l2_loopback-0"), &[]).unwrap_err(),
            HostError::DeviceLost,
            "opening the loopback node is rejected"
        );

        // `None` resolves to the first non-loopback device (video0, usb).
        let picked = resolve_open_device(&devices, None, &[]).expect("a real camera exists");
        assert_eq!(picked.bus_info, "usb-0000:00:14.0-1");

        // A real (non-loopback) explicit id still opens.
        let picked =
            resolve_open_device(&devices, Some("pci-0000:01:00.0"), &[]).expect("real device");
        assert_eq!(picked.bus_info, "pci-0000:01:00.0");

        // `None` also skips GreenCam's own output node (path-based filter).
        let own_output_nodes = vec![PathBuf::from("/dev/video11")];
        let picked =
            resolve_open_device(&devices, None, &own_output_nodes).expect("a real camera exists");
        assert_eq!(picked.bus_info, "usb-0000:00:14.0-1");

        // An explicitly requested own-output node is rejected too.
        assert_eq!(
            resolve_open_device(&devices, Some("pci-0000:01:00.0"), &own_output_nodes).unwrap_err(),
            HostError::DeviceLost,
            "opening GreenCam's own output node is rejected"
        );

        // No non-loopback device at all: `None` has nothing to open.
        assert_eq!(
            resolve_open_device(&[], None, &[]).unwrap_err(),
            HostError::DeviceLost
        );
    }

    /// Task 16b: a prompt is only possible while the permission is not
    /// determined; a decided state (granted or denied) never prompts.
    #[test]
    fn capture_open_may_prompt_only_when_permission_is_undetermined() {
        if capture_open_may_prompt() {
            assert_eq!(probe_capture_permission(), PermissionState::Unknown);
        }
    }

    /// Task 16b: Linux and backend-less builds never show a camera prompt.
    #[cfg(not(any(
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows")
    )))]
    #[test]
    fn capture_open_never_prompts_without_the_macos_backend() {
        assert!(!capture_open_may_prompt());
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
        let sinks = output_sink_descriptors(Some(SinkState::Ready), Some(SinkState::Ready), None);
        let ids: Vec<&str> = sinks.iter().map(|sink| sink.sink_id).collect();
        assert_eq!(
            ids,
            vec![PREVIEW_SINK_ID, V4L2LOOPBACK_SINK_ID, PIPEWIRE_SINK_ID]
        );
        assert!(sinks[1..]
            .iter()
            .all(|sink| sink.kind == SinkKind::VirtualCamera));

        // Windows exposes MF virtual camera at index 1 behind preview.
        let win_sinks = output_sink_descriptors(None, None, Some(SinkState::Ready));
        assert_eq!(win_sinks.len(), 2);
        assert_eq!(win_sinks[0].sink_id, PREVIEW_SINK_ID);
        assert_eq!(win_sinks[1].sink_id, MF_VIRTUAL_CAMERA_SINK_ID);
        assert_eq!(win_sinks[1].kind, SinkKind::VirtualCamera);
        assert_eq!(win_sinks[1].state, SinkState::Ready);

        // No platform sinks offered: only preview remains.
        let sinks = output_sink_descriptors(None, None, None);
        assert_eq!(sinks.len(), 1);
        assert_eq!(sinks[0].sink_id, PREVIEW_SINK_ID);

        // Missing v4l2loopback package: listed with the remediation state.
        #[cfg(all(target_os = "linux", feature = "backend-linux"))]
        {
            let sinks = output_sink_descriptors(
                Some(SinkState::NeedsSystemInstall {
                    remediation: Cow::Borrowed(crate::V4L2LOOPBACK_REMEDIATION),
                }),
                None,
                None,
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

    /// Finding 42 (MAJOR, spec §6.1B): the `v4l2loopback` sink is `Ready` only
    /// when a node with the actual `v4l2 loopback` kernel driver exists — not
    /// merely any `V4L2_CAP_VIDEO_OUTPUT` node. An unrelated output node (an
    /// output-capable capture bridge, say) must not advertise a virtual camera
    /// that is not installed.
    #[cfg(all(target_os = "linux", feature = "backend-linux"))]
    #[test]
    fn v4l2loopback_ready_requires_the_loopback_driver() {
        // An unrelated output node does NOT make the sink Ready.
        let non_loopback = vec![crate::linux::LinuxOutputDevice {
            bus_info: "pci-0000:01:00.0".to_owned(),
            card: "HDMI Bridge".to_owned(),
            driver: "somevideo".to_owned(),
            path: PathBuf::from("/dev/video20"),
        }];
        assert!(
            matches!(
                v4l2loopback_sink_state(&non_loopback),
                SinkState::NeedsSystemInstall { .. }
            ),
            "a non-loopback output node must not advertise the virtual camera"
        );

        // The real loopback driver node makes it Ready.
        let loopback = vec![crate::linux::LinuxOutputDevice {
            bus_info: "platform:v4l2loopback-010".to_owned(),
            card: "VirtualCam".to_owned(),
            driver: "v4l2 loopback".to_owned(),
            path: PathBuf::from("/dev/video10"),
        }];
        assert_eq!(v4l2loopback_sink_state(&loopback), SinkState::Ready);

        // No output nodes at all: needs install.
        assert!(matches!(
            v4l2loopback_sink_state(&[]),
            SinkState::NeedsSystemInstall { .. }
        ));
    }

    /// Finding 42 (MAJOR): the PipeWire sink must not advertise `Ready` just
    /// because the Cargo feature is compiled in. A cheap liveness probe checks
    /// the daemon's IPC socket under `$XDG_RUNTIME_DIR`; an absent daemon
    /// surfaces named remediation instead of a false `Ready` (the authoritative
    /// connection check still runs at `Output::start`).
    #[cfg(all(target_os = "linux", feature = "sink-pipewire"))]
    #[test]
    fn pipewire_ready_requires_a_live_daemon_socket() {
        let dir = std::env::temp_dir().join("greencam-f42-pipewire-probe");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");

        // No daemon socket present: the daemon is not available.
        assert!(
            !pipewire_daemon_running_under(&dir),
            "an absent daemon socket must not report Ready"
        );

        // The daemon socket present: available.
        std::fs::write(dir.join("pipewire-0"), []).expect("create socket file");
        assert!(
            pipewire_daemon_running_under(&dir),
            "a present daemon socket reports the sink available"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mock_capture_opens_on_all_platforms() {
        let opened = open_capture(CaptureReq {
            device_id: Some(MOCK_DEVICE_ID.to_owned()),
            width: 640,
            height: 480,
            fps: 30,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        })
        .expect("mock capture opens on every OS");
        let mut capture = opened.capture;
        let layout = opened.layout;
        assert!(
            opened.wire_format.is_none(),
            "mock capture reports no wire codec — display must not invent one"
        );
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

    /// Finding 10 (BLOCKER) end-to-end: opening GreenCam's OWN virtual-camera
    /// node through the public [`open_capture`] must be rejected, not just
    /// filtered out of enumeration. Requires a loaded loopback node:
    //  Setup:  sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
    //  Run:    cargo test -p greencam-io --all-features --lib \
    //            open_capture_rejects_a_loopback_node -- --ignored --nocapture
    //  After:  sudo rmmod v4l2loopback
    #[cfg(all(target_os = "linux", feature = "backend-linux"))]
    #[test]
    #[ignore]
    fn open_capture_rejects_a_loopback_node() {
        let output_nodes = crate::linux::enumerate_output_devices();
        let Some(loopback) = output_nodes.first() else {
            eprintln!("no v4l2loopback node present — load it first (setup comment above)");
            return;
        };
        let err = match open_capture(CaptureReq {
            device_id: Some(loopback.bus_info.clone()),
            width: 640,
            height: 480,
            fps: 30,
            preferred_formats: vec![FrameFormat::Yuyv],
            prefer_mjpg: false,
        }) {
            Ok(_) => panic!("opening the virtual-camera node as a capture source must be rejected"),
            Err(err) => err,
        };
        assert_eq!(
            err,
            HostError::DeviceLost,
            "the loopback node is refused as a capture device"
        );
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
    fn vcam_setup_helper_matches_platform_polkit_availability() {
        #[cfg(target_os = "linux")]
        assert_eq!(
            vcam_setup_helper_available(),
            crate::linux::setup_helper::sudo_available()
                || crate::linux::setup_helper::pkexec_available()
        );
        #[cfg(not(target_os = "linux"))]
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

    #[test]
    fn allow_bare_onnxruntime_fallback_matches_platform() {
        #[cfg(target_os = "windows")]
        assert!(!allow_bare_onnxruntime_fallback());
        #[cfg(not(target_os = "windows"))]
        assert!(allow_bare_onnxruntime_fallback());
    }

    #[cfg(unix)]
    #[test]
    fn restrict_private_file_permissions_sets_0600() {
        use std::os::unix::fs::PermissionsExt;
        let path =
            std::env::temp_dir().join(format!("greencam-host-priv-key-{}.pem", std::process::id()));
        std::fs::write(&path, "secret").expect("write temp file");
        let mut perms = std::fs::metadata(&path).expect("meta").permissions();
        perms.set_mode(0o644);
        std::fs::set_permissions(&path, perms).expect("set 0644");

        restrict_private_file_permissions(&path);

        let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
        let _ = std::fs::remove_file(&path);
        assert_eq!(mode, 0o600);
    }
}
