#!/usr/bin/env bash
# GreenCam developer bootstrap — Ubuntu / Debian.
#
# PLACEHOLDER: Ubuntu/Debian package names below are unverified. Whoever sets
# up on Ubuntu/Debian should confirm each package against their distro
# (apt-cache search <name>) and fill in the verified recipe, following the
# pattern of ArchLinux.sh. The verified distro matrix lives in the decision
# record: docs/decisions/2026-12-18-virtual-camera-setup-helper.md — update it
# with what you verify.
#
# TODO (Ubuntu/Debian owner):
#   [ ] package names: v4l2loopback-dkms, nasm, build-essential, v4l-utils,
#       linux-headers-$(uname -r)
#   [ ] PipeWire build-time names for --with-pipewire (libpipewire-0.3-dev?)
#   [ ] whether modprobe options differ (usually not)
set -euo pipefail
echo "scripts/bootstrap/Ubuntu.sh is a placeholder — not implemented yet." >&2
echo "See scripts/bootstrap/ArchLinux.sh for the expected shape." >&2
exit 2
