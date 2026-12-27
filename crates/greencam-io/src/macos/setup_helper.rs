//! macOS Dependencies Installer and runtime lookups (M8 spec §7.3–§7.4).
//!
//! Contract for M8 Task 15 (signatures are final; bodies are stubs):
//! * [`diagnose_system_deps`] — Homebrew (absolute paths), ONNX Runtime
//!   ([`onnxruntime_library_path`]), Python 3 ([`python3_path`] with `venv` +
//!   `ensurepip`), ONNX tools (shared `python_tools`); `vcam_required = false`,
//!   `recipe_available` = Homebrew found, `os_label` from `sw_vers` + `uname -m`.
//! * [`run_system_deps_setup_streaming`] / [`run_system_deps_setup`]:
//!   `<absolute brew> install …` through `/bin/bash -c`, never elevated;
//!   `password` is ignored on macOS.
//! * [`onnxruntime_library_path`], [`python3_path`]: lookup order in §7.4.

use std::path::PathBuf;

use greencam_core::HostPlatform;

use crate::setup_helper::{SetupEvent, SetupResult, SystemDepsReport};

const NOT_IMPLEMENTED: &str =
    "Automated dependency setup on macOS is not available in this build yet.";

/// Diagnoses macOS dependencies. Stub until Task 15: nothing ready, no recipe.
pub(crate) fn diagnose_system_deps() -> SystemDepsReport {
    SystemDepsReport {
        os_label: "macOS".to_owned(),
        ..SystemDepsReport::empty(HostPlatform::MacOs)
    }
}

/// Runs the user-initiated installer, streaming log and progress events, and
/// always ends with exactly one `SetupEvent::Finished`.
pub(crate) fn run_system_deps_setup_streaming(
    password: Option<String>, // rayloc:ignore
    mut on_event: impl FnMut(SetupEvent),
) {
    drop(password);
    on_event(SetupEvent::Finished(run_system_deps_setup()));
}

/// Runs the installer to completion without streaming.
pub(crate) fn run_system_deps_setup() -> SetupResult {
    SetupResult::Unsupported {
        message: NOT_IMPLEMENTED.to_owned(),
    }
}

/// `libonnxruntime.dylib` location (spec §7.4). Stub until Task 15: `None`.
pub(crate) fn onnxruntime_library_path() -> Option<PathBuf> {
    None
}

/// Python 3 interpreter for the Model Manager (spec §7.4). Stub until
/// Task 15/16: `None`.
pub(crate) fn python3_path() -> Option<PathBuf> {
    None
}
