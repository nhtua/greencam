---
type: plan
summary: Dependency-ordered TDD plan for M8 and M9 on Windows 11 — 24 tasks in 6 waves with disjoint file ownership, covering an M8 preview checkpoint (Waves 0–C) followed by M9 Frame Server IPC spike, Media Foundation virtual camera output, spike 9.7-2, WiX v5 MSI packaging, and real hardware measurement (Waves D–E)
status: drafting
date: 2026-12-27
---

# Implementation Plan: M8 + M9 — Windows 11 Preview, Seam Honesty & Virtual Camera Output

**Spec:** [`spec.md`](spec.md) · **Index and decisions:** [`README.md`](README.md) · **Roadmap
authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 (M8 & M9 rows) ·
**Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

This plan executes **M8 (Windows 11 preview & seam honesty)** in Waves 0–C, verifies an explicit
M8 Preview checkpoint, and then lands **M9 (Frame Server Session 0 IPC spike, Windows Media
Foundation virtual camera output, `greencam_media_source.dll`, timeboxed spike 9.7-2, WiX v5 `.msi`
installer, and full hardware verification)** in Waves D–E. Every finding in spec §3 maps to one
task below.

Rules for every task:

* One commit per task, buildable and formatted; AGENTS.md local gates run and reported.
* A task edits only the files it owns (§3). Two tasks in the same wave never share a file.
* Measurements and manual outcomes go into the task report; Task 24 collects them into `results.md`.
* Verification host is a relatively fresh Windows 11 x86_64 PC with a **USB webcam** and an
  **AMD GPU**, starting without preinstalled dev libraries. Task 2 checks Smart App Control and
  bootstraps the clean-PC toolchain before live builds begin. `rayloc` does not support Windows
  (AGENTS.md): run `rayloc scan --staged` from WSL/Linux/macOS before PR merge and note it in the
  report. Linux and macOS compile checks run in CI (`ci.yml`) or are reported as gaps.

## 2. Waves

| Wave | Milestone | Starts when | Tasks (parallel inside a wave) |
| :--- | :--- | :--- | :--- |
| 0 | M8 | now | 1 Design-doc amendment (AM-38) · 2 Fresh-PC Smart App Control check, toolchain bootstrap & build green · 3 AMD DX12/Vulkan GPU verification · 4 Windows ONNX Runtime spike (AMD GPU) · 5 Cross-platform Python venv (`python -m pip`, `LOCALAPPDATA`) & script re-exec · 6 Plugin Manager Windows locking & archive hygiene · 7 Settings `write_atomic` handle fix |
| A | M8 | dependencies finish | 8 `greencam-io` Windows foundation · 9 `plane_copy` negative stride & MF capture test scaffold · 10 Complete `Windows.ps1` bootstrap & docs · 11 Generalized EP fallback, DirectML options & Model Manager Windows safety |
| B | M8 | Task 8 (+ listed) | 12 Media Foundation capture & ConsentStore · 13 Pure GUI release build, fatal error dialog, Help link & no-window subprocesses · 14 Dependencies Installer on Windows 11 |
| C | M8 | dependencies finish | 15 Runtime lookups, localized companion DLL preload & Python wiring · 16 UI runtime verification (pickers, DPI, minimize) · **Checkpoint: M8 Preview Verified** |
| D | M9 | M8 checkpoint (+ listed) | 17 Frame Server Session 0 IPC & ACL spike (stub DLL) · 18 Seqlock shared-memory ring (`vcam_shm.rs`) & self-capture filter · 19 COM media source DLL (`windows-vcam`) · 20 `MfVirtualCameraOutput: Output` & host sink wiring · 21 Timeboxed Spike 9.7-2 DXGI `MFCreateDXGISurfaceBuffer` (`hal-interop`) |
| E | M9 | Wave D finishes | 22 WiX v5 `.msi` installer (`GreenCam.wxs` + `package-windows-msi.ps1`) · 23 Windows CI (`ci.yml`) & release workflow (`release.yml`: `.msi`) · 24 Full Windows 11 M8+M9 hardware run, `results.md`, and spikes 9.7-2 / 9.7-4 closure |

```text
Wave 0                    Wave A                       Wave B                   Wave C (M8 Gate)     Wave D (M9 VCam)                       Wave E (Ship & Measure)
 1 AM-38 ────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────► 24
 2 SAC + boot + green ┬─► 8 io foundation ────────┬──► 12 MF capture ──────────► [M8 Preview Gate] ─► 17 FrameServer IPC spike ─► 18 vcam_shm ┬─► 19 windows-vcam ┬─► 20 MfVCam ──┬─► 22 WiX v5 MSI ─► 23 CI/Release ─► 24
                      │                           ├──► 13 GUI + MsgBox/no-win ─┼─► 15 lookups/DLL                                             └───────────────────┴─► 21 Spike 9.7-2 ─┘
                      │                           └──► 14 Win installer ───────┤─► 16 UI checks
                      └─► 9 plane_copy + mf test ─────► 12
 3 AMD GPU DX12/VK ──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────► 24
 4 ORT spike (AMD) ───┬─► 10 complete Windows.ps1 ───────────────────────────────────────────────────────────────────────────────────────────────────────────────────► 24
                      ├─► 11 EP fallback + DML + Mgr ──────────────────────────► 15
                      └─► 14 Win installer
 5 Python venv/reexec ┴─► 10 · 14 · 15
 6 plugin lock/zip ──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────► 24
 7 write_atomic ─────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────► 24
```

