//! Shared user-space Python tooling (M8 spec §4.1, §7.3, Windows §8.4): the
//! onnxsim venv directory, `import` probes, and venv bootstrap used by the
//! Dependencies Installer on every OS. The venv path is
//! `%LOCALAPPDATA%\greencam\GreenCam\cache\onnxsim-venv` on Windows (matching
//! `directories::ProjectDirs::cache_dir(APP_DIRS_ID)`) and
//! `${XDG_CACHE_HOME:-$HOME/.cache}/greencam/onnxsim-venv` on Unix, the same
//! path `scripts/simplify-onnx-model.py` and the bootstrap scripts use.
//!
//! Callers pass the base interpreter (`python3` on Linux, an absolute
//! Homebrew or system path on macOS, or resolved `python.exe` on Windows), so
//! this module stays mostly OS-blind. Its only cfg is the lint allowance below:
//! builds without an installer backend (Windows without `backend-windows`,
//! macOS without `backend-macos`) have no caller.
#![cfg_attr(
    not(any(
        target_os = "linux",
        all(target_os = "macos", feature = "backend-macos")
    )),
    allow(dead_code)
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::setup_helper::{stream_command, SetupEvent};

/// Resolves the shared `onnxsim` venv directory:
/// `%LOCALAPPDATA%\greencam\GreenCam\cache\onnxsim-venv` on Windows (falling
/// back to `XDG_CACHE_HOME` / `HOME/.cache`), and
/// `${XDG_CACHE_HOME:-$HOME/.cache}/greencam/onnxsim-venv` on Unix.
#[must_use]
pub(crate) fn onnxsim_venv_dir() -> Option<PathBuf> {
    onnxsim_venv_dir_for(
        cfg!(windows),
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn onnxsim_venv_dir_for(
    is_windows: bool,
    local_app_data: Option<PathBuf>,
    xdg_cache: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    if is_windows {
        if let Some(local) = local_app_data.filter(|p| !p.as_os_str().is_empty()) {
            let (_qualifier, organization, application) = greencam_core::APP_DIRS_ID;
            return Some(
                local
                    .join(organization)
                    .join(application)
                    .join("cache")
                    .join("onnxsim-venv"),
            );
        }
    }
    venv_dir_from(xdg_cache, home)
}

fn venv_dir_from(xdg_cache: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    let cache = xdg_cache
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            home.filter(|p| !p.as_os_str().is_empty())
                .map(|h| h.join(".cache"))
        })?;
    Some(cache.join("greencam").join("onnxsim-venv"))
}

fn venv_python_path(venv_dir: &Path, is_windows: bool) -> PathBuf {
    if is_windows {
        venv_dir.join("Scripts").join("python.exe")
    } else {
        venv_dir.join("bin").join("python")
    }
}

fn pip_install_command(venv_python: &Path) -> Command {
    let mut cmd = Command::new(venv_python);
    cmd.args([
        "-m",
        "pip",
        "install",
        "--upgrade",
        "pip",
        "onnx",
        "onnxsim",
    ])
    .env("PYTHONUNBUFFERED", "1")
    .stdin(Stdio::null());
    cmd
}

