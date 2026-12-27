//! AVFoundation camera capture (M8 spec §5.1–§5.3).
//!
//! Contract for M8 Task 13 (signatures are final; bodies are stubs):
//! * [`enumerate_devices`] — `AVCaptureDeviceDiscoverySession` (video;
//!   built-in wide-angle, external, continuity) → `device_id = uniqueID`,
//!   `label = localizedName`, `is_mock = false`. The mock is added by `host.rs`.
//! * [`open`] — resolves `req.device_id` (`None` → first device), opens a
//!   [`MacCapture`], and reports the wire format from
//!   [`MacCapture::diagnostics`] (`Fmt420v` / `Fmt420y`).
//! * [`MacCapture`] implements `greencam_core::Capture`: one-slot newest-frame
//!   mailbox filled by the sample-buffer delegate, `poll` copies with
//!   `crate::plane_copy::copy_nv12`, zero allocation per frame.

use std::borrow::Cow;

use greencam_core::{Capture, CaptureReq, CapturedMeta, FrameLayout, HostError, PermissionState};

use crate::host::{CaptureDeviceInfo, OpenedCapture};
use crate::CaptureDiagnostics;

const NOT_IMPLEMENTED: &str =
    "The macOS camera backend (AVFoundation) is not available in this build yet.";

/// AVFoundation capture session behind the OS-blind `Capture` seam.
/// Task 13 adds the session, delegate, frame slot, and diagnostics fields.
pub(crate) struct MacCapture {
    diagnostics: Option<CaptureDiagnostics>,
}

impl MacCapture {
    /// Unopened capture; `Capture::open` configures and starts the session.
    pub(crate) fn new() -> Self {
        Self { diagnostics: None }
    }

    /// Negotiated format and decode mode (`decode_mode = "avfoundation"`)
    /// after a successful `open`; `None` before.
    pub(crate) fn diagnostics(&self) -> Option<CaptureDiagnostics> {
        self.diagnostics.clone()
    }
}

impl Capture for MacCapture {
    fn open(&mut self, _req: CaptureReq) -> Result<FrameLayout, HostError> {
        Err(HostError::NeedsSystemInstall {
            remediation: Cow::Borrowed(NOT_IMPLEMENTED),
        })
    }

    fn poll(&mut self, _dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError> {
        Ok(None)
    }

    fn permission(&self) -> PermissionState {
        super::permission::probe()
    }
}

/// Opens the AVFoundation device named by `req.device_id` (a `uniqueID`;
/// `None` → first device). Never called with the mock id (`host.rs`
/// handles it).
pub(crate) fn open(req: CaptureReq) -> Result<OpenedCapture, HostError> {
    let mut capture = MacCapture::new();
    let layout = capture.open(req)?;
    let wire_format = capture.diagnostics().map(|diag| diag.raw_format);
    Ok(OpenedCapture {
        capture: Box::new(capture),
        layout,
        wire_format,
    })
}

/// Lists connected AVFoundation video devices (mock excluded). Stub until
/// Task 13: empty.
pub(crate) fn enumerate_devices() -> Vec<CaptureDeviceInfo> {
    Vec::new()
}
