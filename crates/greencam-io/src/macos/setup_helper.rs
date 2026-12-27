//! macOS Dependencies Installer and runtime lookups (M8 spec §7.1, §7.3, §7.4).
//!
//! The recipe, constants, and lookup order live in the OS-blind
//! [`crate::setup_helper::macos_recipe`] so their tests run on every OS; this
//! module only probes the machine and runs the script. Nothing here elevates:
//! the ONNX Runtime archive installs into the user's data folder, Homebrew
//! refuses root, and the venv is per user.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use greencam_core::HostPlatform;

use crate::python_tools::{
    bootstrap_python_tools, onnxsim_venv_dir, python_has_venv, python_tools_ready,
};
use crate::setup_helper::{
    build_install_script, macos_recipe, parse_brew_progress, stream_command, SetupEvent,
    SetupResult, SystemDepsReport,
};

/// Output lines kept for a failure message.
const FAILURE_TAIL_LINES: usize = 8;

/// Trimmed stdout of an absolute system tool; empty on any failure.
fn tool_output(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default()
}

fn command_line_tools_installed() -> bool {
    Command::new("/usr/bin/xcode-select")
        .arg("-p")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// `ORT_HOME` for this user (spec §7.1), or `None` when `HOME` is unset.
fn ort_home() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(macos_recipe::ort_home(&macos_recipe::app_data_dir(
        Path::new(&home),
    )))
}

fn homebrew() -> Option<PathBuf> {
    macos_recipe::homebrew_path(macos_recipe::is_executable)
}

/// Base Python 3 with `venv` + `ensurepip` for the diagnosis, the venv
/// step, and the [`python3_path`] tail: Homebrew `python3`, then
/// `/usr/bin/python3` only when the Command Line Tools are installed (running
/// the stub otherwise opens the install dialog).
fn base_python3() -> Option<PathBuf> {
    macos_recipe::base_python3(
        |p| macos_recipe::is_executable(p) && python_has_venv(p),
        command_line_tools_installed,
    )
}

/// Diagnoses macOS dependencies (spec §7.3): Homebrew (absolute paths), ONNX
/// Runtime ([`onnxruntime_library_path`]), Python 3 with `venv` +
/// `ensurepip`, and the shared ONNX tools venv. No virtual camera until M10.
pub(crate) fn diagnose_system_deps() -> SystemDepsReport {
    let python = base_python3();
    let darwin = tool_output("/usr/bin/uname", &["-r"]);
    let arch = tool_output("/usr/bin/uname", &["-m"]);
    SystemDepsReport {
        os_label: macos_recipe::os_label(
            &tool_output("/usr/bin/sw_vers", &["-productVersion"]),
            &arch,
        ),
        vcam_required: false,
        recipe_available: macos_recipe::recipe_available(&arch),
        package_manager_ready: homebrew().is_some(),
        kernel_release: if darwin.is_empty() {
            darwin
        } else {
            format!("Darwin {darwin}")
        },
        onnxruntime_ready: onnxruntime_library_path().is_some(),
        python_ready: python.is_some(),
        python_tools_ready: python_tools_ready(python.as_deref()),
        ..SystemDepsReport::empty(HostPlatform::MacOs)
    }
}

/// Runs the user-initiated installer as the current user, streaming log and
/// progress events, and always ends with exactly one `SetupEvent::Finished`.
/// `password` is ignored: nothing on macOS elevates.
pub(crate) fn run_system_deps_setup_streaming(
    password: Option<String>, // rayloc:ignore
    on_event: impl FnMut(SetupEvent),
) {
    drop(password);
    run_for_report(&diagnose_system_deps(), on_event);
}

/// Runs the recipe for `report` (split out so the real-run test can force a
/// step while a Homebrew `onnxruntime` already satisfies the lookup).
fn run_for_report(report: &SystemDepsReport, mut on_event: impl FnMut(SetupEvent)) {
    let script = match build_install_script(report) {
        Ok(script) => script,
        Err(early) => {
            on_event(SetupEvent::Finished(early));
            return;
        }
    };

    let needs_python_tools = !report.python_tools_ready;
    if !script.is_empty() {
        on_event(SetupEvent::Progress {
            fraction: 0.05,
            stage: "Starting installer…".to_owned(),
        });
        let max_progress = if needs_python_tools { 0.70 } else { 0.98 };
        let mut last_fraction = 0.05f32;
        let mut tail: VecDeque<String> = VecDeque::with_capacity(FAILURE_TAIL_LINES);
        let mut cmd = Command::new("/bin/bash");
        cmd.args(["-euo", "pipefail", "-c", &script])
            .stdin(Stdio::null());
        let run = stream_command(&mut cmd, None, |_is_err, line| {
            if let Some((raw, stage)) = parse_brew_progress(&line) {
                let frac = 0.05 + raw * (max_progress - 0.05);
                if frac > last_fraction {
                    last_fraction = frac;
                    on_event(SetupEvent::Progress {
                        fraction: frac,
                        stage: stage.to_owned(),
                    });
                }
            }
            if tail.len() == FAILURE_TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(line.clone());
            on_event(SetupEvent::Log(line));
        });
        match run {
            Ok((status, _)) if status.success() => {}
            Ok((status, _)) => {
                on_event(SetupEvent::Finished(SetupResult::Failed {
                    message: format!(
                        "System setup failed ({status}):\n{}",
                        Vec::from(tail).join("\n")
                    ),
                }));
                return;
            }
            Err(message) => {
                on_event(SetupEvent::Finished(SetupResult::Failed { message }));
                return;
            }
        }
    }

    if needs_python_tools {
        let Some(python) = base_python3() else {
            let message = if homebrew().is_none() {
                "Python 3 is missing and Homebrew is not installed. Install Homebrew from https://brew.sh, click Re-check, then Install again."
            } else {
                "Python 3 with venv/ensurepip was not found after the install. Click Re-check, then Install again."
            };
            on_event(SetupEvent::Finished(SetupResult::Failed {
                message: message.to_owned(),
            }));
            return;
        };
        let base_progress = if script.is_empty() { 0.10 } else { 0.72 };
        if let Err(message) = bootstrap_python_tools(&python, base_progress, &mut on_event) {
            on_event(SetupEvent::Finished(SetupResult::Failed { message }));
            return;
        }
    }

    on_event(SetupEvent::Progress {
        fraction: 1.0,
        stage: "Done".to_owned(),
    });
    on_event(SetupEvent::Finished(SetupResult::Installed {
        message: "System dependencies installed successfully.".to_owned(),
    }));
}

