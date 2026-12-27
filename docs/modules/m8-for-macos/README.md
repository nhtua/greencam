---
type: process
summary: Index and agent handoff guide for M8 on macOS — scope, decisions, open questions, Windows handoff, and reading order
status: drafting
date: 2026-12-26
---

# M8 — macOS Preview & Seam Honesty

This directory holds the specification and the implementation plan for the **macOS part of M8**
(`06-roadmap.md` §3). Repo-wide document rules live in [`../../README.md`](../../README.md);
contributor gates and engineering boundaries live in [`../../../AGENTS.md`](../../../AGENTS.md).

## Scope

The roadmap goal: the same single-submitter pipeline drives **preview** on every OS with zero
`#[cfg(target_os)]` outside `greencam-io`, and the AM-25 system gate re-runs per capture class.
This plan makes GreenCam **build, run, and measure on macOS**:

* **Capture:** AVFoundation backend behind the existing `Capture` trait.
* **Desktop shell:** `greencam-io` facade for OS-specific UI behavior; first use is a safe Cmd+Q.
* **Runtime dependencies:** ONNX Runtime and Python discovery, the macOS bootstrap script, and the
  macOS path of the in-app Dependencies Installer.
* **Adapters:** one app-folder identity, app-bundle resources, CoreML model cache, plugin archive
  hygiene, UI window and dialog fixes.
* **Measurement:** OS-blind preview and system-gate tests, run on this Mac.

Every item comes from a full review of all six crates (spec §1, §3).

* **Out of scope:** Windows (see "Windows handoff"); macOS CMIO virtual camera, signing, notarization
  (M10).
* **Gates unchanged** (`06-roadmap.md` §1, §3): system gate p95 ≤ 11.5 ms (raw YUV) / ≤ 22 ms of
  33.3 ms (MJPG 30 Hz), median and p95 per stage, zero render-loop allocation.

## Decisions taken

| # | Decision | Source |
| :--- | :--- | :--- |
| D1 | macOS capture uses **direct bindings** (`objc2-av-foundation`), not `nokhwa`, matching the Linux backend's direct ioctls. Design-doc amendment in plan Task 1. | user, 2026-12-26 |
| D2 | Verified on **macOS only**; Windows is reviewed on a separate Windows PC. | user, 2026-12-26 |
| D3 | Add a macOS bootstrap script and a macOS path to the Dependencies Installer, which detects the OS and runs the matching recipe. | user, 2026-12-26 |
| D4 | Review `greencam-io`, `greencam-ai` + Model Manager, `greencam-plugin` + Plugin Manager for macOS and plan adapters for every incompatibility. | user, 2026-12-26 |
| D5 | Review `greencam-core`, `greencam-gpu`, `greencam-ui` for anything needed to build and run on macOS. | user, 2026-12-26 |
| D6 | OS-specific UI code lives in a `greencam-io::shell` facade (feature `desktop-shell`) with compile-time conditional dispatch, not trait polymorphism (spec §2.2, §6). Delegated to the agent; the user reviews. | user (delegated), 2026-12-26 |
| D7 | One app-folder identity on every OS: `APP_DIRS_ID = ("com", "greencam", "GreenCam")` in `greencam-core`, also the bundle identifier `com.greencam.GreenCam` (spec §8.1). | user, 2026-12-26 |

## Open questions

| # | Question | Recommendation |
| :--- | :--- | :--- |
| H1 | Widen `cfg_scan_only_greencam_io` from `cfg(target_os` to every platform predicate (`unix`, `windows`, `target_family`)? Four test-only `cfg(unix)` sites exist outside `greencam-io`. | Yes, with an allowlist of those four sites (spec §10). |
| H2 | AVFoundation decodes MJPG before GreenCam sees the frame. Accept "raw NV12 at ingest" as the macOS capture class? | Yes; record the decode as unmeasured cost in AM-37 (spec §5.3). |

Plan Task 1 waits on both answers; Task 7 runs only if H1 is approved.

## Windows handoff

For the separate Windows review, not this plan:

* `symlink_escape_is_rejected` calls `std::os::unix::fs::symlink` without a `cfg(unix)` guard, so the
  `greencam-plugin` test target will not compile on Windows
  (`crates/greencam-plugin/src/manifest.rs:1959`).
* The Windows capture backend (`IMFSourceReader`) and the Windows rows of design doc §9.2 and
  `01-io-portability.md` §3–§4 are not started.
* Reusable from this plan: the OS-blind tests (`preview_demo_windows`, `host_capture_system_gate_p95`,
  `host_capture_total_active_p95`), the shell facade (no-op off macOS), the OS-aware installer report,
  and `APP_DIRS_ID` (Windows folders under `%LOCALAPPDATA%\greencam\GreenCam` and `%APPDATA%\greencam\GreenCam`, spec §8.1).

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`spec.md`](spec.md) | `spec` | Method and baseline, architecture rules, findings register, target layout, capture, desktop shell, runtime dependencies, adapters, UI fixes, seam scan, tests, compatible areas |
| [`plan.md`](plan.md) | `plan` | 18 tasks in 5 waves, dependency table, file-ownership map, per-task acceptance, risks, exit checklist |
| [`results.md`](results.md) | `research` | Measured macOS results, app launch, local gates, open manual checks, follow-ups |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — boundaries, `unsafe` rules, license rules, local gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §1, §3 (M8 row), §5 (spike 9.7-4).
3. [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md)
   §9 (host boundary), §9.7 item 4.
4. [`../../design/01-io-portability.md`](../../design/01-io-portability.md) §2–§4, §6, §7, §10.
5. [`spec.md`](spec.md) §2–§3, then the section your task cites; [`plan.md`](plan.md) §2–§3 before
   starting any task.

Upstream module specs:
[`../m1-linux-capture-ingest/spec.md`](../m1-linux-capture-ingest/spec.md),
[`../m3-linux-output-qa/spec.md`](../m3-linux-output-qa/spec.md),
[`../m5-desktop-ui/spec.md`](../m5-desktop-ui/spec.md),
[`../m6-ai-inference/spec.md`](../m6-ai-inference/spec.md),
[`../m5b-plugin-manager/spec.md`](../m5b-plugin-manager/spec.md).
