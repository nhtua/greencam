---
type: plan
summary: Dependency-ordered TDD implementation plan, atomic tasks, parallelization map, and exit gates for M2 (single-submitter render framework)
status: approved
date: 2026-12-17
---

# Implementation Plan: M2 — Single-Submitter Render Framework

**Spec:** [`spec.md`](spec.md) · **Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 · **Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

This plan breaks M2 (`greencam-gpu` render framework + cross-crate real-capture exit test) into
**11 atomic, buildable tasks** ordered bottom-up by dependency. Each task touches 1–5 files,
follows TDD (red → green → refactor under `ponytail`), and maps to **one Conventional Commit**
passing `cargo fmt`, `cargo clippy -D warnings`, and `cargo test --workspace`.

---

## 2. Architecture Decisions

1. **Zero breaking changes to M0/M1 APIs:** `greencam-core` already defines `PipelineConfig`, `LayerInstance`, `LayerKind`, `LayerScope`, `BlendMode`, `PassScale`, `AspectMode`, `MatteEdge`, `MatteEdgeBand`, `PipelineError`, and `HostError`. M2 extends `greencam-gpu::ingest` with single-encoder hooks (`encode_latest_into`) while keeping M1's `IngestPipeline::ingest_latest()` intact.
2. **`naga 31` zero-bloat lint gate:** pinning `naga = { version = "31", default-features = false, features = ["wgsl-in"] }` reuses `naga 31.0.1` already locked by `wgpu 31`, adding zero transitive crates; a comment/string-aware pre-pass catches `WHILE_NOT_ALLOWED` before `naga` lowers `while` into `Statement::Loop`.
3. **Low-tier bandwidth discipline by construction (AM-28):** `MatteEdge` runs as two `256×256` `R8Unorm` fragment passes (skipping on `feather_px == 0`), background blur runs on pre-allocated `0.25×` scratch targets, consecutive overlays batch into one `LoadOp::Load` render pass, and 0 enabled layers take the zero-pass passthrough path.
4. **Disk re-decode over 256 MiB RAM shadow (AM-29):** `TextureManager` drops decoded RGBA buffers immediately after `Queue::write_texture` and re-decodes compressed `AssetSource`s on `AssetWorker` after `GpuDeviceLost`.

---

## 3. Dependency Graph & Parallelization Map

```text
Task 1 (Cargo deps naga/image/gif + limits.rs + GpuContext device-lost/timestamp hooks)
   │
   ├──► Task 2 (lint.rs: WGSL while pre-pass + naga bounded-loop IR linter + shader_loop_lint tests)
   ├──► Task 3 (targets.rs + blit_aspect.wgsl: ping-pong/scaled pools, Fit/Fill, linear/sRGB)
   ├──► Task 4 (matte.rs + matte_edge.wgsl: Queue::write_texture R8Unorm mask + 256^2 box blur)
   └──► Task 5 (texture.rs: PNG/GIF premultiplied decode, 2D arrays, budgets, LRU, AssetWorker)
          │
          ├── (after Tasks 2, 3) ────────► Task 6 (cache.rs: read-only frame-time PipelineCache + CH-10 counters)
          │                                   │
          └── (after Tasks 3, 4, 5, 6) ──────► Task 7 (WGSL shaders: person_cutout, filter_builtin, overlay_batch)
                                                 │
                                                 ▼
                                              Task 8 (compositor/{mod.rs,frame_loop.rs} + composable_layers tests)
                                                 │
                                                 ▼
                                              Task 9 (recovery.rs: RenderEngine single-submitter + 7-step TDR quarantine)
                                                 │
                                                 ├──► Task 10 (render_loop_alloc countme + create_* source-scan + composable_layers_real_capture)
                                                 └──► Task 11 (M2 criterion benches + full M2 exit-gate verification)
```

### Multi-agent / parallel execution guide

