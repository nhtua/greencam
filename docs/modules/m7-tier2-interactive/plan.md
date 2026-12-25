---
type: plan
summary: Dependency-ordered TDD implementation plan for AI agents team — 14 atomic tasks across 6 waves (Wave 0 + A–E), checkpoints, risk mitigations, and M7 exit-gate checklist
status: drafting
date: 2026-12-25
---

# Implementation Plan: M7 — Tier-2 Interactive `.gcplug` (`wasmi`) & Matting-Driven Proof Plugins

**Specs:** [`spec.md`](spec.md) · [`ui-ux.md`](ui-ux.md) · [`README.md`](README.md) · **Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 · **Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

This plan breaks **M7** into **14 atomic, dependency-ordered TDD tasks** (`Tasks 1–14`) across **6 execution waves** (**Wave 0 + Waves A–E**) designed for a parallel AI agents team. **Task 1** (sequential foundation) locks `wasmi` (`Cargo.lock` license audit, zero GPL/AGPL), freezes the `#[repr(C)]` `SilhouetteFrame` / `WasmUpdateInputHeader` ABI in `greencam-core`, adds `RejectionReason::WasmInvalid` + `last_trap_reason` (updating `host.rs` initializers so Wave 0 compiles cleanly), and scaffolds the locked standalone `plugins/wasm-src/` workspace + `scripts/build-wasm-plugins.sh`. **Host runtime and `pipeline.rs` interactive shader dispatch land in Waves B–C *before* the two bundled `.gcplug` folders enter `plugins/` in Wave D**, so every intermediate wave builds and passes tests cleanly with **zero file overlaps or lockfile races**.

---

## 2. Architecture Decisions

1. **Matting-driven Tier-2 scope (`README.md`, `spec.md` §1):** M7 delivers the complete `wasmi` sandbox, zero-swap blended interactive GPU passes, compact `64 × 36` silhouette field (`SilhouetteFrame`), and two proof plugins (`golden-aura.gcplug`, `soap-bubble-play.gcplug`) powered by M6's existing matting plane (`requires = ["matting"]`). `hands.mediapipe.v1` and `energy-orb.gcplug` are deferred to a later AI milestone while `WasmTrackingInput` (`536 B`) stays reserved and zero-filled in `WasmUpdateInputHeader` (`HOST_API_VERSION = 1`).
2. **Zero raw-pixel leakage & zero extra GPU readback (`spec.md` §6.1–§6.2):** `greencam-ai::SilhouetteExtractor` computes `SilhouetteFrame` (`2,360 B`, y-down output-preset space) directly from M6's existing CPU `u8` alpha matte on the Inference Thread (`< 50 µs`, 0 allocations) and publishes it over `AiChannelBus::silhouette`.
3. **Zero-swap hardware blending with per-plugin bind groups (`spec.md` §6.4):** `InteractivePluginShaderDesc` with `BlendMode::Additive` or `BlendMode::SrcOver` renders in-place onto `targets[*current].srgb_view` (`LoadOp::Load`, **0 ping-pong swaps**) with a per-`PluginEntry` 4-binding `@group(0)` (`uniforms`, `cam_tex`, `mask_tex`, `linear_sampler`), always branching on baked `entry.blend` (Inspector Blend Mode is read-only for interactive layers) and setting `need_sync = true` on registration and TDR unquarantine.
4. **Borrow-safe, zero-alloc `wasmi` lifecycle (`spec.md` §6.3):** One shared `OnceLock<wasmi::Engine>` backs `WasmModuleCache` (LRU-64) and static `load_package`; every `Store` builds from `compiled.module.engine()`. `prepare_frame` and `prepare_frame_with_ai` both borrow `&PluginRegistry` immutably, serializing `WasmUpdateInputHeader` once per frame and buffering traps into a pre-allocated `pending_traps` table applied via `apply_traps_to_registry(&mut registry, &config)` outside the hot borrow.

---

## 3. Dependency Graph & Parallelization Map

```text
Task 1 (Wave 0 Foundation: greencam-core ABI + LE helpers, wasmi/wat/criterion Cargo.lock audit,
        state.rs WasmInvalid + last_trap_reason + host.rs init, wasm_runtime.rs stub,
        locked plugins/wasm-src/ workspace + greencam-wasm-abi + scripts/build-wasm-plugins.sh)
   │
   ├──► Task 2 (greencam-ai: SilhouetteExtractor 64x36 + AiChannelBus::silhouette + MattingRunner)      [Wave A — parallel]
   ├──► Task 3 (greencam-plugin: manifest.rs Tier-2 validation/limits + lint.rs interactive WGSL)       [Wave A — parallel]
   ├──► Task 4 (greencam-plugin: wasm_runtime.rs Engine/LRU cache, validator, fuel/StoreLimits)         [Wave A — parallel]
   └──► Task 5 (greencam-gpu: InteractivePluginShaderDesc, per-entry blend bg, need_sync, TDR parity)   [Wave A — parallel]
           │
           ├── (after 3, 4) ──► Task 6 (greencam-plugin: uniform.rs pack_tier2_params, host.rs, manager/mod.rs, `wasmi_fuel_exhaustion`) [Wave B — parallel]
           └── (after 1, 2) ──► Task 7 (greencam-ui/app + runtime + window: StrKeys, commands, PortHandle, control_ns, controller)       [Wave B — parallel]
                                   │
                                   ├── (after 5, 6, 7) ──► Task 8 (greencam-ui/app/pipeline.rs: silhouette, interactive reg, hot-upgrade/uninstall) [Wave C — parallel]
                                   └── (after 7)       ──► Task 9 (greencam-ui/frontend/egui/panels: layer_stack, inspector read-only blend, diag) [Wave C — parallel]
                                                              │
                                                              ├── (after 6, 8) ──► Task 10 (plugins: `golden-aura.gcplug` guest + WGSL + wasm)      [Wave D — parallel]
                                                              └── (after 6, 8) ──► Task 11 (plugins: `soap-bubble-play.gcplug` guest + WGSL + wasm) [Wave D — parallel]
                                                                                      │
                                                                                      ├── (after 10, 11) ──► Task 12 (`fixture_tier2_proof_plugins` + `plugin_update_8_wasmi` bench)            [Wave E — parallel]
                                                                                      └── (after 10, 11) ──► Task 13 (docs/plugin-developer-guide.md Tier-2 authoring section)                                       [Wave E — parallel]
                                                                                                                │
                                                                                                                └── (after 9, 12, 13) ──► Task 14 (UI E2E `tier2_interactive_session` + full M7 exit gates)
```

