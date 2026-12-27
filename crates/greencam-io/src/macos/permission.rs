//! macOS camera permission (M8 spec §5.2).
//!
//! [`probe`] reads `authorizationStatusForMediaType(AVMediaTypeVideo)` and
//! never prompts. [`ensure_access`] runs only inside `capture::open` (§9.2):
//! it requests access when the status is not determined and waits a bounded
//! time for the answer. The status mapping lives in `crate::avfoundation_map`.

#![allow(unsafe_code)]

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use greencam_core::{HostError, PermissionState};
use objc2::runtime::Bool;
use objc2_av_foundation::{AVCaptureDevice, AVMediaTypeVideo};

use crate::avfoundation_map::{permission_from_authorization_status, permission_gate};

/// Camera permission before any open. Never prompts.
pub(crate) fn probe() -> PermissionState {
    catch_unwind(|| {
        // SAFETY: reads an `extern` static exported by AVFoundation; it is
        // `None` only if the symbol is missing.
        let Some(video) = (unsafe { AVMediaTypeVideo }) else {
            return PermissionState::Unknown;
        };
        // SAFETY: `video` is `AVMediaTypeVideo`, one of the two media types
        // this class method accepts without throwing.
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) };
        permission_from_authorization_status(status.0)
    })
    .unwrap_or(PermissionState::Unknown)
}

/// Requests camera access if not yet determined (the OS shows its prompt),
/// waits up to `timeout` for the answer, and maps the result. `Ok` only
/// when access is granted.
pub(crate) fn ensure_access(timeout: Duration) -> Result<(), HostError> {
    let state = probe();
    if state != PermissionState::Unknown {
        return permission_gate(state);
    }
    // SAFETY: as in `probe`.
    let Some(video) = (unsafe { AVMediaTypeVideo }) else {
        return permission_gate(PermissionState::Unknown);
    };
    let (tx, rx) = mpsc::channel::<bool>();
    let handler = RcBlock::new(move |granted: Bool| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _ = tx.send(granted.as_bool());
        }));
    });
    // SAFETY: `video` is a valid media type (no exception). AVFoundation
    // copies the block; it owns its `Sender`, so it stays valid on whatever
    // queue the answer arrives, even after this function timed out.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &handler) };
    match rx.recv_timeout(timeout) {
        Ok(true) => Ok(()),
        // Denied, or no answer in time: map whatever the OS now reports
        // (`Unknown` → `PermissionDenied(Tcc)`).
        Ok(false) | Err(_) => permission_gate(probe()),
    }
}
