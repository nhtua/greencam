---
type: spec
summary: M8 on macOS — findings register, architecture rules, AVFoundation capture, desktop shell, runtime dependencies (ONNX Runtime, bootstrap, Dependencies Installer, Python), cross-crate adapters, UI fixes, and the test and measurement plan
status: approved
date: 2026-12-27
---

# M8 Specification — macOS Preview & Seam Honesty

**Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 (M8 row) ·
**Seam contract:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md)
§9 · **IO slice:** [`../../design/01-io-portability.md`](../../design/01-io-portability.md) ·
**Index and decisions:** [`README.md`](README.md) · **Tasks:** [`plan.md`](plan.md).

Windows is out of scope (README D2, "Windows handoff").

## 1. Method and baseline

Two passes, both on `aarch64-apple-darwin`, rustc 1.99.0, commit `0f1e143`:

1. **Build and test probe:** `cargo check --workspace --all-targets` fails in `greencam-io` (IO-1).
   With IO-1 patched in a scratch copy, `cargo test --workspace` passes every test binary except one
   `greencam-gpu` library test on Metal (GPU-1): 112 of 113 `greencam-gpu` library tests pass, and
   every `greencam-core`, `greencam-ai`, `greencam-plugin`, and `greencam-ui` test passes.
2. **Source review** of all six crates for OS-sensitive behavior: paths and app folders, library
   names, process spawning, file-system semantics, execution providers, archives, GPU features and
   surfaces, event loop and threading, input, dialogs, window state. `rfd` 0.15.4 and `winit`
   0.30.13 sources were read where behavior depended on them.

## 2. Architecture rules

### 2.1 Seam (unchanged)

* `#[cfg(target_os)]`, platform frameworks, and OS-specific `unsafe` live only in `greencam-io`
  (design doc §9.1, §9.6). Every `unsafe` block carries `// SAFETY:`; `catch_unwind` wraps every
  `extern "C"`, Objective-C delegate, and callback entry.
* Other crates stay OS-blind: they receive paths, values, or facade calls; they gain no `cfg` and no
  platform dependency. `greencam-ui` keeps its single `desktop` feature.
* `greencam-io` runtime dependencies stay `wgpu`-free.

### 2.2 How OS-specific code is selected

| Pattern | Use when | Examples |
| :--- | :--- | :--- |
| **Trait object** | several implementations coexist in one build and one is chosen at runtime | `Capture` (mock vs real camera), `Output` (preview vs virtual camera) |
| **Conditional facade** (`host.rs` style) | exactly one implementation per target; OS-blind public functions whose bodies dispatch with `#[cfg(target_os)]` to a platform module, with a no-op or `Unsupported` arm elsewhere | host enumeration, permission probe, Dependencies Installer, Python and ONNX Runtime lookup, desktop shell (§6) |

### 2.3 OS-facing areas of `greencam-io` (decision D6)

`greencam-io` owns two OS-facing areas: **host I/O** (capture, output, permissions, installer,
runtime-library lookup) and the **desktop shell** (window-shell hooks `winit` does not abstract,
§6). New OS-specific UI behavior becomes another shell facade function, never `cfg` in `greencam-ui`.

## 3. Findings register

IDs are by area. "Was" maps earlier draft IDs.

