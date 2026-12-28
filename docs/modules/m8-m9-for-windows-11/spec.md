---
type: spec
summary: M8 and M9 on Windows 11 — findings register, architecture rules, Media Foundation capture, Media Foundation virtual camera (COM media source DLL, Session 0 IPC, spike 9.7-2), GUI subsystem and process hygiene, runtime dependencies, cross-crate adapters, WiX v5 MSI packaging, and test and measurement plan
status: drafting
date: 2026-12-27
---

# M8 + M9 Specification — Windows 11 Preview, Seam Honesty & Virtual Camera Output

**Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 (M8 & M9 rows)
· **Seam contract:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md)
§9 · **IO slice:** [`../../design/01-io-portability.md`](../../design/01-io-portability.md) ·
**Index and decisions:** [`README.md`](README.md) · **Tasks:** [`plan.md`](plan.md) ·
**macOS peer spec:** [`../m8-for-macos/spec.md`](../m8-for-macos/spec.md).

## 1. Method and baseline

Audit conducted on the target verification host — a relatively fresh Windows 11 PC (NT
`10.0.26300.0`, `x86_64`) with a **USB webcam** and an **AMD GPU**, without preinstalled
programming toolchains/libraries — at commit `5e8a187` (post-M8 macOS and Linux/macOS release
packaging), followed by an independent Windows/Rust systems review (applied in full below):

1. **Toolchain probe:** `rustc`, `cargo`, and MSVC Build Tools are not yet installed on this
   Windows host, so a live `cargo check`/`cargo test` run has not executed yet. Plan Wave 0 starts
   by bootstrapping the clean machine (Smart App Control check, MSVC Build Tools + Windows 11 SDK +
   VC++ Redistributable + Rust + Python 3.12 via `scripts/bootstrap/Windows.ps1`, Task 2) before
   capturing the live build, AMD DX12/Vulkan GPU, and DirectML/WebGPU ONNX Runtime baselines.
2. **Host hardware & OS implications:**
   * **Fresh Windows 11 Smart App Control (SAC):** Clean Windows 11 22H2+ installs default SAC to
     Evaluation (`2`) or Enforce (`1`), which blocks unsigned EXEs, `cargo` build scripts, `.msi`
     installers, and unsigned `greencam_media_source.dll` loaded by Frame Server with no "Run
     anyway" bypass. Task 2 verifies `VerifiedAndReputablePolicyState == 0` up front.
   * **AMD GPU on Windows 11:** `CUDA`/`TensorRT` (NVIDIA-only) and `MIGraphX`/`ROCm`
     (Linux-first) are unavailable in standard Windows ONNX Runtime builds, making **`DirectML`**
     and **`WebGPU`** the primary GPU EPs to validate in Task 4, and both **DX12** (default) and
     **Vulkan** (AMD Adrenalin) testable in Task 3.
   * **USB webcam:** mainstream USB2 UVC cameras typically expose **MJPG** at 1080p30/60 (and only
     5 fps raw YUY2 at 1080p, AM-14), making MJPG decoding (W2) and AM-33 mode ranking first-class
     verification paths, while physical unplug/replug makes `DeviceLost` directly testable.
   * **Clean Windows PC:** `onnxruntime.dll` depends on the MSVC 2015–2022 C++ Redistributable
     (`vcruntime140.dll` / `msvcp140.dll`), and Windows 11 24H2+ ships an older inbox
     `System32\onnxruntime.dll` that bare-name dynamic loading must never pick up.
3. **Full source review** of all six crates (`greencam-core`, `greencam-io`, `greencam-gpu`,
   `greencam-ai`, `greencam-plugin`, `greencam-ui`), `Cargo.lock`, `scripts/*.py`,
   `scripts/bootstrap/*`, and `.github/workflows/{ci,release}.yml`.

## 2. Architecture rules

### 2.1 Seam (unchanged, AM-37)

* All platform predicates (`cfg(target_os`, `cfg(unix`, `cfg(windows`, `target_family`), platform
  Cargo `[target.'cfg(...)']` tables, OS frameworks, and OS-specific `unsafe` live only under
  `crates/greencam-io/` (design doc §9.1, §9.6, `cfg_scan_only_greencam_io`). Every `unsafe` block
  carries `// SAFETY:`; `catch_unwind` wraps every `extern "system"` / `extern "C"` and COM
  callback (`IMFSourceReaderCallback`, `IMFActivate`, `IMFMediaSourceEx`, `IMFMediaStream`,
  `DllGetClassObject`, `DllRegisterServer`, `DllUnregisterServer`) entry.
* Other crates stay OS-blind: they receive paths, values, or facade calls; they gain no `cfg`
  (outside the reviewed `CFG_ALLOWLIST`) and no platform dependency. `greencam-ui` keeps its single
  `desktop` forwarding feature into `greencam-io`.
* `greencam-io` runtime dependencies stay `wgpu`-free on the standard mapped-ring path. The M9
  optional DXGI zero-copy spike (`io → gpu`) stays gated behind Cargo feature `hal-interop`, with
  all `as_hal` / `create_texture_from_hal` calls confined to `greencam-gpu` (`AGENTS.md`, AM-10).
* **COM media source DLL boundary:** `greencam_media_source.dll` lives in
  `crates/greencam-io/windows-vcam/`, listed under root `Cargo.toml` `[workspace] exclude` so Cargo
  never rejects the nested manifest and Linux/macOS workspace builds never touch it; `cfg_scan_only_greencam_io`
  already skips `crates/greencam-io/**`. It sets `[lints.rust] unsafe_code = "deny"` (per-block
  `// SAFETY:`), depends only on `windows`, and shares `vcam_shm.rs` via
  `#[path = "../src/vcam_shm.rs"] mod vcam_shm;` (zero `winit`/UI deps). All shared IPC structs are
  `#[repr(C)]` with compile-time size/alignment assertions (`AGENTS.md`).

### 2.2 Selection patterns and OS-facing areas (D6)

| Pattern | Use when | Windows 11 examples |
| :--- | :--- | :--- |
| **Trait object** | several implementations coexist at runtime | `WinCapture: Capture`, `MockCapture`, `PreviewSink: Output`, `MfVirtualCameraOutput: Output` |
| **Conditional facade** (`host.rs`, `shell.rs`) | one implementation per target | device & sink enumeration, ConsentStore permission probe, Dependencies Installer, ONNX Runtime & Python lookup, companion DLL preload, `CREATE_NO_WINDOW` subprocess helper, fatal startup `MessageBoxW` |

## 3. Findings register

