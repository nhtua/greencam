//! Linux system dependency diagnosis and privileged OS installer. The
//! user-space Python ONNX tooling bootstrap is shared (`crate::python_tools`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use greencam_core::HostPlatform;

use crate::python_tools::{bootstrap_python_tools, python_has_venv};
use crate::setup_helper::{
    build_install_script, linux_os_label, linux_recipe_available, parse_os_release,
    parse_pacman_progress, select_gpu_vendor, stream_command, SetupEvent, SetupResult,
    SystemDepsReport,
};

/// Linux base interpreter: `python3` on `PATH` (spec §7.4, Linux row).
const LINUX_PYTHON: &str = "python3";

const ORT_SEARCH_DIRS: [&str; 4] = [
    "/usr/lib",
    "/usr/lib64",
    "/usr/local/lib",
    "/usr/lib/x86_64-linux-gnu",
];

/// Returns `true` when `pkexec` is available on the host to display a polkit password prompt.
#[must_use]
pub fn pkexec_available() -> bool {
    binary_available("/usr/bin/pkexec", "pkexec")
}

/// Returns `true` when `sudo` is available on the host for in-window password elevation.
#[must_use]
pub fn sudo_available() -> bool {
    binary_available("/usr/bin/sudo", "sudo")
}

fn binary_available(abs: &str, name: &str) -> bool {
    if Path::new(abs).is_file() {
        return true;
    }
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

/// Returns `true` when `libonnxruntime.so` is present via `ORT_DYLIB_PATH` or standard lib dirs.
#[must_use]
pub fn onnxruntime_installed() -> bool {
    onnxruntime_library_path().is_some()
}

/// Resolves `libonnxruntime.so`: `ORT_DYLIB_PATH` when it names a file, else
/// the first of [`ORT_SEARCH_DIRS`] that holds it (spec §7.4, Linux row).
#[must_use]
pub fn onnxruntime_library_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ORT_DYLIB_PATH").filter(|v| !v.is_empty()) {
        if Path::new(&p).is_file() {
            return Some(PathBuf::from(p));
        }
    }
    ORT_SEARCH_DIRS
        .iter()
        .map(|dir| Path::new(dir).join("libonnxruntime.so"))
        .find(|path| path.exists())
}

/// Returns `true` when `python3` is available with stdlib `venv` and `ensurepip`.
#[must_use]
pub fn python_ready() -> bool {
    python_has_venv(Path::new(LINUX_PYTHON))
}

/// Returns `true` when `onnx` and `onnxsim` are importable from `onnxsim-venv` or `python3`.
#[must_use]
pub fn python_tools_ready() -> bool {
    crate::python_tools::python_tools_ready(Some(Path::new(LINUX_PYTHON)))
}

fn read_kernel_release() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

fn detect_gpu_vendor() -> crate::setup_helper::GpuVendor {
    let mut ids = Vec::new();
    if let Ok(entries) = fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if !name_str.starts_with("card") || name_str.contains('-') {
                continue;
            }
            let vendor_path = entry.path().join("device/vendor");
            if let Ok(content) = fs::read_to_string(vendor_path) {
                ids.push(content);
            }
        }
    }
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    select_gpu_vendor(&refs)
}

#[cfg(feature = "backend-linux")]
fn v4l2loopback_ready() -> bool {
    super::enumerate_output_devices()
        .iter()
        .any(|dev| dev.driver.eq_ignore_ascii_case("v4l2 loopback"))
}

#[cfg(not(feature = "backend-linux"))]
fn v4l2loopback_ready() -> bool {
    false
}

/// Diagnoses Linux distribution, kernel, GPU vendor, `v4l2loopback`, `libonnxruntime.so`,
/// Python 3 (`venv`/`ensurepip`), `onnx`/`onnxsim`, and `pkexec`/`sudo`.
#[must_use]
pub fn diagnose_system_deps() -> SystemDepsReport {
    let os_release = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let (distro, distro_id) = parse_os_release(&os_release);
    let pkexec_available = pkexec_available();
    let sudo_available = sudo_available();
    let mut report = SystemDepsReport {
        platform: HostPlatform::Linux,
        os_label: linux_os_label(distro, &distro_id),
        vcam_required: true,
        recipe_available: false,
        package_manager_ready: pkexec_available || sudo_available,
        distro,
        distro_id,
        kernel_release: read_kernel_release(),
        gpu_vendor: detect_gpu_vendor(),
        v4l2loopback_ready: v4l2loopback_ready(),
        onnxruntime_ready: onnxruntime_installed(),
        python_ready: python_ready(),
        python_tools_ready: python_tools_ready(),
        pkexec_available,
        sudo_available,
    };
    report.recipe_available = linux_recipe_available(&report);
    report
}

