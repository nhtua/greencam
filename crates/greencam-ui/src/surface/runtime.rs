//! `AppRuntime` (M5 plan Task 3/8): owns the shared wgpu device/queue, the
//! [`crate::app::port::PipelinePort`], the app controller, and drives the
//! frame tick + TDR recovery path (`Err(RenderError::DeviceLost(_))` or
//! changed `device_generation` → rebuild, spec §6.6).
//!
//! Task 1 stub: intentionally empty (YAGNI).
