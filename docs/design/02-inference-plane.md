# 02 — Inference plane (`greencam-ai`)

**Status: Design phase — for human review, nothing implemented.** Wave 2 slice B. Contract sources:
[`00-component-map.md`](00-component-map.md) (FROZEN rows, inherited not re-opened),
[`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) (§3 Stage 2, §5, §8.1, §8.2.4, §8.2.5, §8.2.10, §9.1), [`../../AGENTS.md`](../../AGENTS.md).

---

## 1. Purpose, boundary, budget share

| Item | This plane |
| :--- | :--- |
| Owner crate | `greencam-ai` — impls of the core-declared `VisionModel`; host owns inference, plugins never run ML (§3 Stage 2, AM-1) |
| Depends on | `greencam-core` (types) + `greencam-gpu` (mask placement, AM-1); never `io`, `plugin`, `ui` (map §3) |
| Consumes | one `Rgba8Unorm` frame texture + its `FrameLayout` (§3 Stage 1 output) |
| Exposes | mask **texture** + its `FrameLayout`, plus small 1D capability arrays; never mask bytes |
| Budget share (§5) | the "AI Inference" row: 3.0–6.0 ms median, GPU-EP; decouple to 30 Hz above 8 ms |
| MSRV, OS-blind, unsafe | **1.92** for `greencam-ai` (`ort` MSRV, §8.2.5), every other crate **1.88** (§9.6 as written); no `#[cfg(target_os)]` — EP choice is data (§9.1 rule 1); `unsafe` = `ort` FFI only (map §3) |

---

## 2. `VisionModel` trait sketch

FROZEN verbatim from §3 Stage 2 / map §2. Signatures only, no bodies.

```rust
pub trait VisionModel: Send {
    fn id(&self) -> &str;
    fn input_spec(&self) -> TensorSpec;                      // e.g. 256x256 RGB
    fn infer(&mut self, gpu_frame: &wgpu::Texture) -> Result<ModelOutput>;
    fn reset_state(&mut self);                               // recurrent tensors on scene change
}

// Payload shapes this slice owns (TensorSpec, ModelOutput are slice-level per map §4):
pub struct TensorSpec { pub width: u32, pub height: u32, pub channels: u32, pub dtype: DType }
pub struct ModelOutput { pub mask: MaskHandle, pub mask_layout: FrameLayout,
                         pub capabilities: CapabilitySet, pub provider: EpName }
pub struct MaskHandle { /* gpu-owned texture id + view; placement OPEN (C1) */ }
pub struct CapabilitySet { pub landmarks: &[f32] }           // 1D only, one array per frame
pub enum EpName { TensorRt, Cuda, CoreMl, DirectMl, Cpu }
pub enum MatteEdge { Hard, Feather { radius_px: u32 } }      // §6: a parameter, not a filter
pub trait ModelAdapter: VisionModel { fn load(cfg: &ModelConfig) -> Result<Self> where Self: Sized; }
```

---

## 3. Model registry

| Model | License | Shipping | Model input | Mask output | State |
| :--- | :--- | :--- | :--- | :--- | :--- |
| MODNet | Apache-2.0 (§8.2.7) | bundled default (§3 Stage 2) | 256×256 RGB | 1-ch alpha → `R8Unorm` | stateless |
| RVM | GPL-3.0 weights (§8.2.7) | user-loaded at runtime, never bundled | 256×256 RGB (ratio in config, §8.2.10) | 3-ch fgv/mgv/bgv → `Rgba8Unorm` | recurrent tensors |

* Bundled: `models/modnet/*.onnx`, fetched as a downloaded artifact — weights, ONNX runtimes and captured
  frames are **never committed** (AGENTS.md).
* User-loaded: absolute path in config key `model.user_path`, resolved at runtime, validated (exists,
  readable `.onnx`, sha256 in diagnostics); default none → MODNet only. RVM never enters the tree, the
  package, or git (AGENTS.md: no GPL/AGPL dependency in the Apache-2.0 core).
* Adding a model = adapter struct implementing `ModelAdapter` + one registry entry (`id`, `TensorSpec`,
  EP preferences, mask packing). **No `greencam-core` change**, no new trait, no plugin-side hook.

---

## 4. Preprocess spec (GPU only)

| Step | Where | In | Out |
| :--- | :--- | :--- | :--- |
| Fit frame → model input | WGSL compute, 1 dispatch | `Rgba8Unorm` texture (sample-only) | `Rgba8Unorm` at `TensorSpec` size, letterboxed |
| Normalize → tensor | same dispatch, storage write | `Rgba8Unorm` (model size) | `wgpu::Buffer` of `f32` NCHW, pre-allocated |
| Tensor → host | mapped buffer readback ring | `wgpu::Buffer` | CPU `f32` slice owned by the inference thread |

* Letterbox: keep aspect, constant-color pad, record pad offsets so the render plane can un-pad and
  sample the mask. No crop, no stretch.
* Buffer reuse (AGENTS.md hot path): intermediate texture, storage buffer and readback ring are sized at
  model load and reused — **nothing allocates per frame**.
* Format path: `Rgba8Unorm` → `Rgba8Unorm` → `f32` NCHW. No YUV in a texture (§8.2.1): Stage 1 already
  delivered `Rgba8Unorm`, so this plane takes no YUV path. CPU-fallback preprocess runs the same math on
  the CPU slice, charged to the CPU row in §7.

---

## 5. Inference spec

`ort` with ONNX Runtime 1.31 (§8.2.5); builder-API names OPEN (§11). EPs register in preference order, CPU implicit last:

```rust
SessionBuilder::new()?
    .with_execution_providers([
        ep::TensorRT::default().build(),
        ep::CUDA::default().build(),
        ep::CoreML::default().with_subgraphs()
            .with_compute_units(ComputeUnits::CPUAndNeuralEngine).build(),   // §8.2.4
        ep::DirectML::default().build(),
    ])?
    .with_intra_threads(threads)?
    .commit_from_file(model_path)?;
```

| Rule | Spec |
| :--- | :--- |
| EP chain | TensorRT → CUDA → CoreML → DirectML → CPU, in that registration order (§3 Stage 2, §8.1) |
| Availability source | `ep::X::is_available()` reports what the **linked ONNX Runtime binary** was built with — not the Cargo feature, not a probe guess (§8.2.5) |
| Prebuilt set + no provider | Windows ships DirectML, macOS ships CoreML, CUDA+TensorRT ship together, `cuda`+`webgpu` is a compile error, MIGraphX absent → AMD needs a self-built ONNX Runtime + `ORT_LIB_PATH`; if every registration fails `ort` runs CPU silently and this plane publishes "GPU provider: none" for the UI (§8.2.5) |
| Per-operator fallback | preference order gives automatic per-op fallback to CPU (§8.1): an unsupported operator degrades, it never fails the frame. Count offloaded operators per run and publish the count; if the CPU-offloaded share pushes the row past 8 ms, decouple to 30 Hz (§5) |
| Tensor memory plan | input buffer sized once from `TensorSpec` (256×256×3 f32 = 786 KiB) and reused; outputs bound to pre-allocated buffers where IO binding allows, otherwise ort-allocated outputs are logged as a per-frame allocation and measured (§11) |
| Thread placement | dedicated inference thread owns the session; wgpu `Queue` is thread-safe, the render thread owns the `wgpu::Device` (§2 threading table via map C4); the render thread never blocks on inference |
| Frame-drop | latest-frame-wins, never queue: on overrun drop the **stale** frame, keep the last good mask in VRAM, count mask-seq lag (§9.1 `poll` rule, map §2) |
| Capability dedup + diagnostics | one run per frame per capability, the 1D landmark array broadcasts to all subscribers, 2D masks never leave VRAM (§3 Stage 2); per frame publish selected `EpName`, offloaded-op count, mask seq, provider-none flag, source decode mode (AM-2b: CPU JPEG/MJPEG decode is charged to the CPU row, never the GPU-EP row) |

---

## 6. Postprocess spec (mask texture + sampling contract)

| Field | Contract |
| :--- | :--- |
| Mask format — MODNet | `R8Unorm`, R = alpha |
| Mask format — RVM | `Rgba8Unorm`, R=fgv G=mgv B=bgv, A = composite |
| Mask size | model input size (256×256), not frame size — low-res by design |
| Write path | one compute dispatch, storage write, `TEXTURE_BINDING`, sized at load, reused |
| Render-plane sampling | sampled only (`SAMPLED` + `TEXTURE_BINDING`), filter `Linear`, address `ClampToEdge`, uv through the §4 letterbox transform |
| `COPY_DST` on mask | present for tests and diagnostics only, never on the hot path |
| Edge treatment | `MatteEdge` **parameter** on `PipelineConfig`: `Hard` or `Feather { radius_px }`, default `Feather { radius_px: 2 }`; the render plane reads the parameter — no hardcoded filter in either plane (parameter set OPEN, §11) |

---

## 7. Budget table

| Row | Preprocess | Inference | Postprocess | Row median | p95 gate | Method |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| GPU-EP (§5 row) | 0.3 ms | 2.5–5.5 ms | 0.2 ms | 3.0–6.0 ms | ≤ 8.0 ms keeps 60 Hz, above → decouple to 30 Hz | criterion bench + per-stage histogram |
| CPU fallback (§8.2.10) | ≤ 4 ms | ≤ 29 ms | ≤ 2 ms | **≤ 35 ms** | 50 ms/frame @ 256 px input → ≥ 20 FPS | same bench, CPU-EP-only profile |

* GPU-EP median band is §5 as written; the per-stage split sums to it and is **proposed by this slice** —
  the histogram measures it, the design doc owns the row (AGENTS.md: no quiet re-baseline). p95 is
  **derived** from §5's "> 8 ms → decouple to 30 Hz" threshold; §5 records no p95 for this row (§11).
* Never quote 16.67 ms for CPU. The CPU row has no §5 line (challenge C3): the 35 ms share and the 50 ms
  frame target are proposed for a §5 amendment, anchored on §8.2.10 (MODNet@256 ≈ 20 FPS, RVM@ratio 0.4 ≈
  25–29 FPS). CPU-side JPEG/MJPEG decode is charged to this row only (AM-2b), decode mode visible in
  diagnostics. Report median **and** p95 (AGENTS.md); a hot-path PR ships with before/after numbers.

---

## 8. Model load / reload policy

* Load at startup on the inference thread, before the first frame is submitted.
* Reload **only** when an immutable `PipelineConfig` snapshot changes a model-affecting key: model id,
  input size, provider chain, `MatteEdge`. No key change, no touch (v1 lesson in git history).
* Reload runs **off the render thread** (same rule as shader compile at plugin load, §3 Stage 3); during
  reload the render plane keeps compositing the last good mask — the frame never blanks.
* Warm-up: the first run after load is measured separately and excluded from steady-state numbers (§9).
* Failure path: corrupt weights, missing ONNX Runtime, all-EP registration failure, session-commit error
  → a **named host state with a remediation string** (§9.1 rule 4, §9.5), e.g. `set model.user_path to a
  readable .onnx file`; never raw `io::Error`, never a panic across the seam. Variant name OPEN (§11).

---

## 9. Risks

| Risk | Ground | Handling |
| :--- | :--- | :--- |
| EP availability is not a Cargo feature | §8.2.5 | publish "GPU provider: none"; never assume an EP from features; AMD needs a self-built ONNX Runtime (`ORT_LIB_PATH`) |
| Per-op fallback cost unmeasured | §8.1 | offloaded-op counter + histogram before tuning |
| Quantized-model accuracy drift | OPEN | measure alpha error vs a float reference; no threshold invented |
| First-frame warm-up (TensorRT engine build, CoreML compile) | OPEN, §8.2.4/§8.2.5 | measure and report; excluded from steady-state gates |
| CoreML drops control-flow-heavy recurrent graphs without subgraphs | §8.2.4 | mandatory `with_subgraphs()` + `CPUAndNeuralEngine` for RVM |
| Apple Silicon inference unmeasured | §8.3 | measured at M2; no claim made here |

---

## 10. Test plan

* Unit, mock input textures, no hardware: `infer` asserts mask geometry (`mask_layout == TensorSpec`),
  alpha range `0..=1`, mask seq +1 per frame, zero per-frame allocation growth, `EpName::Cpu` on CPU-only.
* Unit: registry rejects a bundled id with a `user_path` source and the reverse; reload fires only on a
  model-affecting key change; failure path returns a named state + remediation string.
* Hardware, `#[ignore]`, setup command in the test comment (AGENTS.md, §9.6): on-camera matting (M2) —
  `camera attached; user in the video group`; CUDA/TensorRT — `NVIDIA driver + ONNX Runtime with CUDA EP;
  export ORT_LIB_PATH`; CoreML + RVM — `macOS 14+; model.user_path=<path to RVM .onnx>`.
* Benches under `benches/` when the crate lands: `preprocess_256`, `infer_modnet_cpu`,
  `infer_modnet_gpu_ep`, `postprocess_mask_write`, `first_run_warmup`; baselines recorded against §7.

---

## 11. Open challenges (listed, not fixed)

| # | Challenge | Owner |
| :--- | :--- | :--- |
| 1 | AM-1 gives `greencam-ai` a `greencam-gpu` edge; map §3 lists "May depend on: core" only | lead (amendment in map §3) |
| 2 | `MaskHandle`/`GpuFrame` placement: a `wgpu` type in a core-declared signature (inherited C1/C4); this slice uses the frozen `VisionModel` signature as written | lead |
| 3 | GPU-EP zero-copy tensor binding: no portable wgpu↔ORT device-memory sharing, so §4 uses a small mapped readback (786 KiB, not a frame copy) — tension with AGENTS "frames move GPU→GPU" | design doc §5/§8.1 |
| 4 | CPU fallback has no §5 row (inherited C3): 35 ms share + 50 ms frame target need a written §5 line; §5 records no p95, so §7's 8 ms gate is derived | design doc §5 |
| 5 | MSRV split 1.92 (`ort`) vs 1.88 (rest): workspace build needs 1.92 from M2 (inherited C9) | design doc §9.6 |
| 6 | `ort` IO-binding API shape for pre-allocated outputs unconfirmed against 2.0.0-rc.15 | spike at code time |
| 7 | No landmark model chosen; capability registry keys unassigned | design doc §3 Stage 2 |
| 8 | Named host state for model-load failure (`ModelLoadFailed`?) absent from the §9.5 seven | design doc §9.5 + `01-io-portability.md` |
| 9 | `MatteEdge` parameter set and radius bounds unspec'd | `04-render-plane.md` (joint) |
| 10 | Scene-change trigger that calls `reset_state()` has no owner | lead |
| 11 | TensorRT engine-cache persistence across runs unmeasured | `spike/` branch |