| ID | Was | Sev. | Crate | Finding | Evidence | Spec | Task |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| IO-1 | F1 | High | io | Workspace does not compile on macOS: `on_event` is not `mut` in the non-Linux branch of `run_system_deps_setup_streaming` | `crates/greencam-io/src/host.rs:477` | — | 2 |
| IO-2 | F2 | Medium | io | Non-Linux dead code (`is_self_capture_node`, `resolve_open_device`, `capture_device_infos`, `V4L2LOOPBACK_DRIVER`) and one `unused_mut` fail `clippy -D warnings` | `crates/greencam-io/src/host.rs:40`, `:101`, `:118`, `:131`, `:148` | — | 2 |
| IO-3 | F5 | High | io | macOS capture is unimplemented: open returns `NeedsSystemInstall`, permission `Unknown`, enumeration lists only the mock | `crates/greencam-io/src/host.rs:362` | §5 | 8, 13 |
| IO-4 | F7 | High | io, ui | Dependencies Installer is Linux-only: all-`false` report and `Unsupported` on macOS; the modal decides support by matching `DistroFamily` in `greencam-ui` and always shows kernel and `v4l2loopback` rows | `crates/greencam-io/src/host.rs:443`, `crates/greencam-ui/src/frontend/egui/panels/modals.rs:440` | §7.3 | 15 |
| IO-5 | F8, C4, U5 | High | io, ai, ui | ONNX Runtime not found on Apple Silicon: without `ORT_DYLIB_PATH`, `dlopen("libonnxruntime.dylib")` does not search `/opt/homebrew/lib`; the installer probe checks only Linux `.so` folders; a UI label says `libonnxruntime.so` | `crates/greencam-ai/src/ep.rs:852`, `crates/greencam-io/src/linux/setup_helper.rs:16`, `crates/greencam-ui/src/app/i18n.rs:398` | §7.4 | 15 |
| DEV-1 | F6 | Medium | scripts | `scripts/bootstrap/MacOS.sh` is a placeholder that exits 2; its `nasm` TODO is obsolete (no `nokhwa`; `turbojpeg` is Linux-only) | `scripts/bootstrap/MacOS.sh:15` | §7.2 | 11 |
| CORE-1 | F4 | Low | core | `cfg_scan_only_greencam_io` matches only `cfg(target_os`; four test-only `cfg(unix)` sites exist outside `greencam-io` (`greencam-ui/src/main.rs`, `greencam-plugin/src/manager/lockfile.rs`, `greencam-plugin/tests/plugin_manager_install_reject_zipslip.rs`, `greencam-ai/tests/model_manager_download_verify.rs`) | `crates/greencam-core/tests/cfg_and_abi_gates.rs:24` | §10 | 7 (if H1) |
| GPU-1 | F3, G1 | Medium | gpu | `timing_source_and_unattributed_blit_readback` fails on Metal: no GPU timing after 10 frames. Root cause (Task 3): timestamp queries were resolved in the same command buffer as the timestamped passes, and Metal writes the end sample only when the pass finishes, so resolves read stale ticks and most frames attributed 0 ns. Production defect: Diagnostics GPU stage times were wrong on macOS | `crates/greencam-gpu/src/recovery.rs:1560`, `crates/greencam-gpu/src/compositor/frame_loop.rs:430` | — | 3 |
| AI-1 | C1 | High | ai, plugin, ui | Three app-folder identities: `("", "", "GreenCam")` (models, plugins), `("com", "greencam", "GreenCam")` (caches, benches), `("io", "greencam", "greencam")` (settings). Linux maps all to `greencam`; macOS makes three folders, so benches look for models where the Model Manager never writes | `crates/greencam-ai/src/manager.rs:280`, `crates/greencam-ai/src/ep.rs:70`, `crates/greencam-ai/benches/inference_matting.rs:27`, `crates/greencam-plugin/src/manager/lockfile.rs:189`, `crates/greencam-ui/src/app/persistence.rs:420` | §8.1 | 5 |
| AI-2 | C2 | High | ai | Model Manager runs `Command::new("python3")`. A Finder-launched app has `PATH=/usr/bin:/bin:/usr/sbin:/sbin`, so this is `/usr/bin/python3`: a system install dialog without the command-line tools, Apple's older Python with them | `crates/greencam-ai/src/manager.rs:1695`, `:1731` | §7.4 | 16 |
| AI-3 | C3 | Medium | ai, ui | Resource lookup ignores app bundles: `locate_script` tries the working directory and `<exe>/../..`; `resolve_default_plugins_dir` tries `<exe>/plugins` and `<exe>/../../plugins`. In `GreenCam.app/Contents/MacOS/` these miss `Contents/Resources/`, and a Finder launch has working directory `/` | `crates/greencam-ai/src/manager.rs:1307`, `crates/greencam-ui/src/main.rs:169` | §8.2 | 16 |
| AI-4 | C5 | Medium | ai | CoreML EP has no model cache (`with_model_cache_dir` unset), so the MLProgram recompiles on every session create. Whether a given ONNX Runtime build includes CoreML and XNNPACK is unverified | `crates/greencam-ai/src/ep.rs:831` | §7.1, §8.3 | 4, 12 |
| AI-5 | C6 | Medium | ai | Model conversion tooling (`export-paddle-onnx.py` Paddle stack, `simplify-onnx-model.py` `onnxsim` wheels) unverified on macOS arm64 | `scripts/export-paddle-onnx.py`, `scripts/simplify-onnx-model.py` | §7.1 | 4 |
| AI-6 | — | High | ai | `cpu_only` is not CPU on macOS: `ort` rc.15 sets the `MaxEfficiency` auto-device policy, so ORT inserts CoreML when no other EP registers; the reported EP is wrong | `crates/greencam-ai/src/ep.rs:942` | §7.1 | 12 |
| AI-7 | — | High | ai | A CoreML session-create failure ends the model load; both Paddle catalog models fail the CoreML MLProgram parse (`AveragePool` `pad`) and never reach CPU | `crates/greencam-ai/src/ep.rs:942` | §7.1 | 12 |
| AI-8 | — | Low | ai | No macOS ONNX Runtime build has XNNPACK. Checked in Task 12: without XNNPACK, CPU sessions already use `available_parallelism` threads; no change. Measured humanseg CPU p95 tail at 16 threads (8.9–25.8 ms) vs 12 (2.6–3.1 ms); a thread-count override is a follow-up | `crates/greencam-ai/src/ep.rs:614` | §7.1 | 12 |
| PL-1 | C7 | Low | plugin | Finder-made zips: `__MACOSX/`, `._*`, `.DS_Store` are installed with the package and count against the asset budget (manifest detection itself is exact and unaffected) | `crates/greencam-plugin/src/manager/archive.rs:537` | §8.4 | 6 |
| UI-1 | U2 | High | ui | Cmd+Q skips the unsaved-Look modal: `winit` 0.30.13's default menu binds Quit to `terminate:`, which ends the process without `CloseRequested` | `crates/greencam-ui/src/frontend/egui/window.rs:1264` | §6 | 14 |
| UI-2 | U3 | Medium | ui | Window size saved in physical pixels; a Retina-saved window opens twice too large on a scale-1 display, and the reverse | `crates/greencam-ui/src/frontend/egui/window.rs:1046` | §9 | 17 |
| UI-3 | U1 | Low | ui | File pickers call blocking `rfd::FileDialog::pick_file` from worker threads. `rfd` 0.15.4 dispatches to the main thread while the app runs, so this is expected to work; the UI does not repaint while a picker is open | `crates/greencam-ui/src/frontend/egui/window.rs:2143`, `:2153`, `:2169` | §9 | 17 (verify) |
| UI-4 | U4 | Low | ui | `ScaleFactorChanged` does not reconfigure the surface; display moves rely on `winit` sending `Resized` | `crates/greencam-ui/src/frontend/egui/window.rs:1325` | §9 | 17 (verify) |
| UI-5 | U6 | Low | scripts | No app bundle exists: TCC attributes `cargo run` to the terminal, and `Info.plist` keys (`NSCameraUsageDescription`, `NSHighResolutionCapable`, `NSSupportsAutomaticGraphicsSwitching`) have no home | — | §8.2 | 9 |

