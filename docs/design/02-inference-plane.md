---
type: spec
summary: Demand-driven multi-capability VisionModel, 4-tier matting registry (3 direct-download + RVM guided import), ort/EP specs, CPU-EP fallback
status: approved
date: 2026-12-23
---

# 02 — Inference plane (`greencam-ai`)

**Status: Design phase — for human review, nothing implemented.** Wave 2 slice B. Contract sources:
[`00-component-map.md`](00-component-map.md) (FROZEN rows, inherited not re-opened),
[`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) (§1, §3 Stage 2, §5, §8.1, §8.2.4, §8.2.5, §8.2.10, §9.1, §10 AM-1…AM-36), [`../../AGENTS.md`](../../AGENTS.md).

**2026-12-22 revision notes (AM-36 / C27):** Corrects the RVM output/ratio spec, updates `ort 2.0.0-rc.15` builder and Execution Provider (EP) guidance (XNNPACK threading, OpenVINO plugin EP, DirectML maintenance mode, CoreML `MLProgram` + static shapes, TensorRT cache), fixes the test-plan alpha-range unit mismatch, and replaces bundled `MODNet` with a 4-tier matting registry: 3 permissive direct-download models via the Model Manager (exact URLs + `sha256` digests left for M6 implementation) plus **RVM (GPL-3.0) as guided manual `.onnx` import only**. Items touching frozen `greencam-core` types or `04-render-plane.md` remain tracked as open M6 items in §11.

---

## 1. Purpose, boundary, budget share

| Item | This plane |
| :--- | :--- |
| Owner crate | `greencam-ai` — impls of the core-declared `VisionModel` + demand-driven capability scheduler + Model Manager download catalog/installer; host owns inference, plugins never run ML (§3 Stage 2, AM-31) |
| Pay-for-what-you-use (AM-28, AM-31) | Every capability (including `matting`, `hands`, future `face`/`pose`) runs **only** when ≥1 enabled layer declares it in `requires[]`. **0 subscribers = 0 ms** (model sleeps, no downscale readback, no mask upload) |
| Depends on | **`greencam-core` only** on the inference hot path (AM-29 removes the `ai → gpu` edge — `greencam-ai` never links `wgpu` or calls `Queue::submit`); never `io`, `plugin`, `gpu`, `ui` (map §3). Model Manager HTTPS download runs strictly off the render thread using `ureq` + `rustls` (same stack as M5b, AM-35) |
| Consumes | Per-model RGB8 byte slices (`&[u8]`, sized per §3.1/§4) + `FrameLayout` + monotonic capture `pts_ns` from the Render-managed 2-slot model-input ring (AM-29, AM-31) |
| Exposes | Typed `ModelOutput` (`Mask` `u8` buffer for Render's `Queue::write_texture`, or `Hands` landmarks + `GestureFlags` + `pts_ns` in `TrackingFrame`) |
| Budget share (§5) | "AI Inference" row: 3.0–6.0 ms median (GPU-EP); decouple to 15–30 Hz above 8 ms; multi-model scheduling uses independent cadences + ROI tracking for hands (AM-31). Gate numbers live only in [`06-roadmap.md`](06-roadmap.md) (AM-11) |
| MSRV, OS-blind, unsafe | Unified workspace MSRV **1.92** (`ort` **2.0.0-rc.15**, AM-32); no `#[cfg(target_os)]` — EP choice is data (§9.1 rule 1); `unsafe` = `ort` FFI only (map §3) |

---

## 2. `VisionModel` trait sketch (AM-31, supersedes AM-8)

FROZEN from §3 Stage 2 / map §2 / `crates/greencam-core/src/inference.rs` (AM-31). Signatures only, no bodies.

```rust
pub enum CapabilityId { Matting, Hands, Face, Pose }

pub trait VisionModel: Send {
    fn id(&self) -> &str;
    fn capability(&self) -> CapabilityId;
    fn input_spec(&self) -> TensorSpec;                       // e.g. 512x512 RGB8 or hand ROI
    /// Demand-driven, GPU-blind inference: consumes RGB8 slice + capture timestamp (`pts_ns`),
    /// returns typed ModelOutput reusing pre-allocated buffers (AM-29, AM-31).
    fn infer(&mut self, input: &[u8], layout: FrameLayout, pts_ns: u64)
        -> Result<ModelOutput, PipelineError>;
    fn reset_state(&mut self);                                // recurrent tensors on resize/reconnect
}

pub struct TensorSpec { pub width: u32, pub height: u32, pub channels: u32, pub dtype: DType }
pub enum ModelOutput {
    Mask { data: Vec<u8>, layout: FrameLayout, pts_ns: u64 }, // pre-allocated u8 buffer reused
    Hands { hands: [Option<HandLandmarks>; 2], gestures: GestureFlags, pts_ns: u64 },
}
pub struct TrackingFrame {
    pub hands: [Option<HandLandmarks>; 2],                    // 21 (x,y,z) pts + confidence + handedness
    pub gestures: GestureFlags,                               // host hints: PalmHold, PalmOpen, Pinch, Fist
    pub pts_ns: u64,                                          // capture timestamp for Δpos/Δt velocity
    pub provider: EpName,
}
pub enum EpName { TensorRt, Cuda, CoreMl, DirectMl, OpenVino, Xnnpack, Cpu } // AM-28 (WebGpu proposed, §11 #15)
// FROZEN by AM-3 — owned by the render plane (greencam-gpu); NEVER triggers an ONNX model reload (AM-31).
#[repr(C)] pub struct MatteEdge { pub feather_px: u32 /* 0..=32 */, pub threshold: f32 /* 0.0..=1.0 */ }
pub trait ModelAdapter: VisionModel { fn load(cfg: &ModelConfig) -> Result<Self> where Self: Sized; }
```

**Contract notes (proposed `greencam-core` amendments, tracked in §11 #16):**
* **Buffer reuse:** `VisionModel::infer` currently returns `ModelOutput::Mask { data: Vec<u8>, ... }` by value with no return path. Zero-allocation reuse across Render ↔ Inference requires either a recycled-buffer return slot (ping-pong `Vec<u8>` pair handed back after `Queue::write_texture`) or an `&mut [u8]` out-parameter.
* **Letterbox transform:** Neither `FrameLayout` nor `ModelOutput::Mask` carries pad/crop UV offsets required for Render to un-pad letterboxed masks or landmarks.
* **Layout & normalization metadata:** `TensorSpec` tracks `(width, height, channels, dtype)` only; per-model tensor layout (`NCHW` vs `NHWC`) and normalization constants belong in each `ModelAdapter` / registry entry (see §4).

---

## 3. Model registry & Model Manager

### 3.1 Supported capability registry (4-tier matting + v2.1 hands)

Users pick the matting tier that matches their hardware. The **3 permissive tiers** (MIT / Apache-2.0) download directly through the Model Manager (§3.2); **RVM (GPL-3.0)** uses **guided manual `.onnx` import only** (no in-app download). **No model weights are bundled in the repo, git, or base installer** (AGENTS.md).

| ID / Tier | Model | License | Hardware target | Model input | Output | State |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `matting.birefnet_lite.v1` *(Tier 1 — best quality, slow)* | **BiRefNet-lite** (`onnx-community/BiRefNet_lite-ONNX`; optional full `BiRefNet-ONNX`) | **MIT** (base BiRefNet) | **dGPU required** (~44.4M params; lite ~114 MB FP16 / ~224 MB FP32; full ~490 MB FP16 / ~973 MB FP32) | `512×512`–`1024×1024` RGB `NCHW` (FP16/FP32) | 1-ch alpha `u8` → `R8Unorm` | stateless (needs EMA) |
| `matting.rvm.v1` *(Tier 2 — good quality, fast)* | **RVM** (`PeterL1n/RobustVideoMatting` v1.0.0: `rvm_mobilenetv3_{fp32,fp16}.onnx`, optional `rvm_resnet50_{fp32,fp16}.onnx`) | **GPL-3.0 weights** (guided manual `.onnx` import only; no in-app download) | **dGPU recommended** (`resnet50` needs dGPU; `mobilenetv3` ~3.74M params, ~13–15 MB FP32 / ~7 MB FP16 also runs on iGPU/CoreML/CPU) | `src`: RGB `[0,1]` `NCHW` + `r1i..r4i` + `downsample_ratio` FP32 scalar `[1]` (see §4) | `fgr` (`[B,3,H,W]` RGB `[0,1]`) + `pha` (`[B,1,H,W]` alpha `[0,1]`) → `Rgba8Unorm` `u8` + `r1o..r4o` | recurrent tensors (`r1..r4`) |
| `matting.pp_mattingv2.v1` *(Tier 3 — balanced)* | **PP-MattingV2-STDC1** (`PaddlePaddle/PaddleSeg` `ppmattingv2-stdc1-human_512`) | **Apache-2.0** | **Balanced** (iGPU / entry dGPU / fast CPU; ~9M params) | `512×512` RGB `NCHW`, `[-1, 1]` | 1-ch alpha `u8` → `R8Unorm` | stateless (needs EMA) |
| `matting.pp_humansegv2_lite.v1` *(Tier 4 — low-tier fast)* | **PP-HumanSegV2-Lite** (`PaddlePaddle/PaddleSeg` `human_pp_humansegv2_lite`) | **Apache-2.0** | **Low-tier / CPU-EP** (MobileNetV3; ~2–5 MB weights) | `192×192` or `256×256` RGB `NCHW` (fixed export shape) | 1-ch alpha/mask `u8` → `R8Unorm` | stateless (needs EMA) |
| `hands.mediapipe.v1` *(v2.1 / M7)* | Palm Detector + Hand Landmarks (ROI-tracked) | **Apache-2.0** | Optional download; runs **only** when an enabled interactive plugin declares `requires: ["hands"]` | `192²`/`256²` full frame (detect) → cropped hand ROI (track), `NHWC` | 21 3D keypoints/hand + `GestureFlags` + `pts_ns` | ROI tracker state |

* **Previous `MODNet` default:** `matting.modnet.v1` (AM-3) is superseded by the 4-tier registry above (**AM-36 / C27**).
* **Custom user-loaded `.onnx`:** Absolute path in config key `model.user_path`, resolved at runtime, validated (exists, readable `.onnx`, `sha256` logged in diagnostics). GPL-3.0 weights (RVM) never enter the repo tree, package, or git.
* **Adding a model:** Add one `ModelAdapter` impl + one static catalog entry (`id`, `capability`, `TensorSpec`, normalization/layout spec, download metadata, EP preferences). **No `greencam-core` change**, no plugin-side hook.

### 3.2 Model Manager (3 direct-download tiers + guided manual RVM import)

A compact Model Manager lets users pick one of the 4 matting tiers (showing tier hint, disk size, license badge, and active-EP suitability warning). Only the **3 MIT/Apache-2.0 tiers** are present in the in-app HTTPS downloader catalog; **RVM (GPL-3.0)** is strictly guided manual import.

* **Transport & thread placement (permissive tiers only):** Uses a background HTTPS worker stack (`ureq` + `rustls`, no OpenSSL, no `tokio`, no `git` CLI; same stack adopted by M5b, AM-35). Downloads run strictly off the render thread; inference and rendering stay 100% network-blind.
* **Hardcoded downloader catalog (MIT / Apache-2.0 only):** Compile-time static table storing `id`, `display_name`, `tier`, `license`, `url`, `pinned_rev`, `expected_sha256`, `expected_size_bytes`, `input_spec`, and `norm_spec`:
  * **BiRefNet-lite (optional full BiRefNet):** HuggingFace `onnx-community/BiRefNet_lite-ONNX` (`onnx/model.onnx` / `onnx/model_fp16.onnx`) — pinned at M6 to an immutable commit SHA (`resolve/<commit>/onnx/...`) rather than floating `resolve/main/`.
  * **PP-MattingV2-STDC1 & PP-HumanSegV2-Lite:** Official `PaddlePaddle/PaddleSeg` distributes Paddle checkpoints (`.pdparams`, e.g., `paddleseg.bj.bcebos.com/matting/models/ppmattingv2-stdc1-human_512.pdparams`), **not** pre-exported `.onnx` files. Before M6 locks the catalog, either publish reproducible `paddle2onnx` exports (script + checksum) under a pinned GreenCam GitHub release tag, or pin immutable HuggingFace commit SHAs + verified `sha256` digests from audited mirrors (candidates checked: `pstic/spatialthings-onnx` for `ppmattingv2-stdc1-human_512.onnx`; `unography/PP-HumanSegV2-Lite` / `opencv/human_segmentation_pphumanseg` for human-seg variants).
  * **URL & digest pinning (left for M6):** Exact GitHub/HuggingFace download URLs (immutable release tags or commit SHAs — never floating `main`) and verified `expected_sha256` digests are populated during M6 implementation. Do **not** ship placeholder hashes in release builds (§11 #17).
* **Guided manual import — RVM (GPL-3.0, zero in-app download):** When the user selects **RVM**, the Model Manager renders a guided card with **no** in-app download action:
  * Short project summary and upstream attribution (`Robust Video Matting`, `PeterL1n/RobustVideoMatting`).
  * Accurate license copy (do **not** write *"for individual usage"*): `"Licensed under GPL-3.0 (free to use; redistributing the weights or derivative works requires GPL-3.0 compliance and source disclosure). GreenCam does not bundle or download these weights."`
  * Which file to download: `rvm_mobilenetv3_fp32.onnx` or `rvm_mobilenetv3_fp16.onnx` (recommended default), or `rvm_resnet50_fp32.onnx` / `rvm_resnet50_fp16.onnx` for stronger dGPUs.
  * **`[Go to download]`** — opens the upstream `PeterL1n/RobustVideoMatting` Releases page in the user's system browser.
  * **`[Import .onnx file]`** — opens the native file picker filtered to `.onnx` (**not** `.pth`: PyTorch checkpoints are incompatible with `ort`, require heavy per-vendor `libtorch` builds, and use unsafe Python pickle). Validates the file exists and is readable, logs `sha256` in diagnostics, and stores the path in `model.user_path`.
* **HTTPS host allowlist (port 443 only; plain HTTP and unknown redirects rejected):**
  * **GitHub:** `github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com` (same as M5b, AM-35).
  * **HuggingFace (Hub + Xet/LFS 302 redirects):** `huggingface.co`, `cas-server.xethub.hf.co`, `cas-server.xethub-eu.hf.co`, `transfer.xethub.hf.co`, `transfer.xethub-eu.hf.co`, `cas-bridge.xethub.hf.co`, `us.aws.cdn.hf.co`, `us.gcp.cdn.hf.co`, `cdn-lfs.hf.co`, `cdn-lfs-us-1.hf.co`, `cdn-lfs-eu-1.hf.co` (regional `*.hf.co` edges may require catalog updates or suffix matching).
* **Validation & atomic install:** Download to OS app-data/cache dir `models/.staging/<id>.part` → reject path traversal / symlinks → enforce per-model `expected_size_bytes` match + hard ceiling (**proposed `1,200 MiB`**; separate from M5b's 32/64 MiB plugin cap, §11 #17) → verify `sha256` → atomic rename to `models/<id>.onnx` → record `models/installed.toml` (`id`, `pinned_rev`, `url`, `sha256`, `license`, `size_bytes`).
* **Uninstall / missing model:** Uninstalling stops/drains any active `ort::Session` using that file before deleting it. If a layer requires `matting` while no model is installed, return `PipelineError::ModelLoadFailed` with remediation pointing to the Model Manager — never silently auto-download without user action.

---

## 4. Preprocess spec (GPU downscale → mapped ring → CPU normalize, AM-29)

| Step | Where | In | Out |
| :--- | :--- | :--- | :--- |
| Demand check | Render Thread | active `requires[]` union | if 0 capabilities active or no free model-input slot → **skip dispatch completely** (0 GPU cost, AM-29, AM-31) |
| Fit frame → model input | Render Thread, WGSL compute | `camera_base` (`Rgba8Unorm`) | letterboxed RGB8 written into a GPU-only `STORAGE \| COPY_SRC` scratch buffer |
| Staging copy | Render Thread, same encoder | GPU scratch buffer | `copy_buffer_to_buffer` into a free slot of the **2-slot `MAP_READ \| COPY_DST` model-input ring** (AM-29: `MAP_READ` never combines with `STORAGE`) |
| Slot → host | Render Thread (`Device::poll`) → Inference Thread | mapped `u8` slice (`196,608 B` at `256²`, `786,432 B` at `512²`) | copied/handed to pre-allocated Inference Thread buffer; Render drops `BufferView` and `unmap()`s |
| Normalize → tensor | CPU, Inference Thread, pre-allocated buffer | CPU `u8` slice | `f32`/`f16` tensor (`NCHW` or `NHWC` per model below; `256²×3×4 = 768 KiB`, `512²×3×4 = 3 MiB`) assembled **CPU-side, never crossing the `wgpu` bus** (AM-13) |

### Per-model preprocessing matrix

| Model | Layout | Input size & scaling | Normalization (RGB) | Extra inputs |
| :--- | :--- | :--- | :--- | :--- |
| `BiRefNet-lite` | `NCHW` | `512×512` (or `1024×1024` for high-res variant) | Model-card mean/std (ImageNet norm; verify exact `onnx-community` preprocessor config at M6) | none |
| `RVM` | `NCHW` | Full frame or `720p`/`1080p` with `downsample_ratio` targeting `256–512 px` internal backbone (`0.25–0.4` at `1080p`, `0.375–0.6` at `720p`, `1.0` at `≤512²`) | `[0.0, 1.0]` (`x / 255.0`) | `r1i..r4i` (zero `[1,1,1,1]` on init/`reset_state()`) + `downsample_ratio` (always **FP32** `[1]`) |
| `PP-MattingV2-STDC1` | `NCHW` | `512×512` | `[-1.0, 1.0]` (`(x / 255.0 - 0.5) / 0.5`, i.e., `(x - 127.5) / 127.5`) | none |
| `PP-HumanSegV2-Lite` | `NCHW` | `192×192` or `256×256` (fixed export shape) | Verify exact PaddleSeg export config (`mean=0.5, std=0.5`) at M6 | none |
| `hands.mediapipe.v1` | `NHWC` | `192²`/`256²` palm detect → cropped hand ROI | `[0.0, 1.0]` (verify per exported checkpoint at M7) | ROI crop transform |

* **RVM `downsample_ratio` vs AM-3/AM-13 slot size:** Never pass `256×256` with `downsample_ratio = 0.4` (that shrinks the backbone to `102×102`). Passing `256×256` with `downsample_ratio = 1.0` bypasses RVM's Stage 2 Deep Guided Filter refiner (losing RVM's edge advantage). Conversely, full `1080p` RGB8 readback is `6,220,800 B` — exceeding the `196,608 B` (`256²`) / `786,432 B` (`512²`) AM-3/AM-13 contact limits. Resolve at M6: either cap RVM input to `512²` (`ratio = 1.0`) or amend AM-3/AM-13 for an opt-in dGPU RVM input size (§11 #18).
* **Letterbox:** Keep aspect, constant-color pad, record pad offsets so Render un-pads when sampling the mask and maps hand/face landmarks back to full-frame UV coordinates (contract gap noted in §2 and §11 #16).
* **Buffer reuse (AGENTS.md hot path):** Scratch buffer, 2-slot staging ring, CPU tensor buffer, and output `u8` mask buffer are pre-sized at model load and reused — **nothing allocates per frame**.

---

## 5. Inference spec (Low-Tier EP Chain & Multi-Model Scheduler, AM-28, AM-31)

`ort` **2.0.0-rc.15** targeting ONNX Runtime **1.31** (§8.2.5; exact builder feature matrix verified at M6, §11 #20). EPs register in preference order (AM-28):

```rust
// XNNPACK owns an internal threadpool: set ORT intra-op threads to 1 and disable spinning
// when XNNPACK is active, passing physical core count to XNNPACK itself to avoid contention.
let session = Session::builder()?
    .with_intra_threads(1)?
    .with_config_entry("session.intra_op.allow_spinning", "0")? // when XNNPACK enabled
    .with_execution_providers([
        ep::TensorRT::default()
            .with_engine_cache(true)
            .with_engine_cache_path(trt_cache_dir)          // OS app-cache dir (§11 #11, 05 §7)
            .build(),
        ep::CUDA::default().build(),
        ep::CoreML::default()
            .with_subgraphs()
            .with_model_format(CoreMLModelFormat::MLProgram) // preferred for macOS 12+ / ANE
            .with_static_input_shapes(true)                  // prevents ANE dynamic-shape CPU fallback
            .with_compute_units(ComputeUnits::CPUAndNeuralEngine)
            .build(),
        ep::DirectML::default().build(),                     // maintenance mode on Windows; see notes
        ep::OpenVINO::default().build(),                     // built-in EP deprecated -> plugin EP
        ep::XNNPACK::default()
            .with_intra_op_num_threads(physical_cores)
            .build(),
    ])?
    .commit_from_file(model_path)?;
```

*(Note: verify exact `ort 2.0.0-rc.15` method names such as `with_config_entry`, `with_model_format`, `with_static_input_shapes`, and `with_intra_op_num_threads` during the M6 spike; `with_engine_cache` / `with_engine_cache_path`, `with_subgraphs`, and `Session::builder()` are confirmed in `ort 2.0.0-rc` docs.)*

| Rule | Spec |
| :--- | :--- |
| EP chain (AM-28) | TensorRT → CUDA → CoreML → DirectML → OpenVINO → XNNPACK → CPU, in that registration order (§3 Stage 2, §8.1). **Proposed addition (§11 #15):** `EpName::WebGpu` (`ep::WebGPU` / `onnxruntime-ep-webgpu`, Dawn → Vulkan/D3D12/Metal) for Linux AMD/Intel GPUs and post-DirectML Windows GPUs (note: `cuda` + `webgpu` cannot share one build, §8.2.5) |
| DirectML status (2026) | `microsoft/DirectML` is in **maintenance mode** (security/compliance only, no new features). DirectML remains a functional Windows fallback today, while Microsoft directs Windows 11 24H2+ toward **Windows ML** and the **WebGPU EP** |
| OpenVINO EP status (2026) | ONNX Runtime deprecated the legacy built-in OpenVINO EP in favor of the standalone **Plugin EP** (`onnxruntime-ep-openvino`). Plan plugin library registration and packaging at M6 (§11 #20) |
| XNNPACK rules | XNNPACK expects **NHWC** while ONNX uses **NCHW**; verify `ORT_ENABLE_ALL` folds `Transpose` nodes during profiling. Pass physical core count to XNNPACK, keep ORT intra-op threads at `1`, and disable `allow_spinning` to prevent dual-threadpool contention |
| CoreML rules | Set `ModelFormat = MLProgram`, `RequireStaticInputShapes = 1`, `with_subgraphs()`, and `CPUAndNeuralEngine`. Even with `with_subgraphs()`, control-flow/`Loop` recurrent graphs (RVM) can fall back from ANE; export fixed-shape models and measure fallback ops |
| `IoBinding` (`02` #6) | `ort` exposes `session.create_binding()`, `bind_input()`, `bind_output()` (pre-allocated), `bind_output_to_device()` (dynamic shape), and `run_binding()`. Use `IoBinding` for RVM recurrent tensors `r1..r4` to avoid per-frame CPU-GPU round-trips |
| Availability source | `ep::X::is_available()` reports what the **linked ONNX Runtime binary** was built with — not the Cargo feature (§8.2.5) |
| Prebuilt set + no GPU provider | Official Microsoft universal prebuilts cover CPU, CUDA, and TensorRT. DirectML, CoreML, OpenVINO, and XNNPACK depend on `pykeio/ort-artifacts` feature-matched bundles (strict link-time matching) or custom/plugin builds — verify the exact `2.0.0-rc.15` bundle matrix per OS at M6 (§11 #20). `MIGraphX` is absent from standard prebuilts (AMD Linux needs self-built ORT + `ORT_LIB_PATH`, or `WebGPU` EP once amended). If every GPU EP fails, `ort` falls back to XNNPACK/CPU silently, publishes `"GPU provider: none"`, and **the `wgpu` GPU render plane stays active** (AM-28) |
| Per-operator fallback | preference order gives automatic per-op fallback (§8.1); count offloaded ops and decouple inference to 15–30 Hz if median/p95 exceeds 8 ms (§5) |
| Multi-model scheduling (AM-31) | When multiple capabilities are active (e.g., `matting` + `hands` for Energy Orb), each model runs on its own independent cadence (e.g., matting @ 20–30 Hz, hands @ 30 Hz via ROI crop tracking — palm detector runs only when no hand is locked). Per-model latency is reported separately so users can disable heavy interactive plugins on low-tier hardware (AM-33) |
| Thread placement (AM-29) | Dedicated Inference Thread owns all `ort::Session`s and **never touches `wgpu::Device` or `Queue`**. Render owns the 2-slot model-input ring and uploads returned `u8` mask buffers via `Queue::write_texture` inside its single per-frame `Queue::submit` |
| Frame-drop | Latest-frame-wins, never queue: on overrun Render skips downscale/readback (AM-29), keeps the last good mask in VRAM, and counts mask-seq lag |
| Mid-run EP failure | `infer` returns `PipelineError::ModelRunFailed(EpName)` (AM-18): keep last good mask, relabel `"GPU provider: none"`, rebuild session on Inference Thread (coordinating cleanly if `GpuDeviceLost` also fired from a shared GPU TDR) |
| Capability dedup + gesture hints | One run per active capability; typed `TrackingFrame` (`hands`, `gestures`, `pts_ns`) broadcasts to all subscribed interactive plugins so plugins can detect gesture sequences (`PalmHold → PalmOpen`) and compute accurate throw velocity (`Δpos / Δt`) |

---

## 6. Postprocess spec (mask upload via `Queue::write_texture`, AM-29)

| Field | Contract |
| :--- | :--- |
| Mask format — `BiRefNet-lite`, `PP-MattingV2-STDC1`, `PP-HumanSegV2-Lite` | `R8Unorm`, R = alpha (`u8` `0..=255`; `65,536 B` at `256²`, `262,144 B` at `512²`, `1,048,576 B` at `1024²`) |
| Mask format — `RVM` | `Rgba8Unorm`, **R/G/B = `fgr` (predicted foreground RGB), A = `pha` (alpha matte)** (`u8` `0..=255`; `262,144 B` at `256²`, `1,048,576 B` at `512²`). Recurrent outputs `r1o..r4o` stay on the Inference Thread (`IoBinding`) and feed the next frame's `r1i..r4i` |
| Mask size | model output size (`192²`–`1024²` depending on selected model), not necessarily full output frame size |
| Write path (AM-29) | Inference Thread quantizes float `[0.0, 1.0]` output to `u8` (`0..=255`) in a pre-allocated buffer; Render Thread uploads directly via **`Queue::write_texture`** into a `COPY_DST \| TEXTURE_BINDING` mask texture (replaces the invalid `R8Unorm` compute `STORAGE_BINDING` path and removes the extra mask compute dispatch) |
| Render-plane sampling | sampled only (`TEXTURE_BINDING`), filter `Linear`, address `ClampToEdge`, uv through the §4 letterbox transform; bound read-only to every composable layer in `Vec<Layer>` (AM-30) |
| Edge treatment | `MatteEdge { feather_px: 0..=32, threshold: 0.0..=1.0 }` (default `feather_px: 2`) is **owned by the render plane**, runs at mask resolution before upsampling (AM-28), and **never triggers an ONNX reload** (AM-31) |

**Quality notes for M6 / `04-render-plane.md` (proposed additions, §11 #19):**
* **Motion-adaptive temporal EMA (stateless models):** `BiRefNet-lite`, `PP-MattingV2-STDC1`, and `PP-HumanSegV2-Lite` run frame-by-frame and shimmer on hair/edges without temporal filtering. Blending `α_t = β·α_{t-1} + (1 - β)·α_raw` (dropping `β` toward `0` when frame-to-frame RGB/alpha difference is large) suppresses flicker without ghosting; `RVM` normally disables EMA because `r1..r4` already carry temporal state.
* **Edge-aware upsampling & spill removal:** Separable box blur at low mask resolution softens hair strands and leaves background color halos. Evaluating optional **Fast Guided Filter / Joint Bilateral Upsampling (JBU)** guided by full-res camera luma/RGB and **foreground color decontamination** (`F = (C - (1 - α)B) / α`, or using RVM's `fgr` RGB directly) belongs in `04-render-plane.md` §8 after M6 baseline measurement.

---

## 7. Budget table

| Row | Preprocess | Inference | Postprocess | Row median | p95 gate | Method |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| GPU-EP (§5 row) | 0.3 ms | 2.5–5.5 ms | 0.2 ms | 3.0–6.0 ms | ≤ 8.0 ms keeps 60 Hz, above → decouple to 30 Hz | criterion bench + per-stage histogram |
| CPU fallback (§8.2.10) | ≤ 4 ms | ≤ 29 ms | ≤ 2 ms | **≤ 35 ms** | 50 ms/frame @ 256 px input → ≥ 20 FPS | same bench, CPU-EP-only profile |

* GPU-EP median band is §5 as written; the per-stage split sums to it and is **proposed by this slice** —
  the histogram measures it, the design doc owns the row (AGENTS.md: no quiet re-baseline). p95 is
  **derived** from §5's "> 8 ms → decouple to 30 Hz" threshold; §5 records no p95 for this row (§11).
* Never quote 16.67 ms for CPU. The CPU row has a §5 line: design doc §5's **CPU-fallback budget**
  carries the 50 ms/frame target (≥ 20 FPS) and the 35 ms inference share at 256 px with no GPU
  execution provider. That split is an **allocation** anchored on §8.2.10 (`MODNet@256 ≈ 20 FPS`;
  **`RVM@ratio 0.4 ≈ 25–29 FPS` was measured at `640×480` input → `256×192` backbone, not `256×256`**),
  not a measured per-stage profile for the 4 new registry models; `BiRefNet-lite` (dGPU), `RVM`,
  `PP-MattingV2-STDC1` (`512²`), and `PP-HumanSegV2-Lite` (`192²`/`256²`) are all **unmeasured** on
  target hardware and validated at M6 / M-C1 in [`06-roadmap.md`](06-roadmap.md). CPU-side
  JPEG/MJPEG decode is charged to this row on the CPU path (AM-14 — superseding AM-2's "only"); on
  GPU-EP hardware the §5 **MJPG row** carries the decode, measured at M1. Decode mode is visible in
  diagnostics (AM-2). Report median **and** p95 (AGENTS.md); a hot-path PR ships with before/after
  numbers.

---

## 8. Model load / reload policy

* Load lazily/on-demand on the Inference Thread when a capability first gains ≥1 enabled layer subscriber (and unload/sleep at 0 ms when subscriber count drops to 0, AM-31).
* If the selected model is not yet installed in `models/`, return `PipelineError::ModelLoadFailed` with remediation pointing to the Model Manager; never block or download on the render thread.
* Reload **only** when an immutable `PipelineConfig` snapshot changes a model-affecting key: **model id, input size, RVM `downsample_ratio`, or provider chain** — **never on `MatteEdge` changes** (AM-31; `MatteEdge` is a render-plane uniform). No key change, no touch.
* `reset_state()` ownership (AM-31): owned by the Inference Thread; fires automatically on model input-size change, camera reconnect (`DeviceLost` recovery), or explicit user reset — preventing RVM recurrent tensor shape mismatches.
* Reload runs **off the render thread**; during reload the render plane keeps compositing the last good mask — the frame never blanks.
* Uninstall of an active model drains/stops its `ort::Session` on the Inference Thread before removing the file from `models/`.
* Warm-up: the first run after load is measured separately and excluded from steady-state numbers (§9).
* Failure path: corrupt weights, `sha256` mismatch, missing ONNX Runtime, all-EP registration failure, session-commit error → `PipelineError::ModelLoadFailed` (AM-3) with remediation string; never a sink state.
* Mid-run failure path (AM-18): `PipelineError::ModelRunFailed(EpName)` keeps the last good mask, relabels `"GPU provider: none"`, and rebuilds the session on the Inference Thread (coordinating cleanly if `GpuDeviceLost` fired simultaneously).

---

## 9. Risks

| Risk | Ground | Handling |
| :--- | :--- | :--- |
| EP availability is not a Cargo feature | §8.2.5 | publish `"GPU provider: none"`; verify `ort-artifacts` `2.0.0-rc.15` bundle matrix per OS at M6; AMD Linux needs self-built ORT (`ORT_LIB_PATH`) or proposed `WebGPU` EP |
| OpenVINO built-in EP deprecated | ONNX Runtime 2026 | migrate packaging/registration to standalone `onnxruntime-ep-openvino` plugin EP (§11 #20) |
| DirectML in maintenance mode | `microsoft/DirectML` | keep as Windows fallback today; evaluate Windows ML / `WebGPU` EP as forward path (§11 #15) |
| XNNPACK threadpool / NHWC mismatch | ONNX Runtime docs | set ORT intra-op threads to `1`, `allow_spinning = "0"`, pass physical cores to XNNPACK; profile for leftover `Transpose` ops |
| Per-op fallback cost unmeasured | §8.1 | offloaded-op counter + histogram before tuning |
| Quantized/FP16 model accuracy drift | OPEN | measure alpha error vs a float reference; no threshold invented |
| First-frame warm-up (TensorRT engine build, CoreML compile) | OPEN, §8.2.4/§8.2.5 | enable TensorRT engine cache in OS app-cache dir; measure and exclude first run from steady-state gates |
| CoreML drops control-flow-heavy / dynamic-shape graphs | §8.2.4 | `with_subgraphs()` + `MLProgram` + `RequireStaticInputShapes = 1` + `CPUAndNeuralEngine`; verify RVM op coverage |
| RVM full-res input exceeds AM-3/AM-13 readback cap | §4 | `1080p` RGB8 = `6,220,800 B`; either cap RVM to `512²` (`ratio = 1.0`, loses Stage 2 refiner) or amend AM-3/AM-13 (§11 #18) |
| Paddle `.pdparams` → `.onnx` provenance & HF CDN drift | §3.2 | publish audited `paddle2onnx` artifacts or pin immutable commit SHAs + verified `sha256`; allowlist HF Xet/LFS redirect hosts |
| Model latencies unmeasured across 4 new tiers | §7, §8.3 | benchmark `BiRefNet-lite`, `RVM`, `PP-MattingV2-STDC1`, `PP-HumanSegV2-Lite` on dGPU, iGPU, Apple Silicon, and CPU at M6 / M-C1 |
| Stateless model temporal flicker & box-blur halos | §6 | track EMA + Fast Guided Filter / color decontamination proposal with `04-render-plane.md` (§11 #19) |

---

## 10. Test plan

* Unit, mock input textures, no hardware: `infer` asserts mask geometry (`mask_layout == TensorSpec`),
  pre-quantization float alpha `0.0..=1.0`, post-quantization `u8` mask range `0..=255`, mask seq +1
  per frame, zero per-frame allocation growth, `EpName::Cpu` on CPU-only.
* Unit: registry rejects a catalog id with a mismatched `user_path` source and the reverse; reload
  fires only on a model-affecting key change (never on `MatteEdge`); failure path returns a named
  state + remediation string; RVM `downsample_ratio` validator rejects invalid `256²` + `0.4`
  combinations; `ort` builder config sets `allow_spinning = "0"` and `intra_op_num_threads = 1`
  when XNNPACK is enabled.
* Unit (Model Manager, mock HTTPS server): allowlist accepts pinned GitHub + HuggingFace Hub/Xet/LFS
  redirect hosts and rejects plain HTTP or unknown redirects; rejects mismatched `sha256`,
  oversized payloads, symlinks, and path traversal; writes to `.staging/` and atomically renames;
  downloader catalog contains **zero** GPL-3.0/RVM entries; RVM guided card renders accurate
  GPL-3.0 copy, `[Go to download]`, and `[Import .onnx file]` (rejects `.pth` / non-`.onnx`);
  uninstall drains active session before
  file removal.
* Hardware, `#[ignore]`, setup command in the test comment (AGENTS.md, §9.6): on-camera matting (M6) —
  `camera attached; user in the video group`; CUDA/TensorRT — `NVIDIA driver + ONNX Runtime with CUDA EP;
  export ORT_LIB_PATH`; CoreML + RVM — `macOS 14+; model.user_path=<path to RVM .onnx>`.
* Benches under `benches/` when the crate lands: `preprocess_256`, `infer_birefnet_lite`,
  `infer_rvm`, `infer_pp_mattingv2_512`, `infer_pp_humansegv2_lite`, `infer_cpu_ep`,
  `postprocess_mask_write`, `first_run_warmup`; baselines recorded against §7.

---

## 11. Open challenges — reconciled with design doc §10 (AM-1 … AM-36)

| # | Challenge | Owner | Status |
| :--- | :--- | :--- | :--- |
| 1 | AM-3 accepted a `greencam-ai → greencam-gpu` edge the map §3 row listed as "May depend on: core" only | lead (amendment in map §3) | **resolved by AM-3; SUPERSEDED by AM-29**: `greencam-ai → greencam-core` only (`greencam-ai` never links `wgpu` or `greencam-gpu`); map §3 and this doc §1 record it |
| 2 | `MaskHandle`/`GpuFrame` placement: a `wgpu` type in a core-declared signature (inherited C1/C4) | lead | **resolved by AM-8/AM-12; SUPERSEDED by AM-29 + AM-31**: `MaskHandle` and `FrameHandle` removed; `VisionModel::infer` returns typed `ModelOutput` (`u8` mask uploaded via `Queue::write_texture`), and `Output::submit` takes `OutputFrame` |
| 3 | GPU-EP zero-copy tensor binding: no portable wgpu↔ORT device-memory sharing, so §4 uses a small mapped readback, not a frame copy — tension with AGENTS "frames move GPU→GPU" | design doc §5/§8.1 | **resolved by AM-3 + AM-13 + AM-29 + AM-34**: 3-slot `MAP_WRITE` ingest staging ring + 2-slot `MAP_READ` RGB8 model-input ring (`196,608 B` at 256², `786,432 B` at 512²) + `Queue::write_texture` mask upload + 4-slot sink mailbox ring are the allowed CPU contacts; model-input readback and mask upload costs are measured lines in the **M6** gate |
| 4 | CPU fallback had no §5 row (inherited C3) | design doc §5 — the **CPU-fallback budget** rows | **resolved by AM-4 + AM-28**: §5 carries the CPU-EP fallback budget (the **2/35/2/3/2** split with `wgpu` GPU compositing active ≤ 3 ms, stated as an allocation), control share ≤ 2 ms is AM-4, and the CPU-path gate is `M-C1` in `06-roadmap.md` (AM-11); §7 of this doc states no threshold |
| 5 | MSRV split 1.92 (`ort`, `eframe`) vs 1.88 (rest) | design doc §9.6 | **resolved by §9.6 + AM-7; SUPERSEDED by AM-29 + AM-32**: unified workspace MSRV **1.92** (`ort 2.0.0-rc.15`, `egui 0.35` via `winit`+`egui-wgpu` replacing `eframe`, `wasmi` replacing `wasmtime`) |
| 6 | `ort` IO-binding API shape for pre-allocated outputs unconfirmed against 2.0.0-rc.15 | spike at M6 | **open, owned by M6** — docs confirm `create_binding`, `bind_input`, `bind_output`, `bind_output_to_device`, `run_binding`; compile/bench verification with RVM `r1..r4` pending M6 |
| 7 | No landmark model chosen; capability registry keys unassigned | design doc §3 Stage 2 | **resolved by AM-3; UPDATED by AM-31 + AM-34 + #17**: `hands.mediapipe.v1` (`CapabilityId::Hands`) ships in **v2.1 (`M7`)**, demand-driven (0 ms when disabled); matting registry updated to 4 tiers (3 direct-download + RVM guided `.onnx` import, see #17) |
| 8 | Named host state for model-load failure (`ModelLoadFailed`?) absent from the §9.5 seven | design doc §9.5 + `01-io-portability.md` | **resolved by AM-3**: `PipelineError::ModelLoadFailed` owned by `greencam-ai`; no new host state |
| 9 | `MatteEdge` parameter set and radius bounds unspec'd | `04-render-plane.md` (joint) | **resolved by AM-3**: one frozen shape, owned by the render plane |
| 10 | Scene-change trigger that calls `reset_state()` has no owner | Inference Thread | **resolved by AM-31**: owned by the Inference Thread (fires automatically on input-size change, camera reconnect, or manual reset) |
| 11 | TensorRT engine-cache persistence across runs unmeasured | `M6` (`spike/` branch) | **open, owned by M6** — AM-3 fixes OS app-cache dir (`05` §7); `ort` exposes `with_engine_cache` + `with_engine_cache_path`; warm/cold load times pending M6 |
| 12 | §4 said the tensor crossing the ring is `f32` NCHW (`786,432 B` at 256²) while `04` §7/AM-3 priced the slot as RGB8 (`196,608 B`) — a 4× contradiction in the only per-frame readback; the single slot also serialized render→inference, and the mask upload was an unlisted CPU contact | map C10 | **resolved by AM-13**: RGB8 slot (the bus number), CPU-side tensor assembly, 2-slot ping-pong ring, mask upload enumerated as the fourth contact |
| 13 | MJPG 1080p60 — the only 60 Hz mode USB2 webcams offer — had its CPU decode excluded from the GPU-EP budget (AM-2 "CPU row only"), leaving the 16.67 ms gate measured against hardware most users don't own | map C11 | **resolved by AM-14**: §5 carries an MJPG decode + upload row (proposed ≤ 5.0 ms, measured at M1); the system gate is measured with the row in play on MJPG hardware |
| 14 | An EP dying mid-run had no fitting `PipelineError` variant — `ModelLoadFailed` is load-scoped, `ProviderUnavailable` registration-scoped — inviting a raw error at the seam AM-3 bans | map C15 | **resolved by AM-18**: `PipelineError::ModelRunFailed(EpName)` + keep-last-good-mask policy + session rebuild on the inference thread |
| 15 | `WebGPU` EP missing from frozen 7-variant `EpName` (`AM-28`); needed for Linux AMD/Intel without custom MIGraphX/OpenVINO and post-DirectML Windows | lead (AM-28 amendment) | **open — proposed amendment**, not yet in `greencam-core` |
| 16 | `VisionModel::infer` returns `ModelOutput::Mask { data: Vec<u8>, ... }` by value (no buffer-return channel), `FrameLayout`/`ModelOutput::Mask` lack letterbox pad UV offsets, and `TensorSpec` lacks layout (`NCHW`/`NHWC`) + normalization | lead (`greencam-core` amendment) | **open — proposed amendment** ahead of M6 implementation |
| 17 | 4-tier matting registry (3 permissive direct-download: `BiRefNet-lite`, `PP-MattingV2-STDC1`, `PP-HumanSegV2-Lite`; plus `RVM` GPL-3.0 guided manual `.onnx` import only) supersedes bundled `MODNet` (`AM-3`); requires locking immutable URLs + `sha256` (incl. `paddle2onnx` exports for Paddle models), HuggingFace CDN allowlist, and separate model size ceiling (`1,200 MiB` proposed vs M5b 32/64 MiB) | M6 | **policy resolved by AM-36 / C27**; exact URLs, `sha256` digests, and `paddle2onnx` artifacts left for M6 implementation |
| 18 | RVM full-resolution `downsample_ratio` mode (`1080p` RGB8 = `6,220,800 B`) exceeds `AM-3`/`AM-13` readback contact caps (`196,608 B` / `786,432 B`); `256²` + `ratio = 1.0` bypasses RVM's Stage 2 refiner | lead + M6 | **open, owned by M6** — decide cap at `512²` vs opt-in dGPU readback budget amendment |
| 19 | Stateless models (`BiRefNet-lite`, `PP-MattingV2-STDC1`, `PP-HumanSegV2-Lite`) flicker without motion-adaptive temporal EMA; `256²` box blur loses hair edges and leaves color halos | `04-render-plane.md` + M6 | **open — proposed addition**; evaluate EMA + Fast Guided Filter / JBU + color decontamination after M6 baseline |
| 20 | Exact `pykeio/ort-artifacts` `2.0.0-rc.15` prebuilt EP bundle matrix per OS, exact builder method names, and standalone `onnxruntime-ep-openvino` plugin packaging unverified | M6 spike | **open, owned by M6** |