| Task | Depends on | Why |
| :--- | :--- | :--- |
| 3, 4, 8 | 2 | need SAC verified off, bootstrapped MSVC + Rust toolchain, and green workspace build |
| 9 | 8 | extends `plane_copy.rs` and scaffolds `capture_mf_1080p.rs` on `RawCaptureFormat::Rgb32` |
| 10 | 2, 4, 5 | pins Task 4's ONNX Runtime constants and uses Task 5's `LOCALAPPDATA` + `python -m pip` layout |
| 11 | 4 | uses Task 4's AMD DirectML/WebGPU/CPU findings and DirectML session options in `ep.rs` / `manager.rs` |
| 12 | 8, 9 | fills `mf_map.rs` and `windows/{capture,permission}.rs` stubs; uses Task 9's `plane_copy` |
| 13 | 8 | fills `shell.rs` + `windows/shell.rs`, adds `windows_subsystem = "windows"`, `MessageBoxW`, Help link |
| 14 | 4, 5, 8 | recipe uses Task 4's ORT constants and Task 5's `python_tools.rs`; edits `host.rs` after 8 |
| 15 | 5, 11, 13, 14 | wires runtime lookups, `LoadLibraryExW` preload, no-bare-name flag, and no-window command configurator |
| 16 | 13 | verifies pickers, multi-DPI, and minimize/restore in release `greencam.exe` |
| 17 | 12, 15 | proves Frame Server Session 0 identity, ACLs, and single IPC transport with a stub COM DLL before full M9 build |
| 18 | 17 | builds `vcam_shm.rs` seqlock ring + QPC heartbeat matching Task 17's proven IPC, plus Windows self-capture filter |
| 19 | 18 | builds full `crates/greencam-io/windows-vcam/` COM DLL (`IMFMediaSourceEx`, paced `RequestSample`, `MFGetSystemTime`) |
| 20 | 18, 19 | implements `MfVirtualCameraOutput` (`MFCreateVirtualCamera`, lazy attach, skip-when-idle) and exposes `mf-virtual-camera` in `host.rs` |
| 21 | 19, 20 | runs timeboxed spike 9.7-2 DXGI `MFCreateDXGISurfaceBuffer` (`greencam-gpu` `hal-interop` D3D12→D3D11) atop working 2D CPU sink |
| 22 | 19, 20 | builds WiX v5 64-bit `perMachine` `.msi` bundling `greencam.exe` + `greencam_media_source.dll` + declarative `<Class>` COM registration + VC++ CRT check |
| 23 | 16, 22 | enables `windows-latest` in `ci.yml` and WiX v5 `.msi` in `release.yml` once M8+M9 build green |
| 24 | all | runs full M8 + M9 hardware verification, per-consumer matrix, writes `results.md`, closes spikes 9.7-2 and 9.7-4 |

Critical path: 2 → 8 → 12 → 17 → 18 → 19 → 20 → 22 → 23 → 24.

## 3. File ownership

| File or area | Owner tasks, in order |
| :--- | :--- |
| design doc §9.2 / §10 (AM-38), `docs/design/01-io-portability.md` §3, §4, §7 Windows rows | 1 |
| `scripts/bootstrap/Windows.ps1` | 2 (SAC + toolchain bootstrap) → 10 (ORT archive + venv + verify) |
| `crates/greencam-plugin/src/manifest.rs` | 2 |
| `crates/greencam-core/tests/cfg_and_abi_gates.rs` | 2 → 13 |
| `crates/greencam-gpu/**` | 3 → 21 (`hal-interop` DXGI import helper) |
| `docs/modules/m8-m9-for-windows-11/spec.md` §8.1 table | 4 |
| `crates/greencam-io/src/python_tools.rs`, `scripts/simplify-onnx-model.py`, `scripts/export-paddle-onnx.py` | 5 |
| `crates/greencam-plugin/src/manager/{mod.rs, archive.rs}` | 6 |
| `crates/greencam-ui/src/app/persistence.rs` | 7 |
| root `Cargo.toml` (`[workspace] exclude`), `crates/greencam-io/windows-vcam/**` | 17 (stub spike) → 19 (full COM source) → 21 (DXGI spike) |
| `crates/greencam-io/{Cargo.toml, src/lib.rs, src/frame_slot.rs, src/avfoundation_map.rs, src/negotiate.rs, src/windows/mod.rs}` | 8 → 18 → 21 (`hal-interop`) |
| `crates/greencam-io/src/host.rs` | 8 → 14 → 15 → 20 |
| `crates/greencam-io/src/plane_copy.rs`, `crates/greencam-io/tests/capture_mf_1080p.rs` | 9 → 12 |
| `crates/greencam-io/src/{mf_map.rs, windows/capture.rs, windows/permission.rs}` | 8 (stub) → 12 → 18 (self-capture filter) |
| `crates/greencam-io/src/{shell.rs, windows/shell.rs}`, `crates/greencam-ui/src/main.rs` | 8 (stub) → 13 |
| `crates/greencam-io/src/{setup_helper.rs, windows/setup_helper.rs}`, `crates/greencam-ui/src/frontend/egui/panels/modals.rs`, `crates/greencam-ui/src/app/{keys.rs, i18n.rs}` | 8 (stub) → 13 (Help link keys) → 14 → 15 |
| `crates/greencam-ai/src/{ep.rs, manager.rs}` | 11 → 15 |
| `crates/greencam-ui/src/app/pipeline.rs` | 15 |
| `crates/greencam-ui/src/frontend/egui/window.rs` | 13 → 16 |
| `crates/greencam-io/src/vcam_shm.rs` | 18 |
| `crates/greencam-io/src/windows/mf_output.rs`, `crates/greencam-io/tests/mf_virtual_camera_1080p60.rs` | 20 → 21 |
| `packaging/windows/GreenCam.wxs`, `scripts/package-windows-msi.ps1` | 22 |
| root `README.md`, `docs/decisions/2026-12-18-virtual-camera-setup-helper.md` | 10 → 23 (Windows `.msi` SmartScreen + Smart App Control notice in `README.md`) |
| `.github/workflows/{ci.yml, release.yml}` | 23 |
| `docs/modules/m8-m9-for-windows-11/results.md`, this directory's `README.md`, design doc §9.7 (spikes 9.7-2 & 9.7-4) | 24 |

## 4. Tasks

### Wave 0 (M8 Foundation & Probes)

#### Task 1 — Design-doc amendment (AM-38)

* **Decisions:** W1–W5. **Skill:** docs rules in [`../../README.md`](../../README.md).
* **Files:** `docs/greencam_architecture_design_document.md` §9.2 Windows "Rust path" cell and §10
  (new AM-38); `docs/design/01-io-portability.md` §3, §4, §7 Windows rows.