## 4. Target layout and dependencies

### 4.1 `greencam-io` after M8

```text
crates/greencam-io/src/
  lib.rs            # + `pub mod shell;`, `mod python_tools;`, cfg-gated `mod macos;`, RawCaptureFormat additions
  host.rs           # + macOS dispatch arms (capture, permission, installer, runtime lookups)
  shell.rs          # desktop-shell facade (§6), feature `desktop-shell`
  negotiate.rs      # moved from linux/negotiate.rs (already OS-free)
  plane_copy.rs     # pure stride-aware NV12 plane copy
  python_tools.rs   # moved from linux/setup_helper.rs: onnxsim venv dir, import probes, venv bootstrap
  setup_helper.rs   # OS-aware report fields, macOS recipe builder, parse_brew_progress
  linux/            # unchanged except imports
  macos/{mod.rs, capture.rs, permission.rs, setup_helper.rs, shell.rs}
```

Pure helpers (`negotiate`, `plane_copy`, mapping tables, recipe builders, `app_menu_spec`) carry no
`target_os` cfg, so their unit tests run on every OS.

### 4.2 Cargo features (`crates/greencam-io/Cargo.toml`)

| Feature | Pulls (all target-gated) |
| :--- | :--- |
| `backend-macos` | macOS: `objc2`, `objc2-foundation`, `objc2-av-foundation`, `objc2-core-media`, `objc2-core-video`, `dispatch2`, `block2` |
| `desktop-shell` | `winit = "0.30"` (the version `egui-winit` locks); macOS: `objc2-app-kit` |
| `desktop` | `backend-linux`, `backend-macos`, `desktop-shell`; forwarded by `greencam-ui`'s `desktop` feature |

A Linux build never links `objc2-*`; a macOS build never links `nix` or `turbojpeg`. Versions are
pinned after an MSRV 1.92 and license check; expected licenses MIT, or Zlib / Apache-2.0 / MIT. No
GPL/AGPL.

### 4.3 Changes outside `greencam-io` (all OS-blind)

| Crate | Change | Spec |
| :--- | :--- | :--- |
| core | `pub const APP_DIRS_ID: (&str, &str, &str) = ("com", "greencam", "GreenCam")` (D7) | §8.1 |
| ai | `APP_DIRS_ID` call sites; `ModelManager::with_python_resolver`; bundle candidate in `locate_script`; `ep::set_runtime_library_hint`; CoreML cache dir | §7.4, §8 |
| plugin | `APP_DIRS_ID` call sites; archive metadata skip | §8.1, §8.4 |
| gpu | GPU-1 fix, if production code is at fault | plan Task 3 |
| ui | `APP_DIRS_ID` call site; shell facade calls; OS-blind Dependencies modal; runtime-lookup wiring; bundle candidate for plugins; logical window size | §6, §7, §8, §9 |

## 5. Camera capture — AVFoundation (`MacCapture: Capture`)

### 5.1 Frame path

| Concern | Contract |
| :--- | :--- |
| `open(req)` | enumerate native modes → `Vec<CaptureModeCandidate>` → `negotiate::rank_candidates` (AM-33 ranking, same as Linux) → configure → start → return `FrameLayout` |
| Frame arrival | delegate stores the **newest** retained `CVPixelBuffer` in a one-slot mailbox, releasing the one it replaces and counting it in `dropped_stale_frames` |
| `poll(dst)` | `try_lock` the slot; empty → `Ok(None)`; else lock base address read-only, copy both planes into `dst` honoring `bytesPerRowOfPlane` (`plane_copy`), unlock, release, return `CapturedMeta { seq, pts_ns, layout, color }`; never blocks |
| Allocation | none per frame in `poll` or the delegate (slot pre-allocated at `open`) |
| `pts_ns` | `CMSampleBufferGetPresentationTimeStamp` in ns on the host-time clock; delivery measurements use `poll` time on a Rust `Instant`, so no cross-clock comparison |
| Shutdown | `stopRunning`, then wait for the delegate queue to drain; never waits on a frame (AM-33) |
| Errors | every OS error maps to a `HostError` name (§9.5); no `NSError` or panic crosses the seam |
| Diagnostics | `CaptureDiagnostics` with `decode_mode = "avfoundation"` |

