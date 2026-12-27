---
type: process
summary: Linux virtual-camera setup for non-expert users becomes a polkit-privileged helper behind a UI button, deferred until greencam-ui lands
status: approved
date: 2026-12-26
---

# Decision record: virtual-camera setup helper (Linux)

## Context

§9.5 of the design doc freezes the interim contract: the app never loads kernel modules, and
`NeedsSystemInstall` shows the verbatim `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`.
That string covers only the load step. The full non-expert path is longer and distro-specific
(verified 2026-12-18):

1. **Install the package.** Ubuntu/Debian: `v4l2loopback-dkms` (universe, official). Arch/Manjaro:
   `v4l2loopback-dkms` in official `extra` (0.15.4-2; the dev host is verified installed from
   `extra`, DKMS-built against the running kernel). Fedora/RHEL: **not in Fedora's own repos** —
   RPM Fusion free must be enabled first, then `v4l2loopback` / `kmod-v4l2loopback` /
   `akmod-v4l2loopback`. DKMS builds need kernel headers matching the running kernel.
2. **Persist the options.** `/etc/modules-load.d/` + `/etc/modprobe.d/` with `exclusive_caps=1`
   and `video_nr=10`; without them the options silently vanish on reboot.
3. **Load now** — the modprobe line above. On Secure Boot machines the module must be signed or a
   MOK enrolled, or loading fails with "Required key not available".

Target users have no terminal skills (product owner, 2026-12-18). Precedent: OBS already loads the
module for non-root users through a working polkit setup (OBS wiki, install instructions).

## Reference recipes (verified commands)

The helper's distro matrix is built from verified per-distro command sets. Fill each slot only
after a real-hardware run; the first entry is the product owner's verified steps from the dev host
(Manjaro, kernel 7.3.9, checked 2026-12-18: repo package `extra` 0.15.4-2, `dkms status` installed,
both config files present).

### Arch / Manjaro — verified

```sh
## Install (the headers package name follows the running kernel — 7.3 → linux73-headers)
sudo pacman -S --needed linux73-headers v4l2loopback-dkms dkms base-devel

## Permanent enable
echo "v4l2loopback" | sudo tee /etc/modules-load.d/v4l2loopback.conf
echo 'options v4l2loopback video_nr=10 exclusive_caps=1 card_label="VirtualCam"' \
  | sudo tee /etc/modprobe.d/v4l2loopback.conf

## Enable for this session (skip if the module is already loaded)
sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1 card_label="VirtualCam"

## Validate
v4l2-ctl --list-devices
```

### Ubuntu / Debian — recipe pending a verified real-hardware run

### Fedora — recipe pending a verified real-hardware run (RPM Fusion enable + Secure Boot MOK)

### macOS — developer bootstrap (no virtual camera until M10)

Amendment 2026-12-26 (M8, finding DEV-1). macOS has no `v4l2loopback` equivalent: a virtual camera
needs a signed, notarized system extension (M10), so dev builds use the in-app preview and no
privileged step exists. `scripts/bootstrap/MacOS.sh` installs per user, never with `sudo`; the
steps and the ONNX Runtime values are owned by
[M8 spec §7.1–§7.2](../modules/m8-for-macos/spec.md). Verified on this Mac (arm64), 2026-12-26:
first run installs ONNX Runtime 1.32.0 into
`~/Library/Application Support/com.greencam.GreenCam/runtime/onnxruntime-1.32.0`, a second run
installs nothing, and a wrong SHA-256 deletes the download and exits 1.

```sh
scripts/bootstrap/MacOS.sh
export ORT_DYLIB_PATH="$HOME/Library/Application Support/com.greencam.GreenCam/runtime/onnxruntime-1.32.0/lib/libonnxruntime.dylib"
```

## Decision

Ship a small polkit-privileged setup helper: a "Set up virtual camera" control in the UI triggers
the native polkit password dialog; the helper performs steps 1–3 with distro detection. The app
binary still never runs as root and never loads modules by itself — the helper is an explicit,
user-initiated, polkit-gated action, so §9.5's rules hold unchanged. **Deferred until
`greencam-ui` lands**; it gets specced with that module. Interim (today): unchanged —
`NeedsSystemInstall` + the verbatim remediation string.

## Alternatives considered

* **Verbatim string only (status quo).** Fails the no-terminal bar; Fedora needs an RPM Fusion
  enable step the string does not mention; Secure Boot adds MOK signing; options are lost on
  reboot.
* **Distro-detecting setup script (one sudo command).** Zero-knowledge but still terminal-based;
  viable stopgap if the helper feels too heavy when the UI lands.
* **Distro packages (.deb/.rpm) with postinst doing steps 1–3.** The package manager does the
  work, but we own packaging and release cadence; Fedora still needs RPM Fusion enabled first.

## Consequences & open items

* New surface when it lands: helper binary, polkit policy, UI control; our packaging must install
  the policy. The helper's distro matrix must cover Fedora's RPM Fusion step and Secure Boot
  signing/MOK, not just apt/dnf/pacman installs.
* Build-time package names diverge (Ubuntu `libpipewire-0.3-dev` + `libclang-dev` vs Arch
  `libpipewire` + `clang`) — a build concern only; the runtime library `libpipewire-0.3.so.0`
  ships with every modern desktop. Build scripts probe pkg-config modules (`libpipewire-0.3`,
  `libspa-0.2`), never package names.
* Open (packaging milestone): whether the shipped binary includes the optional `sink-pipewire`
  feature at all.
* Browsers cache the camera list — a virtual camera created after a browser started may need a
  browser restart to appear; the UI copy should say so.