* **Change:** AM-38 records W1 (direct `windows = "0.62"` Media Foundation bindings; `nokhwa`
  dropped on Windows), W2 (MF built-in MJPEG MFT decode only for MJPG modes, with `wire_format =
  Some(RawCaptureFormat::Mjpg)` keeping AM-25's 30 Hz gate intact), W3 (pure GUI Windows release
  build), and W4 (WiX v5 `.msi` installer). No §5 budget number and no `06` gate changes.
* **Acceptance:**
  * [ ] `python3 scripts/check-docs.py --strict` exit 0.
  * [ ] No number changed in `docs/design/06-roadmap.md` or design doc §5.

#### Task 2 — Fresh-PC Smart App Control check, toolchain bootstrap & build green

* **Findings:** PL-1, CORE-1, DEV-1 (toolchain half). **Skill:** `ponytail`, `test-driven-development`.
* **Files:** `scripts/bootstrap/Windows.ps1` (initial check/bootstrap: Smart App Control registry
  check `VerifiedAndReputablePolicyState`, `vswhere` MSVC Build Tools + Registry Windows 11 SDK
  check, VC++ Redistributable `vcruntime140.dll`, Rust `1.100.0` + `wasm32-unknown-unknown`,
  Python 3.12), `crates/greencam-plugin/src/manifest.rs`,
  `crates/greencam-core/tests/cfg_and_abi_gates.rs`.
* **Change:** Bootstrap the fresh Windows 11 PC so `cargo` and MSVC `link.exe` work cleanly. Split
  the directory-as-file check in `symlink_escape_is_rejected` into an OS-blind unit test, guard the
  `std::os::unix::fs::symlink` test with `#[cfg(unix)]`, and add its count-1 entry to
  `CFG_ALLOWLIST`. Fix any Windows-only `clippy -D warnings` hits discovered on first compile.
* **Acceptance (Windows 11):**
  * [ ] `scripts/bootstrap/Windows.ps1` verifies Smart App Control == `0`, MSVC Build Tools
    (`vswhere`), Windows 11 SDK (`Installed Roots`), `vcruntime140.dll`, `rustc`/`cargo` (≥ 1.92),
    `wasm32-unknown-unknown`, and Python 3.12.
  * [ ] `cargo fmt --all -- --check` and `cargo clippy --locked --all-targets --all-features -- -D warnings` exit 0.
  * [ ] `cargo test --workspace` compiles cleanly and runs every test binary (GPU findings → Task 3).
  * [ ] `cfg_scan_only_greencam_io` passes.

#### Task 3 — AMD DX12 / Vulkan GPU verification on Windows 11

* **Findings:** GPU-1. **Skill:** `systematic-debugging` before any fix.
* **Files:** `crates/greencam-gpu/**` (only if a production defect is found).
* **Steps:** Run `cargo test -p greencam-gpu` on default DX12 and with `WGPU_BACKEND=vulkan`
  (AMD Adrenalin). Verify `timing_source_and_unattributed_blit_readback`, `composable_layers`, and
  `device_lost_recovery_quarantine`. Record AMD adapter info, Adrenalin version, `TIMESTAMP_QUERY`,
  and `composite_5layers_1080p` / `composite_10layers_1080p` median and p95.
* **Acceptance:**
  * [ ] Every `greencam-gpu` unit and integration test passes on Windows 11 DX12 (Vulkan recorded).
  * [ ] If production code changes: root cause in commit message + before/after bench median/p95.

#### Task 4 — Windows ONNX Runtime spike (AMD GPU)

* **Findings:** AI-1, IO-4 (probe part). **Skill:** `systematic-debugging`.
* **Files:** `docs/modules/m8-m9-for-windows-11/spec.md` §8.1 table only. No code.
* **Steps:** Test `Microsoft.ML.OnnxRuntime.DirectML` + `Microsoft.AI.DirectML` NuGets and
  `onnxruntime-win-x64-1.32.0.zip` (plus `onnxruntime-win-x64-gpu` check without CUDA) with
  `ORT_DYLIB_PATH` against `ort 2.0.0-rc.15` (`api-29`) on the AMD GPU host:
  1. Verify exact NuGet contents (`DirectML.dll` origin) and localized `LoadLibraryExW` preload
     without `SetDefaultDllDirectories` or `PATH` edits, confirming `System32\onnxruntime.dll` and
     `System32\DirectML.dll` are bypassed.
  2. Check whether `ort` auto-sets `enable_mem_pattern(false)` and sequential execution for DirectML.
  3. Record available EPs (`DirectML`, `WebGPU`, `OpenVINO`, `XNNPACK`, `CPU`).
  4. Test all 3 catalog models (`PP-HumanSegV2-Lite`, `PP-MattingV2`, `BEN3`): download,
     `simplify-onnx-model.py` on Python 3.12, session create, and median/p95 on DirectML vs WebGPU
     vs CPU.
* **Acceptance:**
  * [ ] Spec §8.1 table filled with exact version(s), URL(s), SHA-256(s), companion DLL list,
    DirectML session-option verdict, EP report, and per-model timings/errors.
  * [ ] Failing models recorded as follow-ups, never removed from the catalog.

#### Task 5 — Cross-platform Python venv (`python -m pip`, `LOCALAPPDATA`) and script re-exec

* **Findings:** IO-5. **Skill:** `test-driven-development`, `ponytail`.
* **Files:** `crates/greencam-io/src/python_tools.rs`, `scripts/simplify-onnx-model.py`,
  `scripts/export-paddle-onnx.py`.
* **Change:** Spec §8.4:
  * Accept the platform-resolved venv dir (`cache_dir(APP_DIRS_ID)\onnxsim-venv` on Windows;
    `${XDG_CACHE_HOME:-$HOME/.cache}/greencam/onnxsim-venv` on Unix); pick `Scripts\python.exe` on
    Windows vs `bin/python` on Unix; run `<venv_python> -m pip install --upgrade pip onnx onnxsim`
    on every OS (eliminates `pip.exe` self-upgrade failure on Windows).
  * Update both Python scripts for `os.name == "nt"` (`LOCALAPPDATA` D7 venv path,
    `Scripts\python.exe`, `[venv_python, "-m", "pip", ...]`, and `subprocess.run` synchronous
    re-exec replacing `os.execve`).
