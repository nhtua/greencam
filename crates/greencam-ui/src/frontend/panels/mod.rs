//! Panel modules (M5 plan Task 10): each panel reads `&UiViewModel` +
//! `&StringTable` and emits [`crate::app::command::UiCommand`]s — panels
//! never touch the pipeline.
//!
//! Task 1 stubs: intentionally empty (YAGNI).

pub mod diagnostics_drawer;
pub mod host_banner;
pub mod inspector;
pub mod layers_rail;
pub mod menu_bar;
pub mod viewport_stage;
