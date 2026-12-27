//! macOS camera permission probe (M8 spec §5.2).
//!
//! M8 Task 13 fills [`probe`] with
//! `AVCaptureDevice::authorizationStatusForMediaType(AVMediaTypeVideo)`:
//! `NotDetermined` → `Unknown`, `Authorized` → `Granted`, `Denied` →
//! `Denied(Tcc)`, `Restricted` → `Denied(Policy)`. It never prompts:
//! `requestAccess` runs only inside `capture::open` (§9.2).

use greencam_core::PermissionState;

/// Camera permission before any open. Stub until Task 13: `Unknown`.
pub(crate) fn probe() -> PermissionState {
    PermissionState::Unknown
}