* **Acceptance:**
  * [ ] Unit tests in `python_tools.rs` cover Windows `LOCALAPPDATA` D7 dir, Unix XDG/HOME dir,
    and `python -m pip` invocation on every OS.
  * [ ] Running `python scripts/simplify-onnx-model.py` on Windows 11 builds
    `%LOCALAPPDATA%\greencam\GreenCam\cache\onnxsim-venv`, streams stdout synchronously, and writes
    a valid `.onnx` before exiting 0.

#### Task 6 — Plugin Manager Windows file-locking and archive hygiene

* **Findings:** PL-2. **Skill:** `test-driven-development`, `ponytail`.
* **Files:** `crates/greencam-plugin/src/manager/{mod.rs, archive.rs}`.
* **Change:** Spec §9.4: bounded transient `PermissionDenied` retry on `fs::rename` and
  `fs::remove_dir_all`; skip case-insensitive `Thumbs.db` and `desktop.ini` in
  `is_os_metadata_entry`.
* **Acceptance:**
  * [ ] Unit tests prove retry recovers from transient `PermissionDenied`, fails fast on `NotFound`,
    and skips `Thumbs.db` / `desktop.ini`.

#### Task 7 — Settings & Look `write_atomic` handle-close fix

* **Findings:** UI-1. **Skill:** `test-driven-development`, `ponytail`.
* **Files:** `crates/greencam-ui/src/app/persistence.rs`.
* **Change:** Spec §9.5: `drop(file);` after `file.sync_all()?;` and before `fs::rename(&tmp, path)`.
* **Acceptance:**
  * [ ] Repeated atomic overwrite test of `settings.toml` and Look `.toml` files passes on Windows 11.

### Wave A (M8 Scaffolding & Tooling)

#### Task 8 — `greencam-io` Windows foundation

* **Findings:** IO-1 (structure). **Depends on:** 2. **Skill:** `ponytail`, `test-driven-development`.
* **Files:** §3 rows owned by 8.
* **Change:** Add `backend-windows` + `sink-mf-vcam` features and target-gated `windows = "0.62"`
  with exact §4.2 feature list; add both to `desktop`; promote `LatestFrameSlot` to `frame_slot.rs`;
  add `RawCaptureFormat::Rgb32`; create compiling stubs for `mf_map.rs` and
  `windows/{mod,capture,permission,setup_helper,shell}.rs` plus Windows dispatch arms in `host.rs`.
* **Acceptance:**
  * [ ] PR note for `windows` dep (MIT OR Apache-2.0, MSRV ≤ 1.92, already locked at `0.62.2`).
  * [ ] `Rgb32` and `frame_slot` unit tests pass.
  * [ ] `cargo tree` confirms Windows links no `nix`/`turbojpeg`/`objc2*`/`wgpu` under `greencam-io`.
  * [ ] App builds and runs with `--mock` on Windows 11.

#### Task 9 — `plane_copy` negative stride & MF capture test scaffold

* **Findings:** IO-1. **Depends on:** 8. **Skill:** `test-driven-development`, `rust-performance`.
* **Files:** `crates/greencam-io/src/plane_copy.rs`, `crates/greencam-io/tests/capture_mf_1080p.rs`.
* **Change:** Add signed-stride (`isize`) bottom-up row copy in `plane_copy.rs` covering both
  `Lock2D` (scanline-0 pointer) and `Lock` (buffer-start pointer) conventions for `Rgb32`; scaffold
  `capture_mf_1080p.rs` (`#[ignore]`: 300 frames, latest-frame-wins, `countme` zero-alloc `poll`,
  monotonic `pts_ns`, clean close).
* **Acceptance:**
  * [ ] `plane_copy` unit tests cover positive stride, both negative-stride conventions, odd
    heights, and short buffers on every OS; `capture_mf_1080p.rs` compiles cleanly.

#### Task 10 — Complete Windows developer bootstrap script & docs

* **Findings:** DEV-1. **Depends on:** 2, 4, 5. **Skill:** `ponytail`.
* **Files:** `scripts/bootstrap/Windows.ps1`, root `README.md`,
  `docs/decisions/2026-12-18-virtual-camera-setup-helper.md` (Windows 11 section + date bump).
* **Change:** Spec §8.2: add Task 4's pinned ONNX Runtime download (`$ProgressPreference = 'SilentlyContinue'`,
  UTF-8 encoding, SHA-256 verify, skip-if-installed) and `onnxsim-venv` (`Scripts\python.exe -m pip`)
  to `Windows.ps1`; update root `README.md` and the setup-helper decision doc.
* **Acceptance:**
  * [ ] First run installs ONNX Runtime + `onnxsim-venv` and exits 0; second run is a no-op (exit 0).
  * [ ] Wrong SHA-256 deletes temp file and exits 1; constants match Rust (Task 14 unit test).
  * [ ] `python3 scripts/check-docs.py --strict` exit 0.

#### Task 11 — Generalized EP fallback, DirectML options & Model Manager Windows safety

* **Findings:** AI-2, AI-3, AI-1 (session options). **Depends on:** 4. **Skill:**
  `test-driven-development`, `rust-performance`.
* **Files:** `crates/greencam-ai/src/{ep.rs, manager.rs}`.
* **Change:** Spec §9.1–§9.2 & §8.4: generalize `session_attempts` so any GPU EP failure cascades
  down to `Xnnpack`/`Cpu`; add `set_allow_bare_runtime_name(bool)` so Windows never falls through
  to `System32\onnxruntime.dll`; apply DirectML `with_memory_pattern(false)` / sequential execution
  if Task 4 required it; add transient `PermissionDenied` rename retry and `\\?\` / `\\?\UNC\`
  `file://` URI cleanup in `manager.rs`.
