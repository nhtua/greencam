---
type: spec
summary: Implementation specification for M5 (decoupled greencam-ui app/surface/egui architecture, wgpu 31 renderer, PreviewSlot, AppRuntime, Undo/Look split, Diagnostics, and OPEN-UI-2/5/10 closures)
status: approved
date: 2026-12-19
---

# Spec: M5 — Desktop UI & Composable Layer Stack Editor (`greencam-ui`)

**Milestone:** M5 in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3.
**Owner crates:** `greencam-ui` (`crates/greencam-ui/`, new workspace library + binary crate wiring all pipeline crates), plus minimal additive extensions to `greencam-core` (`HostPlatform`), `greencam-io` (OS-blind host facade + `desktop` forwarding feature), and `greencam-gpu` (`PreviewSlot`, surface-compatible `GpuContext`, `generation`/`target_generation`, `reconfigure_capture`, structural-only `sync_pipelines` guard, and per-layer timestamp readback).
**Upstream authority:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§2, §4, §5, §6, §7, §8.1, §9.1–§9.6, §10 AM-2, AM-6, AM-9, AM-11, AM-19, AM-22, AM-28…AM-35), [`../../design/00-component-map.md`](../../design/00-component-map.md) (§1–§3), [`../../design/01-io-portability.md`](../../design/01-io-portability.md) (§5–§6, #7), [`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) (§1–§12), [`../../decisions/2026-12-18-virtual-camera-setup-helper.md`](../../decisions/2026-12-18-virtual-camera-setup-helper.md), [`../../../AGENTS.md`](../../../AGENTS.md).
**Companion specs:** [`ui-ux.md`](ui-ux.md) (visual tokens, layout, accessibility), [`plan.md`](plan.md) (ordered parallel implementation plan).

This specification is **implementation-ready** for downstream coding agents. It assumes **M0–M4** (`greencam-core`, `greencam-io`, `greencam-gpu`, `greencam-plugin`, and both proof plugins `tint-color.gcplug` and `image-sticker.gcplug`) are complete, preserves every frozen contract and crate boundary, and changes no §5 gate threshold (`AM-11`).

---

## 1. Objective & Scope

### Objective

Land GreenCam's desktop application (`greencam-ui`) with **strict separation between UI-framework-blind application/pipeline logic and the replaceable UI frontend**, delivering:

1. Live zero-copy GPU preview (`wgpu 31` engine-owned `Device`/`Surface`, `AM-29`) targeting capture arrival capped at 60 fps (shedding to 30 fps under system-gate pressure, 1 Hz unfocused/occluded) with zero per-frame bind-group creation and non-sRGB gamma-accurate presentation.
2. Composable Layer Stack editor (add/remove multi-instance `LayerInstance`s, drag-drop & keyboard reorder with zero shader recompile, enable/disable, per-layer cost badges, **~50-step Undo/Redo ring**, Look vs Device/View preference split, and explicit **Save / Save As / Revert** with `*` dirty state, `AM-30`, `AM-33`, `AM-35`).
3. Dynamic Inspector & direct on-preview manipulation generated generically from `greencam-plugin`'s `PluginManifest::params[]` (`slider`, `toggle`, `choice`, `color`, `vec2`, and host-resolved `file` asset picker, plus `MatteEdge`, scoped per `instance_id`) exercised against M4's `tint-color` and `image-sticker` proof plugins — with **zero `plugin_id` hardcoding** in `greencam-ui`.
4. I/O Bar, complete 7-state Host-State Remediation UX (`01` §6 / `05` §5 verbatim keyed strings, Copy-command affordance, Linux `NeedsSystemInstall` re-probe, shared backoff timer, degrade ladder, self-capture loopback filter), Diagnostics Drawer (300-frame rolling window, ≤ 4 Hz formatting, separate **UI Delta** line), and atomic TOML settings/Look persistence.
5. Closure of all four M5 open items (`06-roadmap.md` §6): **`OPEN-UI-2`**, **`OPEN-UI-5`**, **`OPEN-UI-10`**, and **`01` #7**.

### In scope (M5 deliverables)

1. **Decoupled 3-layer `greencam-ui` crate (`lib` + `[[bin]] name = "greencam"` gated on `required-features = ["frontend-egui"]`):**
   * `app/` — 100% UI-framework-blind application state machine (`AppController` returning typed `Vec<AppEffect>`), `PipelinePort` trait + `MockPipeline`, `UiCommand` / `UiViewModel` (`vm_revision: u64`) contract, `StrKey` / `StringTable` i18n, `PipelineSession`, TOML `SettingsStore`, and `DiagnosticsAggregator`. Compiles and passes all logic/state/persistence/i18n tests under `--no-default-features` with **zero `egui`, `winit`, or `rfd` linkage**.
   * `surface/` — `wgpu 31` window surface manager (`PreviewPresenter`), `PreviewCadenceGovernor`, `UiRendererBackend` & `UiFrontend` traits, and `AppRuntime` (owns the frame-tick orchestration, TDR detection, and cadence gating so frontends never re-implement runtime loops).
   * `frontend/egui/` (default Cargo feature `frontend-egui`) — thin `winit 0.30` + `egui 0.35` + `egui-winit 0.35` + safe-Rust `EguiWgpu31Renderer` (with CPU atlas shadow for TDR survival + 3 pre-bound `PreviewSlot` bind groups) + pure presentation panels reading `&UiViewModel` + `&StringTable` and emitting `Vec<UiCommand>`.
2. **Minimal additive workspace extensions (zero breaking changes to M0–M4):**
   * `greencam-core`: add OS-blind `HostPlatform` enum (`Linux`, `MacOs`, `Windows`, `Unknown`) in `seam.rs` and `ParamValue::File(Option<PathBuf>)` in `layer.rs` (`greencam-core` continues to link **zero** runtime dependencies).
   * `greencam-plugin` & `plugins/image-sticker.gcplug`: add `ParamDescriptor::File { name, index, extensions }` (`kind = "file"`, 0 WGSL uniform bytes) and `Copy` zero-alloc `OverlayAssetRef::{Bundled(usize), CustomFileParam(u32)}` in `OverlayEval`; add optional `custom_file` (`kind = "file"`, `["png", "jpg", "jpeg", "gif"]`) param to `plugins/image-sticker.gcplug/manifest.toml`.
   * `greencam-io`: add `host.rs` OS-blind facade (filtering GreenCam's own loopback node out of capture enumeration!) + forwarding `desktop` Cargo feature so `greencam-ui/Cargo.toml` carries zero per-OS stanzas (`9.7-4`).
   * `greencam-gpu`: add `PreviewSlot`, `GpuContext::new_with_instance_and_surface()` / `generation()` / `instance()` / `adapter()`, adapter-first `rebuild_headless()`, `RenderEngine::preview_view()` / `target_generation()` / `reconfigure_capture()` / `PipelineStructureKey` drag-sync guard / `cache_stats()` / `compositor_counters()`, and non-blocking per-layer GPU timestamp readback with `OPEN-UI-10` CPU fallback.
3. **Named M5 exit tests & gates (`06-roadmap.md` §3, `05` §10):**
   * `inspector_builds_from_fixture_manifest`
   * `composable_layer_reorder_save_revert`
   * `host_state_and_boundary_gates` (7×3 verbatim table, `PipelineConfig` immutability & coalescing, `MockCapture` state machine, `01` #7 pre-open flow, `ui_boundary_scan`, `string_table_lint`)
   * `ui_delta` (headless **UI CPU delta** + cadence test & criterion bench, plus `#[ignore]` windowed full GPU UI pass + `present()` delta)
   * `gpu_device_lost_ui_recovery` (`#[ignore]` live TDR rebuild + atlas re-upload + shader quarantine + Wayland fractional scaling).

### Explicitly out of scope for M5 (do NOT implement)

* **M5b Plugin Manager:** No remote GitHub/GitLab HTTPS downloads, no `ureq`/`rustls`/`zip`, no `installed.toml`, no hot-uninstall UI (`AM-35`).
* **M6 `greencam-ai`:** No `ort` dependency, no live ONNX matting/hands inference. Mask-dependent controls (`PersonCutout`/`Background Blur` add entries, `BackgroundOnly`/`ForegroundOnly` scope segments) appear clearly disabled in M5 (`"Requires AI Matting — available in M6"`).
* **M7 Tier-2 `wasmi` + `hands`:** No Wasm runtime or landmark overlay toggle.
* **M9/M10 Windows MF & macOS CMIO output backends:** Linux `v4l2loopback` / `PipeWire` + cross-platform `PreviewSink` / `MockCapture` are live; Windows/macOS host-state strings and UI flows are implemented and unit-tested against mock backends.
* **Polkit setup-helper binary & distro packaging (`2026-12-18-virtual-camera-setup-helper.md`):** M5 wires the troubleshooting disclosure, one-time browser-cache advisory toast, and the `vcam_setup_helper_available()` / `AppEffect::LaunchVcamSetupHelper` seam (`false` until packaged).
* **Post-1.0 scope:** Text rendering, `P1440`/`P2160`, plugin cryptographic signing, `SinkKind::Bridge` (`OPEN-UI-8`, M11).

---

## 2. Tech Stack, Dependency Research & `wgpu 31` Compatibility Ruling

### Critical Dependency Finding: `egui-wgpu` vs `wgpu 31` & MSRV `1.92`

Verified against `Cargo.lock` and crates.io (Dec 2026):

| Crate | Version | Underlying `wgpu` | MSRV | Verdict |
| :--- | :--- | :--- | :--- | :--- |
| `wgpu` (already locked) | `31.0.1` | `31.0.1` | `1.87` | **Keep** — powers M1–M4 `greencam-gpu` & `naga 31` |
| `egui-wgpu` | `0.35.0` | `wgpu 29` | `1.92` | **Incompatible type mismatch** (`wgpu 29::Device != wgpu 31::Device`) |
| `egui-wgpu` | `0.36` – `0.38` | `wgpu 30` | `1.95` | **Incompatible** (`wgpu 30 != 31` AND violates `AM-32` MSRV `1.92`; upstream tracking: `emilk/egui#9017`) |
| **`egui` + `egui-winit` + `winit` + in-house `EguiWgpu31Renderer`** | `0.35` / `0.35` / `0.30` | **`wgpu 31.0.1` directly** | **`1.92`** | **Selected** — zero `wgpu` duplication, zero MSRV bump, zero `unsafe`, ~600–900 LOC (or MIT/Apache port of `egui-wgpu::Renderer` preserving license header) |

**Decision (`ponytail` + `AM-29` + `AM-32`):** Depend on **`egui = "0.35"`**, **`egui-winit = "0.35"`**, and **`winit = "0.30"`** behind Cargo feature `frontend-egui`, and implement safe-Rust **`EguiWgpu31Renderer`** (~600–900 LOC, or vendored/ported from `egui-wgpu 0.35` `renderer.rs` under its MIT/Apache-2.0 license with original header) inside `crates/greencam-ui/src/frontend/egui/renderer.rs`. It renders directly on `greencam-gpu`'s `wgpu 31.0.1` `Device`/`Queue`, maintains a CPU shadow of `egui` atlas textures for TDR survival, and pre-binds all 3 `PreviewSlot` textures off the hot path.

### Full M5 Dependency Table (`crates/greencam-ui/Cargo.toml`)

| Dependency | Version / Features | Optional? | License | MSRV | Purpose & Justification |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `greencam-core`, `greencam-gpu`, `greencam-plugin` | workspace paths | No | Apache-2.0 | `1.92` | Workspace core, render, and Tier-1 plugin crates (`greencam-ai` joins at M6) |
| `greencam-io` | workspace path, `features = ["desktop"]` | No | Apache-2.0 | `1.92` | Forwarding `desktop` feature selects OS capture/output backends strictly inside `greencam-io` (zero OS stanzas in `greencam-ui/Cargo.toml`) |
| `wgpu` | `"31"` (locked `31.0.1`) | No | MIT OR Apache-2.0 | `1.87` | Shared engine `Surface`/`Device`/`Queue` in `surface/` and `EguiWgpu31Renderer` (0 new transitive crates) |
| `serde`, `toml` | `"1"`, `"1"` (locked) | No | MIT OR Apache-2.0 | ≤ `1.92` | Atomic TOML persistence for `settings.toml` and `presets/*.toml` (0 new transitive crates) |
| `directories` | `"6"` | No | MIT OR Apache-2.0 | ≤ `1.92` | Standard OS config/data directories (`05` §7) |
| `egui` | `"0.35"`, `default-features = false`, `features = ["default_fonts", "accesskit"]` | `frontend-egui` | MIT OR Apache-2.0 | `1.92` | Immediate-mode UI + AccessKit tree (`AM-32`) |
| `egui-winit` | `"0.35"`, `default-features = false`, `features = ["accesskit", "clipboard", "links", "wayland", "x11"]` | `frontend-egui` | MIT OR Apache-2.0 | `1.92` | `winit` event bridge, OS clipboard, Wayland fractional scaling (`OPEN-UI-5`), AccessKit |
| `winit` | `"0.30"` | `frontend-egui` | Apache-2.0 | ≤ `1.92` | Desktop window & event loop (`AM-29`, no `eframe`) |
| `rfd` | `"0.15"`, `default-features = false`, `features = ["xdg-portal"]` | `frontend-egui` | MIT | `1.92` | Native file/folder dialog for out-of-tree RVM directory picker (`05` §3; avoids `gtk3` system dependency) |
| `criterion` *(dev)* | `"0.7"` (locked) | dev-only | MIT OR Apache-2.0 | ≤ `1.92` | `ui_delta` benchmark (`05` §9, `06` §3) |

**Lockfile & PR dependency hygiene (`AGENTS.md`):**
* Only `wgpu`, `serde`, and `toml` add 0 transitive crates; `directories`, `winit`, `egui-winit` (`accesskit`/clipboard), and `rfd` (`xdg-portal` → `ashpd`/`zbus`) add new permissive transitive crates. Task 1's coordinator step must run `cargo fetch` / lock `Cargo.lock` (with network access before sandboxed wave agents start) and verify zero GPL/AGPL crates enter the lockfile.
* `crates/greencam-ui` inherits `[workspace.lints]` (`unsafe_code = "forbid"`).
* **Zero `target_os` rule (`9.7-4`):** No `target_os` conditional compilation of any form (`cfg(target_os` OR `cfg(all(target_os`) may appear outside `crates/greencam-io/`. Any test fixture inside `crates/greencam-ui/tests/` referencing the banned substring builds it via `concat!` (matching `cfg_and_abi_gates.rs`).
* **Zero UI-framework leakage:** Zero `egui`, `egui_winit`, `winit`, or `rfd` imports inside `crates/greencam-ui/src/app/` or `crates/greencam-ui/src/surface/`, enforced from Task 1 by BOTH `cargo test -p greencam-ui --no-default-features` AND `ui_boundary_scan`.

---

## 3. Decoupled Architecture: Splitting UI Technology from Logic & Pipeline

### Unidirectional Data Flow (UDF) & Replaceability Seam

```text
┌───────────────────────────────────────────────────────────────────────────────┐
│  frontend/<toolkit>/  (e.g. frontend/egui/, Cargo feature `frontend-egui`)    │
│  • winit window + input + theme + panels (pure presentation)                  │
│  • EguiWgpu31Renderer impl UiRendererBackend + EguiFrontend impl UiFrontend   │
│  • ZERO PipelineConfig mutation, ZERO Capture/Output/RenderEngine calls,      │
│    ZERO std::fs calls, ZERO inline user-facing strings, ZERO tick-loop logic  │
│      reads &UiViewModel + &StringTable  ▲        │ returns (Vec<UiCommand>,   │
│      executes &[AppEffect]              │        │          PaintOutput)      │
└─────────────────────────────────────────┼────────┼────────────────────────────┘
                                          │        ▼
┌─────────────────────────────────────────┴─────────────────────────────────────┐
│  surface/  (wgpu 31 Runtime, Surface & Cadence — ZERO egui/winit types)       │
│  • AppRuntime: owns frame-tick order (render -> optional UI -> poll),         │
│    TDR generation check, cadence gating, and effect dispatch                  │
│  • PreviewPresenter: wgpu::Surface<'static>, non-sRGB format, CurrentSurface- │
│    Texture handling, Mailbox/AutoNoVsync present, 3 PreviewSlot bind groups   │
│  • PreviewCadenceGovernor: 60 fps cap -> 30 fps gate shed -> 1 Hz idle        │
└─────────────────────────────────────────┬─────────────────────────────────────┘
                                          │ AppController + PipelinePort
                                          ▼
┌───────────────────────────────────────────────────────────────────────────────┐
│  app/  (100% UI-framework-blind — compiles with `--no-default-features`)      │
│  • AppController::apply(UiCommand) -> Vec<AppEffect>, vm_revision: u64        │
│    Look draft vs Device/View prefs, ~50-step Undo/Redo ring, slider coalescer │
│  • PipelinePort trait + MockPipeline + PipelineSession (Capture/Render/Output │
│    threads, OutputCmd channel, StatusSnapshot lock-free mailbox)              │
│  • SettingsStore (atomic TOML), StringTable (keyed i18n), DiagnosticsAggr.    │
└───────────────────────────────────────────────────────────────────────────────┘
```

### Replaceability Guarantee (Honest Scope)

* **`app/` is 100% UI-technology-agnostic:** Reusable without modification by **any** frontend (`egui`, `iced`, `slint`, `gpui`, Tauri/webview, or headless CLI/tests).
* **`surface/` (`AppRuntime` + `PreviewPresenter` + `UiRendererBackend`) is reusable by any `wgpu 31`-compatible toolkit** that renders into a caller-supplied `wgpu::CommandEncoder` and `wgpu::TextureView`. Swapping to a non-`wgpu-31` frontend (e.g., an external toolkit pinning its own `wgpu` major version, or a software/webview shell) replaces `frontend/` and adapts only the thin presentation glue in `surface/` while touching **zero lines** of `app/`, `greencam-core`, `greencam-io`, `greencam-gpu`, or `greencam-plugin`.

---

## 4. Commands

All commands run from the workspace root:

```sh
# Format & lint gates
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings

# Compile-time proof that app/ & surface/ have ZERO egui/winit/rfd dependency
cargo test -p greencam-ui --no-default-features

# Full workspace headless unit + integration tests
cargo test --workspace

# Named M5 exit tests (headless, all OS)
cargo test -p greencam-ui --no-default-features --test inspector_builds_from_fixture_manifest
cargo test -p greencam-ui --test composable_layer_reorder_save_revert
cargo test -p greencam-ui --test host_state_and_boundary_gates
cargo test -p greencam-ui --test ui_delta

# UI CPU delta benchmark (reported on its own line outside system gate, 05 §9)
cargo bench -p greencam-ui --bench ui_delta

# Existing M0–M4 regression gates
cargo test -p greencam-core --test cfg_and_abi_gates
cargo test -p greencam-gpu --test render_loop_alloc
cargo test -p greencam-gpu --test composable_layers
cargo test -p greencam-gpu --test device_lost_recovery_quarantine
cargo test -p greencam-plugin --test fixture_declarative_proof_plugins

# Launch desktop UI (mock capture fallback or real webcam)
cargo run -p greencam-ui --bin greencam -- --mock
cargo run -p greencam-ui --bin greencam

# Hardware / windowed #[ignore] tests (full GPU UI pass delta + TDR + Wayland + v4l2loopback)
# Setup: sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
cargo test -p greencam-ui --test gpu_device_lost_ui_recovery -- --ignored --nocapture

# Doc & secret gates
python3 scripts/check-docs.py --strict
rayloc scan --staged
```

---

## 5. Project Structure

```text
Cargo.toml                                               # Add "crates/greencam-ui" to [workspace] members

crates/greencam-core/src/
├── layer.rs                                             # Add ParamValue::File(Option<PathBuf>) (std::path::PathBuf, zero new deps)
└── seam.rs                                              # Add OS-blind HostPlatform enum (Linux | MacOs | Windows | Unknown)

crates/greencam-plugin/src/
├── manifest.rs                                          # Add ParamDescriptor::File { name, index, extensions } (`kind = "file"`, validated ASCII extensions)
└── uniform.rs                                           # 0-byte uniform slot for File params; add Copy OverlayAssetRef::{Bundled, CustomFileParam} on OverlayEval

plugins/image-sticker.gcplug/
└── manifest.toml                                        # Add optional `custom_file` (`kind = "file"`, extensions = ["png", "jpg", "jpeg", "gif"]) param

crates/greencam-io/
├── Cargo.toml                                           # Add forwarding `desktop` feature (enables backend-linux on Linux)
└── src/
    ├── lib.rs                                           # Export host facade symbols
    └── host.rs                                          # OS-blind facade + self-capture loopback filter

crates/greencam-gpu/src/
├── ingest/mod.rs                                        # GpuContext::new_with_instance_and_surface, generation(), adapter-first rebuild_headless(), instance(), adapter()
├── compositor/
│   ├── mod.rs                                           # PreviewSlot, LayerTimingSample, TimingSource, 2-slot MAP_READ timestamp ring (Arc signals, dynamic query_count/2)
│   └── frame_loop.rs                                    # Record per-pass query spans + PreviewSlot (zero create_*, zero alloc)
└── recovery.rs                                          # RenderTickOutcome / PreviewSlot, preview_view(), target_generation(), reconfigure_capture(), PipelineStructureKey guard, counters/cache_stats

crates/greencam-ui/
├── Cargo.toml                                           # lib + [[bin]] name="greencam" required-features=["frontend-egui"] + [[bench]] ui_delta harness=false
├── benches/
│   └── ui_delta.rs                                      # Criterion benchmark: UI CPU delta (egui run + tessellate + VM rebuild) & slider-drag sync cost
├── src/
│   ├── lib.rs                                           # Public exports: app, surface, #[cfg(feature = "frontend-egui")] frontend
│   ├── main.rs                                          # Thin CLI entrypoint (--mock, --plugins-dir, --config-dir) delegating to EguiAppRunner
│   ├── app/                                             # === LAYER 1: 100% UI-FRAMEWORK-BLIND ===
│   │   ├── mod.rs                                       # Re-exports
│   │   ├── keys.rs                                      # StrKey enum (defined in Task 1 to break DAG circularity)
│   │   ├── command.rs                                   # UiCommand enum + QuitChoice + LookAction
│   │   ├── effect.rs                                    # AppEffect enum returned by AppController::apply()
│   │   ├── view_model.rs                                # Immutable UiViewModel (vm_revision: u64) + WidgetSpec (incl. FilePicker) + ViewportGizmo + LayerRowView + DiagnosticsView + HostBannerView
│   │   ├── viewport_math.rs                             # UI-agnostic ViewportGizmo hit-test, mirror-aware preview<->output rect math, and corner-resize clamping
│   │   ├── port.rs                                      # PipelinePort trait + StatusSnapshot + OutputCmd + MockPipeline (defined in Task 1)
│   │   ├── i18n.rs                                      # Keyed StringTable (verbatim 01 §6 / 05 §5 strings + command extractor + troubleshooting copy)
│   │   ├── retry.rs                                     # Shared SinkRetryTimer (2s fixed macOS / Linux NeedsSystemInstall probe; 2s->5s->15s capped backoff)
│   │   ├── persistence.rs                               # SettingsStore (Device/View settings.toml + Look presets/*.toml, atomic write, corrupt/drift/missing handling)
│   │   ├── diagnostics.rs                               # 300-frame rolling StageHistogram, <=4 Hz formatter, OPEN-UI-10 cost resolver + A/B Measure delta, UI CPU delta
│   │   ├── controller.rs                                # AppController (apply -> Vec<AppEffect>, Look/Prefs split, ~50-step Undo/Redo, slider coalescer, 01 #7 pre-open UX)
│   │   └── pipeline.rs                                  # PipelineSession impl PipelinePort (Capture thread + EventLoop wakeup hook, Render tick, OutputCmd thread, skip readback on Preview)
│   ├── surface/                                         # === LAYER 2: WGPU 31 RUNTIME, SURFACE & CADENCE ===
│   │   ├── mod.rs                                       # UiRendererBackend + UiFrontend traits, SurfaceFrameOutcome, FrameInput
│   │   ├── cadence.rs                                   # PreviewCadenceGovernor (60 fps -> 30 fps gate shed w/ hysteresis -> 1 Hz unfocused/occluded)
│   │   ├── presenter.rs                                 # PreviewPresenter (non-sRGB Surface, CurrentSurfaceTexture table, Mailbox/AutoNoVsync, 3 PreviewSlot bind groups, TDR sync)
│   │   └── runtime.rs                                   # AppRuntime (headless-testable tick loop: flush -> PipelineSession::tick -> TDR check -> cadence -> UiFrontend::run -> present)
│   └── frontend/                                        # === LAYER 3: REPLACEABLE WGPU-31 UI FRONTEND ===
│       ├── mod.rs
│       └── egui/
│           ├── mod.rs                                   # EguiAppRunner + EguiFrontend impl UiFrontend
│           ├── theme.rs                                 # ui-ux.md §1 Studio Dark tokens + WCAG contrast-ratio self-tests
│           ├── renderer.rs                              # EguiWgpu31Renderer (~600-900 LOC safe wgpu 31 + CPU atlas shadow for TDR + 3 PreviewSlot bind groups + golden color test)
│           ├── shaders/
│           │   └── egui_ui.wgsl                         # Gamma-space egui mesh + raw-sample preview shader (per-draw horizontal mirror UV flip)
│           ├── window.rs                                # winit 0.30 ApplicationHandler (hidden-window AccessKit init, EventLoopProxy wake, Wayland scale_factor, rfd)
│           └── panels/
│               ├── mod.rs                               # Responsive shell (>=1440 / 1280 / 1024 / <1024), F6 & Cmd/Ctrl+1..5, Escape, Hold `\`, Undo/Redo toasts
│               ├── io_bar.rs                            # Slim 48px Top I/O Bar + Camera & Output popover + unified Start CTA & tally
│               ├── host_banner.rs                       # Inline I/O Remediation Sub-Row (subject chip, Copy, Check again, Command failed?, 2-phase TDR) + one-time browser toast
│               ├── layer_stack.rs                       # Layers & Look Rail (Look bar, 2-line rows, roving tabindex, WAI-ARIA + pointer drag, ⋯ menu, Measure Δ, 1-click empty starters)
│               ├── viewport.rs                          # Dedicated 28px Viewport Toolbar + zero-copy video well + divergent mirror caption + vector guides
│               ├── inspector.rs                         # Dynamic Inspector (Layer + Plugin sections, Advanced disclosure, unified sticker mini-canvas, MatteEdge, micro-interactions)
│               ├── diagnostics.rs                       # 28px gate strip (clickable Over) + collapsible Drawer (tabs <1440, 3 cols >=1440)
│               └── modals.rs                            # Unsaved-Look Quit confirmation dialog ("N unsaved changes")
└── tests/
    ├── ui_boundary_scan.rs                              # Landed in Task 1: enforces zero egui/winit/rfd imports in app/ & surface/
    ├── inspector_builds_from_fixture_manifest.rs        # Named M5 exit test (--no-default-features compatible)
    ├── composable_layer_reorder_save_revert.rs          # Named M5 exit test (multi-instance, 0 recompile, Undo/Redo, Look vs Prefs, Save/Revert/reload)
    ├── host_state_and_boundary_gates.rs                 # 7x3 verbatim table, PipelineConfig immutability/coalescing, MockCapture 7-state machine, string_table_lint, 01 #7
    ├── ui_delta.rs                                      # Named M5 exit test: cadence 60->30->1 Hz + headless UI CPU delta measurement
    └── gpu_device_lost_ui_recovery.rs                   # #[ignore] windowed TDR + atlas re-upload + shader quarantine + full GPU UI pass delta + Wayland scaling
```

---

## 6. Detailed Module & Contract Specifications

### 6.1 `greencam-core` & `greencam-io` Minimal Facade Extensions

#### A. `greencam-core/src/{seam.rs, layer.rs}` & `greencam-plugin` Generic File-Param Contract

```rust
/// OS-blind platform discriminator returned by `greencam-io::current_platform()` so
/// downstream crates (`greencam-ui`) select OS-specific remediation keys without
/// carrying any `target_os` cfg (`9.7-4`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum HostPlatform {
    Linux,
    MacOs,
    Windows,
    Unknown,
}

// In crates/greencam-core/src/layer.rs (additive variant, zero new deps):
// ParamValue::File(Option<std::path::PathBuf>)
```

* **`greencam-plugin` generic `file` parameter (`manifest.rs`, `uniform.rs`):**
  * `ParamDescriptor::File { name: String, index: u32, #[serde(default = "default_image_extensions")] extensions: Vec<String> }` (`kind = "file"`). Validates `1..=16` lowercase ASCII alphanumeric extensions (`1..=8` chars each, e.g., `["png", "jpg", "jpeg", "gif"]`).
  * **Zero WGSL uniform cost:** `ParamLayout` skips `ParamDescriptor::File` (0 uniform bytes; shaders never see OS paths).
  * **Zero-alloc overlay dispatch:** `OverlayEval` adds `pub asset_source: OverlayAssetRef` (`#[derive(Clone, Copy, Debug, Eq, PartialEq)] pub enum OverlayAssetRef { Bundled(usize), CustomFileParam(u32) }`), keeping `eval_overlay_layer()` `Copy` and zero-allocation. When a `file` param holds `ParamValue::File(Some(_))`, `asset_source` resolves to `CustomFileParam(index)` (falling back to `Bundled(asset_index)` when `None`).
  * `plugins/image-sticker.gcplug/manifest.toml` adds optional `custom_file` (`kind = "file"`, `index = 5`, `extensions = ["png", "jpg", "jpeg", "gif"]`), preserving all existing M4 bundled-asset tests unchanged.

#### B. `greencam-io/src/host.rs` & `Cargo.toml`

* Add `desktop = []` feature in `crates/greencam-io/Cargo.toml` (with `[target.'cfg(target_os = "linux")'.dependencies]` or platform feature forwarding for `backend-linux` so `greencam-ui` enables `greencam-io = { path = "../greencam-io", features = ["desktop"] }` with zero OS stanzas).
* Expose `CaptureDeviceInfo`, `OutputSinkDescriptor`, `current_platform()`, `enumerate_capture_devices()`, `enumerate_output_sinks()`, `probe_capture_permission()`, `open_capture()`, `create_output_sink()`, and `vcam_setup_helper_available() -> bool` (`false` in M5).
* **Self-capture loopback filter:** `enumerate_capture_devices()` filters out any V4L2 node whose `driver == "v4l2 loopback"` (or whose path matches the active GreenCam virtual camera output node) so users can never create an infinite self-capture feedback loop.
* `enumerate_output_sinks()` always puts `"preview"` (`SinkKind::Preview`, `available: true`, `SinkState::Ready`) at index `0`, followed by detected or install-needed platform sinks (`"v4l2loopback"`, optional `"pipewire"`).

### 6.2 `greencam-gpu` Surface, `PreviewSlot`, Reconfigure, Sync Guard & Timestamps

1. **Surface-compatible `GpuContext` & `generation()` (`ingest/mod.rs`):**
   * `GpuContext::new_with_instance_and_surface(instance: wgpu::Instance, surface: &wgpu::Surface<'_>) -> Result<Self, GpuInitError>` — passes `compatible_surface: Some(surface)` in `RequestAdapterOptions` (HighPerformance → LowPower fallback), initializes `generation: u64 = 1`, probes `TIMESTAMP_QUERY`, and registers `set_device_lost_callback`.
   * **Adapter-first TDR rebuild (`ponytail`):** `GpuContext::rebuild_headless(&mut self)` tries `Self::request_device(&self.adapter)` on the **existing surface-compatible adapter first** (falling back to `Self::request_adapter(&self.instance)` only if that fails) and increments `self.generation += 1`. Because a `wgpu::Surface` belongs to the `Instance` (not the `Device`), this eliminates unreachable `rebuild_for_surface` / `recover_from_device_lost_for_surface` duplication!
   * Expose `pub fn generation(&self) -> u64`, `pub fn instance(&self) -> &wgpu::Instance`, and `pub fn adapter(&self) -> &wgpu::Adapter`.
2. **`PreviewSlot`, `target_generation()`, `reconfigure_capture()` & Structural Sync Guard (`compositor/mod.rs`, `recovery.rs`):**
   * Add `#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)] pub enum PreviewSlot { CameraBase = 0, TargetA = 1, TargetB = 2 }`.
   * Add `pub preview_slot: PreviewSlot` to `CompositorFrame<'a>` (`frame_loop.rs` sets `CameraBase` on zero-pass passthrough, `TargetA` on `targets[0]`, `TargetB` on `targets[1]`).
   * Add `RenderEngine::preview_view(&self, slot: PreviewSlot) -> Option<&wgpu::TextureView>` (`&self`, never holds `&mut self`!) and `RenderEngine::target_generation(&self) -> u64` (incremented whenever `camera_base` or `targets[0..2]` are allocated/recreated on startup, `reconfigure_capture`, `output_preset` change, or TDR rebuild).
   * Add `RenderEngine::reconfigure_capture(&mut self, width: u32, height: u32, max_frame_bytes: usize) -> Result<CaptureIngestWriter, IngestError>`: rebuilds `IngestPipeline` on the active device, sets `need_sync = true`, bumps `target_generation`, and returns the fresh `CaptureIngestWriter` for handoff to the Capture Thread.
   * **Structural-only `sync_pipelines` guard:** Replace `self.last_sync.as_ref() != Some(config)` (which cloned `Vec<LayerInstance>` and re-synced on every 60 Hz slider drag!) with a compact `PipelineStructureKey` comparing only structural fields (`output_preset`, `aspect_mode`, `mirror_output`, `matte_edge.band()`, and per-layer `(instance_id, plugin_id, kind, enabled, scope, blend, scale)`). Changes to `params`, `opacity`, `mirror_preview`, `model_id`, or `model_input` skip `sync_pipelines` with **0 allocations and 0 pipeline cache misses**!
   * Forward `RenderEngine::cache_stats() -> Option<PipelineCacheStats>` and `RenderEngine::compositor_counters() -> Option<RenderCounters>`.
3. **Per-layer GPU timestamps & `OPEN-UI-10` fallback (`compositor/mod.rs`, `frame_loop.rs`, `recovery.rs`):**
   * Define `pub struct LayerTimingSample { pub instance_id: u64, pub gpu_ns: u32, pub passes: u16 }`, `pub struct FrameGpuTimings { pub layers: Vec<LayerTimingSample>, pub unattributed_ns: u32 }`, and `pub enum TimingSource { GpuTimestampQuery, CpuWallClockFallback }`.
   * In `TimestampState` (`compositor/mod.rs`, off the hot path — **never inside `frame_loop.rs`**): allocate a 2-slot `MAP_READ | COPY_DST` readback ring with pre-allocated `Arc<AtomicBool>` map-completion signals (matching `output/ring.rs`'s zero-alloc pattern) and pass-span buffers sized dynamically from `(query_count / 2) as usize` (handling multi-pass blur/scaled filters cleanly, never hardcoded `32`).
   * Attribution rules: base blit and `MatteEdge` passes accrue to `unattributed_ns`; consecutive batched `Overlay` passes split their measured GPU pass duration evenly across the batched `instance_id`s.
   * After `queue.submit` + `device.poll(PollType::Poll)`, `poll_layer_timings()` converts completed ticks via `wgpu::Queue::get_timestamp_period()`, stores results in a pre-allocated `[LayerTimingSample; 32]` buffer, and unmaps.
   * When `!supports_timestamp_queries()` (`OPEN-UI-10`): `timing_source()` returns `TimingSource::CpuWallClockFallback`. `DiagnosticsAggregator` distributes the `StageId::Composite` CPU wall-clock median weighted by each enabled layer's pass count (styled as dashed `~X.X ms`), complemented by the per-layer **`Measure Δ`** A/B toggle (~30 frames off vs on) so low-tier GPU users can still pinpoint exact per-layer cost!

### 6.3 `app/` Core: `PipelinePort`, `AppEffect`, Look vs Prefs Split, Undo Ring & `OPEN-UI-2`

* **Task-1 foundation interfaces (`app/keys.rs`, `app/effect.rs`, `app/port.rs`, `app/viewport_math.rs`):**
  * `StrKey` enum lives in `app/keys.rs` (zero circularity between `view_model.rs` and `i18n.rs`).
  * `AppController::apply(&mut self, cmd: UiCommand) -> Vec<AppEffect>` returns typed side effects executed by the shell/runtime (`CopyToClipboard(String)`, `OpenRvmDirPicker`, `OpenPluginFilePicker { instance_id, param_name, extensions }`, `QuitNow`, `LaunchVcamSetupHelper`, `ReconfigureCapture(CaptureReq)`, `SendOutputCmd(OutputCmd)`, `UnquarantineShader(String)`). Frontends (e.g., `egui` via `rfd`, or any future UI toolkit via its native dialog) execute `OpenPluginFilePicker` off-frame-tick and feed back `UiCommand::SetLayerParam { instance_id, name, value: ParamValue::File(Some(path)) }`.
  * **Plugin- & UI-decoupled on-preview manipulation (`ViewportGizmo` + `app::viewport_math`):** Any enabled layer whose manifest declares paired `position` + `size` `vec2` params generically emits a `ViewportGizmo { instance_id, label, selected, rect: [f32; 4], min_pos, max_pos, min_size, max_size, aspect_locked, pos_param_name, size_param_name }` inside `UiViewModel.viewport.gizmos` (zero `plugin_id` hardcoding!). Pure framework-blind helpers in `app::viewport_math` compute foreground-first `hit_test_gizmos()`, mirror-aware `output_rect_to_preview()` / `preview_rect_to_output()`, and aspect-locked/clamped `apply_gizmo_drag(handle: GizmoHandle, delta_output, unlock_aspect)`. Frontends draw vector handles over the video rect and emit `UiCommand::SelectLayer` / `UiCommand::UpdateLayerRect { instance_id, pos_param, pos, size_param, size, dragging }` (coalescing drags to `≤ 1` snapshot/frame and `1` Undo step on `dragging == false`) and `UiCommand::SetGizmoAspectLock`.
  * `pub trait PipelinePort`: `publish_config(&mut self, cfg: Arc<PipelineConfig>)`, `reconfigure_capture(&mut self, req: CaptureReq)`, `send_output_cmd(&mut self, cmd: OutputCmd)`, `unquarantine_shader(&mut self, plugin_id: &str)`, `poll_status(&mut self) -> StatusSnapshot`, `tick_render(&mut self) -> Result<RenderTickOutcome, RenderError>`. Implemented by `PipelineSession` (live) and `MockPipeline` (headless deterministic tests).
* **Look Draft vs Device/View Preferences & ~50-step Undo/Redo Ring:**
  * `LookDraft { layers: Vec<LayerInstance>, matte_edge: MatteEdge, mirror_output: bool }` is the dirty-tracked state (with NaN-safe `f32` equality via `to_bits` after clamping, and `next_instance_id = max(loaded ids) + 1` on Look load).
  * `DeviceViewPrefs` (camera ID, capture mode/FPS, `output_preset`, `aspect_mode`, `mirror_preview`, `sink_id`, `model_id`, `model_input`, `rvm_weights_dir`, `ui_scale`, `diagnostics_open`, rail widths, `browser_advisory_seen`) apply immediately, persist off-cadence to `settings.toml`, and **never** set `dirty = true`.
  * `undo_stack` / `redo_stack` (capped at 50 entries) store immutable `Arc<PipelineConfig>` snapshots; continuous slider/pad drags coalesce into **1 undo step** on pointer release (`DragEnd`) and **≤ 1 `Arc<PipelineConfig>` publish per frame boundary** (`flush_frame_boundary()`, `OPEN-UI-2`).
  * `"Default"` Look is read-only (`SaveLook` redirects to `OpenSaveAs`). `LoadLook`, `RevertLook`, `ResetLayerDefaults`, and `ResetAllDefaults` push onto the Undo ring and emit an inline undo toast.
  * `UiViewModel` carries `vm_revision: u64`; `AppController::build_view_model()` rebuilds only when `vm_revision` advances or the ≤ 4 Hz diagnostics timer fires.

### 6.4 `app::i18n`, `app::retry` & `app::persistence`

* **`StringTable` (`05` §5, §8, §10):** Holds all `7 × 3` `(SinkState, Option<DeniedBy>, HostPlatform)` verbatim strings byte-for-byte from [`../../design/01-io-portability.md`](../../design/01-io-portability.md) §6 / [`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) §5, plus `extract_copyable_command()`, Linux `"Command failed?"` troubleshooting keys, and all UI labels.
* **`string_table_lint` exact scan contract:** Scans `crates/greencam-ui/src/frontend/egui/panels/*.rs` and rejects literal string arguments passed to user-facing `egui` calls (`label`, `button`, `small_button`, `selectable_label`, `checkbox`, `radio_value`, `heading`, `strong`, `small`, `monospace`, `on_hover_text`, `RichText::new`, `Window::new`, `ComboBox::from_label`), while explicitly allowlisting non-displayed identifier/formatting calls (`Id::new`, `id_salt`, `ComboBox::from_id_salt`, `ScrollArea::id_salt`, `format!` numeric unit masks).
* **`SinkRetryTimer` (`05` §5):** Fixed `2 s` interval for macOS `ProducerNotConnected` and Linux `NeedsSystemInstall` auto-reprobe (plus immediate re-probe on window focus regain or `"Check again"`), exponential `2 s → 5 s → 15 s` capped for `DeviceBusy`/`DeviceLost`, cancelable via `UiCommand::StopRetrying`, reset on `Ready`.
* **`SettingsStore` (`05` §7, `AM-35`):** `directories::ProjectDirs::from("io", "greencam", "greencam")` (overridable via `--config-dir`), background atomic `tmp + sync_all + rename` writes, corrupt TOML fallback + UI notice, Look Rename/Delete, schema-drift `DefaultsReset`, and absent-plugin `MissingPlugin` placeholder.

### 6.5 `app::pipeline` — Threading, `OutputCmd` & Preview-Only Readback Skip

* **Capture Thread:** Runs `greencam_io::open_capture` with `CancelHandle` for non-blocking shutdown/reopen, writes latest frame into `CaptureIngestWriter` (swapped via a handoff channel after `reconfigure_capture`), and invokes an injected wake closure (`Box<dyn Fn() + Send + Sync>`, bound to `winit::EventLoopProxy::send_event(AppUserEvent::FrameReady)` in windowed mode or no-op in headless tests!) so Render wakes on capture arrival even when the window is occluded.
* **Render Thread (Main, Single GPU Submitter, `AM-29`):** `PipelineSession::tick_render()` runs on the main thread: builds stack-local `[LayerFrameInput<'_>; 32]` from `PluginHost::prepare_frame()`, calls `RenderEngine::render_frame()`, and returns an **owned** `RenderTickOutcome { preview_slot, width, height, passthrough, render_passes_executed, ping_pong_swaps, device_generation, target_generation }`.
* **Off-hot-path custom plugin asset cache (`ParamValue::File`):** When `publish_config` delivers a `LayerInstance` with `ParamValue::File(Some(path))`, `PipelineSession` validates regular-file status and supported extension (`png`/`jpg`/`jpeg`/`gif`), requests decoding via `TextureManager::request_asset(AssetSource::{PngFile, JpegFile, GifFile})` (enforcing existing 32 MiB/plugin & 256 MiB/process VRAM budgets and `GpuDeviceLost` disk re-decode), and caches `(instance_id, PathBuf) → overlay_slot: u32` off the hot path. During `tick_render()`, `OverlayAssetRef::CustomFileParam` resolves strictly via that pre-built slot map (zero disk I/O, zero allocations); missing/oversized files report an inline `LayerAssetWarning` in `StatusSnapshot` and fall back to the bundled asset cleanly.
* **Preview-only readback optimization:** While no virtual camera sink is active (`Preview` only), `RenderEngine` does **not** attach `OutputReadbackRing` (zero wasted WGSL pack passes and zero PCIe readback!). Attaching/detaching the readback ring happens strictly on `OutputCmd::Start` / `OutputCmd::Stop` transitions!
* **Output Thread:** Drains `OutputReadbackReader` into `OutputRouter` and processes `OutputCmd::{Start(sink_id, layout), Stop, Retry}` off the UI thread (building a fresh `create_output_sink` + `OutputRouter` on Retry/Start since `OutputRouter` drops degraded primaries), publishing state changes into a lock-free `StatusSnapshot` mailbox read by the UI without mutex contention.

### 6.6 `surface/` — `AppRuntime`, `PreviewPresenter` & `wgpu 31` Surface Contract

* **Startup & drop order (exact):**
  1. `winit` `resumed`: create `Arc<Window>` initially **hidden** (`with_visible(false)`) so `egui-winit`'s AccessKit adapter initializes cleanly before first show.
  2. Create `wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(Box::new(event_loop.owned_display_handle())))`.
  3. Create `wgpu::Surface<'static>` from `Arc::clone(&window)`.
  4. Initialize `GpuContext::new_with_instance_and_surface(instance, &surface)` → `RenderEngine` → `PipelineSession`.
  5. Initialize `PreviewPresenter` (storing cloned `Device`, `Queue`, `device_generation`, `target_generation`, non-sRGB `SurfaceConfiguration`, and `PresentMode::Mailbox → AutoNoVsync → Fifo`) and `EguiWgpu31Renderer`.
  6. Initialize `egui_winit::State` (AccessKit binds while hidden), then call `window.set_visible(true)` and spawn Capture/Output threads.
  7. **Drop order:** Drop `PreviewPresenter` (`wgpu::Surface<'static>`) strictly **before** dropping `Arc<Window>`.
* **Color pipeline (non-sRGB surface):** `PreviewPresenter` picks the first format in `surface.get_capabilities(adapter).formats` where `!fmt.is_srgb()` (`Bgra8Unorm` or `Rgba8Unorm`). `greencam-gpu` outputs sRGB-encoded `Rgba8Unorm` bytes and `egui` blends in gamma space — sampling raw and writing straight out produces bit-accurate sRGB without double-encoding!
* **Submit model (`AM-29`, single submitter thread):** Tick 1 runs `RenderEngine::render_frame()` (1 submit: ingest + matte + composite + optional vcam pack/readback). Tick 2 runs **only when `PreviewCadenceGovernor` allows a UI repaint and the window is not occluded**: acquires surface texture, runs `UiFrontend::run()`, encodes UI pass on a second `CommandEncoder`, submits (`≤ 2` submits/frame on preview ticks, `1` submit on shed/unfocused ticks, all from the Render+UI main thread), and calls `present()`. Virtual camera output never waits on UI layout!
* **Exact `wgpu 31` `Surface::get_current_texture()` handling (`CurrentSurfaceTexture` enum):**

| `CurrentSurfaceTexture` Variant | Presenter Action | Pipeline Impact |
| :--- | :--- | :--- |
| `Success(tex)` | Encode UI pass, submit, `tex.present()` | Normal preview |
| `Suboptimal(tex)` | Encode UI pass, submit, `tex.present()`, mark `needs_reconfigure = true` | Reconfigures next tick |
| `Outdated` | `surface.configure(&device, &config)`, skip UI pass this tick | Pipeline unaffected |
| `Timeout` \| `Validation` | Skip UI pass this tick, increment `preview_frames_dropped` | Pipeline unaffected |
| `Occluded` | Skip UI pass, notify `PreviewCadenceGovernor` → `Idle1Hz` | Pipeline unaffected |
| `Lost` | Recreate `Surface<'static>` via `instance.create_surface(Arc::clone(&window))` + `configure()`, skip UI pass | Pipeline unaffected |

* **TDR recovery sync inside `AppRuntime`:** When `PipelineSession::tick_render()` returns `Err(RenderError::DeviceLost(_))` (or `device_generation` changed), `AppRuntime` skips UI rendering for that dropped frame, updates `PreviewPresenter`'s cloned `Device`/`Queue`, calls `surface.configure(&new_device, &config)`, calls `backend.rebuild_on_device_lost(&new_device, &new_queue, surface_format)` (re-uploading the CPU shadow of `egui`'s font/image atlas!), and rebinds all 3 `PreviewSlot` bind groups via `backend.bind_external_texture(slot, view)`!
* **Wayland fractional scaling (`OPEN-UI-5`):** Surface configures in physical pixels `(w.max(1), h.max(1))`. Scissor rects compute `min = floor(logical_min * scale)`, `max = ceil(logical_max * scale)`, clamped strictly to `0..surface_w` / `0..surface_h`, skipping any draw call whose clamped rect has zero width or height. `scale_factor` multiplies by user `ui_scale` (`1.0..=2.0`) for UI chrome while the preview texture stays at native `OutputPreset` resolution.
* **`01` #7 (Win32 Insider 26340.x camera prompt UX):** `AppController` calls `greencam_io::probe_capture_permission()` before opening; `Unknown` publishes a non-blocking advisory strip while opening off the UI callback; `Denied(Consent)` surfaces the verbatim Windows Settings string immediately without hot-looping.

---

## 7. Open-Item Settlement Table (`06-roadmap.md` §6)

| ID | Open Challenge | M5 Resolution | Verification |
| :--- | :--- | :--- | :--- |
| **`OPEN-UI-2`** | `PipelineConfig` field schema & coalescing window | Render fields stay frozen in `greencam_core::PipelineConfig`; Look vs Device/View prefs split cleanly; continuous drags coalesce to `≤ 1 Arc<PipelineConfig>` publish/frame and `1` Undo step (§6.3) | `host_state_and_boundary_gates` (immutability + coalescing tests) |
| **`OPEN-UI-5`** | `egui` fractional-scaling behaviour on Wayland | Physical-pixel surface config + `floor`/`ceil` clamped scissor rects skipping zero-area rects (`1.0`, `1.25`, `1.5`, `2.0`, odd dimensions) + native-res preview texture (§6.6) | `renderer` scissor-clamp unit tests + `#[ignore]` Wayland `1.25×/1.5×` smoke test |
| **`OPEN-UI-10`** | Diagnostics histogram window & `TIMESTAMP_QUERY` fallback | 300-frame rolling window folded at ≤ 4 Hz; 2-slot GPU timestamp readback (`query_count / 2`, `Arc` signals, `unattributed_ns`, even overlay-batch split) + CPU fallback + per-layer `Measure Δ` A/B helper (§6.2) | `diagnostics` rolling-window & fallback unit tests |
| **`01` #7** | Win32 Insider 26340.x per-app camera prompt UX | Pre-open `PermissionState::Unknown` non-blocking advisory + off-callback open + exact `Denied(Consent)` remediation (§6.6) | §8 host-state gate suite (pre-open camera access test) |

---

## 8. Test & Verification Strategy (`05` §10, `06` §3–§4)

| Test Target | Scope | Assertions |
| :--- | :--- | :--- |
| `ui_boundary_scan` *(lands in Task 1)* | Headless, all OS | Fails if `crates/greencam-ui/src/{app,surface}/**/*.rs` imports `egui`, `egui_winit`, `winit`, or `rfd`. |
| `inspector_builds_from_fixture_manifest` *(named M5 exit test)* | Headless, all OS (`--no-default-features`!) | Loads `plugins/{tint-color,image-sticker}.gcplug`, verifies all 6 widget kinds (`color`, `slider`, `choice`, `vec2` unified rect, `toggle`, `file` picker) + `MatteEdge` + generic `ViewportGizmo` generation + `viewport_math` mirror-aware drag/resize/hit-test, per-`instance_id` isolation across 2 instances, out-of-range clamping/drop defense, and disabled M6-only mask controls. |
| `composable_layer_reorder_save_revert` *(named M5 exit test)* | Headless, all OS | Multi-instance `image-sticker` + `tint-color`, live reorder through `RenderEngine` asserting `pipeline_cache_misses == 0` AND 60 Hz slider drag asserting `0` `sync_pipelines` re-runs, Look vs Device/View dirty split, ~50-step Undo/Redo (incl. undoable Revert & LoadLook toast), read-only `Default`, atomic Save/SaveAs/Rename/Delete/reload (corrupt, schema-drift, missing-plugin), and GPU + CPU-fallback cost badges. |
| `host_state_and_boundary_gates` | Headless, all OS | (1) `7 × 3` verbatim `SinkState` string match + `extract_copyable_command()`; (2) `PipelineConfig` `Arc` immutability + drag coalescing; (3) `MockCapture` 7-state machine → degrade to `Preview` → recovery with `≥ 2 s` retry gaps + `StopRetrying`; (4) `string_table_lint` over `panels/*.rs` (with `Id::new`/`id_salt` allowlist); (5) `01` #7 pre-open flow; (6) self-capture loopback filter test. |
| `ui_delta` *(named M5 exit test + bench)* | Headless (`UI CPU delta`) + bench | Verifies `PreviewCadenceGovernor` (60 → 30 fps gate shed w/ hysteresis → 1 Hz unfocused/occluded; pipeline never sheds) and measures headless **UI CPU delta** (`egui` run + tessellate + `build_view_model`) + slider-drag sync cost on its own line outside system gate. |
| `gpu_device_lost_ui_recovery` (`#[ignore]`) | Windowed / real GPU | Simulates `GpuDeviceLost` → verifies `PreviewPresenter` reconfigures surface, `EguiWgpu31Renderer` re-uploads CPU atlas shadow (zero blank text!), rebinds 3 `PreviewSlot`s, quarantines `tint-color` (`Trapped (TDR)`), restores on `UnquarantineShader`; measures full **windowed GPU UI pass + `present()` delta**; verifies golden non-sRGB preview pixel round-trip, `v4l2loopback` coexistence, and Wayland `1.25×/1.5×` scaling. |

---

## 9. Boundaries (`AGENTS.md` + `spec-driven-development`)

* **Always:** Keep `app/` and `surface/` free of `egui`/`winit`/`rfd`; keep `greencam-ui` free of `target_os` cfg and `unsafe`; keep every user-facing string in `StringTable`; keep WCAG AA contrast tests passing in `theme.rs`; run `cargo fmt`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `cargo test -p greencam-ui --no-default-features`, `cargo test --workspace`, `python3 scripts/check-docs.py --strict`, and `rayloc scan --staged`.
* **Ask first:** Any workspace MSRV bump above `1.92`, any change to frozen `greencam-core` traits or §5 budget rows, any GPL/AGPL dependency, or amending approved `01`/`05` docs (e.g., unifying `card_label="GreenCam"`).
* **Never:** Use `eframe` (`AM-29`); duplicate `wgpu` major versions; add `serde` to `greencam-core`; create bind groups per frame; encode old-device commands after TDR; execute privileged shell commands from the app; add UI delta to the §5 system gate; silently drop user Look edits without Undo.