/// Runs the OS-appropriate system dependency installer, streaming progress & log lines.
///
/// - When privileged OS packages are missing: elevates via `sudo -S -p ""` when
///   `password` is `Some(non-empty)` (piped over `stdin`, never logged, cleared
///   immediately) or falls back to `pkexec`.
/// - Always creates/populates the user-space `onnxsim-venv` **unprivileged** as the
///   current user so cache files are never root-owned.
pub fn run_system_deps_setup_streaming(
    password: Option<String>,
    mut on_event: impl FnMut(SetupEvent),
) {
    let report = diagnose_system_deps();
    let script = match build_install_script(&report) {
        Ok(script) => script,
        Err(early) => {
            on_event(SetupEvent::Finished(early));
            return;
        }
    };

    let ran_elevated = !script.is_empty();
    let needs_python_tools = !report.python_tools_ready;
    if ran_elevated {
        let pw = password.filter(|p| !p.is_empty());
        let use_sudo = pw.is_some();

        let mut cmd = if use_sudo {
            if !report.sudo_available {
                on_event(SetupEvent::Finished(SetupResult::Failed {
                    message: "sudo is not installed on this system.".to_owned(),
                }));
                return;
            }
            on_event(SetupEvent::Progress {
                fraction: 0.05,
                stage: "Authenticating with sudo…".to_owned(),
            });
            let mut c = Command::new("sudo");
            c.args(["-S", "-p", "", "sh", "-eu", "-c", &script])
                .stdin(Stdio::piped());
            c
        } else {
            if !report.pkexec_available {
                on_event(SetupEvent::Finished(SetupResult::Failed {
                    message: "No desktop password dialog (pkexec) found. Enter your password above and click Install Now.".to_owned(),
                }));
                return;
            }
            on_event(SetupEvent::Progress {
                fraction: 0.05,
                stage: "Waiting for administrator password…".to_owned(),
            });
            let mut c = Command::new("pkexec");
            c.args(["sh", "-eu", "-c", &script]).stdin(Stdio::null());
            c
        };

        let max_os_progress = if needs_python_tools { 0.70 } else { 0.98 };
        let mut last_fraction = 0.05f32;
        let run_res = stream_command(&mut cmd, pw, |_is_err, line| {
            if let Some((raw_frac, stage)) = parse_pacman_progress(&line) {
                let frac = 0.05 + raw_frac * (max_os_progress - 0.05);
                if frac > last_fraction {
                    last_fraction = frac;
                    on_event(SetupEvent::Progress {
                        fraction: frac,
                        stage: stage.to_owned(),
                    });
                }
            }
            on_event(SetupEvent::Log(line));
        });

        let (status, stderr_lines) = match run_res {
            Ok(pair) => pair,
            Err(message) => {
                on_event(SetupEvent::Finished(SetupResult::Failed { message }));
                return;
            }
        };

        if !status.success() {
            let joined_err = stderr_lines.join("\n");
            let lower_err = joined_err.to_ascii_lowercase();
            let result = if !use_sudo
                && (lower_err.contains("no authentication agent")
                    || lower_err.contains("no tty present")
                    || lower_err.contains("error executing command as another user"))
            {
                SetupResult::Failed {
                    message: "No desktop password popup (polkit agent) was detected. Enter your administrator password above and click Install Now.".to_owned(),
                }
            } else if use_sudo
                && (lower_err.contains("incorrect password")
                    || lower_err.contains("sorry, try again")
                    || lower_err.contains("authentication failure"))
            {
                SetupResult::Failed {
                    message: "Incorrect administrator password. Please try again.".to_owned(),
                }
            } else if !use_sudo && matches!(status.code(), Some(126 | 127)) {
                SetupResult::Cancelled
            } else if !joined_err.trim().is_empty() {
                SetupResult::Failed {
                    message: format!("System setup failed: {}", joined_err.trim()),
                }
            } else {
                SetupResult::Failed {
                    message: format!("System setup failed (exit status {status})."),
                }
            };
            on_event(SetupEvent::Finished(result));
            return;
        }
    } else {
        drop(password);
    }

    if !python_tools_ready() {
        let base_progress = if ran_elevated { 0.72 } else { 0.10 };
        if let Err(message) =
            bootstrap_python_tools(Path::new(LINUX_PYTHON), base_progress, &mut on_event)
        {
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

/// Convenience blocking wrapper around [`run_system_deps_setup_streaming`] using `pkexec`.
pub fn run_system_deps_setup() -> SetupResult {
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
