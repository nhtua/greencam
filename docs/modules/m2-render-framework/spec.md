---
type: spec
summary: Implementation specification for M2 (single-submitter render framework) covering greencam-gpu compositor, MatteEdge, texture manager, WGSL loop lint, and TDR quarantine
status: drafting
date: 2026-12-17
---

# Spec: M2 — Single-Submitter Render Framework (`greencam-gpu`)

**Milestone:** M2 in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3.
**Owner crate:** `greencam-gpu` (`crates/greencam-gpu/`; cross-crate real-capture exit tests live in `crates/greencam-io/tests/` using its existing `[dev-dependencies]` edge to `greencam-gpu`).
**Upstream authority:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§2, §3 Stage 4, §5, §7, §8.1, §8.2.6, §10 AM-1…AM-35), [`../../design/00-component-map.md`](../../design/00-component-map.md) (§2–§3), [`../../design/03-control-plane.md`](../../design/03-control-plane.md) (§6–§7), [`../../design/04-render-plane.md`](../../design/04-render-plane.md) (§1–§12), [`../../../AGENTS.md`](../../../AGENTS.md).

This specification is **implementation-ready** for downstream coding agents. It builds directly on
the M0 contracts in `crates/greencam-core/` and the M1 ingest slice in `crates/greencam-gpu/src/ingest/`,
introduces no new architectural rulings, and changes no frozen contract or budget threshold (AM-11).

---

## 1. Objective & Scope

### Objective

Build the Single-Submitter `greencam-gpu` render framework executing the free-order composable
`Vec<LayerInstance>` stack over pre-allocated ping-pong targets with low-tier GPU bandwidth
optimizations (zero-pass passthrough, 256² mask-resolution `MatteEdge` feather blur, consecutive
overlay batching, `scale = 0.25 | 0.5` blur/filter scratch targets, built-in pixel-local color op
fusion), load-time `naga` WGSL loop linting, disk-re-decoded PNG/GIF texture management, and
TDR-safe device-lost recovery with automatic third-party shader quarantine (`06-roadmap.md` §3).

### In scope (M2 deliverables)

