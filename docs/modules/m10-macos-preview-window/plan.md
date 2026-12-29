---
type: plan
summary: Dependency-ordered TDD plan for M10 macOS preview-window output — roadmap amendment, combined presenter, popup UI, shell safety, dual-window recovery, and hardware verification
status: drafting
date: 2026-12-28
---

# Implementation Plan: M10 — macOS Preview Window Output

**Design:** [`design.md`](design.md) · **Spec:** [`spec.md`](spec.md) · **Index:** [`README.md`](README.md) ·
**Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 ·
**Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

This plan implements the approved GPU-resident popup with a combined-submit coordinator. It does not implement
CMIO, a video player, or any CPU decode/readback path. Every task is one buildable, formatted commit. A task
edits only the files it owns; tasks in the same wave have disjoint ownership. Hot-path changes require
before/after median and p95 measurements, and every local gate that cannot run is reported as a gap.

## 2. Waves

| Wave | Starts when | Tasks |
| :--- | :--- | :--- |
| 0 | design approved | 1 Roadmap/architecture amendment · 2 Combined presenter foundation · 3 Pure popup state and helpers |
| A | Wave 0 | 4 Popup window, blit backend, and basic combined presentation |
| B | Wave A | 5 Main-window Quit and Cmd+W shell safety |
| C | Wave B | 6 Dual-window events, cadence, resize, and TDR recovery |
| D | Wave C | 7 Headless test and documentation closure · 8 Real-macOS hardware QA and results |

```text
1 docs amendment ───────────────────────────────────────────────────────────────► 8
2 presenter foundation ─► 4 popup/basic present ─► 5 shell safety ─► 6 dual-window/TDR ─► 7 tests ─► 8 QA
3 state/helpers ────────────────────────────────► 4
```

| Task | Depends on | Why |
| :--- | :--- | :--- |
| 2, 3 | 1 | the roadmap/architecture amendment records the approved scope before code changes |
| 4 | 2, 3 | needs phase-separated presentation and popup state/helpers |
| 5 | 4 | needs the main window and popup window to exist before binding shell actions |
| 6 | 4, 5 | needs both window lifecycles and shell close behavior before recovery/cadence integration |
| 7 | 6 | tests the completed OS-blind behavior and documentation |
| 8 | 7 | hardware QA uses the completed ignored test and records measurements |

Critical path: **1 → 2 → 4 → 5 → 6 → 7 → 8**.

## 3. File ownership

| File or area | Owner tasks, in order |
| :--- | :--- |
| `docs/greencam_architecture_design_document.md`, `docs/design/{01-io-portability.md,05-ui-and-virtual-camera.md,06-roadmap.md}`, `docs/README.md` | 1 |
| `crates/greencam-ui/src/surface/{presenter.rs,mod.rs,coordinator.rs}`, `crates/greencam-ui/tests/combined_presenter.rs` | 2 → 4 → 6 |
| `crates/greencam-ui/src/app/{preview_window.rs,controller.rs,effect.rs,keys.rs,i18n.rs}`, `crates/greencam-ui/src/frontend/egui/panels/{mod.rs,io_bar.rs}`, `crates/greencam-ui/tests/preview_window.rs` | 3 → 7 |
| `crates/greencam-ui/src/frontend/egui/{window.rs,preview_window.rs}`, `crates/greencam-ui/src/frontend/egui/shaders/preview_blit.wgsl` | 4 → 5 → 6 |
| `crates/greencam-io/src/{shell.rs,macos/shell.rs}` | 5 |
| `crates/greencam-ui/tests/{gpu_device_lost_ui_recovery.rs,ui_delta.rs,preview_window_hardware.rs}` | 6 → 7 → 8 |
| `docs/modules/m10-macos-preview-window/{README.md,results.md}` | 7 → 8 |

## 4. Tasks

### Wave 0

#### Task 1 — Roadmap and architecture amendment

