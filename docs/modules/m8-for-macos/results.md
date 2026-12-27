---
type: research
summary: Measured M8 macOS results — capture, system gates, preview demo, AI execution providers, compositor bench, app launch, local gates, and open manual checks and follow-ups
status: drafting
date: 2026-12-26
---

# M8 Results — macOS

Machine: MacBook Pro, Apple M4 Max, built-in "MacBook Pro Camera" (1080p NV12). The Elgato was not
connected. Tasks: [`plan.md`](plan.md). Findings: [`spec.md`](spec.md).

## 1. Hardware tests (release, `#[ignore]` tests run by hand)

| Test | Result |
| :--- | :--- |
| `capture_avfoundation_1080p` | poll copy median 0.10 ms, p95 0.35 ms; latest frame wins; worst close 35 ms |
| `preview_demo_macos` | 1920x1080 NV12, 600 frames; delivery latency median 0.15 / p95 0.30 ms; interval median 31.6 / p95 37.8 ms; 0 dropped wakes |
| `host_capture_system_gate_p95` | capture 0.80/1.00, composite 1.95/2.55, output 0.05/0.05, total median 2.70 / p95 3.45 ms — PASS (≤ 11.5 ms) |
| `host_capture_total_active_p95`, PP-HumanSegV2-Lite (CoreML NN) | total 0.35/0.45 ms, inference 22.4/27.0 ms — PASS |
| `host_capture_total_active_p95`, PP-MattingV2 (WebGPU) | total 0.70/2.00 ms — PASS |
| M6 `system_gate_total_active_p95` | total 0.40/0.45 ms — PASS |

## 2. AI execution providers (Task 12)

| Model | Provider | Median |
| :--- | :--- | :--- |
| PP-HumanSegV2-Lite | CoreML NeuralNetwork | 10–15 ms |
| PP-MattingV2 | WebGPU | 16–18 ms |
| BEN3 | CoreML | 355–369 ms; cold session 62.9 s, warm 16.8 s |

## 3. Compositor bench (Task 3, GPU-1)

Timestamps resolve after the frame completes. 5-layer composite median 1.15–1.2 ms before,
0.85 ms after. 10-layer composite median 0.85 ms, p95 1.30 ms.

## 4. App launch

`scripts/macos-dev-app.sh` builds `target/GreenCam.app` (release). `open target/GreenCam.app`
started the app and it was still running after 10 s. Since Task 16b, startup builds the session on
the mock device when camera access is not yet determined, and opens the camera on the Capture
Thread. A camera that fails to open shows a named state; the app does not exit.

## 5. Local gates on `feat/m8-macos-preview`

`cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`,
`cargo test --workspace` (0 failures), `python3 scripts/check-docs.py` (0 fail), and
`rayloc scan --staged` (CLEAN) all passed. Linux was not compiled (no cross toolchain on this Mac).

## 6. Manual checks not yet run

* Finder launch: the TCC prompt names GreenCam; allowing it switches the preview to the camera.
* Cmd+Q with an unsaved Look shows the modal.
* The three file pickers; Cmd+C and Cmd+V in a text field.
* Dependencies Installer run, Re-check, and no freeze after install; matting starts without
  `ORT_DYLIB_PATH`.
* Window size across relaunch.
* Optional: Elgato unplug gives `DeviceLost`; window moves between displays.

## 7. Follow-ups

* AI-8: no CPU thread-count override.
* The modal-open dependency diagnose still runs on the UI thread.
* Windows: `python3_path()` returns `None`, so model conversions fail there.
* The working-directory `scripts/` candidate is checked before the app bundle's Resources.
* Linux compile verification of this branch.
