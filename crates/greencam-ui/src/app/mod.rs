//! Layer 1: the 100% UI-framework-blind app core (M5 spec §3, §6.3–§6.5).
//!
//! Zero `egui`/`egui_winit`/`winit`/`rfd` imports here — enforced by
//! `tests/ui_boundary_scan.rs` and by the `--no-default-features` compile.

pub mod command;
pub mod controller;
pub mod diagnostics;
pub mod effect;
pub mod giphy;
pub mod i18n;
pub mod keys;
pub mod persistence;
pub mod pipeline;
pub mod port;
pub mod preview_window;
pub mod retry;
pub mod update_check;
pub mod view_model;
pub mod viewport_math;

// Re-exports of the frozen M5 Task 1 contracts.
pub use command::{LookAction, QuitChoice, UiCommand};
pub use effect::AppEffect;
pub use keys::StrKey;
pub use persistence::AppearanceMode;
pub use port::{
    LayerAssetWarning, MockPipeline, OutputCmd, PipelinePort, RenderError, RenderTickOutcome,
    StatusSnapshot,
};
pub use view_model::{
    DiagnosticsView, HostBannerView, LayerRowView, UiViewModel, ViewportGizmo, ViewportView,
    WidgetSpec,
};
