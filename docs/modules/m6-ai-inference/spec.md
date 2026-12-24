---
type: spec
summary: Implementation specification for M6 + M-C1 (extensible multi-capability AI inference engine, typed pipeline channels, 4-tier matting Model Manager, CPU-EP fallback, asset-backed Tier-1 filters, green-backdrop & virtual-background plugins, and UI wiring)
status: drafting
date: 2026-12-23
---

# Spec: M6 — Demand-Driven AI Inference Plane, Model Manager & Matting Plugins (`greencam-ai`)

**Milestone:** M6 (+ M-C1 CPU-EP fallback) in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 (scheduled directly after M5 and ahead of M5b, preserving label `M5b`).
**Owner crates:** `greencam-ai` (new workspace library crate linking `greencam-core` only) + bundled first-party plugins `plugins/green-backdrop.gcplug` & `plugins/virtual-background.gcplug` + minimal additive extensions to `greencam-core`, `greencam-gpu`, `greencam-plugin`, and `greencam-ui`.
**Upstream authority:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§2, §3 Stage 2–4, §4–§7, §8.1–§8.3, §9.1–§9.6, §10 AM-3, AM-6, AM-11, AM-13, AM-18, AM-25, AM-27…AM-36), [`../../design/00-component-map.md`](../../design/00-component-map.md) (§1–§3, §6 C25–C27), [`../../design/02-inference-plane.md`](../../design/02-inference-plane.md) (§1–§11), [`../../design/03-control-plane.md`](../../design/03-control-plane.md) (§1–§6), [`../../design/04-render-plane.md`](../../design/04-render-plane.md) (§3–§9), [`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) (§3–§4, §7–§9), [`../../../AGENTS.md`](../../../AGENTS.md).
**Companion specs:** [`ui-ux.md`](ui-ux.md) (Model Manager & plugin UX), [`plan.md`](plan.md) (dependency-ordered parallel implementation plan).

This specification is **implementation-ready** for downstream coding agents. It builds on completed **M0–M5**, preserves every frozen crate boundary and ABI contract, introduces zero GPL/AGPL dependencies into the Apache-2.0 workspace, bundles zero model weights, and alters no §5 gate threshold (`AM-11`).

---

## 1. Objective & Scope

### Objective

Land GreenCam's general, demand-driven **AI Inference Plane (`greencam-ai`)** and **typed pipeline channel bus**, delivering live person matting across 4 model tiers while establishing a clean, zero-refactor foundation for future vision capabilities (`hands`, `face`, `pose`, and interactive plugin games):

1. **General multi-capability AI engine & pipeline channels:** A capability-agnostic `InferenceEngine` and `CapabilityScheduler` that consumes demand-driven downscaled frames from the Render Thread, schedules any registered `CapabilityId` model independently on the Inference Thread, sleeps at **0.0 ms** when 0 enabled layers subscribe (`AM-28`, `AM-31`), and publishes typed, zero-allocation snapshots into per-capability **pipeline channels** (`MatteChannelFrame` → GPU `mask_tex` channel sampled by all plugins; `TrackingFrame` / `FaceChannelFrame` / `PoseChannelFrame` → control-plane channels ready for M7+ interactive plugins and games).
2. **4-tier matting registry & Model Manager (`AM-36`):**
   * 3 permissive direct-download models (`BiRefNet-lite` MIT, `PP-MattingV2-STDC1` Apache-2.0, `PP-HumanSegV2-Lite` Apache-2.0) fetched off the render thread via `ureq` + `rustls` with immutable pinned URLs, strict HTTPS host allowlist, `.staging/` atomic writes, and verified `sha256` digests.
   * `RVM` (GPL-3.0) via **guided manual `.onnx` import only** (zero in-app download, accurate GPL-3.0 notice, `[Go to download]` + `[Import .onnx file]` rejecting `.pth`), plus arbitrary custom `.onnx` path import.
3. **Low-tier Execution Provider chain & M-C1 CPU-EP fallback (`AM-28`):** `TensorRT → CUDA → CoreML → DirectML → OpenVINO → XNNPACK → CPU` on `ort 2.0.0-rc.15` (MSRV `1.92`). When no GPU EP is available, inference decouples to XNNPACK/CPU at `M256` (`≤ 35 ms`, `≥ 20 Hz` mask) while keeping `wgpu` GPU compositing active (`≤ 3 ms`).
4. **Two first-party matting plugins wired directly to the matting channel:**
   * **`plugins/green-backdrop.gcplug`** — chroma-key green (or solid color) background replacement with edge spill suppression and mask invert.
   * **`plugins/virtual-background.gcplug`** — image / animated GIF virtual background replacement (bundled defaults + user-selected PNG/JPEG/GIF via native file picker, `Fill`/`Fit` aspect handling, background dim), powered by a backwards-compatible `@group(1)` asset binding extension on Tier-1 filters.
5. **End-to-end UI integration:** Unblock M5's disabled matting surfaces (`Person Cutout`, `Background Blur`, `Mask scope` `BG`/`FG`, `MatteEdge` controls), ship the Model Manager UI, and populate live AI stage timings and EP diagnostics.
6. **Closure of all M6 open items (`02` §11 `#6, #11, #15–#20`).**

### Explicitly out of scope for M6 (do NOT implement)

* **M5b Plugin Manager:** Remote `.gcplug` GitHub/GitLab installation, `zip` extraction, and plugin hot-uninstall UI remain deferred to M5b (label preserved; M5b will reuse M6's `ureq` + `rustls` stack pattern).
* **M7 Tier-2 `wasmi` + live `hands` model:** No `wasmi` runtime and no active hand-detector ONNX model in M6 (the `hands` / `face` / `pose` pipeline channel contracts and `CapabilityScheduler` registration points land here so M7 plugs straight in).
* **Fast Guided Filter / JBU & full color decontamination (`02` §11 `#19`):** M6 ships lightweight motion-adaptive temporal EMA for stateless models; guided upsampling is evaluated after M6 baseline numbers exist.
* **Bundled model weights:** Zero `.onnx` or `.pdparams` binaries in git, repo, or installer (`AGENTS.md`).

---

## 2. Tech Stack, Dependency Audit & Crate Boundaries

### Strict Crate Dependency Graph (FROZEN, `00-component-map.md` §3, `AM-29`)

* `greencam-ai` depends **only** on `greencam-core` within the workspace — **never** `greencam-gpu`, `greencam-io`, `greencam-plugin`, or `greencam-ui`. Zero `wgpu` types, zero `#[cfg(target_os)]` (`cfg_scan_only_greencam_io` enforced).
* `greencam-gpu`, `greencam-plugin`, and `greencam-io` **never** depend on `greencam-ai`.
* `greencam-ui` wires `{core, io, ai, plugin, gpu}` as the sole integration point; `app/` and `surface/` remain 100% `egui`/`winit`/`rfd`-free (`ui_boundary_scan` enforced).

### New Dependencies (`crates/greencam-ai/Cargo.toml`)

| Dependency | Version / Features | License | MSRV | Purpose & Justification |
| :--- | :--- | :--- | :--- | :--- |
| `greencam-core` | workspace path | Apache-2.0 | `1.92` | Frozen core traits, `ModelInputRing`, `TripleMailbox`, `CapabilityId`, `EpName`, `PipelineError`, `StageTimingRing` |
| `ort` | `"=2.0.0-rc.15"`, `default-features = false`, feature-gated EPs (`std`, `ndarray` or raw tensor slices, `load-dynamic` / `download-binaries` verified in Task 1 spike) | MIT OR Apache-2.0 | `1.92` | ONNX Runtime 1.31 bindings (`AM-32`, `AM-36`); runtime `ort` API is safe Rust |
| `ureq` | `"3"`, `default-features = false`, `features = ["rustls"]` | MIT OR Apache-2.0 | `≤ 1.92` | Sync background HTTPS downloader (`AM-35`, `AM-36`); zero `tokio`, zero OpenSSL |
| `rustls` / `rustls-platform-verifier` (or `webpki-roots` via `ureq` `rustls` feature) | locked with `ureq` | Apache-2.0 OR ISC OR MIT | `≤ 1.92` | Pure-Rust TLS 1.2/1.3 certificate verification |
| `sha2` | `"0.10"` | MIT OR Apache-2.0 | `≤ 1.92` | Streaming SHA-256 verification of downloaded & imported `.onnx` files |
| `serde`, `toml` | `"1"`, `"1"` (already locked) | MIT OR Apache-2.0 | `≤ 1.92` | Atomic `models/installed.toml` manifest persistence (0 new transitive crates) |
| `directories` | `"6"` (already locked) | MIT OR Apache-2.0 | `≤ 1.92` | OS user data (`models/`) & cache (`trt-cache/`) paths (0 new transitive crates) |
| `criterion` *(dev)* | `"0.7"` (already locked) | MIT OR Apache-2.0 | `≤ 1.92` | `inference_matting` & `cpu_fallback_profile` benches |
| `tiny_http` or std `TcpListener` *(dev)* | std `TcpListener` preferred (`ponytail` — 0 new dev deps!) | std | `1.92` | Mock HTTP/TLS redirect & failure tests for Model Manager |

* **License gate:** Task 1 runs `cargo fetch` and audits `Cargo.lock` to confirm zero GPL/AGPL crates enter the dependency graph (`AGENTS.md`).
* **Open-browser affordance in `greencam-ui`:** For RVM's `[Go to download]` button (`AppEffect::OpenExternalUrl`), `egui-winit 0.35` already enables `features = ["links"]` (which depends on `webbrowser` MIT OR Apache-2.0 — **0 new transitive crates**!), or `webbrowser` can be called directly in `frontend/egui/window.rs` off the frame tick.

---

## 3. General Multi-Capability AI Engine & Pipeline Channel Architecture

### End-to-End Dataflow & Threading Model (`AM-29`, `AM-31`)

```text
┌────────────────────────────────────────────────────────────────────────────────────────┐
│ RENDER / UI THREAD (Single GPU Submitter, AM-29 — 1 Encoder, 1 Submit, 1 Poll / frame) │
│                                                                                        │
│  1. Drain completed ModelInputPipeline MAP_READ slot (if any)                          │
│       └─► copy 196 KiB (M256) or 786 KiB (M512) RGB8 into TripleProducer<ModelInput>   │
│           drop BufferView + buffer.unmap() immediately (Render-only unmap!)            │
│           unpark Inference Thread                                                      │
│  2. Drain AiChannelBus (non-blocking TripleConsumer::try_read_with):                   │
│       ├─► channels.matting  ──► MattePipeline::upload_mask_r8 (Queue::write_texture)   │
│       └─► channels.{hands,face,pose} ──► PluginHost / FrameContext (M7+ ready)         │
│  3. Step 2: encode_blit(camera_base -> TexA) [applies Fit/Fill + mirror_output]        │
│  4. Demand check: if config.effective_requires_any_capability() && free_slot:          │
│       └─► compute downscale_rgb8(TexA -> scratch -> copy to MAP_READ slot)             │
│           [0 subscribers => 0 GPU work, 0 readback, 0 upload!]                         │
│  5. Step 3: MattePipeline::apply(encoder) [un-pad LetterboxUv + optional feather blur] │
│       └─► outputs output-aligned `channel_mask` bound as `@binding(3) mask_tex`        │
│  6. Step 4: execute_layers(Vec<LayerInstance>)                                         │
│       ├─► green-backdrop.gcplug      (@group(0): uniforms,src,cam,mask_tex,sampler)    │
│       ├─► virtual-background.gcplug  (@group(0) + @group(1): asset_tex,asset_sampler)  │
│       ├─► PersonCutout / tint-color / Background Blur (all sample same `mask_tex`!)    │
│  7. Single Queue::submit + arm map_async + single Device::poll(PollType::Poll)         │
└───────────────────────────┬───────────────────────────────────────▲────────────────────┘
                            │ TripleMailbox<ModelInputFrame>        │ AiChannelBus
                            │ (3 pre-allocated RGB8 slots,          │ (per-capability
                            │  skip-on-full / latest-wins)          │  TripleMailbox<T>)
                            ▼                                       │
┌───────────────────────────────────────────────────────────────────┴────────────────────┐
│ INFERENCE THREAD (`greencam-ai::InferenceEngine` — ZERO wgpu, parks at 0 ms when idle) │
│                                                                                        │
│  CapabilityScheduler:                                                                  │
│   ├─► active_caps = union(layer.requires for enabled layers)                           │
│   ├─► if active_caps.is_empty(): park() -> 0.0 ms CPU / 0.0 ms GPU                     │
│   ├─► CapabilitySlot[Matting]  (M6 active: BiRefNet / RVM / PP-MattingV2 / HumanSegV2) │
│   │      ├─► independent cadence timer (60 Hz / >8 ms decouple 30 Hz / CPU ~20 Hz)     │
│   │      ├─► pre-allocated f32/f16 tensor + RVM IoBinding r1..r4 + EMA prev buffer     │
│   │      └─► infer_into() straight into MatteChannelFrame back slot -> publish()       │
│   ├─► CapabilitySlot[Hands]    (M7 plug-in slot -> TripleProducer<TrackingFrame>)      │
│   ├─► CapabilitySlot[Face]     (Future slot     -> TripleProducer<FaceChannelFrame>)   │
│   └─► CapabilitySlot[Pose]     (Future slot     -> TripleProducer<PoseChannelFrame>)   │
└────────────────────────────────────────────────────────────────────────────────────────┘
```

### Why This Channel Model Scales to Future Interactive Plugins & Games

1. **Uniform subscription via `manifest.toml`:** Every plugin declares `requires = ["matting"]` (or later `["hands"]`, `["face"]`, `["pose"]`, or multiple capabilities). `PipelineConfig` computes the active capability bitmask from enabled layers only; disabling a layer drops its refcount to zero and immediately parks that capability's runner (**0 ms**).
2. **GPU image channels vs CPU structured channels:**
   * **Matting silhouette channel (`CapabilityId::Matting`):** Uploaded once per inference tick to `MattePipeline` and un-padded into an output-aligned `R8Unorm` texture bound read-only at `@group(0) @binding(3) var mask_tex: texture_2d<f32>` for **every** plugin and built-in pass. Any plugin — chroma backdrop, virtual background, halo outline, foreground-only color grade, silhouette particle emitter — reads the exact same `mask_tex` with zero extra inference runs and zero letterbox math.
   * **Structured detection channels (`Hands`, `Face`, `Pose`):** Published via dedicated `TripleMailbox<T>` channels on `AiChannelBus` with capture-synchronized `pts_ns` timestamps (enabling accurate `Δpos / Δt` physics for interactive effects and games in M7+).
3. **Zero-refactor capability onboarding (3 localized steps for any future AI model):**
   1. Implement `ModelAdapter` (`VisionModel`) in `crates/greencam-ai/src/adapters/<model>.rs`.
   2. Add a catalog entry in `crates/greencam-ai/src/catalog.rs` and bind its runner to its `CapabilityId` slot in `CapabilityScheduler`.
   3. Read the corresponding `TripleConsumer` from `AiChannelBus` in `PluginHost` (for Tier-2 Wasm `FrameContext` / game state) or `RenderEngine` (for GPU textures).
   **Zero changes** to `ModelInputPipeline`, `RenderEngine::render_frame`, `LayerCompositor`, or existing plugins.

---

## 4. Commands

All commands run from the workspace root:

```sh
# Format & lint gates
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings

# Compile-time decoupling & OS-blind gates
cargo test -p greencam-core --test cfg_and_abi_gates
cargo test -p greencam-ui --no-default-features --test ui_boundary_scan
cargo test -p greencam-gpu --test render_loop_alloc

# Full workspace headless unit + integration tests
cargo test --workspace

# Named M6 & M-C1 exit tests (headless, all OS)
cargo test -p greencam-ai --test matting_mock_cpu
cargo test -p greencam-ai --test model_manager_download_verify
cargo test -p greencam-plugin --test matting_plugins_green_and_virtual_bg
cargo test -p greencam-ai --test cpu_ep_fallback_fps_256

# Criterion benchmarks (compare median + p95 against §5 / §7 budgets)
cargo bench -p greencam-ai --bench inference_matting
cargo bench -p greencam-ai --bench cpu_fallback_profile

# Hardware #[ignore] tests (real webcam + v4l2loopback + downloaded/imported .onnx)
# Setup: sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
cargo test -p greencam-io --test matting_on_camera_1080p -- --ignored --nocapture
cargo test -p greencam-io --test system_gate_total_active_p95 -- --ignored --nocapture

# Launch desktop UI with live AI matting & bundled plugins
cargo run -p greencam-ui --bin greencam -- --mock
cargo run -p greencam-ui --bin greencam

# Doc & secret gates
python3 scripts/check-docs.py --strict
rayloc scan --staged
```

---

## 5. Project Structure

```text
Cargo.toml                                                   # Add "crates/greencam-ai" to [workspace] members

crates/greencam-core/src/
├── frame.rs                                                 # Add LetterboxUv { u0, v0, du, dv } (IDENTITY const)
├── inference.rs                                             # Add MaskFormat, ModelInputFrame, MatteChannelFrame, FaceChannelFrame, PoseChannelFrame, VisionModel::infer_into() default method
├── layer.rs                                                 # Add PipelineConfig::effective_requires_capability() & effective_requires_any_capability()
└── lib.rs                                                   # Re-export new core types (still 0 runtime deps)

crates/greencam-ai/                                          # NEW CRATE (depends on greencam-core ONLY)
├── Cargo.toml                                               # ort "=2.0.0-rc.15", ureq 3 (rustls), sha2, serde, toml, directories; dev: criterion
├── benches/
│   ├── inference_matting.rs                                 # preprocess_256, infer_{birefnet_lite,rvm,pp_mattingv2_512,pp_humansegv2_lite}, postprocess_mask_write, first_run_warmup
│   └── cpu_fallback_profile.rs                              # M-C1: infer_cpu_ep @ 256px (XNNPACK/CPU)
├── src/
│   ├── lib.rs                                               # Public exports
│   ├── catalog.rs                                           # 4-tier registry metadata (3 permissive direct-download entries + RVM guided-import-only descriptor; 0 GPL download URLs)
│   ├── ep.rs                                                # ort 2.0.0-rc.15 Session::builder, AM-28 EP preference chain, TRT cache, CoreML MLProgram, XNNPACK thread config, OpenVINO plugin EP
│   ├── preprocess.rs                                        # Zero-alloc RGB8 -> NCHW/NHWC f32/f16 normalization (ZeroToOne, MinusOneToOne, ImageNet)
│   ├── ema.rs                                               # Zero-alloc motion-adaptive temporal EMA for stateless models (bypassed for RVM)
│   ├── adapters/
│   │   ├── mod.rs                                           # ModelAdapter trait + create_matting_adapter() factory + MockMattingModel
│   │   ├── birefnet.rs                                      # matting.birefnet_lite.v1 (MIT, 512x512 NCHW, ImageNet, EMA)
│   │   ├── rvm.rs                                           # matting.rvm.v1 (GPL-3.0 manual import, IoBinding r1..r4, downsample_ratio validator, fgr+pha)
│   │   ├── pp_mattingv2.rs                                  # matting.pp_mattingv2.v1 (Apache-2.0, 512x512 NCHW, [-1,1], EMA)
│   │   └── pp_humansegv2.rs                                 # matting.pp_humansegv2_lite.v1 (Apache-2.0, 192/256 NCHW, [-1,1], EMA, M-C1 CPU-EP default)
│   ├── channel.rs                                           # AiChannelBus (TripleMailbox producers/consumers for Matting, Hands, Face, Pose) + AiTelemetrySnapshot
│   ├── scheduler.rs                                         # CapabilityScheduler + CapabilityRunner trait + independent cadence/decouple controller
│   ├── engine.rs                                            # InferenceEngine worker thread (demand-driven sleep/wake, ModelReloadKey, reset_state(), ModelRunFailed recovery)
│   └── manager.rs                                           # ModelManager background HTTPS downloader (ureq+rustls, host allowlist, .staging/, sha256, 1200 MiB cap, installed.toml, RVM .onnx import validator, session-draining uninstall)
└── tests/
    ├── matting_mock_cpu.rs                                  # Named M6 exit test: 0 ms idle, mock inference, zero-alloc infer_into, MatteEdge no-reload, RVM ratio validator, XNNPACK config
    ├── model_manager_download_verify.rs                     # Named M6 exit test: mock HTTPS server, allowlist, 302 redirects, sha256, size cap, symlink/traversal, 0 GPL catalog entries, RVM .onnx import (.pth rejected), uninstall drain
    └── cpu_ep_fallback_fps_256.rs                           # Named M-C1 exit test: M256 clamp, >= 20 Hz mask cadence profile, GPU composite independence

crates/greencam-gpu/src/
├── ai_input.rs                                              # Demand-driven GPU downscale scratch + 2-slot MAP_READ ring (M256/M512) + LetterboxUv computation
├── shaders/
│   └── downscale_rgb8.wgsl                                  # Letterbox bilinear RGB8 compute shader packing 4 px -> 3 u32 (196,608 B / 786,432 B)
├── matte.rs                                                 # Variable raw_mask size + LetterboxUv un-pad pass into output-aligned channel_mask (256^2 / 512^2)
├── shaders/matte_edge.wgsl                                  # Add uv_rect un-pad uniform to H-pass / un-pad blit (0 cost when IDENTITY & feather==0)
├── compositor/{mod.rs, frame_loop.rs}                       # effective_requires_capability(Matting); optional @group(1) asset binding on FilterPluginShaderDesc & LayerFrameInput::filter_asset
└── recovery.rs                                              # Attach ModelInputPipeline + AiChannelBus mask upload into single-submitter RenderEngine::render_frame

crates/greencam-plugin/src/
├── manifest.rs                                              # Allow assets[] & <=1 file param on LayerKind::Filter; validate Filter "asset" choice
├── lint.rs                                                  # validate_tier1_filter_wgsl_with_assets(): allow optional @group(1) @binding(0..=1) texture_2d_array<f32> + sampler
├── uniform.rs                                               # Rename Tier1UniformHeader._pad -> asset_slice (32 B unchanged); add Copy eval_filter_asset()
├── host.rs                                                  # Populate PreparedLayer::filter_asset for asset-backed Tier-1 filters (zero-alloc)
└── tests/
    └── matting_plugins_green_and_virtual_bg.rs              # Named M6 exit test: load + lint + pixel-verify green-backdrop & virtual-background over mock matting mask

plugins/
├── green-backdrop.gcplug/
│   ├── manifest.toml                                        # id="green-backdrop", kind="filter", requires=["matting"], params: color/strength/spill/invert
│   └── shaders/green_backdrop.wgsl                          # Linear-space chroma backdrop replacement + spill attenuation using mask_tex
└── virtual-background.gcplug/
    ├── manifest.toml                                        # id="virtual-background", kind="filter", requires=["matting"], assets[], params: asset/custom_background(file)/fit_mode/strength/dim
    ├── shaders/virtual_background.wgsl                      # Aspect-correct Fill/Fit background sampling (@group(1) asset_tex + asset_slice) + linear cutout using mask_tex
    └── assets/
        ├── studio_dark.png                                  # Lightweight bundled studio backdrop (<= 16 KiB)
        └── warm_bokeh.png                                   # Lightweight bundled warm studio backdrop (<= 16 KiB)

crates/greencam-ui/
├── Cargo.toml                                               # Add greencam-ai = { path = "../greencam-ai" }
└── src/
    ├── app/{keys,command,effect,view_model,port,persistence,diagnostics,controller,pipeline}.rs
    │                                                        # ModelManagerPort/commands/effects, AI diagnostics, asset-backed Filter loading in PipelineSession, InferenceEngine wiring
    └── frontend/egui/
        ├── window.rs                                        # Execute AppEffect::OpenExternalUrl & OpenModelFilePicker (.onnx filter) off frame tick
        └── panels/{layer_stack,inspector,diagnostics}.rs    # Unblock PersonCutout/BackgroundBlur/Scope/MatteEdge; render 4-tier Model Manager + RVM guided card + AI Diagnostics

crates/greencam-io/tests/
├── matting_on_camera_1080p.rs                               # #[ignore] live camera + downloaded/imported model matting QA
└── system_gate_total_active_p95.rs                          # #[ignore] full pipeline p95 <= 11.5 ms (raw YUV) / <= 22 ms (MJPG 30 Hz) with live AI + plugins

scripts/
└── export-paddle-onnx.py                                    # Reproducible PaddleSeg (.pdparams) -> static-shape .onnx + sha256 export script (02 §3.2 / #17)
```

---

## 6. Detailed Module & Contract Specifications

### 6.1 `greencam-core` Minimal Additive Extensions (Zero Runtime Dependencies)

All additions are backwards-compatible; every existing M0–M5 test and compile-time size assertion stays unchanged.

```rust
// crates/greencam-core/src/frame.rs
/// Normalized active-image sub-rectangle `[u0, v0, du, dv]` inside a letterboxed
/// square model-input or model-output frame (`02` §4, §11 #16).
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct LetterboxUv {
    pub u0: f32,
    pub v0: f32,
    pub du: f32,
    pub dv: f32,
}

impl LetterboxUv {
    pub const IDENTITY: Self = Self { u0: 0.0, v0: 0.0, du: 1.0, dv: 1.0 };

    /// Computes aspect-preserving letterbox UVs fitting `(src_w, src_h)` into `(dst_w, dst_h)`.
    pub fn fit(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Self { /* ... */ }
}

// crates/greencam-core/src/inference.rs
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MaskFormat {
    #[default]
    AlphaR8,        // 1 byte/px (BiRefNet-lite, PP-MattingV2, PP-HumanSegV2-Lite)
    FgrAlphaRgba8,  // 4 bytes/px: RGB = RVM fgr, A = RVM pha
}

/// Pre-allocated RGB8 model-input slot transferred via `TripleMailbox<ModelInputFrame>`.
#[derive(Clone, Debug, Default)]
pub struct ModelInputFrame {
    pub rgb8: Vec<u8>,       // pre-sized to 196_608 (M256) or 786_432 (M512)
    pub width: u32,
    pub height: u32,
    pub uv_rect: LetterboxUv,
    pub seq: FrameSeq,
    pub pts_ns: u64,
}

/// Pre-allocated matting channel snapshot transferred via `TripleMailbox<MatteChannelFrame>`.
#[derive(Clone, Debug, Default)]
pub struct MatteChannelFrame {
    pub data: Vec<u8>,       // pre-sized to width * height * bytes_per_pixel
    pub width: u32,
    pub height: u32,
    pub format: MaskFormat,
    pub uv_rect: LetterboxUv,
    pub seq: FrameSeq,
    pub pts_ns: u64,
    pub provider: EpName,
}

/// Extensible structured-data channel contracts for future vision models (M7+ / v2.2+).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FaceChannelFrame {
    pub detected: bool,
    pub bbox_uv: [f32; 4],
    pub pts_ns: u64,
    pub provider: EpName,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PoseChannelFrame {
    pub detected: bool,
    pub pts_ns: u64,
    pub provider: EpName,
}

// Additive zero-allocation method on existing `VisionModel` trait (`02` §11 #16):
pub trait VisionModel: Send {
    fn id(&self) -> &str;
    fn capability(&self) -> CapabilityId;
    fn input_spec(&self) -> TensorSpec;
    fn infer(&mut self, input: &[u8], layout: FrameLayout, pts_ns: u64)
        -> Result<ModelOutput, PipelineError>;
    /// Zero-allocation inference reusing caller-owned `out` buffers (default delegates to `infer`).
    fn infer_into(
        &mut self,
        input: &[u8],
        layout: FrameLayout,
        pts_ns: u64,
        out: &mut ModelOutput,
    ) -> Result<(), PipelineError> {
        *out = self.infer(input, layout, pts_ns)?;
        Ok(())
    }
    fn reset_state(&mut self);
}
```

* **`PipelineConfig` demand helpers (`crates/greencam-core/src/layer.rs`):**
  * `effective_requires_capability(&self, cap: CapabilityId) -> bool`: returns `true` if `self.requires_capability(cap)` OR (`cap == CapabilityId::Matting` and any enabled layer has `layer.kind == LayerKind::PersonCutout || layer.scope != LayerScope::All`).
  * `effective_requires_any_capability(&self) -> bool`: checks all `CapabilityId` variants (`Matting | Hands | Face | Pose`).

---

### 6.2 `greencam-ai` — General Engine, 4-Tier Matting Adapters, Model Manager & M-C1

#### A. Extensible `CapabilityScheduler` & `InferenceEngine` (`scheduler.rs`, `engine.rs`, `channel.rs`)

* **`AiChannelBus`:** Created once at startup with pre-allocated `TripleMailbox` channels:
  * `matting: TripleConsumer<MatteChannelFrame>` (Render Thread reads & uploads via `Queue::write_texture`)
  * `hands: TripleConsumer<TrackingFrame>` (Control Thread / `PluginHost` reads in M7+)
  * `face: TripleConsumer<FaceChannelFrame>` (future plugins)
  * `pose: TripleConsumer<PoseChannelFrame>` (future plugins)
  * `telemetry: TripleConsumer<AiTelemetrySnapshot>` (active EP, per-capability active/cadence/warmup/lag/error, `cpu_ep_clamped`, `StageTimingRing` refs for `Preprocess`/`Inference`/`Postprocess`)
* **`CapabilityRunner` trait:** Internal trait abstracting per-capability execution (`capability() -> CapabilityId`, `run_frame(&mut self, frame: &ModelInputFrame, out: &mut ChannelProducers) -> Result<InferenceSample, PipelineError>`, `reset_state(&mut self)`, `active_ep(&self) -> EpName`).
  * In M6, `MattingRunner` implements `CapabilityRunner` for `CapabilityId::Matting`.
  * In M7, `HandsRunner` registers alongside it with zero changes to `InferenceEngine`'s thread loop or `AiChannelBus`.
* **Demand-driven sleep & cadence policy:**
  * `InferenceEngine` holds an `AtomicU32` active-capability bitmask updated lock-free on `publish_config`.
  * When `active_mask == 0`: Inference Thread parks (`Condvar::wait`) — **0.0 ms CPU, 0.0 ms GPU, 0 readbacks**.
  * When `active_mask != 0`: wakes on new `ModelInputFrame` arrival. Each active `CapabilityRunner` tracks its rolling median/p95:
    * GPU-EP `≤ 8.0 ms` → runs at capture cadence (up to 60 Hz).
    * GPU-EP `> 8.0 ms` → automatically decouples to `≤ 30 Hz` (`min_interval = 33.3 ms`) so Render stays at 60 Hz (`§5`).
    * CPU-EP (`Xnnpack` / `Cpu`) → clamps model input to `M256` (`AM-6`, `M-C1`) and targets `≥ 20 Hz` (`≤ 50 ms` cadence).
* **Strict reload & recovery policy (`02` §8, `AM-18`, `AM-31`):**
  * `ModelReloadKey { model_id: String, user_path: Option<PathBuf>, input_preset: ModelInputPreset, preferred_ep_override: Option<EpName> }`.
  * **`MatteEdge` changes NEVER alter `ModelReloadKey`** and NEVER trigger an ONNX reload.
  * `reset_state()` fires automatically on input-size change, camera reconnect / `GpuDeviceLost`, or explicit user reset.
  * Mid-run `PipelineError::ModelRunFailed(ep)` keeps the last good `MatteChannelFrame` resident on GPU (zero blank frame), publishes `"GPU provider: none"`, and rebuilds the session on `Xnnpack`/`Cpu` on the Inference Thread.

#### B. `ort 2.0.0-rc.15` Execution Provider Builder (`ep.rs`)

* Registers EPs in exact frozen `AM-28` order: `TensorRt` (with `with_engine_cache(true)` + OS cache dir `trt-cache/`, `02` #11) → `Cuda` → `CoreMl` (`MLProgram` + `RequireStaticInputShapes = 1` + `with_subgraphs()` + `CPUAndNeuralEngine`) → `DirectMl` → `OpenVino` (plugin EP path probe, `02` #20) → `Xnnpack` (`intra_op_num_threads = physical_cores`, session `intra_threads = 1`, `session.intra_op.allow_spinning = "0"`) → `Cpu`.
* Task 1 executes a focused compile-and-probe spike against `ort = "=2.0.0-rc.15"` to lock exact builder method names and per-OS artifact/dynamic-loading flags (`02` #6, #20).
* First inference run after session load records `warmup_ms` separately and does **not** push into the steady-state `StageTimingRing` (`02` §8).

#### C. 4-Tier Matting Model Adapters & Temporal EMA (`adapters/`, `preprocess.rs`, `ema.rs`)

| Adapter | Registry ID | Input Shape & Norm | Output Handling | Temporal Handling |
| :--- | :--- | :--- | :--- | :--- |
| `BiRefNetAdapter` | `matting.birefnet_lite.v1` | `512×512` (or `1024×1024`) RGB `NCHW`, ImageNet `(x/255 - mean) / std` | 1-ch sigmoid/clamped alpha `[0,1]` → quantized `u8` (`AlphaR8`) | Motion-adaptive EMA (`ema.rs`) |
| `RvmAdapter` | `matting.rvm.v1` | `src` `NCHW` `[0,1]`; `M512` → `downsample_ratio = 0.5` (`256²` backbone + Stage 2 refiner, within `AM-13` `786,432 B` cap!), `M256` → `downsample_ratio = 1.0`; validator rejects `256² + 0.4` | `IoBinding` ping-pong `r1i..r4i ↔ r1o..r4o`; outputs `fgr` (`[1,3,H,W]`) + `pha` (`[1,1,H,W]`) → `pha` quantized to `u8` (and optional `FgrAlphaRgba8`) | Native recurrent `r1..r4` (EMA bypassed; zeroed on `reset_state()`) |
| `PpMattingV2Adapter` | `matting.pp_mattingv2.v1` | `512×512` RGB `NCHW`, `[-1, 1]` `(x - 127.5) / 127.5` | 1-ch alpha `[0,1]` → quantized `u8` (`AlphaR8`) | Motion-adaptive EMA (`ema.rs`) |
| `PpHumanSegV2Adapter` | `matting.pp_humansegv2_lite.v1` | `192×192` or `256×256` RGB `NCHW` (auto-read from ONNX input shape), `[-1, 1]` | 1-ch softmax/alpha foreground class → quantized `u8` (`AlphaR8`) | Motion-adaptive EMA (`ema.rs`) |

* **Motion-adaptive temporal EMA (`ema.rs`, `02` §11 `#19`):** Pre-allocated `prev_alpha: Vec<u8>`. For each pixel: `diff = |raw - prev| / 255.0`; `beta = BASE_BETA * (1.0 - smoothstep(0.08, 0.35, diff))` (`BASE_BETA = 0.45`). Stabilizes static hair/shoulder flicker while dropping `beta → 0` on rapid hand movement so zero ghosting trails appear. Zero allocations per frame.
* **Custom user `.onnx` adapter:** Inspects ONNX input/output metadata at load time (supports 1-input `[1,3,H,W]` alpha models and 6-input RVM signatures), returning a descriptive `PipelineError::ModelLoadFailed` if the graph is incompatible.

#### D. Model Manager & Hardcoded Catalog (`catalog.rs`, `manager.rs`, `AM-36`)

* **Catalog invariant:** `DOWNLOADABLE_CATALOG` contains **strictly** the 3 permissive models (`BiRefNet-lite` MIT, `PP-MattingV2-STDC1` Apache-2.0, `PP-HumanSegV2-Lite` Apache-2.0). A unit test asserts **zero** entries with `GPL` license or `rvm` id appear in `DOWNLOADABLE_CATALOG`.
* **Pinned immutable URLs & `sha256` (`02` §11 `#17`):**
  * Every downloadable entry carries `id`, `display_name`, `tier`, `license`, `url` (immutable HuggingFace `resolve/<40-hex-commit>/...` or pinned GitHub release tag — never `main`), `pinned_rev`, `expected_sha256` (64 lowercase hex chars — unit test rejects all-zero/placeholder hashes), `expected_size_bytes`, `input_spec`, `norm_spec`.
  * `scripts/export-paddle-onnx.py` provides reproducible `paddle2onnx` export + `sha256` generation for `PP-MattingV2-STDC1` and `PP-HumanSegV2-Lite` if published as pinned GreenCam GitHub release assets, or audited immutable HuggingFace commit SHAs are locked in `catalog.rs`.
* **HTTPS allowlist & security (`02` §3.2):**
  * Port 443 HTTPS only (plain HTTP rejected even on redirects).
  * Allowed hosts: `github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`, `huggingface.co`, `cas-server.xethub.hf.co`, `cas-server.xethub-eu.hf.co`, `transfer.xethub.hf.co`, `transfer.xethub-eu.hf.co`, `cas-bridge.xethub.hf.co`, `us.aws.cdn.hf.co`, `us.gcp.cdn.hf.co`, `cdn-lfs.hf.co`, `cdn-lfs-us-1.hf.co`, `cdn-lfs-eu-1.hf.co`.
  * Manual redirect loop (max 5 hops) re-validates every `Location` URL against HTTPS + host allowlist before following!
* **Atomic staging & verification:**
  * Streams bytes into `<data_dir>/models/.staging/<id>.part` while hashing `sha256` incrementally and emitting progress events (throttled to `≤ 10 Hz` / `≥ 256 KiB` deltas).
  * Rejects path traversal, symlinks, byte count mismatch vs `expected_size_bytes`, or exceeding hard ceiling `MAX_MODEL_DOWNLOAD_BYTES = 1_200 * 1024 * 1024` (`1,200 MiB`).
  * On exact `sha256` match, `sync_all()` + atomic rename to `<data_dir>/models/<id>.onnx` + atomic rewrite of `models/installed.toml`. On error or cancellation, deletes `.staging/<id>.part`.
* **RVM guided import (`import_rvm_onnx(path: &Path)`):**
  * Rejects `.pth`, `.pt`, `.ckpt`, or any non-`.onnx` extension with clear user-facing error (`"PyTorch .pth checkpoints are not supported — import an .onnx export instead."`).
  * Canonicalizes path, verifies regular file + readable + size `≤ 1,200 MiB`, computes `sha256` for diagnostics, persists path in settings (`model.user_path`) without copying or downloading weights.
* **Session-draining uninstall:** Sends `EngineCmd::UnloadModel(id)` and waits for Inference Thread acknowledgment (`ort::Session` dropped) before deleting `<data_dir>/models/<id>.onnx` (prevents Windows open-file deletion failures).

---

### 6.3 `greencam-gpu` — Model-Input Downscale Ring, Un-Padding `MattePipeline` & Asset-Backed Filter Dispatch

1. **`ModelInputPipeline` (`crates/greencam-gpu/src/ai_input.rs` + `shaders/downscale_rgb8.wgsl`):**
   * Owns 1 GPU-only `STORAGE | COPY_SRC` scratch buffer + 2 `MAP_READ | COPY_DST` staging buffers (`MODEL_INPUT_RING_SLOTS = 2`, sized for `M256` = `196,608 B` or `M512` = `786,432 B`) + pre-allocated `Arc<AtomicU8>` tri-state map signals (`MAP_PENDING / MAP_OK / MAP_ERR`, matching `output/ring.rs`).
   * `downscale_rgb8.wgsl`: reads `TexA` (post-`blit_aspect` + output-mirror) with bilinear sampling, applies `LetterboxUv::fit(out_w, out_h, model_side, model_side)` with constant black pad, and packs 4 RGB8 pixels into 3 `u32` words (`196,608 / 4 = 49,152` `u32`s at `M256`; `786,432 / 4 = 196,608` `u32`s at `M512`).
   * **Zero-alloc hot path (`render_loop_alloc` verified):** No `create_*` calls, no `Vec` allocation; skipped completely (`0 GPU passes`) when `!config.effective_requires_any_capability()` or both ring slots are occupied.
2. **Un-padding, Multi-Res `MattePipeline` (`crates/greencam-gpu/src/matte.rs` + `shaders/matte_edge.wgsl`):**
   * `raw_mask` (`COPY_DST | TEXTURE_BINDING`, `R8Unorm`) stores the raw uploaded mask at the model's exact dimensions (`192²`, `256²`, `512²`, `1024²`), rebuilt only off the hot path when mask dimensions change.
   * `blur_tmp` and `feathered_mask` (`RENDER_ATTACHMENT | TEXTURE_BINDING`, `R8Unorm`) run at `256×256` (`M256` / default) or `512×512` (`M512`).
   * `MatteEdgeUniforms` expands to 32 bytes (adding `uv_rect: vec4<f32>`):
     * Pass 1 (H-blur, or single un-pad pass when `feather_px == 0 && uv_rect != IDENTITY`) remaps output `uv ∈ [0,1]²` to `raw_uv = uv * uv_rect.zw + uv_rect.xy` when sampling `raw_mask`!
     * **Result:** The bound `@group(0) @binding(3) mask_tex` is **always 100% pixel-aligned with `TexA` / `src_tex` in `[0, 1]²`** for every built-in and third-party shader (`tint-color`, `green-backdrop`, `virtual-background`, `PersonCutout`, `filter_builtin`) with zero per-shader UV boilerplate!
   * When `feather_px == 0 && uv_rect == IDENTITY`, both passes skip completely (0 GPU cost, preserving M2's `MatteEdgeBand::None` fast path).
   * For RVM `FgrAlphaRgba8` frames, `upload_mask_from_frame` extracts the alpha (`pha`) channel into `raw_mask` `R8Unorm` (zero-alloc scratch slice reused across frames) so every matting consumer receives a uniform `R8Unorm` silhouette.
3. **Asset-backed Tier-1 Filter Dispatch (`compositor/{mod.rs, frame_loop.rs}`):**
   * Extend `FilterPluginShaderDesc<'a>` with `pub has_asset_binding: bool` (defaults to `false` for existing 5-binding filters like `tint-color`).
   * When `has_asset_binding == true`, `register_filter_plugin_shader` creates the `PipelineLayout` with `bind_group_layouts: &[Some(&self.filter_plugin_bgl), Some(&self.overlay_asset_bgl)]` (reusing the exact `OverlayAsset` `@group(1)` layout: `binding(0) texture_2d_array<f32>` + `binding(1) sampler`!).
   * Extend `LayerFrameInput<'a>` with `pub filter_asset: Option<u32>` (overlay asset slot index registered via `register_overlay_asset`).
   * In `encode_filter_plugin`: when `plugin.has_asset_binding`, look up `input.filter_asset` (skipping cleanly if the asset is still decoding asynchronously — never crashing or stalling!) and call `pass.set_bind_group(1, &self.overlay_assets[slot].bind_group, &[])`. Zero allocations, zero new bind groups!
   * Update `frame_loop.rs` `needs_matte` check to `config.effective_requires_capability(CapabilityId::Matting)`.
4. **Single-Submitter `RenderEngine::render_frame` (`recovery.rs`):**
   * Integrates `ModelInputPipeline` drain/dispatch and `AiChannelBus` mask upload inside the single `CommandEncoder` / `Queue::submit` / `device.poll(PollType::Poll)` cycle (`AM-29`).
   * On `GpuDeviceLost` recovery, recreates `ModelInputPipeline`, signals `reset_state()` to `InferenceEngine`, and preserves M5's 7-step recovery & third-party shader quarantine.

---

### 6.4 `greencam-plugin` — Asset-Backed Tier-1 Filters & `Tier1UniformHeader`

1. **`manifest.rs`:**
   * Allow `assets[]` (within existing `UNTRUSTED_ASSET_LIMIT = 16` and `MAX_ASSET_BYTES = 32 MiB`) and at most one `ParamDescriptor::File` on `LayerKind::Filter` in addition to `LayerKind::Overlay`.
   * Extend the `choice` `"asset"` option validation (`options` must match declared `assets[].name`) to cover `LayerKind::Filter` whenever `assets` is non-empty.
2. **`lint.rs`:**
   * Add `validate_tier1_filter_wgsl_with_assets(..., has_assets: bool)` (keeping `validate_tier1_filter_wgsl` calling it with `has_assets = false` for 100% backwards compatibility).
   * When `has_assets == true`, Stage C permits:
     * `@group(0) @binding(0..=4)` (exact existing 5-binding contract)
     * Optional `@group(1) @binding(0)` as `texture_2d_array<f32>` (sampled, float, non-multisampled, arrayed)
     * Optional `@group(1) @binding(1)` as non-comparison `sampler`
     * Any other group/binding still rejects with `BINDING_OUTSIDE_GROUP_0` / `UNEXPECTED_BINDING`.
3. **`uniform.rs` & `host.rs`:**
   * Rename `Tier1UniformHeader._pad: u32` (offset `28..32`, exact 32-byte size/align unchanged!) to `pub asset_slice: u32` (written as `0` for non-asset filters or static images, and the current GIF slice index for animated asset-backed filters).
   * Add zero-alloc `eval_filter_asset(manifest, layer) -> Option<(usize, OverlayAssetRef)>` (resolving bundled `"asset"` choice index and optional custom `ParamValue::File(Some(_))` param index, mirroring `eval_overlay_layer`).
   * Extend `PreparedLayer` with `pub filter_asset: Option<(usize, OverlayAssetRef)>` so `PipelineSession` resolves the asset slot + GIF slice off the hot path with zero allocations.

---

### 6.5 First-Party Matting Plugins Included in M6

Both plugins ship under `plugins/`, load automatically through `PluginRegistry`, pass the full AM-21 `naga` loop lint, require zero Wasm instances (`0.0 ms` control overhead), and work in both 1-layer and multi-layer composable stacks (including with `PersonCutout` and `Image Sticker`).

#### Plugin 1: `plugins/green-backdrop.gcplug` ("Green Backdrop")

```toml
id = "green-backdrop"
version = "1.0.0"
api_version = 1
kind = "filter"
requires = ["matting"]

[[shaders]]
name = "green_backdrop"
path = "shaders/green_backdrop.wgsl"
entry = "fs_main"
vertex_entry = "vs_main"
scale = 1.0
scope = "All"
blend = "Replace"

[[params]]
name = "preset_color"
kind = "choice"
index = 0
default = 0
options = ["Chroma Green", "Chroma Blue", "Studio White", "Custom"]

[[params]]
name = "color"
kind = "color"
index = 1
default = [0.0, 0.694, 0.251, 1.0] # #00B140 studio chroma green (HSV/HEX custom picker)

[[params]]
name = "strength"
kind = "slider"
index = 2
default = 1.0
min = 0.0
max = 1.0

[[params]]
name = "spill"
kind = "slider"
index = 3
default = 0.15
min = 0.0
max = 1.0

[[params]]
name = "invert"
kind = "toggle"
index = 4
default = false
```

* **Shader contract (`shaders/green_backdrop.wgsl`):**
  * Exact 5-binding `@group(0)` contract (`uniforms`, `src_tex`, `cam_tex`, `mask_tex`, `linear_sampler`), 0 loops, `std140` uniform span = `80 B` (`32 B` header + `preset_color: i32` at `32..36`, `color: vec4<f32>` aligned to `48..64`, `strength`/`spill`/`invert` at `64..76`, rounded to `80 B`).
  * Resolves backdrop sRGB color from `preset_color`: `0` → `#00B140` (Chroma Green), `1` → `#0047BB` (Chroma Blue), `2` → `#FFFFFF` (Studio White), `3` (`Custom`) → `uniforms.color.rgb`.
  * Reads `m = textureSample(mask_tex, linear_sampler, uv).r`, computes `person = clamp((m - uniforms.matte_threshold) / max(1.0 - uniforms.matte_threshold, 1e-3), 0.0, 1.0)` (flipped to `1.0 - person` if `invert != 0u`).
  * Applies linear-space `srgb_to_linear` to `src_tex` and the resolved backdrop color; on semi-transparent boundary pixels (`edge = person * (1.0 - person) * 4.0`), subtly neutralizes background color spill toward luma proportional to `uniforms.spill * edge`.
  * Replaces background by `amount = (1.0 - person) * uniforms.strength * uniforms.opacity`, outputting `linear_to_srgb(mix(fg_lin, backdrop_lin, amount))`.

#### Plugin 2: `plugins/virtual-background.gcplug` ("Virtual Background")

```toml
id = "virtual-background"
version = "1.0.0"
api_version = 1
kind = "filter"
requires = ["matting"]

[[shaders]]
name = "virtual_background"
path = "shaders/virtual_background.wgsl"
entry = "fs_main"
vertex_entry = "vs_main"
scale = 1.0
scope = "All"
blend = "Replace"

[[assets]]
name = "studio-dark"
kind = "png"
path = "assets/studio_dark.png"

[[assets]]
name = "warm-bokeh"
kind = "png"
path = "assets/warm_bokeh.png"

[[params]]
name = "asset"
kind = "choice"
index = 0
default = 0
options = ["studio-dark", "warm-bokeh"]

[[params]]
name = "custom_background"
kind = "file"
index = 1
extensions = ["png", "jpg", "jpeg", "gif"]

[[params]]
name = "fit_mode"
kind = "choice"
index = 2
default = 0
options = ["Fill", "Fit"]

[[params]]
name = "strength"
kind = "slider"
index = 3
default = 1.0
min = 0.0
max = 1.0

[[params]]
name = "dim"
kind = "slider"
index = 4
default = 0.0
min = 0.0
max = 1.0
```

* **Shader contract (`shaders/virtual_background.wgsl`):**
  * `@group(0) @binding(0..=4)` (standard filter bindings) + `@group(1) @binding(0) var asset_tex: texture_2d_array<f32>` + `@group(1) @binding(1) var asset_sampler: sampler`. Zero loops; `std140` uniform span = `48 B` (`32 B` header + `asset: i32`, `fit_mode: i32`, `strength: f32`, `dim: f32`; `custom_background` `file` param occupies `0 B`!).
  * Computes aspect-correct background UVs directly from `vec2<f32>(textureDimensions(asset_tex))` vs `vec2<f32>(uniforms.width, uniforms.height)`:
    * `fit_mode == 0` (`Fill`): center-crop to cover full frame with zero black bars and zero distortion.
    * `fit_mode == 1` (`Fit`): letterbox whole image inside frame with neutral black `#000000` fill outside `[0, 1]²`.
  * Samples `textureSample(asset_tex, asset_sampler, bg_uv, uniforms.asset_slice)` (un-premultiplying alpha safely or treating opaque/premultiplied sRGB→linear cleanly), multiplies by `(1.0 - uniforms.dim * 0.75)` in linear space, reads `mask_tex`, and composites `mix(src_lin, bg_lin, (1.0 - person) * uniforms.strength * uniforms.opacity)`.

---

### 6.6 `greencam-ui` M6 Integration (Preserving 3-Layer Decoupling)

1. **`app/` (UI-framework-blind, `--no-default-features` verified):**
   * `command.rs`: Add `UiCommand::SelectModel(String)`, `DownloadModel(String)`, `CancelModelDownload(String)`, `DeleteModel(String)`, `RequestModelFilePick(ModelPickerTarget)` (`Rvm` | `CustomOnnx`), `SetCustomModelPath { target, path }`, `SetModelInputPreset(ModelInputPreset)`, `OpenExternalUrl(String)`.
   * `effect.rs`: Add `AppEffect::OpenExternalUrl(String)`, `AppEffect::OpenModelFilePicker { target: ModelPickerTarget }` (filtered strictly to `["onnx"]`), `AppEffect::StartModelDownload(String)`, `AppEffect::CancelModelDownload(String)`, `AppEffect::DeleteModel(String)`, `AppEffect::SelectAiModel { model_id, user_path }`.
   * `port.rs`: Add AI telemetry + model-manager methods (with default no-op impls on `PipelinePort` so `MockPipeline` stays minimal and deterministic): `poll_ai_telemetry(&self) -> AiTelemetryView`, `model_manager_action(&mut self, action: ModelManagerAction)`.
   * `pipeline.rs`:
     * Spawns `greencam_ai::InferenceEngine` + `ModelManager` off the UI/Render thread.
     * Connects `ModelInputPipeline` ↔ `InferenceEngine` ↔ `AiChannelBus` inside `tick_render` with zero per-frame allocations.
     * Extends `publish_config` off-hot-path asset loading (`request_bundled` / `request_custom` / `resolve_filter_asset`) to cover both `LayerKind::Overlay` **and** asset-backed `LayerKind::Filter` layers, and forwards `active_capabilities` + `ModelReloadKey` to `InferenceEngine`.
   * `controller.rs` & `persistence.rs`: Persist `model_id`, `rvm_onnx_path`, `custom_onnx_path`, and `model_input` in `DeviceViewPrefs` (`settings.toml`, never dirtying Look drafts); auto-activate the first downloaded/imported model when a matting layer is waiting; enforce CPU-EP `M256` clamp badge; surface non-modal missing-model notice whenever `config.effective_requires_capability(CapabilityId::Matting)` and no model is ready. Generic preset-color pairing (zero `plugin_id` hardcoding, mirroring M5's `paired_vec2_params`): when a manifest declares both `preset_color` (`choice` containing `"Custom"`) and `color`, editing `color` via the HSV/HEX picker automatically switches `preset_color` to `"Custom"`.
   * `diagnostics.rs`: Feed live `Preprocess` / `Inference` / `Postprocess` `StageTimingRing` samples into the 300-frame rolling window (`≤ 4 Hz` formatting), reporting GPU-EP vs CPU-EP separately (`AM-28`).
2. **`frontend/egui/`:**
   * `window.rs`: Execute `AppEffect::OpenExternalUrl` (via `webbrowser` / `egui-winit` links) and `AppEffect::OpenModelFilePicker` (via `rfd` filtered to `.onnx`) off the frame tick.
   * `panels/{layer_stack, inspector, diagnostics}.rs`: Unblock `Person Cutout`, `Background Blur`, `Mask scope`, and `MatteEdge`; add the Right Rail `[ Inspector | AI Models ]` tab strip (`ui-ux.md` §2–§3) rendering the 4-tier Model Manager cards + RVM guided card + Custom `.onnx` picker + AI Diagnostics rows strictly from `&UiViewModel` and `&StringTable` (`string_table_lint` verified).

---

## 7. Closure of M6 Open Items (`02-inference-plane.md` §11 `#6, #11, #15–#20`)

| Item | Open Question | M6 Resolution | Verification |
| :--- | :--- | :--- | :--- |
| `02` #6 | `ort 2.0.0-rc.15` `IoBinding` API shape for RVM `r1..r4` | Verified in Task 1 spike; `RvmAdapter` binds pre-allocated `r1..r4` buffers via `Session::create_binding()` / `run_binding()` with ping-pong swap | Unit test + `infer_rvm` bench |
| `02` #11 | TensorRT engine-cache persistence across runs | Enabled via `with_engine_cache(true)` + OS app-cache dir (`trt-cache/`); cold warmup timed separately from steady state | `first_run_warmup` bench + `#[ignore]` TRT test |
| `02` #15 | `EpName::WebGpu` missing from 7-variant frozen `EpName` | Keep frozen 7-variant `EpName` in M6 (preserves M0 `cfg_and_abi_gates`); evaluate `ep::WebGPU` build compatibility in Task 1 spike and record follow-up AM-28 amendment note if needed for Linux AMD/Intel | Spike write-up + `cfg_and_abi_gates` |
| `02` #16 | `ModelOutput::Mask` zero-alloc reuse, letterbox `uv_rect`, `TensorSpec` layout/norm | Additive `VisionModel::infer_into()` default method + `TripleMailbox<MatteChannelFrame>` buffer reuse; `LetterboxUv` un-padded inside `MattePipeline`; layout/norm stored in `greencam-ai::catalog` | `matting_mock_cpu` + `render_loop_alloc` |
| `02` #17 | Immutable model URLs + `sha256` + `paddle2onnx` exports + HF allowlist + `1,200 MiB` cap | Locked in `greencam-ai/src/catalog.rs` (3 permissive tiers only, 0 GPL entries, no placeholder hashes) + `scripts/export-paddle-onnx.py` + port-443 redirect allowlist + `1,200 MiB` ceiling | `model_manager_download_verify` |
| `02` #18 | RVM full-res readback vs `AM-13` `196,608 B` / `786,432 B` caps | Cap M6 RVM input to `M512` (`786,432 B`, `downsample_ratio = 0.5` → `256²` backbone + Stage 2 refiner active) and `M256` (`196,608 B`, `ratio = 1.0`); validator rejects `256² + 0.4` | Unit test in `adapters/rvm.rs` |
| `02` #19 | Stateless-model temporal flicker & box-blur halos | Motion-adaptive zero-alloc CPU EMA in `ema.rs` for the 3 stateless models (bypassed for RVM); Fast Guided Filter / JBU + color decontamination deferred for post-M6 baseline evaluation | `ema.rs` unit tests + `postprocess_mask_write` bench |
| `02` #20 | `ort 2.0.0-rc.15` `ort-artifacts` bundle matrix & OpenVINO plugin EP | Verified in Task 1 spike; builder feature flags, XNNPACK threading, and OpenVINO plugin EP registration documented and tested | Task 1 spike + `ep.rs` unit tests |

---

## 8. Testing Strategy, Benchmarks & Boundaries

### Named M6 & M-C1 Exit Tests (`06-roadmap.md` §3)

1. **`matting_mock_cpu` (`crates/greencam-ai/tests/matting_mock_cpu.rs`):**
   * 0 enabled matting layers → Inference Thread stays parked (**0 infer calls, 0 ms**).
   * Enabling a matting layer activates inference, verifies mask geometry, pre-quantization `[0.0, 1.0]` / post-quantization `0..=255`, monotonic `seq`, zero per-frame allocation growth (`countme`) across 300 frames via `infer_into()`, EMA flicker damping vs fast-motion pass-through, `MatteEdge` changes triggering **0** session reloads, RVM `downsample_ratio` validator rejecting `256² + 0.4`, XNNPACK builder config (`intra_threads = 1`, `allow_spinning = "0"`), and mid-run `ModelRunFailed(EpName)` fallback keeping last good mask.
2. **`model_manager_download_verify` (`crates/greencam-ai/tests/model_manager_download_verify.rs`):**
   * Mock HTTP/HTTPS server fixture testing: GitHub & HuggingFace allowlist + 302 redirect verification; plain HTTP & unknown redirect rejection; `sha256` mismatch rejection + `.staging/` cleanup; `expected_size_bytes` & `1,200 MiB` ceiling rejection; symlink & `..` traversal rejection; atomic `.staging/` → `models/<id>.onnx` + `models/installed.toml` round-trip; cancellation mid-stream; **zero GPL-3.0/RVM entries in `DOWNLOADABLE_CATALOG`**; RVM guided `.onnx` import accepting valid `.onnx` and rejecting `.pth`; uninstall draining active `ort::Session` before file deletion.
3. **`matting_plugins_green_and_virtual_bg` (`crates/greencam-plugin/tests/matting_plugins_green_and_virtual_bg.rs`):**
   * Discovers and loads `plugins/green-backdrop.gcplug` and `plugins/virtual-background.gcplug` (plus M4's `tint-color` and `image-sticker`), verifies `requires = [CapabilityId::Matting]`, `wasm_instance_count() == 0`, `naga` AM-21 loop lint + `@group(1)` asset binding gate, renders both plugins through headless `greencam-gpu` over a synthetic step-edge matting mask (including `LetterboxUv` un-padding, `Fill` vs `Fit` background scaling, custom user file override, and `PersonCutout` + `Image Sticker` multi-layer composition), and asserts exact foreground/background pixel values!
4. **`cpu_ep_fallback_fps_256` (`crates/greencam-ai/tests/cpu_ep_fallback_fps_256.rs` — M-C1):**
   * Enforces `M256` clamp when winning EP is `Xnnpack`/`Cpu`, keeps `wgpu` GPU compositing active, verifies `0 ms` AI when matting disabled, and measures CPU-EP cadence separately from the `11.5 ms` GPU-EP gate (`≤ 50 ms` / `≥ 20 Hz`).
5. **`matting_on_camera_1080p` & `system_gate_total_active_p95` (`crates/greencam-io/tests/`, `#[ignore]` hardware):**
   * Runs live V4L2 1080p capture + live ONNX matting + `green-backdrop` / `virtual-background` + `v4l2loopback` output; reports median and p95 per stage (`capture`, `unpack`, `preprocess`, `inference`, `control`, `composite`, `pack`, `output`) and total active p95 against `≤ 11.5 ms` (raw YUV) / `≤ 22.0 ms` (MJPG 30 Hz), plus model-input readback and `Queue::write_texture` upload times.

### Boundaries

* **Always:** Run `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --workspace`, `render_loop_alloc`, `cfg_and_abi_gates`, `ui_boundary_scan`, `python3 scripts/check-docs.py --strict`, and `rayloc scan --staged`. Report both median and p95 on every benchmark/hardware gate.
* **Ask first:** Any amendment to frozen `EpName` (`02` #15 `WebGpu`), any §5 budget change (`AM-11`), or any new non-listed crate dependency.
* **Never:** Bundle `.onnx`/`.pdparams` weights in git; add GPL/AGPL crates or in-app RVM downloads; import `wgpu` in `greencam-ai`; add `#[cfg(target_os)]` outside `greencam-io`; allocate or call `create_*` inside the render frame loop.