* **Sequential foundation:** **Task 1** adds verified Cargo deps (`naga`, `image`, `gif`), lands `limits.rs`, and extends `GpuContext` with `set_device_lost_callback`, `simulate_device_lost`, and `TIMESTAMP_QUERY` detection.
* **Parallel wave A (after Task 1):** up to 4 agents can work concurrently on **Task 2 (`lint.rs`)**, **Task 3 (`targets.rs`)**, **Task 4 (`matte.rs`)**, and **Task 5 (`texture.rs`)** — completely disjoint files!
* **Parallel / staged wave B:** **Task 6 (`cache.rs`)** starts as soon as Tasks 2 & 3 finish; **Task 7 (WGSL shaders)** → **Task 8 (`compositor/`)** wires Tasks 3–7 together; **Task 9 (`recovery.rs`)** builds `RenderEngine` + TDR recovery.
* **Final verification wave:** **Task 10** (zero-alloc + source-scan + cross-crate real-capture tests) and **Task 11** (criterion benches + M2 exit gate).

---

## 4. Ordered Task Breakdown

### Phase 1: Dependencies, Limits & Device-Lost Hooks

#### Task 1: Add `naga`/`image`/`gif` dependencies, `limits.rs`, and `GpuContext` TDR/timestamp hooks

* **Commit prefix:** `chore(gpu):`
* **Description:** Update `crates/greencam-gpu/Cargo.toml` to add `naga = { version = "31", default-features = false, features = ["wgsl-in"] }`, `image = { version = "0.25", default-features = false, features = ["png"] }`, and `gif = "0.13"`. Implement `GpuLimits`, `GpuFrame`, `ShaderHealth`, and `RenderCounters` in `crates/greencam-gpu/src/limits.rs` per [`spec.md`](spec.md) §5.1. Extend `GpuContext` in `crates/greencam-gpu/src/ingest/mod.rs` to probe/enable `Features::TIMESTAMP_QUERY`, register `device.set_device_lost_callback` (filtering out intentional `DeviceLostReason::Destroyed`), expose `is_device_lost()`, `simulate_device_lost()`, and `rebuild_headless()`, and add `IngestPipeline::encode_latest_into(...)` in `ring.rs` so ingest shares the caller's single `CommandEncoder`.
* **Acceptance criteria:**
  * [ ] `Cargo.lock` resolves with zero new `naga` versions (`31.0.1` reused), `unsafe_code = "forbid"` passes, and `cfg_scan_only_greencam_io` passes.
  * [ ] Unit tests verify `GpuLimits::default()` matches [`spec.md`](spec.md) §5.1 (`max_uniform_bytes == 65_536`), `simulate_device_lost()` flips `is_device_lost()`, and `rebuild_headless()` clears it.
  * [ ] All existing M1 ingest tests and benches remain green unchanged.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** None
* **Files touched:** `crates/greencam-gpu/Cargo.toml`, `Cargo.lock`, `crates/greencam-gpu/src/limits.rs`, `crates/greencam-gpu/src/ingest/mod.rs`, `crates/greencam-gpu/src/ingest/ring.rs`
* **Estimated scope:** M (5 files)

#### Checkpoint 1: Foundation & Dependency Lock Verified (after Task 1)

* [ ] `cargo check --workspace --all-targets --all-features` compiles cleanly
* [ ] `cargo test --workspace` passes

---

### Phase 2: Render Subsystems (Parallel Wave A)