* **Acceptance:**
  * [ ] Unit tests prove `DirectMl`/`Cuda`/`WebGpu` failure cascades, `allow_bare_runtime_name(false)`
    returns a clean missing-runtime error, and `\\?\` + `\\?\UNC\` URIs normalize cleanly.
  * [ ] All 3 catalog models build a session on the AMD GPU host with EP label, median, and p95.

### Wave B (M8 Core Backends)

#### Task 12 — Media Foundation capture & ConsentStore permission

* **Findings:** IO-1, IO-2. **Depends on:** 8, 9. **Skill:** `test-driven-development`,
  `rust-performance`.
* **Files:** `crates/greencam-io/src/{mf_map.rs, windows/capture.rs, windows/permission.rs}`,
  `crates/greencam-io/tests/capture_mf_1080p.rs`.
* **Change:** Spec §5.1–§5.3: pure `mf_map.rs` tables, Group Policy + ConsentStore registry probe
  (verifying build 26300 prompt string), and async `IMFSourceReader` `WinCapture` (enumerate modes
  via `CreatePresentationDescriptor` before reader creation, skip IR/depth `L8`/`D16` cameras,
  pin MJPG decoder output subtype, `Arc<SharedState>` callback, balanced `CoUninitialize` on
  `S_OK`/`S_FALSE`, `media_source.Shutdown()` before `MFShutdown`, 2 s privacy-denial watchdog).
* **Acceptance:**
  * [ ] All `mf_map` unit tests pass on every OS.
  * [ ] `capture_mf_1080p` passes on the USB webcam (0 `poll` allocs, monotonic `pts_ns`, clean
    close; USB2 MJPG vs raw mode recorded).
  * [ ] Disabling Windows Camera privacy toggle returns `Denied(Consent)` + verbatim remediation
    (verified both at probe and via the 2 s watchdog); physical USB unplug triggers `DeviceLost`.

#### Task 13 — Pure GUI release build, fatal error dialog, Help link & no-window subprocesses

* **Findings:** IO-6, UI-2, CORE-1, W3. **Depends on:** 8. **Skill:** `test-driven-development`,
  `ponytail`.
* **Files:** `crates/greencam-io/src/{shell.rs, windows/shell.rs}`,
  `crates/greencam-ui/src/main.rs`, `crates/greencam-ui/src/frontend/egui/window.rs`,
  `crates/greencam-ui/src/app/{keys.rs, i18n.rs}`,
  `crates/greencam-core/tests/cfg_and_abi_gates.rs`.
* **Change:** Spec §7.2–§7.3: add `configure_background_command(&mut Command)` (`CREATE_NO_WINDOW`)
  and `show_fatal_error(title, msg)` (`MessageBoxW` on Windows); add
  `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` + panic `crash.log` hook in
  `main.rs` (updating `main.rs` in `CFG_ALLOWLIST` from count `1` → `2`); add a compact **Help /
  Docs** link in Studio opening the GitHub docs via `OpenUrl::new_tab`.
* **Acceptance:**
  * [ ] `cfg_scan_only_greencam_io` and `ui_boundary_scan` pass.
  * [ ] Double-clicking release `greencam.exe` opens only the Studio GUI window (no black console);
    fatal startup failure displays `MessageBoxW`.
  * [ ] Clicking Help opens the GitHub documentation; Alt+F4 with dirty Look opens the quit modal.

#### Task 14 — Dependencies Installer on Windows 11

* **Findings:** IO-3, IO-4 (lookup half). **Depends on:** 4, 5, 8. **Skill:**
  `test-driven-development`.
* **Files:** `crates/greencam-io/src/{setup_helper.rs, windows/setup_helper.rs, host.rs}`,
  `crates/greencam-ui/src/frontend/egui/panels/modals.rs`,
  `crates/greencam-ui/src/app/{keys.rs, i18n.rs}`.
* **Change:** Spec §8.3: `windows_recipe` in `setup_helper.rs` (`python -m pip` preview,
  skip-if-installed ORT step, UTF-8 + `$ProgressPreference = 'SilentlyContinue'`),
  `needs_elevation() == false` on Windows, OS-blind missing-package-manager hint in `modals.rs`,
  DXGI GPU vendor probe (skipping software adapter `0x1414`), registry `CurrentBuildNumber` OS
  label, `winget --version` probe, and `CREATE_NO_WINDOW` PowerShell streaming runner.
* **Acceptance:**
  * [ ] Pure unit tests for `windows_recipe`, `parse_windows_progress`, `app_data_dir` matching
    `directories::ProjectDirs::from(APP_DIRS_ID)`, and
    `bootstrap_script_matches_windows_ort_constants` pass; Linux/macOS tests unchanged.
  * [ ] On Windows 11 with `$ORT_HOME` moved aside: modal shows `AMD` GPU and Missing
    `AI Runtime (onnxruntime.dll)`, Install streams progress with zero console flash, Re-check turns
    Ready.

### Wave C (M8 Wiring & Checkpoint)

#### Task 15 — Runtime lookups, localized companion DLL preload & Python wiring

* **Findings:** IO-4, IO-5 (wiring), IO-6 (AI wiring). **Depends on:** 5, 11, 13, 14.
  **Skill:** `test-driven-development`.
* **Files:** `crates/greencam-io/src/{host.rs, windows/setup_helper.rs}`,
  `crates/greencam-ai/src/{ep.rs, manager.rs}`, `crates/greencam-ui/src/app/pipeline.rs`.
* **Change:** Spec §8.4 and §7.2: wire `python3_path`, localized `LoadLibraryExW`
  `prepare_runtime_library_dir`, `set_allow_bare_runtime_name(allow_bare_onnxruntime_fallback())`,
  and `ModelManager::with_command_configurator(configure_background_command)` from `pipeline.rs`.
* **Acceptance:**
  * [ ] Resolver unit tests cover `ORT_DYLIB_PATH`, `$ORT_HOME\lib`, `<exe_dir>`, D7 venv
    `Scripts\python.exe`, `py -3.12`, real `python.exe`, and rejection of `\Microsoft\WindowsApps\`
    stubs.
  * [ ] Release `greencam.exe` starts matting without `ORT_DYLIB_PATH`, never loads
    `System32\onnxruntime.dll`, and runs Model Manager download + `simplify-onnx-model.py` with
    zero flashing console windows.

#### Task 16 — UI runtime verification (pickers, DPI, minimize/restore)

* **Findings:** UI-3, UI-4. **Depends on:** 13. **Skill:** `systematic-debugging`, then
  `test-driven-development`.
* **Files:** `crates/greencam-ui/src/frontend/egui/window.rs` (only if checks fail).
* **Change:** Spec §10.1: verify all three `rfd` pickers, mixed-DPI monitor moves, Windows Snap,
  and minimize (`0×0`) + restore in release `greencam.exe`. Fix only failures, keeping `greencam-ui`
  `cfg`-free.
* **Acceptance:**
  * [ ] All check outcomes recorded; `ui_boundary_scan` and `cfg_scan_only_greencam_io` pass.

> **Checkpoint — M8 Preview Verified:** Before starting Wave D, confirm `cargo test --workspace`,
> `capture_mf_1080p`, `preview_demo_windows`, and `host_capture_system_gate_p95` pass on the
> Windows 11 AMD + USB webcam host.

### Wave D (M9 — Windows Media Foundation Virtual Camera)

#### Task 17 — Frame Server Session 0 IPC & ACL spike (stub COM DLL)

* **Findings:** IO-7 (IPC lifecycle & ACL verification). **Depends on:** 12, 15. **Skill:**
  `systematic-debugging`, `ponytail`.
* **Files:** root `Cargo.toml` (`exclude = ["crates/greencam-io/windows-vcam"]`),
  `crates/greencam-io/windows-vcam/**` (minimal stub DLL).
* **Change:** Spec §6.2: scaffold `crates/greencam-io/windows-vcam/` (`cdylib`, `unsafe_code = "deny"`),
  register a minimal stub COM `IMFActivate` in an ACL-readable folder via dev `regsvr32`, launch a
  camera consumer (Windows Camera app), and log Frame Server's exact process identity, session ID,
  token SID, received `IMFActivate` attributes, and cross-session shared-memory reachability +
  least-privilege DACL (`FILE_MAP_READ` for `LOCAL SERVICE`, `FILE_MAP_READ | WRITE` for user SID).
  Lock the single IPC handoff mechanism before Task 18 begins.
* **Acceptance:**
  * [ ] Written spike note confirms Frame Server loads the stub DLL and proves the exact
    cross-session shared-memory + consumer-attached signaling design.
  * [ ] `cargo test --workspace` and `cfg_scan_only_greencam_io` stay green.

#### Task 18 — Seqlock shared-memory ring (`vcam_shm.rs`) & Windows self-capture filter

* **Findings:** IO-7. **Depends on:** 17. **Skill:** `test-driven-development`, `rust-performance`.
* **Files:** `crates/greencam-io/src/vcam_shm.rs`, `crates/greencam-io/src/lib.rs`,
  `crates/greencam-io/src/windows/capture.rs`.
* **Change:** Spec §6.2 & §6.5: implement the plain `#[repr(C)]` 3-slot NV12 ring with per-slot
  `seq: AtomicU64` seqlock (tear-free, zero consumer writes to frame buffer), `generation`, and
  `producer_heartbeat_qpc` + `qpc_freq` (stale > 250 ms → placeholder); add Windows self-capture
  filtering in `windows/capture.rs`.
* **Acceptance:**
  * [ ] `vcam_shm` unit tests (size/align assertions, seqlock tear detection, stale QPC heartbeat,
    oversized-frame rejection) pass on every OS.
  * [ ] Self-capture filter unit test excludes GreenCam's virtual camera while keeping physical
    cameras.

#### Task 19 — COM media source DLL (`crates/greencam-io/windows-vcam/`)

* **Findings:** IO-7. **Depends on:** 18. **Skill:** `test-driven-development`, `rust-performance`.
* **Files:** `crates/greencam-io/windows-vcam/**`.
* **Change:** Spec §6.1–§6.2: implement full `greencam_media_source.dll` sharing `vcam_shm.rs` via
  `#[path = "../src/vcam_shm.rs"] mod vcam_shm;` — exporting `DllGetClassObject`, `DllCanUnloadNow`,
  dev-only `DllRegisterServer`/`DllUnregisterServer`, `IClassFactory`, `IMFActivate`,
  `IMFMediaSourceEx` (+ `GetSourceAttributes`), `IMFGetService`, `IKsControl`
  (`ERROR_SET_NOT_FOUND`), `IMFSampleAllocatorControl`, `IMFMediaEventQueue`, required
  `MF_DEVICESTREAM_*` attributes, and `IMFMediaStream` (advertising producer's active NV12 layout
  only, MF work-queue timer–paced `RequestSample`, `MFCreate2DMediaBuffer`,
  `SetSampleTime(MFGetSystemTime())` + capture `pts_ns` custom attribute, dark-slate placeholder
  when QPC heartbeat > 250 ms stale). Wrap every COM / `extern "system"` entry in `catch_unwind`
  with `// SAFETY:`.
* **Acceptance:**
  * [ ] `cargo build --release --manifest-path crates/greencam-io/windows-vcam/Cargo.toml` succeeds
    with zero warnings.
  * [ ] `cfg_scan_only_greencam_io` stays green.
  * [ ] Dev `regsvr32` / `regsvr32 /u` registers and unregisters cleanly; Windows Camera app opens
    the virtual camera and renders the neutral placeholder when no producer is streaming.

#### Task 20 — `MfVirtualCameraOutput: Output` & host sink wiring

* **Findings:** IO-7. **Depends on:** 18, 19. **Skill:** `test-driven-development`,
  `rust-performance`.
* **Files:** `crates/greencam-io/src/windows/mf_output.rs`, `crates/greencam-io/src/host.rs`,
  `crates/greencam-io/tests/mf_virtual_camera_1080p60.rs`.
* **Change:** Spec §6.3 & §6.5: implement `MfVirtualCameraOutput` (`MFCreateVirtualCamera` with
  string CLSID `sourceId` + `[KSCATEGORY_VIDEO_CAMERA, KSCATEGORY_VIDEO, KSCATEGORY_CAPTURE]`,
  `CurrentUser`, `Session`, `Start(None)`, lazy ~250 ms IPC attach in `submit`, skip pixel copy
  when no consumer attached, zero-alloc seqlock NV12 write + QPC heartbeat, `Stop`/`Remove`/`Shutdown`
  on drop); expose `MF_VIRTUAL_CAMERA_SINK_ID = "mf-virtual-camera"` in `enumerate_output_sinks()`
  and `create_output_sink()`; write `#[ignore]` `mf_virtual_camera_1080p60` hardware test.
* **Acceptance:**
  * [ ] Unit tests cover OS build floor (< 22000 → `NeedsSystemInstall`), missing CLSID →
    `NeedsSystemInstall`, lazy-attach skip-copy behavior, and zero-alloc `submit`.
  * [ ] `mf_virtual_camera_1080p60` streams 1080p60 NV12 visible live in Windows Camera app and
    Edge/Chrome; output stage median & p95 ≤ 1.0 ms; stopping removes the camera cleanly.

#### Task 21 — Timeboxed Spike 9.7-2: DXGI `MFCreateDXGISurfaceBuffer` (`hal-interop`)

* **Findings:** IO-7, spike 9.7-2 (`06-roadmap.md` §5, `01` #2, #11). **Depends on:** 19, 20.
  **Skill:** `rust-performance`, `systematic-debugging`.
* **Files:** `crates/greencam-gpu/**` (`hal-interop` `create_texture_from_hal` helper per
  AGENTS.md), `crates/greencam-io/Cargo.toml` (`hal-interop` feature),
  `crates/greencam-io/src/windows/mf_output.rs`, `crates/greencam-io/windows-vcam/**`,
  `crates/greencam-io/tests/mf_virtual_camera_1080p60.rs`.
* **Change:** Spec §6.4 (1-day timebox): behind optional `hal-interop`, test external shareable
  D3D12 resource imported via `greencam-gpu` `create_texture_from_hal` → named NT shared handle
  with `LOCAL SERVICE` ACL → `ID3D11Device1::OpenSharedResourceByName` → `MFCreateDXGISurfaceBuffer`
  in `windows-vcam`, measuring whether Frame Server accepts GPU buffers or forces the 2D CPU path,
  plus end-to-end capture→camera latency and `IMF2DBuffer2` stride.
* **Acceptance:**
  * [ ] Written go/no-go verdict + latency & stride numbers ready for Task 24 to append to design
    doc §9.7 item 2.
  * [ ] Default non-`hal-interop` build stays `wgpu`-free and passes all gates.

### Wave E (WiX v5 MSI Packaging, CI & Final Hardware Verification)

#### Task 22 — WiX v5 `.msi` installer (`GreenCam.wxs` + `package-windows-msi.ps1`)

* **Findings:** CI-1, W4, `01` #8 (HKLM COM installer split). **Depends on:** 19, 20.
  **Skill:** `ponytail`.
* **Files:** `packaging/windows/GreenCam.wxs`, `scripts/package-windows-msi.ps1`.
* **Change:** Spec §10.3: author WiX v5 `GreenCam.wxs` (`Scope="perMachine"`, `-arch x64`,
  `ProgramFiles64Folder`, fixed `UpgradeCode`, `MajorUpgrade`, declarative
  `<Class Context="InprocServer32" ThreadingModel="both">` on `greencam_media_source.dll`, VC++
  2015–2022 Redistributable x64 LaunchCondition, Start Menu shortcut, Restart Manager). Write
  `scripts/package-windows-msi.ps1` building `greencam.exe` + `greencam_media_source.dll` and
  producing `dist/GreenCam-<version>-windows-x86_64.msi` with pinned WiX v5 (`5.0.2`).
* **Acceptance:**
  * [ ] Installing the `.msi` on Windows 11 places files in `C:\Program Files\GreenCam\`, writes
    64-bit `HKLM\SOFTWARE\Classes\CLSID` (not `WOW6432Node`), creates Start Menu shortcut, and
    launches Studio with Virtual Camera `Ready`.
  * [ ] Major upgrade and uninstall via Settings → Installed Apps cleanly replace/remove files,
    shortcut, and `HKLM` CLSID.

#### Task 23 — Windows CI and release workflow (WiX v5 `.msi`)

* **Findings:** CI-1, W4. **Depends on:** 16, 22. **Skill:** `ponytail`.
* **Files:** `.github/workflows/ci.yml`, `.github/workflows/release.yml`, root `README.md`
  (Windows `.msi` install section + unsigned SmartScreen and Smart App Control notices).
* **Change:** Spec §10.3: add `windows-latest` to `ci.yml` (`fmt`, `clippy`, `test`,
  `windows-vcam` build; docs gate stays on Linux leg); add `build-windows` job to `release.yml`
  installing pinned `wix --version 5.0.2`, producing `GreenCam-<version>-windows-x86_64.msi`, and
  adding it to `SHA256SUMS.txt` and VirusTotal badges.
* **Acceptance:**
  * [ ] `ci.yml` `windows-latest` job passes green (including headless `greencam-gpu` on WARP).
  * [ ] `release.yml` dry-run `workflow_dispatch` produces and uploads the `.msi`.
  * [ ] `python3 scripts/check-docs.py --strict` exit 0.

#### Task 24 — Full Windows 11 M8+M9 hardware run, `results.md`, and spikes 9.7-2 / 9.7-4 closure

* **Depends on:** all. **Skill:** `verification-before-completion`.
* **Files:** `docs/modules/m8-m9-for-windows-11/results.md` (new, metadata block), this directory's
  `README.md`, `docs/greencam_architecture_design_document.md` §9.7 (spike 9.7-2 conclusion, plus
  spike 9.7-4 conclusion once Linux + macOS + Windows M8 runs are all recorded), and
  `docs/design/01-io-portability.md` §5 Windows stride row.
* **Commands (Windows 11 AMD GPU + USB webcam, installed `.msi` / bootstrapped environment):**

  ```powershell
  cargo test -p greencam-io --all-features --test capture_mf_1080p -- --ignored --nocapture
  cargo test -p greencam-io --all-features --test system_gate_framework_p95 host_capture_system_gate_p95 -- --ignored --nocapture
  cargo test -p greencam-io --all-features --test system_gate_total_active_p95 host_capture_total_active_p95 -- --ignored --nocapture
  cargo test -p greencam-ui --test preview_demo preview_demo_windows -- --ignored --nocapture
  cargo test -p greencam-io --all-features --test mf_virtual_camera_1080p60 -- --ignored --nocapture
  cargo bench
  ```

* **Also:** run the full M8 + M9 manual QA checklist and per-consumer matrix (spec §11) on the
  `.msi`-installed app.
* **Acceptance:**
  * [ ] Framework and total-active system gate p95 within AM-25 for the observed capture class
    (raw YUV ≤ 11.5 ms or MJPG 30 Hz ≤ 22.0 ms), and M9 virtual-camera output ≤ 1.0 ms (median &
    p95), or a written over-budget finding (never a quiet re-baseline).
  * [ ] Diagnostics displays real AMD DX12 GPU stage times (`GPU-1`), and DirectML + wgpu DX12
    contention is recorded.
  * [ ] Per-consumer matrix complete: Windows Camera app + Edge/Chrome pass (gated); OBS, Teams,
    Zoom recorded; DirectShow fallback verdict (`01` #11) documented.
  * [ ] `results.md` written and indexed; spike 9.7-2 conclusion appended to design doc §9.7
    (spike 9.7-4 appended if Linux + macOS + Windows are all complete); `python3 scripts/check-docs.py --strict` exit 0.

## 5. Risks

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| Clean Windows 11 22H2+ has Smart App Control enabled (`1` or `2`), blocking unsigned builds, cargo build scripts, and `greencam_media_source.dll` | High | Task 2 checks `VerifiedAndReputablePolicyState` up front and stops with instructions; documented in `README.md` |
| Fresh Windows PC lacks MSVC Build Tools, Windows 11 SDK, or VC++ Redistributable (`vcruntime140.dll`) | High | Task 2 runs `Windows.ps1` (`vswhere` + SDK + `vcruntime140.dll`); `.msi` checks VC++ Redistributable via LaunchCondition |
| Frame Server (`LOCAL SERVICE`, Session 0) lazy-loads DLL on first consumer open and enforces strict ACLs | High | Dedicated Wave D Task 17 stub-DLL spike locks one proven IPC + least-privilege DACL before full M9 build; WiX `.msi` installs DLL in 64-bit `Program Files\GreenCam\` |
| Frame Server rejects `MFCreateDXGISurfaceBuffer` (D3D11/DXGI GPU) for software camera sources | Medium | Tear-free 2D CPU `MFCreate2DMediaBuffer` NV12 path ships unconditionally in Tasks 18–20; DXGI stays timeboxed behind `hal-interop` spike 9.7-2 (Task 21) |
| Windows 11 24H2+ inbox `System32\onnxruntime.dll` or `System32\DirectML.dll` hijacks dynamic load | High | Windows disables bare-name fallback (`allow_bare_onnxruntime_fallback == false`) and preloads companion DLLs by absolute path with `LoadLibraryExW` (never `SetDefaultDllDirectories`) |
| DirectML maintenance mode or AMD DX12 contention fails matting ops or needs `enable_mem_pattern(false)` | High | Verified in Wave 0 Task 4 on AMD GPU; Task 11 applies DirectML session options and cascades failing GPU EPs to WebGPU → XNNPACK → CPU |
| Windows Camera privacy toggle off causes silent black/no frames rather than `E_ACCESSDENIED` | Medium | Task 12 adds a 2 s no-sample watchdog that re-probes ConsentStore and surfaces `PermissionDenied(Consent)` |
| Media Foundation `IMFSourceReader` hangs on `Drop` or fires late callbacks after timeout | High | Async callback owns `Arc<SharedState>`, `Flush` + 500 ms timeout, `media_source.Shutdown()` strictly before `MFShutdown()` |
| OBS DShow / classic Zoom/Teams may not enumerate MF-only virtual cameras | Medium | Per-consumer matrix in Task 24 gates M9 on Windows Camera app + Edge/Chrome (MF) and measures OBS/Zoom/Teams honestly |
| Defender / Search Indexer locks `.staging/` files during plugin swap or uninstall | Medium | Bounded transient `PermissionDenied` retry in Task 6 + `drop(file)` before `rename` in Task 7 |
| `rayloc` does not support Windows | Low | Documented in `AGENTS.md`: run `rayloc scan --staged` from WSL/Linux/macOS prior to PR merge |

## 6. Windows 11 M8 + M9 exit checklist

* [ ] `cargo fmt --all -- --check`
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* [ ] `cargo test --workspace` (incl. `cfg_scan_only_greencam_io`, `app_dirs_single_identity`)
* [ ] `crates/greencam-io/windows-vcam` builds cleanly to `greencam_media_source.dll`
* [ ] `cargo bench` compared to the recorded baseline
* [ ] `python3 scripts/check-docs.py --strict`
* [ ] `rayloc scan --staged` (run on WSL/Linux/macOS per `AGENTS.md`)
* [ ] every spec §3 finding closed or recorded as accepted
* [ ] M8: `capture_mf_1080p`, `preview_demo_windows`, and both system gates reported (median & p95)
* [ ] M9: Task 17 IPC spike settled, `mf_virtual_camera_1080p60` and spike 9.7-2 measured (median & p95, stride, glass-to-glass latency), per-consumer matrix complete (Camera app + Edge/Chrome gated; OBS/Zoom/Teams recorded)
* [ ] `scripts/bootstrap/Windows.ps1` and Dependencies Installer verified on Windows 11
* [ ] WiX v5 64-bit `perMachine` `.msi` install/upgrade/uninstall verified; pure GUI release build (no console window, fatal `MessageBoxW`), Help link, privacy denial + watchdog, Model Manager, Plugin Manager, Alt+F4 dirty quit, pickers, multi-DPI, USB unplug `DeviceLost`, and self-capture filter verified
* [ ] `results.md` written and spike 9.7-2 (plus 9.7-4 if all 3 OSes complete) appended to design doc §9.7
