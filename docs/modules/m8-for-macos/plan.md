---
type: plan
summary: Dependency-ordered TDD plan for M8 on macOS — 18 tasks in 5 waves with disjoint file ownership, from build fixes and foundations through capture, desktop shell, runtime dependencies, and adapters to the macOS hardware run
status: approved
date: 2026-12-27
---

# Implementation Plan: M8 — macOS Preview & Seam Honesty

**Spec:** [`spec.md`](spec.md) · **Index and decisions:** [`README.md`](README.md) · **Roadmap
authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 · **Process rules:**
[`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

The pipeline runs unchanged on macOS once `greencam-io` gains an AVFoundation backend, a desktop-shell
facade, and macOS runtime-dependency handling, and the other crates take a few OS-blind adapters
(spec §4.3). Every finding in spec §3 maps to one task below.

Rules for every task:

* One commit per task, buildable and formatted; AGENTS.md local gates run and reported.
* A task edits only the files it owns (§3). Two tasks in the same wave never share a file.
* Measurements and manual outcomes go into the task report; Task 18 collects them into `results.md`.
* Verification host is this Mac. A Linux check that cannot run here is reported as a gap, never
  claimed.

## 2. Waves

| Wave | Starts when | Tasks (parallel inside a wave) |
| :--- | :--- | :--- |
| 0 | now | 1 Design-doc amendment · 2 macOS build green · 3 Metal GPU timing · 4 ONNX Runtime spike · 5 App-folder identity · 6 Plugin archive hygiene · 7 Seam scan widening |
| A | its listed dependencies finish | 8 `greencam-io` foundation · 9 Dev app bundle · 10 OS-blind gate tests · 11 Bootstrap script · 12 CoreML cache |
| B | Task 8 (and listed others) | 13 AVFoundation capture · 14 Desktop shell · 15 Dependencies Installer |
| C | listed dependencies | 16 Runtime lookups and bundle resources · 17 UI runtime fixes |
| D | all tasks | 18 macOS hardware run and `results.md` |

```text
Wave 0                         Wave A                         Wave B                     Wave C                  Wave D
 1 amendment ───────────────────────────────────────────────────────────────────────────────────────────────────► 18
 2 build green ──┬──► 8 io foundation ──┬──► 13 AVFoundation ──────────────────────────────────────────────────► 18
                 │                      ├──► 14 desktop shell ─────────────────────► 17 UI fixes ──────────────► 18
                 │                      └──► 15 installer ─────────────────────────► 16 lookups/resources ─────► 18
                 ├──► 9 app bundle ─────────────────────────────────────────────────► 16, 17
                 └──► 10 gate tests ───────────────────────────────────────────────────────────────────────────► 18
 3 GPU timing ─────────────────────────────────────────────────────────────────────────────────────────────────► 18
 4 ORT spike ────┬──► 11 bootstrap ────────────────────────────────────────────────────────────────────────────► 18
                 ├──► 12 CoreML cache (also after 5) ──────────────────────────────────────────────────────────► 18
                 └──► 15 installer
 5 app identity ─┬──► 12 · 16 · 17
 6 archive ────────────────────────────────────────────────────────────────────────────────────────────────────► 18
 7 seam scan (if H1) ──────────────────────────────────────────────────────────────────────────────────────────► 18
```

| Task | Depends on | Why |
| :--- | :--- | :--- |
| 8 | 2 | both edit `host.rs`; 8 needs a green macOS build |
| 9 | 2 | the bundle needs a macOS build |
| 10 | 2 | tests must compile on macOS; they need no real backend to compile |
| 11 | 4 | installs the ONNX Runtime source chosen in 4 |
| 12 | 4, 5 | needs EP availability from 4; both 5 and 12 edit `ai/src/ep.rs` |
| 13 | 8 | fills `macos/capture.rs`, `macos/permission.rs` stubs created by 8 |
| 14 | 8 | fills `shell.rs`, `macos/shell.rs` stubs; deps added by 8 |
| 15 | 4, 8 | recipe uses 4's source; fills `macos/setup_helper.rs` stub; edits `host.rs` after 8 |
| 16 | 5, 9, 15 | edits `ai/src/manager.rs` after 5, `host.rs` after 15, bundle layout from 9 |
| 17 | 5, 9, 14 | edits `ui/src/app/persistence.rs` after 5, `window.rs` after 14, runs in the bundle |
| 18 | all | measures and records the finished state |

The critical path is 2 → 8 → 15 → 16 → 18.

## 3. File ownership

| File or area | Owner tasks, in order |
| :--- | :--- |
| `crates/greencam-io/src/host.rs` | 2 → 8 → 15 → 16 |
| `crates/greencam-io/{Cargo.toml, src/lib.rs, src/macos/mod.rs}`, `crates/greencam-ui/Cargo.toml` | 8 |
| `crates/greencam-io/src/{negotiate.rs, plane_copy.rs}` | 8 |
| `crates/greencam-io/src/macos/{capture.rs, permission.rs}`, `tests/capture_avfoundation_1080p.rs` | 8 (stub) → 13 |
| `crates/greencam-io/src/{shell.rs, macos/shell.rs}` | 8 (stub) → 14 |
| `crates/greencam-io/src/{setup_helper.rs, python_tools.rs, macos/setup_helper.rs, linux/setup_helper.rs}` | 8 (stub) → 15 → 16 |
| `crates/greencam-io/tests/system_gate_*.rs`, `crates/greencam-ui/tests/preview_demo.rs` | 10 |
| `crates/greencam-core/src/lib.rs`, `crates/greencam-core/tests/app_dirs_identity.rs` | 5 |
| `crates/greencam-core/tests/cfg_and_abi_gates.rs` | 7 |
| `crates/greencam-gpu/**` | 3 |
| `crates/greencam-ai/src/ep.rs` | 5 → 12 → 16 |
| `crates/greencam-ai/src/manager.rs`, `crates/greencam-ai/benches/*` | 5 → 16 |
| `crates/greencam-plugin/src/manager/{lockfile.rs, mod.rs}` | 5 |
| `crates/greencam-plugin/src/manager/archive.rs` | 6 |
| `crates/greencam-ui/src/app/persistence.rs` | 5 → 17 |
| `crates/greencam-ui/src/frontend/egui/window.rs` | 14 → 17 |
| `crates/greencam-ui/src/frontend/egui/panels/modals.rs`, `crates/greencam-ui/src/app/{keys.rs, i18n.rs}` | 15 |
| `crates/greencam-ui/src/main.rs`, `crates/greencam-ui/src/app/pipeline.rs` | 16 |
| `scripts/macos-dev-app.sh` | 9 |
| `scripts/bootstrap/MacOS.sh`, root `README.md`, `docs/decisions/2026-12-18-virtual-camera-setup-helper.md` | 11 |
| design doc, `docs/design/01-io-portability.md` | 1 |
| `docs/modules/m8-for-macos/spec.md` §7.1 table | 4 |
| `docs/modules/m8-for-macos/results.md`, this directory's `README.md` | 18 |

## 4. Tasks

### Wave 0

#### Task 1 — Design-doc amendment

* **Findings / decisions:** D1, D6, H1, H2. **Skill:** docs rules in [`../../README.md`](../../README.md).
* **Files:** design doc §9.2 macOS "Rust path" cell and §10 (new AM-37);
  `docs/design/01-io-portability.md` §3, §4, §7 macOS rows.
* **Change:** AM-37 records D1 (direct `objc2-av-foundation`, `nokhwa` dropped), H2 (AVFoundation
  decode, capture class raw NV12, cost unmeasured), D6 (the two OS-facing areas of `greencam-io`,
  spec §2.2–§2.3), and H1 if approved. No §5 number and no `06` gate changes. Windows rows untouched.
* **Blocked by:** answers to H1 and H2.
* **Acceptance:** [ ] `python3 scripts/check-docs.py` exit 0 · [ ] no number changed in `06` or §5.

#### Task 2 — macOS build and lint green

* **Findings:** IO-1, IO-2. **Skill:** `ponytail`.
* **Files:** `crates/greencam-io/src/host.rs`.
* **Change:** `mut on_event`; gate the Linux-only pure helpers with
  `#[cfg(any(test, all(target_os = "linux", feature = "backend-linux")))]`; remove the non-Linux
  `unused_mut`.
* **Acceptance (macOS):** [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  exit 0 · [ ] `cargo test --workspace` passes except GPU-1 · [ ] Linux unchanged — reported gap.

#### Task 3 — GPU timing on Metal

* **Findings:** GPU-1. **Skill:** `systematic-debugging` before any fix.
* **Files:** `crates/greencam-gpu/**` (the test; production timestamp path only if at fault).
* **Steps:** reproduce `cargo test -p greencam-gpu --lib timing_source_and_unattributed_blit_readback`;
  log `supports_timestamp_queries()`, the adapter's timestamp-related features, and frames needed for
  the readback ring on Metal; decide production defect vs test bound from the evidence.
* **Acceptance:** [ ] root cause in the commit message · [ ] test passes on Metal, no regressions ·
  [ ] if production changed: `composite_5layers_1080p` median and p95 before and after.

#### Task 4 — ONNX Runtime on macOS spike

* **Findings:** AI-4 (availability part), AI-5. **Skill:** `systematic-debugging`.
* **Files:** `docs/modules/m8-for-macos/spec.md` §7.1 table only. No code.
* **Steps:** with `ORT_DYLIB_PATH` pointing at each candidate (Homebrew formula, Microsoft
  `onnxruntime-osx-arm64` archive), run the `greencam-ai` matting smoke test and the EP probe report;
  run each catalog model's download and conversion once (`simplify-onnx-model.py`,
  `export-paddle-onnx.py`) with Homebrew Python.
* **Acceptance:** [ ] §7.1 table filled: chosen source and version, load result, EP list, per-model
  status with error text · [ ] failing models listed as follow-ups, not removed from the catalog.

#### Task 5 — App-folder identity

* **Findings / decisions:** AI-1, D7. **Skill:** `test-driven-development`, `ponytail`.
* **Files:** `crates/greencam-core/src/lib.rs`, `crates/greencam-core/tests/app_dirs_identity.rs`,
  `crates/greencam-ai/src/{manager.rs, ep.rs}`, `crates/greencam-ai/benches/*`,
  `crates/greencam-plugin/src/manager/{lockfile.rs, mod.rs}`, `crates/greencam-ui/src/app/persistence.rs`.
* **Change:** spec §8.1.
* **Acceptance:** [ ] `app_dirs_single_identity` passes · [ ] on this Mac, models, plugins, settings,
  caches resolve under `com.greencam.GreenCam` · [ ] benches find Model Manager models · [ ] Linux
  paths unchanged — reported gap.

#### Task 6 — Plugin archive hygiene

* **Findings:** PL-1. **Skill:** `test-driven-development`.
* **Files:** `crates/greencam-plugin/src/manager/archive.rs`.
* **Change:** spec §8.4.
* **Acceptance:** [ ] `archive_skips_macos_metadata` passes · [ ] zip-slip, symlink, case-collision
  tests still pass.

#### Task 7 — Seam scan widening (only if H1 approved)

* **Findings:** CORE-1. **Skill:** `test-driven-development`.
* **Files:** `crates/greencam-core/tests/cfg_and_abi_gates.rs`.
* **Change:** spec §10, with a self-test per needle.
* **Acceptance:** [ ] `cargo test -p greencam-core --test cfg_and_abi_gates` exit 0 · [ ] removing an
  allowlist entry makes it fail (checked once, noted in the commit).

### Wave A

#### Task 8 — `greencam-io` foundation

* **Findings:** IO-3 (structure). **Depends on:** 2. **Skill:** `ponytail`, `test-driven-development`.
* **Files:** §3 rows owned by 8.
* **Change:**
  * spec §4.2 features and dependencies; pin versions after the MSRV 1.92 and license check; check
    `objc2-av-foundation` covers the discovery session and delegate protocol before Task 13 starts.
  * `git mv linux/negotiate.rs negotiate.rs`; new pure `plane_copy.rs`;
    `RawCaptureFormat::{Fmt420v, Fmt420y}`.
  * Stubs with final signatures that compile and return `Unsupported` / empty / no-op:
    `macos/{capture, permission, setup_helper, shell}.rs`, `shell.rs` facade, `python_tools.rs`.
  * `host.rs` macOS dispatch arms (spec §5.4) calling those stubs.
* **Acceptance:** [ ] `plane_copy` and enum unit tests pass · [ ] PR note per new crate (license,
  MSRV, build cost, why needed) · [ ] `cargo tree` for `aarch64-apple-darwin` has no `nix`,
  `turbojpeg`, `wgpu` under `greencam-io`; for `x86_64-unknown-linux-gnu` no `objc2*` · [ ] `winit`
  resolves to the version `egui-winit` locks · [ ] app still builds and runs with the mock camera.

#### Task 9 — Dev app bundle

* **Findings:** UI-5, AI-3 (bundle layout). **Depends on:** 2. **Skill:** `ponytail`.
* **Files:** `scripts/macos-dev-app.sh`.
* **Change:** spec §8.2.
* **Acceptance:** [ ] `target/GreenCam.app` launches from Finder with the mock camera ·
  [ ] `Info.plist` keys present; `codesign -dv` shows the ad-hoc signature · [ ] `Contents/Resources`
  holds `scripts/*.py` and `plugins/`.

#### Task 10 — OS-blind gate and preview tests

* **Depends on:** 2. **Skill:** `test-driven-development`, `rust-performance`.
* **Files:** `crates/greencam-io/tests/{system_gate_framework_p95.rs, system_gate_total_active_p95.rs}`,
  `crates/greencam-ui/tests/preview_demo.rs`.
* **Change:** spec §11 rows `host_capture_system_gate_p95`, `host_capture_total_active_p95`,
  `preview_demo_{macos,linux,windows}`; no `cfg(target_os)`; gate constants from
  `greencam_core::budget`.
* **Acceptance:** [ ] compiles on macOS; non-ignored tests pass · [ ] the shared harness body runs
  once against `PipelineSession::new_headless_mock` (non-ignored smoke test), proving it before Task 13
  lands.

#### Task 11 — Developer bootstrap script

* **Findings:** DEV-1. **Depends on:** 4. **Skill:** `ponytail`.
* **Files:** `scripts/bootstrap/MacOS.sh`, root `README.md` bootstrap line,
  `docs/decisions/2026-12-18-virtual-camera-setup-helper.md` (macOS section, date bump).
* **Change:** spec §7.2.
* **Acceptance:** [ ] `bash -n` clean; `shellcheck` clean if installed · [ ] ONNX Runtime from the
  §7.1 archive into `ORT_HOME` with SHA-256 check; URL, SHA-256, version match the Rust constants
  (Task 15's unit test) · [ ] second run installs nothing, exits 0 · [ ] with `ORT_HOME` removed,
  it reinstalls and verifies · [ ] non-macOS
  run exits 2 · [ ] `python3 scripts/check-docs.py` exit 0.

#### Task 12 — CoreML cache and EP correctness

* **Findings:** AI-4, AI-6, AI-7, AI-8. **Depends on:** 4, 5. **Skill:** `systematic-debugging`,
  `test-driven-development`, `rust-performance`.
* **Files:** `crates/greencam-ai/src/ep.rs` (and its tests).
* **Change:** spec §8.3 and the §7.1 EP-correctness table.
* **Acceptance:** [ ] unit tests: `cpu_only` sets `PreferCPU`; the fallback chain commits the EP
  that built the session · [ ] on this Mac with `ORT_DYLIB_PATH` = the §7.1 library: all three
  catalog models build a session with the default chain, each with its EP label, inference median
  and p95 · [ ] `first_run_warmup` cold vs warm, median and p95; no effect → written finding, cache
  change reverted · [ ] Linux EP behavior unchanged except `PreferCPU` under `cpu_only` — reported gap.

### Wave B

#### Task 13 — AVFoundation capture

* **Findings:** IO-3. **Depends on:** 8. **Skill:** `test-driven-development`, `rust-performance`.
* **Files:** `crates/greencam-io/src/macos/{capture.rs, permission.rs}`,
  `crates/greencam-io/tests/capture_avfoundation_1080p.rs`.
* **Change:** spec §5.1–§5.3; pure tables outside the cfg'd module.
* **Acceptance:** [ ] mapping unit tests pass · [ ] `capture_avfoundation_1080p` passes on this Mac
  · [ ] `enumerate_capture_devices()` lists every connected camera by `uniqueID` · [ ] external camera
  unplug → `DeviceLost` (manual) · [ ] close during streaming never hangs.

#### Task 14 — Desktop shell and safe Quit

* **Findings / decisions:** UI-1, D6. **Depends on:** 8. **Skill:** `test-driven-development`.
* **Files:** `crates/greencam-io/src/{shell.rs, macos/shell.rs}`,
  `crates/greencam-ui/src/frontend/egui/window.rs` (two calls, no `cfg`).
* **Change:** spec §6.
* **Acceptance:** [ ] `app_menu_spec_has_safe_quit`, `shell_facade_is_noop_off_macos` pass ·
  [ ] Cmd+Q and menu Quit with an unsaved Look open the modal; Cancel keeps running; clean Look quits
  at once · [ ] `cfg_scan_only_greencam_io` green; no `cfg` in `greencam-ui`.

#### Task 15 — Dependencies Installer on macOS

* **Findings:** IO-4, IO-5. **Depends on:** 4, 8. **Skill:** `test-driven-development`.
* **Files:** `crates/greencam-io/src/{setup_helper.rs, python_tools.rs, macos/setup_helper.rs,
  linux/setup_helper.rs, host.rs}`, `crates/greencam-ui/src/frontend/egui/panels/modals.rs`,
  `crates/greencam-ui/src/app/{keys.rs, i18n.rs}`.
* **Change:** spec §7.3; move the venv code into `python_tools.rs`; implement
  `onnxruntime_library_path` (spec §7.4 first row).
* **Acceptance:** [ ] §11 installer unit tests pass; Linux setup-helper tests unchanged ·
  [ ] no `DistroFamily` match in `greencam-ui` · [ ] on this Mac with the ONNX Runtime removed: modal
  lists it, Install streams `brew` output, report turns ready · [ ] Linux modal unchanged — reported gap.

### Wave C

#### Task 16 — Runtime lookups and bundle resources

* **Findings:** IO-5 (wiring), AI-2, AI-3. **Depends on:** 5, 9, 15. **Skill:** `test-driven-development`.
* **Files:** `crates/greencam-io/src/{host.rs, macos/setup_helper.rs}` (`python3_path`),
  `crates/greencam-ai/src/{manager.rs, ep.rs}` (`with_python_exe`, `locate_script` candidate,
  `set_runtime_library_hint`), `crates/greencam-ui/src/{main.rs, app/pipeline.rs}` (wiring, plugin
  dir candidate).
* **Change:** spec §7.4 and §8.2 lookup candidates.
* **Acceptance:** [ ] resolver-order and bundle-candidate unit tests pass · [ ] from Finder: bundled
  plugins load; matting starts without `ORT_DYLIB_PATH`; a Model Manager import runs
  `simplify-onnx-model.py` with Homebrew or venv Python · [ ] Linux behavior unchanged — reported gap.

#### Task 17 — UI runtime fixes

* **Findings:** UI-2, UI-3, UI-4. **Depends on:** 5, 9, 14. **Skill:** `systematic-debugging`, then
  `test-driven-development`.
* **Files:** `crates/greencam-ui/src/frontend/egui/window.rs`, `crates/greencam-ui/src/app/persistence.rs`.
* **Change:** spec §9: logical window size always; pickers and display moves fixed only if the
  check fails.
* **Acceptance:** [ ] logical-size save/restore unit test · [ ] each check's outcome in the task
  report · [ ] no `cfg` in `greencam-ui`; `ui_boundary_scan` green.

### Wave D

#### Task 18 — macOS hardware run and results

* **Depends on:** all. **Skill:** `verification-before-completion`.
* **Files:** `docs/modules/m8-for-macos/results.md` (new, metadata block), this directory's
  `README.md` documents table.
* **Commands (this Mac, from the bootstrap's environment):**

  ```sh
  cargo test -p greencam-io --test capture_avfoundation_1080p -- --ignored
  cargo test -p greencam-io --test system_gate_framework_p95 host_capture_system_gate_p95 -- --ignored --nocapture
  cargo test -p greencam-io --test system_gate_total_active_p95 host_capture_total_active_p95 -- --ignored --nocapture
  cargo test -p greencam-ui --test preview_demo preview_demo_macos -- --ignored --nocapture
  cargo bench
  ```

* **Also:** the spec §11 manual QA row, in the Finder-launched bundle; collect every earlier task's
  reported numbers and outcomes.
* **Acceptance:** [ ] framework and total-active system gate p95 within AM-25 for the macOS capture
  class, or a written over-budget finding (never a re-baseline) · [ ] Diagnostics shows GPU stage
  times (GPU-1) · [ ] spike 9.7-4 conclusion **not** added until every OS has run.

## 5. Risks

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| `objc2-av-foundation` lacks a needed selector | Medium | checked in Task 8 before Task 13; `msg_send!` for a single gap |
| No ONNX Runtime build both loads with `ort 2.0.0-rc.15` and has CoreML | Medium | Task 4 decides first; CPU/XNNPACK path still meets the CPU-EP row; written finding |
| Paddle export tooling unavailable on macOS arm64 | Medium | Task 4 records per model; permissive direct-download models need no export |
| CoreML latency for matting unmeasured (design doc §8.3) | Medium | inference on its own row in `host_capture_total_active_p95`; over budget → written finding |
| GPU-1 is a production defect | Medium | Task 3 in Wave 0, before any measurement |
| AVFoundation MJPG decode hides cost (H2) | Medium | macOS reported as raw-NV12 class with `decode_mode = "avfoundation"` |
| TCC attributes `cargo test` to the terminal | Low | setup comments; product runs use the bundle |
| `winit` version drift between `greencam-io` and `egui-winit` | Medium | one requirement; checked in Task 8 |
| Dock Quit and logout skip the unsaved-Look modal | Low | accepted residual (spec §6.3) |
| D7 changes Windows data paths | Low | Windows not shipped; the Windows review uses `APP_DIRS_ID` |

## 6. macOS exit checklist

* [ ] `cargo fmt --all -- --check`
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* [ ] `cargo test --workspace` (incl. `cfg_scan_only_greencam_io`, `app_dirs_single_identity`)
* [ ] `cargo bench` compared to the recorded baseline
* [ ] `python3 scripts/check-docs.py`
* [ ] `rayloc scan --staged`
* [ ] every spec §3 finding closed or recorded as accepted
* [ ] `preview_demo_macos` and both system gates reported (median and p95)
* [ ] bootstrap and Dependencies Installer work on this Mac
* [ ] Finder-launched bundle: preview, Model Manager, Plugin Manager, Cmd+Q, pickers, display moves
* [ ] `results.md` written