| ID | Sev. | Crate / area | Finding | Evidence | Spec | Task |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| PL-1 | Blocker | plugin | Workspace test build does not compile on Windows: `symlink_escape_is_rejected` calls `std::os::unix::fs::symlink` without a `cfg(unix)` guard | `crates/greencam-plugin/src/manifest.rs:1959` | §9.3 | 2 |
| IO-1 | High | io | Windows capture is unimplemented: `enumerate_capture_devices` lists only `mock`, `open_capture` returns `NeedsSystemInstall`, `Cargo.toml` has no `backend-windows` feature, and `RawCaptureFormat` lacks `Rgb32` (`01` §4) | `crates/greencam-io/src/host.rs:105`, `:359`, `:415`, `crates/greencam-io/Cargo.toml:25`, `crates/greencam-io/src/lib.rs:58` | §5 | 8, 12 |
| IO-2 | High | io | Windows camera permission probe returns `PermissionState::Unknown`; Capability Access Manager ConsentStore + Group Policy (`LetAppsAccessCamera`) are unread, and desktop-app toggle denial can deliver black/no frames without `E_ACCESSDENIED` | `crates/greencam-io/src/host.rs:296` | §5.2 | 12 |
| IO-3 | High | io, ui | Dependencies Installer is Linux+macOS only: Windows returns an empty report (`recipe_available = false`), `Unsupported` with a stale `"Linux-only"` message, `needs_elevation() == true` (wrong for per-user Windows installs), POSIX `USER_VENV_PREVIEW`, and `modals.rs` only has a Homebrew-missing branch | `crates/greencam-io/src/host.rs:497`, `:543`, `:565`, `crates/greencam-io/src/setup_helper.rs:141`, `:279`, `crates/greencam-ui/src/frontend/egui/panels/modals.rs:481` | §8.3 | 14 |
| IO-4 | High | io, ai | `onnxruntime_library_path()` and `python3_path()` return `None` on Windows (`m8-for-macos/results.md` §7); bare-name fallback (`ep.rs:1046`) risks loading Windows 11 24H2+'s older inbox `System32\onnxruntime.dll`; companion `DirectML.dll` needs localized `LoadLibraryExW` preload; Python lookup must skip 0-byte `%LOCALAPPDATA%\Microsoft\WindowsApps\python*.exe` Store aliases | `crates/greencam-io/src/host.rs:574`, `:597`, `crates/greencam-ai/src/ep.rs:1046`, `crates/greencam-io/src/setup_helper.rs:584` | §8.4 | 4, 14, 15 |
| IO-5 | High | io, scripts | Python venv layout, pip upgrade, and re-exec are POSIX-only: `python_tools.rs` reads only `XDG_CACHE_HOME`/`HOME`; `python_tools.rs`, `setup_helper.rs`, `simplify-onnx-model.py`, and `export-paddle-onnx.py` hardcode `bin/python` and `bin/pip` (`pip.exe install --upgrade pip` fails on Windows — must run `python -m pip`); both Python scripts call `os.execve`, which detaches and exits 0 immediately on Windows (`nt`) | `crates/greencam-io/src/python_tools.rs:28`, `:64`, `:94`, `:138`, `crates/greencam-io/src/setup_helper.rs:614`, `scripts/simplify-onnx-model.py:85`, `:125`, `scripts/export-paddle-onnx.py:125`, `:172`, `:395` | §8.4 | 5 |
| IO-6 | Medium | io, ui | Subprocesses spawned from a Windows GUI binary (`powershell.exe`, `python.exe`, `winget.exe`) flash visible console windows unless `CREATE_NO_WINDOW` is set; no OS-blind helper applies Windows creation flags | `crates/greencam-io/src/setup_helper.rs:514`, `crates/greencam-io/src/python_tools.rs:46`, `crates/greencam-ai/src/manager.rs:1723` | §7.2 | 13, 15 |
| IO-7 | High | io | **M9:** Windows virtual camera output (`MFCreateVirtualCamera`, `greencam_media_source.dll` COM `IMFMediaSourceEx`, Frame Server Session 0 lazy-load IPC, `MfVirtualCameraOutput: Output`, `MF_VIRTUAL_CAMERA_SINK_ID`, self-capture filter, spike 9.7-2) is unimplemented | `crates/greencam-io/src/host.rs:239`, `:427`, `docs/design/01-io-portability.md` §5 | §6 | 17, 18, 19, 20, 21 |
| DEV-1 | Medium | scripts, docs | No Windows developer bootstrap script exists (`scripts/bootstrap/Windows.ps1`); a fresh Windows 11 PC may have Smart App Control enabled (`VerifiedAndReputablePolicyState != 0`) and lacks MSVC Build Tools, Windows 11 SDK, VC++ Redistributable (`vcruntime140.dll`), Rust, and Python 3.12 | `scripts/bootstrap/`, root `README.md`, `docs/decisions/2026-12-18-virtual-camera-setup-helper.md` | §8.2 | 2, 10 |
| CORE-1 | Low | core | `CFG_ALLOWLIST` in `cfg_and_abi_gates.rs` must stay exact-count accurate after PL-1 (`manifest.rs` count 1) and W3 (`main.rs` count `1` → `2`) | `crates/greencam-core/tests/cfg_and_abi_gates.rs:51` | §7.3, §9.3 | 2, 13 |
| GPU-1 | Medium | gpu | DX12 and AMD Vulkan behavior on Windows 11 is unverified: `timing_source_and_unattributed_blit_readback`, `wgpu::Limits::default()`, `PresentMode` swapchain cadence, and `device_lost_recovery_quarantine` need a live Windows 11 run | `crates/greencam-gpu/src/ingest/mod.rs:145`, `crates/greencam-gpu/src/compositor/frame_loop.rs:226` | §10.2 | 3 |
| AI-1 | High | ai | Windows ONNX Runtime x64 distribution (`Microsoft.ML.OnnxRuntime.DirectML` + `Microsoft.AI.DirectML` NuGets vs `onnxruntime-win-x64`), `ort 2.0.0-rc.15` (API 29) load compatibility, DirectML session requirements (`enable_mem_pattern(false)`, sequential execution), AMD GPU EP availability, and Python 3.12 `onnx`/`onnxsim` wheels are unverified | `crates/greencam-ai/src/ep.rs:1046`, `docs/design/02-inference-plane.md` §5 | §8.1 | 4 |
| AI-2 | High | ai | `session_attempts` only retries down the EP chain when `first.label == EpName::CoreMl`: on Windows, a `DirectML`, `CUDA`, `TensorRT`, `OpenVINO`, or `WebGPU` session-create failure aborts the model load instead of falling back to the next available EP (`WebGPU` → `XNNPACK` → `CPU`) | `crates/greencam-ai/src/ep.rs:820-872` | §9.1 | 11 |
| AI-3 | Medium | ai | Model Manager `fs::rename` fails with `ERROR_SHARING_VIOLATION` if an active `ort::Session` still maps the target `.onnx` or Defender scans a staged file; local-import `file://` URL embeds verbatim `\\?\C:\...` or `\\?\UNC\...` from `fs::canonicalize` | `crates/greencam-ai/src/manager.rs:1322`, `:1486`, `:1525`, `:1682`, `:1693` | §9.2 | 11 |
| PL-2 | Medium | plugin | Windows hot-uninstall (`remove_dir_all`) and atomic directory swaps (`fs::rename(&dest_dir, backup_dir)`) are vulnerable to transient `PermissionDenied` (`ERROR_SHARING_VIOLATION` / `ERROR_ACCESS_DENIED`) from Defender/Indexer; archive hygiene skips macOS metadata but not Windows `Thumbs.db` / `desktop.ini` | `crates/greencam-plugin/src/manager/mod.rs:497`, `:1124`, `:1133`, `crates/greencam-plugin/src/manager/archive.rs:609`, `:765`, `:801` | §9.4 | 6 |
| UI-1 | High | ui | `write_atomic` in `persistence.rs` calls `fs::rename(&tmp, path)` while `file: fs::File` is still open (unlike `lockfile.rs` and `manager.rs`, which `drop(tmp_file)` first); risks `ERROR_SHARING_VIOLATION` on settings and Look saves on Windows | `crates/greencam-ui/src/app/persistence.rs:719-722` | §9.5 | 7 |
| UI-2 | Medium | ui, io | `greencam.exe` links the default console subsystem: release builds open a stray black terminal behind Studio. Decision W3: pure GUI subsystem on release builds (`windows_subsystem = "windows"`), plus fatal startup `MessageBoxW` + `crash.log` and a Help/Docs link in Studio | `crates/greencam-ui/src/main.rs:1` | §7.3 | 13 |
| UI-3 | Medium | ui | `rfd` 0.15.4 blocking `FileDialog` calls run on background `thread::spawn` workers with no parent window handle: on Windows, unparented Win32 `IFileOpenDialog` can open behind the Studio window and allows duplicate pickers; verify STA COM behavior | `crates/greencam-ui/src/frontend/egui/window.rs:2192-2235` | §10.1 | 16 |
| UI-4 | Low | ui | Win32 multi-monitor mixed-DPI moves (`WM_DPICHANGED` → `ScaleFactorChanged`), window snapping, and minimize-to-`0×0` restore (`reconfigure_for_size((0, 0))`) are unverified on Windows 11 | `crates/greencam-ui/src/frontend/egui/window.rs:1325-1379`, `crates/greencam-ui/src/surface/presenter.rs:285` | §10.1 | 16 |
| CI-1 | Medium | ci, scripts, packaging | `.github/workflows/ci.yml` has no `windows-latest` job, and `.github/workflows/release.yml` has no Windows **WiX v5 `.msi`** installer packaging (64-bit `perMachine`, declarative `HKLM` COM registration, VC++ Redistributable check) | `.github/workflows/ci.yml:20`, `.github/workflows/release.yml:24` | §10.3 | 22, 23 |

## 4. Target layout and dependencies

### 4.1 `greencam-io` and COM media source DLL after M8 + M9

```text
Cargo.toml                # + `exclude = ["crates/greencam-io/windows-vcam"]`
crates/greencam-io/
  Cargo.toml              # + `backend-windows`, `sink-mf-vcam`, optional `hal-interop`
  src/
    lib.rs                # + cfg-gated `mod windows;`, `mod mf_map;`, `mod frame_slot;`, `mod vcam_shm;`,
                          #   `RawCaptureFormat::Rgb32`, `MF_VIRTUAL_CAMERA_SINK_ID`
    host.rs               # + Windows capture, permission, MF virtual-camera sink, installer, runtime lookups
    frame_slot.rs         # promoted from `avfoundation_map.rs::LatestFrameSlot` (shared by macOS + Windows)
    mf_map.rs             # pure Media Foundation mapping tables (GUID, HRESULT, ConsentStore, 100ns, modes)
    vcam_shm.rs           # pure `#[repr(C)]` seqlock ring header + QPC heartbeat + slot math (shared with COM DLL,
                          #   compile-time size/align assertions, unit-tested on every OS)
    negotiate.rs          # unchanged (shared by Linux, macOS, Windows)
    plane_copy.rs         # + signed-stride bottom-up row copy (`Rgb32`, both Lock2D and Lock conventions)
    python_tools.rs       # cross-platform venv (`Scripts\python.exe -m pip` vs `bin/python -m pip`),
                          #   explicit venv-dir injection (`cache_dir(APP_DIRS_ID)\onnxsim-venv` on Windows)
    setup_helper.rs       # + `windows_recipe`, `parse_windows_progress`, OS-blind missing-pkg-mgr hint
    shell.rs              # + `configure_background_command(&mut Command)`, `show_fatal_error(title, msg)`
    linux/                # unchanged
    macos/                # unchanged (imports `LatestFrameSlot` from `crate::frame_slot`)
    windows/
      mod.rs
      capture.rs          # `WinCapture: Capture` (async `IMFSourceReader`, 2 s privacy watchdog)
      permission.rs       # Capability Access Manager ConsentStore + Group Policy registry probe
      mf_output.rs        # M9: `MfVirtualCameraOutput: Output` (`MFCreateVirtualCamera`, lazy IPC attach)
      setup_helper.rs     # DXGI GPU vendor probe, registry build check, PowerShell streaming installer, lookups
      shell.rs            # `CREATE_NO_WINDOW` subprocess helper, `MessageBoxW` fatal error dialog
  windows-vcam/           # M9 isolated `cdylib` crate (under `greencam-io/`, excluded from Linux/macOS builds):
    Cargo.toml            # `crate-type = ["cdylib"]`, output `greencam_media_source.dll`, `[lints.rust] unsafe_code = "deny"`
    src/
      lib.rs              # `DllGetClassObject`, `DllCanUnloadNow`, dev-only `DllRegisterServer`/`DllUnregisterServer`
      activate.rs         # `IMFActivate` + `IClassFactory`
      media_source.rs     # `IMFMediaSourceEx`, `IMFGetService`, `IKsControl`, `IMFSampleAllocatorControl`, event queue
      media_stream.rs     # `IMFMediaStream` (MF-timer-paced `RequestSample`, `MFCreate2DMediaBuffer`, `MFGetSystemTime`)
      ipc.rs              # Session 0 `LOCAL SERVICE` IPC reader/creator (single mechanism locked by Task 17 spike)

