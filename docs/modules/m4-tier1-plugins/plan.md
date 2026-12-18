---
type: plan
summary: Dependency-ordered TDD implementation plan, atomic tasks, parallelization map, and exit gates for M4 (Tier-1 declarative .gcplug plugin framework)
status: approved
date: 2026-12-18
---

# Implementation Plan: M4 — Tier-1 Declarative `.gcplug` Plugin Framework

**Spec:** [`spec.md`](spec.md) · **Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 · **Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

This plan breaks M4 (`greencam-plugin` Tier-1 crate + minimal `greencam-gpu` JPEG & Tier-1 filter
shader extensions + 2 minimal proof plugins `tint-color` & `image-sticker` + M4 exit tests & visual
QA) into **9 atomic, buildable tasks** ordered bottom-up by dependency. Each task touches 1–5 files,
follows TDD (red → green → refactor under `ponytail`), and maps to **one Conventional Commit**
passing `cargo fmt`, `cargo clippy -D warnings`, and `cargo test --workspace`.

---

## 2. Architecture Decisions

1. **Zero new transitive crates for `greencam-plugin`, 3 pure-Rust crates for JPEG:** `serde` (`1.0.230`), `toml` (`1.2.3+spec-1.1.0`), and `naga` (`31.0.1`) are already locked in `Cargo.lock`. Enabling `"jpeg"` on `greencam-gpu`'s already-locked `image = "0.25"` adds only pure-Rust `zune-core`, `zune-jpeg`, and `jpeg-encoder` (zero C/nasm build deps), supporting **JPEG, PNG, and animated GIF** cleanly in `image-sticker.gcplug`.
2. **Acyclic boundaries preserved (`AM-4`, `9.7-4`):** `greencam-plugin` runtime `[dependencies]` link `greencam-core` ONLY (never `greencam-gpu`, `greencam-io`, `wgpu`, or `wasmi`). Headless OS-blind integration tests live in `crates/greencam-plugin/tests/` (using `greencam-gpu` in `[dev-dependencies]`); Linux hardware V4L2/`v4l2loopback` QA and system-gate tests live in `crates/greencam-io/` (using `greencam-plugin` in `[dev-dependencies]`), keeping `#[cfg(target_os)]` strictly inside `greencam-io`.
3. **Additive Tier-1 filter path in `greencam-gpu`:** Keep M2's `PluginShaderDesc` (`Interactive`, binding 0 only) and built-in `filter_builtin.wgsl` untouched; add `FilterPluginShaderDesc` with the 5-binding filter layout (`uniform` + `src_tex` + `cam_tex` + `mask_tex` + `linear_sampler`) and pre-built `[BindGroup; 2]` off the hot path so `frame_loop.rs` stays 100% `create_*`-free and zero-allocation.
4. **Strict 2-plugin scope (`AM-34`):** Ship only `plugins/tint-color.gcplug` (WGSL filter) and `plugins/image-sticker.gcplug` (JPEG/PNG/GIF overlay), covering all five `03` §4 parameter kinds (`color`, `slider`, `choice`, `vec2`, `toggle`) for M5 Dynamic Inspector readiness without bloating M4.

---

## 3. Dependency Graph & Parallelization Map

```text
Task 1 (Workspace skeleton: crates/greencam-plugin Cargo.toml + state.rs + manifest.rs + path containment)
   │
   ├──► Task 2 (plugin: lint.rs naga AM-21 loop lint + Tier-1 binding check + shader_lint_rejects_unbounded test)
   ├──► Task 3 (plugin: uniform.rs Tier1UniformHeader + std140 ParamLayout + pack_tier1_uniforms + OverlayEval + abi_size_assertions test)
   ├──► Task 4 (gpu: enable image "jpeg" feature + AssetSource::{JpegFile, EncodedJpegBytes} + texture.rs unit tests)
   └──► Task 5 (gpu: OPEN-8 verify_uniform_limits + FilterPluginShaderDesc + compositor/recovery Tier-1 filter dispatch)
           │
           ├── (after Tasks 1, 2, 3) ────────► Task 6 (plugin: host.rs PluginRegistry discovery + PluginHost zero-alloc runtime)
           └── (after Tasks 1, 4, 5, 6) ─────► Task 7 (plugins/{tint-color,image-sticker}.gcplug + tiny PNG/JPEG/GIF assets)
                                                  │
                                                  ├──► Task 8 (plugin: fixture_declarative_proof_plugins E2E + OPEN-8 + 300-frame countme test)
                                                  └──► Task 9 (io: m4_plugin_qa runner + system_gate_m4_plugins_p95 + benches & full M4 exit gates)
```

