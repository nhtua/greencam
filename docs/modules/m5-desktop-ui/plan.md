---
type: plan
summary: Dependency-ordered TDD implementation plan, 15 atomic tasks across 4 parallel waves, checkpoints, and exit gates for M5 (greencam-ui desktop studio)
status: approved
date: 2026-12-19
---

# Implementation Plan: M5 — Desktop UI & Composable Layer Stack Editor (`greencam-ui`)

**Specs:** [`spec.md`](spec.md) · [`ui-ux.md`](ui-ux.md) · **Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 · **Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

This plan decomposes M5 into **15 atomic, dependency-ordered tasks** (`Task 1`, `2`, `3a`, `3b`, `4`, `5`, `6`, `7`, `8a`, `8b`, `9`, `10`, `11`, `12`, `13`) across **4 parallel waves**. Task 1 freezes every cross-module contract (`HostPlatform`, `StrKey`, `UiCommand`, `AppEffect`, `UiViewModel`, `PipelinePort` + `MockPipeline`), locks `Cargo.lock`, and lands `ui_boundary_scan` on day one so downstream parallel agents work on strictly disjoint files with zero DAG circularity. Each task follows TDD (red → green → refactor under `ponytail`) and maps to **one Conventional Commit**.

---

## 2. Architecture Decisions

1. **Strict 3-layer UI decoupling (`--no-default-features` + `ui_boundary_scan` from Task 1):** `app/` (state machine, Undo ring, Look vs Device/View prefs, persistence, i18n, diagnostics, `PipelineSession`) and `surface/` (`AppRuntime`, `PreviewPresenter`, `PreviewCadenceGovernor`) import zero `egui`/`winit`/`rfd` types. `[[bin]] name = "greencam"` carries `required-features = ["frontend-egui"]` so `cargo test -p greencam-ui --no-default-features` compiles and proves framework independence.
2. **In-house safe `EguiWgpu31Renderer` + non-sRGB surface (`AM-29`, `AM-32`):** Budgeted at ~600–900 LOC (or MIT/Apache port of `egui-wgpu 0.35` `renderer.rs` preserving its license header) on `greencam-gpu`'s locked `wgpu 31.0.1` + MSRV `1.92`. Uses non-sRGB surface format (`!fmt.is_srgb()`, matching `Rgba8Unorm` sRGB compositor output and gamma-space `egui`), a CPU shadow map for incremental `TexturesDelta` TDR re-upload, and **3 pre-bound `PreviewSlot` bind groups** (zero per-frame bind-group creation).
3. **Owned tick outcome & non-blocking VCam loop:** `RenderEngine::render_frame` stays 1 submit for ingest + matte + composite + optional vcam readback; the optional UI pass submits on preview ticks only (`≤ 2` submits/frame from the single Render+UI thread). `PipelineSession::tick_render()` returns an owned `RenderTickOutcome` carrying `PreviewSlot`, avoiding `&mut RenderEngine` borrow locks. Capture Thread wakes `winit` via `EventLoopProxy`; Preview-only mode skips `attach_output` readback completely.
4. **Adapter-first TDR recovery & structural drag sync:** `GpuContext::rebuild_headless()` retries `request_device` on the existing surface-compatible adapter first and bumps `generation`. `RenderEngine` checks a lightweight `PipelineStructureKey` so 60 Hz slider drags never clone `PipelineConfig` or re-run `sync_pipelines`.

---

## 3. Dependency Graph & Parallelization Map

```text
Task 1 (Foundation: core HostPlatform + ParamValue::File + plugin ParamDescriptor::File/OverlayAssetRef
        + image-sticker custom_file + io desktop feature + greencam-ui Cargo.toml/Cargo.lock
        + module stubs + app/{keys,command,effect,view_model,port} + tests/ui_boundary_scan.rs)
   │
   ├──► Task 2  (io: host.rs OS-blind facade + self-capture loopback filter)                  [Wave A — parallel]
   ├──► Task 3a (gpu: surface GpuContext, generation, PreviewSlot, reconfigure_capture, guard)[Wave A — parallel]
   ├──► Task 3b (gpu: 2-slot MAP_READ per-layer timestamps, Arc signals, unattributed_ns)     [Wave A — parallel]
   ├──► Task 4  (ui/app: i18n StringTable + SinkRetryTimer + atomic TOML SettingsStore)       [Wave A — parallel]
   └──► Task 5  (ui/app+surface: DiagnosticsAggregator + viewport_math + CadenceGovernor)     [Wave A — parallel]
           │
           ├── (after 1, 4, 5)    ──► Task 6  (ui/app: AppController + Undo/Look + inspector test) [Wave B — parallel]
           ├── (after 2, 3a, 3b, 5) ► Task 7  (ui/app: PipelineSession + OutputCmd + Preview skip) [Wave B — parallel]
           ├── (after 1, 3a, 5)   ──► Task 8a (ui/surface: PreviewPresenter + AppRuntime)          [Wave B — parallel]
           └── (after 1, 3a)      ──► Task 8b (ui/egui: WCAG theme + EguiWgpu31Renderer + shadow)  [Wave B — parallel]
                                         │
                                         ├── (after 4, 6, 8b) ──► Task 9  (panels: io_bar, host_banner, viewport, modals)  [Wave C — parallel]
                                         └── (after 4, 6, 8b) ──► Task 10 (panels: layer_stack, inspector, diagnostics)    [Wave C — parallel]
                                                                     │
                                                                     ├── (after 7, 8a, 8b, 9, 10) ─► Task 11 (shell, winit window, AccessKit, main.rs) [Wave D]
                                                                     ├── (after 6, 7, 9, 10)      ─► Task 12 (reorder/save/revert + boundary/i18n tests) [Wave D]
                                                                     └── (after 11, 12)           ─► Task 13 (ui_delta test/bench + TDR #[ignore] + gates)
```

### Multi-Agent Parallel Execution Guide