### 5.2 Devices, permission, hot-plug

| Concern | Contract |
| :--- | :--- |
| Enumerate | `AVCaptureDeviceDiscoverySession`, video, device types built-in wide-angle, external, continuity; `device_id = uniqueID` (never an index), `label = localizedName` |
| Modes | each `AVCaptureDeviceFormat` × `videoSupportedFrameRateRanges` → candidates (`interval_to_fps_range` / `clamp_fps_to_range` reused) |
| Configure | `lockForConfiguration` → `activeFormat`, min = max frame duration = 1/fps; `AVCaptureVideoDataOutput` with `alwaysDiscardsLateVideoFrames = YES` and pixel format `420v` or `420f` (§5.3) |
| Delegate | `define_class!` type for `captureOutput:didOutputSampleBuffer:fromConnection:` on a private serial queue; body in `catch_unwind` |
| Permission | `authorizationStatusForMediaType(Video)`: `NotDetermined` → `Unknown`, `Authorized` → `Granted`, `Denied` → `Denied(Tcc)`, `Restricted` → `Denied(Policy)`; `requestAccess` only inside `open` (§9.2) |
| Hot-plug | `AVCaptureDeviceWasDisconnectedNotification` / `AVCaptureSessionRuntimeErrorNotification` → next `poll` returns `DeviceLost` |
| Remediation | macOS `PermissionDenied` text from `01` §6, verbatim |

### 5.3 Formats and color

| Native subtype | `RawCaptureFormat` | Ingest encoding | Range |
| :--- | :--- | :--- | :--- |
| `420v` | `Fmt420v` (new, `01` §4 name) | `Nv12` (`unpack_nv12`) | `Limited` |
| `420f` | `Fmt420y` (new, `01` §4 name) | `Nv12` | `Full` |
| other (`yuvs`, `2vuy`, `dmb1` MJPG) | requested as `420v`; AVFoundation converts | `Nv12` | `Limited` |

`Fmt24` is not implemented (AVFoundation always offers `420v`/`420f`). Matrix: BT.709 for ≥ 720p,
BT.601 below. **H2:** MJPG cameras are decoded by AVFoundation before the delegate; that cost is
outside our histogram and the macOS capture class is "raw NV12 at ingest".

### 5.4 Host-facade dispatch on macOS

| Function | macOS |
| :--- | :--- |
| `enumerate_capture_devices` | mock + AVFoundation devices |
| `open_capture` | `MacCapture` |
| `probe_capture_permission` | §5.2 mapping |
| `enumerate_output_sinks` | `preview` only (CMIO sink is M10) |
| `diagnose_system_deps`, `run_system_deps_setup*`, `vcam_setup_helper_available` | §7.3 |
| `onnxruntime_library_path`, `python3_path` | §7.4 |

Self-capture filtering is a no-op on macOS until M10 adds an own virtual camera (`// M10:` note).

## 6. Desktop shell (decision D6)

### 6.1 Placement

| Option | Verdict |
| :--- | :--- |
| `cfg` module inside `greencam-ui` | rejected: breaks the one-seam rule and lets platform frameworks into the UI crate |
| new crate `greencam-shell` | rejected for now: a second OS-facing crate to keep consistent, for a few functions |
| **`greencam-io::shell`, feature `desktop-shell`** | **chosen**: one OS seam, unchanged `cfg` scan, per-OS deps in one manifest, `unsafe` where AGENTS.md already allows it |

It uses the conditional-facade pattern (§2.2): one implementation per target, and `winit` builders
are generic over the user-event type, which would make a trait object awkward for no runtime choice.

### 6.2 Interface (`crates/greencam-io/src/shell.rs`)

```rust
// Only cross-platform winit types in signatures; never AppKit/Win32 types, never egui/wgpu/UI state.

/// Before `build()`. macOS: disable winit's default menu (its Quit calls `terminate:`). Else no-op.
pub fn configure_event_loop<T: 'static>(builder: &mut winit::event_loop::EventLoopBuilder<T>);

/// After the main window exists (in `resumed`). macOS: install the GreenCam app menu. Else no-op.
/// Never panics across the seam (`catch_unwind`).
pub fn install_app_menu(app_name: &str);

/// Pure description of the app menu; unit-tested on every OS.
pub fn app_menu_spec(app_name: &str) -> &'static [MenuItemSpec];
pub struct MenuItemSpec { pub title: MenuTitle, pub action: MenuAction, pub key: Option<char> }
pub enum MenuAction { About, Hide, HideOthers, ShowAll, Separator, CloseMainWindow }
```

`crates/greencam-io/src/macos/shell.rs` turns the spec into `NSMenu`/`NSMenuItem` with
`objc2-app-kit`. `greencam-ui` calls `configure_event_loop` in `EguiAppRunner::run` and
`install_app_menu("GreenCam")` in `resumed`; no `cfg`.

### 6.3 macOS behavior