### Multi-agent / parallel execution guide

* **Sequential foundation:** **Task 1** adds `crates/greencam-plugin` to `[workspace] members`, implements `state.rs` + `manifest.rs`, and declares stub `pub mod lint; pub mod uniform; pub mod host;` in `crates/greencam-plugin/src/lib.rs` (matching M2's `crates/greencam-gpu/src/lib.rs` pattern) so Wave A agents never collide on `lib.rs`.
* **Parallel wave A (after Task 1):** up to 4 agents can work concurrently on **Task 2 (`plugin/lint.rs`)**, **Task 3 (`plugin/uniform.rs`)**, **Task 4 (`gpu/texture.rs` JPEG)**, and **Task 5 (`gpu/compositor` + `limits` + `recovery` Tier-1 filter & `OPEN-8`)** — strictly disjoint source files! *(Note: Task 4 updates `Cargo.lock` for `image` `"jpeg"`; run Wave A in isolated worktrees per `AGENTS.md`, or run Task 4 before concurrent `--locked` clippy runs if sharing a single working tree.)*
* **Wave B:** **Task 6 (`plugin/host.rs` + `lib.rs` re-exports)** lands once Tasks 2 & 3 finish.
* **Wave C:** **Task 7 (2 proof plugins under `plugins/`)** lands once Tasks 4, 5 & 6 finish.
* **Parallel wave D (after Task 7):** **Task 8 (`fixture_declarative_proof_plugins`)** and **Task 9 (`m4_plugin_qa` + `system_gate_m4_plugins_p95` + final M4 gates)** execute cleanly (run final workspace-wide gates at Task 9).

---

## 4. Ordered Task Breakdown

### Phase 1: Crate Skeleton, `PluginState` & `PluginManifest`

#### Task 1: Create `greencam-plugin` crate with frozen `PluginState` and strict `PluginManifest` loader

* **Commit prefix:** `feat(plugin):`
* **Description:** Add `"crates/greencam-plugin"` to root `Cargo.toml` `[workspace] members`. Create `crates/greencam-plugin/Cargo.toml` inheriting `[workspace.package]` and `[workspace.lints]` (`unsafe_code = "forbid"`) with runtime `[dependencies]` `greencam-core`, `serde = { version = "1", features = ["derive"] }`, `toml = "1"`, and `naga = { version = "31", default-features = false, features = ["wgsl-in"] }`, plus `[dev-dependencies]` `greencam-gpu` and `countme = { version = "3.0.1", features = ["enable"] }`. Implement `src/state.rs` (exact 4-variant `PluginState`, `RejectionReason`, `PluginTier`, `PluginDiagnostics` per [`spec.md`](spec.md) §5.1) and `src/manifest.rs` (`PluginManifest`, `ParamDescriptor` with `#[serde(tag = "kind", rename_all = "lowercase")]` and `#[serde(deny_unknown_fields)]`, `ShaderEntry`, `AssetEntry`, `AssetKind`, `PluginLimits`, directory-name-to-`id` check, `api_version == HOST_API_VERSION` check, host-derived `trusted = false`, `wasm` Tier-2 rejection, `requires[]` capability resolution, trust-tier ceilings, and canonicalized `is_file()` path-containment helper covering `manifest.toml`, shaders, and assets per [`spec.md`](spec.md) §5.2). Declare stub `pub mod host; pub mod lint; pub mod uniform;` alongside `pub mod manifest; pub mod state;` in `src/lib.rs` (empty stub files for `host.rs`/`lint.rs`/`uniform.rs`) so Wave A tasks touch zero shared files.
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-plugin` passes unit tests covering: valid filter & overlay manifests, unknown TOML key rejected, invalid/duplicate/mismatching `id`, `api_version != 1 -> Rejected(ApiVersion)`, `wasm = "plugin.wasm" -> Rejected(Tier2Unavailable)`, unknown capability -> `Rejected(CapabilityUnavailable)`, untrusted shader (> 2) and asset (> 16) caps, all 5 `ParamKind` bounds/NaN checks, `..` and symlink path-traversal rejection, and exact 4-variant `PluginState` exhaustiveness.
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates` passes (`cfg_scan_only_greencam_io`).
  * [ ] `Cargo.lock` adds **0** new transitive crates for `greencam-plugin`.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin`
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** None
* **Files touched:** `Cargo.toml`, `Cargo.lock`, `crates/greencam-plugin/Cargo.toml`, `crates/greencam-plugin/src/{lib.rs,state.rs,manifest.rs,lint.rs,uniform.rs,host.rs}` *(stubs only for `lint`/`uniform`/`host`)*
* **Estimated scope:** M (6 files + 3 empty stubs)

#### Checkpoint 1: Crate Skeleton & Manifest Gate Verified (after Task 1)

* [ ] `greencam-plugin` builds cleanly under MSRV `1.92` with `unsafe_code = "forbid"`
* [ ] `cargo test --workspace` passes

---

### Phase 2: Shader Lint, Uniform Packing & `greencam-gpu` Extensions (Parallel Wave A)

#### Task 2: Implement load-time `naga` WGSL lint gate and `shader_lint_rejects_unbounded` exit test

* **Commit prefix:** `feat(plugin):`
* **Description:** Implement `crates/greencam-plugin/src/lint.rs` per [`spec.md`](spec.md) §5.3: lexical `WHILE_NOT_ALLOWED` pre-pass (skipping comments/strings), `naga 31` WGSL parse + validate, `ARRAY_OVER_LIMIT` (`<= 1024`), `UNIFORM_BOUND` (runtime-sized arrays + uniform/storage/arg loop bounds), `LOOP_UNBOUNDED` (recursive including nested loops: constant-init `i32`/`u32` counter, constant-bounded top guard or `break if` with trip `<= 1024`, single literal `+ 1` step), plus Tier-1 filter entry-point and binding contract checks (`validate_tier1_filter_wgsl(..., max_uniform_bytes: usize, ...)` decoupled from `ParamLayout`: `@group(0) @binding(0)` uniform span via `module.types[ty].inner.size(module.to_ctx())` `<= MAX_UNIFORM_BYTES` and `<= max_uniform_bytes`, `@binding(1..=3)` `texture_2d<f32>`, `@binding(4)` non-comparison `sampler`, zero storage buffers/textures). Add the named M4 exit test `crates/greencam-plugin/tests/shader_lint_rejects_unbounded.rs`.
* **Acceptance criteria:**
  * [ ] `shader_lint_rejects_unbounded` proves every AM-21 lint ID (`WHILE_NOT_ALLOWED`, `LOOP_UNBOUNDED`, `UNIFORM_BOUND`, `ARRAY_OVER_LIMIT`) plus storage-binding, comparison-sampler, oversized-uniform-struct, and missing-entry-point violations return `Err(PipelineError::ShaderRejected(_))` with the exact lint ID in the message.
  * [ ] Valid shaders (loop-free tint shader + constant-bounded `for` loop with `while` inside comments) pass cleanly.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin --test shader_lint_rejects_unbounded`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-plugin/src/lint.rs`, `crates/greencam-plugin/tests/shader_lint_rejects_unbounded.rs`
* **Estimated scope:** M (2 files)

#### Task 3: Implement `Tier1UniformHeader`, `ParamLayout`, zero-alloc uniform/overlay evaluation, and `abi_size_assertions` exit test

* **Commit prefix:** `feat(plugin):`
* **Description:** Implement `crates/greencam-plugin/src/uniform.rs` per [`spec.md`](spec.md) §5.4: `#[repr(C)] Tier1UniformHeader` (32 B, compile-time `size_of == 32` and `align_of == 4`), load-time WGSL `std140` `ParamLayout` compiler (enforcing `total_bytes <= manifest.effective_max_uniform_bytes()`), zero-allocation `pack_tier1_uniforms()` (matching `layer.params` by name, writing in `index` order, with NaN/range clamping and default fallback), and zero-allocation `OverlayEval` / `eval_overlay_layer(manifest, layer)`. Add the named M4 exit test `crates/greencam-plugin/tests/abi_size_assertions.rs`.
* **Acceptance criteria:**
  * [ ] `abi_size_assertions` compiles and passes `size_of`/`align_of` assertions for `FrameContext` (24/8), `UpdateResult` (12/4), `Tier1UniformHeader` (32/4), `MatteEdge` (8/4), `Landmark3D` (12/4), `HandLandmarks` (260/4), and `GestureFlags` (4/4).
  * [ ] Unit tests prove `UpdateResult::validate` rejects bad magic, wrong `abi_version`, and `uniform_len > 65_536`; `pack_tier1_uniforms` produces exact `std140` byte offsets for all 5 param kinds, clamps NaN/out-of-range values to defaults, rejects buffers smaller than `layout.total_bytes`, and performs zero heap allocations.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin --test abi_size_assertions`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-plugin/src/uniform.rs`, `crates/greencam-plugin/tests/abi_size_assertions.rs`
* **Estimated scope:** M (2 files)

#### Task 4: Add JPEG asset decoding (`image` `"jpeg"` feature) to `greencam-gpu::texture`

* **Commit prefix:** `feat(gpu):`
* **Description:** Update `crates/greencam-gpu/Cargo.toml` to enable `"jpeg"` alongside `"png"` on `image = "0.25"` (`features = ["png", "jpeg"]`, updating `Cargo.lock` with pure-Rust `zune-core`, `zune-jpeg`, `jpeg-encoder`). Extend `crates/greencam-gpu/src/texture.rs` per [`spec.md`](spec.md) §5.6A: add `AssetSource::JpegFile(PathBuf)` and `AssetSource::EncodedJpegBytes(Arc<[u8]>)`, share `decode_static_image(bytes, ImageFormat, label, limits)` switching PNG from `.with_guessed_format()` to explicit `ImageFormat::Png` alongside `ImageFormat::Jpeg` (passing `label` into error messages instead of hardcoded `"png:"`), enforce `MAX_ASSET_DIMENSION` and RGBA8 `decoded_byte_budget` before `to_rgba8()`, and verify `TextureManager` VRAM accounting and `GpuDeviceLost` disk re-decode for JPEG assets.
* **Acceptance criteria:**
  * [ ] Unit tests in `texture.rs` prove valid JPEG bytes/files decode to opaque RGBA8 `layers == 1` textures, corrupt/wrong-format bytes return `AssetError::Decode` naming `"jpeg"`/`"png"`, oversized JPEGs return `AssetError::BudgetExceeded` -> `PipelineError::AssetBudgetExceeded`, and `GpuDeviceLost` re-decodes `JpegFile` from disk with `resident_decoded_bytes == 0`.
  * [ ] `Cargo.lock` adds only pure-Rust permissive crates (`zune-core`, `zune-jpeg`, `jpeg-encoder` — `MIT OR Apache-2.0 OR Zlib` / `(MIT OR Apache-2.0) AND IJG`) — zero GPL/AGPL or native build deps.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu texture`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-gpu/Cargo.toml`, `Cargo.lock`, `crates/greencam-gpu/src/texture.rs`
* **Estimated scope:** S (3 files)

#### Task 5: Add `OPEN-8` uniform-limit verifier and Tier-1 filter plugin shader dispatch in `greencam-gpu`

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `UniformLimitReport` and `verify_uniform_limits()` (with `align > 0 && align.is_power_of_two()` guard) in `crates/greencam-gpu/src/limits.rs` (`OPEN-8`, [`spec.md`](spec.md) §5.6C). Extend `crates/greencam-gpu/src/compositor/mod.rs` and `frame_loop.rs` per [`spec.md`](spec.md) §5.6B: add `PluginShaderKind::{Interactive, Filter}`, `FilterPluginShaderDesc` (`Rgba8Unorm`, `blend: None`), `filter_plugin_bgl` (5 bindings: `VERTEX | FRAGMENT` dynamic uniform `MAX_UNIFORM_BYTES` without reusing `FRAGMENT`-only `uniform_entry()`, plus `src_tex`, `cam_tex`, `mask_tex`, `linear_sampler`), `register_filter_plugin_shader()` (rejecting duplicate `plugin_id`s), off-hot-path `[BindGroup; 2]` rebuilds in `sync_pipelines` (binding `NonZeroU64::new(MAX_UNIFORM_BYTES as u64)`, skipping `warm_filter` for external filters while still calling `warm_blur` when `scale != Full`), and update `encode_filter` to accept `input: &LayerFrameInput<'_>` and dispatch external `LayerKind::Filter` layers matching `PluginShaderKind::Filter` (`PassScale::{Full, Half, Quarter}`, uniform-overrun rejection `AM-27`, clean skip when quarantined/unregistered or `filter_bind_groups.is_none()`). Wire `RenderEngine::register_filter_plugin_shader()`, `verify_uniform_limits()`, `self.need_sync = true` on filter registration/unquarantine, and kind-aware TDR quarantine/re-registration in `crates/greencam-gpu/src/recovery.rs`. Add headless pixel + quarantine + `OPEN-8` tests in `crates/greencam-gpu/tests/composable_layers.rs`.
* **Acceptance criteria:**
  * [ ] All existing M2/M3 `greencam-gpu` tests pass unchanged (`composable_layers`, `device_lost_recovery_quarantine`, `render_loop_alloc`, `output_pack_ring`).
  * [ ] New tests prove: (a) a registered Tier-1 filter plugin samples `src_tex` + `mask_tex` + dynamic uniform buffer at `Full`, `Half`, and `Quarter` scale; (b) `uniform_bytes.len() > 65_536` increments `uniform_overruns` and skips the pass; (c) simulated `GpuDeviceLost` quarantines the filter plugin (skipping it without falling back to `filter_builtin`) and `unquarantine_shader` restores it; (d) `verify_uniform_limits` passes on live headless `wgpu::Limits`; (e) `render_loop_alloc` `create_*` source scan on `frame_loop.rs` passes!
* **Verification:**
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-gpu/src/limits.rs`, `crates/greencam-gpu/src/compositor/mod.rs`, `crates/greencam-gpu/src/compositor/frame_loop.rs`, `crates/greencam-gpu/src/recovery.rs`, `crates/greencam-gpu/tests/composable_layers.rs`
* **Estimated scope:** L (5 files)

#### Checkpoint 2: Lint, Uniforms, JPEG & GPU Tier-1 Filter Dispatch Verified (after Tasks 2–5)

* [ ] `cargo fmt --all -- --check` passes
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes
* [ ] `cargo test --workspace` passes (including `render_loop_alloc` source scan)

---

### Phase 3: Plugin Registry, Zero-Alloc Host & 2 Proof Plugins

#### Task 6: Implement `PluginRegistry` (discovery & load) and zero-alloc `PluginHost` in `greencam-plugin`

* **Commit prefix:** `feat(plugin):`
* **Description:** Implement `crates/greencam-plugin/src/host.rs` per [`spec.md`](spec.md) §5.5: `LoadedPlugin`, `PreparedLayer` (lifetime-free `Copy`), `PluginRegistry` (`discover_from_dirs`, `load_package`, `plugins`, `get`, `instantiate_layer`, `set_state`), and `PluginHost` (single flat heap-allocated `Box<[u8]>` uniform scratch pool of `max_layers × MAX_UNIFORM_BYTES`, `wasm_instance_count() == 0`, zero-allocation `prepare_frame()` + `uniform_slice(slot, len)`). Add top-level flat re-exports in `crates/greencam-plugin/src/lib.rs`. Wire full pipeline: canonicalized `is_file()` manifest parse → `api_version` → `wasm` Tier-2 gate → `requires[]` → ceilings → `ParamLayout` → `lint::validate_tier1_filter_wgsl(..., layout.total_bytes.min(effective_max_uniform_bytes), ...)` → asset file presence/size check.
* **Acceptance criteria:**
  * [ ] Unit tests prove deterministic lexicographic discovery across directories, duplicate `id` rejection, rejected packages stay visible in `plugins()` with exact `PluginState::Rejected(reason)` while excluded from active lookup, `instantiate_layer()` populates manifest defaults, `wasm_instance_count() == 0`, and `prepare_frame()` allocates zero heap bytes over 300 iterations (verified via `countme::Count<T>` loop record matching `render_loop_alloc.rs`, plus asserting zero capacity/pointer growth on pre-allocated buffers).
* **Verification:**
  * [ ] `cargo test -p greencam-plugin`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Tasks 2, 3
* **Files touched:** `crates/greencam-plugin/src/host.rs`, `crates/greencam-plugin/src/lib.rs`
* **Estimated scope:** M (2 files)

#### Task 7: Add the 2 minimal proof plugins (`plugins/tint-color.gcplug` and `plugins/image-sticker.gcplug`)

* **Commit prefix:** `feat(plugins):`
* **Description:** Author the 2 first-party Tier-1 declarative `.gcplug` bundles under `plugins/` per [`spec.md`](spec.md) §5.7:
  1. `plugins/tint-color.gcplug/manifest.toml` + `shaders/tint.wgsl` (linear-space IEC 61966-2-1 sRGB round-trip, `All`/`BackgroundOnly`/`ForegroundOnly` mask scoping, `color` + `strength` params, zero loops).
  2. `plugins/image-sticker.gcplug/manifest.toml` + tiny synthetic 32×32 assets (`assets/badge.png` with transparent border, `assets/frame.jpg` opaque RGB JPEG, `assets/pulse.gif` 2-frame animated GIF with 200 ms delay; `< 4 KiB` combined) with all 5 overlay params (`asset` choice, `position`/`size` vec2, `opacity` slider, `visible` toggle).
* **Acceptance criteria:**
  * [ ] Both packages are discovered and loaded cleanly by `PluginRegistry::discover_from_dirs(&[Path::new("plugins")])` with `PluginState::Enabled`, `trusted == false`, and `wasm_instance_count() == 0`.
  * [ ] `tint.wgsl` passes both `greencam-plugin::lint` and `greencam-gpu::lint`.
  * [ ] All 3 assets (`badge.png`, `frame.jpg`, `pulse.gif`) decode cleanly via `greencam-gpu::texture::decode_asset` and keep total size `< 4 KiB`.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin`
  * [ ] `rayloc scan --staged`
* **Dependencies:** Tasks 4, 5, 6
* **Files touched:** `plugins/tint-color.gcplug/manifest.toml`, `plugins/tint-color.gcplug/shaders/tint.wgsl`, `plugins/image-sticker.gcplug/manifest.toml`, `plugins/image-sticker.gcplug/assets/{badge.png,frame.jpg,pulse.gif}`
* **Estimated scope:** S (6 small files)

#### Checkpoint 3: End-to-End Discovery & Proof Packages Verified (after Tasks 6–7)

* [ ] Both proof plugins discover, lint, and decode cleanly with 0 Wasm instances
* [ ] `cargo test --workspace` passes

---

### Phase 4: Named M4 Exit Tests, Visual QA Runner & System Gate Re-Run

#### Task 8: Implement `fixture_declarative_proof_plugins` E2E exit test (`OPEN-8` + zero-alloc + M3 output)

* **Commit prefix:** `test(plugin):`
* **Description:** Implement `crates/greencam-plugin/tests/fixture_declarative_proof_plugins.rs` (OS-blind, zero `#[cfg(target_os)]`) per [`spec.md`](spec.md) §7 & §9:
  1. Discovers `plugins/tint-color.gcplug` and `plugins/image-sticker.gcplug` from `<workspace_root>/plugins/`.
  2. Asserts `PluginHost::wasm_instance_count() == 0` (**0.0 ms** Wasm overhead).
  3. Verifies **`OPEN-8`** via `engine.verify_uniform_limits()` and prints the `UniformLimitReport`.
  4. Loads `tint.wgsl` into `RenderEngine::register_filter_plugin_shader` and `badge.png`, `frame.jpg`, `pulse.gif` into `TextureManager` + overlay slots.
  5. Pixel-verifies: (a) `tint-color` at `All`, `BackgroundOnly`, `ForegroundOnly`, and `PassScale::Half`; (b) `image-sticker` rendering PNG (transparent border preserved, no dark fringe), JPEG (opaque), and animated GIF (slice 0 at `0 ms` vs slice 1 at `250 ms` differ); (c) `PersonCutout` depth ordering (sticker below vs above cutout, `AM-30`) and 2 consecutive `image-sticker` instances batching into 1 pass / 0 swaps (`AM-28`); (d) M3 `OutputReadbackRing` (YUYV) delivering valid readback frames with both plugins active; (e) simulated `GpuDeviceLost` quarantining `tint-color` while stickers re-decode from disk and `unquarantine_shader` restores `tint-color`; (f) **300-frame steady-state loop** asserting **zero `countme` allocation growth** across `PluginHost::prepare_frame` + `RenderEngine::render_frame`.
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-plugin --test fixture_declarative_proof_plugins` passes headlessly on all platforms with zero warnings and zero `#[cfg(target_os)]`.
  * [ ] `cfg_scan_only_greencam_io` passes.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin --test fixture_declarative_proof_plugins -- --nocapture`
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates`
* **Dependencies:** Task 7
* **Files touched:** `crates/greencam-plugin/tests/fixture_declarative_proof_plugins.rs`
* **Estimated scope:** M (1 file)

#### Task 9: Add Linux M4 visual QA runner, M4 system-gate re-run, and execute all M4 exit gates

* **Commit prefix:** `feat(io):`
* **Description:** Add `greencam-plugin` to `crates/greencam-io/Cargo.toml` `[dev-dependencies]` ONLY (runtime `[dependencies]` stay `plugin`-free and `wgpu`-free). Add:
  1. `crates/greencam-io/examples/m4_plugin_qa.rs` — extends the M3 `m3_vcam_qa` pattern by discovering `plugins/{tint-color,image-sticker}.gcplug` via `greencam-plugin`, supporting `--tint-strength`, `--sticker png|jpeg|gif`, `--mock`, `--pipewire`, `--output /dev/video10`, and streaming live through `RenderEngine` + M3 `OutputReadbackRing` + `OutputRouter` for live OBS + Chrome visual QA.
  2. `crates/greencam-io/tests/system_gate_m4_plugins_p95.rs` — non-ignored 300-frame headless test + `#[ignore]` real hardware Linux V4L2 → `tint-color` + `image-sticker` → M3 `v4l2loopback` system gate reporting per-stage `StageHistogram` median & p95 (`Capture`, `Control = 0.0 ms`, `Composite`, `Output`, `Total active`) against `SYSTEM_GATE_RAW_YUV_P95_NS` (`11.5 ms`) / `SYSTEM_GATE_MJPG_30HZ_P95_NS` (`22.0 ms`, `AM-25`).
  3. Execute all local verification gates in §6 and record before/after `composite_5layers_1080p` + `render_loop_alloc` median & p95 numbers in the M4 PR report.
* **Acceptance criteria:**
  * [ ] `cargo run -p greencam-io --all-features --example m4_plugin_qa -- --mock --frames 30` runs cleanly headlessly and prints stage histograms + active plugin states.
  * [ ] Headless `system_gate_m4_plugins_p95` passes under `cargo test --workspace`; `#[ignore]` hardware variant compiles cleanly with exact `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1` setup comment.
  * [ ] All local gates in §6 exit `0`.
* **Verification:**
  * [ ] `cargo run -p greencam-io --all-features --example m4_plugin_qa -- --mock --frames 30`
  * [ ] `cargo test -p greencam-io --all-features --test system_gate_m4_plugins_p95`
  * [ ] `cargo bench -p greencam-gpu --bench composite_5layers_1080p`
  * [ ] `cargo bench -p greencam-gpu --bench render_loop_alloc`
  * [ ] `cargo fmt --all -- --check`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `cargo test --workspace`
  * [ ] `python3 scripts/check-docs.py --strict`
  * [ ] `rayloc scan --staged`
* **Dependencies:** Tasks 7, 8
* **Files touched:** `crates/greencam-io/Cargo.toml`, `crates/greencam-io/examples/m4_plugin_qa.rs`, `crates/greencam-io/tests/system_gate_m4_plugins_p95.rs`
* **Estimated scope:** M (3 files)

---

## 5. Risks & Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| WGSL `std140` struct padding mismatch between `PluginManifest.params[]` and a plugin's `.wgsl` uniform struct | High | Compute exact WGSL alignment rules once at load in `ParamLayout` and cross-check the parsed `naga` `@group(0) @binding(0)` struct byte size at load time (`spec.md` §5.3–§5.4); fail with `PipelineError::ShaderRejected` before GPU compilation |
| Adding `FilterPluginShaderDesc` breaks M2's `render_loop_alloc` `create_*` source scan or existing `Interactive` tests | High | Keep M2's `PluginShaderDesc` untouched; build all filter-plugin `[BindGroup; 2]` inside `LayerCompositor::sync_pipelines` (never in `frame_loop.rs`); verify via `render_loop_alloc`, `composable_layers`, and `device_lost_recovery_quarantine` (Task 5) |
| `cfg_scan_only_greencam_io` fails if Linux hardware QA code is placed inside `crates/greencam-plugin/` | High | Keep `crates/greencam-plugin/` 100% OS-blind; place Linux V4L2/`v4l2loopback` QA (`m4_plugin_qa.rs` + `system_gate_m4_plugins_p95.rs`) inside `crates/greencam-io/` with `greencam-plugin` as a dev-dependency only (Task 9) |
| Symlink or `..` traversal in `manifest.toml` `shaders[].path` / `assets[].path` reads arbitrary host files | High | Reject absolute paths / `..` segments syntactically, then canonicalize both package root and target path and assert `canonical_target.starts_with(&canonical_root)` (Task 1) |
| 3-channel RGB JPEG expands to 4-channel RGBA8 exceeding `max_texture_bytes_per_plugin` | Med | Keep `texture.rs`'s explicit `width * height * 4 <= budget` check prior to `to_rgba8()` alongside `image::Limits` (`max_image_width`/`max_image_height`/`max_alloc`) (Task 4) |
| Headless CI lacks real webcam and `/dev/video10` (`v4l2loopback`) | Med | All M4 logic, pixel verification, `OPEN-8`, quarantine, and 300-frame `countme` gates run headlessly under `cargo test --workspace`; hardware variants carry `#[ignore]` and unrun hardware gates are reported explicitly as gaps (`AGENTS.md`) |

---

## 6. Final M4 Exit-Gate Checklist

* [ ] `cargo fmt --all -- --check` — exit `0`
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` — exit `0`
* [ ] `cargo test --workspace` — exit `0` (includes `abi_size_assertions`, `shader_lint_rejects_unbounded`, `fixture_declarative_proof_plugins`, `cfg_scan_only_greencam_io`, `render_loop_alloc`, headless `system_gate_m4_plugins_p95`)
* [ ] `cargo bench -p greencam-gpu --bench composite_5layers_1080p` & `--bench render_loop_alloc` — median & p95 reported vs M2/M3 baseline (no regression)
* [ ] `OPEN-8` `UniformLimitReport` verified on live `wgpu::Limits` (`65,536 B` per plugin, alignment divisor, `8 × 64 KiB` active binding ceiling)
* [ ] Hardware `system_gate_m4_plugins_p95` (`#[ignore]`) and `m4_plugin_qa` live OBS + Chrome visual QA run on Linux hardware (or explicitly reported as an unrun hardware gap per `AGENTS.md`)
* [ ] New-dependency PR note included (`image` `"jpeg"` feature: `zune-core`/`zune-jpeg` `MIT OR Apache-2.0 OR Zlib`, `jpeg-encoder` `(MIT OR Apache-2.0) AND IJG`; locked `serde`/`toml`/`naga` in `greencam-plugin`)
* [ ] `python3 scripts/check-docs.py --strict` — exit `0`
* [ ] `rayloc scan --staged` — exit `0`