1. **Single-submitter frame orchestration (`AM-29`):** extend `GpuContext` with `set_device_lost_callback`, optional `Features::TIMESTAMP_QUERY` probing, and `encode_ingest(...)` on `IngestPipeline` so ingest unpack + mask upload (`Queue::write_texture`) + 256² `MatteEdge` + active `Vec<LayerInstance>` compositing execute in **one `CommandEncoder`, one `Queue::submit`, and one `device.poll(wgpu::PollType::Poll)` per frame** (keeping M1's `IngestPipeline::ingest_latest()` intact).
2. **Pre-allocated target pools, `Fit`/`Fill` aspect policy & linear/premultiplied color (`AM-22`, `AM-28`, `AM-33`):** `TexA`/`TexB` (`Rgba8Unorm`, `RENDER_ATTACHMENT | TEXTURE_BINDING | COPY_SRC`), half-res (`0.5×`) and quarter-res (`0.25×`) scratch pairs for `P360`/`P720`/`P1080`, explicit `AspectMode::Fit` / `AspectMode::Fill` UV transform from `camera_base` to output preset (never silent stretch), and linear-space blending + premultiplied-alpha overlays.
3. **Composable free-order `LayerCompositor` (`AM-28`, `AM-30`, `AM-32`, `AM-35`):**
   * **Zero-pass passthrough:** when `config.is_passthrough()` (0 enabled layers) and capture dimensions match output preset, `camera_base` is returned directly as the frame output with **0 composite passes**.
   * **Movable `PersonCutout`:** regular layer in `Vec<LayerInstance>` reading active ping-pong source + read-only `camera_base` + bilinearly sampled 256² feathered mask (`threshold` applied in linear space), enabling overlays/filters behind or in front of the user.
   * **`Background` & `Filter` layers:** built-in fused pixel-local color pass (exposure, contrast, saturation, tint) + quarter-res (`scale = 0.25`) separable background blur + custom WGSL filter passes honoring `LayerScope::{All, BackgroundOnly, ForegroundOnly}` and `PassScale::{Quarter, Half, Full}`.
   * **Batched `Overlay` layers:** consecutive `Overlay` layers with `BlendMode::{SrcOver, Additive}` batch into **one render pass** via a pre-sized instance buffer (zero ping-pong swaps per sticker).
   * **`Interactive` layer pass-skip & uniform ceiling:** honors per-instance `active == false` (`UpdateResult.active == 0`) to skip the GPU pass completely (`0` GPU bandwidth, AM-32), and validates uniform payload lengths against `GpuLimits.max_uniform_bytes` (`65,536 B`, AM-27).
4. **256×256 `MatteEdge` feather blur (`AM-3`, `AM-28`, `AM-31`):** `Queue::write_texture` upload of `u8` mask (`R8Unorm`, 65,536 B at 256²; verified with static/mock masks until M6) + 2-pass separable box blur at 256×256 (`feather_px == 0` skips both passes; `MatteEdgeBand` quantized into `{None, Small, Medium, Wide}` so slider drags rewrite one uniform and create zero pipelines).
5. **Texture Manager & Background Asset Worker (`04` §5, `AM-29`, `AM-33`):** PNG (`image`) and animated GIF (`gif`) decode off the hot thread with premultiplied alpha, static 2D textures & 2D array textures (`≤ 64` layers), monotonic GIF slice selection (delay clamped `≥ 16 ms`), LRU eviction, generation-tagged `TextureHandle`, load-time `GpuLimits` enforcement (`PipelineError::AssetBudgetExceeded`), and **no permanent 256 MiB CPU shadow store** (re-decodes compressed files from disk on `GpuDeviceLost`).
6. **WGSL shader load gate & `naga` loop lint (`04` §6, `03` §6, `AM-21`):** load-time `naga` parse + validate + bounded-loop linter enforcing `LOOP_UNBOUNDED`, `WHILE_NOT_ALLOWED`, `UNIFORM_BOUND`, and `ARRAY_OVER_LIMIT`, returning `PipelineError::ShaderRejected`.
7. **Read-only frame-time Pipeline Cache (`04` §6, CH-10):** keyed by `(layer_set_hash, matte_edge_band, src_format, dst_format, blend, scale, scope, preset)` and capped at `GpuLimits.max_pipelines` (`192`); built at config commit / plugin load / preset change; mid-frame miss skips the pass and increments `pipeline_cache_misses` (never compiles mid-frame).
8. **TDR device-lost recovery & third-party shader quarantine (`04` §2, `AM-29`, CH-8):** 7-step Render-Thread rebuild quarantining all active third-party plugin shaders (`Quarantined`, requiring explicit user re-enable), rebuilding targets/built-in pipelines/rings, triggering disk asset re-decode, incrementing `device_lost_count`, and returning `HostError::GpuDeviceLost` with zero panics.
9. **M2 exit tests, zero-alloc / source-scan gates, & criterion benches (`06-roadmap.md` §3–§4):** `composable_layers_real_capture`, `shader_loop_lint`, `device_lost_recovery_quarantine` (headless simulated + `#[ignore]` hardware `amdgpu_gpu_recover`), `render_loop_alloc` (`countme` + `create_*` source-scan test), and criterion benches `composite_5layers_1080p`, `composite_10layers_1080p`, and `matte_edge_256`.

### Explicitly out of scope for M2 (do NOT implement)

* No YUV `pack_yuyv` / `pack_nv12` shaders, 4-slot `MAP_READ | COPY_DST` output mailbox ring, `v4l2loopback`, or PipeWire sinks — deferred to **M3**.
* No `.gcplug` `manifest.toml` package discovery/loader or `greencam-plugin` crate — deferred to **M4** (M2 accepts pre-validated `PluginShaderDesc` / `OverlayAssetDesc` descriptors so M4 plugs directly into M2 with zero refactor).
* No `winit`, `egui`, `egui-wgpu`, `Surface` windowing, or `greencam-ui` crate — deferred to **M5** (`GpuContext` exposes clean rebuild hooks so M5 attaches `Surface` + `egui_wgpu::Renderer` cleanly).
* No `greencam-ai`, `ort`, or `ModelInputRing` GPU downscale readback — deferred to **M6** (M2 accepts mock/static `u8` masks via `upload_mask_r8`).
* No `hal-interop` (`as_hal` / `create_texture_from_hal`) or `unsafe` in `greencam-gpu` — deferred to **M9–M11** (`greencam-gpu` stays `unsafe_code = "forbid"` throughout M2).

---

## 2. Tech Stack, Dependencies & PR Hygiene

| Crate | Dependency | Version / Feature | License | MSRV | Purpose & Justification |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `greencam-gpu` | `greencam-core` | workspace path | Apache-2.0 | 1.92 | Frozen `PipelineConfig`, `LayerInstance`, `MatteEdge`, `PipelineError`, `HostError`, `StageId`, `budget::*` |
| `greencam-gpu` | `wgpu` | `"31"` *(existing)* | MIT OR Apache-2.0 | 1.87 | Single GPU Submitter device/queue, render/compute pipelines, 2D array textures, timestamp queries |
| `greencam-gpu` | `naga` | `"31"`, `default-features = false, features = ["wgsl-in"]` | MIT OR Apache-2.0 | 1.87 | Load-time WGSL parsing, semantic validation, and bounded-loop IR lint (`AM-21`); **already in `Cargo.lock` (`31.0.1`) via `wgpu 31` — zero new transitive crates** |
| `greencam-gpu` | `image` | `"0.25"`, `default-features = false, features = ["png"]` | MIT OR Apache-2.0 | 1.80+ | Off-thread PNG decode for static overlays & backgrounds (`04` §5, §3 Stage 4); minimal `png`-only feature set avoids pulling unused codecs |
| `greencam-gpu` | `gif` | `"0.13"` *(or `"0.14"` if MSRV ≤ 1.92)* | MIT OR Apache-2.0 | 1.65+ | Off-thread animated GIF frame & delay-table decode for 2D array textures (`04` §5, §3 Stage 4) |
| dev/bench | `criterion`, `countme` | existing (`0.7`, `3.0.1`) | MIT OR Apache-2.0 | ≤ 1.92 | `composite_5layers_1080p`, `composite_10layers_1080p`, `matte_edge_256`, `render_loop_alloc` |

**New-dependency PR note requirement (`AGENTS.md`):** The M2 PR description must document `naga`
(exact match to `wgpu 31`, zero extra build cost), `image` (`png`-only feature), and `gif`: license
(all MIT OR Apache-2.0), MSRV (≤ 1.92), build-time cost, and why the workspace does not hand-write a
WGSL parser/validator or PNG/GIF decoder.

**Boundary & lint hygiene (`00` §3, `AGENTS.md`):**
* `greencam-gpu/Cargo.toml` keeps `[lints] workspace = true` (`unsafe_code = "forbid"`).
* Zero `#[cfg(target_os)]` anywhere in `crates/greencam-gpu/` (enforced by `cfg_scan_only_greencam_io`).
* `greencam-gpu` never depends on `greencam-io`, `greencam-ai`, `greencam-plugin`, or `greencam-ui`.

---

## 3. Commands

All commands run from the workspace root:

```sh
# Format & lint gates
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings

# Headless unit + integration tests (all OS)
cargo test --workspace

# Focused M2 test targets
cargo test -p greencam-gpu --test shader_loop_lint
cargo test -p greencam-gpu --test composable_layers
cargo test -p greencam-gpu --test device_lost_recovery_quarantine
cargo test -p greencam-gpu --test render_loop_alloc

# Cross-crate real-capture composable test (Linux webcam on /dev/videoN)
cargo test -p greencam-io --all-features --test composable_layers_real_capture -- --ignored --nocapture

# Hardware GPU TDR recovery test (ONLY on a dedicated test AMD GPU)
# Setup: sudo cat /sys/kernel/debug/dri/0/amdgpu_gpu_recover
cargo test -p greencam-gpu --test device_lost_recovery_quarantine -- --ignored --nocapture

# M2 criterion benches (median + p95 vs M1 baseline)
cargo bench -p greencam-gpu --bench composite_5layers_1080p
cargo bench -p greencam-gpu --bench composite_10layers_1080p
cargo bench -p greencam-gpu --bench matte_edge_256
cargo bench -p greencam-gpu --bench render_loop_alloc

# Doc & secret gates
python3 scripts/check-docs.py --strict
rayloc scan --staged
```

---

## 4. Project Structure

```text
crates/greencam-gpu/
├── Cargo.toml                                    # Add naga (wgsl-in), image (png), gif; register M2 [[bench]] targets
├── src/
│   ├── lib.rs                                    # Export ingest, limits, lint, targets, matte, texture, cache, compositor, recovery
│   ├── ingest/                                   # Existing M1 module (extend GpuContext + add encode_ingest without breaking M1 API)
│   │   ├── mod.rs                                # Add set_device_lost_callback, simulate_device_lost, timestamp_query_supported, rebuild()
│   │   ├── ring.rs                               # Add IngestPipeline::encode_latest_into(...) for single-encoder composition
│   │   └── shaders/unpack.wgsl                   # Existing M1 WGSL unpack shaders
│   ├── limits.rs                                 # GpuLimits, GpuFrame, FrameDiagnosticsCounters, QuarantineState
│   ├── lint.rs                                   # Load-time WGSL lint gate: WHILE_NOT_ALLOWED, LOOP_UNBOUNDED, UNIFORM_BOUND, ARRAY_OVER_LIMIT
│   ├── targets.rs                                # PingPongTargets (TexA/TexB + 0.5x/0.25x scratch), Fit/Fill AspectTransform
│   ├── matte.rs                                  # MaskTexture (Queue::write_texture R8Unorm) + 256x256 separable box-blur MatteEdgePass
│   ├── texture.rs                                # TextureManager, TextureHandle (index + generation), LRU eviction, GIF slice clock, disk re-decode AssetWorker
│   ├── cache.rs                                  # PipelineCacheKey, read-only frame-time PipelineCache (cap max_pipelines = 192), PipelineCacheMiss counter
│   ├── compositor/
│   │   ├── mod.rs                                # LayerCompositor setup, pre-allocated uniform/instance buffers, plugin shader registration
│   │   └── frame_loop.rs                         # Hot-path encode_frame (zero-pass passthrough, PersonCutout, fused Filter, batched Overlay, active==0 skip; scanned by create_* gate)
│   ├── recovery.rs                               # RenderEngine coordinating GpuContext + Ingest + Compositor + TextureManager + 7-step TDR recovery & quarantine
│   └── shaders/
│       ├── blit_aspect.wgsl                      # camera_base -> output preset with Fit/Fill UV transform + linear/sRGB conversion
│       ├── matte_edge.wgsl                       # 256x256 separable H/V box blur fragment shader (R8Unorm)
│       ├── person_cutout.wgsl                    # Movable PersonCutout pass: linear-space mix(bg, camera_base, thresholded_feathered_mask)
│       ├── filter_builtin.wgsl                   # Fused built-in pixel-local ops (exposure/contrast/saturation/tint) + scope (All/Bg/Fg) + separable blur
│       └── overlay_batch.wgsl                    # Instanced premultiplied-alpha SrcOver/Additive quad batch shader (2D & 2D-array textures)
├── benches/
│   ├── unpack_1080p.rs                           # Existing M1 bench
│   ├── composite_5layers_1080p.rs                # Criterion + StageHistogram median & p95 (5 layers: bg blur + filter + PersonCutout + 2 batched overlays)
│   ├── composite_10layers_1080p.rs               # Criterion + StageHistogram median & p95 (10 layers incl. bg, filters, cutout, batched overlays, interactive)
│   ├── matte_edge_256.rs                         # Criterion + StageHistogram median & p95 across MatteEdgeBand::{None, Small, Medium, Wide}
│   └── render_loop_alloc.rs                      # Criterion + countme zero-allocation verification over 300 steady-state composite frames
└── tests/
    ├── ingest_unpack_tests.rs                    # Existing M1 tests
    ├── shader_loop_lint.rs                       # Unit fixtures: unbounded_loop, while, uniform_bound, array_over_limit, bounded_ok
    ├── composable_layers.rs                      # Headless pixel tests: passthrough, PersonCutout ordering, scope, overlay batching, active==0 skip, MatteEdge, TextureManager
    ├── device_lost_recovery_quarantine.rs        # Headless simulated 7-step TDR recovery + third-party quarantine + #[ignore] amdgpu_gpu_recover
    └── render_loop_alloc.rs                      # 300-frame countme zero-alloc gate + source-scan test rejecting create_* in frame-loop modules

crates/greencam-io/tests/
└── composable_layers_real_capture.rs             # Cross-crate headless + #[ignore] real V4L2 capture -> M2 LayerCompositor gate test
```

---

## 5. Detailed Module & Contract Specifications

### 5.1 `limits.rs` — `GpuLimits`, `GpuFrame`, and diagnostic counters (`04` §1, §5–§6, AM-23, AM-27)

```rust
use greencam_core::budget::MAX_UNIFORM_BYTES;
use greencam_core::{FrameLayout, FrameSeq};

/// Render-plane load-time resource ceilings (`04` §5–§6, AM-23, AM-27).
/// `max_uniform_bytes` is FROZEN (AM-27); remaining fields are verified at the M2 gate (CH-6, OPEN-UI-4).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GpuLimits {
    pub max_layers: usize,                     // default: 32
    pub max_plugin_shaders: usize,             // default: 8
    pub max_pipelines: usize,                  // default: 192
    pub max_array_layers: u32,                 // default: 64
    pub max_array_len: u32,                    // default: 1024 (WGSL array<_, N> lint ceiling)
    pub max_loop_trip_bound: u32,              // default: 1024 (WGSL bounded-loop lint ceiling)
    pub max_texture_bytes_per_plugin: usize,   // default: 32 * 1024 * 1024 (32 MiB)
    pub max_texture_bytes_process: usize,      // default: 256 * 1024 * 1024 (256 MiB)
    pub max_uniform_bytes: usize,              // FROZEN: MAX_UNIFORM_BYTES (65_536)
}

/// Internal GPU-resident composited frame handle (`00` §2, `04` §1, AM-1, AM-29).
/// Never crosses into `greencam-core`; exposed to `io` only behind optional `hal-interop` (M9/M10).
pub struct GpuFrame<'a> {
    pub texture: &'a wgpu::Texture,
    pub view: &'a wgpu::TextureView,
    pub layout: FrameLayout,
    pub seq: FrameSeq,
    pub pts_ns: u64,
    pub passthrough: bool,
}

/// Render-plane monotonic diagnostic counters surfaced to UI diagnostics (`05` §4).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RenderCounters {
    pub frames_rendered: u64,
    pub passthrough_frames: u64,
    pub pipeline_cache_misses: u64,
    pub skipped_inactive_passes: u64,
    pub uniform_overruns: u64,
    pub device_lost_count: u64,
    pub quarantined_shader_count: u64,
}
```

### 5.2 `lint.rs` — Load-time WGSL Shader Lint Gate (`04` §6, `03` §6–§7, AM-21)

Every plugin WGSL shader passes `validate_plugin_wgsl(source: &str, limits: &GpuLimits) -> Result<ValidatedShader, PipelineError>`
at load time (never on the hot frame loop).

**Two-stage validation pipeline:**
1. **Stage A — Lexical pre-pass (`WHILE_NOT_ALLOWED`):**
   Scan `source` skipping line comments (`// ...`), nested block comments (`/* ... */`), and
   string/char literals; reject any standalone `while` identifier token with
   `PipelineError::ShaderRejected(Cow::Borrowed("WHILE_NOT_ALLOWED: while loops are disallowed; use a constant-bounded loop"))`.
   *(Required because `naga::front::wgsl::parse_str` lowers WGSL `while` and `for` statements into `naga::Statement::Loop`.)*
2. **Stage B — `naga` parse + validate + IR walk:**
   * Parse with `naga::front::wgsl::parse_str(source)` and validate with `naga::valid::Validator::new(ValidationFlags::all(), Capabilities::empty())`. Parse/validation errors map to `PipelineError::ShaderRejected(...)`.
   * **`ARRAY_OVER_LIMIT` & `UNIFORM_BOUND` (arrays):** inspect every `naga::TypeInner::Array { size, .. }` in `module.types`. Reject runtime-sized / override-sized arrays in plugin shaders (`UNIFORM_BOUND`) and reject `ArraySize::Constant(n)` when `n.get() > limits.max_array_len` (`ARRAY_OVER_LIMIT`).
   * **`LOOP_UNBOUNDED` & `UNIFORM_BOUND` (loops):** recursively walk every `Statement::Loop { body, continuing, break_if }` in all functions and entry points (including nested loops; each nested loop must individually satisfy the bound):
     * Identify a local scalar `i32`/`u32` loop counter initialized to a constant (or constant expression) before the loop.
     * Verify `body` (at loop top) or `break_if` contains an unconditional constant-bounded guard comparing that counter against a module-constant bound `B` (`<= limits.max_loop_trip_bound`), handling **both** lowering shapes emitted by `naga 31` (`for (var i = 0u; i < BOUND; i += 1u)` emits `If { condition: i < BOUND, accept: [], reject: [Break] }` with `Break` in **`reject`**, whereas `loop { if (i >= BOUND) { break; } ... }` emits `Break` in **`accept`**, and `continuing { ... break if ...; }` populates `break_if`).
     * Verify the counter update in `continuing` (or loop tail) is a literal `+ 1` step (`+= 1` / `+= 1u` / `+= 1i`) and no other statement in `body` mutates the counter backwards or assigns from a uniform/runtime value.
     * If the comparison bound references a `GlobalVariable` in `AddressSpace::Uniform` / `Storage` or a runtime function parameter/expression, reject with `UNIFORM_BOUND`.
     * If no constant-bounded `+ 1` guard with trip count `<= limits.max_loop_trip_bound` exists, reject with `LOOP_UNBOUNDED`.
   * Return `ValidatedShader` holding the verified WGSL source and parsed entry-point metadata so `greencam-gpu` can call `device.create_shader_module` once at load time.

### 5.3 `targets.rs` — Ping-Pong Targets, Scaled Scratch & Aspect Transform (`04` §3, AM-22, AM-28, AM-33)

* **`TargetPool`:** allocated once at startup and on `OutputPreset` (`P360` 640×360, `P720` 1280×720, `P1080` 1920×1080) or `GpuDeviceLost` rebuild — **never** in the frame loop.
  * Full-resolution ping-pong pair: `tex_a`, `tex_b` (`Rgba8Unorm`, usage `RENDER_ATTACHMENT | TEXTURE_BINDING | COPY_SRC | COPY_DST`, size `(out_w, out_h)`).
  * Half-res scratch pair (`PassScale::Half`): `(out_w / 2, out_h / 2)`, `Rgba8Unorm`, `RENDER_ATTACHMENT | TEXTURE_BINDING`.
  * Quarter-res scratch pair (`PassScale::Quarter`): `(out_w / 4, out_h / 4)`, `Rgba8Unorm`, `RENDER_ATTACHMENT | TEXTURE_BINDING` (used by background blur and `scale = 0.25` filter passes for 16× lower bandwidth).
  * Each target caches its `wgpu::TextureView` at allocation time so frame execution creates **zero** `TextureView`s.
* **`AspectTransform` (`AM-33`):**
  * Pure function `compute_aspect_uv_scale_offset(src_w, src_h, dst_w, dst_h, mode: AspectMode, mirror_x: bool) -> [f32; 4]` returning `(scale_x, scale_y, offset_x, offset_y)`.
  * `AspectMode::Fit` (letterbox): preserves source aspect ratio inside destination; out-of-bounds UV (`< 0.0 || > 1.0`) outputs opaque black `(0, 0, 0, 1)`.
  * `AspectMode::Fill` (center-crop): fills destination preserving source aspect ratio without stretching.
  * When `src == dst` and `!mirror_x`, transform is identity `(1.0, 1.0, 0.0, 0.0)`.
* **Color-space & alpha contract (`AM-33`):**
  * `camera_base`, `TexA`, and `TexB` store sRGB-encoded `Rgba8Unorm` bytes (compatible with M1 `unpack.wgsl` storage writes and M3 `pack.wgsl` reads).
  * Every compositing shader (`blit_aspect.wgsl`, `person_cutout.wgsl`, `filter_builtin.wgsl`, `overlay_batch.wgsl`) decodes ping-pong/`camera_base` samples from sRGB → **linear** (`srgb_to_linear`), performs all blending, feathering, and blur arithmetic in **linear space**, and encodes linear → sRGB (`linear_to_srgb`) on write.
  * Overlay textures (`TextureManager`) use `TextureFormat::Rgba8UnormSrgb` storing **premultiplied-alpha sRGB** bytes (`rgb_srgb_premul = linear_to_srgb(srgb_to_linear(rgb) * alpha)`), so hardware `Rgba8UnormSrgb` sampling yields exact premultiplied linear RGB with full 8-bit shadow precision and zero dark edge fringing; `overlay_batch.wgsl` blends `SrcOver` as `src_premul_linear + dst_linear * (1.0 - src_a)` and `Additive` as `dst_linear + src_premul_linear`.

### 5.4 `matte.rs` — 256×256 Mask Upload & `MatteEdge` Feather Blur (`04` §7–§8, AM-3, AM-28, AM-29)

* **`MattePipeline`:**
  * Pre-allocates three `256×256` `TextureFormat::R8Unorm` textures (65,536 B each = 192 KiB total VRAM):
    * `raw_mask`: `COPY_DST | TEXTURE_BINDING`, initialized deterministically to `0u8` (65,536 zero bytes) at `MattePipeline::new` and updated from CPU `u8` slices (`&[u8; 65_536]`) via **`queue.write_texture(...)`** (`AM-29`, zero `STORAGE_BINDING` on `R8Unorm`, zero extra `Queue::submit`). Also supports `upload_mask_rgba8` / `256×256` or `512×512` alpha extraction later at M6.
    * `blur_tmp`: `RENDER_ATTACHMENT | TEXTURE_BINDING`.
    * `feathered_mask`: `RENDER_ATTACHMENT | TEXTURE_BINDING`.
  * Pre-allocates one `MatteEdgeUniforms` buffer (16 bytes: `radius: u32, dir_x: f32, dir_y: f32, texel_step: f32`) and two pre-built bind groups (`raw_mask → blur_tmp` horizontal, `blur_tmp → feathered_mask` vertical).
  * **Execution rule (`04` §8):**
    * If `matte_edge.band() == MatteEdgeBand::None` (`feather_px == 0`), **skip both blur passes** and bind `raw_mask` directly to `PersonCutout` / scoped filters (0 GPU cost).
    * Otherwise, run 2 lightweight fullscreen-triangle render passes at `256×256` (`matte_edge.wgsl`: separable box blur with radius scaled to mask resolution `r_mask = max(1, round(feather_px * 256.0 / output_height))`, clamped to `<= 16` taps per side, constant-bounded loop).
    * Updating `MatteEdge { feather_px, threshold }` writes uniforms only — **zero pipeline creation** and **zero ONNX reload** (`AM-31`).

### 5.5 `texture.rs` — Texture Manager & Disk Re-Decode Worker (`04` §5, AM-6, AM-29, AM-33)

```rust
/// Generation-tagged handle to a GPU texture or 2D array texture owned by `TextureManager`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct TextureHandle {
    pub index: u32,
    pub generation: u32,
}

/// Source descriptor retained in RAM (path or static test fixture bytes) so decoded RGBA buffers
/// are freed immediately after GPU upload and re-decoded from disk on `GpuDeviceLost` (AM-29).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AssetSource {
    PngFile(std::path::PathBuf),
    GifFile(std::path::PathBuf),
    /// In-memory encoded PNG/GIF bytes for unit/integration tests (still compressed, not decoded shadow).
    EncodedPngBytes(std::sync::Arc<[u8]>),
    EncodedGifBytes(std::sync::Arc<[u8]>),
}
```

* **Premultiplied linear decode (`image` + `gif`):**
  * Runs on `AssetWorker` background thread (bounded channel request → `DecodedAsset` message polled non-blockingly by Render Thread at frame start). Also exposes a synchronous `decode_asset(&AssetSource, &GpuLimits)` helper for deterministic unit tests.
  * Static PNG → decoded RGBA8, uploaded as `Rgba8UnormSrgb` with premultiplied-alpha sRGB bytes (`rgb_out = linear_to_srgb(srgb_to_linear(rgb) * alpha)`).
  * Animated GIF → composites GIF disposal frames into `N` RGBA8 slices (`1..=limits.max_array_layers`), recording `delays_ms: Vec<u32>` with every delay clamped to `>= 16 ms` (`04` §5).
* **Budget enforcement & LRU eviction (`04` §5, AM-6):**
  * Before allocating VRAM, checks:
    * `array_layers <= limits.max_array_layers` (`64`),
    * `plugin_vram_bytes + new_bytes <= limits.max_texture_bytes_per_plugin` (`32 MiB`),
    * `total_vram_bytes + new_bytes <= limits.max_texture_bytes_process` (`256 MiB`).
  * Exceeding `max_texture_bytes_per_plugin` or `max_array_layers` immediately returns `PipelineError::AssetBudgetExceeded`.
  * Exceeding `max_texture_bytes_process` attempts LRU eviction of unreferenced handles; if still over ceiling, returns `PipelineError::AssetBudgetExceeded`.
  * **Drop decoded bytes immediately** after `queue.write_texture(...)` — zero permanent CPU shadow store (`AM-29`).
* **GIF slice selection:** `select_gif_slice(elapsed_ms: u64, delays_ms: &[u32]) -> u32` picks the current array layer from monotonic elapsed time modulo total cycle duration (latest-wins, zero allocation).
* **Device-lost reload (`AM-29`):** `TextureManager::on_device_lost()` drops all `wgpu::Texture`s, bumps `generation` on invalidated slots (or keeps handle slot index stable while marking `PendingReload` until re-uploaded), and enqueues every active `AssetSource` back to `AssetWorker` to re-decode from disk and re-upload cleanly.

### 5.6 `cache.rs` — Read-Only Frame-Time Pipeline Cache (`04` §6, CH-10)

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PipelineCacheKey {
    pub shader_id: u64,
    pub matte_band: MatteEdgeBand,
    pub src_format: wgpu::TextureFormat,
    pub dst_format: wgpu::TextureFormat,
    pub blend: BlendMode,
    pub scale: PassScale,
    pub scope: LayerScope,
    pub preset: OutputPreset,
}
```

* Built/warmed **only** at startup, plugin load, config commit, or preset change (off the frame loop).
* Capped at `limits.max_pipelines` (`192`); LRU evicts oldest unused entries on insert during off-hot-path commit.
* Frame-time lookup `cache.get(&key) -> Option<&wgpu::RenderPipeline>` is strictly `&self` (read-only): a miss skips that pass and increments `counters.pipeline_cache_misses` (never allocates or compiles mid-frame, `04` §9).
* Tracks `cache_hits`, `cache_misses`, `evictions`, and `occupancy` to measure **CH-10** pipeline-cache churn under preset and layer-stack changes at M2.

### 5.7 `compositor.rs` — Free-Order Composable `LayerCompositor` (`04` §4, AM-28, AM-30, AM-32, AM-35)

* **Pre-allocated GPU buffers (zero frame-loop creation):**
  * `layer_uniform_ring`: pre-sized dynamic uniform buffer (`max_layers = 32` slots aligned to `min_uniform_buffer_offset_alignment`, typically 256 B) for built-in filter / cutout / aspect uniforms.
  * `plugin_uniform_slots`: pre-sized storage/uniform buffers for up to `max_plugin_shaders = 8` custom plugin shaders, each `65,536 B` (`MAX_UNIFORM_BYTES`, AM-27).
  * `overlay_instance_buf`: pre-sized storage/vertex instance buffer for up to `max_layers = 32` batched overlay quads (`OverlayQuadInstance`: rect `[f32; 4]`, uv_rect `[f32; 4]`, opacity `f32`, array_slice `u32`, blend_mode `u32`, pad `u32`).
  * `linear_sampler`: created once (`FilterMode::Linear`, `AddressMode::ClampToEdge`).
* **Per-frame runtime inputs (zero allocation):**
  ```rust
  /// Transient per-frame per-layer runtime state (e.g. from M4/M7 control plane).
  #[derive(Clone, Copy, Debug)]
  pub struct LayerFrameInput<'a> {
      pub instance_id: u64,
      /// `false` corresponds to `UpdateResult.active == 0` -> skip GPU pass (AM-32).
      pub active: bool,
      /// Validated uniform bytes (must be <= GpuLimits.max_uniform_bytes, AM-27).
      pub uniform_bytes: &'a [u8],
      /// Optional overlay placement/asset override for Overlay layers.
      pub overlay: Option<OverlayInstanceInput>,
  }
  ```
* **Execution algorithm (`encode_frame` inside caller's single `CommandEncoder`):**
  1. **Zero-pass passthrough (`AM-28`):** if `config.is_passthrough()`:
     * If `camera_base` dimensions == `config.output_preset.dimensions()` and `!config.mirror_output`: return `GpuFrame { texture: camera_base, passthrough: true, .. }` with **0 render passes** and increment `counters.passthrough_frames`.
     * If capture aspect differs from output preset (e.g., 16:10 → 16:9 `P1080`) or mirror is requested: run 1 `blit_aspect` pass into `TexA` applying `config.aspect_mode` (`Fit`/`Fill`).
  2. **Initial base fill (non-passthrough):**
     * Determine if the first enabled layer completely replaces the base (e.g., `Background` with solid color/image and `opacity == 1.0`, or `Filter` reading `camera_base` directly). Otherwise blit `camera_base` via `blit_aspect` into `current = TexA`.
  3. **Mask-res `MatteEdge` (demand-driven):**
     * Only run `MattePipeline::encode_blur(...)` if at least one enabled layer is `LayerKind::PersonCutout` or has `scope != LayerScope::All` (and `matte_edge.feather_px > 0`).
  4. **Walk `config.layers` in exact `Vec<LayerInstance>` order (free-order, AM-30):**
     * Skip disabled layers (`!layer.enabled`) or quarantined third-party plugin shaders (`Quarantined`).
     * For `LayerKind::Interactive`: check `LayerFrameInput.active`; if `false`, increment `counters.skipped_inactive_passes` and **skip pass completely** (`0` GPU bandwidth, AM-32). If `uniform_bytes.len() > limits.max_uniform_bytes`, increment `counters.uniform_overruns` and drop the write (AM-27).
     * **Built-in pixel-local filter fusion (`AM-28`):** consecutive enabled built-in color filters (`com.greencam.color_grade`, exposure/contrast/saturation/tint) sharing the same `scope` merge their parameters into a single `filter_builtin` pass.
     * **`LayerKind::Background` blur (`AM-28`):** renders `camera_base` down to quarter-res scratch (`scale = 0.25`) + H/V separable blur at 1/4 res + upsample into target.
     * **`LayerKind::Filter` (`scale = 0.25 | 0.5 | 1.0`, `scope = All | BackgroundOnly | ForegroundOnly`):** reads active ping-pong source + read-only `camera_base` + read-only feathered `mask`, writes opposite ping-pong target (or scaled scratch → target), then swaps `src ↔ dst`.
     * **`LayerKind::PersonCutout` (movable, AM-30):** reads active ping-pong source + read-only `camera_base` + bilinearly sampled 256² `feathered_mask`, computes `alpha = saturate((m - threshold) / max(1.0 - threshold, 1e-3))` and `mix(bg_linear, cam_linear, alpha * opacity)`, writes opposite ping-pong target, swaps `src ↔ dst`.
     * **Consecutive `LayerKind::Overlay` batching (`AM-28`):** coalesce all contiguous enabled `Overlay` layers sharing `BlendMode::SrcOver` (or contiguous `BlendMode::Additive`) on the same target into **one** `RenderPass` with `LoadOp::Load` drawing directly onto the active target texture (no ping-pong swap per sticker!). An `Overlay` with `BlendMode::Replace` executes as its own pass without merging into a `SrcOver`/`Additive` batch.
  5. **Optional GPU timestamps (`04` §4, `OPEN-UI-10`):** if `GpuContext::timestamp_query_supported()`, attach `RenderPassDescriptor::timestamp_writes` (using `Features::TIMESTAMP_QUERY`, never `RenderPass::write_timestamp` which requires `TIMESTAMP_QUERY_INSIDE_PASSES`) into a pre-allocated `QuerySet`, resolve via `encoder.resolve_query_set` into a pre-allocated `QUERY_RESOLVE | COPY_SRC` buffer, and copy into a non-blocking 2-slot `MAP_READ | COPY_DST` timestamp readback buffer polled strictly via `PollType::Poll` (scoped `BufferView` dropped before `unmap()`, never blocking with `wait_indefinitely()`); otherwise record CPU wall-clock spans into `StageTimingRing` (`StageId::Composite`).
  6. Return `GpuFrame` pointing to the final active texture (`camera_base`, `TexA`, or `TexB`).

### 5.8 `recovery.rs` — Single-Submitter `RenderEngine` & 7-Step TDR Quarantine (`04` §2, AM-29, CH-8)

* **`GpuContext` extensions (`ingest/mod.rs`):**
  * Holds `device_lost: Arc<AtomicBool>` registered via `device.set_device_lost_callback(move |reason, _msg| { if reason != wgpu::DeviceLostReason::Destroyed { flag.store(true, Ordering::Release); } })` at device creation (closure never blocks, allocates, or trips on intentional `Destroyed` drops during `rebuild_headless()` / shutdown).
  * Exposes `is_device_lost(&self) -> bool`, `simulate_device_lost(&self)` (sets the same atomic flag for deterministic headless testing of CH-8), and `rebuild_headless(&mut self) -> Result<(), GpuInitError>` re-requesting adapter + device + queue and re-registering the callback.
  * Probes `adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY)` and requests it when available.
* **7-step `RenderEngine::recover_from_device_lost()` (`04` §2, AM-29):**
  1. Detect `ctx.is_device_lost()` at frame boundary; stop submitting and drop any in-flight frame.
  2. **Quarantine all active third-party plugin shaders:** every registered non-builtin shader currently referenced by an enabled layer transitions to `ShaderHealth::Quarantined` (stays disabled until explicit `unquarantine_shader(shader_id)` call by user/UI); built-in shaders are never quarantined.
  3. Drop `IngestPipeline`, `TargetPool`, `MattePipeline`, `PipelineCache`, custom shader modules, and GPU textures in `TextureManager`.
  4. Rebuild `GpuContext` (`adapter`, `device`, `queue`, callback), recreate `IngestPipeline`, `TargetPool`, `MattePipeline`, built-in pipelines, and pre-sized uniform/instance buffers.
  5. Trigger `TextureManager::redecode_all_from_disk()` on `AssetWorker` so compressed PNG/GIF assets re-upload cleanly over subsequent ticks.
  6. Increment `counters.device_lost_count` and `counters.quarantined_shader_count`, returning `Err(HostError::GpuDeviceLost)` so callers/UI transition to `SinkState::GpuDeviceLost`.
  7. Subsequent `render_frame(...)` calls succeed immediately with built-in layers active and quarantined third-party shaders skipped (zero panics, zero infinite TDR loops).

---

## 6. Code Style & Conventions

* Rust 2021 edition, workspace MSRV `1.92`, `cargo fmt`, zero `clippy -D warnings` findings.
* `unsafe_code = "forbid"` across the entire `greencam-gpu` crate (zero `unsafe` blocks).
* Zero `#[cfg(target_os)]` anywhere in `greencam-gpu`.
* **Hot-loop zero-allocation rulebook (`04` §9):** no `Vec::new`, `vec![]`, `format!`, `String`, `create_texture`, `create_buffer`, `create_bind_group`, `create_bind_group_layout`, `create_sampler`, `create_render_pipeline`, `create_compute_pipeline`, or pipeline-cache insertion inside `compositor/frame_loop.rs` (`encode_frame` / `render_frame`). Enforced by both `countme` and a source-scan test (`06-roadmap.md` §4).