The menu keeps About, Hide, Hide Others, Show All, and binds **Quit GreenCam (Cmd+Q)** to
`performClose:` on the key window. `winit` turns that into `WindowEvent::CloseRequested`, so Cmd+Q
enters the existing unsaved-Look modal; GreenCam has one main window, so closing it is quitting.

Accepted residual: Dock-menu Quit and system logout still call `terminate:` and skip the modal — the
same class of exit as `SIGTERM` on Linux. Intercepting them needs `applicationShouldTerminate:` on
`winit`'s own app delegate, which `winit` does not expose.

## 7. Runtime dependencies on macOS

### 7.1 ONNX Runtime build (decision record, filled by plan Task 4)

`ort 2.0.0-rc.15` loads the runtime dynamically (`load-dynamic`). The macOS source of
`libonnxruntime.dylib` must load with that crate and should include the CoreML and XNNPACK EPs.
Candidates: Homebrew `onnxruntime` (1.32.0 on 2026-12-26), or Microsoft's
`onnxruntime-osx-arm64` release archive.

| Item | Result |
| :--- | :--- |
| Chosen source and version | Microsoft `onnxruntime-osx-arm64-1.32.0.tgz` (GitHub release `v1.32.0`, SHA-256 `8ddca23f…c043`), `lib/libonnxruntime.dylib`: links only system frameworks, ad-hoc signed. Homebrew `onnxruntime` 1.32.0 is the fallback: it links Homebrew `abseil`, `protobuf`, `re2`, `onnx`, and failed `dlopen` until `brew upgrade re2` (the install left `re2` 20240702 linked to a removed `abseil` 2407) |
| Loads with `ort 2.0.0-rc.15` | Both load (`init_environment` OK; API 29 needs ORT 1.29 or later). Without `ORT_DYLIB_PATH` the bare name `libonnxruntime.dylib` does not resolve: the path must be set |
| EPs reported available (CoreML, XNNPACK, CPU) | Microsoft: CoreML, WebGPU, CPU. Homebrew: CoreML, CPU. XNNPACK in neither |
| Per catalog model: download / simplify / export works on macOS arm64 | `matting.pp_humansegv2_lite.v1`: download OK; CoreML MLProgram session fails (`Unable to parse ML Program: in operation AveragePool.1: Required param 'pad' is missing`); `cpu_only` loads, 6.4 ms median, 9.6 ms p95 (n=30). `matting.pp_mattingv2.v1`: download OK; CoreML fails (`p2o.AveragePool.22: Required param 'pad' is missing`); `cpu_only` also fails (`Espresso exception: "Invalid argument": generic_pool_kernel: Zero dimension in output shape (1, 1, 256, 0, 0)`). `matting.ben3.v1`: download and `simplify-onnx-model.py --ben3-side 512` OK (11 s, venv on Homebrew Python 3.15, `onnx` 1.24.0, `onnxsim` 0.9.0 wheels); CoreML loads in 62 s, 392 ms median, 670 ms p95. `export-paddle-onnx.py` is not on the catalog path; `paddlepaddle` has no Python 3.15 wheel (3.3.1 resolves on 3.13) |

`ort` rc.15 sets ORT's `MaxEfficiency` auto-device policy on every session; on macOS it adds the
CoreML EP whenever no other EP registers, so `cpu_only` runs CoreML (NeuralNetwork format), not CPU.

**Install decision (lead, from this record).** macOS uses the Microsoft archive, never Homebrew, as
the default ONNX Runtime:

