//! GreenCam v2 desktop studio (`greencam-ui`).
//!
//! Three strictly separated layers (M5 spec §3):
//!
//! * [`app`] — 100% UI-framework-blind state machine (compiles with
//!   `--no-default-features`);
//! * [`surface`] — wgpu 31 runtime, surface & cadence (zero egui/winit/rfd
//!   types);
//! * [`frontend`] — the replaceable egui 0.35 frontend, gated behind
//!   `frontend-egui` (the `greencam` binary requires it).
//!
//! The app/surface boundary is enforced twice: `cargo test -p greencam-ui
//! --no-default-features` fails to compile any UI-framework import, and
//! `tests/ui_boundary_scan.rs` fails on any such import statement in the
//! source tree.

/// Embedded 128×128 RGBA app icon shared between the I/O bar and the
/// companion webapp's `/logo.png` endpoint.
pub const LOGO_ICON_PNG: &[u8] = include_bytes!("../assets/icon-128x128.png");

pub mod app;
pub mod surface;

#[cfg(feature = "frontend-egui")]
pub mod frontend;