#### Task 2: Implement load-time WGSL `naga` loop lint gate (`lint.rs`)

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `validate_plugin_wgsl()` and `ValidatedShader` in `crates/greencam-gpu/src/lint.rs` per [`spec.md`](spec.md) §5.2: comment/string-aware WGSL keyword pre-pass for `WHILE_NOT_ALLOWED`, `naga::front::wgsl::parse_str` + `Validator` check, and recursive IR traversal (including nested loops) enforcing `LOOP_UNBOUNDED` (`for` `reject: [Break]` + `loop` `accept: [Break]` + `break_if`, counter `+= 1`, constant trip bound `<= limits.max_loop_trip_bound`), `UNIFORM_BOUND` (no uniform loop/array bounds), and `ARRAY_OVER_LIMIT` (`N <= limits.max_array_len`). Add fixture integration test `crates/greencam-gpu/tests/shader_loop_lint.rs`.
* **Acceptance criteria:**
  * [ ] `shader_loop_lint` rejects `unbounded_loop.wgsl` (`LOOP_UNBOUNDED`), `while.wgsl` (`WHILE_NOT_ALLOWED`), `uniform_bound.wgsl` (`UNIFORM_BOUND`), and `array_over_limit.wgsl` (`ARRAY_OVER_LIMIT`), each returning `PipelineError::ShaderRejected` naming the lint ID.
  * [ ] `shader_loop_lint` accepts `bounded_ok.wgsl` (including `while` inside a `// while` or `/* while */` comment!) and constant-bounded `for`/`loop` constructs with `+= 1` and bound `<= 1024`.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu --test shader_loop_lint`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-gpu/src/lint.rs`, `crates/greencam-gpu/src/lib.rs`, `crates/greencam-gpu/tests/shader_loop_lint.rs`
* **Estimated scope:** M (3 files)

#### Task 3: Implement `TargetPool`, `AspectTransform`, and linear/sRGB `blit_aspect.wgsl`

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `TargetPool` (pre-allocated `TexA`/`TexB` + `0.5×` and `0.25×` scratch pairs + cached `TextureView`s for `P360`/`P720`/`P1080`) and `compute_aspect_uv_scale_offset(src, dst, AspectMode, mirror_x)` in `crates/greencam-gpu/src/targets.rs`, plus `crates/greencam-gpu/src/shaders/blit_aspect.wgsl` implementing `Fit` (letterbox), `Fill` (center-crop), horizontal mirror, and exact `srgb_to_linear` / `linear_to_srgb` helpers.
* **Acceptance criteria:**
  * [ ] Unit tests verify `compute_aspect_uv_scale_offset` for 16:10 → 16:9 (`1920×1200 → 1920×1080`) and 4:3 → 16:9 (`640×480 → 1280×720`) under both `Fit` (exact black bars, zero stretch) and `Fill` (centered crop, zero stretch).
  * [ ] Headless `wgpu` tests verify `TargetPool` allocates exact dimensions for `P360`, `P720`, `P1080` (full, 0.5×, 0.25×) and `blit_aspect.wgsl` letterboxes/crops accurately without stretching.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu targets`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-gpu/src/targets.rs`, `crates/greencam-gpu/src/shaders/blit_aspect.wgsl`, `crates/greencam-gpu/src/lib.rs`
* **Estimated scope:** M (3 files)

#### Task 4: Implement 256×256 `MattePipeline` (`Queue::write_texture` + separable `R8Unorm` box blur)

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `MattePipeline` in `crates/greencam-gpu/src/matte.rs` and `crates/greencam-gpu/src/shaders/matte_edge.wgsl` per [`spec.md`](spec.md) §5.4: pre-allocated `256×256` `R8Unorm` textures (`raw_mask`, `blur_tmp`, `feathered_mask`), `upload_mask_r8(queue, &[u8])` using `queue.write_texture(...)` (zero `STORAGE_BINDING` on `R8Unorm`), and 2-pass separable H+V box blur fragment pass skipped completely when `MatteEdge::band() == MatteEdgeBand::None`.
* **Acceptance criteria:**
  * [ ] Headless `wgpu` tests verify: (a) `feather_px == 0` skips both passes and returns `raw_mask` view directly; (b) `Small`/`Medium`/`Wide` bands soften a sharp binary step-edge mask symmetrically at 256×256 with increasing transition width; (c) changing `MatteEdge` across all 4 bands creates zero pipelines.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu matte`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-gpu/src/matte.rs`, `crates/greencam-gpu/src/shaders/matte_edge.wgsl`, `crates/greencam-gpu/src/lib.rs`
