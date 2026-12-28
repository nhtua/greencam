<div align="center">
  <img src="crates/greencam-ui/assets/GreenCam-logo.jpeg" alt="GreenCam logo" width="220" />

  <h1>GreenCam v2</h1>

  <p>
    <a href="https://github.com/nhtua/greencam/releases"><img src="https://img.shields.io/github/v/release/nhtua/greencam?style=flat-square&amp;label=release" alt="Latest release" /></a>
    <a href="https://github.com/nhtua/greencam/stargazers"><img src="https://img.shields.io/github/stars/nhtua/greencam?style=flat-square&amp;logo=github" alt="GitHub stars" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/github/license/nhtua/greencam?style=flat-square" alt="License" /></a>
    <a href="https://github.com/nhtua/greencam"><img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows%20(planned)-informational?style=flat-square" alt="Platforms" /></a>
    <a href="https://greencam.netlify.app"><img src="https://img.shields.io/badge/v1%20demo-greencam.netlify.app-00C7B7?style=flat-square&amp;logo=netlify&amp;logoColor=white" alt="Live v1 demo" /></a>
  </p>
</div>

**Turn any ordinary webcam into a live studio camera — no physical green screen, no browser-tab hacks, no sluggish effects.** GreenCam replaces your background with AI, layers custom stickers, color grades, and interactive effects in real time, and feeds the result straight into **OBS, Zoom, Discord, Google Meet, Chrome**, and any other app that uses a webcam.

---

## Features

* **AI Virtual Backgrounds & Virtual Green Screen:** Swap your room for built-in studio scenes, your own PNG/JPEG/animated GIF backgrounds, or a clean chroma-key backdrop with edge feathering and spill suppression.
* **Flexible Layer Stack & Saved Looks:** Combine as many backgrounds, filters, stickers, and interactive effects as you like. Drag to reorder layers, toggle them live, tweak sliders in real time, and save your favorite setups as reusable **Looks**.
* **Built-in AI Model Manager:** Download open-license matting models directly in the app across quality tiers — from lightweight models for laptops/CPUs to high-precision models for discrete GPUs — or import your own `.onnx` models. When no active layer needs background removal, AI goes completely to sleep (**0 ms overhead**).
* **Real Virtual Camera Output:** Preview your studio feed in the app while publishing to a virtual webcam at the same time (Linux virtual camera via `v4l2loopback` and PipeWire today; macOS studio preview today, with macOS Camera Extension and Windows virtual camera coming next).
* **Open Source & Local-First:** Everything runs locally on your machine — your camera feed never leaves your computer.

---

## Built for Performance

