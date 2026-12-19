//! GreenCam v2 Tier-1 declarative plugin crate: frozen plugin state, strict
//! manifest validation, and (Wave A) load-time WGSL lint and uniform packing.
//! OS-blind: no target_os cfgs here; platform code lives only in `greencam-io`.

pub mod host;
pub mod lint;
pub mod manifest;
pub mod state;
pub mod uniform;