* **Sequential Foundation (Coordinator Network Step):** **Task 1** adds `greencam-ui` + `greencam-io` `desktop` feature and resolves `Cargo.lock` (coordinator runs `cargo fetch` if worker sandboxes lack network), freezes `StrKey`/`UiCommand`/`AppEffect`/`UiViewModel`/`PipelinePort`/`MockPipeline`, creates empty module stubs, and lands `tests/ui_boundary_scan.rs`. Zero `Cargo.lock` or `mod.rs` collisions occur in any later wave!
* **Parallel Wave A (up to 5 agents after Task 1):** **Tasks 2, 3a, 3b, 4, 5** touch disjoint files (note: Tasks 3a & 3b both touch `greencam-gpu` — 3a owns `ingest/mod.rs` + `recovery.rs` + `PreviewSlot`, 3b owns `TimestampState` readback in `compositor/mod.rs` + `frame_loop.rs`; run 3b right after 3a if sharing one worktree, or in separate worktrees with clean non-overlapping hunks).
* **Parallel Wave B (up to 4 agents after Wave A):** **Tasks 6, 7, 8a, 8b** work on strictly disjoint source files (`app/controller.rs`, `app/pipeline.rs`, `surface/{mod,presenter,runtime}.rs`, `frontend/egui/{theme,renderer,shaders/egui_ui.wgsl}`).
* **Parallel Wave C (2 agents after Wave B):** **Tasks 9 and 10** build disjoint `panels/*.rs` modules against the frozen `UiViewModel` + `StringTable` + `theme`.
* **Parallel Wave D (2 agents after Wave C):** **Tasks 11 and 12** run concurrently; **Task 13** closes `ui_delta`, `gpu_device_lost_ui_recovery`, and runs all final M5 verification gates.

---

## 4. Ordered Task Breakdown

### Phase 1: Foundation Contracts, Lockfile & Boundary Gate

#### Task 1: Add `HostPlatform`, `greencam-io` `desktop` feature, `greencam-ui` scaffold, frozen contracts, and `ui_boundary_scan`

* **Commit prefix:** `feat(ui):`
* **Dependencies:** None
* **Description:**
  1. Add OS-blind `HostPlatform { Linux, MacOs, Windows, Unknown }` to `crates/greencam-core/src/seam.rs`, add `ParamValue::File(Option<PathBuf>)` to `crates/greencam-core/src/layer.rs` (zero new deps in `greencam-core`), and re-export in `lib.rs`.
  2. Extend `crates/greencam-plugin/src/{manifest.rs, uniform.rs}` with generic `ParamDescriptor::File { name, index, extensions }` (`kind = "file"`, 0 WGSL uniform bytes) and `Copy` zero-alloc `OverlayAssetRef::{Bundled(usize), CustomFileParam(u32)}` on `OverlayEval`; add optional `custom_file` (`kind = "file"`, `["png", "jpg", "jpeg", "gif"]`) to `plugins/image-sticker.gcplug/manifest.toml` (all existing M4 tests stay green).
  3. Add forwarding `desktop` feature to `crates/greencam-io/Cargo.toml` enabling Linux capture/output backends on Linux targets so `greencam-ui` has zero OS-specific Cargo stanzas.
  4. Add `"crates/greencam-ui"` to root `Cargo.toml` `[workspace] members`. Create `crates/greencam-ui/Cargo.toml`: `lib` + `[[bin]] name = "greencam" required-features = ["frontend-egui"]` + `[[bench]] name = "ui_delta" harness = false`, default feature `frontend-egui` gating `egui 0.35`, `egui-winit 0.35`, `winit 0.30`, `rfd = { version = "0.15", default-features = false, features = ["xdg-portal"] }`, non-optional `greencam-{core,gpu,plugin}`, `greencam-io` (`features = ["desktop"]`), `wgpu 31`, `serde`, `toml`, `directories 6`, dev-dep `criterion 0.7`. Run `cargo fetch` / update `Cargo.lock` once and audit all new transitive licenses (zero GPL/AGPL).
  5. Create `src/lib.rs`, empty stub files for all planned submodules (incl. `app/viewport_math.rs`), and stub `src/main.rs` + `benches/ui_delta.rs`.
  6. Freeze `src/app/{keys.rs, command.rs, effect.rs, view_model.rs, port.rs}` (`StrKey`, `UiCommand` incl. `RequestLayerFilePick`/`UpdateLayerRect`/`SetGizmoAspectLock`, `AppEffect` incl. `OpenPluginFilePicker`, `UiViewModel` with `vm_revision: u64`, `WidgetSpec::FilePicker`, `ViewportGizmo`, `PipelinePort`, `StatusSnapshot`, `OutputCmd`, `RenderTickOutcome`, `MockPipeline`).
  7. Land `crates/greencam-ui/tests/ui_boundary_scan.rs` failing if `src/{app,surface}/**/*.rs` imports `egui`, `egui_winit`, `winit`, or `rfd`.
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-ui --no-default-features --test ui_boundary_scan` compiles and passes (`[[bin]]` skipped cleanly via `required-features`).
  * [ ] `cargo check -p greencam-ui --all-features` passes; `Cargo.lock` has exactly one `wgpu` version (`31.0.1`) and zero GPL/AGPL crates.
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates` passes.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features`
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `Cargo.toml`, `Cargo.lock`, `crates/greencam-core/src/{layer.rs,seam.rs,lib.rs}`, `crates/greencam-plugin/src/{manifest.rs,uniform.rs}`, `plugins/image-sticker.gcplug/manifest.toml`, `crates/greencam-io/Cargo.toml`, `crates/greencam-ui/Cargo.toml`, `crates/greencam-ui/src/{lib.rs,main.rs,app/mod.rs,app/keys.rs,app/command.rs,app/effect.rs,app/view_model.rs,app/port.rs}`, `crates/greencam-ui/tests/ui_boundary_scan.rs` *(plus empty stubs)*
* **Estimated scope:** M

#### Checkpoint 1: Foundation, Lockfile & Boundary Gate Frozen (after Task 1)

* [ ] Both `--no-default-features` and `--all-features` build cleanly under MSRV `1.92`
* [ ] `ui_boundary_scan` and `cfg_scan_only_greencam_io` pass before any parallel wave begins

---

### Phase 2: Platform Facade, GPU Extensions, i18n, Persistence & Diagnostics (Parallel Wave A)

#### Task 2: Implement OS-blind host facade and self-capture loopback filter in `greencam-io`

* **Commit prefix:** `feat(io):`
* **Dependencies:** Task 1 *(parallel with Tasks 3a, 3b, 4, 5)*
* **Description:** Implement `crates/greencam-io/src/host.rs` and export from `crates/greencam-io/src/lib.rs` per [`spec.md`](spec.md) §6.1B: `CaptureDeviceInfo`, `OutputSinkDescriptor`, `current_platform()`, `enumerate_capture_devices()` (**filtering out `v4l2 loopback` / GreenCam's own output node to prevent self-capture feedback loops**), `enumerate_output_sinks()` (always `"preview"` first; Linux lists `"v4l2loopback"` live or `NeedsSystemInstall(V4L2LOOPBACK_REMEDIATION)` + optional `"pipewire"`), `probe_capture_permission()`, `open_capture()` (`"mock"` + Linux V4L2), `create_output_sink()`, and `vcam_setup_helper_available() -> bool` (`false` in M5).
* **Acceptance criteria:**
  * [ ] Unit tests prove loopback capture filtering excludes virtual camera nodes, `enumerate_output_sinks()` always puts `SinkKind::Preview` first as `Ready`, `"mock"` capture opens on all OSes, and `cfg_scan_only_greencam_io` stays green.
* **Verification:**
  * [ ] `cargo test -p greencam-io --all-features`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-io/src/host.rs`, `crates/greencam-io/src/lib.rs`