The original GreenCam v1 (preserved in [`boneyard/`](boneyard/) and still live at <https://greencam.netlify.app>) ran inside a browser tab and topped out around 10–15 FPS. **GreenCam v2 is a complete native rewrite in Rust** built for smooth video calls and streams:

* **Smooth 30–60 FPS at 1080p:** Designed around a strict real-time frame budget so your camera stays crisp and responsive during calls, streams, and screen recordings.
* **GPU-First Video Pipeline:** Video frames stay on your graphics card from camera capture through compositing and effects, avoiding slow CPU frame copies.
* **Hardware Acceleration Everywhere:** Automatically picks the fastest available graphics and AI accelerator on your machine (Metal/CoreML on macOS, Vulkan/CUDA/ROCm/OpenVINO on Linux, and more), with a clean CPU fallback on machines without a dedicated GPU.
* **Stall-Free Effect Sandboxing:** Plugins are isolated so a heavy or misbehaving effect can never freeze your camera feed.

---

## Plugin Ecosystem

GreenCam is built around a modular `.gcplug` plugin ecosystem so you can customize your camera look or build your own effects.

### Included Out of the Box

| Plugin | Type | What it does |
| :--- | :--- | :--- |
| **Virtual Background** | Background | Replaces your room with built-in scenes or your own image / animated GIF, with fill/fit and dimming controls. |
| **Green Backdrop** | Chroma Key | Swaps your background to Chroma Green, Chroma Blue, Studio White, or a custom color with spill suppression. |
| **Image Sticker** | Overlay | Places positioned PNG, JPEG, or animated GIF stickers anywhere on screen (built-in or custom files). |
| **Tint Color** | Filter | Applies an adjustable color tint across the frame. |
| **Golden Aura** | Interactive | Emits a pulsing golden energy aura around your silhouette that responds to your movement. |
| **Soap Bubble Play** | Interactive | Spawns floating soap bubbles that bounce or pop when you touch them on camera. |

### Install Community Plugins or Build Your Own

* **In-App Plugin Manager:** Paste a public GitHub repository URL to install single plugins or multi-plugin packs directly inside GreenCam, and uninstall them cleanly at any time.
* **Easy to Create:** Simple filters, backgrounds, and sticker packs need **zero build tools** — just a small `manifest.toml`, a shader file, and standard PNG/JPEG/GIF assets. Want physics, particles, or motion-reactive animations? Pair your shader with a sandboxed WebAssembly module.
* Ready to make one? See the [**Plugin Developer Guide**](docs/plugin-developer-guide.md) and [**Plugin Framework SDK**](docs/plugin-framework-sdk.md).

---

## How to Install

Download the latest release package for your platform from [**GitHub Releases**](https://github.com/nhtua/greencam/releases). Every release includes a `SHA256SUMS.txt` file so you can verify downloads.

### Linux — AppImage (`x86_64`)

Best for a single self-contained file that runs across most Linux distributions without installing system packages.

1. Download `GreenCam-<version>-linux-x86_64.AppImage` from [GitHub Releases](https://github.com/nhtua/greencam/releases).
2. Make it executable and launch it:

```sh
chmod +x GreenCam-<version>-linux-x86_64.AppImage
./GreenCam-<version>-linux-x86_64.AppImage
```

> If your system does not have FUSE installed, run it with `APPIMAGE_EXTRACT_AND_RUN=1 ./GreenCam-<version>-linux-x86_64.AppImage` (or use the portable tarball below).

### Linux — Portable Tarball (`x86_64`)

Best if you prefer a plain native directory with no FUSE requirement (includes the desktop launcher entry and app icon).

1. Download `GreenCam-<version>-linux-x86_64.tar.gz` from [GitHub Releases](https://github.com/nhtua/greencam/releases).
2. Extract and run:

```sh
tar -xzf GreenCam-<version>-linux-x86_64.tar.gz
./GreenCam-<version>-linux-x86_64/greencam
```

> **Linux virtual camera note:** To expose GreenCam as a virtual webcam in OBS, Zoom, or browsers, make sure `v4l2loopback` (or PipeWire virtual camera support) is enabled on your system. Arch/Manjaro users can run `scripts/bootstrap/ArchLinux.sh` for one-step setup.

### macOS — Disk Image (`.dmg`, Apple Silicon `arm64`)

1. Download `GreenCam-<version>-macos-arm64.dmg` from [GitHub Releases](https://github.com/nhtua/greencam/releases).
2. Open the `.dmg` and drag **GreenCam.app** into your **Applications** folder.
3. Launch **GreenCam** from Applications and allow camera access when prompted.

> **macOS preview note:** macOS builds currently provide the full in-app studio preview (camera capture, AI backgrounds, and plugins). System-wide virtual camera output (CMIO Camera Extension) requires Apple Developer ID signing and notarization and is scheduled for a future milestone.

> [!IMPORTANT]
> **Temporary Notice for macOS Users (Gatekeeper Warning)**
>
> Pre-notarization macOS builds are currently **ad-hoc signed** (not yet signed with an Apple Developer ID certificate). Because of this, macOS will block the downloaded file with:
> *"Apple could not verify 'GreenCam-…-macos-arm64.dmg' is free of malware that may harm your Mac or compromise your privacy."*
>
> **Verify before opening:** Check the **VirusTotal scan link** attached in the [GitHub Release notes](https://github.com/nhtua/greencam/releases), or upload and scan the downloaded `.dmg` (and `GreenCam.app`) yourself at **[virustotal.com](https://www.virustotal.com/)** and verify its hash against `SHA256SUMS.txt`.
>
> **How to open the `.dmg` and app on macOS:**
>
> * **Option 1 — Terminal (fastest):**
>   ```sh
>   xattr -d com.apple.quarantine ~/Downloads/GreenCam-<version>-macos-arm64.dmg
>   ```
>   Open the `.dmg` and drag **GreenCam.app** into `/Applications`. If `GreenCam.app` shows the same warning on first launch, run:
>   ```sh
>   xattr -dr com.apple.quarantine /Applications/GreenCam.app
>   ```
> * **Option 2 — System Settings (macOS 15+):**
>   1. Click **Done** on the warning dialog.
>   2. Open **System Settings → Privacy & Security**, scroll down to **Security**, and click **Open Anyway** next to the blocked GreenCam `.dmg`.
>   3. Repeat once for **GreenCam.app** on first launch after copying it to **Applications**.

### Windows 11 — Installer (`.msi`, `x86_64`)

1. Download `GreenCam-<version>-windows-x86_64.msi` from [GitHub Releases](https://github.com/nhtua/greencam/releases).
2. Ensure the **Visual C++ 2015–2022 Redistributable (`x64`)** is installed (required by `onnxruntime.dll`; the installer checks for it before proceeding).
3. Run the `.msi` installer to install GreenCam into `C:\Program Files\GreenCam\` and register the Media Foundation virtual camera COM source (`greencam_media_source.dll`) in 64-bit `HKLM`. Close any camera apps using GreenCam before upgrading or uninstalling.
4. Launch **GreenCam** from the Start Menu.

> [!IMPORTANT]
> **Temporary Notice for Windows Users (Unsigned Installer Warnings)**
>
> Windows release builds are currently **unsigned** (no code-signing certificate yet).
>
> * **Verify before installing:** Check the **VirusTotal scan link** attached in the [GitHub Release notes](https://github.com/nhtua/greencam/releases), or upload the downloaded `.msi` yourself at **[virustotal.com](https://www.virustotal.com/)** and verify its hash against `SHA256SUMS.txt` (via `Get-FileHash -Algorithm SHA256`).
> * **Unblock the downloaded `.msi` (PowerShell, fastest):**
>   ```powershell
>   Unblock-File "$HOME\Downloads\GreenCam-<version>-windows-x86_64.msi"
>   ```
>   This clears Windows' Mark-of-the-Web (`Zone.Identifier`) stream before running the installer. If Windows Installer reports it cannot open the package, move the `.msi` to a local folder (such as `C:\Temp\`) first.
> * **Microsoft Defender SmartScreen:** Windows may show *"Windows protected your PC"*. Click **More info → Run anyway** to proceed.
> * **Smart App Control (SAC):** Clean Windows 11 installs may default Smart App Control (`HKLM\SYSTEM\CurrentControlSet\Control\CI\Policy\VerifiedAndReputablePolicyState`) to **Evaluation (`2`)** or **On/Enforce (`1`)**, which blocks unsigned `.msi` installers, `greencam.exe`, and unsigned `greencam_media_source.dll` loaded by Windows Camera Frame Server with **no "Run anyway" bypass**. Smart App Control must be **Off (`0`)** to run unsigned builds.

### Windows 11 — Developer Bootstrap (`x86_64`)

To set up a Windows 11 `x86_64` development environment without Administrator privileges:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\bootstrap\Windows.ps1
$env:ORT_DYLIB_PATH = "$env:LOCALAPPDATA\greencam\GreenCam\data\runtime\onnxruntime-1.32.0\lib\onnxruntime.dll"
```

The script checks Windows 11 (`build >= 22000`), Smart App Control (must be Off / `0` for unsigned
dev builds), MSVC Build Tools with the Windows 11 SDK, the VC++ 2015–2022 Redistributable, Rust
`1.100.0` (adding `wasm32-unknown-unknown`), and Python `3.12`. It then downloads and SHA-256
verifies ONNX Runtime `1.32.0` plus the WebGPU Plugin EP `0.6.0` into
`%LOCALAPPDATA%\greencam\GreenCam\data\runtime\onnxruntime-1.32.0\lib\`, and creates
`%LOCALAPPDATA%\greencam\GreenCam\cache\onnxsim-venv` with `onnx` and `onnxsim`.

---

## Building from Source & Contributing

Want to hack on GreenCam, build plugins, or read the technical architecture?

* **Prerequisites:** Rust **1.92+** (CI uses **1.100.0**). OS bootstrap scripts install the native dependencies for you:
  ```sh
  scripts/bootstrap/ArchLinux.sh   # Arch / Manjaro (add --persist, --with-pipewire)
  scripts/bootstrap/MacOS.sh       # macOS Apple Silicon (ONNX Runtime, wasm target, Python venv)
  scripts\bootstrap\Windows.ps1    # Windows 11 x64 (prereqs, ORT + WebGPU EP, wasm target, Python venv)
  ```
* **Run checks:**
  ```sh
  cargo fmt --all -- --check
  cargo clippy --locked --all-targets --all-features -- -D warnings
  cargo test --workspace
  ```

### Documentation

| Topic | Document |
| :--- | :--- |
| Architecture, pipeline design & benchmarks | [`docs/greencam_architecture_design_document.md`](docs/greencam_architecture_design_document.md) |
| Subsystem design docs & roadmap | [`docs/design/README.md`](docs/design/README.md) |
| Creating & publishing `.gcplug` plugins | [`docs/plugin-developer-guide.md`](docs/plugin-developer-guide.md) |
| Plugin SDK & ABI reference | [`docs/plugin-framework-sdk.md`](docs/plugin-framework-sdk.md) |
| Documentation rules & status workflow | [`docs/README.md`](docs/README.md) |
| Contributor & coding-agent workflow | [`AGENTS.md`](AGENTS.md) |
| Legacy v1 web app (frozen) | [`boneyard/README.md`](boneyard/README.md) |

---

## License

Apache-2.0, same as v1. GPL-3.0 model weights (such as RVM) are never bundled or downloaded in-app; users may optionally import them manually at runtime.