* **Estimated scope:** M (3 files)

#### Task 5: Implement `TextureManager` and background disk re-decode `AssetWorker`

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `TextureHandle`, `AssetSource`, `TextureManager`, and background `AssetWorker` in `crates/greencam-gpu/src/texture.rs` per [`spec.md`](spec.md) §5.5: PNG (`image`) and animated GIF (`gif`) decode off the hot path into `Rgba8UnormSrgb` with premultiplied-alpha sRGB bytes, 2D & 2D array texture upload (`array_layer_count <= 64`), `select_gif_slice()` with `>= 16 ms` delay clamping, per-plugin (`32 MiB`) and process (`256 MiB`) VRAM tracking with LRU eviction and `PipelineError::AssetBudgetExceeded`, immediate drop of decoded CPU pixel buffers after upload (no 256 MiB RAM shadow), and `redecode_all_from_disk()` for `GpuDeviceLost`.
* **Acceptance criteria:**
  * [ ] Headless tests verify PNG upload + premultiplied alpha values, multi-frame GIF 2D array slice selection with `< 16 ms` delay clamped to `16 ms`, `AssetBudgetExceeded` when per-plugin (`32 MiB`), process (`256 MiB`), or array-layer (`64`) limits are exceeded, LRU eviction under process pressure, generation bump invalidating stale `TextureHandle`s, and `on_device_lost()` + disk re-decode restoring textures with zero retained decoded RAM buffers.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu texture`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-gpu/src/texture.rs`, `crates/greencam-gpu/src/lib.rs`
* **Estimated scope:** M (2 files)

#### Checkpoint 2: Subsystems Verified (after Tasks 2–5)

* [ ] `cargo fmt --all -- --check` passes
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes
* [ ] `cargo test --workspace` passes (lint, targets, matte, and texture tests all green)

---

### Phase 3: Pipeline Cache, Composable Compositor & TDR Recovery