---

## 7. Testing & Benchmark Strategy

| Test / Bench | Location | What it proves |
| :--- | :--- | :--- |
| Shader loop lint fixtures (`shader_loop_lint`) | `crates/greencam-gpu/tests/shader_loop_lint.rs` | Rejects `unbounded_loop.wgsl` (`LOOP_UNBOUNDED`), `while.wgsl` (`WHILE_NOT_ALLOWED`), `uniform_bound.wgsl` (`UNIFORM_BOUND`), `array_over_limit.wgsl` (`ARRAY_OVER_LIMIT`); accepts `bounded_ok.wgsl` (`AM-21`) |
| Composable layer & texture tests (`composable_layers`) | `crates/greencam-gpu/tests/composable_layers.rs` | Headless `wgpu` pixel verification: zero-pass passthrough, `Fit`/`Fill` aspect ratio (no stretch), `PersonCutout` placed above vs below overlays, `BackgroundOnly`/`ForegroundOnly` filter scoping, consecutive overlay batching (asserts 1 render pass for N overlays), `active == 0` skip (`0` pass), uniform overrun rejection (`> 65,536 B`), `MatteEdge` 256² bands (`None`/`Small`/`Medium`/`Wide`, zero pipeline rebuild on slider change), `TextureManager` LRU/budget (`AssetBudgetExceeded`)/GIF slice delay clamp/disk re-decode, and `PipelineCache` read-only miss counter (`CH-10`) |
| TDR recovery & quarantine (`device_lost_recovery_quarantine`) | `crates/greencam-gpu/tests/device_lost_recovery_quarantine.rs` | Headless simulated `GpuDeviceLost`: verifies all 7 recovery steps, third-party shader quarantine (`Quarantined` stays skipped until explicit re-enable), disk PNG/GIF re-decode, built-in continuity, zero panics (`AM-29`, `CH-8`); plus `#[ignore]` hardware test using `sudo cat /sys/kernel/debug/dri/0/amdgpu_gpu_recover` |
| Render-loop allocation & source-scan gate (`render_loop_alloc`) | `crates/greencam-gpu/tests/render_loop_alloc.rs` | (a) 300 steady-state composite frames assert zero `countme` allocation growth and invariant buffer capacities; (b) source-scan fails if any `create_*` constructor (`create_buffer`, `create_texture`, `create_pipeline_layout`, `create_bind_group`, `create_render_pipeline`, `create_compute_pipeline`, `create_sampler`) appears in the frame-execution module (`06-roadmap.md` §4) |
| Cross-crate real capture (`composable_layers_real_capture`) | `crates/greencam-io/tests/composable_layers_real_capture.rs` | Headless `MockCapture` + `#[ignore]` real V4L2 `/dev/videoN` capture (gated by `#[cfg(all(target_os = "linux", feature = "backend-linux"))]`) feeding M2 `RenderEngine` across all `06-roadmap.md` scenarios (`passthrough`, `PersonCutout` above/below overlays, `BackgroundOnly`/`ForegroundOnly`, batched overlays), reporting `StageId::Composite` median & p95 vs §5 (`1.5–2.5 ms` median, `≤ 2.5 ms` p95; `0 ms` passthrough) |
| M2 criterion benches (`06` §4, `04` §11) | `crates/greencam-gpu/benches/{composite_5layers_1080p,composite_10layers_1080p,matte_edge_256,render_loop_alloc}.rs` | Measures median **and** p95 on 1080p frames (5 layers, 10 layers, 256² `MatteEdge` bands, 300-frame zero-alloc), settling `CH-6`, `CH-10`, and `OPEN-UI-4` |

