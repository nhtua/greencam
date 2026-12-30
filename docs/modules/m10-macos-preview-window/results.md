---
type: research
summary: M10 real-macOS QA status, verified host details, headless gate results, and remaining hardware and performance gaps
status: drafting
date: 2026-12-29
---

# M10 — macOS Preview Window Results

Tasks: [`plan.md`](plan.md) · Specification: [`spec.md`](spec.md) · Index: [`README.md`](README.md) ·
Hardware seam: [`../../../crates/greencam-ui/tests/preview_window_hardware.rs`](../../../crates/greencam-ui/tests/preview_window_hardware.rs)

## 1. Host

| Item | Value |
| :--- | :--- |
| OS | macOS 27.2.1 (Build 26B131) |
| Architecture | arm64 |
| GPU | Apple M4 Max, 40-core, Metal 4 |
| Display | Built-in Liquid Retina XDR, 3456 × 2234, main display |
| Rust | `rustc 1.99.0 (b940084d7 2026-09-28)` |
| Camera and consumer permissions | Not collected; real-camera and Window Capture QA remains required |

## 2. Headless verification

The following checks passed on 2026-12-29 in this worktree:

| Check | Result |
| :--- | :--- |
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | PASS |
| `cargo test --workspace` | PASS, including dual-presenter TDR recovery and macOS shell tests |
| `cargo test -p greencam-core --test cfg_and_abi_gates cfg_scan_only_greencam_io -- --exact` | PASS |
| `cargo test -p greencam-ui --test preview_window_blit --test ui_boundary_scan` | PASS |
| `cargo test -p greencam-ui --test preview_window_hardware --no-run` | PASS; compile only, test remains ignored |
| `cargo test -p greencam-ui --no-default-features --lib --tests` | PASS |
| `cargo test -p greencam-io --features backend-macos,desktop-shell --lib shell -- --test-threads=1` | PASS; 7 tests |
| `python3 scripts/check-docs.py --strict` | PASS; 68 documents, 0 failures, 0 warnings |

These are headless/mock results. They do not establish real Window Capture behavior, AppKit
key-window behavior, hardware TDR recovery, or frame-time compliance.

## 3. Real-macOS QA

| Area | Status |
| :--- | :--- |
| Real-surface GPU blit smoke | Ignored test added; not run |
| Finder-launched `GreenCam.app` and Screen Recording permission | Not run |
| OBS, Zoom, Google Meet, Microsoft Teams, and Discord Window Capture / Share Window | Not run; record per consumer |
| Focus, occlusion, minimization, resize/maximize, mirror/Compare, and resolution changes | Not run on real windows |
| TDR recovery with both presenters | Not run on real hardware |
| Close, popup-only Cmd+W, and Cmd+Q with a dirty Look | Not run on real AppKit windows |

Run the ignored seam with:

```text
cargo test -p greencam-ui --test preview_window_hardware -- --ignored --nocapture --test-threads=1
```

The test comment contains the exact Finder app-bundle launch and Screen Recording setup. A pass of
that smoke test alone is not a consumer-matrix or shell-behavior pass.

## 4. Performance and benchmarks

| Measurement | Median (ms) | p95 (ms) | Status |
| :--- | ---: | ---: | :--- |
| Pre-Task 4 UI delta baseline | 0.086 | 0.114 | Recorded baseline |
| Pre-Task 4 slider-drag baseline | 0.168 | 0.189 | Recorded baseline |
| Current headless UI delta (`ui_delta` bench) | 0.106 | 0.130 | Measured; not popup-specific |
| Current headless slider drag (`ui_delta` bench) | 0.178 | 0.193 | Measured; not popup-specific |
| After-popup UI delta | Not measured | Not measured | Required on real windows |
| After-popup system gate | Not measured | Not measured | Required; existing §5/AM-25 limits unchanged |

`cargo bench -p greencam-ui --bench ui_delta` completed with the two headless measurements above.
Criterion reported a statistically significant `ui_delta/frame_boundary` regression (+13.262%)
against its immediately stored baseline; the slider-drag benchmark reported no significant change.
These are headless observations, not popup-specific or system-gate results. No full-workspace
after-popup `cargo bench` result is claimed. A previous full benchmark attempt hit the existing
`readback_ring_1080p` stall, so the full benchmark comparison remains an open gate. Render-loop
allocation delta was `0` in the pre-Task 4 baseline; popup-specific allocation and real-window
median/p95 measurements are still required.

## 5. Remaining gaps

* Run the real-macOS surface smoke and the complete consumer/manual matrix, then replace this pending
  record with observed host, permission, and outcome details.
* Measure popup UI delta and the existing system gate with median and p95, compare `cargo bench` with
  the recorded baseline, and report any over-budget result without re-baselining the gate.
* Verify real AppKit Cmd+W/Cmd+Q routing and dual-window TDR recovery on hardware.
* Keep the signed/notarized CMIO path and spike 9.7-1 deferred to M10b; this document does not close
  either item.