#### Task 6: Implement read-only frame-time `PipelineCache` (`cache.rs`)

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `PipelineCacheKey`, `PipelineCacheStats`, and `PipelineCache` in `crates/greencam-gpu/src/cache.rs` per [`spec.md`](spec.md) §5.6: off-hot-path insertion with LRU eviction capped at `GpuLimits.max_pipelines` (`192`), strictly read-only `&self` lookup on the frame loop incrementing `pipeline_cache_misses` on miss, and preset/layer-churn statistics for settling `CH-10`.
* **Acceptance criteria:**
  * [ ] Unit tests verify key uniqueness across `(shader_id, matte_band, src_format, dst_format, blend, scale, scope, preset)`, LRU eviction at capacity `max_pipelines`, zero mutation on frame-time `get()`, and accurate hit/miss/eviction counters under simulated preset & layer-reorder churn.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu cache`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Tasks 2, 3
* **Files touched:** `crates/greencam-gpu/src/cache.rs`, `crates/greencam-gpu/src/lib.rs`
* **Estimated scope:** S (2 files)

#### Task 7: Add built-in compositor WGSL shaders (`person_cutout`, `filter_builtin`, `overlay_batch`)

* **Commit prefix:** `feat(gpu):`
* **Description:** Add `crates/greencam-gpu/src/shaders/person_cutout.wgsl`, `crates/greencam-gpu/src/shaders/filter_builtin.wgsl` (fused pixel-local color ops + quarter-res separable blur + `LayerScope`), and `crates/greencam-gpu/src/shaders/overlay_batch.wgsl` (instanced `Rgba8UnormSrgb` premultiplied `SrcOver`/`Additive` quad batching + `Replace` support) with linear-space blending and sRGB output encoding, plus unit shader-compilation checks via `naga`/`wgpu`.
* **Acceptance criteria:**
  * [ ] All three WGSL modules parse and validate cleanly via `naga` and compile into `wgpu::ShaderModule`s on `GpuContext::new_headless()`.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Tasks 3, 4
* **Files touched:** `crates/greencam-gpu/src/shaders/person_cutout.wgsl`, `crates/greencam-gpu/src/shaders/filter_builtin.wgsl`, `crates/greencam-gpu/src/shaders/overlay_batch.wgsl`
* **Estimated scope:** M (3 files)

#### Task 8: Implement free-order `LayerCompositor` (`compositor/{mod.rs,frame_loop.rs}`)

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `LayerCompositor`, `LayerFrameInput`, `OverlayInstanceInput`, and `PluginShaderDesc` in `crates/greencam-gpu/src/compositor/mod.rs` and isolate the hot per-frame execution (`encode_frame`) into `crates/greencam-gpu/src/compositor/frame_loop.rs`. Implement zero-pass passthrough (`0` passes when `config.is_passthrough()` and matching dimensions), movable `PersonCutout`, consecutive `SrcOver`/`Additive` overlay batching (1 render pass per contiguous batch; `Replace` as its own pass), `active == false` GPU pass skipping, `MAX_UNIFORM_BYTES` overrun rejection, and optional `RenderPassDescriptor::timestamp_writes` with non-blocking `PollType::Poll` readback. Add headless pixel tests in `crates/greencam-gpu/tests/composable_layers.rs`.
* **Acceptance criteria:**
  * [ ] `composable_layers` proves: (a) 0 enabled layers takes zero-pass passthrough (`render_passes_executed == 0`, `passthrough == true`); (b) placing an `Overlay` **below** `PersonCutout` renders behind the foreground mask while placing it **above** renders in front of the foreground mask; (c) `BackgroundOnly` and `ForegroundOnly` filters affect only their scoped pixels; (d) 4 consecutive `SrcOver` overlays execute in **1 batched render pass** (zero ping-pong swaps); (e) `Interactive` layer with `active == false` executes **0 passes**; (f) `uniform_bytes.len() > 65_536` drops write and increments `uniform_overruns`; (g) reordering layers creates zero pipelines.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu --test composable_layers`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Tasks 5, 6, 7
* **Files touched:** `crates/greencam-gpu/src/compositor/mod.rs`, `crates/greencam-gpu/src/compositor/frame_loop.rs`, `crates/greencam-gpu/src/lib.rs`, `crates/greencam-gpu/tests/composable_layers.rs`
* **Estimated scope:** M (4 files)