### Multi-Agent Parallel Execution Guide

* **Wave 0 (Coordinator, 1 agent — Task 1):** Locks both root `Cargo.lock` and `plugins/wasm-src/Cargo.lock`, audits zero GPL/AGPL crates, freezes shared ABI types, updates `host.rs` `PluginDiagnostics` initializers so Wave 0 compiles cleanly, and creates module stubs + `scripts/build-wasm-plugins.sh`.
* **Wave A (4 parallel agents — Tasks 2, 3, 4, 5):** Strictly disjoint crate/file sets: `greencam-ai`, `greencam-plugin/{manifest,lint}.rs`, `greencam-plugin/wasm_runtime.rs`, and `greencam-gpu`.
* **Wave B (2 parallel agents — Tasks 6, 7):** `greencam-plugin/{uniform,host,manager/mod}.rs` + `wasmi_fuel_exhaustion` and `greencam-ui/{app,surface/runtime,frontend/egui/window}.rs` run concurrently on disjoint crates.
* **Wave C (2 parallel agents — Tasks 8, 9):** `pipeline.rs` (landing interactive shader registration BEFORE bundled `.gcplug` folders enter `plugins/`) and `frontend/egui/panels/` run concurrently on disjoint files.
* **Wave D (2 parallel agents — Tasks 10, 11):** `golden-aura.gcplug` and `soap-bubble-play.gcplug` build concurrently using `--locked` and disjoint `CARGO_TARGET_DIR` paths (`target/wasm-golden-aura` vs `target/wasm-soap-bubble`) with zero lockfile or build-dir collision.
* **Wave E (2 parallel agents — Tasks 12, 13) → Final Gate (Task 14):** Task 12 updates the 3 bundled-count tests and lands `fixture_tier2_proof_plugins` + `plugin_update_8_wasmi` bench concurrently with Task 13 updating `docs/plugin-developer-guide.md`; Task 14 runs the full UI E2E test (`tier2_interactive_session.rs`) and every `AGENTS.md` local gate.

---

## 4. Ordered Task Breakdown

### Phase 1: Foundation Contracts, `wasmi` Lockfile Audit & Guest Workspace Scaffold (Wave 0)

#### Task 1: Freeze `greencam-core` Tier-2 ABI, lock `wasmi`, extend `state.rs` & scaffold `plugins/wasm-src/`

* **Commit prefix:** `feat(core):`
* **Dependencies:** None
* **Description:**
  1. In `crates/greencam-core/src/abi.rs` and `lib.rs`, add `SILHOUETTE_GRID_W = 64`, `SILHOUETTE_GRID_H = 36`, `SILHOUETTE_GRID_LEN = 2304`, `WASM_INPUT_HEADER_BYTES = 2928`, `WASM_OUTPUT_HEADER_BYTES = 16`, `SilhouetteSummary`, `SilhouetteFrame`, `WasmTrackingInput`, and `WasmUpdateInputHeader` with compile-time `size_of`/`align_of`/`offset_of!` asserts and safe LE serialization helpers (`write_le_bytes`, `UpdateResult::from_le_bytes`) per [`spec.md`](spec.md) §6.1.
  2. In `crates/greencam-plugin/Cargo.toml`, add `wasmi` (MIT OR Apache-2.0, MSRV `≤ 1.92`), dev-deps `wat` (Apache-2.0 WITH LLVM-exception OR MIT) and `criterion = "0.7"`, and `[[bench]] name = "plugin_update_8_wasmi"`. Run `cargo fetch` + `cargo tree -p greencam-plugin` and audit `Cargo.lock` for **zero GPL/AGPL crates**.
  3. In `crates/greencam-plugin/src/state.rs`, add `RejectionReason::WasmInvalid(String)` (`Display`: `"wasm_invalid: {msg}"`) and `PluginDiagnostics::last_trap_reason: Option<String>` (keeping `PluginState` at 4 variants). Update the three `PluginDiagnostics { ... }` initializers in `crates/greencam-plugin/src/host.rs` (`last_trap_reason: None`) so the workspace compiles immediately. Add empty `crates/greencam-plugin/src/wasm_runtime.rs` + `pub mod wasm_runtime;` in `lib.rs`, and a minimal compiling placeholder `crates/greencam-plugin/benches/plugin_update_8_wasmi.rs`.
  4. Create the standalone `plugins/wasm-src/` Cargo workspace (outside root `Cargo.toml` members): `Cargo.toml` declaring members `["greencam-wasm-abi", "golden-aura", "soap-bubble-play"]`, full `no_std` `greencam-wasm-abi` crate (mirroring `greencam-core::abi` and `Tier1UniformHeader` verbatim with compile-time offset asserts), minimal crate stubs for `golden-aura` and `soap-bubble-play`, committed `plugins/wasm-src/Cargo.lock`, and `scripts/build-wasm-plugins.sh` (`--locked --target wasm32-unknown-unknown --release`).
* **Acceptance criteria:**
  * [ ] All compile-time size/align/offset asserts pass (`56`, `2360`, `536`, `2928` B) and LE round-trip unit tests pass in `greencam-core`.
  * [ ] `Cargo.lock` contains zero GPL/AGPL crates; `greencam-plugin` links `greencam-core` only; host workspace keeps `unsafe_code = "forbid"`.
  * [ ] Full `cargo test --workspace` compiles and passes unchanged.
* **Verification:**
  * [ ] `cargo test -p greencam-core`
  * [ ] `cargo test -p greencam-plugin`
  * [ ] `cargo test --manifest-path plugins/wasm-src/Cargo.toml --locked`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `Cargo.lock`, `crates/greencam-core/src/{abi.rs,lib.rs}`, `crates/greencam-plugin/{Cargo.toml,src/lib.rs,src/state.rs,src/host.rs,src/wasm_runtime.rs,benches/plugin_update_8_wasmi.rs}`, `plugins/wasm-src/{Cargo.toml,Cargo.lock,greencam-wasm-abi/**,golden-aura/{Cargo.toml,src/lib.rs},soap-bubble-play/{Cargo.toml,src/lib.rs}}`, `scripts/build-wasm-plugins.sh`
