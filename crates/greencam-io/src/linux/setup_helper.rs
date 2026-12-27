//! Linux system dependency diagnosis, privileged OS installer, and user-space
//! Python ONNX tooling bootstrap.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;

use greencam_core::HostPlatform;

use crate::setup_helper::{
    build_install_script, linux_os_label, linux_recipe_available, parse_os_release,
    parse_pacman_progress, select_gpu_vendor, SetupEvent, SetupResult, SystemDepsReport,
};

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

/// Resolves the shared `onnxsim` venv directory (`$XDG_CACHE_HOME/greencam/onnxsim-venv`
/// or `~/.cache/greencam/onnxsim-venv`), matching `scripts/simplify-onnx-model.py`.
#[must_use]
pub fn onnxsim_venv_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("greencam").join("onnxsim-venv"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".cache")
                .join("greencam")
                .join("onnxsim-venv")
        })
}

fn python_imports_ok(python: &Path, imports: &str) -> bool {
    Command::new(python)
        .args(["-c", imports])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Returns `true` when `python3` is available with stdlib `venv` and `ensurepip`.
#[must_use]
pub fn python_ready() -> bool {
    python_imports_ok(Path::new("python3"), "import venv, ensurepip")
}

/// Returns `true` when `onnx` and `onnxsim` are importable from `onnxsim-venv` or `python3`.
#[must_use]
pub fn python_tools_ready() -> bool {
    if let Some(venv_dir) = onnxsim_venv_dir() {
        let venv_python = venv_dir.join("bin").join("python");
        if venv_python.is_file() && python_imports_ok(&venv_python, "import onnx, onnxsim") {
            return true;
        }
    }
    python_imports_ok(Path::new("python3"), "import onnx, onnxsim")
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

fn stream_command(
    cmd: &mut Command,
    secret: Option<String>,
    mut on_line: impl FnMut(bool, String),
) -> Result<(ExitStatus, Vec<String>), String> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Failed to launch installer: {err}"))?;

    if let (Some(mut secret), Some(mut stdin)) = (secret, child.stdin.take()) {
        let write_res = stdin
            .write_all(secret.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush());
        secret.clear();
        drop(secret);
        drop(stdin);
        if let Err(err) = write_res {
            on_line(true, format!("stdin write warning: {err}"));
        }
    }

    let (tx, rx) = mpsc::channel::<(bool, String)>();
    let out_handle = child.stdout.take().map(|stdout| {
        let tx = tx.clone();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send((false, line)).is_err() {
                    break;
                }
            }
        })
    });
    let err_handle = child.stderr.take().map(|stderr| {
        let tx = tx.clone();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if tx.send((true, line)).is_err() {
                    break;
                }
            }
        })
    });
    drop(tx);

    let mut stderr_lines: Vec<String> = Vec::new();
    for (is_err, line) in rx {
        if is_err {
            stderr_lines.push(line.clone());
        }
        on_line(is_err, line);
    }

    if let Some(h) = out_handle {
        let _ = h.join();
    }
    if let Some(h) = err_handle {
        let _ = h.join();
    }

    let status = child
        .wait()
        .map_err(|err| format!("Failed while waiting for installer: {err}"))?;
    Ok((status, stderr_lines))
}

fn bootstrap_python_tools(
    base_progress: f32,
    on_event: &mut impl FnMut(SetupEvent),
) -> Result<(), String> {
    if python_tools_ready() {
        return Ok(());
    }
    if !python_ready() {
        return Err(
            "Python 3 with venv/ensurepip is not available. Install python3 and python3-venv, then retry."
                .to_owned(),
        );
    }
    let venv_dir = onnxsim_venv_dir().ok_or_else(|| {
        "Cannot determine cache directory for onnxsim-venv (HOME/XDG_CACHE_HOME unset).".to_owned()
    })?;
    let venv_python = venv_dir.join("bin").join("python");
    let venv_pip = venv_dir.join("bin").join("pip");
    let span = (0.98 - base_progress).max(0.05);

    if let Some(parent) = venv_dir.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Failed to create {}: {err}", parent.display()))?;
    }

    if !venv_python.is_file() || !venv_pip.is_file() {
        on_event(SetupEvent::Progress {
            fraction: base_progress,
            stage: "Creating Python virtual environment (onnxsim-venv)…".to_owned(),
        });
        on_event(SetupEvent::Log(format!(
            "Creating user-space virtual environment at {}…",
            venv_dir.display()
        )));
        let mut venv_cmd = Command::new("python3");
        venv_cmd
            .args(["-m", "venv"])
            .arg(&venv_dir)
            .stdin(Stdio::null());
        let (status, stderr_lines) = stream_command(&mut venv_cmd, None, |_is_err, line| {
            on_event(SetupEvent::Log(line));
        })?;
        if !status.success() {
            let detail = stderr_lines.join("\n");
            return Err(if detail.trim().is_empty() {
                format!("Failed to create venv (exit status {status}).")
            } else {
                format!("Failed to create venv: {}", detail.trim())
            });
        }
    }

    let pip_start = base_progress + span * 0.35;
    on_event(SetupEvent::Progress {
        fraction: pip_start,
        stage: "Installing onnx and onnxsim…".to_owned(),
    });
    on_event(SetupEvent::Log(format!(
        "Installing onnx and onnxsim into {}…",
        venv_dir.display()
    )));
    let mut pip_cmd = Command::new(&venv_pip);
    pip_cmd
        .args(["install", "--upgrade", "pip", "onnx", "onnxsim"])
        .env("PYTHONUNBUFFERED", "1")
        .stdin(Stdio::null());
    let mut last_fraction = pip_start;
    let (status, stderr_lines) = stream_command(&mut pip_cmd, None, |_is_err, line| {
        let lower = line.to_ascii_lowercase();
        let bump = if lower.contains("installing collected packages") {
            Some((base_progress + span * 0.80, "Installing onnx and onnxsim…"))
        } else if lower.contains("downloading ") {
            Some((base_progress + span * 0.55, "Downloading Python packages…"))
        } else if lower.contains("successfully installed") {
            Some((base_progress + span * 0.92, "Verifying onnx and onnxsim…"))
        } else {
            None
        };
        if let Some((frac, stage)) = bump {
            if frac > last_fraction {
                last_fraction = frac;
                on_event(SetupEvent::Progress {
                    fraction: frac,
                    stage: stage.to_owned(),
                });
            }
        }
        on_event(SetupEvent::Log(line));
    })?;
    if !status.success() {
        let detail = stderr_lines.join("\n");
        return Err(if detail.trim().is_empty() {
            format!("pip install failed (exit status {status}).")
        } else {
            format!("pip install failed: {}", detail.trim())
        });
    }

    if !python_imports_ok(&venv_python, "import onnx, onnxsim") {
        return Err(format!(
            "onnx and onnxsim could not be imported from {} after install.",
            venv_python.display()
        ));
    }
    on_event(SetupEvent::Log(
        "ONNX tools ready (onnx/onnxsim). Optional .pth/.safetensors exports install PyTorch on demand in Model Manager."
            .to_owned(),
    ));
    Ok(())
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
        if let Err(message) = bootstrap_python_tools(base_progress, &mut on_event) {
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