* **Estimated scope:** S (2 files)

#### Task 3a: Add surface-compatible `GpuContext`, `PreviewSlot`, `reconfigure_capture`, and structural sync guard in `greencam-gpu`

* **Commit prefix:** `feat(gpu):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 4, 5; precedes Task 3b if sharing a single worktree)*
* **Description:** Extend `greencam-gpu` per [`spec.md`](spec.md) §6.2 (items 1–2):
  1. `ingest/mod.rs`: add `GpuContext::new_with_instance_and_surface(instance, surface)`, `generation() -> u64`, `instance()`, `adapter()`, and update `rebuild_headless()` to retry `request_device` on the **existing surface-compatible adapter first** (fallback to `request_adapter` only on failure) while incrementing `generation`.
  2. `compositor/mod.rs` & `frame_loop.rs`: add `PreviewSlot { CameraBase = 0, TargetA = 1, TargetB = 2 }`, attach `pub preview_slot: PreviewSlot` to `CompositorFrame<'a>`, and expose `target_generation()` / `preview_view(slot)`.
  3. `recovery.rs`: expose `RenderEngine::preview_view(slot)`, `target_generation()`, `reconfigure_capture(w, h, max_bytes) -> Result<CaptureIngestWriter, IngestError>`, `cache_stats()`, `compositor_counters()`, and replace `last_sync != Some(config)` with a lightweight `PipelineStructureKey` guard so 60 Hz slider drags (`params`, `opacity`, `mirror_preview`, `model_id`) perform **0 clones and 0 `sync_pipelines` re-runs**!
* **Acceptance criteria:**
  * [ ] All M2–M4 `greencam-gpu` tests pass unchanged (`render_loop_alloc`, `composable_layers`, `device_lost_recovery_quarantine`, `output_pack_ring`).
  * [ ] New tests prove `PreviewSlot` tracks passthrough/`TargetA`/`TargetB`, `generation()` increments on TDR rebuild, `reconfigure_capture()` bumps `target_generation()`, and modifying layer `params`/`opacity`/`mirror_preview` triggers **0** `sync_pipelines` calls.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-gpu/src/ingest/mod.rs`, `crates/greencam-gpu/src/compositor/mod.rs`, `crates/greencam-gpu/src/compositor/frame_loop.rs`, `crates/greencam-gpu/src/recovery.rs`
* **Estimated scope:** M (4 files)

#### Task 3b: Add non-blocking 2-slot per-layer GPU timestamp readback and `OPEN-UI-10` fallback in `greencam-gpu`

* **Commit prefix:** `feat(gpu):`
* **Dependencies:** Task 3a *(off critical path for Wave B Tasks 6, 8a, 8b)*
* **Description:** Extend `TimestampState` in `crates/greencam-gpu/src/compositor/mod.rs` (keeping `frame_loop.rs` 100% `create_*`-free!) and `recovery.rs` per [`spec.md`](spec.md) §6.2 (item 3):
  * Pre-allocate a 2-slot `MAP_READ | COPY_DST` timestamp readback ring with pre-allocated `Arc<AtomicBool>` map signals (reusing `output/ring.rs`'s zero-alloc pattern) and pass-span arrays sized from `(query_count / 2) as usize`.
  * Record per-pass `(Option<u64> instance_id, start_q, end_q)` in `FrameState`; attribute base blit + `MatteEdge` to `unattributed_ns`; split batched `Overlay` pass duration evenly across batched `instance_id`s.
  * Convert ticks via `wgpu::Queue::get_timestamp_period()` into pre-allocated `FrameGpuTimings`, exposing `RenderEngine::timing_source() -> TimingSource` and `last_layer_timings()`.
  * Add a `countme` zero-allocation steady-state test covering the timestamp readback ring!
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc` passes (both `create_*` source scan AND zero-alloc assertion with timestamps active).
  * [ ] Unit tests verify even overlay-batch attribution, `unattributed_ns` accounting, and `TimingSource::CpuWallClockFallback` when `TIMESTAMP_QUERY` is absent.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-gpu/src/compositor/mod.rs`, `crates/greencam-gpu/src/compositor/frame_loop.rs`, `crates/greencam-gpu/src/recovery.rs`, `crates/greencam-gpu/tests/render_loop_alloc.rs`
* **Estimated scope:** M (4 files)

#### Task 4: Implement `StringTable` i18n, `SinkRetryTimer`, and atomic TOML `SettingsStore`

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 3a, 5)*
* **Description:** Implement three UI-framework-blind modules under `crates/greencam-ui/src/app/` per [`spec.md`](spec.md) §6.4 & [`ui-ux.md`](ui-ux.md) §§3–4:
  1. `i18n.rs`: complete `StringTable` indexed by `StrKey` with byte-for-byte `01` §6 / `05` §5 verbatim strings for all `7 × 3` `(SinkState, DeniedBy, HostPlatform)` pairs, `extract_copyable_command()`, Linux `"Command failed?"` troubleshooting copy, browser-cache toast text, and all panel/widget labels.
  2. `retry.rs`: `SinkRetryTimer` (`2 s` fixed cadence for macOS `ProducerNotConnected` and Linux `NeedsSystemInstall` auto-reprobe; `2 s → 5 s → 15 s` capped backoff for `DeviceBusy`/`DeviceLost`; `stop()` for `StopRetrying`; reset on `Ready`).
  3. `persistence.rs`: `SettingsStore` (`directories` overridable via `PathBuf`), separating immediate off-cadence `settings.toml` (`DeviceViewPrefs`) from explicit Look files `presets/<slug>.toml` (`LookDraft`, read-only `"Default"`, Rename, Delete, `next_instance_id = max(loaded) + 1`), atomic `tmp + sync_all + rename` writes, corrupt fallback notice, schema-drift `DefaultsReset`, and absent-plugin `MissingPlugin`.
* **Acceptance criteria:**
  * [ ] Unit tests under `--no-default-features` verify all `7 × 3` verbatim strings, command extraction, `≥ 2 s` retry backoff + cancel, atomic Look & Device/View round-trips in `tempdir`, read-only `"Default"`, Rename/Delete, `next_instance_id` recovery, corrupt TOML fallback, schema-drift reset, and missing-plugin placeholder.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/app/{i18n.rs,retry.rs,persistence.rs}`
