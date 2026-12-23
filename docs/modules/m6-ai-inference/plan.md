---
type: plan
summary: Dependency-ordered TDD implementation plan, 14 atomic tasks across 4 parallel waves, checkpoints, and exit gates for M6 + M-C1 (greencam-ai, Model Manager, matting plugins, and UI wiring)
status: drafting
date: 2026-12-23
---

# Implementation Plan: M6 — Demand-Driven AI Inference Plane, Model Manager & Matting Plugins (`greencam-ai`)

**Specs:** [`spec.md`](spec.md) · [`ui-ux.md`](ui-ux.md) · **Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 · **Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

This plan breaks **M6** (plus **M-C1** CPU-EP fallback) into **14 atomic, dependency-ordered tasks** (`Tasks 1–14`) across **4 parallel waves**. Task 1 freezes every cross-crate contract in `greencam-core`, completes the `ort 2.0.0-rc.15` API/EP compatibility spike (`02` #6, #15, #20), locks `Cargo.lock` with a zero-GPL/AGPL license audit, and scaffolds `crates/greencam-ai` so downstream parallel agents operate on strictly disjoint files. Every task follows TDD (`red → green → refactor` under `ponytail`) and maps to one buildable, formatted Conventional Commit.

---

## 2. Architecture Decisions

1. **General multi-capability engine & typed pipeline channels (`AM-31`):** `InferenceEngine` schedules registered `CapabilityRunner`s (`Matting` in M6; `Hands`/`Face`/`Pose` plug-in slots ready for M7+) and publishes into `AiChannelBus` (`TripleMailbox` per capability). When 0 enabled layers require AI, both Render's downscale pass and the Inference Thread stay idle at **0.0 ms**.
2. **Un-padded, output-aligned `mask_tex` channel (`02` #16):** `ModelInputPipeline` downscales `TexA` (post-`blit_aspect` and output-mirror) with `LetterboxUv`, and `MattePipeline` fuses `LetterboxUv` un-padding into its mask-resolution pass. Every built-in and third-party shader samples `@group(0) @binding(3) mask_tex` directly in `[0, 1]²` with zero per-shader UV math.
3. **Backwards-compatible `@group(1)` asset binding for Tier-1 filters:** Reuses `greencam-gpu`'s pre-built `OverlayAsset` bind-group layout (`texture_2d_array<f32>` + `sampler`) and renames `Tier1UniformHeader._pad` → `asset_slice` (exact 32 B unchanged). Existing 5-binding filters (`tint-color`, `green-backdrop`) stay untouched while asset-backed filters (`virtual-background`) gain bundled PNG/JPEG/GIF + custom native file picker + TDR disk re-decode with zero new per-frame bind groups.
4. **Strict 4-tier licensing & safety (`AM-36`):** Only the 3 permissive models (`BiRefNet-lite` MIT, `PP-MattingV2-STDC1` Apache-2.0, `PP-HumanSegV2-Lite` Apache-2.0) enter `DOWNLOADABLE_CATALOG` with immutable pinned URLs + verified `sha256` digests. `RVM` (GPL-3.0) is strictly guided manual `.onnx` import only (rejects `.pth`), and zero weights enter git.

---

## 3. Dependency Graph & Parallelization Map

```text
Task 1 (Foundation: core channel/LetterboxUv/infer_into contracts + greencam-ai scaffold
        + ort 2.0.0-rc.15 spike + Cargo.lock license audit + export-paddle-onnx.py)
   │
   ├──► Task 2 (ai: ep.rs AM-28 chain/TRT/CoreML/XNNPACK + preprocess.rs + ema.rs)      [Wave A — parallel]
   ├──► Task 3 (ai: catalog.rs + manager.rs HTTPS downloader/RVM import + verify test) [Wave A — parallel]
   ├──► Task 4 (gpu: ai_input.rs downscale_rgb8 ring + matte.rs LetterboxUv un-pad)    [Wave A — parallel]
   └──► Task 5 (plugin + gpu: Filter assets[]/file/@group(1) lint + compositor bind)   [Wave A — parallel]
           │
           ├── (after 2)       ──► Task 6 (ai: 4 matting adapters + RVM IoBinding)     [Wave B — parallel]
           ├── (after 5)       ──► Task 8 (plugins: green-backdrop + virtual-bg + test)[Wave B — parallel]
           └── (after 4, 5)    ──► Task 9 (gpu: RenderEngine single-submit AI wiring)  [Wave B — parallel]
                                      │
                                      ├── (after 3, 6)    ──► Task 7  (ai: channel/scheduler/engine + mock & M-C1 tests) [Wave C — parallel]
                                      └── (after 1, 3)    ──► Task 10 (ui/app: Model Manager commands/effects/controller/diag) [Wave C — parallel]
                                                                 │
                                                                 ├── (after 7, 9, 10) ─► Task 11 (ui/app: PipelineSession AI + filter-asset wiring) [Wave D — parallel]
                                                                 ├── (after 10)       ─► Task 12 (ui/egui: Model Manager cards, RVM card, unblocked panels) [Wave D — parallel]
                                                                 ├── (after 6, 7)     ─► Task 13 (ai/benches: inference_matting + cpu_fallback_profile) [Wave D — parallel]
                                                                 └── (after 8, 11, 12, 13) ► Task 14 (io #[ignore] hardware gates + full M6/M-C1 verification)
```

### Multi-Agent Parallel Execution Guide

* **Sequential Foundation (Coordinator Network Step):** **Task 1** adds `crates/greencam-ai`, runs `cargo fetch` to lock `Cargo.lock` (resolving `ort = "=2.0.0-rc.15"`, `ureq 3`, `rustls`, `sha2`), verifies `ort` builder & `IoBinding` signatures under MSRV `1.92`, and freezes all `greencam-core` additions. Zero `Cargo.lock` collisions occur in Waves A–D.
* **Parallel Wave A (4 disjoint agents):** **Tasks 2, 3, 4, 5** touch completely disjoint modules (`ai/{ep,preprocess,ema}`, `ai/{catalog,manager}`, `gpu/{ai_input,matte}`, `plugin/* + gpu/compositor/*`).
* **Parallel Wave B (3 disjoint agents):** **Tasks 6, 8, 9** run concurrently (`ai/adapters/*`, `plugins/{green-backdrop,virtual-background}.gcplug`, `gpu/recovery.rs`).
* **Parallel Wave C (2 disjoint agents):** **Tasks 7 and 10** build `ai/{channel,scheduler,engine}` + exit tests and `ui/app/` state/view-model/diagnostics concurrently.
* **Parallel Wave D (3 disjoint agents → Final Gate):** **Tasks 11, 12, 13** run concurrently; **Task 14** integrates hardware `#[ignore]` tests and runs the complete verification checklist.

---

## 4. Ordered Task Breakdown

### Phase 1: Foundation Contracts, `ort` Spike & Lockfile

#### Task 1: Core channel contracts, `greencam-ai` scaffold, `ort 2.0.0-rc.15` spike & `Cargo.lock` audit

* **Commit prefix:** `feat(core):`
* **Dependencies:** None
* **Description:**
  1. Add `LetterboxUv` (`frame.rs`), `MaskFormat`, `ModelInputFrame`, `MatteChannelFrame`, `FaceChannelFrame`, `PoseChannelFrame`, and additive `VisionModel::infer_into()` default method (`inference.rs`), plus `PipelineConfig::effective_requires_capability()` / `effective_requires_any_capability()` (`layer.rs`) and re-exports (`lib.rs`) in `greencam-core` (0 runtime deps).
  2. Add `"crates/greencam-ai"` to root `Cargo.toml` `[workspace] members` and create `crates/greencam-ai/Cargo.toml` (`greencam-core` only as workspace dep; `ort = "=2.0.0-rc.15"`, `ureq`, `rustls`, `sha2`, `serde`, `toml`, `directories`; dev-dep `criterion`) plus empty module stubs in `src/`.
  3. Run the `ort 2.0.0-rc.15` compile-and-probe spike (`02` #6, #15, #20): confirm exact `Session::builder()` / `IoBinding` / EP method names and `load-dynamic` vs `download-binaries` flags under MSRV `1.92`, audit `Cargo.lock` for zero GPL/AGPL crates, and document the spike findings in `crates/greencam-ai/src/ep.rs` header comments.
  4. Add `scripts/export-paddle-onnx.py` documenting reproducible `paddle2onnx` export + `sha256` computation for `PP-MattingV2-STDC1` and `PP-HumanSegV2-Lite` (`02` #17).
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-core` passes including new `LetterboxUv::fit`, `infer_into` default impl, and `effective_requires_capability` unit tests.
  * [ ] `cargo check -p greencam-ai --all-targets` compiles cleanly under MSRV `1.92` with zero `wgpu` or `target_os` symbols.
  * [ ] `Cargo.lock` contains zero GPL/AGPL crates; `cfg_and_abi_gates` stays green.
* **Verification:**
  * [ ] `cargo test -p greencam-core`
  * [ ] `cargo check -p greencam-ai --all-targets`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `Cargo.toml`, `Cargo.lock`, `crates/greencam-core/src/{frame.rs,inference.rs,layer.rs,lib.rs}`, `crates/greencam-ai/Cargo.toml`, `crates/greencam-ai/src/lib.rs` *(+ stubs)*, `scripts/export-paddle-onnx.py`
* **Estimated scope:** M

#### Checkpoint 1: Foundation & `ort` Spike Verified (after Task 1)

* [ ] All M0–M5 tests still pass unchanged
* [ ] `greencam-ai` links `greencam-core` only; zero GPL/AGPL in `Cargo.lock`
* [ ] `ort 2.0.0-rc.15` builder + `IoBinding` APIs confirmed before Wave A starts

---

### Phase 2: EP Chain, Model Manager, GPU Downscale/Un-Pad & Asset-Backed Filter Contract (Parallel Wave A)

#### Task 2: Implement `ort` EP builder chain, zero-alloc preprocessing, and motion-adaptive EMA in `greencam-ai`

* **Commit prefix:** `feat(ai):`
* **Dependencies:** Task 1 *(parallel with Tasks 3, 4, 5)*
* **Description:** Implement three core `greencam-ai` foundations per [`spec.md`](spec.md) §6.2B–C:
  1. `ep.rs`: `EpChainConfig` & `build_session(model_path, cfg)` registering EPs in exact `AM-28` order (`TensorRt` with OS cache dir `trt-cache/` → `Cuda` → `CoreMl` `MLProgram` + `RequireStaticInputShapes` + `with_subgraphs()` → `DirectMl` → `OpenVino` plugin probe → `Xnnpack` with `intra_threads = 1`, `allow_spinning = "0"`, physical cores → `Cpu`), plus `EpAvailabilityReport` and CPU-only fallback profile for `M-C1`.
  2. `preprocess.rs`: zero-allocation RGB8 → `NCHW`/`NHWC` `f32` normalization (`ZeroToOne`, `MinusOneToOne`, `ImageNet`) writing into caller-owned `&mut [f32]` buffers.
  3. `ema.rs`: `TemporalMaskEma` (zero-alloc pre-sized `prev: Vec<u8>`, motion-adaptive `beta` dropping on fast changes, `reset()` on resize/reconnect).
* **Acceptance criteria:**
  * [ ] Unit tests verify XNNPACK threadpool config values (`intra_threads == 1`, `allow_spinning == "0"`), all 3 normalization formulas against exact hand-calculated values, zero heap allocations on steady-state `preprocess` and `ema.apply()`, and EMA damping vs fast-motion pass-through.
* **Verification:**
  * [ ] `cargo test -p greencam-ai --lib`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ai/src/{ep.rs,preprocess.rs,ema.rs,lib.rs}`
* **Estimated scope:** M (4 files)

#### Task 3: Implement 4-tier catalog, background HTTPS Model Manager, RVM guided `.onnx` import & exit test

* **Commit prefix:** `feat(ai):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 4, 5)*
* **Description:** Implement `crates/greencam-ai/src/{catalog.rs, manager.rs}` and `tests/model_manager_download_verify.rs` per [`spec.md`](spec.md) §6.2D:
  1. `catalog.rs`: static `DOWNLOADABLE_CATALOG` (strictly 3 permissive tiers: `BiRefNet-lite` MIT, `PP-MattingV2-STDC1` Apache-2.0, `PP-HumanSegV2-Lite` Apache-2.0; pinned immutable URLs + verified 64-hex `sha256` digests, zero placeholders, zero GPL/RVM download entries) + `RVM_GUIDED_DESCRIPTOR` (attribution, exact GPL-3.0 notice, Releases URL, recommended `.onnx` filenames).
  2. `manager.rs`: background worker thread using `ureq` + `rustls`, strict HTTPS port-443 + GitHub/HuggingFace host allowlist enforced across manual redirect hops (max 5), streaming `sha256` + progress/cancel channel, `.staging/<id>.part` symlink/traversal guard + `expected_size_bytes` + `1,200 MiB` hard cap, atomic rename to `models/<id>.onnx` + atomic `models/installed.toml`, `import_rvm_onnx()` / `import_custom_onnx()` (rejecting `.pth` / non-`.onnx`), and session-draining `uninstall_model()`.
  3. `tests/model_manager_download_verify.rs`: named M6 exit test using a local mock server verifying every allowlist, redirect, hash, size, traversal, cancellation, zero-GPL-catalog, RVM `.onnx`/`.pth`, and uninstall-drain invariant.
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-ai --test model_manager_download_verify` passes completely offline.
  * [ ] Catalog invariant test proves zero GPL/RVM download entries and zero placeholder hashes.
* **Verification:**
  * [ ] `cargo test -p greencam-ai --test model_manager_download_verify`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ai/src/{catalog.rs,manager.rs,lib.rs}`, `crates/greencam-ai/tests/model_manager_download_verify.rs`
* **Estimated scope:** M (4 files)

#### Task 4: Implement `ModelInputPipeline` 2-slot GPU downscale ring & un-padding multi-res `MattePipeline`

* **Commit prefix:** `feat(gpu):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 3, 5)*
* **Description:** Implement GPU-side AI input & mask channel plumbing per [`spec.md`](spec.md) §6.3 (items 1–2):
  1. `ai_input.rs` + `shaders/downscale_rgb8.wgsl`: pre-allocated GPU scratch (`STORAGE | COPY_SRC`) + 2-slot `MAP_READ | COPY_DST` staging ring (`196,608 B` at `M256`, `786,432 B` at `M512`) + pre-allocated `Arc<AtomicU8>` map signals. Computes `LetterboxUv::fit`, packs 4 RGB8 pixels into 3 `u32`s, drains completed slots into `TripleProducer<ModelInputFrame>` with Render-only `unmap()`, and skips completely (`0 GPU passes`) when idle or busy.
  2. `matte.rs` + `shaders/matte_edge.wgsl`: support variable `raw_mask` dimensions (`192²`/`256²`/`512²`/`1024²`, resized off hot path) + `channel_mask` (`256²`/`512²`); fuse `LetterboxUv` un-padding into Pass 1 (or single un-pad blit when `feather_px == 0 && uv_rect != IDENTITY`) so bound `mask_tex` is always pixel-aligned with `TexA` in `[0, 1]²`; extract alpha from RVM `FgrAlphaRgba8` via pre-allocated scratch slice.
* **Acceptance criteria:**
  * [ ] Headless GPU tests verify exact `196,608 B` / `786,432 B` RGB8 downscale + letterbox black bars, exact `LetterboxUv` un-padding back to `[0, 1]²`, `0 GPU cost` when `feather_px == 0 && IDENTITY`, and zero per-frame allocations (`render_loop_alloc`).
* **Verification:**
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc`
* **Files touched:** `crates/greencam-gpu/src/{ai_input.rs,shaders/downscale_rgb8.wgsl,matte.rs,shaders/matte_edge.wgsl,lib.rs}`
* **Estimated scope:** M (5 files)

#### Task 5: Add backwards-compatible `@group(1)` asset-backed Tier-1 Filter support in `greencam-plugin` & `greencam-gpu`

* **Commit prefix:** `feat(plugin):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 3, 4)*
* **Description:** Enable Tier-1 `Filter` plugins to optionally declare `assets[]` + at most one `kind = "file"` param and bind the resolved `OverlayAsset` texture array at `@group(1)` per [`spec.md`](spec.md) §6.3 (item 3) & §6.4:
  1. `greencam-plugin`: allow `assets[]` + `<=1` `file` param + `"asset"` choice validation on `LayerKind::Filter` (`manifest.rs`); add `validate_tier1_filter_wgsl_with_assets(..., has_assets: bool)` allowing optional `@group(1) @binding(0) texture_2d_array<f32>` + `@binding(1) sampler` (`lint.rs`); rename `Tier1UniformHeader._pad` → `asset_slice` (exact 32 B unchanged) and add `Copy` `eval_filter_asset()` (`uniform.rs`); populate `PreparedLayer::filter_asset` (`host.rs`).
  2. `greencam-gpu`: add `has_asset_binding: bool` on `FilterPluginShaderDesc` (binding `[filter_plugin_bgl, overlay_asset_bgl]` when `true`), add `filter_asset: Option<u32>` on `LayerFrameInput`, bind `@group(1)` in `encode_filter_plugin` (zero alloc, skip cleanly if asset not yet ready), and update `needs_matte` in `frame_loop.rs` to `config.effective_requires_capability(CapabilityId::Matting)`.
* **Acceptance criteria:**
  * [ ] All existing M4 `greencam-plugin` and M2–M5 `greencam-gpu` tests pass unchanged (`tint-color` 5-binding shaders untouched).
  * [ ] New tests verify `@group(1)` binding lint acceptance/rejection, `file` param on `Filter`, `eval_filter_asset` zero-alloc resolution, and `effective_requires_capability(Matting)` triggering `MattePipeline::apply`.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin`
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc`
* **Files touched:** `crates/greencam-plugin/src/{manifest.rs,lint.rs,uniform.rs,host.rs}`, `crates/greencam-gpu/src/compositor/{mod.rs,frame_loop.rs}`
* **Estimated scope:** M (6 files — split cleanly by crate if preferred)

#### Checkpoint 2: Wave A Complete (after Tasks 2, 3, 4, 5)

* [ ] `model_manager_download_verify` passes offline
* [ ] `render_loop_alloc` (both `create_*` source scan and `countme` zero-alloc) passes
* [ ] All M0–M5 tests remain green

---

### Phase 3: 4-Tier Matting Adapters, Bundled Matting Plugins & `RenderEngine` Wiring (Parallel Wave B)

#### Task 6: Implement the 4 matting `ModelAdapter`s (`BiRefNet-lite`, `RVM`, `PP-MattingV2`, `PP-HumanSegV2-Lite`) & `MockMattingModel`

* **Commit prefix:** `feat(ai):`
* **Dependencies:** Task 2 *(parallel with Tasks 8, 9)*
* **Description:** Implement `crates/greencam-ai/src/adapters/{mod.rs, birefnet.rs, rvm.rs, pp_mattingv2.rs, pp_humansegv2.rs}` per [`spec.md`](spec.md) §6.2C:
  * `BiRefNetAdapter` (`512²` NCHW, ImageNet norm, stateless + `TemporalMaskEma`).
  * `RvmAdapter` (`M512` `downsample_ratio = 0.5` / `M256` `ratio = 1.0`, `IoBinding` ping-pong `r1i..r4i ↔ r1o..r4o`, `fgr` + `pha` extraction, `reset_state()` zeroing recurrent tensors, validator rejecting `256² + 0.4`).
  * `PpMattingV2Adapter` (`512²` NCHW, `[-1, 1]` norm, stateless + `TemporalMaskEma`).
  * `PpHumanSegV2Adapter` (`192²`/`256²` NCHW auto-detected from ONNX metadata, `[-1, 1]` norm, stateless + `TemporalMaskEma`).
  * Generic custom `.onnx` inspector + `MockMattingModel` (for headless deterministic testing) + `create_matting_adapter()` factory.
  * Every adapter implements `VisionModel::infer_into()` reusing pre-allocated tensors and `ModelOutput::Mask` buffers with zero per-frame heap allocation.
* **Acceptance criteria:**
  * [ ] Unit tests verify `RvmAdapter` ratio validator (`256² + 0.4` rejected; `512² + 0.5` and `256² + 1.0` accepted), `reset_state()`, `MockMattingModel` zero-alloc `infer_into()`, and adapter factory dispatch for all 4 registry IDs + custom `.onnx`.
* **Verification:**
  * [ ] `cargo test -p greencam-ai --lib`
* **Files touched:** `crates/greencam-ai/src/adapters/{mod.rs,birefnet.rs,rvm.rs,pp_mattingv2.rs,pp_humansegv2.rs}`, `crates/greencam-ai/src/lib.rs`
* **Estimated scope:** M (6 files)

#### Task 8: Implement `green-backdrop.gcplug` & `virtual-background.gcplug` + end-to-end matting plugin exit test

* **Commit prefix:** `feat(plugin):`
* **Dependencies:** Task 5 *(parallel with Tasks 6, 9)*
* **Description:** Create both first-party M6 matting plugins and their pixel-verified headless integration test per [`spec.md`](spec.md) §6.5 & §8:
  1. `plugins/green-backdrop.gcplug/{manifest.toml, shaders/green_backdrop.wgsl}` (`requires = ["matting"]`, `preset_color` choice `["Chroma Green", "Chroma Blue", "Studio White", "Custom"]` defaulting to `Chroma Green`, `color` `#00B140` for HSV/HEX custom picking, `strength`, `spill`, `invert`, linear-space compositing, 0 loops).
  2. `plugins/virtual-background.gcplug/{manifest.toml, shaders/virtual_background.wgsl, assets/studio_dark.png, assets/warm_bokeh.png}` (`requires = ["matting"]`, bundled PNGs `≤ 16 KiB` each, `asset` choice, `custom_background` `file` param `["png","jpg","jpeg","gif"]`, `fit_mode` `Fill|Fit` using `textureDimensions(asset_tex)`, `strength`, `dim`, animated `asset_slice`, 0 loops).
  3. `crates/greencam-plugin/tests/matting_plugins_green_and_virtual_bg.rs`: discovers & loads both plugins, asserts `requires == [CapabilityId::Matting]` and `wasm_instance_count() == 0`, renders through headless `greencam-gpu` over a synthetic step-edge mask (including `LetterboxUv` un-padding, `Fill` vs `Fit`, custom file override, and `PersonCutout` + `Image Sticker` multi-layer composition), and asserts exact foreground/background pixels!
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-plugin --test matting_plugins_green_and_virtual_bg` passes.
  * [ ] Both plugins pass AM-21 `naga` loop lint and `PluginRegistry::discover_from_dirs(&[Path::new("plugins")])` loads all 4 bundled plugins (`tint-color`, `image-sticker`, `green-backdrop`, `virtual-background`).
* **Verification:**
  * [ ] `cargo test -p greencam-plugin`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `plugins/green-backdrop.gcplug/*`, `plugins/virtual-background.gcplug/*`, `crates/greencam-plugin/tests/matting_plugins_green_and_virtual_bg.rs`
* **Estimated scope:** M

#### Task 9: Wire `ModelInputPipeline` & `MatteChannelFrame` upload into single-submitter `RenderEngine`

* **Commit prefix:** `feat(gpu):`
* **Dependencies:** Tasks 4, 5 *(parallel with Tasks 6, 8)*
* **Description:** Integrate `ModelInputPipeline` and non-blocking `MatteChannelFrame` upload inside `crates/greencam-gpu/src/recovery.rs` per [`spec.md`](spec.md) §6.3 (item 4):
  * `RenderEngine::attach_ai_channels(input_tx: TripleProducer<ModelInputFrame>, matte_rx: TripleConsumer<MatteChannelFrame>, wake: Box<dyn Fn() + Send + Sync>)` (off hot path).
  * Inside `render_frame`: drain completed `ModelInputPipeline` slot → publish into `input_tx` + `wake()` → drain `matte_rx` via `try_read_with` → `matte.upload_mask_from_frame(...)` → `encode_blit` → demand-driven `downscale_rgb8` (only when `config.effective_requires_any_capability()` and free slot) → `MattePipeline::apply` → `execute_layers` → single `Queue::submit` → arm `map_async` → single `device.poll(PollType::Poll)`.
  * Preserve TDR 7-step recovery (recreate `ModelInputPipeline`, bump `target_generation`, emit `on_device_reset` signal for `InferenceEngine::reset_state()`).
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc` passes with `ModelInputPipeline` attached (0 `create_*` in frame loop, 0 allocations across 300 frames).
  * [ ] Headless test proves 0 downscale dispatches when `config.effective_requires_any_capability() == false`, and live mask upload updates rendered cutout pixels when `true`.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc`
* **Files touched:** `crates/greencam-gpu/src/recovery.rs`, `crates/greencam-gpu/tests/render_loop_alloc.rs`
* **Estimated scope:** M (2 files)

#### Checkpoint 3: Wave B Complete (after Tasks 6, 8, 9)

* [ ] All 4 matting adapters compile and pass unit tests
* [ ] `green-backdrop.gcplug` and `virtual-background.gcplug` pixel-verified headlessly
* [ ] Single-submitter `RenderEngine` AI plumbing passes `render_loop_alloc`

---

### Phase 4: General `InferenceEngine`, UI Integration, Benchmarks & Hardware Gates (Waves C & D)

#### Task 7: Implement `AiChannelBus`, `CapabilityScheduler`, `InferenceEngine` & exit tests (`matting_mock_cpu`, `cpu_ep_fallback_fps_256`)

* **Commit prefix:** `feat(ai):`
* **Dependencies:** Tasks 3, 6 *(parallel with Task 10)*
* **Description:** Implement `crates/greencam-ai/src/{channel.rs, scheduler.rs, engine.rs}` and both named exit tests per [`spec.md`](spec.md) §6.2A & §8:
  1. `channel.rs`: `AiChannelBus` (`TripleMailbox` channels for `Matting`, `Hands`, `Face`, `Pose`) + `AiTelemetrySnapshot` + `StageTimingRing` refs (`Preprocess`, `Inference`, `Postprocess`).
  2. `scheduler.rs`: `CapabilityRunner` trait + `CapabilityScheduler` supporting independent per-capability cadence, GPU-EP `> 8 ms` decouple to 30 Hz, and `M-C1` CPU-EP `M256` clamp (`≥ 20 Hz`).
  3. `engine.rs`: `InferenceEngine` background thread parking cleanly (`0.0 ms`) when active capability mask is `0`, reloading strictly on `ModelReloadKey` changes (never `MatteEdge`!), owning `reset_state()` on resize/reconnect, handling `UnloadModel` drain before uninstall, and recovering from `ModelRunFailed(EpName)` by keeping last good mask + rebuilding on CPU-EP.
  4. `tests/matting_mock_cpu.rs` and `tests/cpu_ep_fallback_fps_256.rs`: named M6 & M-C1 exit tests (including `countme` 300-frame zero-allocation assertion!).
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-ai --test matting_mock_cpu` passes (0 ms idle, 0 alloc, 0 reload on `MatteEdge`, `ModelRunFailed` recovery).
  * [ ] `cargo test -p greencam-ai --test cpu_ep_fallback_fps_256` passes (`M256` clamp enforced, CPU-EP reported separately).
* **Verification:**
  * [ ] `cargo test -p greencam-ai`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ai/src/{channel.rs,scheduler.rs,engine.rs,lib.rs}`, `crates/greencam-ai/tests/{matting_mock_cpu.rs,cpu_ep_fallback_fps_256.rs}`
* **Estimated scope:** M (6 files)

#### Task 10: Extend UI-framework-blind `greencam-ui/src/app/` for Model Manager, matting controls & AI diagnostics

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 1, 3 *(parallel with Task 7)*
* **Description:** Extend `crates/greencam-ui/Cargo.toml` (add `greencam-ai`) and `crates/greencam-ui/src/app/{keys.rs, i18n.rs, command.rs, effect.rs, view_model.rs, port.rs, persistence.rs, diagnostics.rs, controller.rs}` per [`spec.md`](spec.md) §6.6 & [`ui-ux.md`](ui-ux.md) §§1–5:
  * Add keyed `StrKey` entries for 4-tier model cards, verbatim RVM GPL-3.0 notice, suitability warnings, missing-model notice, and AI Diagnostics labels (zero inline strings).
  * Add `UiCommand` / `AppEffect` variants for model select/download/cancel/delete, `OpenExternalUrl`, and `OpenModelFilePicker { target }`.
  * Persist `model_id`, `rvm_onnx_path`, `custom_onnx_path`, and `model_input` in `DeviceViewPrefs` (never dirtying Look drafts).
  * Unblock built-in `PersonCutout` / `BackgroundBlur` instantiation, `Mask scope` (`BG`/`FG`), and `MatteEdge` visibility on matting layers; auto-activate the first downloaded/imported model when a matting layer is waiting; pair generic `preset_color` (`"Custom"` option) + `color` edits; compute missing-model notice and CPU-EP `M256` clamp badge in `UiViewModel`.
  * Feed AI `StageTimingRing` (`Preprocess`/`Inference`/`Postprocess`) & `AiTelemetryView` into `DiagnosticsAggregator` (keeping CPU-EP strictly separate from the `11.5 ms` GPU gate).
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-ui --no-default-features` compiles and passes all new controller, persistence, diagnostics, and `ui_boundary_scan` tests (zero `egui`/`winit`/`rfd` leakage).
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features`
  * [ ] `cargo test -p greencam-ui --no-default-features --test ui_boundary_scan`
* **Files touched:** `crates/greencam-ui/Cargo.toml`, `crates/greencam-ui/src/app/{keys.rs,i18n.rs,command.rs,effect.rs,view_model.rs,port.rs,persistence.rs,diagnostics.rs,controller.rs}`
* **Estimated scope:** M

#### Task 11: Wire `InferenceEngine`, `ModelManager`, and asset-backed Filter loading in `PipelineSession`

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 7, 9, 10 *(parallel with Tasks 12, 13)*
* **Description:** Update `crates/greencam-ui/src/app/pipeline.rs` per [`spec.md`](spec.md) §6.6:
  * Spawn `InferenceEngine` + `ModelManager` in `PipelineSession::with_context`, attach `AiChannelBus` to `RenderEngine`, and forward `active_capabilities` + `ModelReloadKey` on `publish_config` / model commands.
  * Register `has_asset_binding` filter shaders automatically on plugin discovery (`virtual-background` + `green-backdrop` + `tint-color`).
  * Extend off-hot-path asset loading (`request_bundled`, `request_custom`, `resolve_filter_asset`, GIF slice animation, inline `LayerAssetWarning`) to cover asset-backed `LayerKind::Filter` layers alongside `LayerKind::Overlay`.
  * Cleanly shut down and join Inference + Model Manager worker threads on `Drop`.
* **Acceptance criteria:**
  * [ ] Headless `PipelineSession::new_headless_mock` tests verify 0 ms AI idle on passthrough, live matting with `green-backdrop` and `virtual-background` (bundled + custom file + GIF slice), and clean thread shutdown on drop.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features`
* **Files touched:** `crates/greencam-ui/src/app/pipeline.rs`, `crates/greencam-ui/src/surface/runtime.rs`
* **Estimated scope:** M (2 files)

#### Task 12: Implement Model Manager cards, RVM guided card, unblocked matting panels & AI Diagnostics in `frontend/egui`

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Task 10 *(parallel with Tasks 11, 13)*
* **Description:** Update `crates/greencam-ui/src/frontend/egui/{window.rs, panels/layer_stack.rs, panels/inspector.rs, panels/diagnostics.rs}` per [`ui-ux.md`](ui-ux.md) §§2–5:
  * `window.rs`: execute `AppEffect::OpenExternalUrl` (via `webbrowser` / `egui-winit` links) and `AppEffect::OpenModelFilePicker` (`rfd` `.onnx` filter) off the frame tick.
  * `layer_stack.rs`: enable `Person Cutout` and `Background Blur` add entries, show shared AI capability cost footer (`Σ GPU layers ... · AI matting ...` / `AI idle`), and render inline missing-model setup chip when applicable.
  * `inspector.rs`: add the Right Rail `[ Inspector | AI Models ]` tab bar (`ui-ux.md` §2–§3), enable `Mask scope` (`All | BG | FG`), render `Cutout Edge` (`MatteEdge`) for `PersonCutout` and `requires = ["matting"]` layers, and replace the M5 collapsed `"AI matting arrives in M6"` disclosure with the 4-tier Model Manager cards + guided RVM card (zero in-app download, accurate GPL-3.0 notice, `[Go to download ↗]`, `[Import .onnx file…]`) + expandable Custom `.onnx` picker + `M256 clamp` badge.
  * `diagnostics.rs`: populate live `Preprocess`/`Inference`/`Postprocess` rows, decoupled/CPU-EP badges, active EP & capabilities, mask lag, and model `sha256` prefix.
* **Acceptance criteria:**
  * [ ] All panel unit tests (including updated M5 `ux11` inspector tests, `string_table_lint`, WCAG contrast tests, and `1024×768` min-rail non-clipping tests) pass.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --all-features`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/{window.rs,panels/layer_stack.rs,panels/inspector.rs,panels/diagnostics.rs,panels/tests.rs}`
* **Estimated scope:** M (5 files)

#### Task 13: Implement M6 & M-C1 Criterion benchmarks in `greencam-ai`

* **Commit prefix:** `perf(ai):`
* **Dependencies:** Tasks 6, 7 *(parallel with Tasks 11, 12)*
* **Description:** Add `crates/greencam-ai/benches/inference_matting.rs` (`preprocess_256`, `infer_birefnet_lite`, `infer_rvm`, `infer_pp_mattingv2_512`, `infer_pp_humansegv2_lite`, `postprocess_mask_write`, `first_run_warmup`) and `crates/greencam-ai/benches/cpu_fallback_profile.rs` (`infer_cpu_ep` at `256²` for `M-C1`) reporting median and p95 against [`../../design/02-inference-plane.md`](../../design/02-inference-plane.md) §7 & [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 (real-model benches skip gracefully with a setup hint when weights are not yet downloaded locally; mock/preprocess/postprocess benches always run).
* **Acceptance criteria:**
  * [ ] `cargo bench -p greencam-ai --no-run` compiles cleanly; `preprocess_256` and `postprocess_mask_write` benches execute and report median + p95.
* **Verification:**
  * [ ] `cargo bench -p greencam-ai --bench inference_matting -- preprocess_256`
  * [ ] `cargo bench -p greencam-ai --bench cpu_fallback_profile -- --test`
* **Files touched:** `crates/greencam-ai/benches/{inference_matting.rs,cpu_fallback_profile.rs}`, `crates/greencam-ai/Cargo.toml`
* **Estimated scope:** S (3 files)

#### Task 14: Add `#[ignore]` hardware tests (`matting_on_camera_1080p`, `system_gate_total_active_p95`) & run all M6/M-C1 verification gates

* **Commit prefix:** `test(io):`
* **Dependencies:** Tasks 8, 11, 12, 13
* **Description:**
  1. Add `crates/greencam-io/tests/matting_on_camera_1080p.rs` and `crates/greencam-io/tests/system_gate_total_active_p95.rs` (`#[ignore]` with exact setup commands in comments: `camera attached; user in video group; sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1; model downloaded via Model Manager or model.user_path`), measuring per-stage median & p95 (including model-input readback and `Queue::write_texture` upload), `MatteEdge` no-reload check, and full pipeline p95 (`≤ 11.5 ms` raw YUV / `≤ 22.0 ms` MJPG 30 Hz) with `green-backdrop` and `virtual-background` active.
  2. Run every local verification gate in [`../../../AGENTS.md`](../../../AGENTS.md) and record before/after benchmark + hardware numbers in the PR report.
* **Acceptance criteria:**
  * [ ] All workspace unit/integration tests, boundary scans, doc checks, and secret scans pass.
  * [ ] Hardware `#[ignore]` tests compile under `--all-targets` and pass on real capture + `v4l2loopback` + downloaded `.onnx` model with measured median & p95 reported.
* **Verification:**
  * [ ] `cargo fmt --all -- --check`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `cargo test --workspace`
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates`
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc`
  * [ ] `cargo test -p greencam-ui --no-default-features --test ui_boundary_scan`
  * [ ] `python3 scripts/check-docs.py --strict`
  * [ ] `rayloc scan --staged`
* **Files touched:** `crates/greencam-io/Cargo.toml` *(dev-dep `greencam-ai`)*, `crates/greencam-io/tests/{matting_on_camera_1080p.rs,system_gate_total_active_p95.rs}`
* **Estimated scope:** S (3 files)

---

## 5. Risks & Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| `ort 2.0.0-rc.15` builder / `IoBinding` API drift or `ort-artifacts` link mismatch (`02` #6, #20) | High | Resolved upfront in Task 1 spike before any parallel wave begins; feature-gate optional EPs cleanly |
| PaddleSeg models distribute `.pdparams`, not `.onnx` (`02` #17) | High | Ship reproducible `scripts/export-paddle-onnx.py` + verify immutable pinned URLs and `sha256` in Task 3; reject placeholder hashes in CI/tests |
| Render-loop allocation regression from model-input readback or mask upload | High | `ModelInputPipeline` mirrors M3's zero-alloc `output/ring.rs` pattern with pre-allocated `Arc<AtomicU8>` signals and `TripleMailbox`; gated by `render_loop_alloc` in Tasks 4 & 9 |
| RVM full-res readback breaching `AM-13` `786,432 B` limit (`02` #18) | Medium | Cap RVM to `M512` (`downsample_ratio = 0.5`, keeping Stage 2 refiner active inside `786,432 B`) and `M256` (`ratio = 1.0`), enforced by unit-tested validator in Task 6 |
| Stateless-model edge flicker (`02` #19) | Medium | Lightweight zero-alloc motion-adaptive CPU EMA (`ema.rs`) for the 3 stateless models, bypassed for recurrent RVM |
| Thermal throttling on 15 W laptops during MJPG decode + CPU-EP inference (`M-C1`) | Medium | Automatic `M256` clamp + decoupled `≥ 20 Hz` cadence + XNNPACK `intra_threads = 1` / `allow_spinning = "0"`, while keeping `wgpu` GPU compositing active |

---

## 6. M6 & M-C1 Exit-Gate Checklist (`06-roadmap.md` §3)

* [ ] General multi-capability `InferenceEngine` + `AiChannelBus` (`matting` live; `hands`/`face`/`pose` channel contracts ready for M7+)
* [ ] 4 matting models supported (`BiRefNet-lite` MIT, `PP-MattingV2-STDC1` Apache-2.0, `PP-HumanSegV2-Lite` Apache-2.0 direct-download; `RVM` GPL-3.0 guided manual `.onnx` import only; zero bundled weights)
* [ ] `0.0 ms` AI CPU/GPU cost when 0 enabled layers require AI; `MatteEdge` changes trigger 0 ONNX reloads
* [ ] `plugins/green-backdrop.gcplug` and `plugins/virtual-background.gcplug` discovered, linted, pixel-verified, and live in UI
* [ ] All named exit tests green: `matting_mock_cpu`, `model_manager_download_verify`, `matting_plugins_green_and_virtual_bg`, `cpu_ep_fallback_fps_256`, plus `#[ignore]` `matting_on_camera_1080p` & `system_gate_total_active_p95`
* [ ] All `02` §11 open items (`#6, #11, #15–#20`) settled or recorded with explicit spike findings
* [ ] Local gates clean: `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --workspace`, `cfg_and_abi_gates`, `render_loop_alloc`, `ui_boundary_scan`, `python3 scripts/check-docs.py --strict`, `rayloc scan --staged`