* **Estimated scope:** M

#### Checkpoint 1: Foundation Contracts & Lockfiles Verified (after Task 1)

* [ ] `cargo test --workspace` passes unchanged
* [ ] Zero GPL/AGPL crates in `Cargo.lock`; `cfg_and_abi_gates` green
* [ ] Both root and `plugins/wasm-src/` lockfiles committed; stubs ready for Wave A

---

### Phase 2: Core Planes — Silhouette Channel, Manifest/Lint, `wasmi` Sandbox & GPU Blend Passes (Parallel Wave A)

#### Task 2: Implement `SilhouetteExtractor` & `AiChannelBus::silhouette` in `greencam-ai`

* **Commit prefix:** `feat(ai):`
* **Dependencies:** Task 1 *(parallel with Tasks 3, 4, 5)*
* **Description:** Implement [`spec.md`](spec.md) §6.2:
  1. Create `crates/greencam-ai/src/silhouette.rs` implementing `SilhouetteExtractor` with pre-allocated `prev_grid: [u8; 2304]`: zero-allocation `extract_into(...)` downscaling both `MaskFormat::AlphaR8` and `MaskFormat::FgrAlphaRgba8` strictly inside `frame.uv_rect` (un-padding letterbox into y-down normalized output-preset UV space) into the `64 × 36` grid, computing `coverage`, `bbox_uv`, alpha-weighted `centroid_uv`, and frame-to-frame L1 `motion_energy`, plus `reset()`.
  2. Add `pub silhouette: TripleProducer<SilhouetteFrame>` / `TripleConsumer<SilhouetteFrame>` to `AiChannelProducers` / `AiChannelBus` in `channel.rs`.
  3. Wire `SilhouetteExtractor` into `MattingRunner` in `scheduler.rs` (publishing `out.silhouette` after `out.matting`; calling `extractor.reset()` inside `MattingRunner::reset_state()`).
* **Acceptance criteria:**
  * [ ] Unit tests verify `AlphaR8` and `FgrAlphaRgba8` extraction, `uv_rect` letterbox un-padding, `coverage`/`bbox_uv`/`centroid_uv` on synthetic circles, `motion_energy > 0` on moving masks and `0.0` on static masks, and `reset()` clearing motion history.
  * [ ] Zero heap allocations inside `extract_into`; existing `greencam-ai` tests remain green.
* **Verification:**
  * [ ] `cargo test -p greencam-ai`
  * [ ] `cargo clippy -p greencam-ai --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ai/src/{lib.rs,silhouette.rs,channel.rs,scheduler.rs}`
* **Estimated scope:** M (4 files)

#### Task 3: Enable Tier-2 manifest validation, fuel/memory ceilings & interactive WGSL lint in `greencam-plugin`

* **Commit prefix:** `feat(plugin):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 4, 5)*
* **Description:** Implement [`spec.md`](spec.md) §6.3A–B:
  1. In `crates/greencam-plugin/src/manifest.rs`: enable `kind = "interactive"` (explicit or inferred when `wasm` is `Some`), require `wasm` to be package-contained lowercase `.wasm`, enforce `1` shader pass with `blend in {Additive, SrcOver, Replace}` (default `SrcOver`) and `assets.is_empty()` for M7, reject `wasm` on `Filter`/`Overlay`, and validate `limits.wasmi_fuel` (`1..=150_000`), `limits.linear_memory_bytes` (`65_536..=4_194_304`), and `limits.max_uniform_bytes` (when declared: `16..=65_536` and multiple of `16`). Update the M4 `Tier2Unavailable` manifest test to cover the new Tier-2 rules.
  2. In `crates/greencam-plugin/src/lint.rs`: add `validate_tier2_interactive_wgsl(source, vertex_entry, fragment_entry, max_uniform_bytes, blend, limits)` enforcing Stage A/B loop/array lint, rejecting `@group(1)` (`BINDING_OUTSIDE_GROUP_0`), allowing 4-binding `@group(0)` (`uniforms`, optional `cam_tex`, `mask_tex`, `linear_sampler`) for `Additive`/`SrcOver`, and 5-binding `@group(0)` for `Replace`.
* **Acceptance criteria:**
  * [ ] Unit tests verify valid Tier-2 manifests and reject `wasmi_fuel == 0` / `> 150_000`, `linear_memory_bytes < 65_536` / `> 4 MiB`, non-16-byte-multiple `max_uniform_bytes`, non-`.wasm` paths, path traversal, `assets[]` on interactive manifests, and `wasm` with `kind = "filter"`.
  * [ ] Unit tests verify `validate_tier2_interactive_wgsl` accepts valid 4-binding `Additive`/`SrcOver` and 5-binding `Replace` shaders and rejects `src_tex` on 4-binding blend shaders, `@group(1)` bindings, `while`, unbounded loops, storage buffers, and oversized uniform spans.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin --lib manifest::`
  * [ ] `cargo test -p greencam-plugin --lib lint::`
  * [ ] `cargo clippy -p greencam-plugin --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-plugin/src/{manifest.rs,lint.rs}`
* **Estimated scope:** M (2 files)

#### Task 4: Implement `wasmi` sandbox runtime (`shared_wasm_engine`, `WasmModuleCache` & `WasmPluginInstance`)

* **Commit prefix:** `feat(plugin):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 3, 5)*
* **Description:** Implement `crates/greencam-plugin/src/wasm_runtime.rs` per [`spec.md`](spec.md) §6.3C:
  1. `shared_wasm_engine() -> &'static wasmi::Engine` (`OnceLock`, `consume_fuel(true)`), `WasmModuleCache` (`64`-entry LRU keyed by SHA-256 of `.wasm` bytes).
  2. `validate_and_compile_wasm`: enforces `8..=MAX_WASM_BYTES`, rejects any module with `>= 1` host import (`RejectionReason::WasmInvalid`), validates exact required exports (`memory`, `gc_input_ptr`, `gc_input_cap`, `gc_output_ptr`, `gc_output_cap`, `gc_init`, `gc_update`) and function signatures.
  3. `WasmPluginInstance`: creates `Store::new(compiled.module.engine(), WasmStoreLimits::new(linear_memory_bytes))`, validates buffer capacities with `checked_add`, calls `gc_init()` with fresh fuel, and executes `update(...)` with fresh fuel, checked pointer arithmetic, `UpdateResult::validate()`, `active == 0` fast-skip, non-empty active uniform check, 16-byte alignment ceiling check, and zero heap allocations on the success path.