* **Estimated scope:** M (3 files)

#### Task 5: Implement 300-frame `DiagnosticsAggregator` (`OPEN-UI-10`), `viewport_math`, and `PreviewCadenceGovernor`

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 3a, 4)*
* **Description:**
  1. `crates/greencam-ui/src/app/diagnostics.rs` ([`spec.md`](spec.md) §6.2 & §6.7): 300-frame rolling window per `StageId` + `TotalActive` + separated `UiCpuDelta` + `UnattributedGpu`, folded at ≤ `4 Hz`, Raw-YUV (`11.5 ms`) vs MJPG (`22.0 ms`) gate evaluation, GPU-timestamp vs pass-weighted CPU-fallback (`~X.X ms`) cost badges, heaviest-layer lookup for clickable `"Over"` pill, and 30-frame A/B `Measure Δ` state tracker.
  2. `crates/greencam-ui/src/app/viewport_math.rs` ([`spec.md`](spec.md) §6.3): UI-framework-blind `ViewportGizmo` geometry helpers — foreground-first `hit_test_gizmos()`, mirror-aware `output_rect_to_preview()` / `preview_rect_to_output()`, and clamped aspect-locked/free `apply_gizmo_drag(handle, delta_output, unlock_aspect)` for body-move and 4 corner handles.
  3. `crates/greencam-ui/src/surface/cadence.rs`: `PreviewCadenceGovernor` (capture-arrival `60 fps` cap → `30 fps` gate shed with 1 s / 90% recovery hysteresis → `1 Hz` when unfocused or `Occluded`, monotonic `preview_frames_dropped` & `preview_shed_events`, pipeline never sheds).
* **Acceptance criteria:**
  * [ ] Unit tests under `--no-default-features` prove 300-frame eviction, ≤ `4 Hz` format throttle, GPU vs CPU-fallback vs `Measure Δ` badge resolution, Raw-YUV/MJPG gate thresholds, mirror-aware gizmo hit-test & aspect-locked corner resize clamping, and `60 → 30 → 1 Hz` cadence transitions.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/app/{diagnostics.rs,viewport_math.rs}`, `crates/greencam-ui/src/surface/cadence.rs`
* **Estimated scope:** S (3 files)

#### Checkpoint 2: Wave A Building Blocks Verified (after Tasks 2–5)

* [ ] `cargo fmt --all -- --check` passes
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes
* [ ] `cargo test --workspace` and `cargo test -p greencam-ui --no-default-features` both pass

---

### Phase 3: Controller, Pipeline Session, Presenter & `wgpu 31` Renderer (Parallel Wave B)

#### Task 6: Implement deterministic `AppController` (Undo/Redo, Look vs Prefs, `OPEN-UI-2`, `01` #7) and `inspector_builds_from_fixture_manifest`

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 1, 4, 5 *(parallel with Tasks 7, 8a, 8b)*
* **Description:** Implement `crates/greencam-ui/src/app/controller.rs` per [`spec.md`](spec.md) §6.3 & [`ui-ux.md`](ui-ux.md) §§3–4:
  * `apply(&mut self, cmd: UiCommand) -> Vec<AppEffect>` + `build_view_model(&mut self)` (gated by `vm_revision: u64` & ≤ 4 Hz telemetry timer).
  * Look draft (`layers[]`, `matte_edge`, `mirror_output`, NaN-safe dirty check, ~50-step Undo/Redo ring coalescing 1 drag = 1 undo step, read-only `"Default"`, Rename/Delete, undo toasts on `LoadLook`/`Revert`/`Reset`, Hold `\` compare override) cleanly separated from `DeviceViewPrefs` (never dirty!).
  * Frame-boundary slider & gizmo coalescer (`flush_frame_boundary() -> Option<Arc<PipelineConfig>>`, `OPEN-UI-2`), `01` #7 pre-open `PermissionState::Unknown` / `Denied(Consent)` handling, 7-state CTA + `StopRetrying`, two-phase `GpuDeviceLost` banner + trap count (`≥ 2` warning), generic `WidgetSpec::FilePicker` + `AppEffect::OpenPluginFilePicker`, and generic `ViewportGizmo` projection + `UpdateLayerRect` / `SetGizmoAspectLock` for any layer declaring paired `position` + `size` `vec2` params (zero `plugin_id` hardcoding!).
  * Implement named exit test `crates/greencam-ui/tests/inspector_builds_from_fixture_manifest.rs` against `plugins/{tint-color,image-sticker}.gcplug` (covering all 6 param kinds including `file` + generic `ViewportGizmo`).
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-ui --no-default-features --test inspector_builds_from_fixture_manifest` passes on all OSes.
  * [ ] Unit tests prove Undo/Redo ring, coalesced drag undo, Device/View prefs never marking dirty, read-only `Default`, M6-disabled mask controls, and `MockPipeline` integration via `PipelinePort`.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features --test inspector_builds_from_fixture_manifest`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/app/controller.rs`, `crates/greencam-ui/tests/inspector_builds_from_fixture_manifest.rs`
* **Estimated scope:** M (2 files)