#### Task 9: Implement Single-Submitter `RenderEngine` and 7-step TDR recovery + quarantine (`recovery.rs`)

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `RenderEngine` in `crates/greencam-gpu/src/recovery.rs` owning `GpuContext`, `IngestPipeline`, `LayerCompositor`, `TextureManager`, and third-party shader health table (`Active | Quarantined`). Execute ingest + mask upload + `MatteEdge` + composable `Vec<LayerInstance>` in **one `CommandEncoder`, one `Queue::submit`, and one `device.poll(PollType::Poll)` per frame**. Implement the exact 7-step `recover_from_device_lost()` sequence per [`spec.md`](spec.md) §5.8 (quarantining all active third-party plugin shaders, rebuilding targets/built-ins/rings, triggering disk re-decode on `AssetWorker`, returning `HostError::GpuDeviceLost`, and resuming built-in layers on the next frame). Add `crates/greencam-gpu/tests/device_lost_recovery_quarantine.rs` (headless simulated + `#[ignore]` hardware `amdgpu_gpu_recover`).
* **Acceptance criteria:**
  * [ ] Headless test triggers `simulate_device_lost()` while a built-in layer and a third-party custom shader are active: asserts `render_frame` returns `Err(HostError::GpuDeviceLost)`, third-party shader transitions to `Quarantined` and stays skipped on subsequent frames until explicit `unquarantine_shader()`, built-in layers continue rendering cleanly with restored PNG/GIF assets, `device_lost_count == 1`, and zero panics occur.
  * [ ] `#[ignore]` hardware test compiles cleanly with `sudo cat /sys/kernel/debug/dri/0/amdgpu_gpu_recover` setup comment.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu --test device_lost_recovery_quarantine`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 8
* **Files touched:** `crates/greencam-gpu/src/recovery.rs`, `crates/greencam-gpu/src/lib.rs`, `crates/greencam-gpu/tests/device_lost_recovery_quarantine.rs`
* **Estimated scope:** M (3 files)

#### Checkpoint 3: Full Render Engine & Recovery Verified (after Tasks 6–9)

* [ ] `cargo fmt --all -- --check` passes
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes
* [ ] `cargo test --workspace` passes

---

### Phase 4: Allocation/Source-Scan Gates, Real-Capture Integration & M2 Benches

#### Task 10: Add `render_loop_alloc` (`countme` + `create_*` source-scan) and `composable_layers_real_capture`

* **Commit prefix:** `test(gpu,io):`
* **Description:** Add `crates/greencam-gpu/tests/render_loop_alloc.rs` implementing: (a) 300-frame steady-state `RenderEngine` loop asserting zero `countme` allocation growth across 5-layer and 10-layer stacks, and (b) source-scan test inspecting `crates/greencam-gpu/src/compositor/frame_loop.rs` and failing if any `create_buffer`, `create_texture`, `create_pipeline_layout`, `create_bind_group`, `create_bind_group_layout`, `create_sampler`, `create_render_pipeline`, or `create_compute_pipeline` call appears (`06-roadmap.md` §4). Add `crates/greencam-io/tests/composable_layers_real_capture.rs` with headless `MockCapture` + `#[ignore]` real V4L2 `/dev/videoN` capture tests (gated by `#[cfg(all(target_os = "linux", feature = "backend-linux"))]`) covering all `06-roadmap.md` scenarios (`passthrough`, `PersonCutout` above/below overlays, `BackgroundOnly`/`ForegroundOnly`, batched overlays) and reporting `StageId::Composite` median & p95 (`06-roadmap.md` §3).
* **Acceptance criteria:**
  * [ ] `render_loop_alloc` passes both the 300-frame `countme` zero-alloc check and the `create_*` source-scan gate (including a self-test proving the scanner catches a synthetic `create_buffer` line).
  * [ ] Non-ignored headless `composable_layers_real_capture` passes; `#[ignore]` V4L2 real-capture variant compiles cleanly under both `--no-default-features` and `--all-features` with exact hardware setup command comment and prints `StageId::Composite` median & p95.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc`
  * [ ] `cargo test -p greencam-io --all-features --test composable_layers_real_capture`
  * [ ] `cargo test --workspace`
* **Dependencies:** Task 9
* **Files touched:** `crates/greencam-gpu/tests/render_loop_alloc.rs`, `crates/greencam-io/tests/composable_layers_real_capture.rs`
* **Estimated scope:** S (2 files)

#### Task 11: Implement M2 criterion benches (`composite_5layers_1080p`, `composite_10layers_1080p`, `matte_edge_256`, `render_loop_alloc`) and run exit gates

* **Commit prefix:** `perf(gpu):`
* **Description:** Register and implement the four M2 criterion benches in `crates/greencam-gpu/benches/` (`06-roadmap.md` §4, `04` §11), each printing `StageHistogram` **median and p95** (and adapter info) on 1920×1080 frames alongside criterion output. Record CH-6 (`MatteEdge` 256² cost + `GpuLimits` ceilings), CH-10 (`PipelineCache` churn), and OPEN-UI-4 texture budget numbers in the M2 PR report, and execute every `AGENTS.md` local gate.
* **Acceptance criteria:**
  * [ ] All four benches compile and run cleanly, reporting median & p95 (plus `passthrough` 0 ms verification).
  * [ ] All local gates in §6 exit `0`.
* **Verification:**
  * [ ] `cargo bench -p greencam-gpu --bench composite_5layers_1080p`
  * [ ] `cargo bench -p greencam-gpu --bench composite_10layers_1080p`
  * [ ] `cargo bench -p greencam-gpu --bench matte_edge_256`
  * [ ] `cargo bench -p greencam-gpu --bench render_loop_alloc`
  * [ ] `cargo fmt --all -- --check`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `cargo test --workspace`
  * [ ] `python3 scripts/check-docs.py --strict`
  * [ ] `rayloc scan --staged`
* **Dependencies:** Task 10
* **Files touched:** `crates/greencam-gpu/Cargo.toml`, `crates/greencam-gpu/benches/{composite_5layers_1080p.rs,composite_10layers_1080p.rs,matte_edge_256.rs,render_loop_alloc.rs}`
* **Estimated scope:** M (5 files)

---

## 5. Risks & Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| `naga::front::wgsl::parse_str` lowers WGSL `while`/`for` into `Statement::Loop`, hiding `while` from an IR-only pass | High | Run a comment/string-aware WGSL token pre-pass (`WHILE_NOT_ALLOWED`) before `naga` parsing, then verify constant-bounded `+= 1` `Statement::Loop` IR (Task 2) |
| WebGPU / `wgpu 31` forbids `STORAGE_BINDING` on `R8Unorm` (`AM-29`) | High | Upload raw mask via `Queue::write_texture` (`COPY_DST \| TEXTURE_BINDING`) and run 256² `MatteEdge` blur as `R8Unorm` fragment render passes (`RENDER_ATTACHMENT \| TEXTURE_BINDING`) (Task 4) |
| `wgpu::Device` exposes no public `lose()` trigger (`CH-8`) | Med | Register real `device.set_device_lost_callback` AND expose `GpuContext::simulate_device_lost()` so all 7 recovery + quarantine steps are tested deterministically in CI alongside the `#[ignore]` `amdgpu_gpu_recover` test (Task 8) |
| Headless CI runs on software Vulkan (`llvmpipe`), where 1080p composite times exceed hardware iGPU budgets | Med | Label headless software-adapter benchmark numbers as non-gate (`06-roadmap.md` §4) and record hardware GPU median & p95 separately in the M2 PR report |
| Source-scan test triggers false positives on startup helper methods in `compositor.rs` | Low | Isolate frame-time execution (`encode_frame` / `execute_layers`) into a dedicated hot-path submodule (e.g., `compositor/frame_loop.rs`) scanned strictly for banned `create_*` constructors (Task 7 & Task 9) |