* **Acceptance criteria:**
  * [ ] Unit tests using inline `wat` fixtures cover valid `init`/`update` (`active = 0` & `active = 1`), deterministic fuel exhaustion, linear memory growth past `4 MiB`, forbidden host imports, missing/wrong-signature exports, bad magic/version, `uniform_len == 0` when active, `uniform_len > ceiling` (incl. 16-byte rounding overflow), integer-overflowing guest pointers (`0xFFFF_FFF0`), and LRU eviction past 64 modules.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin --lib wasm_runtime::`
  * [ ] `cargo clippy -p greencam-plugin --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-plugin/src/wasm_runtime.rs`
* **Estimated scope:** M (1 file)

#### Task 5: Implement zero-swap `Additive`/`SrcOver` & ping-pong `Replace` interactive pipelines in `greencam-gpu`

* **Commit prefix:** `feat(gpu):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 3, 4)*
* **Description:** Implement [`spec.md`](spec.md) §6.4:
  1. In `crates/greencam-gpu/src/compositor/mod.rs`: keep `PluginShaderDesc` / `register_plugin_shader` unchanged. Add `InteractivePluginShaderDesc<'a> { plugin_id, wgsl, vertex_entry, fragment_entry, blend }`, `interactive_blend_bgl` (4 bindings: dynamic uniform, `cam_tex`, `mask_tex`, `linear_sampler`), per-`PluginEntry` `interactive_blend_bg: Option<wgpu::BindGroup>` + `blend: BlendMode`, and `register_interactive_plugin_shader` (`Additive` / premultiplied `SrcOver` targeting `Rgba8UnormSrgb`, `Replace` reusing `filter_plugin_bgl`). Rebuild each interactive `PluginEntry`'s bind group inside `sync_pipelines` (never in the frame loop).
  2. In `crates/greencam-gpu/src/compositor/frame_loop.rs`: update `encode_interactive` to always branch on registered `entry.blend` (never mutable `layer.blend`), guard `input.uniform_bytes.is_empty() || input.uniform_bytes.len() % 4 != 0`, render `Additive`/`SrcOver` onto `self.targets[*current].srgb_view` with `LoadOp::Load` (**0 ping-pong swaps**), and render `Replace` onto `self.targets[1 - *current].view` with swap.
  3. In `crates/greencam-gpu/src/recovery.rs`: expose `RenderEngine::register_interactive_plugin_shader` setting `self.need_sync = true`, store `blend` + interactive mode on `recovery::PluginState`, and update `unquarantine_shader` to re-register via `register_interactive_plugin_shader` and set `self.need_sync = true` for `PluginShaderKind::Interactive`.