#### Task 7: Implement `PipelineSession` (`PipelinePort`, Capture/Output threads, `OutputCmd`, Preview-only readback skip)

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 2, 3a, 3b, 5 *(parallel with Tasks 6, 8a, 8b)*
* **Description:** Implement `crates/greencam-ui/src/app/pipeline.rs` (`PipelineSession impl PipelinePort`) per [`spec.md`](spec.md) §6.5:
  * Capture Thread: `greencam_io::open_capture` + `CancelHandle`, receives fresh `CaptureIngestWriter` over channel on `reconfigure_capture`, fires injected wake callback (`EventLoopProxy` in windowed mode, no-op headless) on frame arrival.
  * Render tick (`tick_render`): stack-local `[LayerFrameInput<'_>; 32]` from `PluginHost::prepare_frame()` (never stored as struct field!), resolves `OverlayAssetRef::CustomFileParam` via an off-hot-path `(instance_id, PathBuf) → overlay_slot` cache populated through `TextureManager::request_asset(AssetSource::{PngFile, JpegFile, GifFile})` (enforcing VRAM/dimension budgets & `GpuDeviceLost` disk re-decode; missing/oversized files report `LayerAssetWarning` and fall back to bundled asset), calls `RenderEngine::render_frame()`, returns owned `RenderTickOutcome` (zero borrow lock!).
  * **Preview-only readback skip:** `attach_output` runs only when a virtual camera sink is started (`OutputCmd::Start`) and detaches on `OutputCmd::Stop` so Preview-only mode pays zero GPU pack + PCIe readback cost!
  * Output Thread: handles `OutputCmd::{Start, Stop, Retry}` off the UI thread (building a fresh `create_output_sink` + `OutputRouter` on Retry/Start) and publishes lock-free `StatusSnapshot` updates.
  * Supports `PipelineSession::new_headless_mock(...)` for headless E2E tests.
* **Acceptance criteria:**
  * [ ] Headless tests under `--no-default-features` run 60 frames with `MockCapture` + `tint-color` + `image-sticker`, verify 0 readback ring attached in Preview-only mode, verify `reconfigure_capture` + layer reorder (`pipeline_cache_misses == 0`), and join Capture/Output threads cleanly on drop.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features pipeline`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/app/pipeline.rs`
* **Estimated scope:** M (1 file)

#### Task 8a: Implement `PreviewPresenter` (`wgpu 31` surface) and headless-testable `AppRuntime` in `surface/`

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 1, 3a, 5 *(parallel with Tasks 6, 7, 8b)*
* **Description:** Implement `crates/greencam-ui/src/surface/{mod.rs, presenter.rs, runtime.rs}` per [`spec.md`](spec.md) §6.6:
  * `mod.rs`: `UiRendererBackend` (`bind_external_texture(slot: PreviewSlot, view)`, `prepare_and_encode(...)`, `rebuild_on_device_lost(...)`) and `UiFrontend` (`run(&UiViewModel, &StringTable, FrameInput) -> (Vec<UiCommand>, PaintOutput)`).
  * `presenter.rs`: `PreviewPresenter` owning `wgpu::Surface<'static>`, cloned `Device`/`Queue`, `device_generation`, `target_generation`, non-sRGB `SurfaceConfiguration` (`!fmt.is_srgb()`), `PresentMode::Mailbox → AutoNoVsync → Fifo`, exact 7-variant `CurrentSurfaceTexture` handling (`Success`, `Suboptimal`, `Outdated`, `Timeout`, `Occluded` → `Idle1Hz`, `Lost`, `Validation`), and TDR/resize synchronization rebinding all 3 `PreviewSlot`s without cross-device panics.
  * `runtime.rs`: `AppRuntime` owning the tick order (`flush_frame_boundary` → `PipelineSession::tick_render` → TDR generation sync → `PreviewCadenceGovernor` → optional `UiFrontend::run` + `PreviewPresenter::present` → effect dispatch), unit-testable headlessly via mock presenter & `MockPipeline`!
* **Acceptance criteria:**
  * [ ] Compiles and passes headless unit tests under `cargo test -p greencam-ui --no-default-features surface` (proving zero `egui`/`winit` linkage!).
  * [ ] Unit tests cover all 7 `CurrentSurfaceTexture` branch mappings, TDR generation bump triggering surface reconfigure + backend rebuild, and tick order executing render before optional UI pass.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features surface`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/surface/{mod.rs,presenter.rs,runtime.rs}`
* **Estimated scope:** M (3 files)

#### Task 8b: Implement WCAG-verified `theme.rs` and safe-Rust `EguiWgpu31Renderer` (with CPU atlas shadow & golden color test)

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 1, 3a *(parallel with Tasks 6, 7, 8a)*
* **Description:** Implement `crates/greencam-ui/src/frontend/egui/{theme.rs, renderer.rs, shaders/egui_ui.wgsl}` per [`spec.md`](spec.md) §2 & §6.6 and [`ui-ux.md`](ui-ux.md) §1:
  1. `theme.rs`: Studio Dark tokens (`#0B0D10`, `#12151A`, `#1A1E26`, `#667286` `border.strong`, `#8691A3` `text.muted`, `#16A366` / `#051A10` `accent.signal`, `#D97706` / `#051A10` `state.warn`, `#DC2626` / `#FFFFFF` `state.error`, `#38BDF8` `focus.ring`), physical-pixel hairline snapping helper, 4 px spacing scale, tabular monospace font styling, and **automated WCAG relative-luminance contrast tests** asserting every token pair meets AA (`≥ 4.5:1` text, `≥ 3.0:1` UI borders).
  2. `renderer.rs` + `shaders/egui_ui.wgsl` (~600–900 LOC safe Rust, or MIT/Apache port of `egui-wgpu 0.35` `renderer.rs` preserving its original license header): implements `UiRendererBackend` on `wgpu 31.0.1` targeting non-sRGB surfaces, handles incremental `TexturesDelta` partial & full updates, **retains a CPU shadow map of live `egui` textures and re-uploads all of them inside `rebuild_on_device_lost()`**, pre-binds **3 `PreviewSlot` bind groups** (zero per-frame `create_bind_group`!), supports per-draw horizontal UV mirror on the preview quad, and clamps Wayland fractional-scale scissor rects via `floor(min)` / `ceil(max)` skipping zero-area rects (`OPEN-UI-5`).
* **Acceptance criteria:**
  * [ ] `theme.rs` WCAG contrast unit tests pass for every token pair.
  * [ ] Headless `wgpu 31` tests pass: (a) `egui_ui.wgsl` compiles cleanly; (b) **golden color round-trip test** proves a known sRGB-encoded `Rgba8Unorm` preview pixel renders bit-identical to an offscreen non-sRGB target; (c) **TDR atlas re-upload test** simulates device rebuild and asserts all CPU-shadowed `egui` textures re-upload onto the new `wgpu::Device`; (d) scissor-clamp tests pass at scales `1.0`, `1.25`, `1.5`, `2.0` and odd physical sizes (`1281×721`, `1024×768`) with zero out-of-bounds or zero-area rects.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --all-features egui`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/{theme.rs,renderer.rs,shaders/egui_ui.wgsl}`