packaging/windows/
  GreenCam.wxs            # WiX v5 64-bit `perMachine` MSI (`ProgramFiles64Folder`, fixed `UpgradeCode`, `MajorUpgrade`,
                          # declarative `<Class Context="InprocServer32" ThreadingModel="both">`, VC++ CRT check)
scripts/
  bootstrap/Windows.ps1   # Fresh-PC dev bootstrap (SAC check, MSVC, SDK, VCRedist, Rust, Python 3.12, ORT, onnxsim-venv)
  package-windows-msi.ps1 # WiX v5 MSI builder (greencam.exe + greencam_media_source.dll + plugins + scripts)
```

Pure modules (`mf_map`, `frame_slot`, `vcam_shm`, `negotiate`, `plane_copy`, `windows_recipe`)
carry no `target_os` cfg, so their unit tests run on Linux, macOS, and Windows.

### 4.2 Cargo features (`crates/greencam-io/Cargo.toml` and `windows-vcam/Cargo.toml`)

| Feature / Crate | Pulls (all target-gated) | License / MSRV |
| :--- | :--- | :--- |
| `greencam-io` `backend-windows` | Windows only: `windows = { version = "0.62", optional = true, features = [...] }` | MIT OR Apache-2.0, MSRV ≤ 1.92; **`windows 0.62.2` is already locked in `Cargo.lock`** |
| `greencam-io` `sink-mf-vcam` | `backend-windows` (enables `MfVirtualCameraOutput` + `MFCreateVirtualCamera`) | same |
| `greencam-io` `hal-interop` | optional `greencam-gpu` (off by default; used only by M9 spike 9.7-2) | workspace Apache-2.0 |
| `greencam-io` `desktop-shell` | `winit = "0.30"`; macOS: `objc2-app-kit` | Apache-2.0 / MIT |
| `greencam-io` `desktop` | `backend-linux`, `backend-macos`, `backend-windows`, `sink-mf-vcam`, `desktop-shell`; forwarded unchanged by `greencam-ui` | zero `cfg` in `greencam-ui` |
| `windows-vcam` (`cdylib`) | standalone `windows = "0.62"` (MediaFoundation, Com, Memory, Security, SystemServices, Registry, Variant, KernelStreaming, Properties) | MIT OR Apache-2.0 |

Exact `windows` 0.62 feature set for `greencam-io` (`[target.'cfg(target_os = "windows")'.dependencies]`):
* `Win32_Foundation`, `Win32_System_Com`, `Win32_Media_MediaFoundation`
* `Win32_Media_KernelStreaming`, `Win32_Devices_Properties`, `Win32_System_Variant` (`KSCATEGORY_*`, `DEVPROPKEY`, `PROPVARIANT`)
* `Win32_System_Registry` (ConsentStore + Group Policy probe, COM CLSID registration probe, `CurrentBuildNumber` OS version check without `Wdk` dependency)
* `Win32_System_Memory`, `Win32_Security`, `Win32_Security_Authorization`, `Win32_System_Performance` (`QueryPerformanceCounter` heartbeat), `Win32_System_RemoteDesktop` (`ProcessIdToSessionId`)
* `Win32_System_LibraryLoader` (localized `LoadLibraryExW` companion DLL preload)
* `Win32_Graphics_Dxgi` (DXGI GPU vendor probe)
* `Win32_UI_WindowsAndMessaging` (`MessageBoxW` for fatal startup errors on GUI subsystem builds)

A Linux or macOS build never links `windows`; a Windows build never links `nix`, `turbojpeg`, or
`objc2-*`. No `nokhwa`, no `mozjpeg`, no `nasm`, and no `wgpu` in default `greencam-io` runtime
deps.

### 4.3 Changes outside `greencam-io` (all OS-blind)

| Crate / area | Change | Spec |
| :--- | :--- | :--- |
| `core` | `CFG_ALLOWLIST` update in `cfg_and_abi_gates.rs` for `PL-1` (`manifest.rs` count 1) and `W3` (`main.rs` count `1` → `2`) | §7.3, §9.3 |
| `gpu` | `GPU-1` fix only if live AMD DX12/Vulkan probe finds a defect; M9 spike 9.7-2 `as_hal` / `create_texture_from_hal` helper (behind `hal-interop`, AGENTS.md) | §6.4, §10.2 |
| `ai` | generalize `session_attempts` fallback (`AI-2`); DirectML session options (`enable_mem_pattern(false)` + sequential execution if needed, Task 4); forbid bare-name ORT fallback when host disables it (`IO-4`); file-lock-safe model replacement + `\\?\` / `\\?\UNC\` URI cleanup (`AI-3`); command configurator hook (`IO-6`) | §8.1, §8.4, §9.1, §9.2 |
| `plugin` | guard Unix symlink test in `manifest.rs` (`PL-1`); bounded `PermissionDenied` retry on directory swap/uninstall + skip `Thumbs.db`/`desktop.ini` (`PL-2`) | §9.3, §9.4 |
| `ui` | `drop(file)` before `fs::rename` in `persistence.rs` (`UI-1`); pure GUI release build + fatal `MessageBoxW`/`crash.log` + Help/Docs link (`UI-2`, W3); OS-blind missing-package-manager hint in `modals.rs` (`IO-3`); runtime lookup + companion DLL preload + bare-name disable + command configurator wiring in `pipeline.rs` (`IO-4`, `IO-6`); `rfd`/DPI checks (`UI-3`, `UI-4`) | §7, §8.3, §9.5, §10.1 |
| `scripts` & `packaging` | cross-platform venv (`Scripts\python.exe -m pip`, `LOCALAPPDATA` cache alignment) + `subprocess.run` re-exec (`IO-5`); `Windows.ps1` (`DEV-1`); `package-windows-msi.ps1`, `packaging/windows/GreenCam.wxs` (`CI-1`, W4) | §8.2, §8.4, §10.3 |
| `.github` | add `windows-latest` job to `ci.yml` (docs gate remains on Linux leg); add `build-windows` WiX v5 `.msi` job to `release.yml` (W4) | §10.3 |

## 5. Camera capture — Media Foundation (`WinCapture: Capture`, M8)

### 5.1 Frame path and COM threading

| Concern | Contract |
| :--- | :--- |
| COM & MF lifecycle | Reference-counted `MfRuntimeGuard` calls `MFStartup(MF_VERSION, MFSTARTUP_LITE)` on first use and `MFShutdown()` on last drop (strictly **after** `media_source.Shutdown()` has returned). Capture threads initialize COM as **MTA** (`CoInitializeEx(None, COINIT_MULTITHREADED)`): call `CoUninitialize()` on drop for both `S_OK` **and** `S_FALSE`; skip `CoUninitialize()` **only** on `RPC_E_CHANGED_MODE` (never conflicting with `winit`/`rfd`'s STA on the UI thread) |
| `open(req)` | Enumerate `IMFActivate` sources via `MFEnumDeviceSources` (`MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID`), apply Windows self-capture filter (§6.5), match `device_id` by `MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK` (or first camera offering ≥ 1 supported RGB/YUV/MJPG mode, filtering out Windows Hello IR/depth `L8`/`D16` cameras). Create `IMFMediaSource`, enumerate native media types from `IMFMediaSource::CreatePresentationDescriptor` → `IMFStreamDescriptor::GetMediaTypeHandler` → `GetMediaTypeByIndex` (so mode selection completes **before** reader creation-time attributes are chosen), rank via `negotiate::rank_candidates` (AM-33). Create `IMFSourceReader` with `MF_SOURCE_READER_ASYNC_CALLBACK` + `MF_LOW_LATENCY = TRUE` (enabling `MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING` only if color/format conversion beyond the built-in MJPG decoder MFT is needed; verify MJPG decoder output subtype in Task 12). Set current media type, validate layout + `MF_MT_DEFAULT_STRIDE`, issue first async `ReadSample(MF_SOURCE_READER_FIRST_VIDEO_STREAM, 0, None, None, None, None)` |
| Frame arrival | `IMFSourceReaderCallback` owns an `Arc<SharedState>` (never raw pointers to `WinCapture`, so late callbacks after a `Flush` timeout stay memory-safe). `OnReadSample` (body inside `catch_unwind`) checks `hr_status`, stores the newest `IMFSample` + timestamp in shared `LatestFrameSlot` (`dropped_stale_frames += 1` on overwrite), clears the privacy-watchdog timer, and issues the next async `ReadSample` unless `stopping` is set |
| `poll(dst)` | If `device_lost` is set → `Err(HostError::DeviceLost)`. If no sample has arrived within ~2 s of the first `ReadSample` → re-probe ConsentStore (§5.2) and return `Err(HostError::PermissionDenied)` if denied (watchdog for Windows's silent black/no-frame privacy toggle). Else `try_take()` from `LatestFrameSlot`; empty → `Ok(None)`. Convert via `ConvertToContiguousBuffer`, prefer `IMF2DBuffer2::Lock2DSize` / `IMF2DBuffer::Lock2D` (negative pitch means scanline-0 pointer at top-of-memory bottom row) falling back to `IMFMediaBuffer::Lock` (pointer to buffer start + negative default stride); copy into `dst` via `plane_copy`, unlock, release, return `CapturedMeta { seq, pts_ns, layout, color }`. Never blocks |
| Allocation | None per frame in `poll` or `OnReadSample` (slot pre-allocated at `open`) |
| `pts_ns` | Media Foundation 100-ns ticks (`i64`) → `ticks.max(0) * 100` (`u64` checked); delivery latency uses Rust `Instant` |
| Shutdown | Set `stopping = true`, call `reader.Flush(MF_SOURCE_READER_FIRST_VIDEO_STREAM)`, wait on `OnFlush` condvar (500 ms timeout), clear `LatestFrameSlot`, call `media_source.Shutdown()`, drop COM refs, then drop `MfRuntimeGuard` (`MFShutdown`) and balance `CoUninitialize`. Never hangs on a stalled camera (AM-33) |
| Errors | Every `HRESULT` maps in `mf_map.rs` to `HostError` (§9.5): `E_ACCESSDENIED` → `PermissionDenied(Consent)`, busy/sharing codes (`MF_E_HW_MFT_FAILED_START_STREAMING`, `ERROR_SHARING_VIOLATION`) → `DeviceBusy`, invalidation/disconnect codes (`MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED`) → `DeviceLost`. No raw `HRESULT` or panic crosses the seam |
| Diagnostics | `CaptureDiagnostics` with `decode_mode = "mf-raw"` (native NV12/YUY2/RGB32) or `"mf-mjpeg"` (MF MJPEG Decoder MFT) |

### 5.2 Devices, permission, hot-plug

| Concern | Contract |
| :--- | :--- |
| Enumerate | `MFEnumDeviceSources` (`MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID`), excluding GreenCam's own MF virtual camera (§6.5) and IR/depth-only cameras with no supported RGB/YUV/MJPG mode; `device_id` = `MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK` (stable hardware ID, AM-33); `label` = `MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME` |
| Permission probe | Read-only registry check (never opens a camera): (1) Group Policy `HKLM\SOFTWARE\Policies\Microsoft\Windows\AppPrivacy\LetAppsAccessCamera` (`DWORD == 2` Force Deny → `Denied(Policy)`); (2) device-wide user toggle `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam\Value` (`"Deny"` → `Denied(Consent)`); (3) per-user `HKCU\...\ConsentStore\webcam\Value` and `...\webcam\NonPackaged\Value` (`"Deny"` → `Denied(Consent)`, `"Allow"` → `Granted`, Insider prompt string verified on build 26300 → `Unknown`). Missing/unreadable keys return `Unknown` |
| Insider per-app prompt (`01` #7) | `capture_open_may_prompt()` returns `true` on Windows only when ConsentStore reports the verified Insider per-app prompt value (build 26340.x+); standard Windows 11 returns `false` |
| Silent-denial watchdog | When the Windows "Let desktop apps access your camera" toggle is off, enumeration can succeed and Media Foundation may deliver no/black frames rather than `E_ACCESSDENIED`. If no sample arrives within 2 s of `open`, `poll` re-probes ConsentStore and surfaces `HostError::PermissionDenied(Consent)` |
| Hot-plug | `MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED`, `MF_E_END_OF_SEGMENT`, or `OnEvent(MEError)` sets `device_lost` → next `poll` returns `Err(HostError::DeviceLost)` |
| Remediation | Verbatim from `01` §6: `"Turn on Settings › Privacy & security › Camera › Let desktop apps access your camera."` |

### 5.3 Formats and color (W2)

| MF Subtype GUID | `RawCaptureFormat` | Ingest `FrameFormat` | Range & Matrix |
| :--- | :--- | :--- | :--- |
| `MFVideoFormat_NV12` | `Nv12` | `Nv12` (`unpack_nv12`) | Limited (`16–235` / `16–240`), BT.709 ≥ 720p / BT.601 below |
| `MFVideoFormat_YUY2` | `Yuyv` | `Yuyv` (`unpack_yuyv`) | Limited (`16–235` / `16–240`), BT.709 ≥ 720p / BT.601 below |
| `MFVideoFormat_RGB32` / `ARGB32` | `Rgb32` (new, `01` §4) | `Bgra8Unorm` (`swizzle_rgba` with `FLAG_IS_BGRA`) | Full RGB; `plane_copy` handles both `Lock2D` (scanline-0 pointer + negative pitch) and `Lock` (buffer start + negative stride) |
| `MFVideoFormat_MJPG` | `Mjpg` (wire) → MF MFT decodes to `Nv12` / `Yuyv` (W2; exact subtype pinned in Task 12) | `Nv12` / `Yuyv` | Query `MF_MT_VIDEO_NOMINAL_RANGE` (`MFNominalRange_0_255` → Full, else Limited); `wire_format` stays `Some(RawCaptureFormat::Mjpg)` so AM-25 enforces the 30 Hz MJPG gate (`≤ 22 ms`) and diagnostics reports `MJPG` |

Native NV12/YUY2 modes are ranked ahead of MJPG (unless `req.prefer_mjpg == true`) and bypass
MJPG decoding completely.

## 6. Virtual camera output — Media Foundation (`MfVirtualCameraOutput: Output`, M9)

Normative authority: [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md)
§9.3, §9.5, §9.7 item 2; [`../../design/01-io-portability.md`](../../design/01-io-portability.md)
§5–§6; [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 (M9 row) & §5 (spike 9.7-2).

### 6.1 Process boundary, lazy loading, and COM contract

Windows Camera Frame Server (`svchost.exe -k Camera`, Session 0, `NT AUTHORITY\LOCAL SERVICE`)
loads `greencam_media_source.dll` **lazily** when the first consumer opens the virtual camera and
unloads it after the last consumer disconnects — **not** when `greencam.exe` calls
`IMFVirtualCamera::Start(None)`:

```text
greencam.exe (current user session, unprivileged)
  ├─ Render Thread (Single GPU Submitter)
  │    └─ WGSL `pack_nv12` → 4-slot MAP_READ | COPY_DST readback ring (AM-29)
  └─ Output Thread (`MfVirtualCameraOutput: Output`)
       ├─ `start(layout)`:
       │    1. Check Windows build ≥ 22000 & HKLM CLSID registered (`NeedsSystemInstall` if not)
       │    2. `MFCreateVirtualCamera(MFVirtualCameraType_SoftwareCameraSource,
       │          MFVirtualCameraLifetime_Session, MFVirtualCameraAccess_CurrentUser,
       │          "GreenCam", sourceId = "{<GREENCAM_CLSID>}",
       │          categories = [KSCATEGORY_VIDEO_CAMERA, KSCATEGORY_VIDEO, KSCATEGORY_CAPTURE], ...)`
       │    3. `IMFVirtualCamera::Start(None)` → camera visible in OS; state = `SinkState::Ready`
       └─ `submit(frame)`:
            - Lazy IPC attach: if not yet attached to Frame Server's mapping, retry attach every
              ~250 ms without allocating.
            - If no consumer is attached (`consumer_attached == 0`), skip copying pixel bytes
              (saves ~187 MB/s at 1080p60) and only refresh `producer_heartbeat_qpc`.
            - When attached, write NV12 bytes + `pts_ns` + QPC heartbeat into the seqlock ring
              (0 allocs, never blocks, drops if behind).