* **Acceptance criteria:**
  * [ ] Existing M2 `composable_layers` and `device_lost_recovery_quarantine` tests pass unchanged (`GpuLimits::default().max_plugin_shaders` stays `8`).
  * [ ] New headless GPU tests verify: in-place `Additive` & `SrcOver` interactive passes execute with `ping_pong_swaps == 0` and sample `mask_tex` without hazard; `register_interactive_plugin_shader` renders without an unrelated config mutation (`need_sync`); `active == false` yields `render_passes_executed == 1` (base blit only) and `skipped_inactive_passes == 1`; TDR quarantines interactive shader and `unquarantine_shader` restores exact blend mode & rebuilds bind groups; `render_loop_alloc` stays green.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc`
  * [ ] `cargo clippy -p greencam-gpu --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-gpu/src/{compositor/mod.rs,compositor/frame_loop.rs,recovery.rs}`, `crates/greencam-gpu/tests/{composable_layers.rs,device_lost_recovery_quarantine.rs}`
* **Estimated scope:** M (5 files)

#### Checkpoint 2: Wave A Complete (after Tasks 2, 3, 4, 5)

* [ ] `greencam-ai` publishes `SilhouetteFrame` at 0 alloc
* [ ] `greencam-plugin` manifest, Tier-2 WGSL lint, and `wasmi` sandbox pass unit suites
* [ ] `greencam-gpu` per-entry in-place `Additive`/`SrcOver` interactive passes, `need_sync`, and `render_loop_alloc` pass

---

### Phase 3: Plugin Host Lifecycle, Security Exit Test & UI App Core (Parallel Wave B)

#### Task 6: Wire `PluginRegistry`/`PluginHost` Tier-2 lifecycle, `pack_tier2_params`, `manager/mod.rs` & `wasmi_fuel_exhaustion`

* **Commit prefix:** `feat(plugin):`
* **Dependencies:** Tasks 3, 4 *(parallel with Task 7)*
* **Description:** Implement [`spec.md`](spec.md) §6.3A/D & §7:
  1. In `crates/greencam-plugin/src/uniform.rs`: add `pack_tier2_params` (writes `Tier1UniformHeader` 32 B + std140 params, bounded by `MAX_UNIFORM_BYTES` rather than `manifest.limits.max_uniform_bytes`).
  2. In `crates/greencam-plugin/src/host.rs`:
     * Extend `run_load_pipeline` for `LayerKind::Interactive` (Tier-2 WGSL lint with `effective_max_uniform_bytes`, `.wasm` compile/validate via `WasmModuleCache` / `shared_wasm_engine`).
     * Derive `PluginTier::Tier2Wasm` from `manifest.wasm.is_some()` in `insert_package`, `load_candidate`, `push_rejected`, infer `LayerKind::Interactive` in `resolved_kind`, and propagate `manifest.shaders[0].blend` in `default_layer`.
     * Add `PluginRegistry::record_trap` and `PluginRegistry::reset_trapped`.
     * Keep `prepare_frame(&mut self, registry: &PluginRegistry, ...)` and `prepare_frame_with_ai(&mut self, registry: &PluginRegistry, ...)` borrowing `&PluginRegistry` immutably; serialize `WasmUpdateInputHeader` once per frame into pre-allocated `wasm_input_scratch`; record traps into pre-allocated `pending_traps` + add `apply_traps_to_registry(&mut self, registry: &mut PluginRegistry, config: &PipelineConfig)`; implement `sync_tier2_instances`, `drop_plugin_instances`, and real `wasm_instance_count()`.
     * Update the M4 `host.rs` `Tier2Unavailable` unit test.
  3. In `crates/greencam-plugin/src/manager/mod.rs`: derive `tier` from `manifest.wasm.is_some()` in `build_listing`.
  4. Create named M7 exit test `crates/greencam-plugin/tests/wasmi_fuel_exhaustion.rs`, extend `crates/greencam-plugin/tests/abi_size_assertions.rs`, and relax the 3 hardcoded `plugins().len() == 4` assertions in `tests/{proof_plugins_load.rs,fixture_declarative_proof_plugins.rs,matting_plugins_green_and_virtual_bg.rs}` to assert membership of the expected bundled IDs (so Wave D commits adding `golden-aura` and `soap-bubble-play` never transiently break `cargo test --workspace`).
* **Acceptance criteria:**
  * [ ] `wasmi_fuel_exhaustion` passes all fuel, memory, import, header, overrun, sibling-isolation, and `reset_trapped` assertions.
  * [ ] Existing M4/M6/M5b plugin tests stay green (`wasm_instance_count() == 0` when only Tier-1 plugins are loaded/enabled).
* **Verification:**
  * [ ] `cargo test -p greencam-plugin`
  * [ ] `cargo test -p greencam-plugin --test wasmi_fuel_exhaustion`
  * [ ] `cargo clippy -p greencam-plugin --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-plugin/src/{uniform.rs,host.rs,manager/mod.rs}`, `crates/greencam-plugin/tests/{wasmi_fuel_exhaustion.rs,abi_size_assertions.rs,proof_plugins_load.rs,fixture_declarative_proof_plugins.rs,matting_plugins_green_and_virtual_bg.rs}`
* **Estimated scope:** M (5 files)

#### Task 7: Extend `greencam-ui` app core, `PortHandle<P>`, `diagnostics.rs` & `window.rs` for Tier-2 layers

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 1, 2 *(parallel with Task 6)*
* **Description:** Implement [`ui-ux.md`](ui-ux.md) §2–§5 and [`spec.md`](spec.md) §6.6 app-core & shell wiring:
  1. `app/{keys.rs,i18n.rs}`: add `StrKey` entries for Tier-2 badges, `Idle (0 ms GPU)`, `Trapped — Click to reset`, trapped banner, `[Reset & Re-enable]`, `Control (Wasm)`, `Traps`, `Overruns`, and read-only fixed-blend label.
  2. `app/{command.rs,effect.rs,port.rs}` & `surface/runtime.rs`: add `UiCommand::ResetTrappedPlugin(String)`, `AppEffect::ResetTrappedPlugin(String)`, `PipelinePort::reset_trapped_plugin`, `PipelinePort::poll_plugin_diagnostics`, and `control_ns: u32` on `RenderTickOutcome` (plus `MockPipeline` support). **Forward every new `PipelinePort` method in `PortHandle<P>`** and handle `AppEffect::ResetTrappedPlugin` in `AppRuntime::dispatch_effects`.
  3. `app/{view_model.rs,controller.rs,diagnostics.rs}`: update `controller.rs::layer_defaults` to infer `LayerKind::Interactive` from `manifest.wasm.is_some()` and propagate `manifest.shaders[0].blend.unwrap_or(BlendMode::SrcOver)` (also enabling preset save/load round-trip via `layer_defaults`); project `Idle`/`Trapped` badges and `PluginDiagnostics` rows; feed `control_ns` into `StageId::Control` in `diagnostics.rs::record_frame_totals`.
  4. `frontend/egui/window.rs`: handle `AppEffect::ResetTrappedPlugin(plugin_id)` in the exhaustive `match effect` arm and plumb `control_ns` through `FrameDiag` / `FrameTotals` into `DiagnosticsAggregator`.
* **Acceptance criteria:**
  * [ ] Both `cargo test -p greencam-ui --no-default-features` and `cargo test -p greencam-ui` compile and pass (`ui_boundary_scan` green).
  * [ ] Unit tests verify `LayerKind::Interactive` instantiation with manifest `Additive` default, preset round-trip via `layer_defaults`, `ResetTrappedPlugin` dispatch through `PortHandle`, and `StageId::Control` timing aggregation.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features`
  * [ ] `cargo test -p greencam-ui --test ui_boundary_scan`
  * [ ] `cargo clippy -p greencam-ui --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/app/{keys.rs,i18n.rs,command.rs,effect.rs,port.rs,diagnostics.rs,view_model.rs,controller.rs}`, `crates/greencam-ui/src/surface/runtime.rs`, `crates/greencam-ui/src/frontend/egui/window.rs`
* **Estimated scope:** M

#### Checkpoint 3: Wave B Complete (after Tasks 6, 7)

* [ ] `wasmi_fuel_exhaustion` exit test passes
* [ ] `greencam-ui` compiles and passes both `--no-default-features` and default features

---

### Phase 4: Runtime Wiring & Studio Panels — Ready Before Bundled Plugins Land (Parallel Wave C)

#### Task 8: Wire `PipelineSession` (`pipeline.rs`) for Tier-2 silhouette input, interactive shader registration, control timing & hot-upgrade/uninstall

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 5, 6, 7 *(parallel with Task 9)*
* **Description:** Implement [`spec.md`](spec.md) §6.6 in `crates/greencam-ui/src/app/pipeline.rs` **before** bundled Tier-2 `.gcplug` directories land in `plugins/`:
  1. Wire `ai_silhouette_rx: TripleConsumer<SilhouetteFrame>` + cached `latest_silhouette: SilhouetteFrame` updated lock-free at `tick_render` start.
  2. Dispatch shader registration by `plugin.kind` (`LayerKind::Interactive` → `engine.register_interactive_plugin_shader(...)`, `LayerKind::Filter` → `engine.register_filter_plugin_shader(...)`) on startup discovery AND M5b hot-install / hot-upgrade (`poll_plugin_manager_view`).
  3. Call `self.host.drop_plugin_instances(&id)` on **both** M5b hot-upgrade (`pipeline.rs:1509`) and 1-frame-drain hot-uninstall (`pipeline.rs:2052`); call `self.host.sync_tier2_instances(&mut self.registry, &cfg)` on `publish_config`, hot-install, and `reset_trapped_plugin`.
  4. In `tick_render`: call `self.host.prepare_frame_with_ai(&self.registry, &ctx, &self.config, silhouette_opt, None, &mut prepared)`, time active Tier-2 execution into `outcome.control_ns`, then call `self.host.apply_traps_to_registry(&mut self.registry, &self.config)`.
  5. Implement `PipelinePort::reset_trapped_plugin` and `PipelinePort::poll_plugin_diagnostics`; fix `build_installed_listings` (`pipeline.rs:2607`) to propagate `diag.tier`.
