---
type: research
summary: Wave D Task 16 verification results, ui_delta benchmark measurements, exit gate pass counts, and pending 3-OS hardware visual QA checklist for the 2027 Quiet Broadcast Desk UI redesign
status: drafting
date: 2027-01-01
---

# 2027 UI Redesign — Verification & Benchmark Results

Specs: [`spec.md`](spec.md) §4 · Plan: [`plan.md`](plan.md) Task 16 · Index: [`README.md`](README.md) · Design tokens: [`../../DESIGN.md`](../../DESIGN.md)

## 1. Host

| Item | Value |
| :--- | :--- |
| OS | Linux `7.3.9-1-MANJARO` `x86_64` |
| Rust | `rustc 1.100.0 (0ef1bc386 2026-11-09)` |
| GPU (headless Vulkan) | `radv` (Vulkan warning emitted; `XDG_RUNTIME_DIR` unset in sandbox) |
| Scope | Headless benchmarks, lint, boundary, and integration exit gates; live 3-OS visual QA remains pending |

## 2. Benchmarks (`cargo bench -p greencam-ui --bench ui_delta`)

Measured on `target/release` via Criterion 100 samples. `ui_delta` is reported outside the system gate (`05 §9`); the pipeline total active frame time budget remains `p95 ≤ 11.5 ms`.

| Measurement | Median (ms) | p95 (ms) | Criterion 95% CI (µs) | Prior Linux Baseline | Status |
| :--- | ---: | ---: | :--- | :--- | :--- |
| `ui_delta/frame_boundary` (real `StudioShell`, 2 active layers + `build_view_model` + tessellation, 100 samples) | 0.167 | 0.420 | `[165.15, 165.94, 166.72]` | `0.078 / 0.090 ms`, CI `[75.561, 75.625, 75.697] µs` ([`ui-ux-remediation-plan.md`](../modules/m5-desktop-ui/ui-ux-remediation-plan.md), line 1180) | +90 µs vs prior Linux baseline; 1.4% of `11.5 ms` system budget |
| `ui_delta/slider_drag_frame_60hz` (active filter layer, 60 frames) | 0.019 | 0.333 | `[22.240, 22.288, 22.340]` | `0.017 / 0.258 ms`, CI `[30.854, 30.921, 30.993] µs` ([`ui-ux-remediation-plan.md`](../modules/m5-desktop-ui/ui-ux-remediation-plan.md), line 1181) | **0 re-syncs** (`sync_runs` steady); faster Criterion mean |

Notes:

* `ui_delta/frame_boundary` reported 6 Criterion outliers (`1` low mild, `2` high mild, `3` high severe); `ui_delta/slider_drag_frame_60hz` reported 5 outliers (`1` low severe, `2` high mild, `2` high severe).
* The prior macOS reference baseline in [`../modules/m10-macos-preview-window/results.md`](../modules/m10-macos-preview-window/results.md) (lines 69–70) recorded `0.106 ms` median / `0.130 ms` p95 (`ui_delta/frame_boundary`) and `0.178 ms` median / `0.193 ms` p95 (`slider_drag_frame_60hz`).
* The `+90 µs` headless `frame_boundary` increase reflects the 2.5D rounded-rect gradient meshes, shadows, and extra card/pill chrome; it remains well within the `p95 ≤ 11.5 ms` system gate. Full-pipeline `render_loop_alloc` and real-camera total active frame-time measurements remain part of hardware QA below.
* Benchmark ran immediately prior to the zero-behavior-change `gizmo_overlay` argument reduction in [`viewport.rs`](../../crates/greencam-ui/src/frontend/egui/panels/viewport.rs) that cleared `clippy::too_many_arguments`.

## 3. Exit Gate Verification

