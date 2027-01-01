//! GreenCam local Wi-Fi phone camera server, embedded mobile companion webapp,
//! and future Remote Control seam.
//!
//! Depends only on `greencam-core`; zero OS `#[cfg]` predicates, zero `wgpu`,
//! zero `egui`, and zero `greencam-io` dependencies.

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;

use greencam_core::{Capture, CaptureReq, FrameLayout, HostError, OutputOrientation};

mod capture;
mod cert;
mod decode;
mod net;
mod remote;
mod server;
mod webrtc;

pub use remote::RemoteCommand;

/// Stable device identifier selecting the Wi-Fi phone camera source.
pub const WIFI_CAMERA_DEVICE_ID: &str = "wifi-camera";

/// Human-readable label shown in the Camera selector for [`WIFI_CAMERA_DEVICE_ID`].
pub const WIFI_CAMERA_LABEL: &str = "Streaming over Wi-Fi";

/// Preferred local HTTPS port (probes `8443..=8453` before ephemeral fallback).
pub const DEFAULT_COMPANION_PORT: u16 = 8443;

/// Configuration passed when opening a companion camera session.
pub struct CompanionConfig {
    /// Embedded PNG bytes served at `/logo.png` (shared from `greencam-ui`).
    pub logo_png: &'static [u8],
    /// App data directory where persisted self-signed `cert.pem` / `key.pem` live.
    pub data_dir: PathBuf,
    /// Preferred HTTPS listen port (defaults to [`DEFAULT_COMPANION_PORT`]).
    pub preferred_port: u16,
    /// Optional OS-provided hook to restrict private-key file permissions (e.g. `0o600` on Unix).
    pub restrict_key_perms: Option<fn(&std::path::Path)>,
}

/// Live pairing and streaming state surfaced to the desktop UI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompanionSessionState {
    AwaitingPairing {
        url: String,
        pin: String,
        selected_ip: String,
        available_ips: Vec<String>,
    },
    PairedWaitingForStream,
    Streaming {
        width: u32,
        height: u32,
        orientation: OutputOrientation,
        requested_resolution: u32,
    },
    Error(String),
}

/// Control handle for an active companion server session.
pub struct CompanionSessionHandle {
    pub(crate) shared: Arc<server::SharedSession>,
}

impl CompanionSessionHandle {
    /// Returns the current pairing/streaming state snapshot.
    pub fn state(&self) -> CompanionSessionState {
        self.shared.state()
    }

    /// Selects the LAN IPv4 address used in the pairing URL and ICE candidate.
    pub fn select_ip(&self, ip: Ipv4Addr) {
        self.shared.select_ip(ip);
    }

    /// Generates a fresh pairing PIN, clears per-IP rate limits, and
    /// invalidates the previous PIN and bearer token.
    pub fn regenerate_pin(&self) {
        self.shared.regenerate_pin();
    }
}

/// Result of [`open_companion_capture`]: the `Capture` source, initial layout,
/// and UI control handle.
pub struct OpenedCompanion {
    pub capture: Box<dyn Capture>,
    pub layout: FrameLayout,
    pub handle: Arc<CompanionSessionHandle>,
}

/// Starts the local HTTPS + WebRTC companion server and returns a [`Capture`] source.
pub fn open_companion_capture(
    config: CompanionConfig,
    req: CaptureReq,
) -> Result<OpenedCompanion, HostError> {
    server::open_companion_capture(config, req)
}
