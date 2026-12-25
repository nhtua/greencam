//! GreenCam v2 Tier-1 declarative plugin crate: frozen plugin state, strict
//! manifest validation, and (Wave A) load-time WGSL lint and uniform packing.
//! OS-blind: no target_os cfgs here; platform code lives only in `greencam-io`.

pub mod catalog;
pub mod host;
pub mod lint;
pub mod manager;
pub mod manifest;
pub mod state;
pub mod uniform;
pub mod wasm_runtime;

// Flat top-level re-exports of the M4 Task 6 host API (spec.md §5.5).
pub use crate::host::{LoadedPlugin, PluginHost, PluginRegistry, PreparedLayer};
