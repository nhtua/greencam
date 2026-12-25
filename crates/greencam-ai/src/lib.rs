//! Demand-driven multi-capability AI inference plane and Model Manager (`greencam-ai`).
//!
//! Strictly depends on `greencam-core` only within the workspace: zero `wgpu` types and zero
//! OS-conditional compilation (EP choice is runtime data per `AM-28` / `AM-29`).

pub mod adapters;
pub mod catalog;
pub mod channel;
pub mod ema;
pub mod engine;
pub mod ep;
pub mod manager;
pub mod preprocess;
pub mod scheduler;
pub mod silhouette;