* **Acceptance criteria:**
  * [ ] All existing `greencam-ui` startup, hot-load, and hot-uninstall tests pass.
  * [ ] Unit test with a temp Tier-2 `.gcplug` confirms startup registration, `control_ns` reporting, hot-upgrade store replacement, and 1-frame-drain hot-uninstall store drop.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --lib app::pipeline`
  * [ ] `cargo test -p greencam-ui --test plugin_wiring_startup`
  * [ ] `cargo test -p greencam-ui --test plugin_manager_hot_uninstall_active_layer`
* **Files touched:** `crates/greencam-ui/src/app/pipeline.rs`
* **Estimated scope:** M (1 file)

#### Task 9: Render Tier-2 badges, read-only Blend Mode, trapped-plugin banner & Diagnostics recovery in `frontend/egui/panels/`

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Task 7 *(parallel with Task 8)*
* **Description:** Project [`ui-ux.md`](ui-ux.md) §2–§5 in `crates/greencam-ui/src/frontend/egui/panels/`:
  1. `layer_stack.rs`: render `Wasm · Idle (0 ms GPU)` and `Trapped — Click to reset` pills on interactive layer rows strictly via `StrKey`.
  2. `inspector.rs`: render the inline trapped-plugin danger banner (fault detail, trap count, keyboard-focusable `[Reset & Re-enable]` emitting `UiCommand::ResetTrappedPlugin`) when selected layer's plugin is `Trapped`; render `Blend Mode` as a read-only label (`fixed by shader`) for `LayerKind::Interactive` instead of mutable radio buttons.
  3. `diagnostics.rs`: update `plugins_tab` to accept `vm: &UiViewModel` and `out: &mut Vec<UiCommand>`, rendering `PluginDiagnostics` (`Tier 2 Wasm`, `Idle`/`Active`, `Traps`, `Overruns`, `last_trap_reason`) and `[Reset & Re-enable]` button alongside the existing `StageId::Control` timing row.
* **Acceptance criteria:**
  * [ ] Zero hard-coded user-facing English literals in `frontend/egui/panels/`.
  * [ ] Unit tests in `panels/tests.rs` verify `Idle (0 ms GPU)` badge, read-only blend mode on `Interactive` layers, trapped banner `[Reset & Re-enable]` command emission, and `Plugins` tab recovery action.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::panels`
  * [ ] `cargo clippy -p greencam-ui --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/{layer_stack.rs,inspector.rs,diagnostics.rs,tests.rs}`
* **Estimated scope:** M (4 files)

#### Checkpoint 4: Wave C Complete — Full Host Runtime & UI Ready (after Tasks 8, 9)

* [ ] `cargo test --workspace` passes with interactive shader dispatch already live in `pipeline.rs`
* [ ] `egui` panels and `PortHandle` plumbing complete

---

### Phase 5: Two Bundled Matting-Driven Interactive Proof Plugins (Parallel Wave D)

#### Task 10: Implement Proof Plugin 1 — `golden-aura.gcplug`

* **Commit prefix:** `feat(plugins):`
* **Dependencies:** Tasks 6, 8 *(parallel with Task 11 — uses `--locked` and `CARGO_TARGET_DIR=target/wasm-golden-aura`)*
* **Description:** Implement [`spec.md`](spec.md) §6.5 Proof Plugin 1:
  1. Write `plugins/wasm-src/golden-aura/src/lib.rs` (`no_std`, zero allocations, zero host imports, minimal documented `UnsafeCell` static state): reads `SilhouetteSummary` (`32..88`), `Tier1UniformHeader::opacity` (`2944..2948`), and manifest params (`2960..`), charges/decays aura energy with person motion, returns `UpdateResult { active: 0, uniform_len: 0 }` when `energy < 0.005`, and writes exact **48-byte** `AuraUniforms` when active.
  2. Write `plugins/golden-aura.gcplug/manifest.toml` (`kind = "interactive"`, `requires = ["matting"]`, `wasm = "plugin.wasm"`, `blend = "Additive"`, 5 params) and `plugins/golden-aura.gcplug/shaders/golden_aura.wgsl` (4-binding `Additive` shader with `uv = vec2(in.uv.x, 1.0 - in.uv.y)` and constant-bounded 16-direction contour sampling passing `naga` loop lint).
  3. Build `plugins/golden-aura.gcplug/plugin.wasm` via `CARGO_TARGET_DIR=target/wasm-golden-aura cargo build --locked --manifest-path plugins/wasm-src/Cargo.toml --target wasm32-unknown-unknown --release -p golden-aura` and copy into `plugins/golden-aura.gcplug/plugin.wasm`.
* **Acceptance criteria:**
  * [ ] `plugins/golden-aura.gcplug/plugin.wasm` is `<= 64 KiB`, declares zero host imports, and passes `PluginRegistry::load_package` + Tier-2 WGSL lint.
  * [ ] Native guest unit tests verify idle `active == 0`, energy charge on silhouette motion, and decay back to `active == 0`.
* **Verification:**
  * [ ] `cargo test --manifest-path plugins/wasm-src/Cargo.toml --locked -p golden-aura`
  * [ ] `CARGO_TARGET_DIR=target/wasm-golden-aura cargo build --locked --manifest-path plugins/wasm-src/Cargo.toml --target wasm32-unknown-unknown --release -p golden-aura`
* **Files touched:** `plugins/wasm-src/golden-aura/**`, `plugins/golden-aura.gcplug/{manifest.toml,shaders/golden_aura.wgsl,plugin.wasm}`
* **Estimated scope:** M (4 files)

#### Task 11: Implement Proof Plugin 2 — `soap-bubble-play.gcplug`

