---
type: process
summary: Index and agent handoff guide for M8 and M9 on Windows 11 — combined scope (preview, seam honesty, and Media Foundation virtual camera output), locked decisions, macOS reuse, and reading order
status: drafting
date: 2026-12-27
---

# M8 + M9 — Windows 11 Preview, Seam Honesty & Virtual Camera Output

This directory holds the specification and implementation plan for **M8 (Windows 11 preview & seam
honesty) and M9 (Windows 11 Media Foundation virtual camera output)** together
([`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3, M8 & M9 rows). Because the
verification host is already a Windows 11 PC with a USB webcam and an AMD GPU, both Windows
milestones are engineered and shipped as one cohesive sequence with an explicit M8 Preview
checkpoint ahead of M9 Virtual Camera.

Repo-wide document rules live in [`../../README.md`](../../README.md); contributor gates and
engineering boundaries live in [`../../../AGENTS.md`](../../../AGENTS.md). The macOS M8 peer docs
live in [`../m8-for-macos/README.md`](../m8-for-macos/README.md).

## Scope

Target host: Windows 11 (`x86_64` MSVC, build ≥ 22000), verified on a fresh Windows 11 PC with a
**USB webcam** and an **AMD GPU** (starting without preinstalled dev libraries).

* **M8 — Preview & seam honesty:**
  * Fresh-PC toolchain bootstrap (`scripts/bootstrap/Windows.ps1`: Smart App Control check, MSVC
    Build Tools, Windows 11 SDK, VC++ Redistributable, Rust `1.100.0` + `wasm32-unknown-unknown`,
    Python 3.12, ONNX Runtime, `onnxsim-venv`).
  * Build green (`greencam-plugin` Unix symlink test fix), AMD DX12/Vulkan GPU verification, and
    cross-crate Windows adapters (Python `Scripts\python.exe -m pip` + `subprocess.run` re-exec,
    generalized EP fallback chain + DirectML session options, `write_atomic` handle close, plugin
    swap/uninstall lock retry).
  * Media Foundation (`IMFSourceReader`) camera capture + Capability Access Manager ConsentStore
    permission probe behind `Capture`.
  * Windows Dependencies Installer path, absolute-path `onnxruntime.dll` + localized companion
    `DirectML.dll` preloading (never falling through to `System32\onnxruntime.dll`), pure GUI
    Windows release build (no console window, fatal startup `MessageBoxW` + `crash.log`, Help/Docs
    link in UI), and `CREATE_NO_WINDOW` for background subprocesses.
* **M9 — Windows Virtual Camera Output & Installer:**
  * Frame Server Session 0 IPC & ACL verification spike before full COM implementation.
  * COM media source DLL (`crates/greencam-io/windows-vcam/` → `greencam_media_source.dll`)
    implementing `IMFActivate` / `IMFMediaSourceEx` / `IMFMediaStream` / `IMFGetService` /
    `IKsControl` / `IMFSampleAllocatorControl` for Windows Camera Frame Server (`LOCAL SERVICE`,
    Session 0).
  * `MfVirtualCameraOutput: Output` (`MFCreateVirtualCamera`, `CurrentUser` access, `Session`
    lifetime, lazy consumer attachment, seqlock shared-memory ring with QPC heartbeat, self-capture
    loopback filter).
  * **Spike 9.7-2** (timeboxed optional `hal-interop` DXGI `MFCreateDXGISurfaceBuffer` via
    D3D12→D3D11 shared surface in `greencam-gpu` vs 2D CPU `MFCreate2DMediaBuffer`, measured at
    1080p60 across Windows Camera app, Edge/Chrome, OBS, Zoom, Teams).
  * **Windows CI + packaging:** `windows-latest` CI job and **WiX v5 `.msi` installer** (64-bit
    `perMachine` install under `Program Files\GreenCam\`, declarative `HKLM` `<Class>` COM
    registration, VC++ Redistributable launch check, Start Menu shortcut, clean uninstall, zero
    Microsoft Store dependency).

* **Out of scope:** macOS CMIO extension (M10); DirectShow source-filter fallback (unspecified
  until spike 9.7-2 reports numbers, AM-2); Authenticode code signing (**limitation:** unsigned
  builds require Smart App Control off (`VerifiedAndReputablePolicyState == 0`) on clean Windows 11
  22H2+ installs, and trigger Windows SmartScreen "More info → Run anyway", verified via
  `SHA256SUMS.txt` and VirusTotal badges).
* **Gates unchanged** (`06-roadmap.md` §1, §3):
  * Raw YUV capture path: system gate **p95 ≤ 11.5 ms** (output ≤ 1.0 ms).
  * MJPG 30 Hz capture path: system gate **p95 ≤ 22.0 ms** of 33.3 ms (output ≤ 1.0 ms).
  * Glass-to-glass latency: median ≤ 3, p95 ≤ 4 frame periods; zero render-loop allocation.

## Decisions taken

Inherited from architecture and M8 macOS:

| # | Decision | Source |
| :--- | :--- | :--- |
| D6 | OS-specific UI and shell hooks live in `greencam-io::shell` (feature `desktop-shell`) with compile-time conditional dispatch, never `cfg` in `greencam-ui` (AM-37). | `m8-for-macos/README.md` |
| D7 | One app-folder identity on every OS: `APP_DIRS_ID = ("com", "greencam", "GreenCam")` in `greencam-core` (`%LOCALAPPDATA%\greencam\GreenCam\{data,cache}`, `%APPDATA%\greencam\GreenCam\config`). | `m8-for-macos/README.md` |
| AM-37 | `cfg_scan_only_greencam_io` bans every platform predicate (`target_os`, `unix`, `windows`, `target_family`) and `[target.'cfg(` Cargo tables outside `crates/greencam-io/`, with an exact-count reviewed allowlist. | design doc §10 |

Locked for Windows 11 M8 + M9:

| # | Decision | Source |
| :--- | :--- | :--- |
| W1 | Windows capture uses **direct Media Foundation bindings** via the already-locked `windows = "0.62"` crate (`IMFSourceReader` async callback), not `nokhwa`, matching Linux V4L2 and macOS AVFoundation. Recorded as AM-38 in Task 1. | user (H1), 2026-12-27 |
| W2 | MJPG cameras on Windows decode via Media Foundation's built-in MJPEG Decoder MFT (native NV12/YUY2 preferred first without video processing), keeping `wire_format = Some(RawCaptureFormat::Mjpg)` so AM-25 enforces the 30 Hz gate. No `turbojpeg`/`nasm`/`cmake` on Windows. | user (H2), 2026-12-27 |
| W3 | Windows release builds use pure **GUI subsystem** (`windows_subsystem = "windows"` — no console window; fatal startup errors show `MessageBoxW` + `crash.log`, runtime diagnostics logs live in Studio UI, and a Help/Docs link opens the GitHub docs). Debug builds keep console output for local development. | user (H3), 2026-12-27 |
| W4 | Add `windows-latest` to CI and ship a **WiX v5 `.msi` installer** (no Microsoft Store dependency; 64-bit `perMachine` install to `Program Files\GreenCam\`, declarative `HKLM` COM registration, Start Menu shortcut, clean uninstall). No portable `.zip` artifact. | user (H4), 2026-12-27 |
| W5 | Combine **M8 (preview & seam honesty)** and **M9 (Windows MF virtual camera output + spike 9.7-2)** in this module plan, with an explicit M8 verification checkpoint before M9 virtual-camera work lands. | user, 2026-12-27 |

No open questions remain; Task 1 is ready to start.

## Reused from M8 macOS

* OS-blind hardware tests: `preview_demo_windows` (`crates/greencam-ui/tests/preview_demo.rs`),
  `host_capture_system_gate_p95`, and `host_capture_total_active_p95`.
* `greencam_core::APP_DIRS_ID` and `app_dirs_single_identity` source scan.
* `greencam-io::negotiate` (AM-33 mode ranking), `greencam-io::plane_copy`, `LatestFrameSlot`
  (promoted to shared `frame_slot.rs`), and `greencam-io::shell`.
* OS-aware `SystemDepsReport`, `setup_ort_label()` (`onnxruntime.dll`), verbatim Windows
  remediation strings in `greencam-ui/src/app/i18n.rs`, `ModelManager::with_python_resolver`, and
  `ep::set_runtime_library_hint`.

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`spec.md`](spec.md) | `spec` | Baseline, architecture rules, findings register, crate/DLL layout, MF capture, MF virtual camera & COM media source (M9 + spike 9.7-2), GUI subsystem & process hygiene, runtime dependencies, adapters, UI/CI/WiX v5 `.msi` packaging, tests, compatible areas |
| [`plan.md`](plan.md) | `plan` | 24 tasks in 6 waves (Waves 0–C = M8 preview checkpoint; Waves D–E = M9 Frame Server IPC spike, virtual camera, spike 9.7-2, WiX v5 `.msi`, and full Windows 11 hardware run) with disjoint file ownership, risks, and exit checklist |
| [`results.md`](results.md) | `research` | Measured Windows 11 baseline, GPU DX12/Vulkan benches, ORT 1.32.0 WebGPU timings, Elgato Facecam probe, M9 deliverables, and remaining pre-merge gaps |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — boundaries, `unsafe` rules, license rules, local gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §1, §3 (M8 & M9 rows), §5 (spikes 9.7-2, 9.7-4).
3. [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md)
   §8, §9 (host boundary, §9.2–§9.3 Windows columns, §9.7 items 2 & 4), §10 (AM-37).
4. [`../../design/01-io-portability.md`](../../design/01-io-portability.md) §2–§7, §9, §10.
5. [`spec.md`](spec.md) §2–§3, then the section your task cites; [`plan.md`](plan.md) §2–§3 before
   starting any task.

Peer and upstream specs:
[`../m8-for-macos/spec.md`](../m8-for-macos/spec.md),
[`../m1-linux-capture-ingest/spec.md`](../m1-linux-capture-ingest/spec.md),
[`../m3-linux-output-qa/spec.md`](../m3-linux-output-qa/spec.md),
[`../m5-desktop-ui/spec.md`](../m5-desktop-ui/spec.md),
[`../m6-ai-inference/spec.md`](../m6-ai-inference/spec.md),
[`../m5b-plugin-manager/spec.md`](../m5b-plugin-manager/spec.md).
