//! Shared user-space Python tooling (M8 spec §4.1, §7.3): the onnxsim venv
//! directory, `import` probes, and venv bootstrap used by the Dependencies
//! Installer on every OS. The venv path is
//! `${XDG_CACHE_HOME:-$HOME/.cache}/greencam/onnxsim-venv` on every OS, the
//! same path `scripts/simplify-onnx-model.py` and the bootstrap scripts use.
//!
//! Callers pass the base interpreter (`python3` on Linux, an absolute
//! Homebrew or system path on macOS), so this module stays OS-blind. Its only
//! cfg is the lint allowance below: builds without an installer backend
//! (Windows, macOS without `backend-macos`) have no caller.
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

/// Resolves the shared `onnxsim` venv directory from `XDG_CACHE_HOME` / `HOME`.
#[must_use]
pub(crate) fn onnxsim_venv_dir() -> Option<PathBuf> {
    venv_dir_from(
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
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

/// `true` when `onnx` and `onnxsim` import from the onnxsim venv, or from
/// `fallback` (the base interpreter) when given.
pub(crate) fn python_tools_ready(fallback: Option<&Path>) -> bool {
    if let Some(venv_dir) = onnxsim_venv_dir() {
        let venv_python = venv_dir.join("bin").join("python");
        if venv_python.is_file() && python_imports_ok(&venv_python, "import onnx, onnxsim") {
            return true;
        }
    }
    fallback.is_some_and(|py| python_imports_ok(py, "import onnx, onnxsim"))
}

/// Creates (or rebuilds) the onnxsim venv with `python` and installs `onnx`
/// and `onnxsim`, unprivileged, streaming progress from `base_progress` to
/// 0.98. The venv is rebuilt with `--clear` whenever its interpreter or `pip`
/// is missing: a Homebrew Python minor upgrade leaves `bin/python` dangling.
pub(crate) fn bootstrap_python_tools(
    python: &Path,
    base_progress: f32,
    on_event: &mut impl FnMut(SetupEvent),
) -> Result<(), String> {
    if python_tools_ready(Some(python)) {
        return Ok(());
    }
    if !python_has_venv(python) {
        return Err(format!(
            "Python 3 with venv/ensurepip is not available ({}). Install python3 and python3-venv (macOS: brew install python), then retry.",
            python.display()
        ));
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
        let mut venv_cmd = Command::new(python);
        venv_cmd
            .args(["-m", "venv", "--clear"])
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

#[cfg(test)]
mod tests {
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
}
