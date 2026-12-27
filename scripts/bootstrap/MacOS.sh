#!/usr/bin/env bash
# GreenCam developer bootstrap — macOS (Apple silicon).
#
# One command to install every dependency a developer needs to build, test, and QA
# GreenCam on macOS, then verify it (M8 spec §7.2, docs/modules/m8-for-macos/spec.md):
#   Command Line Tools   compiler, linker, SDK (xcode-select)
#   Homebrew             only for Python; never runs as root
#   rustup + cargo       toolchain, plus the wasm32-unknown-unknown target (Tier-2 plugins)
#   ONNX Runtime         Microsoft release archive into ORT_HOME, SHA-256 checked (spec §7.1)
#   python3 + venv       Homebrew python; onnx + onnxsim venv for the Model Manager scripts
#
# Not installed: nasm, v4l2loopback, PipeWire, virtual-camera tooling (macOS has none until M10;
# dev builds use the in-app preview).
#
# Never uses sudo. The macOS section of the decision record lists the same steps:
#   docs/decisions/2026-12-18-virtual-camera-setup-helper.md
# ORT_VERSION, ORT_URL, ORT_SHA256 must equal the pub consts in
# crates/greencam-io/src/macos/setup_helper.rs (a unit test checks them).
#
# Usage:
#   scripts/bootstrap/MacOS.sh
set -euo pipefail

ORT_VERSION="1.32.0"
ORT_URL="https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-osx-arm64-1.32.0.tgz"
ORT_SHA256="8ddca23f532b9d4fbb279ba9b08dab6c0ac94fdc9aec2eb44a1db7049216c043"
ORT_HOME="$HOME/Library/Application Support/com.greencam.GreenCam/runtime/onnxruntime-$ORT_VERSION"
ORT_LIB="$ORT_HOME/lib/libonnxruntime.dylib"
VENV_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/greencam/onnxsim-venv"

