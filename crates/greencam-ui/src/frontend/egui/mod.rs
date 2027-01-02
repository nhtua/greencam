//! egui frontend wiring (M5 plan Tasks 8b/9/10/11):
//! [`renderer`] (`EguiWgpu31Renderer` — the in-house egui 0.35 ↔ wgpu 31.0.1
//! renderer, no egui-wgpu, M5 spec §2), [`theme`] (WCAG-verified Studio Dark
//! tokens), [`window`] state, and — from Task 11 — `EguiAppRunner` (the winit
//! event loop).
//!
//! The renderer's WGSL lives in `shaders/egui_ui.wgsl` and is compiled into
//! the binary by `include_str!` inside [`renderer`] — it is deliberately not
//! a module of its own.

pub mod panels;
pub mod preview_window;
pub mod renderer;
pub mod theme;
pub mod widgets;
pub mod window;