/// `true` when `python -c <imports>` exits 0.
pub(crate) fn python_imports_ok(python: &Path, imports: &str) -> bool {
    Command::new(python)
        .args(["-c", imports])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// `true` when `python` has stdlib `venv` and `ensurepip`.
pub(crate) fn python_has_venv(python: &Path) -> bool {
    python_imports_ok(python, "import venv, ensurepip")
}

/// `true` when `onnx` and `onnxsim` import from `venv_dir`, or from
/// `fallback` (the base interpreter) when given.
pub(crate) fn python_tools_ready_in(venv_dir: Option<&Path>, fallback: Option<&Path>) -> bool {
    if let Some(venv_dir) = venv_dir {
        let venv_python = venv_python_path(venv_dir, cfg!(windows));
        if venv_python.is_file() && python_imports_ok(&venv_python, "import onnx, onnxsim") {
            return true;
        }
    }
    fallback.is_some_and(|py| python_imports_ok(py, "import onnx, onnxsim"))
}

/// `true` when `onnx` and `onnxsim` import from the default onnxsim venv, or
/// from `fallback` (the base interpreter) when given.
pub(crate) fn python_tools_ready(fallback: Option<&Path>) -> bool {
    python_tools_ready_in(onnxsim_venv_dir().as_deref(), fallback)
}

/// Creates (or rebuilds) the default onnxsim venv with `python` and installs
/// `onnx` and `onnxsim`, unprivileged, streaming progress from `base_progress`
/// to 0.98.
pub(crate) fn bootstrap_python_tools(
    python: &Path,
    base_progress: f32,
    on_event: &mut impl FnMut(SetupEvent),
) -> Result<(), String> {
    let Some(venv_dir) = onnxsim_venv_dir() else {
        if python_tools_ready_in(None, Some(python)) {
            return Ok(());
        }
        if !python_has_venv(python) {
            return Err(format!(
                "Python 3 with venv/ensurepip is not available ({}). Install python3 and python3-venv (macOS: brew install python), then retry.",
                python.display()
            ));
        }
        return Err(
            "Cannot determine cache directory for onnxsim-venv (LOCALAPPDATA/HOME/XDG_CACHE_HOME unset)."
                .to_owned(),
        );
    };
    bootstrap_python_tools_in(&venv_dir, python, base_progress, on_event)
}

/// Creates (or rebuilds) `venv_dir` with `python` and installs `onnx` and
/// `onnxsim` via `<venv_python> -m pip`, unprivileged, streaming progress from
/// `base_progress` to 0.98. The venv is rebuilt with `--clear` whenever its
/// interpreter or `pip` module is missing (a Homebrew Python minor upgrade
/// leaves `bin/python` dangling).
pub(crate) fn bootstrap_python_tools_in(
    venv_dir: &Path,
    python: &Path,
    base_progress: f32,
    on_event: &mut impl FnMut(SetupEvent),
) -> Result<(), String> {
    if python_tools_ready_in(Some(venv_dir), Some(python)) {
        return Ok(());
    }
    if !python_has_venv(python) {
        return Err(format!(
            "Python 3 with venv/ensurepip is not available ({}). Install python3 and python3-venv (macOS: brew install python), then retry.",
            python.display()
        ));
    }
    let venv_python = venv_python_path(venv_dir, cfg!(windows));
    let span = (0.98 - base_progress).max(0.05);

    if let Some(parent) = venv_dir.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Failed to create {}: {err}", parent.display()))?;
    }

    if !venv_python.is_file() || !python_imports_ok(&venv_python, "import pip") {
        on_event(SetupEvent::Progress {
            fraction: base_progress,
            stage: "Creating Python virtual environment (onnxsim-venv)…".to_owned(),
        });
        on_event(SetupEvent::Log(format!(
            "Creating user-space virtual environment at {}…",
            venv_dir.display()
        )));
        let mut venv_cmd = Command::new(python);
        venv_cmd
            .args(["-m", "venv", "--clear"])
            .arg(venv_dir)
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
    let mut pip_cmd = pip_install_command(&venv_python);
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

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    #[test]
    fn venv_dir_prefers_xdg_cache_then_home_cache() {
        assert_eq!(
            venv_dir_from(Some("/x".into()), Some("/h".into())),
            Some(PathBuf::from("/x/greencam/onnxsim-venv"))
        );
        assert_eq!(
            venv_dir_from(Some(PathBuf::new()), Some("/h".into())),
            Some(PathBuf::from("/h/.cache/greencam/onnxsim-venv"))
        );
        assert_eq!(venv_dir_from(None, None), None);
    }

    #[test]
    fn venv_dir_uses_windows_localappdata_d7_layout_and_falls_back() {
        let local = PathBuf::from(r"C:\Users\u\AppData\Local");
        assert_eq!(
            onnxsim_venv_dir_for(
                true,
                Some(local.clone()),
                Some("/x".into()),
                Some("/h".into())
            ),
            Some(
                local
                    .join("greencam")
                    .join("GreenCam")
                    .join("cache")
                    .join("onnxsim-venv")
            )
        );
        assert_eq!(
            onnxsim_venv_dir_for(true, Some(PathBuf::new()), None, Some("/h".into())),
            Some(
                PathBuf::from("/h")
                    .join(".cache")
                    .join("greencam")
                    .join("onnxsim-venv")
            )
        );
        assert_eq!(
            onnxsim_venv_dir_for(false, Some(local), Some("/x".into()), Some("/h".into())),
            Some(PathBuf::from("/x").join("greencam").join("onnxsim-venv"))
        );
    }

    #[test]
    fn venv_python_path_matches_platform_layout() {
        let dir = Path::new("onnxsim-venv");
        assert_eq!(
            venv_python_path(dir, true),
            dir.join("Scripts").join("python.exe")
        );
        assert_eq!(venv_python_path(dir, false), dir.join("bin").join("python"));
    }

    #[test]
    fn pip_install_command_uses_python_dash_m_pip() {
        let python = Path::new("onnxsim-venv").join("Scripts").join("python.exe");
        let cmd = pip_install_command(&python);
        assert_eq!(cmd.get_program(), python.as_os_str());
        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(
            args,
            [
                OsStr::new("-m"),
                OsStr::new("pip"),
                OsStr::new("install"),
                OsStr::new("--upgrade"),
                OsStr::new("pip"),
                OsStr::new("onnx"),
                OsStr::new("onnxsim"),
            ]
        );
    }
}