* **Estimated scope:** M–L (3 files; ~600–900 LOC renderer)

#### Checkpoint 3: Headless Core, Runtime & `wgpu 31` Renderer Verified (after Tasks 6–8b)

* [ ] `inspector_builds_from_fixture_manifest` passes under `--no-default-features`
* [ ] `PipelineSession` + `AppRuntime` run headlessly with `MockCapture` + M4 proof plugins
* [ ] `theme.rs` WCAG contrast tests, golden color round-trip test, and TDR atlas shadow re-upload test all pass

---

### Phase 4: Replaceable `egui` Panels & Desktop Window Shell (Parallel Wave C)

#### Task 9: Implement Top I/O Bar, Inline Remediation Sub-Row, Live Viewport Stage, and Quit Modal panels

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 4, 6, 8b *(parallel with Task 10)*
* **Description:** Implement pure presentation panels under `crates/greencam-ui/src/frontend/egui/panels/` reading only `&UiViewModel` + `&StringTable` and appending `Vec<UiCommand>` (zero inline user-facing strings; zero pipeline or `std::fs` calls):
  1. `io_bar.rs` ([`ui-ux.md`](ui-ux.md) §4.1): Slim 48 px Top I/O Bar (`Camera ▾`, `[⚙ Camera & Output ▾]` popover holding capture mode/FPS, Resolution `360p/720p/1080p`, `Fit/Fill`, `Mirror Preview`, `Mirror Output`, UI Scale `100–200%`; `Sink ▾`; unified `"Start"` / `"Stop"` / `"Stop retrying"` CTA + `● Virtual camera on` tally pill; overflow truncation rules).
  2. `host_banner.rs` ([`ui-ux.md`](ui-ux.md) §4.2): Inline I/O Remediation Sub-Row (`Camera:`/`Output:` subject chip, verbatim text, command chip + Copy button, Linux `Check again` + expandable `Command failed? ▸` troubleshooting + reserved `Set Up Virtual Camera…` hook, two-phase `GpuDeviceLost` banner + `Re-enable all`), plus one-time dismissible browser-cache toast and Undo toast (`"Loaded 'Studio' — Undo"`).
  3. `viewport.rs` ([`ui-ux.md`](ui-ux.md) §4.4): Dedicated 28 px Viewport Toolbar above video well (never overlapping top-right stickers!) with cadence pill, `Guides`, and `Compare (\)`; zero-copy `TextureId::User` video well with AccessKit role/name, **generic `ViewportGizmo` interactive overlay** (foreground-first click-to-select, drag-move, 4 aspect-locked corner resize handles with `Shift` unlock, keyboard arrow nudge, mirror-aware deltas via `app::viewport_math`, emitting `SelectLayer`/`UpdateLayerRect` with zero GPU passes and zero `plugin_id` hardcoding), divergent mirror caption (`"Preview mirrored · Output normal"`), and connecting placeholder.
  4. `modals.rs` ([`ui-ux.md`](ui-ux.md) §5): Accessible unsaved-Look Quit dialog (`"You have N unsaved changes in '<Look>'"` → `Save & Quit` \| `Discard & Quit` \| `Cancel`, `Escape` cancels, focus trapped).
* **Acceptance criteria:**
  * [ ] Headless `egui::Context::run` tests render all 4 panels at `1024×768` and `1440×900` (scales `1.0`, `1.5`, `2.0`), verify emitted `UiCommand`s, and contain zero inline user-facing string literals.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --all-features panels`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/{io_bar.rs,host_banner.rs,viewport.rs,modals.rs}`
* **Estimated scope:** M (4 files)

#### Task 10: Implement Layers & Look Rail, Dynamic Inspector, and Diagnostics Drawer panels

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 4, 6, 8b *(parallel with Task 9)*
* **Description:** Implement pure presentation panels under `crates/greencam-ui/src/frontend/egui/panels/` reading only `&UiViewModel` + `&StringTable` and appending `Vec<UiCommand>`:
  1. `layer_stack.rs` ([`ui-ux.md`](ui-ux.md) §4.3): Look header (Look dropdown + `*` dirty + Save/SaveAs/Revert/Rename/Delete), `"3 layers (2 on)"` count + `+ Add Layer ▾` popover (M6-disabled `PersonCutout`/`Background Blur`, `Bundled`/`Unverified` badges, collapsible `Details ▸`, muted `Rejected` footer), compact 2-line rows (drag handle, switch, truncated name + stable `#N`, GPU/dashed-CPU cost badge, 2 px share bar, `⋯` & context menu incl. `Duplicate`/`Rename`/`Measure Δ`/`Remove`, `Trapped (TDR)` + `"may crash again"` on trap ≥ 2), roving tabindex + WAI-ARIA `Shift+Space` grab/drop + `Alt+↑/↓` + pointer auto-scroll drag, `Σ layers` footer, and 1-click empty-state starters (`+ Warm tint`, `+ Add sticker`).
  2. `inspector.rs` ([`ui-ux.md`](ui-ux.md) §4.5): Grouped **`Layer`** (`Enabled`, `Layer opacity`, M5-disabled `BG`/`FG` scope, collapsible `Advanced ▸` for Scale/unlocked Blend) + **`<Plugin>`** manifest params (`slider` w/ double-click reset, modified dot, `Shift` fine adjust, `(max−min)/100` step, clamp hint; `toggle`; `choice` segmented ≤ 4 w/ asset thumbnails & GIF play/pause; sRGB `color` picker; **`file` picker** with filename, `Choose File…`, `Clear`, and missing/budget inline warning; synchronized `X/Y/W/H` + aspect lock + 16:9 mini-preview box for paired `position`+`size` `vec2` params), `MatteEdge` on `PersonCutout` only, and global Model/Mask-Quality view when no layer is selected.
  3. `diagnostics.rs` ([`ui-ux.md`](ui-ux.md) §4.6): Compact `28 px` bar (truncation priority, human-readable clickable `Over` gate pill, separate `UI Δ`, capture summary, VRAM bar) + collapsible `188 px` drawer (tabs `Timing \| Engine \| Plugins` at `< 1440 px`, 3 columns at `≥ 1440 px`, AccessKit announcements on transitions only).
