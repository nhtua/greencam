#!/usr/bin/env bash
# GreenCam developer bootstrap — Arch Linux / Manjaro.
#
# One command to install every OS dependency a developer needs to build and QA
# GreenCam on Linux, then verify it:
#   nasm            turbojpeg-sys (greencam-io backend-linux) + nokhwa/mozjpeg
#   v4l2loopback    the virtual camera (/dev/video10) for visual QA via OBS/Chrome
#   dkms + headers  v4l2loopback-dkms builds against the running kernel
#   base-devel      general build chain
#   v4l-utils       v4l2-ctl verification
#   python          python3 + stdlib venv/ensurepip (Model Manager ONNX scripts)
#
# The distro matrix and the VERIFIED recipe come from the decision record:
#   docs/decisions/2026-12-18-virtual-camera-setup-helper.md  (Arch/Manjaro section)
# Keep this script in sync with that record when the matrix changes.
#
# Usage:
#   scripts/bootstrap/ArchLinux.sh                 install + load module for this session
#   scripts/bootstrap/ArchLinux.sh --persist       also persist options across reboots
#   scripts/bootstrap/ArchLinux.sh --with-pipewire also install PipeWire dev packages
#                                                  (needed for the sink-pipewire feature)
set -euo pipefail

persist=0
with_pipewire=0
for arg in "$@"; do
  case "$arg" in
    --persist) persist=1 ;;
    --with-pipewire) with_pipewire=1 ;;
    *) echo "unknown argument: $arg (try --persist, --with-pipewire)" >&2; exit 2 ;;
  esac
done

if ! command -v pacman >/dev/null 2>&1; then
  echo "This script is for Arch Linux / Manjaro (pacman not found)." >&2
  echo "Other distros: see scripts/bootstrap/Ubuntu.sh or MacOS.sh." >&2
  exit 2
fi

# --- Kernel headers: the package name follows the running kernel -------------
# Manjaro kernels are versioned (7.3 -> linux73-headers); vanilla Arch is
# linux-headers; LTS is linux-lts-headers. Pick the first candidate pacman knows.
kmm="$(uname -r | cut -d. -f1,2 | tr -d '.')"
headers=""
for cand in "linux${kmm}-headers" "linux-headers" "linux-lts-headers"; do
  if pacman -Si "$cand" >/dev/null 2>&1; then headers="$cand"; break; fi
done
if [[ -z "$headers" ]]; then
  echo "WARNING: no kernel headers package found for kernel $(uname -r);" >&2
  echo "         v4l2loopback-dkms may fail to build. Install headers manually." >&2
fi

# --- Install ------------------------------------------------------------------
packages=(nasm base-devel dkms v4l-utils v4l2loopback-dkms python)
[[ -n "$headers" ]] && packages+=("$headers")
if [[ "$with_pipewire" -eq 1 ]]; then
  # Arch build-time names (decision record, Consequences): libpipewire + clang.
  packages+=(libpipewire clang)
fi
echo "Installing: ${packages[*]}"
sudo pacman -S --needed "${packages[@]}"

# --- Load the module for this session ----------------------------------------
if [[ -e /dev/video10 ]]; then
  echo "v4l2loopback already active (/dev/video10 present)."
else
  sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1 card_label="VirtualCam"
fi

# --- Optional: persist options across reboots ---------------------------------
if [[ "$persist" -eq 1 ]]; then
  echo "v4l2loopback" | sudo tee /etc/modules-load.d/v4l2loopback.conf >/dev/null
  echo 'options v4l2loopback video_nr=10 exclusive_caps=1 card_label="VirtualCam"' \
    | sudo tee /etc/modprobe.d/v4l2loopback.conf >/dev/null
  echo "Persisted: module loads at boot with video_nr=10 exclusive_caps=1."
fi

# --- Verify -------------------------------------------------------------------
fail=0
nasm --version >/dev/null 2>&1 || { echo "MISSING: nasm"; fail=1; }
python3 -c "import venv, ensurepip" >/dev/null 2>&1 || { echo "MISSING: python3 (venv/ensurepip)"; fail=1; }
[[ -e /dev/video10 ]] || { echo "MISSING: /dev/video10 (module not loaded)"; fail=1; }
command -v v4l2-ctl >/dev/null 2>&1 && v4l2-ctl --list-devices || true

if [[ "$fail" -ne 0 ]]; then
  echo "Bootstrap finished with problems — fix the MISSING items above." >&2
  exit 1
fi

echo
echo "GreenCam Linux dev environment ready."
echo "Visual QA (synthetic frames, no webcam needed):"
echo "  cargo run -p greencam-io --features backend-linux --example m4_plugin_qa \\"
echo "    -- --mock --output /dev/video10 --sticker png --tint-strength 0.8 --frames 1800"
echo "Then open OBS (or any Chrome webcam page) and select /dev/video10."