* **Files:** `docs/greencam_architecture_design_document.md` §9.3, §9.7, §10; `docs/design/01-io-portability.md`
  §5–§7; `docs/design/05-ui-and-virtual-camera.md` §2, §5, §9; `docs/design/06-roadmap.md` §3, §5–§6;
  `docs/README.md`.
* **Change:** make M10 the preview-window milestone and add M10b for the deferred CMIO extension and spike
  9.7-1. Record the approved combined-submit/cadence amendment without changing §5 or AM-25 numbers. Keep
  `SinkKind`, `SinkState`, and `HostError` unchanged. Update the module index and metadata dates.
* **Acceptance:** [ ] `python3 scripts/check-docs.py --strict` exits 0 · [ ] roadmap has one M10 preview row
  and one deferred M10b CMIO row · [ ] spike 9.7-1 remains assigned to M10b · [ ] no budget/gate number changed.

#### Task 2 — Combined presenter foundation

* **Files:** `crates/greencam-ui/src/surface/{presenter.rs,mod.rs,coordinator.rs}`,
  `crates/greencam-ui/tests/combined_presenter.rs`.
* **Change:** split presenter acquisition, encoding, submission, and presentation into reusable phases. Add
  the coordinator with main-only behavior first; preserve existing surface classification and TDR semantics.
  Add mocked tests proving one engine submit plus at most one UI submit/poll and independent surface outcomes.
* **Acceptance:** [ ] existing presenter/UI tests pass · [ ] main-only presentation is unchanged · [ ] mock
  tests prove no third submit/poll · [ ] no popup code or OS predicate is introduced.

#### Task 3 — Pure popup state and helpers

* **Files:** `crates/greencam-ui/src/app/{preview_window.rs,controller.rs,effect.rs,keys.rs,i18n.rs}`,
  `crates/greencam-ui/src/frontend/egui/panels/{mod.rs,io_bar.rs}`, `crates/greencam-ui/tests/preview_window.rs`.
* **Change:** add the macOS/no-vcam activation predicate, `preview_window_live`, open/close effects, honest
  CTA/tally strings, and pure helpers for initial size, Fit geometry, mirror orientation, and coalesced
  cadence. Do not create windows yet.
* **Acceptance:** [ ] activation matrix and Start/Stop/Close state tests pass · [ ] orientation and size table
  tests pass · [ ] no fake `ActiveSink` · [ ] no `window.rs` edit or platform `cfg`.

### Wave A

#### Task 4 — Popup window, blit backend, and basic combined presentation

* **Files:** `crates/greencam-ui/src/frontend/egui/{window.rs,preview_window.rs}`,
  `crates/greencam-ui/src/frontend/egui/shaders/preview_blit.wgsl`, and the coordinator files owned by Tasks
  2/4.
* **Change:** implement Open/ClosePreviewWindow, one popup window/surface/presenter, the direct non-sRGB blit
  backend, approved initial sizing, and basic combined main/popup encoding and presentation. Reuse the
  coordinator from Task 2; do not add an independent popup submit.
* **Acceptance:** [ ] workspace builds on every target · [ ] Start opens one popup only in the approved
  activation state · [ ] Stop/Close closes it · [ ] mock tests verify combined submission and clean slot use ·
  [ ] no per-frame allocation or CPU frame copy.

### Wave B

#### Task 5 — Main-window Quit and Cmd+W shell safety

* **Files:** `crates/greencam-io/src/{shell.rs,macos/shell.rs}` and the two shell call sites in
  `crates/greencam-ui/src/frontend/egui/window.rs`.
* **Change:** bind Quit to the main Studio window after startup, implement explicit Cmd+W popup-close handling,
  and keep non-macOS facade calls as no-ops. Preserve the existing unsaved-Look modal path.
* **Acceptance:** [ ] existing `app_menu_spec_has_safe_quit` and non-macOS tests pass · [ ] `cfg_scan_only_greencam_io`
  passes · [ ] macOS manual checks are queued for Task 8 · [ ] no AppKit code appears in `greencam-ui`.

### Wave C

