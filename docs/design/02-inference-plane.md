---
type: spec
summary: Demand-driven multi-capability VisionModel, low-tier EP chain, ROI scheduling, CPU-EP fallback, model registry
status: approved
date: 2026-12-17
---

# 02 — Inference plane (`greencam-ai`)

**Status: Design phase — for human review, nothing implemented.** Wave 2 slice B. Contract sources:
[`00-component-map.md`](00-component-map.md) (FROZEN rows, inherited not re-opened),
[`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) (§1, §3 Stage 2, §5, §8.1, §8.2.4, §8.2.5, §8.2.10, §9.1, §10 AM-1…AM-35), [`../../AGENTS.md`](../../AGENTS.md).

---

## 1. Purpose, boundary, budget share

| Item | This plane |
| :--- | :--- |
| Owner crate | `greencam-ai` — impls of the core-declared `VisionModel` + demand-driven capability scheduler; host owns inference, plugins never run ML (§3 Stage 2, AM-31) |
| Pay-for-what-you-use (AM-28, AM-31) | Every capability (including `matting`, `hands`, future `face`/`pose`) runs **only** when ≥1 enabled layer declares it in `requires[]`. **0 subscribers = 0 ms** (model sleeps, no downscale readback, no mask upload) |
| Depends on | **`greencam-core` only** (AM-29 removes the `ai → gpu` edge — `greencam-ai` never links `wgpu` or calls `Queue::submit`); never `io`, `plugin`, `gpu`, `ui` (map §3) |
| Consumes | RGB8 downscaled byte slices (`&[u8]`, 256² or 512²) + `FrameLayout` + monotonic capture `pts_ns` from the Render-managed 2-slot model-input ring (AM-29, AM-31) |
| Exposes | Typed `ModelOutput` (`Mask` `u8` buffer for Render's `Queue::write_texture`, or `Hands` landmarks + `GestureFlags` + `pts_ns` in `TrackingFrame`) |
| Budget share (§5) | "AI Inference" row: 3.0–6.0 ms median (GPU-EP); decouple to 15–30 Hz above 8 ms; multi-model scheduling uses independent cadences + ROI tracking for hands (AM-31) |
| MSRV, OS-blind, unsafe | Unified workspace MSRV **1.92** (`ort` **2.0.0-rc.15**, AM-32); no `#[cfg(target_os)]` — EP choice is data (§9.1 rule 1); `unsafe` = `ort` FFI only (map §3) |

---

## 2. `VisionModel` trait sketch (AM-31, supersedes AM-8)

FROZEN from §3 Stage 2 / map §2 (AM-31). Signatures only, no bodies.

```rust
pub enum CapabilityId { Matting, Hands, Face, Pose }

pub trait VisionModel: Send {
    fn id(&self) -> &str;
    fn capability(&self) -> CapabilityId;
    fn input_spec(&self) -> TensorSpec;                       // e.g. 256x256 RGB8 or hand ROI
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
pub enum EpName { TensorRt, Cuda, CoreMl, DirectMl, OpenVino, Xnnpack, Cpu } // AM-28
// FROZEN by AM-3 — owned by the render plane (greencam-gpu); NEVER triggers an ONNX model reload (AM-31).
#[repr(C)] pub struct MatteEdge { pub feather_px: u32 /* 0..=32 */, pub threshold: f32 /* 0.0..=1.0 */ }
pub trait ModelAdapter: VisionModel { fn load(cfg: &ModelConfig) -> Result<Self> where Self: Sized; }
```

---

## 3. Model registry

| Capability | Model | License | Shipping | Model input | Output | State |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `matting.modnet.v1` | MODNet | Apache-2.0 (§8.2.7) | bundled default (opt-in active only when a layer requires `matting`, AM-31) | 256×256 RGB8 | 1-ch alpha `u8` → `R8Unorm` | stateless |
| `matting.rvm.v1` | RVM | GPL-3.0 weights (§8.2.7) | user-loaded at runtime, never bundled | 256×256 RGB8 (ratio in config, §8.2.10) | 4-ch `u8` → `Rgba8Unorm` | recurrent tensors |
| `hands.mediapipe.v1` *(v2.1 / M7)* | Palm Detector + Hand Landmarks (ROI-tracked) | Apache-2.0 | optional downloaded artifact; runs **only** when an enabled interactive plugin declares `requires: ["hands"]` | 192²/256² full frame (detect) → cropped hand ROI (track) | 21 3D keypoints/hand + `GestureFlags` + `pts_ns` | ROI tracker state |

* Bundled/downloaded weights: fetched as artifacts — weights, ONNX runtimes and captured frames are **never committed** (AGENTS.md).
* User-loaded: absolute path in config key `model.user_path`, resolved at runtime, validated (exists, readable `.onnx`, sha256 in diagnostics); RVM never enters the tree, package, or git.
* Adding a model = adapter struct implementing `ModelAdapter` + one registry entry (`id`, `capability`, `TensorSpec`, EP preferences). **No `greencam-core` change**, no plugin-side hook.

---

## 4. Preprocess spec (GPU downscale → mapped ring → CPU normalize, AM-29)

| Step | Where | In | Out |
| :--- | :--- | :--- | :--- |
| Demand check | Render Thread | active `requires[]` union | if 0 capabilities active or no free model-input slot → **skip dispatch completely** (0 GPU cost, AM-29, AM-31) |
| Fit frame → model input | Render Thread, WGSL compute | `camera_base` (`Rgba8Unorm`) | letterboxed RGB8 written into a GPU-only `STORAGE \| COPY_SRC` scratch buffer |
| Staging copy | Render Thread, same encoder | GPU scratch buffer | `copy_buffer_to_buffer` into a free slot of the **2-slot `MAP_READ \| COPY_DST` model-input ring** (AM-29: `MAP_READ` never combines with `STORAGE`) |
| Slot → host | Render Thread (`Device::poll`) → Inference Thread | mapped `u8` slice (196,608 B at 256², 786,432 B at 512²) | copied/handed to pre-allocated Inference Thread buffer; Render drops `BufferView` and `unmap()`s |
| Normalize → tensor | CPU, Inference Thread, pre-allocated buffer | CPU `u8` slice | `f32` NCHW tensor (256²×3×4 = 786,432 B = 768 KiB) assembled **CPU-side, never crossing the `wgpu` bus** (AM-13) |

* Letterbox: keep aspect, constant-color pad, record pad offsets so Render un-pads when sampling the mask and maps hand/face landmarks back to full-frame UV coordinates.
* Buffer reuse (AGENTS.md hot path): scratch buffer, 2-slot staging ring, CPU `f32` tensor buffer, and output `u8` mask buffer are pre-sized at model load and reused — **nothing allocates per frame**.

---

## 5. Inference spec (Low-Tier EP Chain & Multi-Model Scheduler, AM-28, AM-31)

`ort` with ONNX Runtime 1.31 (§8.2.5); builder-API names OPEN (§11). EPs register in preference order, adding **`OpenVINO`** (Intel UHD/Iris Xe/Core Ultra low-tier laptops) and **`XNNPACK`** (fast SIMD CPU fallback) ahead of generic CPU (AM-28):

```rust
SessionBuilder::new()?
    .with_execution_providers([
        ep::TensorRT::default().build(),
        ep::CUDA::default().build(),
        ep::CoreML::default().with_subgraphs()
            .with_compute_units(ComputeUnits::CPUAndNeuralEngine).build(),   // §8.2.4
        ep::DirectML::default().build(),
        ep::OpenVINO::default().build(),                                     // AM-28: Intel iGPU/NPU
        ep::XNNPACK::default().build(),                                      // AM-28: fast CPU SIMD
    ])?
    .with_intra_threads(threads)?
    .commit_from_file(model_path)?;
```

| Rule | Spec |
| :--- | :--- |
| EP chain (AM-28) | TensorRT → CUDA → CoreML → DirectML → OpenVINO → XNNPACK → CPU, in that registration order (§3 Stage 2, §8.1) |
| Availability source | `ep::X::is_available()` reports what the **linked ONNX Runtime binary** was built with — not the Cargo feature (§8.2.5) |
| Prebuilt set + no GPU provider | Windows ships DirectML, macOS ships CoreML, CUDA+TensorRT ship together, MIGraphX absent → AMD Linux needs self-built ORT + `ORT_LIB_PATH`; if every GPU EP fails, `ort` falls back to XNNPACK/CPU silently, publishes `"GPU provider: none"`, and **the `wgpu` GPU render plane stays active** (AM-28) |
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
| Mask format — MODNet | `R8Unorm`, R = alpha (`u8`, 65,536 B at 256²) |
| Mask format — RVM | `Rgba8Unorm`, R=fgv G=mgv B=bgv A=alpha (`u8`, 262,144 B at 256²) |
| Mask size | model input size (256×256), not frame size — low-res by design |
| Write path (AM-29) | Inference Thread quantizes output mask to `u8` in a pre-allocated buffer; Render Thread uploads directly via **`Queue::write_texture`** into a `COPY_DST \| TEXTURE_BINDING` mask texture (replaces the invalid `R8Unorm` compute `STORAGE_BINDING` path and removes the extra mask compute dispatch) |
| Render-plane sampling | sampled only (`TEXTURE_BINDING`), filter `Linear`, address `ClampToEdge`, uv through the §4 letterbox transform; bound read-only to every composable layer in `Vec<Layer>` (AM-30) |
| Edge treatment | `MatteEdge { feather_px: 0..=32, threshold: 0.0..=1.0 }` (default `feather_px: 2`) is **owned by the render plane**, runs at **256×256 mask resolution** before upsampling (AM-28), and **never triggers an ONNX reload** (AM-31) |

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
  execution provider. That split is an **allocation** anchored on §8.2.10 (MODNet@256 ≈ 20 FPS, RVM@ratio 0.4 ≈
  25–29 FPS), not a measured per-stage profile; it is validated at the CPU-fallback gate recorded in
  `06-roadmap.md`. CPU-side JPEG/MJPEG decode is charged to this row on the CPU path (AM-14 —
  superseding AM-2's "only"); on GPU-EP hardware the §5 **MJPG row** carries the decode, measured at
  M1. Decode mode is visible in diagnostics (AM-2). Report median **and** p95 (AGENTS.md); a hot-path
  PR ships with before/after numbers.

---

## 8. Model load / reload policy

* Load lazily/on-demand on the Inference Thread when a capability first gains ≥1 enabled layer subscriber (and unload/sleep at 0 ms when subscriber count drops to 0, AM-31).
* Reload **only** when an immutable `PipelineConfig` snapshot changes a model-affecting key: **model id, input size, or provider chain** — **never on `MatteEdge` changes** (AM-31; `MatteEdge` is a render-plane uniform). No key change, no touch.
* `reset_state()` ownership (AM-31): owned by the Inference Thread; fires automatically on model input-size change (`M256` ↔ `M512`), camera reconnect (`DeviceLost` recovery), or explicit user reset — preventing RVM recurrent tensor shape mismatches.
* Reload runs **off the render thread**; during reload the render plane keeps compositing the last good mask — the frame never blanks.
* Warm-up: the first run after load is measured separately and excluded from steady-state numbers (§9).
* Failure path: corrupt weights, missing ONNX Runtime, all-EP registration failure, session-commit error → `PipelineError::ModelLoadFailed` (AM-3) with remediation string; never a sink state.
* Mid-run failure path (AM-18): `PipelineError::ModelRunFailed(EpName)` keeps the last good mask, relabels `"GPU provider: none"`, and rebuilds the session on the Inference Thread (coordinating cleanly if `GpuDeviceLost` fired simultaneously).

---

## 9. Risks

| Risk | Ground | Handling |
| :--- | :--- | :--- |
| EP availability is not a Cargo feature | §8.2.5 | publish "GPU provider: none"; never assume an EP from features; AMD needs a self-built ONNX Runtime (`ORT_LIB_PATH`) |
| Per-op fallback cost unmeasured | §8.1 | offloaded-op counter + histogram before tuning |
| Quantized-model accuracy drift | OPEN | measure alpha error vs a float reference; no threshold invented |
| First-frame warm-up (TensorRT engine build, CoreML compile) | OPEN, §8.2.4/§8.2.5 | measure and report; excluded from steady-state gates |
| CoreML drops control-flow-heavy recurrent graphs without subgraphs | §8.2.4 | mandatory `with_subgraphs()` + `CPUAndNeuralEngine` for RVM |
| Apple Silicon inference unmeasured | §8.3 | measured at M6; no claim made here |

---

## 10. Test plan

* Unit, mock input textures, no hardware: `infer` asserts mask geometry (`mask_layout == TensorSpec`),
  alpha range `0..=1`, mask seq +1 per frame, zero per-frame allocation growth, `EpName::Cpu` on CPU-only.
* Unit: registry rejects a bundled id with a `user_path` source and the reverse; reload fires only on a
  model-affecting key change; failure path returns a named state + remediation string.
* Hardware, `#[ignore]`, setup command in the test comment (AGENTS.md, §9.6): on-camera matting (M6) —
  `camera attached; user in the video group`; CUDA/TensorRT — `NVIDIA driver + ONNX Runtime with CUDA EP;
  export ORT_LIB_PATH`; CoreML + RVM — `macOS 14+; model.user_path=<path to RVM .onnx>`.
* Benches under `benches/` when the crate lands: `preprocess_256`, `infer_modnet_cpu`,
  `infer_modnet_gpu_ep`, `postprocess_mask_write`, `first_run_warmup`; baselines recorded against §7.

---

## 11. Open challenges — reconciled with design doc §10 (AM-1 … AM-35)

| # | Challenge | Owner | Status |
| :--- | :--- | :--- | :--- |
| 1 | AM-3 accepted a `greencam-ai → greencam-gpu` edge the map §3 row listed as "May depend on: core" only | lead (amendment in map §3) | **resolved by AM-3; SUPERSEDED by AM-29**: `greencam-ai → greencam-core` only (`greencam-ai` never links `wgpu` or `greencam-gpu`); map §3 and this doc §1 record it |
| 2 | `MaskHandle`/`GpuFrame` placement: a `wgpu` type in a core-declared signature (inherited C1/C4) | lead | **resolved by AM-8/AM-12; SUPERSEDED by AM-29 + AM-31**: `MaskHandle` and `FrameHandle` removed; `VisionModel::infer` returns typed `ModelOutput` (`u8` mask uploaded via `Queue::write_texture`), and `Output::submit` takes `OutputFrame` |
| 3 | GPU-EP zero-copy tensor binding: no portable wgpu↔ORT device-memory sharing, so §4 uses a small mapped readback, not a frame copy — tension with AGENTS "frames move GPU→GPU" | design doc §5/§8.1 | **resolved by AM-3 + AM-13 + AM-29 + AM-34**: 3-slot `MAP_WRITE` ingest staging ring + 2-slot `MAP_READ` RGB8 model-input ring (`196,608 B` at 256², `786,432 B` at 512²) + `Queue::write_texture` mask upload + 4-slot sink mailbox ring are the allowed CPU contacts; model-input readback and mask upload costs are measured lines in the **M6** gate |
| 4 | CPU fallback had no §5 row (inherited C3) | design doc §5 — the **CPU-fallback budget** rows | **resolved by AM-4 + AM-28**: §5 carries the CPU-EP fallback budget (the **2/35/2/3/2** split with `wgpu` GPU compositing active ≤ 3 ms, stated as an allocation), control share ≤ 2 ms is AM-4, and the CPU-path gate is `M-C1` in `06-roadmap.md` (AM-11); §7 of this doc states no threshold |
| 5 | MSRV split 1.92 (`ort`, `eframe`) vs 1.88 (rest) | design doc §9.6 | **resolved by §9.6 + AM-7; SUPERSEDED by AM-29 + AM-32**: unified workspace MSRV **1.92** (`ort 2.0.0-rc.15`, `egui 0.35` via `winit`+`egui-wgpu` replacing `eframe`, `wasmi` replacing `wasmtime`) |
| 6 | `ort` IO-binding API shape for pre-allocated outputs unconfirmed against 2.0.0-rc.15 | spike at M6 | **open, owned by M6** (genuinely OPEN list in map §2) |
| 7 | No landmark model chosen; capability registry keys unassigned | design doc §3 Stage 2 | **resolved by AM-3; UPDATED by AM-31 + AM-34**: v2.0 (`M6`) ships `matting.modnet.v1` and `matting.rvm.v1`; `hands.mediapipe.v1` (`CapabilityId::Hands`) ships in **v2.1 (`M7`)**, demand-driven (0 ms when disabled) |
| 8 | Named host state for model-load failure (`ModelLoadFailed`?) absent from the §9.5 seven | design doc §9.5 + `01-io-portability.md` | **resolved by AM-3**: `PipelineError::ModelLoadFailed` owned by `greencam-ai`; no new host state |
| 9 | `MatteEdge` parameter set and radius bounds unspec'd | `04-render-plane.md` (joint) | **resolved by AM-3**: one frozen shape, owned by the render plane |
| 10 | Scene-change trigger that calls `reset_state()` has no owner | Inference Thread | **resolved by AM-31**: owned by the Inference Thread (fires automatically on input-size change, camera reconnect, or manual reset) |
| 11 | TensorRT engine-cache persistence across runs unmeasured | `M6` (`spike/` branch) | **open, owned by M6** — AM-3 fixes only the location: the cache lives in the OS app-cache/data dir (`05` §7), never the repo |
| 12 | §4 said the tensor crossing the ring is `f32` NCHW (786,432 B at 256²) while `04` §7/AM-3 priced the slot as RGB8 (196,608 B) — a 4× contradiction in the only per-frame readback; the single slot also serialized render→inference, and the mask upload was an unlisted CPU contact | map C10 | **resolved by AM-13**: RGB8 slot (the bus number), CPU-side f32 assembly, 2-slot ping-pong ring, mask upload enumerated as the fourth contact |
| 13 | MJPG 1080p60 — the only 60 Hz mode USB2 webcams offer — had its CPU decode excluded from the GPU-EP budget (AM-2 "CPU row only"), leaving the 16.67 ms gate measured against hardware most users don't own | map C11 | **resolved by AM-14**: §5 carries an MJPG decode + upload row (proposed ≤ 5.0 ms, measured at M1); the system gate is measured with the row in play on MJPG hardware |
| 14 | An EP dying mid-run had no fitting `PipelineError` variant — `ModelLoadFailed` is load-scoped, `ProviderUnavailable` registration-scoped — inviting a raw error at the seam AM-3 bans | map C15 | **resolved by AM-18**: `PipelineError::ModelRunFailed(EpName)` + keep-last-good-mask policy + session rebuild on the inference thread |