* **Acceptance criteria:**
  * [ ] Headless `egui::Context::run` tests exercise all 3 panels (empty starters, multi-instance rows, unified sticker pad, all 5 param kinds, `Trapped` trap-count ≥ 2, tabbed `< 1440` vs 3-column `≥ 1440` Diagnostics) with zero inline user-facing literals.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --all-features panels`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/{layer_stack.rs,inspector.rs,diagnostics.rs}`
* **Estimated scope:** M (3 files)

#### Task 11: Wire responsive layout shell, `winit 0.30` window loop (AccessKit + `EventLoopProxy`), and `main.rs`

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 7, 8a, 8b, 9, 10 *(parallel with Task 12)*
* **Description:** Implement `crates/greencam-ui/src/frontend/egui/{panels/mod.rs, window.rs, mod.rs}` and `crates/greencam-ui/src/main.rs` per [`spec.md`](spec.md) §6.6 & [`ui-ux.md`](ui-ux.md) §2:
  * `panels/mod.rs`: Responsive studio shell (`≥1440` wide, `1280` tabbed diagnostics, `1024–1279` merged single right column with Layers/Inspector splitter, `<1024` tiling-WM auto-collapse + scroll), `F6`/`Shift+F6` + `Cmd/Ctrl+1..5` region navigation, `Cmd/Ctrl+Z`/`Shift+Z`/`S`/`Shift+S`/`Shift+R`/`=`/`-`/`0`, `Hold \`, `Escape` dismissal, and dirty `*` in window title + AccessKit title.
  * `window.rs` & `mod.rs`: `EguiFrontend impl UiFrontend` + `winit 0.30` `ApplicationHandler` following exact startup/drop order (create hidden `Arc<Window>` → `InstanceDescriptor::new_with_display_handle` → `Surface<'static>` → `GpuContext::new_with_instance_and_surface` → `RenderEngine` → `PreviewPresenter` → `egui_winit::State` AccessKit init → `window.set_visible(true)` → spawn Capture/Output threads with `EventLoopProxy::send_event(FrameReady)`; drop `PreviewPresenter` before `Window`), `ControlFlow::WaitUntil(min(cadence, repaint_after))`, focus-regain `NeedsSystemInstall` re-probe, and non-blocking `rfd` handlers for both `AppEffect::OpenRvmDirPicker` and `AppEffect::OpenPluginFilePicker`.
  * `main.rs`: CLI (`--mock`, `--plugins-dir`, `--config-dir`, `--help`) launching `EguiAppRunner::run(...)`.
* **Acceptance criteria:**
  * [ ] `cargo build -p greencam-ui --bin greencam` succeeds with zero warnings.
  * [ ] `cargo run -p greencam-ui --bin greencam -- --help` prints CLI usage and exits `0` headlessly.
* **Verification:**
  * [ ] `cargo build -p greencam-ui --bin greencam`
  * [ ] `cargo test -p greencam-ui --all-features`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/{panels/mod.rs,window.rs,mod.rs}`, `crates/greencam-ui/src/main.rs`
* **Estimated scope:** M (4 files)

#### Checkpoint 4: Desktop Application Builds & Runs End-to-End (after Tasks 9–11)

* [ ] `greencam` binary launches cleanly with `--mock` and with real V4L2 camera
* [ ] All responsive breakpoints (`≥1440`, `1280`, `1024`, `<1024`) render with zero clipped controls

---

### Phase 5: Named Exit Tests, `ui_delta` Benchmark & Full M5 Gates (Parallel Wave D → Closure)

#### Task 12: Implement `composable_layer_reorder_save_revert` and `host_state_and_boundary_gates` test suites

* **Commit prefix:** `test(ui):`
* **Dependencies:** Tasks 6, 7, 9, 10 *(parallel with Task 11)*
* **Description:** Implement two headless integration test suites per [`spec.md`](spec.md) §8 & [`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) §10:
  1. `crates/greencam-ui/tests/composable_layer_reorder_save_revert.rs` *(named M5 exit test, `--no-default-features` compatible)*: multi-instance `image-sticker` + `tint-color`, live reorder through `PipelineSession`/`RenderEngine` proving **`pipeline_cache_misses == 0`**, 60 Hz slider drag proving **`0` `sync_pipelines` re-runs**, Look vs Device/View dirty split, ~50-step Undo/Redo (coalesced drags, undoable Revert & LoadLook toast), read-only `Default`, atomic Save/SaveAs/Rename/Delete/reload (corrupt, schema-drift, missing-plugin), and GPU + CPU-fallback + `Measure Δ` cost badges.
  2. `crates/greencam-ui/tests/host_state_and_boundary_gates.rs`:
     * Table-driven `7 × 3` `(SinkState, DeniedBy, HostPlatform)` byte-for-byte verbatim remediation check + `extract_copyable_command()`.
     * `PipelineConfig` `Arc` immutability + frame-boundary drag coalescing (`OPEN-UI-2`).
     * `MockCapture` full 7-state machine → degrade to `Preview` → recovery with `≥ 2 s` retry gaps + `StopRetrying` + Linux `NeedsSystemInstall` re-probe.
     * `01` #7 pre-open `PermissionState::Unknown` / `Denied(Consent)` UX.
     * Self-capture loopback filter check.
     * **`string_table_lint`:** scans `panels/*.rs` per [`spec.md`](spec.md) §6.4 (denylist of user-facing `egui` calls, allowlist for `Id::new`/`id_salt`). *(Any `target_os` check strings use `concat!` per `cfg_and_abi_gates.rs`.)*
* **Acceptance criteria:**
  * [ ] Both suites pass under `cargo test --workspace` (and `composable_layer_reorder_save_revert` passes under `--no-default-features`).
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features --test composable_layer_reorder_save_revert`
  * [ ] `cargo test -p greencam-ui --test host_state_and_boundary_gates`
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates`
* **Files touched:** `crates/greencam-ui/tests/composable_layer_reorder_save_revert.rs`, `crates/greencam-ui/tests/host_state_and_boundary_gates.rs`
* **Estimated scope:** M (2 files)

#### Task 13: Implement `ui_delta` (`UI CPU delta`) exit test + bench, `gpu_device_lost_ui_recovery` (`#[ignore]`), and run all M5 gates

