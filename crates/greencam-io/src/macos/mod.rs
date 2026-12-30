//! macOS host backends (M8 spec §5–§7): AVFoundation capture, camera
//! permission probe, Dependencies Installer, and the AppKit desktop shell.
//!
//! Reached only through the OS-blind facades in `host.rs` and `shell.rs`.
//! Every `unsafe` block here carries a `// SAFETY:` line, and every
//! Objective-C delegate or callback body runs inside `catch_unwind`
//! (spec §2.1). Pure mapping tables live outside this module so their tests
//! run on every OS (spec §4.1).

pub(crate) mod capture;
pub(crate) mod permission;
pub(crate) mod setup_helper;
#[cfg(feature = "desktop-shell")]
pub(crate) mod shell;
#[cfg(feature = "desktop-shell")]
pub(crate) mod tray;
