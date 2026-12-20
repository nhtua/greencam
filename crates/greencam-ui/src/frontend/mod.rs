//! Layer 3: the replaceable egui 0.35 frontend (M5 spec §3). Gated behind
//! the `frontend-egui` feature; the `greencam` binary requires it. Filled by
//! M5 Tasks 9/10/11 — Task 1 freezes the module layout only.
//!
//! This is the ONLY crate layer allowed to import `egui`/`egui_winit`/
//! `winit`/`rfd` types (enforced by `tests/ui_boundary_scan.rs`).

pub mod egui;
pub mod panels;