Windows Camera Frame Server (`svchost.exe -k Camera`, Session 0, `NT AUTHORITY\LOCAL SERVICE`)
  └─ `greencam_media_source.dll` (`crates/greencam-io/windows-vcam/`, in `C:\Program Files\GreenCam\`)
       ├─ `DllGetClassObject` → `IClassFactory` → `IMFActivate`
       ├─ `IMFMediaSourceEx` (+ `GetSourceAttributes`), `IMFGetService`, `IKsControl`
       │    (returns `HRESULT_FROM_WIN32(ERROR_SET_NOT_FOUND)`), `IMFSampleAllocatorControl`,
       │    `IMFMediaEventQueue` (`MFCreateEventQueue`)
       ├─ Required attributes: `MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES`,
       │    `MF_DEVICESTREAM_STREAM_CATEGORY`, `MF_DEVICESTREAM_STREAM_ID`
       └─ `IMFMediaStream` (advertises producer's active NV12 layout only; no CPU scaler in DLL):
            - `RequestSample` is paced by an MF work-queue timer at negotiated fps (never spins
              unpaced), repeating the last frame when no newer frame arrived.
            - Reads latest stable slot from the seqlock ring → copies into `MFCreate2DMediaBuffer`
              NV12 (honoring `IMF2DBuffer2` pitch) → stamps `IMFSample::SetSampleTime(MFGetSystemTime())`
              (monotonic MF clock; capture `pts_ns` carried in a custom sample attribute for
              glass-to-glass latency measurement).
            - Emits a neutral dark-slate NV12 placeholder frame whenever `producer_heartbeat_qpc`
              is stale (> 250 ms) so crashed/idle producer never freezes consumers.
```

### 6.2 Security, Session 0 IPC spike, and seqlock ring (`vcam_shm.rs`)

| Concern | Contract |
| :--- | :--- |
| Wave D prerequisite spike (Task 17) | Before coding the full COM source or ring, build a minimal stub `greencam_media_source.dll` registered under an ACL-readable folder and open it from Windows Camera app. Log exact process identity, session ID, token user/SID, received `IMFActivate` attributes, and whether Frame Server can open/create the chosen cross-session IPC object. Lock **one** IPC transport from that evidence (YAGNI — no dual shm + pipe fallback) |
| DLL location & ACL | Installed by WiX v5 `.msi` into `C:\Program Files\GreenCam\greencam_media_source.dll` (non-writable by standard users; RX for `NT AUTHORITY\LOCAL SERVICE` and `ALL APPLICATION PACKAGES`). Never loaded from `%USERPROFILE%` |
| COM CLSID registration | Fixed GUID, registered declaratively by WiX v5 `.msi` (`<Class Context="InprocServer32" ThreadingModel="both">`) in 64-bit `HKLM\SOFTWARE\Classes\CLSID\{<GREENCAM_CLSID>}`. `DllRegisterServer`/`DllUnregisterServer` in `windows-vcam` are dev-only |
| Least-privilege DACL | Never use a `NULL` DACL. Frame buffer mapping grants `FILE_MAP_READ` only to `LOCAL SERVICE` (`S-1-5-19`) and `FILE_MAP_READ \| FILE_MAP_WRITE` to the owning user SID + `SYSTEM` (`S-1-5-18`). Consumer-attached signaling uses a tiny separate status/event object verified in Task 17 |
| Tear-free ring (`vcam_shm.rs`) | Plain `#[repr(C)]` layout with compile-time `size_of`/`align_of` assertions: header `{ magic: u32, version: u32, generation: AtomicU32, producer_heartbeat_qpc: AtomicU64, qpc_freq: u64, width: u32, height: u32, stride_bytes: u32, fps: u32, color_flags: u32 }` + 3 fixed-capacity 1080p NV12 slots, **each with its own per-slot `seq: AtomicU64` seqlock** (odd = producer writing, even = stable published frame) + `pts_ns: u64`. Producer picks a slot not currently holding the latest even `seq`, bumps `seq` to odd (`Release`), writes NV12 bytes, bumps `seq` to even (`Release`), and updates `producer_heartbeat_qpc`. Consumer picks the slot with the highest even `seq`, copies under `seq1 == seq2` check (retrying another slot or keeping the previous frame on mismatch) — **zero tearing**, zero consumer write access needed on the frame buffer |
| Mode reconciliation | Advertises the producer's active layout (`Output::start(layout)`) as the single native media type; on preset change, `Output::start(new_layout)` bumps `generation` and recreates/restarts the virtual camera session |
| Privilege boundary | `greencam.exe` always runs unprivileged (`MFVirtualCameraAccess_CurrentUser`, `MFVirtualCameraLifetime_Session`); only the one-time WiX `.msi` install (or dev `regsvr32`) writes `HKLM` (`01` §6, §9.5) |

### 6.3 `MfVirtualCameraOutput: Output` contract

| Method / State | Contract |
| :--- | :--- |
| `kind()` | `SinkKind::VirtualCamera` |
| `state()` | Starts `SinkState::ProducerNotConnected`; transitions to `SinkState::Ready` once `MFCreateVirtualCamera` + `Start(None)` succeed (matching `05` §5: `Ready` = virtual camera live, `ProducerNotConnected` = "Click Start"); maps `E_ACCESSDENIED` → `PermissionDenied(Consent)`, missing CLSID or OS build < 22000 → `NeedsSystemInstall` (verbatim `01` §6 remediation), Frame Server error → `DeviceLost` |
| `start(layout)` | Verifies build ≥ 22000 and 64-bit `HKLM` CLSID registration; calls `MFCreateVirtualCamera` with `sourceId = "{<GREENCAM_CLSID>}"` (`StringFromCLSID` format) and `categories = [KSCATEGORY_VIDEO_CAMERA, KSCATEGORY_VIDEO, KSCATEGORY_CAPTURE]`, then `Start(None)`. Returns immediately without blocking on a consumer |
| `submit(frame)` | Checks lazy IPC attach (retrying at ~250 ms cadence, 0 allocs); updates `producer_heartbeat_qpc`; skips pixel copy when no consumer is attached; otherwise writes WGSL-packed NV12 (`pack_nv12`, 62.5% readback reduction vs RGBA) into the seqlock ring. **0 allocations, never blocks** |
| `Drop` / stop | Zeroes `producer_heartbeat_qpc`, calls `IMFVirtualCamera::Stop()` + `Remove()` + `Shutdown()` so no orphan virtual camera remains |

### 6.4 Spike 9.7-2 — DXGI GPU surface handoff (`hal-interop`)

Owned by M9 (`06-roadmap.md` §5, `01-io-portability.md` §9):
* **Timebox & go/no-go:** 1 engineering day; expected baseline verdict is that cross-session Frame
  Server forces the 2D CPU path (`MFCreate2DMediaBuffer`), which already ships in Tasks 18–20.
  Adopt DXGI only if end-to-end latency improves materially without Frame Server instability.
* **Accurate Windows DXGI path:** `MFCreateDXGISurfaceBuffer` accepts a **D3D11 `ID3D11Texture2D` /
  `IDXGISurface`** (not an `ID3D12Resource`). Because `wgpu` DX12 textures are not created
  shareable, the spike creates an external shareable D3D12 resource, imports it into `wgpu` via
  `Device::create_texture_from_hal` inside **`greencam-gpu`** (per `AGENTS.md` `as_hal` boundary,
  behind feature `hal-interop`), exports a named NT shared handle with an ACL for `LOCAL SERVICE`,
  opens it on a D3D11 device in `windows-vcam` via `ID3D11Device1::OpenSharedResourceByName` with
  fence/keyed-mutex synchronization, and passes it to `MFCreateDXGISurfaceBuffer`.
* **Deliverable:** written conclusion + measured 1080p60 end-to-end capture→camera latency and
  `IMF2DBuffer2` stride appended to design doc §9.7 item 2 (and settles DirectShow fallback
  decision `01` #11).

### 6.5 Host-facade dispatch & self-capture filter on Windows

| Function | Windows 11 (M8 + M9) |
| :--- | :--- |
| `enumerate_capture_devices` | `mock` + Media Foundation cameras, **excluding** GreenCam's own virtual camera (matched by active `IMFVirtualCamera` symbolic link or CLSID/friendly-name marker) and IR/depth-only cameras |
| `open_capture` | `WinCapture` (applies the same self-capture filter as Linux `resolve_open_device`) |
| `probe_capture_permission` | §5.2 Group Policy + ConsentStore mapping |
| `capture_open_may_prompt` | `true` only when ConsentStore reports the verified Insider per-app prompt value |
| `enumerate_output_sinks` | index 0: `"preview"` (`Ready`); index 1: `MF_VIRTUAL_CAMERA_SINK_ID` (`"mf-virtual-camera"`, `SinkKind::VirtualCamera`, `Ready` when build ≥ 22000 & 64-bit `HKLM` CLSID registered, else `NeedsSystemInstall` with verbatim `01` §6 remediation) |
| `create_output_sink` | `"preview"` → `PreviewSink`; `"mf-virtual-camera"` → `MfVirtualCameraOutput` |
| `diagnose_system_deps`, `run_system_deps_setup*` | §8.3 |
| `vcam_setup_helper_available` | `false` (HKLM COM registration is owned by the WiX v5 `.msi` installer, never elevated from the running app) |
| `onnxruntime_library_path`, `python3_path`, `prepare_runtime_library_dir`, `allow_bare_onnxruntime_fallback` | §8.4 |

## 7. Desktop shell, GUI subsystem, and process hygiene (W3)

### 7.1 `greencam-io::shell`

`configure_event_loop` and `install_app_menu` remain no-ops on Windows (Windows native title bar
and `Alt+F4` already deliver `WindowEvent::CloseRequested` to the unsaved-Look modal).

### 7.2 Subprocess console suppression (`IO-6`)

Add `pub fn configure_background_command(cmd: &mut std::process::Command)` in `greencam-io::host`:
* Windows: sets `CommandExt::creation_flags(0x0800_0000)` (`CREATE_NO_WINDOW`) so `powershell.exe`,
  `winget.exe`, and `python.exe` never flash black terminal windows over Studio.
* Unix: no-op.
* `greencam-ai` stays `greencam-io`-free (AM-5): `ModelManager` accepts an injected
  `with_command_configurator(Arc<dyn Fn(&mut Command) + Send + Sync>)` wired from `pipeline.rs`.

### 7.3 Pure GUI release build, fatal error dialog, and Help link (`UI-2`, W3)

* `crates/greencam-ui/src/main.rs` adds `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`
  (updates `main.rs`'s existing `CFG_ALLOWLIST` entry in `cfg_and_abi_gates.rs` from count **`1` → `2`**):
  * Release `greencam.exe` opens **only** the Studio GUI window (no stray black console).
  * Debug `cargo run` keeps console stdout/stderr for developers.
  * **Fatal error & panic visibility:** add `greencam_io::shell::show_fatal_error(title, message)`
    (`MessageBoxW` with `MB_ICONERROR` on Windows; `eprintln!` on Unix) for startup failures
    before the Studio window exists, plus a panic hook writing `%LOCALAPPDATA%\greencam\GreenCam\data\crash.log`
    so release crashes are never silent.
  * Runtime diagnostics logs live inside Studio's Diagnostics → Logs tab.
  * Add a compact **Help / Docs** link in Studio opening `https://github.com/nhtua/greencam#readme`
    via `egui::OpenUrl::new_tab` (OS-blind).
  * *Follow-up (post-M9 polish):* Win32 exe manifest (`longPathAware`, UTF-8 active code page, app
    icon, version resource via `embed-resource`).

## 8. Runtime dependencies on Windows 11

### 8.1 ONNX Runtime build (decision record, filled by plan Task 4)

`ort 2.0.0-rc.15` (`api-29`, `load-dynamic`) requires ONNX Runtime ≥ 1.29 on Windows x64 and the
MSVC 2015–2022 C++ Redistributable (`vcruntime140.dll` / `msvcp140.dll`). On our **AMD GPU**
Windows 11 host, `CUDA`/`TensorRT` and Linux `MIGraphX`/`ROCm` do not apply, so **DirectML** and
**WebGPU** (plus XNNPACK/CPU) are the primary EPs. Candidates tested in Wave 0 Task 4:
1. **`Microsoft.ML.OnnxRuntime.DirectML`** NuGet + its dependency **`Microsoft.AI.DirectML`** NuGet
   (note: `DirectML.dll` is typically shipped by `Microsoft.AI.DirectML`, not inside the ORT NuGet
   itself — Task 4 verifies exact package contents and versions).
2. Microsoft GitHub release **`onnxruntime-win-x64-1.32.0.zip`** (verify WebGPU / XNNPACK / CPU).
3. Microsoft GitHub release **`onnxruntime-win-x64-gpu-1.32.0.zip`** (check load behavior on AMD
   without CUDA DLLs — expected fallback-only).

**DirectML session options check (Task 4 & Task 11):** ONNX Runtime's DirectML EP requires
`enable_mem_pattern(false)` and `ExecutionMode::Sequential` (`with_parallel_execution(false)`).
Task 4 verifies whether `ort 2.0.0-rc.15` sets these automatically when registering DirectML; if
not, Task 11 sets them in `crates/greencam-ai/src/ep.rs` whenever DirectML leads the session.

| Item | Result (filled by Task 4) |
| :--- | :--- |
| Chosen source(s), version, URL(s), SHA-256(s) | Core: **`onnxruntime-win-x64-1.32.0.zip`** (`https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-win-x64-1.32.0.zip`, SHA-256 `aaa1d04fcf86bd31e84b90bc0cbde80e632bd0720dcc5d8ba05c4fe45c09d127`). GPU plugin EP: **`Microsoft.ML.OnnxRuntime.EP.WebGpu` `0.6.0`** (`https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime.ep.webgpu/0.6.0/microsoft.ml.onnxruntime.ep.webgpu.0.6.0.nupkg`, SHA-256 `ec1123d85edff3dd4aa6ed40adcf55df6d69c60319f4430732d930e3db5f83e7`). Rejected: `Microsoft.ML.OnnxRuntime.DirectML` freezes at `1.24.4` (depends on `Microsoft.AI.DirectML 1.15.4`, API 24 < `ort 2.0.0-rc.15`'s required `api-29`). |
| Companion DLLs required (`DirectML.dll` from `Microsoft.AI.DirectML`, etc.) & localized `LoadLibraryExW` test | Core zip ships `onnxruntime.dll` (20.6 MB) + `onnxruntime_providers_shared.dll` (21.8 KB). `EP.WebGpu 0.6.0` `runtimes/win-x64/native/` ships `onnxruntime_providers_webgpu.dll` (14.0 MB), `dxcompiler.dll` (18.0 MB), and `D3D12/{D3D12Core.dll, d3d12SDKLayers.dll}` (preview Agility SDK skipped gracefully when Developer Mode is off; falls back to inbox D3D12). No `DirectML.dll` needed. |
| Loads with `ort 2.0.0-rc.15` (`api-29`) without `System32\onnxruntime.dll` conflict | **Yes.** `ort::init_from(abs_path)` + `env.register_ep_library("WebGpu", webgpu_dll)` succeeded cleanly on ORT `1.32.0` (`api-29`) with `AMD Radeon AI PRO R9700` (`id=30033`, `0x7551`, driver `32.0.32031.5009`). |
| DirectML `enable_mem_pattern(false)` / sequential execution requirement verified | Verified in `ort 2.0.0-rc.15/src/ep/directml.rs`: `DirectML::register` does **not** set `enable_mem_pattern(false)` or sequential execution. Moot for ORT `1.32.0` + `EP.WebGpu 0.6.0` on Windows (DirectML `1.24.4` is incompatible with `api-29`). |
| EPs reported available on AMD GPU (`DirectML`, `WebGPU`, `OpenVINO`, `XNNPACK`, `CPU`) | Built-in `is_available()` on ORT `1.32.0`: `DirectML=false`, `WebGPU=false` (plugin EP, not built-in), `OpenVINO=false`, `XNNPACK=false`, `CPU=true`. After `register_ep_library("WebGpu", ...)`: `env.devices()` reports `CPUExecutionProvider (AMD)` and `WebGpuExecutionProvider (GPU id=30033, Advanced Micro Devices, Inc.)`. |
| Per catalog model (`PP-HumanSegV2-Lite`, `PP-MattingV2`, `BEN3`): download, `simplify-onnx-model.py`, session create, median & p95 | All 3 catalog SHA-256s verified. `simplify-onnx-model.py --ben3-side 512` passed on Windows 11 Python `3.12.10` (`onnxsim-venv` in `%LOCALAPPDATA%\greencam\GreenCam\cache\onnxsim-venv`, `pip 26.3.1`, `onnx 1.24.0`, `onnxsim 0.9.0`, 2215 → 709 nodes). FP32 timings via `ort-probe`: `PP-HumanSegV2-Lite` (192²): WebGPU `build=467.6 ms`, **`3.84 / 6.71 ms`** vs CPU `build=49.3 ms`, `3.61 / 6.63 ms`; `PP-MattingV2-STDC1` (512²): WebGPU `build=226.9 ms`, **`17.14 / 44.03 ms`** vs CPU `build=128.3 ms`, `168.18 / 211.29 ms` (~10× speedup); `BEN3-512` (512²): WebGPU `build=939.1 ms`, **`74.76 / 97.16 ms`** vs CPU `build=684.8 ms`, `3447.42 / 3447.42 ms` (~46× speedup). |

**Install layout (fixed, independent of chosen package):**

| Item | Value |
| :--- | :--- |
| Install dir (`ORT_HOME`) | `<data_local_dir(APP_DIRS_ID)>\runtime\onnxruntime-<ORT_VERSION>` = `%LOCALAPPDATA%\greencam\GreenCam\data\runtime\onnxruntime-<ORT_VERSION>` |
| Library dir | `%ORT_HOME%\lib` holding `onnxruntime.dll` + required companion DLLs (`DirectML.dll`, etc.) |
| Steps (Windows-safe) | Because Windows cannot atomically replace a non-empty or DLL-locked directory and `ORT_HOME` is versioned: if `%ORT_HOME%\lib\onnxruntime.dll` already exists, treat as installed; otherwise download to temp file in `%ORT_HOME%\..` (`$ProgressPreference = 'SilentlyContinue'`) → verify `Get-FileHash -Algorithm SHA256` → extract into `%ORT_HOME%.partial` → `Move-Item` to `%ORT_HOME%` (target absent); mismatch deletes temp file and exits 1 |
| Single source | `pub const ORT_VERSION`, `ORT_URL`, `ORT_SHA256`, `ORT_LIB_NAME = "onnxruntime.dll"` (plus `DML_*` if `Microsoft.AI.DirectML` is fetched separately) in `crates/greencam-io/src/setup_helper.rs::windows_recipe`; unit test asserts `scripts/bootstrap/Windows.ps1` carries the same constants |

### 8.2 Developer bootstrap (`scripts/bootstrap/Windows.ps1`)

PowerShell 5.1+ compatible (`powershell.exe` and `pwsh`), sets `[Console]::OutputEncoding = [System.Text.Encoding]::UTF8` and `$ProgressPreference = 'SilentlyContinue'`, never requires Administrator:

| Step | Check | Action when missing |
| :--- | :--- | :--- |
| Platform & arch | Windows 11 (`Build >= 22000`), `x86_64` | warn if build < 22000 (M9 floor); exit 2 on non-x64 |
| Smart App Control | `HKLM\SYSTEM\CurrentControlSet\Control\CI\Policy\VerifiedAndReputablePolicyState` | if `!= 0` (1 = Enforce, 2 = Evaluation), print warning + instructions that unsigned dev builds, cargo build scripts, and unsigned `greencam_media_source.dll` will be blocked unless SAC is turned off (`0`), exit 2 |
| MSVC Build Tools & Windows 11 SDK | `vswhere.exe -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath` AND `HKLM\SOFTWARE\Microsoft\Windows Kits\Installed Roots` (`KitsRoot10` + `Include\10.0.*`) | print `winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"`, exit 2 |
| VC++ Redistributable | `%SystemRoot%\System32\vcruntime140.dll` & `msvcp140.dll` | print `winget install --id Microsoft.VCRedist.2015+.x64 -e`, exit 2 |
| Rust | `rustup`, `cargo` on `PATH` (or `$env:USERPROFILE\.cargo\bin`) | print `winget install --id Rustlang.Rustup -e` / https://rustup.rs + `rustup toolchain install 1.100.0`, exit 2 |
| Rust target | `rustup target list --installed` | `rustup target add wasm32-unknown-unknown` |
| ONNX Runtime | `$ORT_HOME\lib\onnxruntime.dll` (§8.1) | download, verify SHA-256, extract into `$ORT_HOME\lib` |
| Python 3.12 | real Python 3.12 with `venv` + `ensurepip` (skipping `%LOCALAPPDATA%\Microsoft\WindowsApps` stubs; pinned to 3.12 because 3.13 `onnxsim` Windows wheels are unverified) | `winget install --id Python.Python.3.12 -e --scope user --silent --accept-package-agreements --accept-source-agreements` |
| ONNX tools venv | `%LOCALAPPDATA%\greencam\GreenCam\cache\onnxsim-venv\Scripts\python.exe -c "import onnx, onnxsim"` (D7 aligned) | create venv with `--clear`, run `Scripts\python.exe -m pip install --upgrade pip onnx onnxsim` (never `pip.exe install --upgrade pip`, which fails on Windows) |
| Shell hint | — | print `$env:ORT_DYLIB_PATH = "$ORT_HOME\lib\onnxruntime.dll"` and next test commands |

Not installed: `nasm`, `cmake`, `turbojpeg`, `v4l2loopback`. Updates root `README.md` and
`docs/decisions/2026-12-18-virtual-camera-setup-helper.md` with a Windows 11 section.

### 8.3 Dependencies Installer on Windows 11

**Report fields (`crates/greencam-io/src/setup_helper.rs`):**

| Field | Windows 11 value |
| :--- | :--- |
| `platform` | `HostPlatform::Windows` |
| `os_label` | `"Windows 11 (26300, x86_64)"` (from `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\CurrentBuildNumber` + `ARCH`; build ≥ 22000 → `"Windows 11"`, else `"Windows 10"`) |
| `kernel_release` | `""` (kernel row hidden in `modals.rs`) |
| `gpu_vendor` | DXGI `EnumAdapters1` primary hardware adapter vendor ID (skipping `DXGI_ADAPTER_FLAG_SOFTWARE` / `0x1414`) fed into `select_gpu_vendor` (`AMD` for `0x1002`) |
| `vcam_required` | `false` in the unprivileged Dependencies Installer (HKLM COM registration is performed by the WiX v5 `.msi` installer and surfaced in the I/O bar's `NeedsSystemInstall` banner) |
| `recipe_available` | `true` on `x86_64` |
| `package_manager_ready` | `true` when `winget --version` exits 0 (never `Path::is_file` on WindowsApps reparse points!) |
| `needs_elevation()` | `false` on Windows (`$ORT_HOME`, `winget --scope user`, and user venv need no UAC) |

Generalize `SystemDepsReport::homebrew_missing_for_python()` in `modals.rs:481` to an OS-blind
`missing_package_manager_hint()` (returning `Option<PackageManagerHint>` mapped in `StringTable`)
so `modals.rs` stays OS-blind on both macOS (Homebrew) and Windows (`winget` / python.org).

The PowerShell script sets `[Console]::OutputEncoding = [System.Text.Encoding]::UTF8` and
`$ProgressPreference = 'SilentlyContinue'` so `==> GreenCam:` progress markers parse cleanly and
downloads run at full speed; executed with `CREATE_NO_WINDOW`.

### 8.4 Runtime lookups & cross-platform Python tooling (`IO-4`, `IO-5`)

| Facade / Module | Windows 11 contract |
| :--- | :--- |
| `onnxruntime_library_path()` | `ORT_DYLIB_PATH` if a file → `%ORT_HOME%\lib\onnxruntime.dll` → `<exe_dir>\onnxruntime.dll` → `None` |
| No bare-name fallback on Windows | Windows 11 24H2+ ships an older inbox `System32\onnxruntime.dll`. Add `allow_bare_onnxruntime_fallback() -> bool` (`false` on Windows, `true` on Linux/macOS) wired to `greencam_ai::ep::set_allow_bare_runtime_name(bool)` so `None` surfaces a clean `"ONNX Runtime missing — run Dependencies Installer"` error instead of loading `System32\onnxruntime.dll` |
| `prepare_runtime_library_dir(lib_path: &Path)` | Windows: **never** call process-wide `SetDefaultDllDirectories` (breaks Vulkan ICDs / MF). Instead, preload companion DLLs present in `lib_path.parent()` (e.g., `DirectML.dll`, `onnxruntime_providers_shared.dll`) by absolute path via `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR \| LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)` and retain their `HMODULE` handles for the process lifetime so ORT's subsequent load resolves to the preloaded modules (bypassing `System32\DirectML.dll`). Unix: no-op |
| `python3_path()` | 1. `%LOCALAPPDATA%\greencam\GreenCam\cache\onnxsim-venv\Scripts\python.exe` (D7 aligned, or `$XDG_CACHE_HOME` if set); 2. `py.exe -3.12 -c "import sys; print(sys.executable)"` then `py.exe -3 ...`; 3. `python.exe` / `python3.exe` on `PATH` **excluding** `\Microsoft\WindowsApps\` stubs; 4. `%LOCALAPPDATA%\Programs\Python\Python312\python.exe` (then other `Python3*\python.exe`). Each candidate verified with `python_has_venv` |
| `python_tools.rs` | Accepts platform-resolved venv dir (`cache_dir(APP_DIRS_ID)\onnxsim-venv` on Windows; `${XDG_CACHE_HOME:-$HOME/.cache}/greencam/onnxsim-venv` on Unix); invokes `<venv_python> -m pip install --upgrade pip onnx onnxsim` on **every** OS (eliminates `pip.exe` self-upgrade failure on Windows!) |
| `scripts/simplify-onnx-model.py` & `scripts/export-paddle-onnx.py` | On `os.name == "nt"`: default venv dir is `%LOCALAPPDATA%\greencam\GreenCam\cache\{onnxsim-venv,ben3-export-venv}` (falling back to `Path.home() / ".cache" / ...` if `LOCALAPPDATA` unset); `venv_python` is `Scripts\python.exe`; pip invocations use `[str(venv_python), "-m", "pip", ...]`; `reexec_in_venv` / `reexec_in_ben3_venv` run `raise SystemExit(subprocess.run(child_argv, env=env, check=False).returncode)` instead of `os.execve` |

## 9. Cross-crate adapters

### 9.1 Generalized EP fallback chain & DirectML options (`AI-2`, `AI-1`)

Update `crates/greencam-ai/src/ep.rs`:
* `session_attempts`: for **any** non-CPU leading EP (`TensorRt`, `Cuda`, `DirectMl`, `OpenVino`,
  `WebGpu`, `CoreMl`), emit one attempt per subsequent available EP down to `Xnnpack` / `Cpu`,
  setting `prefer_cpu = true` once the chain reaches CPU (keeping CoreML's `MlProgram` →
  `NeuralNetwork` retry intact). The committed EP label always names the EP that built the session.
* DirectML session builder options: if Task 4 confirms `ort` does not auto-set them, apply
  `with_memory_pattern(false)` and `with_parallel_execution(false)` on DirectML attempts.

### 9.2 Model Manager Windows safety (`AI-3`)

* Ensure any active session using `<models_dir>/<id>.onnx` is dropped before overwriting, and wrap
  `fs::rename` with a bounded short retry (5 × 25 ms) on `ErrorKind::PermissionDenied` for
  transient Defender scanning locks.
* Normalize local-import `file://` URLs via a pure OS-blind helper stripping both `\\?\UNC\` (→
  `\\`) and `\\?\` (→ `""`) prefixes (zero new crate dependencies).

### 9.3 `greencam-plugin` compile fix & seam allowlist (`PL-1`, `CORE-1`)

* Split the directory-as-file check in `crates/greencam-plugin/src/manifest.rs:1954` into its own
  OS-blind unit test, guard the `std::os::unix::fs::symlink` test with `#[cfg(unix)]`, and add its
  exact-count entry (count `1`) to `CFG_ALLOWLIST` in `crates/greencam-core/tests/cfg_and_abi_gates.rs`.

### 9.4 Plugin Manager file-locking & archive hygiene (`PL-2`)

* Wrap `fs::rename` and `fs::remove_dir_all` in `crates/greencam-plugin/src/manager/{mod.rs, archive.rs}`
  with an OS-blind `retry_transient_io` helper (up to 6 retries, 25–100 ms backoff on
  `ErrorKind::PermissionDenied`) to absorb Defender/Indexer locks during `.staging/` swap and
  hot-uninstall.
* Extend `is_os_metadata_entry` (`archive.rs:801`) to also skip case-insensitive `Thumbs.db` and
  `desktop.ini`.

### 9.5 Settings & Look `write_atomic` fix (`UI-1`)

* In `crates/greencam-ui/src/app/persistence.rs:719-722`: explicitly `drop(file);` after
  `file.sync_all()?;` and before `fs::rename(&tmp, path)`.

## 10. UI runtime checks, GPU verification, and CI / WiX v5 MSI packaging

### 10.1 UI runtime checks (`UI-3`, `UI-4`)

| ID | Contract |
| :--- | :--- |
| UI-3 | Verify all three `rfd` file pickers on Windows 11. Fix only if dialogs open behind Studio or allow duplicate pickers (add concurrent-picker guard / parent handle) |
| UI-4 | Verify mixed-DPI monitor moves (`100%` ↔ `150%`), Windows Snap, and minimize (`Resized(0, 0)`) + restore. Fix `ScaleFactorChanged` only if Win32 fails to emit a trailing `Resized` |

### 10.2 GPU verification (`GPU-1`)

Run `cargo test -p greencam-gpu` on the AMD GPU Windows 11 host (default DX12 and explicit
`WGPU_BACKEND=vulkan`): verify `timing_source_and_unattributed_blit_readback`, `composable_layers`,
and `device_lost_recovery_quarantine`; record AMD adapter info, Adrenalin driver version,
`PresentMode`, and `composite_5layers_1080p` / `composite_10layers_1080p` median and p95.

### 10.3 CI and WiX v5 `.msi` packaging (`CI-1`, W4)

Single installer format, zero Microsoft Store dependency:

| Requirement | Specification (`packaging/windows/GreenCam.wxs` + `scripts/package-windows-msi.ps1`) |
| :--- | :--- |
| Tooling | **WiX v5** pinned (`dotnet tool install --global wix --version 5.0.2`; not preinstalled on `windows-latest`) |
| Architecture & Scope | `Package Scope="perMachine"`, `-arch x64`, `StandardDirectory Id="ProgramFiles64Folder"` → installs into `C:\Program Files\GreenCam\` and writes 64-bit `HKLM\SOFTWARE\Classes\CLSID` (never `WOW6432Node`) |
| Upgrades | Fixed `UpgradeCode` GUID + `<MajorUpgrade DowngradeErrorMessage="A newer version of GreenCam is already installed." />`; fixed COM `CLSID` GUID |
| COM registration | Declarative `<Class Id="{<GREENCAM_CLSID>}" Context="InprocServer32" ThreadingModel="both" />` on the `greencam_media_source.dll` `<File>` element (transactional rollback & clean uninstall; `DllRegisterServer` stays dev-only) |
| Frame Server file-in-use | Use Windows Restart Manager (default MSI) + document closing camera consumers before upgrade/uninstall; handle `FrameServer` lock gracefully |
| VC++ Runtime | LaunchCondition checking `HKLM\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64\Installed = 1` with clear download URL for `Microsoft.VCRedist.2015+.x64` (needed by `onnxruntime.dll`); evaluate `+crt-static` for `greencam.exe` / `greencam_media_source.dll` |
| Contents | `greencam.exe`, `greencam_media_source.dll`, `plugins/`, `scripts/*.py`, `LICENSE`, Start Menu shortcut, Settings → Installed Apps entry |

* `.github/workflows/ci.yml`: add `windows-latest` to the test matrix (`fmt`, `clippy`, `test`,
  plus building `crates/greencam-io/windows-vcam`). Keep `python3 scripts/check-docs.py --strict`
  on the Linux leg only (`python3` may be absent on `windows-latest`).
* `.github/workflows/release.yml`: add `build-windows` job (`windows-latest`) installing pinned
  WiX v5, building `GreenCam-<version>-windows-x86_64.msi`, adding it to `SHA256SUMS.txt` and
  VirusTotal badges, and documenting both unsigned **SmartScreen** ("More info → Run anyway") and
  **Smart App Control** limitations in root `README.md`.

## 11. Tests and measurement

| Test | Location | Kind | Spec |
| :--- | :--- | :--- | :--- |
| `mf_map` GUID/subtype, `HRESULT`, ConsentStore + Group Policy, 100ns timestamp, mode ranking | `greencam-io/src/mf_map.rs` | unit, every OS | every §5 row |
| `vcam_shm` `#[repr(C)]` layout, size/align assertions, tear-free seqlock publish/read, QPC stale heartbeat | `greencam-io/src/vcam_shm.rs` | unit, every OS | §6.2 ring invariants |
| `plane_copy` positive & negative bottom-up stride (`Lock2D` + `Lock` conventions for `Rgb32`) | `greencam-io/src/plane_copy.rs` | unit, every OS | padded + bottom-up + short buffer |
| `windows_recipe`, `parse_windows_progress`, lookups, `python -m pip`, `bootstrap_script_matches_windows_ort_constants` | `greencam-io/src/{setup_helper.rs, python_tools.rs}` | unit, every OS | §8.2–§8.4; Linux & macOS tests unchanged |
| `session_attempts` generalized non-CoreML fallback + no-bare-name flag | `greencam-ai/src/ep.rs` | unit, every OS | DirectML/CUDA/WebGPU failure cascades to CPU; `None` does not fall back to `System32` |
| `write_atomic` overwrite; `archive_skips_windows_metadata`; `retry_transient_io`; `cfg_scan_only_greencam_io` | `ui`, `plugin`, `core` | unit, every OS | §9.3–§9.5 |
| `capture_mf_1080p` | `greencam-io/tests/capture_mf_1080p.rs` | `#[ignore]`, Windows | 300 frames, latest-frame-wins, zero `poll` alloc (`countme`), monotonic `pts_ns`, clean close |
| `host_capture_system_gate_p95` | `greencam-io/tests/system_gate_framework_p95.rs` | `#[ignore]`, OS-blind | AM-25 framework gate (raw YUV ≤ 11.5 ms / MJPG 30 Hz ≤ 22.0 ms) |
| `host_capture_total_active_p95` | `greencam-io/tests/system_gate_total_active_p95.rs` | `#[ignore]`, OS-blind | AM-25 full pipeline with live matting on AMD GPU (measures DirectML + wgpu DX12 contention) |
| `preview_demo_windows` | `greencam-ui/tests/preview_demo.rs` | `#[ignore]`, OS-blind body | 600 frames preview delivery latency & interval (median and p95) |
| **`mf_virtual_camera_1080p60`** (M9 / spike 9.7-2) | `greencam-io/tests/mf_virtual_camera_1080p60.rs` | `#[ignore]`, Windows | setup comment: Windows 11 build ≥ 22000, `greencam_media_source.dll` registered via `.msi` or dev `regsvr32`, SAC off, camera consent on; streams 1080p60 NV12, verifies output ≤ 1.0 ms (median & p95), glass-to-glass latency, `IMF2DBuffer2` stride, DXGI vs 2D CPU verdict |
| Per-consumer M9 matrix | manual QA on installed `.msi` | manual | **Gated:** Windows Camera app + Edge/Chrome (MF capture). **Measured best-effort:** OBS (DShow source), Teams, Zoom. Records exact visibility & latency per consumer |
| Full manual QA | installed `.msi` on Windows 11 | manual | M8: live preview, no console window, Help link, privacy denial + watchdog, dirty Alt+F4 quit, pickers, multi-DPI, minimize/restore, Dependencies Installer, Model Manager + `simplify-onnx-model.py`, Plugin Manager install + hot-uninstall, USB webcam unplug → `DeviceLost`. M9: virtual camera Start/Stop, per-consumer matrix, self-capture filter hides GreenCam camera, clean `.msi` uninstall removes `HKLM` CLSID |

`results.md` (Task 24) records all M8 + M9 numbers (median & p95), AMD GPU/Adrenalin version, USB
webcam model & capture class, Windows 11 build, active AI EP, per-consumer matrix, and manual QA
outcomes, and appends the written conclusions for **spike 9.7-2** (and **spike 9.7-4** once Linux,
macOS, and Windows all have recorded M8 runs) to design doc §9.7.

## 12. Checked and compatible (no change)

| Area | Why it is already compatible on Windows 11 |
| :--- | :--- |
| `greencam-core` | pure Rust, zero dependencies, zero OS code |
| `APP_DIRS_ID` (`D7`) | unified in `greencam-core`; `directories 6` maps to `%LOCALAPPDATA%\greencam\GreenCam` and `%APPDATA%\greencam\GreenCam` |
| Shaders and formats | WGSL → HLSL (DX12) / SPIR-V (Vulkan) via `naga`; `UnpackPipelines` already supports `Bgra8Unorm` (`FLAG_IS_BGRA`) for `Rgb32`; `pack_nv12` already exists for M9 NV12 output |
| Surface 0×0 minimize guard | `PreviewPresenter::reconfigure_for_size` (`crates/greencam-ui/src/surface/presenter.rs:285`) skips `size.0 == 0 \|\| size.1 == 0` |
| Remediation strings & ORT label | `crates/greencam-ui/src/app/i18n.rs` already holds all 7 verbatim Windows remediation strings (`05` §5) and `setup_ort_label()` formats `onnxruntime.dll` |
| Output sink UI plumbing | `greencam-ui` (`window.rs:1277`, `pipeline.rs:1109`) already drives any `SinkKind::VirtualCamera` sink returned by `enumerate_output_sinks()` / `create_output_sink()` OS-blindly |
| Archive path security | `archive.rs:830` rejects backslashes, `:` drive/ADS paths, Windows reserved names (`CON`..`LPT9`), and case collisions; `manifest.rs:403` rejects drive prefixes and backslashes |
| Installed resource lookup | `main.rs:189` and `manager.rs:1349` already check `<exe_dir>/plugins` and `<exe_dir>/scripts/...` (matches `C:\Program Files\GreenCam\`) |
| Linux-only UI features | `egui-winit` `wayland`/`x11` and `rfd` `xdg-portal`/`tokio` are ignored on Windows targets |
| Keyboard shortcuts & URLs | Windows `Ctrl` shortcuts in `egui`, `Alt+F4` → `CloseRequested`, `egui-winit` `links` opens URLs via `ShellExecuteW` |
| Network & Wasm | `ureq` + `rustls` and `wasmi` are pure Rust |
| MIGraphX env/precompile | no-op when MIGraphX EP is absent |
