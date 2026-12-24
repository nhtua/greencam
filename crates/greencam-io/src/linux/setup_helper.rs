//! Linux system dependency diagnosis and `pkexec`-gated installer runner.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;

use crate::setup_helper::{
    build_install_script, parse_os_release, parse_pacman_progress, select_gpu_vendor, SetupEvent,
    SetupResult, SystemDepsReport,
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
    if let Some(p) = std::env::var_os("ORT_DYLIB_PATH").filter(|v| !v.is_empty()) {
        if Path::new(&p).is_file() {
            return true;
        }
    }
    ORT_SEARCH_DIRS
        .iter()
        .any(|dir| Path::new(dir).join("libonnxruntime.so").exists())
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

/// Diagnoses Linux distribution, kernel, GPU vendor, `v4l2loopback`, `libonnxruntime.so`, and `pkexec`.
#[must_use]
pub fn diagnose_system_deps() -> SystemDepsReport {
    let os_release = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let (distro, distro_id) = parse_os_release(&os_release);
    SystemDepsReport {
        distro,
        distro_id,
        kernel_release: read_kernel_release(),
        gpu_vendor: detect_gpu_vendor(),
        v4l2loopback_ready: v4l2loopback_ready(),
        onnxruntime_ready: onnxruntime_installed(),
        pkexec_available: pkexec_available(),
        sudo_available: sudo_available(),
    }
}

/// Runs the OS-appropriate system dependency installer, streaming progress & log lines.
///
/// - When `password` is `Some(non-empty)`, elevates via `sudo -S -p ""` piping the password
///   over `stdin` (never logged, never passed on argv, cleared immediately after writing).
/// - Otherwise falls back to `pkexec` (native polkit password dialog).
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
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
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
        c.args(["sh", "-eu", "-c", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    };

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            on_event(SetupEvent::Finished(SetupResult::Failed {
                message: format!("Failed to launch installer: {err}"),
            }));
            return;
        }
    };

    if let (Some(mut secret), Some(mut stdin)) = (pw, child.stdin.take()) {
        let write_res = stdin
            .write_all(secret.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush());
        secret.clear();
        drop(secret);
        drop(stdin);
        if let Err(err) = write_res {
            on_event(SetupEvent::Log(format!("stdin write warning: {err}")));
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
    let mut last_fraction = 0.05f32;
    for (is_err, line) in rx {
        if is_err {
            stderr_lines.push(line.clone());
        }
        if let Some((frac, stage)) = parse_pacman_progress(&line) {
            if frac > last_fraction {
                last_fraction = frac;
                on_event(SetupEvent::Progress {
                    fraction: frac,
                    stage: stage.to_owned(),
                });
            }
        }
        on_event(SetupEvent::Log(line));
    }

    if let Some(h) = out_handle {
        let _ = h.join();
    }
    if let Some(h) = err_handle {
        let _ = h.join();
    }

    let status = match child.wait() {
        Ok(s) => s,
        Err(err) => {
            on_event(SetupEvent::Finished(SetupResult::Failed {
                message: format!("Failed while waiting for installer: {err}"),
            }));
            return;
        }
    };

    if status.success() {
        on_event(SetupEvent::Progress {
            fraction: 1.0,
            stage: "Done".to_owned(),
        });
        on_event(SetupEvent::Finished(SetupResult::Installed {
            message: "System dependencies installed successfully.".to_owned(),
        }));
        return;
    }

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
