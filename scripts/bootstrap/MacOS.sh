#!/usr/bin/env bash
# GreenCam developer bootstrap — macOS.
#
# PLACEHOLDER: not implemented yet. Whoever sets up on macOS should fill this
# in following the pattern of ArchLinux.sh. Known starting points from the
# README (unverified — confirm as you go):
#
# TODO (macOS owner):
#   [ ] nasm — Homebrew's copy is required; Xcode's is too old for mozjpeg
#       (README "Two toolchain gotchas")
#   [ ] no v4l2loopback equivalent: virtual cameras need a signed/notarized
#       system extension, so dev builds use the in-app preview (design doc §9)
#   [ ] Homebrew packages for PipeWire / capture backends, if any
set -euo pipefail
echo "scripts/bootstrap/MacOS.sh is a placeholder — not implemented yet." >&2
echo "See scripts/bootstrap/ArchLinux.sh for the expected shape." >&2
exit 2