#### Task 6 — Dual-window events, cadence, resize, and TDR recovery

* **Files:** `crates/greencam-ui/src/frontend/egui/window.rs`, `crates/greencam-ui/src/surface/{coordinator.rs,presenter.rs}`,
  `crates/greencam-ui/tests/{gpu_device_lost_ui_recovery.rs,ui_delta.rs,preview_window.rs}`.
* **Change:** route window events by `WindowId`; reconfigure/rebind both presenters on resize, target generation,
  and device loss; bypass the main governor only for a presentable popup; drop the popup before application
  exit. Add mocked dual-window and recovery tests.
* **Acceptance:** [ ] main governor behavior is unchanged · [ ] popup presents every rendered/coalesced arrival
  while presentable · [ ] no stale/cross-device command is submitted · [ ] close/resize/TDR tests pass.

### Wave D

#### Task 7 — Headless test and documentation closure

* **Files:** `crates/greencam-ui/tests/preview_window.rs`, `crates/greencam-ui/tests/combined_presenter.rs`,
  `docs/modules/m10-macos-preview-window/README.md`, and any test-only files owned by Tasks 2–6.
* **Change:** complete the OS-blind state, math, submit, orientation, cadence, string, and seam tests. Update
  the module document index and record any accepted residual risk explicitly.
* **Acceptance:** [ ] `cargo test --workspace` passes · [ ] `cfg_scan_only_greencam_io` passes ·
  [ ] `python3 scripts/check-docs.py` exits 0 · [ ] no unrun test is described as passing.

#### Task 8 — Real-macOS hardware QA and results

* **Files:** `crates/greencam-ui/tests/preview_window_hardware.rs`,
  `docs/modules/m10-macos-preview-window/results.md`, and `docs/modules/m10-macos-preview-window/README.md`.
* **Change:** add the ignored real-surface test with exact app-bundle and Screen Recording setup in its
  comment. Run the Finder-launched app and the supported Window Capture/Share Window matrix. Record focus,
  occlusion, minimization, resize/maximize, mirror/Compare, resolution change, TDR, Close/Cmd+W, and Cmd+Q
  outcomes. Measure UI delta and the existing system gates with median and p95; run `cargo bench` against the
  recorded baseline.
* **Acceptance:** [ ] `results.md` contains host, macOS/GPU/camera details, consumer matrix, manual outcomes,
  median/p95 measurements, and unrun gates · [ ] no CMIO spike is closed · [ ] all repo gates are run or
  reported as gaps · [ ] any over-budget result gets a written finding, never a silent re-baseline.

## 5. Risks

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| Combined-submit refactor regresses main Studio presentation | High | Task 2 proves main-only behavior before popup integration |
| Surface acquisition failure drops the wrong window | High | Independent outcome handling and mocked failure tests |
| Popup bypass increases GPU/UI load | Medium | Measure median/p95 UI delta and system gate; retain presentable-only bypass |
| AppKit Quit/Cmd+W behavior differs by focus | High | Explicit shell binding and real-macOS QA |
| Dual-window TDR uses stale views | High | Generation checks for both presenters and no cross-device commands |
| Window Capture support varies by consumer | Medium | Record per-app results and permission requirements; make no universal claim |
| Roadmap edit changes gate authority accidentally | High | Task 1 changes scope only; §5 and AM-25 numbers remain untouched |

## 6. M10 exit checklist

* [ ] `cargo fmt --all -- --check`
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* [ ] `cargo test --workspace`
* [ ] `cargo bench` compared with the recorded baseline; hot-path changes include median and p95
* [ ] `python3 scripts/check-docs.py`
* [ ] `rayloc scan --staged`
* [ ] `cfg_scan_only_greencam_io` passes
* [ ] real-macOS popup and Window Capture QA recorded in `results.md`
* [ ] UI delta and system-gate median/p95 reported; no estimated numbers used as gates
* [ ] CMIO contracts, M10b scope, and spike 9.7-1 remain intact