| Item | Value |
| :--- | :--- |
| URL | `https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-osx-arm64-1.32.0.tgz` |
| SHA-256 | `8ddca23f532b9d4fbb279ba9b08dab6c0ac94fdc9aec2eb44a1db7049216c043` |
| Install dir (`ORT_HOME`) | `<data_dir(APP_DIRS_ID)>/runtime/onnxruntime-1.32.0` = `~/Library/Application Support/com.greencam.GreenCam/runtime/onnxruntime-1.32.0` |
| Library | `$ORT_HOME/lib/libonnxruntime.dylib` |
| Steps | `curl -fL` to a temp file in the same parent → `shasum -a 256` must match → `tar -xzf --strip-components 1` (the archive's top folder is `onnxruntime-osx-arm64-1.32.0/`) into `<ORT_HOME>.partial` → `mv` to `ORT_HOME` (atomic); any mismatch deletes the temp file and fails |
| Single source | the four values are `pub const`s in `crates/greencam-io/src/macos/setup_helper.rs`; a unit test asserts `scripts/bootstrap/MacOS.sh` carries the same URL, SHA-256, and version |

No root, no Homebrew, no network access from `greencam-ai`. Homebrew `onnxruntime` is only a lookup
fallback (§7.4).

**EP correctness on macOS (plan Task 12).** From the per-model row above:

| ID | Rule |
| :--- | :--- |
| AI-6 | `cpu_only` sessions set `ort` auto-device policy `PreferCPU`, so `cpu_only` really runs on the CPU EP and the reported EP is true (today `MaxEfficiency` silently inserts CoreML) |
| AI-7 | A CoreML session-create failure is not fatal: retry once with the CoreML NeuralNetwork model format, then continue down the EP chain to CPU; the committed EP label names the EP that actually built the session |
| AI-8 | With no XNNPACK EP, the CPU EP uses `available_parallelism` threads (already true; verified in Task 12) |

The bootstrap script (§7.2), the installer recipe (§7.3), the lookups (§7.4), and the CoreML work
(§8.3) use this record.

### 7.2 Developer bootstrap (`scripts/bootstrap/MacOS.sh`)

Same shape as `scripts/bootstrap/ArchLinux.sh`: install, then verify, every dependency needed to
build, test, and QA on macOS. Never runs as root and never uses `sudo` (Homebrew refuses root).

| Step | Check | Action when missing |
| :--- | :--- | :--- |
| Platform | `uname -s` is `Darwin` | exit 2, point to the other bootstrap scripts |
| Command-line tools | `xcode-select -p` | run `xcode-select --install`, ask to rerun, exit 2 |
| Homebrew | `brew` on `PATH`, else `/opt/homebrew/bin/brew` or `/usr/local/bin/brew` | print the brew.sh install command, exit 2 (never pipes a remote installer into a shell) |
| Rust | `rustup`, `cargo` on `PATH` | print the rustup.rs install command, exit 2 |
| Rust target | `rustup target list --installed` | `rustup target add wasm32-unknown-unknown` |
| ONNX Runtime | `$ORT_HOME/lib/libonnxruntime.dylib` (§7.1) | download, verify SHA-256, extract per §7.1 steps |
| Python | Homebrew `python3` | `brew install python` |
| ONNX tools venv | `import onnx, onnxsim` in `${XDG_CACHE_HOME:-$HOME/.cache}/greencam/onnxsim-venv` | create the venv, `pip install onnx onnxsim` (same path as the app and the scripts) |
| Shell hint | — | print `export ORT_DYLIB_PATH="$ORT_HOME/lib/libonnxruntime.dylib"` for terminals that run tests |

Verify section prints `MISSING: <item>` and exits 1, else prints next steps (`cargo test --workspace`,
`scripts/macos-dev-app.sh`, the plan Task 18 commands). Not installed: `nasm`, `v4l2loopback`,
PipeWire, CMIO tooling (M10). The root `README.md` bootstrap list and
`docs/decisions/2026-12-18-virtual-camera-setup-helper.md` gain a macOS entry.

### 7.3 Dependencies Installer

The modal and its API stay; the report becomes OS-aware so `greencam-ui` stops reasoning about Linux
distributions.

**Report fields** (`crates/greencam-io/src/setup_helper.rs`):

| Field | Meaning |
| :--- | :--- |
| `platform: HostPlatform` | from `current_platform()` |
| `os_label: String` | `"Arch / Manjaro (manjaro)"` on Linux; `"macOS 15.2 (arm64)"` from `sw_vers -productVersion` and `uname -m` |
| `vcam_required: bool` | `true` on Linux, `false` on macOS until M10; when `false`, `all_ready()` and `needs_elevation()` ignore `v4l2loopback_ready` |
| `recipe_available: bool` | an automated recipe exists here (Arch/Manjaro; always on macOS, because the ONNX Runtime step needs only `curl`, `shasum`, `tar`); replaces the `DistroFamily` match in `greencam-ui` |
| `package_manager_ready: bool` | Homebrew on macOS; `pkexec` or `sudo` on Linux |
| `distro`, `distro_id`, `kernel_release` | unchanged on Linux; `Unknown`, empty, Darwin release on macOS |

`needs_elevation()` is `false` on macOS: everything runs as the user, so the modal shows its
"no password needed" note.

**macOS diagnosis and recipe** (`crates/greencam-io/src/macos/setup_helper.rs`):

| Item | Ready when | Recipe line |
| :--- | :--- | :--- |
| Homebrew | `/opt/homebrew/bin/brew` or `/usr/local/bin/brew` executable (absolute: Finder launches have no Homebrew on `PATH`) | none; needed only for the Python line; missing while Python is missing → the modal shows the brew.sh command with Copy and the Python line is skipped |
| ONNX Runtime | `onnxruntime_library_path()` (§7.4) returns a file | §7.1 steps into `ORT_HOME` (no Homebrew) |
| Python 3 | `python3_path()` (§7.4) returns an interpreter with `venv` and `ensurepip` | `brew install python` |
| ONNX tools | shared `python_tools` check | shared user-space venv step |
| Virtual camera | not checked | — |

`build_install_script` gains a macOS branch emitting the §7.1 ONNX Runtime steps and `<absolute brew> install python` when needed;
`parse_brew_progress` maps `==> Fetching`, `==> Downloading`, `==> Pouring`, `==> Installing`,
`==> Summary` to progress fractions. The runner streams through `/bin/bash -c` without elevation; a
non-zero exit maps to `SetupResult::Failed` with the last log lines.

**Modal** (`panels/modals.rs`): `unsupported = !report.recipe_available`; OS row shows `os_label`;
kernel row only when `kernel_release` is non-empty; virtual-camera row only when `vcam_required`;
the ONNX Runtime label uses `std::env::consts::DLL_PREFIX` / `DLL_SUFFIX`; new `StrKey` entries for
the Homebrew-missing text. No `cfg`. After a successful install the UI refreshes the runtime hint
(§7.4).

### 7.4 Runtime lookups: ONNX Runtime and Python

Both are `greencam-io` facade functions; `greencam-ai` receives the result and stays OS-blind.

| Facade | Order | Consumer |
| :--- | :--- | :--- |
| `onnxruntime_library_path() -> Option<PathBuf>` | `ORT_DYLIB_PATH` if a file → macOS: `$ORT_HOME/lib` (§7.1), then `/opt/homebrew/opt/onnxruntime/lib`, `/usr/local/opt/onnxruntime/lib`; Linux: existing `ORT_SEARCH_DIRS` | `greencam-ui` calls `greencam_ai::ep::set_runtime_library_hint(path)` at startup and in `retry_ai_model`, the post-install path (`crates/greencam-ui/src/app/pipeline.rs:1493`). `init_environment` uses `ORT_DYLIB_PATH` if it names a file, then the hint, then the platform default name. A hint is a value in `greencam-ai`, not an environment variable, so it can change after threads start |
| `python3_path() -> Option<PathBuf>` | onnxsim venv `bin/python` → macOS: `/opt/homebrew/bin/python3`, `/usr/local/bin/python3`, then `/usr/bin/python3` only when `xcode-select -p` succeeds (avoids the install dialog); Linux: `python3` on `PATH` | `greencam-ui` builds `ModelManager::new(dir).with_python_resolver(Arc::new(greencam_io::python3_path))` (`crates/greencam-ui/src/app/pipeline.rs:769`); the resolver runs on the worker thread when a download or import starts, so an interpreter installed while the app runs is found without a restart. `None` makes the Model Manager error name the Dependencies Installer. `with_python_exe(path)` is a fixed override for tests |

## 8. Cross-crate adapters

### 8.1 App-folder identity (AI-1, decision D7)

`greencam-core::APP_DIRS_ID = ("com", "greencam", "GreenCam")`, used by every `ProjectDirs::from`
call (ai, plugin, ui, benches). The `directories` crate maps the one identity to each OS's
convention:

| OS | Folders |
| :--- | :--- |
| Linux | `~/.local/share/greencam`, `~/.config/greencam`, `~/.cache/greencam` (unchanged) |
| macOS | `~/Library/Application Support/com.greencam.GreenCam`, `~/Library/Caches/com.greencam.GreenCam` |
| Windows | `%LOCALAPPDATA%\greencam\GreenCam\data` (models, plugins), `%APPDATA%\greencam\GreenCam\config` (settings) (not shipped) |

No migration code: macOS was never supported and Linux paths do not change. The onnxsim venv stays at
`~/.cache/greencam/onnxsim-venv` on every OS (shared with the Python scripts).

### 8.2 App bundle and resources (AI-3, UI-5)

`scripts/macos-dev-app.sh` builds `target/GreenCam.app`:

* `Contents/MacOS/greencam` (release binary);
* `Contents/Resources/{scripts/*.py, plugins/}`;
* `Contents/Info.plist`: `CFBundleIdentifier = com.greencam.GreenCam` (D7), `NSCameraUsageDescription`,
  `NSHighResolutionCapable`, `NSSupportsAutomaticGraphicsSwitching`;
* ad-hoc signature (`codesign -s - --force`); no notarization (M10).

`locate_script` and `resolve_default_plugins_dir` add the candidate `<exe_dir>/../Resources/<rel>` —
a plain path candidate on every OS.

### 8.3 CoreML model cache (AI-4)

`EpName::CoreMl` builds with `with_model_cache_dir(<cache_dir(APP_DIRS_ID)>/coreml-cache)`. The
effect is measured as cold vs warm session creation (`first_run_warmup`; BEN3 cold create was 62 s
in Task 4). The same task applies AI-6, AI-7, AI-8 (§7.1).

### 8.4 Plugin archive hygiene (PL-1)

The extractor skips `__MACOSX/` subtrees, `._*` files, and `.DS_Store` before validation and size
accounting. The rule is OS-blind (archives from any OS).

## 9. UI runtime fixes (UI-2, UI-3, UI-4)

| ID | Contract |
| :--- | :--- |
| UI-2 | Save and restore window size as `LogicalSize`. Linux at scale 1 keeps the same numbers; Wayland fractional-scale users see one resize on first launch |
| UI-3 | Verify each picker in the bundle. Only if one fails: replace the three blocking calls with `rfd::AsyncFileDialog` driven from the UI thread, results through the existing `AppEvent` proxy |
| UI-4 | Move the window between Retina and non-Retina displays. Only if no `Resized` follows: reconfigure the surface on `ScaleFactorChanged` from `window.inner_size()` |

Any newly found need for macOS-only API goes through the §6 shell facade.

## 10. Seam scan (H1)

If H1 is approved, `cfg_scan_only_greencam_io` scans for `cfg(target_os`, `cfg(unix`, `cfg(windows`,
`cfg(not(unix`, `cfg(not(windows`, and `target_family` outside `crates/greencam-io/`, failing unless
the hit is on an allowlist of `(path, reason)` pairs in the test file. The allowlist starts with the
four CORE-1 sites; adding an entry is a reviewed change. Needles are built with `concat!`. The test
also fails on any `[target.'cfg(` table in a `Cargo.toml` outside `crates/greencam-io/`.

## 11. Tests and measurement

| Test | Location | Kind | Spec |
| :--- | :--- | :--- | :--- |
| `negotiate`, `plane_copy`, fourcc, authorization, `CMTime` mapping | `greencam-io` `src/` | unit, every OS | every §5 table row; padded stride, odd height, short buffers |
| `capture_avfoundation_1080p` | `greencam-io/tests/` | `#[ignore]`, macOS | 300 frames, latest-frame-wins, zero `poll` allocation (`countme`), `pts_ns` increasing; setup comment: grant the terminal camera access in System Settings › Privacy & Security › Camera |
| `host_capture_system_gate_p95` | `greencam-io/tests/system_gate_framework_p95.rs` | `#[ignore]`, OS-blind | first real device via `open_capture` → existing 5-layer loop → pack ring → `MockOutput`; `Capture`/`Composite`/`Output` median and p95; total p95 against `SYSTEM_GATE_RAW_YUV_P95_NS` or `SYSTEM_GATE_MJPG_30HZ_P95_NS` by capture class |
| `host_capture_total_active_p95` | `greencam-io/tests/system_gate_total_active_p95.rs` | `#[ignore]`, OS-blind | same with live matting; inference on its own row |
| `preview_demo_macos` (+ `_linux`, `_windows`) | `greencam-ui/tests/preview_demo.rs` | `#[ignore]`, OS-blind body | production `PipelineSession`, real capture, `preview` sink, 600 frames; delivery latency and interval, median and p95; each wrapper asserts `current_platform()` first and panics with "run this on <OS>" otherwise |
| `app_menu_spec_has_safe_quit` | `greencam-io` | unit, every OS | Quit is `CloseMainWindow` with key `q`; nothing maps to terminate |
| `shell_facade_is_noop_off_macos` | `greencam-io` | unit, Linux/Windows | facade calls have no effect |
| `parse_brew_progress`, macOS recipe builder, report flags | `greencam-io` | unit, every OS | §7.3 rows; Linux behavior unchanged |
| `python3_path` / `onnxruntime_library_path` order | `greencam-io` | unit, pure helpers | each fallback step with fake file trees |
| `app_dirs_single_identity` | `greencam-core/tests/app_dirs_identity.rs` | source scan | no `ProjectDirs::from(` with a literal argument list remains |
| bundle resource candidate | `greencam-ai`, `greencam-ui` | unit, every OS | a `Contents/MacOS/greencam` temp layout resolves `Contents/Resources/...` |
| `archive_skips_macos_metadata` | `greencam-plugin` | unit | fixture zip with `__MACOSX/`, `._manifest.toml`, `.DS_Store` installs only real files |
| `cfg_scan_only_greencam_io` | `greencam-core/tests/cfg_and_abi_gates.rs` | unit | §10 |
| CoreML cold vs warm session | `first_run_warmup` bench, macOS | bench | median and p95 before and after §8.3 |
| Manual QA | `GreenCam.app` from Finder | manual | live preview; TCC prompt names GreenCam; Cmd+Q with dirty Look; pickers; display moves; installer run; Model Manager download and conversion; plugin install and uninstall |

`results.md` (written by plan Task 18) records per-stage median and p95, capture class, camera, macOS
version, GPU, EP, the manual QA outcomes, and screenshots. The spike 9.7-4 conclusion goes into design
doc §9.7 only after every OS has run.

## 12. Checked and compatible (no change)

| Area | Why it is fine on macOS |
| :--- | :--- |
| `greencam-core` | pure Rust, no dependencies, no OS code |
| GPU context | default backends pick Metal; `wgpu::Limits::default()`; `TIMESTAMP_QUERY` requested only if present; no software fallback adapter on macOS is acceptable |
| Shaders and formats | WGSL → MSL through `naga`; ingest, composite, pack, matte, plugin shader tests pass on Metal; unified memory only makes mapped rings cheaper |
| Surface | non-sRGB format preferred (Metal offers `Bgra8Unorm`); `Mailbox` absent → `AutoNoVsync`/`Fifo`; `Opaque` alpha; `Occluded` drops cadence to 1 Hz |
| Event loop | created and run on the main thread |
| Input | no `Ctrl`-only shortcut; Alt+Arrow works as Option+Arrow; `egui` maps text shortcuts to Cmd |
| Linux-only features | `egui-winit` `wayland`/`x11`, `rfd` `xdg-portal`/`tokio` do nothing on macOS |
| Case-insensitive APFS | plugin ids are lowercase ASCII; case-colliding archive entries are rejected (`crates/greencam-plugin/src/manager/archive.rs:425`) |
| Atomic installs | staging and target share a volume, so `rename` is atomic; `remove_dir_all` works with open files |
| Symlink defenses | `symlink_metadata` and `canonicalize` behave the same; both sides are canonicalized (`/var` → `/private/var`) |
| Network | `ureq` + `rustls` are pure Rust |
| Wasm | `wasmi` is pure Rust; Tier-2 tests pass |
| MIGraphX setup | cache env and `--precompile-model` are no-ops without a MIGraphX EP |