---

## 8. Boundaries

* **Always do:**
  * Execute all per-frame GPU work inside **one `CommandEncoder` and one `Queue::submit`** on the Render Thread (`AM-29`).
  * Pre-allocate all targets, uniform buffers, instance buffers, bind groups, and pipelines off the hot path (`04` §9).
  * Follow TDD (`test-driven-development`) and `ponytail` (no `egui`/`winit`, no `.gcplug` manifest parser, no `ort`, no M3 pack shaders).
  * Report **median AND p95** for every M2 benchmark and real-capture test (`AGENTS.md`, `06-roadmap.md` §4).
* **Ask first:**
  * Adding any dependency beyond `naga`, `image` (`png`), and `gif`.
  * Changing any frozen `greencam-core` contract or `06-roadmap.md` §5 budget threshold.
* **Never do:**
  * Use `unsafe` or `#[cfg(target_os)]` inside `crates/greencam-gpu/`.
  * Use `TextureUsages::STORAGE_BINDING` on `R8Unorm` (`AM-29`).
  * Keep a permanent 256 MiB CPU shadow copy of decoded textures (`AM-29`).
  * Auto-re-enable third-party plugin shaders after `GpuDeviceLost` (`AM-29`).
  * Compile shaders or insert into `PipelineCache` during frame rendering (`04` §9).

