//! egui frontend wiring (M5 plan Tasks 9/10): `EguiAppRunner` (winit event
//! loop, Task 11), `EguiWgpu31Renderer` (in-house egui 0.35 ↔ wgpu 31.0.1
//! renderer — no egui-wgpu, M5 spec §2), theme, and window state.
//!
//! Task 1 stubs: intentionally empty (YAGNI).

pub mod renderer;
pub mod theme;
pub mod window;