* **Commit prefix:** `test(ui):`
* **Dependencies:** Tasks 11, 12
* **Description:**
  1. `crates/greencam-ui/tests/ui_delta.rs` *(named M5 exit test)*: verifies `PreviewCadenceGovernor` (`60 → 30 fps` gate shed w/ hysteresis → `1 Hz` unfocused/occluded; pipeline never sheds) and measures headless **UI CPU delta** (`egui::Context::run` + tessellation + `AppController::build_view_model`) on its own line outside the system gate (`05` §9).
  2. `crates/greencam-ui/benches/ui_delta.rs`: criterion benchmark measuring headless **UI CPU delta** median & p95 and 60 Hz slider-drag render-sync cost (`0` re-syncs).
  3. `crates/greencam-ui/tests/gpu_device_lost_ui_recovery.rs` (`#[ignore]` hardware/windowed suite with exact setup commands in comments): simulated `GpuDeviceLost` verifying `PreviewPresenter` surface reconfigure + `EguiWgpu31Renderer` CPU-shadow atlas re-upload + 3 `PreviewSlot` rebind + `tint-color` quarantine (`Trapped (TDR)`) + `UnquarantineShader` restore; full **windowed GPU UI pass + `present()` delta**; `v4l2loopback` coexistence (`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`); and Wayland `1.25×/1.5×` fractional scaling (`OPEN-UI-5`).
  4. Run every local verification gate in §6 and record before/after `composite_5layers_1080p` + `ui_delta` median & p95 numbers in the M5 PR report.
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-ui --test ui_delta -- --nocapture` passes and reports **UI CPU delta** median & p95 on its own line.
  * [ ] `cargo bench -p greencam-ui --bench ui_delta` and `cargo bench -p greencam-gpu --bench composite_5layers_1080p` pass with zero composite regression against M2–M4 baseline.
  * [ ] All §6 gates exit `0`.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --test ui_delta -- --nocapture`
  * [ ] `cargo bench -p greencam-ui --bench ui_delta`
  * [ ] `cargo bench -p greencam-gpu --bench composite_5layers_1080p`
  * [ ] `cargo test -p greencam-ui --no-default-features`
  * [ ] `cargo fmt --all -- --check`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `cargo test --workspace`
  * [ ] `python3 scripts/check-docs.py --strict`
  * [ ] `rayloc scan --staged`
* **Files touched:** `crates/greencam-ui/tests/ui_delta.rs`, `crates/greencam-ui/benches/ui_delta.rs`, `crates/greencam-ui/tests/gpu_device_lost_ui_recovery.rs`
* **Estimated scope:** M (3 files)

---

## 5. Risks & Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| `egui-wgpu` pins `wgpu 29`/`30` while workspace uses `wgpu 31.0.1` + MSRV `1.92` | High | `egui 0.35` + `egui-winit 0.35` + `winit 0.30` + safe `EguiWgpu31Renderer` (~600–900 LOC or MIT/Apache port with license header, Task 8b). |
| Per-frame `TextureId::User` rebinding or `last_sync != config` cloning on 60 Hz drags | High | Pre-bind all 3 `PreviewSlot` bind groups off hot path (Tasks 3a, 8b) and compare `PipelineStructureKey` only (Task 3a). |
| TDR recovery leaves `egui` font atlas blank or triggers cross-device `wgpu` panics | High | Adapter-first `rebuild_headless()` + `generation()` (Task 3a), `PreviewPresenter` reconfigures surface before any UI encode (Task 8a), `EguiWgpu31Renderer` re-uploads CPU atlas shadow (Task 8b, tested). |
| Double sRGB gamma encoding on preview or washed-out UI | High | Select first non-sRGB surface format (`!fmt.is_srgb()`, Task 8a) and verify via golden pixel round-trip test (Task 8b). |
| `Fifo` vblank wait stalls virtual camera or occluded window stops redraws | High | Capture Thread wakes event loop via `EventLoopProxy`, render runs before optional UI pass, `Mailbox → AutoNoVsync → Fifo` preference (Tasks 7, 8a, 11). |
| Sandboxed wave agents lack network to resolve `Cargo.lock` for `winit`/`egui-winit`/`rfd`/`directories` | Med | Coordinator executes Task 1 `cargo fetch` + commits `Cargo.lock` before dispatching Wave A; `rfd` pins `xdg-portal` (no `gtk3`). |
| UI logic leaks `egui`/`winit` or `target_os` cfg | High | `ui_boundary_scan` + `--no-default-features` landed in Task 1; `cfg_scan_only_greencam_io` + `greencam-io::host` facade (Task 2). |
| Headless CI cannot measure GPU UI pass + `present()`, Wayland scaling, or `v4l2loopback` | Med | Headless `ui_delta` honestly reports **UI CPU delta**; full GPU UI delta, TDR, Wayland, and `v4l2loopback` tests live in `gpu_device_lost_ui_recovery.rs` (`#[ignore]`) and unrun hardware checks are reported explicitly as gaps (`AGENTS.md`). |

---

## 6. Final M5 Exit-Gate Checklist

* [ ] `cargo fmt --all -- --check` — exit `0`
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` — exit `0`
* [ ] `cargo test -p greencam-ui --no-default-features` — exit `0` (compile-time proof of UI decoupling)
* [ ] `cargo test --workspace` — exit `0` (`ui_boundary_scan`, `inspector_builds_from_fixture_manifest`, `composable_layer_reorder_save_revert`, `host_state_and_boundary_gates`, `ui_delta`, `cfg_scan_only_greencam_io`, `render_loop_alloc`, `fixture_declarative_proof_plugins`)
* [ ] `cargo bench -p greencam-ui --bench ui_delta` — **UI CPU delta median & p95 reported on its own line** outside the system gate (`05` §9)
* [ ] `cargo bench -p greencam-gpu --bench composite_5layers_1080p` — median `1.5–2.5 ms` · p95 `≤ 2.5 ms` (no regression vs M2–M4 baseline)
* [ ] `OPEN-UI-2`, `OPEN-UI-5`, `OPEN-UI-10`, and `01` #7 verified & recorded in PR notes
* [ ] Windowed/hardware `#[ignore]` suite (`gpu_device_lost_ui_recovery`: full GPU UI pass + `present()` delta, TDR atlas re-upload, Wayland `1.25×/1.5×`, `v4l2loopback`) run on real hardware or explicitly reported as unrun gaps (`AGENTS.md`)
* [ ] New-dependency PR note included (`directories`, `egui 0.35`, `egui-winit 0.35`, `winit 0.30`, `rfd` `xdg-portal` + transitive license audit, rationale for `EguiWgpu31Renderer`)
* [ ] `python3 scripts/check-docs.py --strict` — exit `0`
* [ ] `rayloc scan --staged` — exit `0`