if [[ $# -gt 0 ]]; then
  echo "unknown argument: $1 (this script takes no arguments)" >&2
  exit 2
fi

# --- Platform -----------------------------------------------------------------
if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "This script is for macOS (uname -s is $(uname -s))." >&2
  echo "Linux: see scripts/bootstrap/ArchLinux.sh or Ubuntu.sh." >&2
  exit 2
fi
if [[ "$(id -u)" -eq 0 ]]; then
  echo "Do not run this script as root or with sudo; everything installs per user." >&2
  exit 2
fi
if [[ "$(uname -m)" != "arm64" ]]; then
  echo "The ONNX Runtime archive in this script is arm64 only (uname -m is $(uname -m))." >&2
  exit 2
fi

# --- Command Line Tools ---------------------------------------------------------
if ! xcode-select -p >/dev/null 2>&1; then
  xcode-select --install || true
  echo "Command Line Tools are not installed. Finish the installer dialog, then rerun this script." >&2
  exit 2
fi

# --- Homebrew (absolute paths: Finder-launched apps have no Homebrew on PATH) -----
brew=""
if command -v brew >/dev/null 2>&1; then
  brew="$(command -v brew)"
else
  for cand in /opt/homebrew/bin/brew /usr/local/bin/brew; do
    if [[ -x "$cand" ]]; then brew="$cand"; break; fi
  done
fi
if [[ -z "$brew" ]]; then
  echo "Homebrew not found. Install it from https://brew.sh (review the script first):" >&2
  # shellcheck disable=SC2016 # printed for the user, not expanded here
  echo '  /bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"' >&2
  echo "Then rerun this script." >&2
  exit 2
fi

# --- Rust -----------------------------------------------------------------------
if ! command -v rustup >/dev/null 2>&1 || ! command -v cargo >/dev/null 2>&1; then
  echo "rustup/cargo not found. Install Rust from https://rustup.rs:" >&2
  echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
  echo "Then open a new terminal and rerun this script." >&2
  exit 2
fi
if rustup target list --installed | grep -qx wasm32-unknown-unknown; then
  echo "Rust target wasm32-unknown-unknown already installed."
else
  rustup target add wasm32-unknown-unknown
fi

# --- ONNX Runtime (spec §7.1: temp file → SHA-256 → .partial → atomic mv) ---------
if [[ -f "$ORT_LIB" ]]; then
  echo "ONNX Runtime $ORT_VERSION already installed: $ORT_HOME"
else
  ort_parent="$(dirname "$ORT_HOME")"
  mkdir -p "$ort_parent"
  ort_tmp="$(mktemp "$ort_parent/onnxruntime-$ORT_VERSION.tgz.XXXXXX")"
  trap 'rm -f "${ort_tmp:-}"' EXIT
  echo "Downloading ONNX Runtime $ORT_VERSION..."
  if ! curl -fL --retry 2 -o "$ort_tmp" "$ORT_URL"; then
    rm -f "$ort_tmp"
    echo "Download failed: $ORT_URL" >&2
    exit 1
  fi
  got_sha="$(shasum -a 256 "$ort_tmp" | cut -d' ' -f1)"
  if [[ "$got_sha" != "$ORT_SHA256" ]]; then
    rm -f "$ort_tmp"
    echo "SHA-256 mismatch for $ORT_URL" >&2
    echo "  expected $ORT_SHA256" >&2
    echo "  got      $got_sha" >&2
    exit 1
  fi
  rm -rf "$ORT_HOME.partial"
  mkdir "$ORT_HOME.partial"
  # The archive has one top directory (onnxruntime-osx-arm64-<version>/); strip it so the
  # library lands at $ORT_HOME/lib/libonnxruntime.dylib.
  tar -xzf "$ort_tmp" -C "$ORT_HOME.partial" --strip-components 1
  rm -f "$ort_tmp"
  rm -rf "$ORT_HOME"
  mv "$ORT_HOME.partial" "$ORT_HOME"
  echo "Installed ONNX Runtime $ORT_VERSION: $ORT_HOME"
fi

# --- Python (Homebrew) ------------------------------------------------------------
brew_python="$("$brew" --prefix)/bin/python3"
if [[ -x "$brew_python" ]] && "$brew_python" -c "import venv, ensurepip" >/dev/null 2>&1; then
  echo "Homebrew python3 present: $brew_python"
else
  "$brew" install python
fi

# --- ONNX tools venv (same path and packages as scripts/simplify-onnx-model.py) ---
venv_python="$VENV_DIR/bin/python"
if [[ -x "$venv_python" ]] && "$venv_python" -c "import onnx, onnxsim" >/dev/null 2>&1; then
  echo "onnx/onnxsim venv ready: $VENV_DIR"
else
  if [[ ! -x "$venv_python" || ! -x "$VENV_DIR/bin/pip" ]]; then
    mkdir -p "$(dirname "$VENV_DIR")"
    "$brew_python" -m venv --clear "$VENV_DIR"
  fi
  "$VENV_DIR/bin/pip" install --upgrade pip onnx onnxsim
fi

# --- Verify -------------------------------------------------------------------------
fail=0
xcode-select -p >/dev/null 2>&1 || { echo "MISSING: Command Line Tools (xcode-select)"; fail=1; }
command -v cargo >/dev/null 2>&1 || { echo "MISSING: cargo"; fail=1; }
rustup target list --installed | grep -qx wasm32-unknown-unknown \
  || { echo "MISSING: Rust target wasm32-unknown-unknown"; fail=1; }
[[ -f "$ORT_LIB" ]] || { echo "MISSING: ONNX Runtime ($ORT_LIB)"; fail=1; }
"$brew_python" -c "import venv, ensurepip" >/dev/null 2>&1 \
  || { echo "MISSING: Homebrew python3 (venv/ensurepip)"; fail=1; }
"$venv_python" -c "import onnx, onnxsim" >/dev/null 2>&1 \
  || { echo "MISSING: onnx/onnxsim in $VENV_DIR"; fail=1; }

if [[ "$fail" -ne 0 ]]; then
  echo "Bootstrap finished with problems — fix the MISSING items above." >&2
  exit 1
fi

echo
echo "GreenCam macOS dev environment ready."
echo "In each terminal that runs tests or the app from cargo, set:"
echo "  export ORT_DYLIB_PATH=\"$ORT_LIB\""
echo "Next steps:"
echo "  cargo test --workspace"
echo "  scripts/macos-dev-app.sh          # builds GreenCam.app (ad-hoc signed)"
echo "Hardware runs (M8 plan Task 18):"
echo "  cargo test -p greencam-io --test capture_avfoundation_1080p -- --ignored"
echo "  cargo test -p greencam-io --test system_gate_framework_p95 host_capture_system_gate_p95 -- --ignored --nocapture"
echo "  cargo test -p greencam-io --test system_gate_total_active_p95 host_capture_total_active_p95 -- --ignored --nocapture"
echo "  cargo test -p greencam-ui --test preview_demo preview_demo_macos -- --ignored --nocapture"
echo "  cargo bench"