---

## 6. Final M2 Exit-Gate Checklist

Before opening the M2 PR, the implementing agent must run and paste output for every gate (plus the
`AGENTS.md` new-dependency PR note for `naga`, `image`, and `gif`, and measured median + p95
numbers settling `CH-6`, `CH-8`, `CH-10`, and `OPEN-UI-4`):

* [ ] `cargo fmt --all -- --check` → exit `0`
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` → exit `0`
* [ ] `cargo test --workspace` (incl. `cfg_scan_only_greencam_io`, `shader_loop_lint`, `composable_layers`, `device_lost_recovery_quarantine`, `render_loop_alloc`, headless `composable_layers_real_capture`) → exit `0`
* [ ] `cargo bench -p greencam-gpu` (`unpack_1080p`, `composite_5layers_1080p`, `composite_10layers_1080p`, `matte_edge_256`, `render_loop_alloc`) → median & p95 reported vs M1 baseline
* [ ] `cargo test -p greencam-io --all-features --test composable_layers_real_capture -- --ignored --nocapture` and `cargo test -p greencam-gpu --test device_lost_recovery_quarantine -- --ignored --nocapture` → run on Linux hardware (or explicitly reported as an unrun hardware gap)
* [ ] `python3 scripts/check-docs.py --strict` → exit `0`
* [ ] `rayloc scan --staged` → exit `0`