* **Commit prefix:** `feat(plugins):`
* **Dependencies:** Tasks 6, 8 *(parallel with Task 10 — uses `--locked` and `CARGO_TARGET_DIR=target/wasm-soap-bubble`)*
* **Description:** Implement [`spec.md`](spec.md) §6.5 Proof Plugin 2:
  1. Write `plugins/wasm-src/soap-bubble-play/src/lib.rs` (`no_std`, zero allocations, zero host imports, minimal documented `UnsafeCell` static `[Bubble; 24]`): deterministic `xorshift64*` PRNG, precomputed `const PERIM_OFFSETS: [(f32, f32); 8]`, branchless polynomial `sin`, `bbox_uv` AABB pre-cull before `64 × 36` silhouette grid sampling, randomized `pop_chance` (`Popping` ring vs finite-difference silhouette-normal bounce + wobble + push-out + `0.14 s` cooldown), `active == 0` skip when zero bubbles remain (`bubble_count == 0`), and exact **800-byte** `BubbleUniforms` (`32 B` header + `24 × 32 B`).
  2. Write `plugins/soap-bubble-play.gcplug/manifest.toml` (`kind = "interactive"`, `requires = ["matting"]`, `wasm = "plugin.wasm"`, `blend = "SrcOver"`, 5 params) and `plugins/soap-bubble-play.gcplug/shaders/soap_bubbles.wgsl` (4-binding premultiplied `SrcOver` shader with `uv = vec2(in.uv.x, 1.0 - in.uv.y)` and constant-bounded `24`-bubble loop rendering iridescent soap bubbles + expanding sparkle pop rings).
  3. Build `plugins/soap-bubble-play.gcplug/plugin.wasm` via `CARGO_TARGET_DIR=target/wasm-soap-bubble cargo build --locked --manifest-path plugins/wasm-src/Cargo.toml --target wasm32-unknown-unknown --release -p soap-bubble-play` and copy into `plugins/soap-bubble-play.gcplug/plugin.wasm`.
* **Acceptance criteria:**
  * [ ] `plugins/soap-bubble-play.gcplug/plugin.wasm` is `<= 64 KiB`, declares zero host imports, and passes `PluginRegistry::load_package` + Tier-2 WGSL lint.
  * [ ] Native guest unit tests verify: `pop_chance = 0.0` always bounces outward along silhouette normal; `pop_chance = 1.0` always pops; `pop_chance = 0.5` yields both bounces and pops; `bubble_count = 0` settles to `active == 0`.
* **Verification:**
  * [ ] `cargo test --manifest-path plugins/wasm-src/Cargo.toml --locked -p soap-bubble-play`
  * [ ] `CARGO_TARGET_DIR=target/wasm-soap-bubble cargo build --locked --manifest-path plugins/wasm-src/Cargo.toml --target wasm32-unknown-unknown --release -p soap-bubble-play`
* **Files touched:** `plugins/wasm-src/soap-bubble-play/**`, `plugins/soap-bubble-play.gcplug/{manifest.toml,shaders/soap_bubbles.wgsl,plugin.wasm}`
* **Estimated scope:** M (4 files)

#### Checkpoint 5: Wave D Complete (after Tasks 10, 11)

* [ ] `./scripts/build-wasm-plugins.sh` reproduces both `.wasm` artifacts identically
* [ ] Both bundled plugins load via `PluginRegistry::load_package` and pass `greencam-ui` startup wiring cleanly

---

### Phase 6: Proof-Plugin Exit Test, OPEN-3 Benchmark, Developer Guide & Final Verification (Wave E + Gate)

#### Task 12: Implement `fixture_tier2_proof_plugins` & `plugin_update_8_wasmi` bench

* **Commit prefix:** `test(plugin):`
* **Dependencies:** Tasks 10, 11 *(parallel with Task 13)*
* **Description:** Implement [`spec.md`](spec.md) §7 named M7 verification suites:
  1. Verify `plugins().len() == 6` (exact 6 bundled IDs including `golden-aura` and `soap-bubble-play`) inside the M7 exit test below.
  2. Create `crates/greencam-plugin/tests/fixture_tier2_proof_plugins.rs` (constructing synthetic `SilhouetteFrame`s directly — zero `greencam-ai` dev-dep): verifies disabled layers = `wasm_instance_count() == 0` & `0 ms` AI; `golden-aura` skips GPU on empty silhouette (`render_passes_executed == 1`, base blit only, `skipped_inactive_passes == 1`) and emits non-zero golden pixels (`ping_pong_swaps == 0`) with centered silhouette; `soap-bubble-play` skips GPU when `bubble_count == 0`, bounces (`pop_chance = 0.0`), pops (`pop_chance = 1.0`), and produces both at `pop_chance = 0.5` (`ping_pong_swaps == 0`); 300-frame `countme` check asserts **0 render-loop heap allocations**.
  3. Implement `crates/greencam-plugin/benches/plugin_update_8_wasmi.rs`: benchmarks 8 active Tier-2 `wasmi` instances (`4 × golden-aura` + `4 × soap-bubble-play`) executing `prepare_frame_with_ai` with a live `SilhouetteFrame`, reporting median & p95 against the `0.5 ms` (`03` OPEN-3) gate.