---

## 9. Success Criteria (M2 Exit Gate)

M2 is complete when every condition below is verified with command output:

1. `crates/greencam-gpu/` compiles under `unsafe_code = "forbid"` with zero `#[cfg(target_os)]` (`cfg_scan_only_greencam_io` passes) and preserves all existing M0/M1 tests and benches.
2. `cargo test --workspace` passes all headless M2 suites (`shader_loop_lint`, `composable_layers`, `device_lost_recovery_quarantine`, `render_loop_alloc` incl. `create_*` source-scan gate, and headless `composable_layers_real_capture`).
3. Criterion benches `composite_5layers_1080p`, `composite_10layers_1080p`, `matte_edge_256`, and `render_loop_alloc` run and report **median and p95** compared against the M1 baseline, confirming composite target (`1.5–2.5 ms` median, `≤ 2.5 ms` p95 on real hardware; `0 ms` passthrough), 256² `MatteEdge` cost (`CH-6`), pipeline-cache churn (`CH-10`), and verified `GpuLimits` / texture budgets (`OPEN-UI-4`).
4. `#[ignore]` hardware tests (`composable_layers_real_capture` on `/dev/videoN` and `device_lost_recovery_quarantine` with `amdgpu_gpu_recover` comment) compile cleanly under `--all-targets --all-features`; any unrun hardware gate is explicitly reported as a gap (`AGENTS.md`).
5. `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `python3 scripts/check-docs.py --strict`, and `rayloc scan --staged` all exit `0`.

---

## 10. Traceability to Upstream Rulings

| M2 Component | Upstream Refs |
| :--- | :--- |
| Single GPU Submitter (1 encoder, 1 submit, 1 poll), `Queue::write_texture` mask | `04` §1–§2 & §7, design doc §2 & §3 Stage 4, AM-29 |
| Composable free-order `Vec<LayerInstance>`, movable `PersonCutout`, `LayerScope` | `00` §2, `04` §4, design doc §3 Stage 4, AM-30, AM-35 |
| Low-tier GPU optimizations (passthrough, 256² `MatteEdge`, overlay batching, `scale = 0.25 \| 0.5`, op fusion) | `04` §3–§4 & §8, design doc §1 & §3 Stage 4, AM-28 |
| Aspect `Fit`/`Fill` & linear / premultiplied-alpha compositing | `04` §3, design doc §3 Stage 4, AM-33 |
| `TextureManager`, 2D array GIFs, disk re-decode, `AssetBudgetExceeded` | `04` §5, design doc §3 Stage 4 & §8.1, AM-6, AM-29, OPEN-UI-4 |
| `naga` WGSL loop lint (`LOOP_UNBOUNDED`, `WHILE_NOT_ALLOWED`, `UNIFORM_BOUND`, `ARRAY_OVER_LIMIT`) | `04` §6, `03` §6–§7, design doc §7 & §8.2.6, AM-21 |
| `GpuLimits`, `max_uniform_bytes` (65,536 B), `active == 0` pass skip, read-only `PipelineCache` | `04` §4 & §6 & §9, `03` §4, AM-23, AM-27, AM-32, CH-6, CH-10 |
| `GpuDeviceLost` 7-step recovery & third-party shader quarantine | `04` §2, design doc §7 & §8.2.6, AM-29, CH-8 |
| M2 exit tests, `render_loop_alloc` (`countme` + source-scan), criterion benches | `06` §3–§4 & §6, `04` §9–§11, `AGENTS.md` |

---

## 11. M2 Scoping Decisions

No blocking design ambiguities remain before M2 coding starts:

1. **256² `MatteEdge` via `R8Unorm` fragment passes:** Uses `RENDER_ATTACHMENT | TEXTURE_BINDING` render passes rather than compute `STORAGE_BINDING` (forbidden on `R8Unorm` in WebGPU/wgpu 31, AM-29), requiring zero optional GPU features while preserving 64 KiB mask footprint.
2. **`naga 31` + lightweight WGSL `while` pre-pass:** Reuses `naga 31.0.1` already locked by `wgpu 31` (`features = ["wgsl-in"]`, zero new transitive crates) and adds a comment/string-aware keyword pre-pass for `WHILE_NOT_ALLOWED` before `naga` lowers `while` to `Statement::Loop`.
3. **CH-8 device-lost trigger:** Combines `device.set_device_lost_callback` + a deterministic `GpuContext::simulate_device_lost()` hook for headless CI verification of all 7 recovery and quarantine steps with the `#[ignore]` hardware `amdgpu_gpu_recover` test.
4. **Cross-crate real-capture test placement:** `composable_layers_real_capture` lives in `crates/greencam-io/tests/` (reusing its existing dev-only `io -> gpu` edge) so `greencam-gpu` remains 100% OS-blind and `greencam-io`-free (`00` §3).