/// Runs the installer to completion without streaming.
pub(crate) fn run_system_deps_setup() -> SetupResult {
    let mut final_res = SetupResult::Failed {
        message: "Setup did not report a result.".to_owned(),
    };
    run_system_deps_setup_streaming(None, |ev| {
        if let SetupEvent::Finished(res) = ev {
            final_res = res;
        }
    });
    final_res
}

/// `libonnxruntime.dylib` location (spec §7.4): `ORT_DYLIB_PATH` if a file,
/// `$ORT_HOME/lib`, then the Homebrew prefixes.
pub(crate) fn onnxruntime_library_path() -> Option<PathBuf> {
    let env = std::env::var_os("ORT_DYLIB_PATH").map(PathBuf::from);
    macos_recipe::onnxruntime_library_path(env.as_deref(), ort_home().as_deref(), Path::is_file)
}

/// Python 3 interpreter for the Model Manager (spec §7.4): the onnxsim venv
/// `bin/python`, then [`base_python3`].
pub(crate) fn python3_path() -> Option<PathBuf> {
    crate::setup_helper::python3_lookup(
        onnxsim_venv_dir().as_deref(),
        macos_recipe::is_executable,
        base_python3,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real lookup on this Mac (M8 plan Task 16): prints the interpreter the
    /// Model Manager would use and checks it runs. Needs a venv, Homebrew
    /// Python, or the Command Line Tools. Run with
    /// `cargo test -p greencam-io --all-features --lib python3_path_real_lookup -- --ignored --nocapture`.
    #[test]
    #[ignore = "depends on this machine's Python installs"]
    fn python3_path_real_lookup() {
        let python = python3_path().expect("no Python 3 found");
        println!("python3_path() = {}", python.display());
        assert!(crate::python_tools::python_imports_ok(
            &python,
            "import sys"
        ));
    }

    /// Real-run acceptance (M8 plan Task 15): with the ONNX Runtime folder
    /// moved aside, the runner downloads, verifies, extracts, and the lookup
    /// finds `$ORT_HOME/lib`. The report is forced to `onnxruntime_ready =
    /// false` because a Homebrew `onnxruntime` also satisfies the lookup.
    /// Needs network; it moves
    /// `~/Library/Application Support/com.greencam.GreenCam/runtime/onnxruntime-1.32.0`
    /// to a sibling name and always moves it back. Run with
    /// `cargo test -p greencam-io --all-features --lib macos_installer_real_run -- --ignored --nocapture`.
    #[test]
    #[ignore = "network + moves the user's ONNX Runtime folder aside; run manually"]
    fn macos_installer_real_run() {
        let home = ort_home().expect("HOME");
        let aside = home.with_file_name(format!(
            "onnxruntime-{}.task15-aside",
            macos_recipe::ORT_VERSION
        ));
        let had_existing = home.exists();
        if had_existing {
            assert!(!aside.exists(), "{} already exists", aside.display());
            std::fs::rename(&home, &aside).expect("move ORT_HOME aside");
        }

        let outcome = std::panic::catch_unwind(|| {
            let report = SystemDepsReport {
                onnxruntime_ready: false,
                ..diagnose_system_deps()
            };
            println!("forced report: {report:?}");
            let mut events = Vec::new();
            run_for_report(&report, |ev| {
                println!("{ev:?}");
                events.push(ev);
            });
            let found = macos_recipe::onnxruntime_library_path(None, Some(&home), Path::is_file);
            (events, found)
        });
        if had_existing {
            let _ = std::fs::remove_dir_all(&home);
            std::fs::rename(&aside, &home).expect("restore ORT_HOME");
        }
        let (events, found) = outcome.expect("installer run panicked");

        assert_eq!(
            found,
            Some(home.join("lib").join(macos_recipe::ORT_LIB_NAME)),
            "lookup must find the freshly installed $ORT_HOME library"
        );
        let logs: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                SetupEvent::Log(l) => Some(l.as_str()),
                _ => None,
            })
            .collect();
        for mark in [
            macos_recipe::MARK_DOWNLOAD,
            macos_recipe::MARK_VERIFY,
            macos_recipe::MARK_EXTRACT,
            macos_recipe::MARK_DONE,
        ] {
            assert!(logs.iter().any(|l| l.starts_with(mark)), "missing {mark}");
        }
        assert!(events
            .iter()
            .any(|e| matches!(e, SetupEvent::Progress { .. })));
        assert!(matches!(
            events.last(),
            Some(SetupEvent::Finished(SetupResult::Installed { .. }))
        ));
    }
}
