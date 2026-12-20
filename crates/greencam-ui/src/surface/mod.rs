//! Layer 2: the wgpu 31 surface — shared `Surface`/`Device`/`Queue`, swapchain
//! cadence, and preview present (M5 spec §3). Zero egui/egui_winit/winit/rfd
//! types here (enforced by `tests/ui_boundary_scan.rs` and the
//! `--no-default-features` compile).
//!
//! Task 1 stub modules (filled by M5 Task 3/3a): [`cadence`], [`presenter`],
//! [`runtime`].

pub mod cadence;
pub mod presenter;
pub mod runtime;
