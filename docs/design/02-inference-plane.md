---
type: spec
summary: VisionModel and the execution-provider chain, the readback budget, CPU fallback, model registry
status: await-reviewing
date: 2026-12-11
---

# 02 — Inference plane (`greencam-ai`)

**Status: Design phase — for human review, nothing implemented.** Wave 2 slice B. Contract sources:
[`00-component-map.md`](00-component-map.md) (FROZEN rows, inherited not re-opened),
[`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) (§3 Stage 2, §5, §8.1, §8.2.4, §8.2.5, §8.2.10, §9.1), [`../../AGENTS.md`](../../AGENTS.md).

---

## 1. Purpose, boundary, budget share

| Item | This plane |
| :--- | :--- |
| Owner crate | `greencam-ai` — impls of the core-declared `VisionModel`; host owns inference, plugins never run ML (§3 Stage 2 — that rule is §3's; AM-8 keeps the signature blind) |
| Depends on | `greencam-core` (types) + `greencam-gpu` (the accepted `ai → gpu` edge, mask placement, AM-3, AM-8); never `io`, `plugin`, `ui` (map §3) |
| Consumes | one `Rgba8Unorm` frame texture + its `FrameLayout` (§3 Stage 1 output) |
| Exposes | mask **texture** + its `FrameLayout`, plus small 1D capability arrays; never mask bytes |
| Budget share (§5) | the "AI Inference" row: 3.0–6.0 ms median, GPU-EP; decouple to 30 Hz above 8 ms |
| MSRV, OS-blind, unsafe | **1.92** for `greencam-ai` (`ort` **2.0.0-rc.15** MSRV 1.92 — version-specific, §8.2.5) and `greencam-ui` (`eframe` 0.35), **1.88** for `core`/`io`/`gpu`/`plugin` (§9.6: a crate inherits the MSRV of what it links); no `#[cfg(target_os)]` — EP choice is data (§9.1 rule 1); `unsafe` = `ort` FFI only (map §3) |

---

## 2. `VisionModel` trait sketch

FROZEN verbatim from §3 Stage 2 / map §2. Signatures only, no bodies.

```rust
pub trait VisionModel: Send {
    fn id(&self) -> &str;
    fn input_spec(&self) -> TensorSpec;                      // e.g. 256x256 RGB
    /// AM-8: a core signature names only core data plus opaque handles — no wgpu, OS or ort type.
    /// `input.slot` is the model-input readback ring slot, resolved by greencam-gpu; the mask is
    /// written into the handle the render plane allocated.
    fn infer(&self, input: &ModelInput, mask: &mut MaskHandle) -> Result<(), PipelineError>;
    fn reset_state(&mut self);                               // recurrent tensors on scene change
}

// Records consumed here that are defined elsewhere: ModelInput/MaskHandle are greencam-core
// records whose values greencam-gpu allocates (AM-8); MatteEdge belongs to the render plane
// (AM-4). TensorSpec and ModelOutput are slice-level (map §4):
pub struct TensorSpec { pub width: u32, pub height: u32, pub channels: u32, pub dtype: DType }
pub struct ModelOutput { pub mask: MaskHandle, pub mask_layout: FrameLayout,
                         pub capabilities: CapabilitySet, pub provider: EpName }
/// AM-8: slot = the model-input readback ring slot (the one model-input readback, AM-3), resolved
/// by the greencam-gpu texture manager.
pub struct ModelInput { pub slot: u32, pub layout: FrameLayout }
/// AM-8: a plain core record; the `handle` value is allocated and resolved by the greencam-gpu
/// texture manager (AM-3), same precedent as AM-4's `DrawCommand`.
pub struct MaskHandle { pub handle: u32, pub layout: FrameLayout }
pub struct CapabilitySet { pub landmarks: &[f32] }           // 1D only, one array per frame
pub enum EpName { TensorRt, Cuda, CoreMl, DirectMl, Cpu }
// FROZEN by AM-3 — the one shape, owned by the render plane (greencam-gpu); inference only publishes it.
#[repr(C)] pub struct MatteEdge { pub feather_px: u32 /* 0..=32 */, pub threshold: f32 /* 0.0..=1.0 */ }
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
| Slot write | same dispatch, storage write | `Rgba8Unorm` (model size) | RGB8 bytes (`w·h·3`) written into the **model-input ring (2 slots ping-pong, `04` §7, AM-13)** |
| Slot → host | mapped slot read (inference thread maps the slot it owns) | model-input ring slot | CPU `u8` slice (196,608 B at 256², 786,432 B at 512²) owned by the inference thread |
| Normalize → tensor | CPU, inference thread, pre-allocated buffer | CPU `u8` slice | `f32` NCHW tensor (256²×3×4 = 786,432 B) assembled **CPU-side, never crossing the bus** (AM-13) |

* Letterbox: keep aspect, constant-color pad, record pad offsets so the render plane can un-pad and
  sample the mask. No crop, no stretch.
* Buffer reuse (AGENTS.md hot path): intermediate texture, the 2-slot model-input ring, the CPU-side
  f32 tensor buffer and the mask upload buffer are sized at model load and reused — **nothing
  allocates per frame**.
* Format path: `Rgba8Unorm` → **RGB8 slot** (the only bytes that cross the bus) → CPU-side `f32`
  NCHW, per AM-13 (the f32-vs-slot contradiction this doc's §4 once carried is closed there). No YUV
  in a texture (§8.2.1): Stage 1 already delivered `Rgba8Unorm`, so this plane takes no YUV path. The
  CPU-side normalize is charged to the §7 preprocess share. CPU-fallback preprocess runs the same math
  on the CPU slice, charged to the CPU row in §7.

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
| Tensor memory plan | The f32 tensor buffer (256×256×3×4 = 786,432 B at 256²) is sized once from `TensorSpec` and assembled **CPU-side from the RGB8 slot** — f32 never crosses the bus (AM-13). Per-frame CPU contact for this plane is two of the four contacts §3 Stage 2 lists: the **model-input slot read** (**196,608 B at 256²** = 256²×3, **786,432 B at 512²**, from the **2-slot ping-pong ring** — while inference maps one slot, render writes the other, which is what makes "the render thread never blocks on inference" implementable) and the **mask upload** (`ort` CPU output → mask texture: 65,536 B MODNet `R8Unorm` at 256² → 1,048,576 B RVM `Rgba8Unorm` at 512²); alongside ingest staging and the 3-slot sink ring, whole-frame 1080p copies stay banned (AGENTS.md, design doc §3 Stage 2); outputs bound to pre-allocated buffers where IO binding allows, otherwise ort-allocated outputs are logged as a per-frame allocation and measured (§11) |
| Thread placement | dedicated inference thread owns the session; wgpu `Queue` is thread-safe (internally mutexed — design §2, AM-24), the render thread owns the `wgpu::Device` (§2 threading table via map C4); the inference thread maps its slot and issues the mask upload as its own `Queue::submit`; the render thread never blocks on inference |
| Frame-drop | latest-frame-wins, never queue: on overrun drop the **stale** frame, keep the last good mask in VRAM, count mask-seq lag (§9.1 `poll` rule, map §2) |
| Mid-run EP failure | `infer` returns `PipelineError::ModelRunFailed(EpName)` (AM-18) — an EP that dies mid-run (TDR, CUDA OOM, CoreML blow-up), which `ModelLoadFailed`/`ProviderUnavailable` cannot name: keep the last good mask (row above), relabel "GPU provider: none", rebuild the session on the inference thread; pipeline-side, never a sink state (AM-3) |
| Capability dedup + diagnostics | one run per frame per capability, the 1D landmark array broadcasts to all subscribers, 2D masks never leave VRAM (§3 Stage 2); per frame publish selected `EpName`, offloaded-op count, mask seq, provider-none flag, source decode mode (AM-2 visibility stands; charging per AM-14: MJPG 1080p60 decode belongs to the §5 MJPG row on the GPU-EP path, to the CPU row on the fallback) |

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
| Edge treatment | `MatteEdge` **parameter** on `PipelineConfig`, FROZEN by AM-3 as `MatteEdge { feather_px: 0..=32, threshold: 0.0..=1.0 }` with the default `feather_px: 2`; **owned by the render plane** — the render plane reads the parameter, no hardcoded filter in either plane (the parameter set question in §11 is resolved by AM-3) |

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

* Load at startup on the inference thread, before the first frame is submitted.
* Reload **only** when an immutable `PipelineConfig` snapshot changes a model-affecting key: model id,
  input size, provider chain, `MatteEdge`. No key change, no touch (v1 lesson in git history).
* Reload runs **off the render thread** (same rule as shader compile at plugin load, §3 Stage 3); during
  reload the render plane keeps compositing the last good mask — the frame never blanks.
* Warm-up: the first run after load is measured separately and excluded from steady-state numbers (§9).
* Failure path: corrupt weights, missing ONNX Runtime, all-EP registration failure, session-commit error
  → the pipeline-side failure **`PipelineError::ModelLoadFailed`** (AM-3), raised with a remediation string
  (§9.1 rule 4, §9.5), e.g. `set model.user_path to a readable .onnx file`; never raw `io::Error`, never a
  panic across the seam. **`greencam-ai` owns this error and no new host state is added** — `SinkState`
  stays the seven §9.5 names, and pipeline failures never use a sink state. The UI reports it on the I/O bar.
* Mid-run failure path (AM-18): an EP that dies during a run (TDR, CUDA OOM, CoreML blow-up) returns from
  `VisionModel::infer` as **`PipelineError::ModelRunFailed(EpName)`**: the render plane keeps compositing
  the last good mask, the plane relabels "GPU provider: none", and the session is rebuilt on the inference
  thread — same off-render-thread rule as reload above, no sink state, no new vocabulary beyond the one
  AM-18 variant.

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

## 11. Open challenges — reconciled with design doc §10 (AM-1 … AM-24)

| # | Challenge | Owner | Status |
| :--- | :--- | :--- | :--- |
| 1 | AM-3 accepted a `greencam-ai → greencam-gpu` edge the map §3 row listed as "May depend on: core" only | lead (amendment in map §3) | **resolved by AM-3**: `greencam-ai → greencam-gpu` is an accepted edge; map §3 records it |
| 2 | `MaskHandle`/`GpuFrame` placement: a `wgpu` type in a core-declared signature (inherited C1/C4) | lead | **resolved by AM-8/AM-12**: `MaskHandle` and `FrameHandle` are core records whose values the gpu texture manager allocates; `GpuFrame` lives in `greencam-gpu` and never appears in a core signature |
| 3 | GPU-EP zero-copy tensor binding: no portable wgpu↔ORT device-memory sharing, so §4 uses a small mapped readback, not a frame copy — tension with AGENTS "frames move GPU→GPU" | design doc §5/§8.1 | **resolved by AM-3 + AM-13**: ingest staging + the 3-slot ring + **the RGB8 model-input ring (2 slots)** + **the mask upload** is the allowed CPU contact; slot bytes (196,608 B at 256², 786,432 B at 512²) and upload cost are measured lines in the M2 gate |
| 4 | CPU fallback had no §5 row (inherited C3) | design doc §5 — the **CPU-fallback budget** rows | **resolved**: §5 now carries the CPU-fallback budget (the 2/35/2/5/2 split, stated as an allocation), the CPU control share ≤ 2 ms is AM-4, and the CPU-path frame gate is a gate row in `06-roadmap.md` (AM-11); §7 of this doc states no threshold |
| 5 | MSRV split 1.92 (`ort`, `eframe`) vs 1.88 (rest) | design doc §9.6 | **resolved by §9.6 + AM-7** (the pin): MSRV per crate — `core`/`io`/`gpu`/`plugin` 1.88, `greencam-ui` 1.92 (`eframe` 0.35), `greencam-ai` 1.92 (`ort`, §8.2.5), app 1.92 |
| 6 | `ort` IO-binding API shape for pre-allocated outputs unconfirmed against 2.0.0-rc.15 | spike at code time | **open** (genuinely OPEN list in map §2) |
| 7 | No landmark model chosen; capability registry keys unassigned | design doc §3 Stage 2 | **resolved by AM-3**: keys `matting.modnet.v1` and `matting.rvm.v1`; `landmark.*` reserved and out of scope for v2.0 |
| 8 | Named host state for model-load failure (`ModelLoadFailed`?) absent from the §9.5 seven | design doc §9.5 + `01-io-portability.md` | **resolved by AM-3**: `PipelineError::ModelLoadFailed` owned by `greencam-ai`; no new host state |
| 9 | `MatteEdge` parameter set and radius bounds unspec'd | `04-render-plane.md` (joint) | **resolved by AM-3**: one frozen shape, owned by the render plane |
| 10 | Scene-change trigger that calls `reset_state()` has no owner | lead | **open, owned by lead** |
| 11 | TensorRT engine-cache persistence across runs unmeasured | `spike/` branch | **open** — AM-3 fixes only the location: the cache lives in the OS app-config dir, never the repo |
| 12 | §4 said the tensor crossing the ring is `f32` NCHW (786,432 B at 256²) while `04` §7/AM-3 priced the slot as RGB8 (196,608 B) — a 4× contradiction in the only per-frame readback; the single slot also serialized render→inference, and the mask upload was an unlisted CPU contact | map C10 | **resolved by AM-13**: RGB8 slot (the bus number), CPU-side f32 assembly, 2-slot ping-pong ring, mask upload enumerated as the fourth contact |
| 13 | MJPG 1080p60 — the only 60 Hz mode USB2 webcams offer — had its CPU decode excluded from the GPU-EP budget (AM-2 "CPU row only"), leaving the 16.67 ms gate measured against hardware most users don't own | map C11 | **resolved by AM-14**: §5 carries an MJPG decode + upload row (proposed ≤ 5.0 ms, measured at M1); the system gate is measured with the row in play on MJPG hardware |
| 14 | An EP dying mid-run had no fitting `PipelineError` variant — `ModelLoadFailed` is load-scoped, `ProviderUnavailable` registration-scoped — inviting a raw error at the seam AM-3 bans | map C15 | **resolved by AM-18**: `PipelineError::ModelRunFailed(EpName)` + keep-last-good-mask policy + session rebuild on the inference thread |