* **Acceptance criteria:**
  * [ ] All `greencam-plugin` tests including `fixture_tier2_proof_plugins` pass (0 render-loop allocations).
  * [ ] `cargo bench -p greencam-plugin --bench plugin_update_8_wasmi` achieves **median ≤ 0.5 ms and p95 ≤ 0.5 ms**.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin`
  * [ ] `cargo test -p greencam-plugin --test fixture_tier2_proof_plugins`
  * [ ] `cargo bench -p greencam-plugin --bench plugin_update_8_wasmi`
* **Files touched:** `crates/greencam-plugin/tests/fixture_tier2_proof_plugins.rs`, `crates/greencam-plugin/benches/plugin_update_8_wasmi.rs`
* **Estimated scope:** M (2 files)

#### Task 13: Update `docs/plugin-developer-guide.md` for Tier-2 Interactive (`wasmi`) plugins

* **Commit prefix:** `docs:`
* **Dependencies:** Tasks 10, 11 *(parallel with Task 12)*
* **Description:** Extend `docs/plugin-developer-guide.md` (and bump its metadata `date`) with a concise **Tier-2 Interactive (`wasmi`) Plugins** section per [`spec.md`](spec.md) §6.7: `manifest.toml` Tier-2 fields, frozen Wasm Guest ABI exports, `WasmUpdateInputHeader` (`2,928 B`) + `Tier1UniformHeader` (`32 B`) + `SilhouetteFrame` (`64 × 36`, y-down) byte layouts, 4-binding in-place blend vs 5-binding replace WGSL contracts (`uv = vec2(in.uv.x, 1.0 - in.uv.y)`), `wasm32-unknown-unknown` build checklist, and links to `plugins/golden-aura.gcplug` and `plugins/soap-bubble-play.gcplug`.
* **Acceptance criteria:**
  * [ ] Removes the stale "Do not set `wasm` in v2.0" note and documents exact M7 Tier-2 rules cleanly.
  * [ ] `python3 scripts/check-docs.py --strict` passes with 0 failures / 0 warnings.
* **Verification:**
  * [ ] `python3 scripts/check-docs.py --strict`
* **Files touched:** `docs/plugin-developer-guide.md`
* **Estimated scope:** S (1 file)

#### Task 14: End-to-end M7 UI integration test (`tier2_interactive_session`) & full local verification gate pass

* **Commit prefix:** `test(ui):`
* **Dependencies:** Tasks 9, 12, 13
* **Description:**
  1. Create `crates/greencam-ui/tests/tier2_interactive_session.rs` exercising `PipelineSession::new_headless_mock` with bundled `plugins/`: verifies full `SilhouetteExtractor` → `PluginHost` → `RenderEngine` → `PipelineSession` loop, enable/disable `golden-aura` and `soap-bubble-play` (`wasm_instance_count()` transitions `0 → 2 → 0`), reorder above & below `PersonCutout`, trapped-plugin `[Reset & Re-enable]` through `PortHandle`, and M5b hot-upgrade + 1-frame-drain hot-uninstall of a Tier-2 `.gcplug` package.
  2. Run every `AGENTS.md` local verification gate, run `plugin_update_8_wasmi` + baseline benchmarks, and record before/after median & p95 numbers in the PR summary (settling `03` OPEN-3).
* **Acceptance criteria:**
  * [ ] `tier2_interactive_session` passes end-to-end with zero panics or dropped frames.
  * [ ] All `AGENTS.md` verification gates exit `0`.
* **Verification:**
  * [ ] `cargo fmt --all -- --check`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `cargo test --workspace`
  * [ ] `cargo bench -p greencam-plugin --bench plugin_update_8_wasmi`
  * [ ] `python3 scripts/check-docs.py --strict`
  * [ ] `rayloc scan --staged`
* **Files touched:** `crates/greencam-ui/tests/tier2_interactive_session.rs`
* **Estimated scope:** S (1 file)

---

## 5. Risks & Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| `wasmi` `update()` exceeds `0.5 ms` across 8 active plugins (`03` OPEN-3) | High | Serialize `WasmUpdateInputHeader` once per frame, pre-resolve `TypedFunc` handles once at init, precompute perimeter offsets, use branchless polynomial `sin` + `bbox_uv` AABB pre-cull in `soap-bubble-play`, and gate early in Task 12 via `plugin_update_8_wasmi`. |
| `wasmi` transitive dependency introduces an incompatible license or bumps MSRV past `1.92` | High | Task 1 audits `cargo tree -p greencam-plugin` and `Cargo.lock` before Wave A starts; pin the latest MSRV-`≤ 1.92`, MIT/Apache-2.0 `wasmi` release. |
| wgpu read-write texture hazard or format mismatch on interactive shaders | High | Enforce 4-binding layout (`uniforms`, `cam_tex`, `mask_tex`, `linear_sampler`, excluding `src_tex`) in `lint.rs` and per-entry `interactive_blend_bg` in `compositor/mod.rs`, branch strictly on registered `entry.blend` in `encode_interactive`, and make Inspector Blend Mode read-only for interactive layers. |
| `wasm32-unknown-unknown` target missing on developer or CI machines | Medium | Keep locked `plugins/wasm-src/` outside root workspace, commit small reproducibly-built `plugin.wasm` files (`scripts/build-wasm-plugins.sh`), and build security test fixtures inline via `wat`. |
| Cross-engine `wasmi` panic when loading via static `load_package` vs `WasmModuleCache` | Medium | Share one `OnceLock<wasmi::Engine>` (`shared_wasm_engine()`) and always construct per-instance `Store`s via `Store::new(compiled.module.engine(), ...)`. |
| Hot-upgrade or hot-uninstall of an active Tier-2 plugin leaks `wasmi::Store` or runs stale code | Medium | `PipelineSession` calls `host.drop_plugin_instances(&id)` on **both** hot-upgrade and post-1-frame-drain hot-uninstall before re-inserting or removing files on disk. |

---

## 6. M7 Exit-Gate Checklist (`06-roadmap.md` §3)

* [ ] `cargo test -p greencam-plugin --test fixture_tier2_proof_plugins` passes (`golden-aura` + `soap-bubble-play`, `active == 0` GPU skip with `render_passes_executed == 1`, bounce & pop physics, disabled = `0` Wasm instances + `0 ms` AI, `countme` 0 render-loop allocations)
* [ ] `cargo test -p greencam-plugin --test wasmi_fuel_exhaustion` passes (fuel trap, memory cap, zero-import sandbox, bad header/overrun isolation, `[Reset & Re-enable]`)
* [ ] `cargo bench -p greencam-plugin --bench plugin_update_8_wasmi` achieves **median ≤ 0.5 ms and p95 ≤ 0.5 ms** across 8 active Tier-2 `wasmi` plugins (settles `03` OPEN-3)
* [ ] `cargo test -p greencam-gpu --test render_loop_alloc` passes (0 `create_*` in frame loop, 0 allocations)
* [ ] `cargo test -p greencam-core --test cfg_and_abi_gates` passes (`#[cfg(target_os)]` only in `greencam-io`, ABI size asserts green)
* [ ] `cargo test -p greencam-ui --test ui_boundary_scan` and `cargo test -p greencam-ui --no-default-features` pass
* [ ] `cargo test -p greencam-ui --test tier2_interactive_session` passes
* [ ] `cargo fmt --all -- --check` exits `0`
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` exits `0`
* [ ] `cargo test --workspace` exits `0`
* [ ] `python3 scripts/check-docs.py --strict` exits `0`
* [ ] `rayloc scan --staged` exits `0`