| Gate Command | Result | Notes |
| :--- | :--- | :--- |
| `cargo fmt --all -- --check` | PASS | Exit 0 |
| `cargo clippy --locked --all-targets --all-features -- -D warnings` | PASS | Exit 0 after removing redundant `palette` param from `gizmo_overlay` in `viewport.rs` (8/7 args → 7/7 args) |
| `cargo test -p greencam-ui --lib --no-default-features` | PASS (`201 passed; 0 failed; 1 ignored`) | Initial sandbox run: `196 passed; 5 failed` due to `CONNECT proxy failed: proxy server responded 400/400` on loopback mock HTTP servers; all 5 passed with `NO_PROXY=127.0.0.1,localhost` and proxy env vars cleared |
| `cargo test -p greencam-core --test cfg_and_abi_gates` | PASS (`8 passed; 0 failed; 0 ignored`) | Zero `#[cfg(target_os)]` outside `crates/greencam-io/` |
| `cargo test -p greencam-ui --test ui_boundary_scan` | PASS (`2 passed; 0 failed; 0 ignored`) | `app/` and `surface/` remain UI-framework-blind |
| `cargo test -p greencam-ui --test host_state_and_boundary_gates` | PASS (`13 passed; 0 failed; 0 ignored`) | `string_table_lint` covers flat `panels/*.rs` |
| `cargo test -p greencam-ui --test redesign_2027_gates` | PASS (`3 passed; 0 failed; 0 ignored`) | 54-cell `(Light/Dark) × a11y × size × scale` matrix, `AppearanceMode` Wire/live switch, `PreMultiplied`/`Opaque` selection |
| `cargo test -p greencam-ui --lib frontend::egui::panels::tests` | PASS (`38 passed; 0 failed; 0 ignored`) | Includes `BAR_HEIGHT = 32.0` and glyph coverage checks |
| `cargo test -p greencam-ui --lib frontend::egui::panels::viewport` | PASS (`14 passed; 0 failed; 0 ignored`) | Re-verified after `gizmo_overlay` clippy fix |
| `cargo test -p greencam-io --all-features` | PASS (`185 passed; 0 failed; 11 ignored`) | Lib: `175/0/1`; `capture_v4l2_1080p60`: `2/0/1`; `composable_layers_real_capture`: `4/0/1`; `latency_glass_to_glass`: `1/0/1`; `stalled_sink_no_deadlock`: `1/0/0`; `system_gate_framework_p95`: `1/0/2`; `system_gate_m4_plugins_p95`: `1/0/1`; hardware-only suites ignored; no `countme` flake observed |
| `python3 scripts/check-docs.py --strict` | PASS (`docs checked: 73 \| fail: 0 \| warn: 0`) | Verified after creating this file and updating `README.md` |

## 4. Known Follow-Up Items (Non-Blocking)

* **Inline download progress copy:** [`modals_models_setup.rs`](../../crates/greencam-ui/src/frontend/egui/panels/modals_models_setup.rs) (lines 1162–1164) retains inline `format!("Downloading… ...")` strings outside the `string_table_lint` failure set (flagged during Wave A+B review).
* **Full-workspace `test-launcher.py` & `rayloc scan --staged`:** Not run in this verification slice (no staged git changes or commit executed here).

## 5. Pending 3-OS Hardware Visual QA Checklist

Verify live builds against [`references/00-design-system.png`](references/00-design-system.png) through [`references/05-macos-ecosystem.png`](references/05-macos-ecosystem.png). All items below are **pending** hardware runs.

### macOS (26 Tahoe / Retina)

* [ ] Light & Dark parity against `01-main-studio-light.png` and `02-main-studio-dark-diagnostics.png` (toolbar alignment, `78 pt` traffic-light inset, transparent logo corners, typography weights)
* [ ] `NSVisualEffectView` vibrancy behind `chrome_glass` rails with opaque `16 pt` viewport margin and rounded `14 pt` `#000000` stage corners
* [ ] `Reduce Transparency` (solid `chrome_opaque`) and `Reduce Motion` (instant toggle/drag snap) toggled live via System Settings
* [ ] Empty toolbar dead-space drag and double-click zoom do not conflict with interactive pills
* [ ] Expanded AppKit menu bar (`Cmd+W` popup-safe, `Cmd+Q` dirty-Look Quit sheet) and `NSStatusItem` `NSMenu` Quick Look switching
* [ ] Native sheets (`03-sheets-plugin-giphy.png`, `04-sheets-models-onboarding.png`): Plugin Manager, GIPHY Search, AI Model Manager (`RVM GPL-3.0` manual import only), System Setup, Unsaved-Look Quit
* [ ] Compact `1024×768` split rail and M10 Clean Preview Window (`05-macos-ecosystem.png`)
* [ ] Real-camera total active frame time (`p95 ≤ 11.5 ms`) and zero steady-state render-loop allocations

### Windows 11

* [ ] DWM `DWMWA_USE_IMMERSIVE_DARK_MODE` and `DWMWA_SYSTEMBACKDROP_TYPE` (Mica titlebar/frame) match Light/Dark mode and fall back cleanly with `Reduce Transparency`
* [ ] Client area renders `chrome_opaque` cleanly over `Opaque` DXGI swapchain (`supports_vibrancy = false`)
* [ ] `AppsUseLightTheme`, `EnableTransparency`, and `SPI_GETCLIENTAREAANIMATION` sync on startup and theme change
* [ ] Visual parity across `1.0×`, `1.25×`, `1.5×`, and `2.0×` display scaling at `1024×768`, `1280×800`, and `1440×900`
* [ ] Tray menu Quick Look and Toggle Output items work cleanly
* [ ] Real-camera total active frame time (`p95 ≤ 11.5 ms`)

### Linux (Wayland & X11)

* [ ] `org.freedesktop.portal.Settings` (`color-scheme`, `enable-animations`) syncs with desktop preference and falls back cleanly when absent
* [ ] Visual parity in Light & Dark modes across `1.0×`, `1.25×`, `1.5×`, and `2.0×` fractional scaling (`01`, `02`, `03`, `04`, `05` references)
* [ ] `ksni` tray Quick Look and Toggle Output parity
* [ ] Orca screen-reader announcements on `segmented_tabs`, `pill_toggle`, `tactile_slider`, and Quit modal
* [ ] Real-camera + `v4l2loopback` total active frame time (`p95 ≤ 11.5 ms`)
