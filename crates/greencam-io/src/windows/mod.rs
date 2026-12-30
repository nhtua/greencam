//! Windows host backends (M8/M9 spec §5–§8): Media Foundation capture,
//! ConsentStore camera permission probe, Dependencies Installer, and
//! Win32 desktop-shell / subprocess helpers.
//!
//! Reached only through the OS-blind facades in `host.rs` and `shell.rs`.
//! Every `unsafe` block here carries a `// SAFETY:` line, and every COM
//! callback runs inside `catch_unwind` (spec §2.1). Pure mapping tables
//! live outside this module (`mf_map.rs`) so their tests run on every OS
//! (spec §4.1).

pub(crate) mod capture;
#[cfg(feature = "sink-mf-vcam")]
pub(crate) mod mf_output;
pub(crate) mod permission;
pub(crate) mod setup_helper;
pub(crate) mod shell;
#[cfg(feature = "desktop-shell")]
pub(crate) mod tray;
