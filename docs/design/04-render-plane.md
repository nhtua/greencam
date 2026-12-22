---
type: spec
summary: Single-submitter device ownership, composable Vec<Layer> stack, low-tier GPU optimizations, readback rings, device-lost recovery
status: approved
date: 2026-12-22
---

# 04 — Render plane (`greencam-gpu`)

**Status: design phase — specs and tables, nothing implemented.** Owner: Wave 2, slice D. Siblings:
[`00-component-map.md`](00-component-map.md) ("map", FROZEN contract list), [`03-control-plane.md`](03-control-plane.md)
("CP", two-tier `.gcplug` uniform/skip ABI).

Citations: `§n` → [`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md); `AGENTS.md: …` → [`../../AGENTS.md`](../../AGENTS.md).
**FROZEN** rows (map §2, AM-1 … AM-36) are followed exactly, not re-opened; **OPEN** rows are proposals; unanchored claims are marked `OPEN`.

## 1. Purpose, boundary types, budget share (AM-28, AM-29, AM-30)

Single GPU Submitter owning `wgpu::Device` and `wgpu::Queue`, executing the **composable free-order `Vec<Layer>` stack** over two ping-pong textures with low-tier GPU bandwidth optimizations (mask-res feather blur, overlay batching, quarter/half-res intermediates, zero-pass passthrough, idle pass-skipping), and managing assets, staging rings, and device-lost recovery. Owner crate `greencam-gpu`; edges `gpu → core` (optional `io → gpu` behind `hal-interop` only for M9/M10 DXGI/IOSurface); links `wgpu`, no platform framework, no `#[cfg(target_os)]` (AGENTS.md, map §3).

| Edge | Type | Direction / owner | Source |
| :--- | :--- | :--- | :--- |
| defines | `GpuFrame`, `LayerCompositor`, `MatteEdge`, `GpuLimits` | internal to `greencam-gpu` (no cross-crate opaque `u32` handle tables on the standard path, AM-29) | AM-28, AM-29, AM-30 |
| consumes | `CapturedMeta` + Render-owned 3-slot `MAP_WRITE \| COPY_SRC` ingest ring | capture → render | AM-29, AM-33 |
| consumes | `ModelOutput::Mask` (`u8` buffer uploaded via `Queue::write_texture`) | inference → render | AM-29, AM-31 |
| consumes | `PipelineConfig.layers: Vec<LayerInstance>` + validated Tier-1/Tier-2 uniform bytes + `UpdateResult.active` | ui/control → render | AM-27, AM-30, AM-32, AM-35 |
| produces | 4-slot `MAP_READ \| COPY_DST` output mailbox (`OutputFrame<'_>`) + `TextureId::User` preview texture for `egui-wgpu` | render → output / ui | AM-29, AM-33 |
| exposes (optional) | HAL interop module (`as_hal`, `create_texture_from_hal`) behind feature `hal-interop` | gpu → io (M9/M10 only) | §9.1 rule 3, AM-10, AM-29 |

Budget share (§5 rows, FROZEN per map §2): unpack ~0.1 ms (estimate, measured at M1), compositing 1.5–2.5 ms (stays on GPU even under CPU-EP inference fallback, AM-28), pack + async readback 1.0 ms. System gate numbers live in `06-roadmap.md` (AM-11).

## 2. Single-Submitter Device Ownership & TDR-Safe Recovery (AM-29)

| Item | Spec | Source |
| :--- | :--- | :--- |
| Creation | `Instance` → `request_adapter` → `request_device` on the Render Thread, once, at startup; the Render Thread owns `Device`, `Queue`, and `Surface` (via `winit` + `egui-winit` + `egui-wgpu`, never `eframe`) | AM-29 |
| Single GPU Submitter | **Only the Render Thread calls `wgpu::Device`/`Queue` methods:** 1 `CommandEncoder`, 1 `Queue::submit`, and 1 `Device::poll(Maintain::Poll)` per frame (unpack + optional downscale + `Queue::write_texture` mask upload + active `Vec<Layer>` passes + pack + readback copy + preview pass). Eliminates 4-thread `Queue` lock contention and queue-ordering races | AM-29 |
| `unsafe` | only in optional HAL interop (`hal-interop`), every block carrying `// SAFETY:` | §9.1 rule 3, AM-10 |

Device-lost (`Device::set_device_lost_callback` registered at startup, §7 + §8.2.6): the closure only sets an atomic flag and posts an event; the **Render Thread** rebuilds:
1. Mark lost, stop submitting, drop in-flight frames (latest-frame-wins, never queue).
2. **Quarantine all active third-party plugin shaders (AM-29):** transition them to `Disabled`/`Trapped` so a hostile shader never causes an infinite GPU TDR reboot loop (user must explicitly re-enable).
3. Drop targets, pipeline cache, shader modules, staging/readback rings, and `egui_wgpu::Renderer`.
4. Re-request adapter + device + reconfigure `wgpu::Surface` and rebuild `egui_wgpu::Renderer`, targets, built-in pipelines, and rings.
5. Trigger background asset worker to **re-decode compressed `.png`/`.gif` files from disk** and re-upload (eliminates the permanent 256 MiB CPU shadow store, AM-29).
6. Report `HostError::GpuDeviceLost` + counter for UI (`SinkState::GpuDeviceLost`); coordinate cleanly if `ModelRunFailed` fired from the same TDR.
7. Resume next frame with built-in layers active — rebuild drops are by design (§8.2.6), zero panics.

## 3. Ping-pong targets, aspect ratio & color-space contract (AM-22, AM-33)

`TexA`/`TexB`: `Rgba8Unorm`, usage `RENDER_ATTACHMENT | TEXTURE_BINDING | COPY_SRC`, allocated as a pair at startup and preset change — never in the frame loop. Optional quarter/half-res scratch pairs (`scale = 0.25 | 0.5`) are pre-allocated at startup for low-tier blur/glow passes (AM-28).

| Preset | RGBA target pair (2×) | NV12 ring slot | Allocation point |
| :--- | :--- | :--- | :--- |
| `P360` | 640×360 | 345,600 B | startup |
| `P720` | 1280×720 | 1,382,400 B | startup |
| `P1080` | 1920×1080 | 3,110,400 B | startup |
| `M256` / `M512` (model input, RGB8) | 256×256 / 512×512 | 196,608 B / 786,432 B | model load |

Preset scope (AM-22): v2.0 ships `P360 P720 P1080` (`P1440`/`P2160` are post-1.0).

* **Aspect-ratio policy (AM-33):** When capture aspect differs from the output preset (e.g., 16:10 MacBook 1920×1200 or 4:3 webcam feeding 16:9 `P1080`), `camera_base` applies an explicit configurable `Fit` (letterbox) or `Fill` (center-crop) transform — never silent stretching.
* **Color space & alpha (AM-33):** Blending, `MatteEdge` feathering, and blur operate in **linear space** (sRGB decode on sample / encode on output, or `Rgba8UnormSrgb` targets) with **premultiplied alpha** on PNG/GIF overlays so feathered edges and semi-transparent stickers never exhibit dark fringing.
* Resize: preset changes arrive as immutable `PipelineConfig` snapshots; apply = drop old pair + rings, allocate new off the hot path.

## 4. Composable free-order layer stack (`Vec<Layer>`, AM-28, AM-30)

Replaces the chain-only DAG and deletes `PlanRejected` (AM-30). Every layer — built-in or `.gcplug` — is independently **enabled/disabled** and **freely reorderable** in `PipelineConfig.layers: Vec<LayerInstance>` (AM-35). Invalid graph topologies are unrepresentable.

* **Zero-pass fast path (AM-28):** When 0 layers are enabled (raw camera passthrough), `camera_base` feeds preview and virtual-camera `pack` directly with **0 composite passes**.
* **Read-only shared bindings:** `camera_base` (unpacked frame) and, whenever any enabled layer requires `matting`, the latest `mask` texture are bound read-only to every pass.

| Layer kind | Reads | Writes | Low-tier optimization / composability rule |
| :--- | :--- | :--- | :--- |
| `Background` (blur / image / color) | `camera_base` or asset | active target (or 1/4-res scratch) | background blur runs at **`scale = 0.25`** (16× less bandwidth than 1080p, AM-28) |
| `Filter` (built-in or Tier-1 `.gcplug`) | current ping-pong source + read-only `camera_base` & `mask` | ping-pong target | supports `scope: All \| BackgroundOnly \| ForegroundOnly` (AM-30) and optional `scale: 0.25 \| 0.5 \| 1.0` (AM-28); built-in pixel-local color ops (exposure/contrast/saturation/LUT) fuse into one pass |
| `PersonCutout` (movable) | current ping-pong source + `camera_base` + feathered `mask` | ping-pong target | regular movable layer in `Vec<Layer>` — drag overlays or interactive effects **behind or in front of the user** (AM-30); skipped completely (0 ms AI + GPU) when disabled |
| `Overlay` (PNG / animated GIF) | asset `TextureHandle` slice | **same active target** (in-place blend) | consecutive `SrcOver`/`Additive` overlays **batch into one render pass** — zero ping-pong swaps per sticker (AM-28) |
| `Interactive` (Tier-2 `.gcplug`, e.g. Energy Orb) | current target + read-only `camera_base` & `mask` + validated uniforms | active target (or ping-pong) | if `UpdateResult.active == 0`, **Render skips the pass completely (0 GPU bandwidth)** (AM-32) |

Per-layer GPU timestamp queries (when supported by adapter `Features::TIMESTAMP_QUERY`) record per-layer pass duration into the diagnostics ring so the UI Layer Stack displays each plugin's live cost badge (AM-33).

## 5. Texture manager (AM-29)

PNG and GIF decode runs on the background asset worker (`image` + `gif` crates, both MIT OR Apache-2.0); plugins never decode (§3 Stage 4).

| Asset | VRAM storage | Selection |
| :--- | :--- | :--- |
| static PNG, sticker set (≤ 64) | `Rgba8Unorm` texture or 2D array texture, uploaded once (premultiplied alpha, AM-33) | index (+ slice), fixed |
| animated GIF | 2D array texture (one slice per frame) + pre-sized per-frame delay table | host picks slice each tick from monotonic elapsed time (clamped ≥ 16 ms, latest-wins) |

* **No permanent 256 MiB CPU shadow store (AM-29):** Decoded pixel buffers are freed immediately after GPU upload; on rare `GpuDeviceLost`, the background asset worker re-decodes from compressed files on disk.
* Budgets (proposals, `OPEN` until M2): `max_texture_bytes_per_plugin` 32 MiB VRAM, `max_texture_bytes_process` 256 MiB, `max_array_layers` 64; over budget at load → `PipelineError::AssetBudgetExceeded` (AM-6).

## 6. Shader pipeline

Shaders are parsed and validated with `naga` and compiled by `create_shader_module` at plugin load, never on the hot render loop (§3 Stage 3). **The loop lint below ships in v2.0 on every plugin (AM-21)**; combined with automatic third-party shader quarantine on `GpuDeviceLost` (AM-29), it bounds both static loops and runtime TDRs.

| Lint id (v2.0 load gate, AM-21) | Rejects | Rule |
| :--- | :--- | :--- |
| `LOOP_UNBOUNDED` | `loop` with no `break` guarded by a scalar counter compared to a module constant | counter update must be literal `+= 1`; declared trip bound ≤ 1024 |
| `WHILE_NOT_ALLOWED` | any `while` | bounded `loop` shape only |
| `UNIFORM_BOUND` | loop bounds, trip bounds, or array lengths supplied by a uniform | all loop bounds are shader constants |
| `ARRAY_OVER_LIMIT` | `array<_, N>` above `GpuLimits.max_array_len` | module-constant `N` |

* Pipeline cache key: `(layer-set hash, MatteEdge band, src format, dst format, blend op, scale, scope, preset)`; built at config commit, plugin load, and preset change; frame-time lookups are read-only (§9).
* `GpuLimits` (proposals, `OPEN` until M2 except `max_uniform_bytes`, AM-23/AM-27): `max_layers` 32, `max_plugin_shaders` 8, `max_pipelines` 192, `max_array_layers` 64, `max_uniform_bytes` **65,536 B per plugin per frame (FROZEN, AM-27)**.

## 7. Staging, YUV pack & readback rings (AM-29, AM-33)

| Ring / Path | Valid `wgpu` Buffer Usages & Mechanics | Source |
| :--- | :--- | :--- |
| Ingest staging ring | **3-slot `MAP_WRITE \| COPY_SRC`** ring owned by Render. Render maps a free slot, hands writable slice to Capture (raw YUV or `tjDecompressToYUV2` planar YUV), then unmaps and copies/unpacks inside its single `Queue::submit` (eliminates `StagingBelt` double-copy and cross-thread `Queue` contention) | AM-29 |
| Model-input ring (demand-driven) | Only dispatched when ≥1 AI capability is active **and** a slot is free (otherwise Render **skips** downscale, AM-29/AM-31). Compute downscales to a GPU-only `STORAGE \| COPY_SRC` scratch buffer → `copy_buffer_to_buffer` into a free slot of the **2-slot `MAP_READ \| COPY_DST`** ring (RGB8: 196,608 B at 256², 786,432 B at 512²). Render drives `Device::poll`, scopes `BufferView`, copies to Inference buffer, drops view, and `unmap()`s | AM-13, AM-29 |
| Mask upload | Render uploads `u8` mask from Inference via **`Queue::write_texture`** into a `COPY_DST \| TEXTURE_BINDING` mask texture (`R8Unorm` 65,536 B at 256² / 262,144 B at 512² / 1,048,576 B at 1024² for 1-ch alpha models: BiRefNet-lite, PP-MattingV2-STDC1, PP-HumanSegV2-Lite; `Rgba8Unorm` 262,144 B at 256² / 1,048,576 B at 512² for RVM `fgr`+`pha`). No invalid `R8Unorm` compute storage write | AM-29, AM-36 |
| Pack compute + Sink mailbox ring | `pack_nv12` / `pack_yuyv` compute (carrying AM-17/AM-33 `16–235` / `16–240` + BT.709/601 uniforms) writes to a single GPU-only `STORAGE \| COPY_SRC` scratch buffer (respecting driver-negotiated `bytesperline` / OS pitch, and 256-byte row alignment on any texture copy), then `copy_buffer_to_buffer` into a free slot of a **4-slot `MAP_READ \| COPY_DST` mailbox ring** separating *published-in-mailbox* from *acquired-by-sink*. Render drives `map_async` + `Device::poll(Maintain::Poll)`, may reclaim any unacquired mailbox slot, and never deadlocks on a stalled consumer | AM-26, AM-29, AM-33 |

## 8. `MatteEdge` — mask-resolution feather blur (AM-3, AM-28)

Consumes the latest `mask` texture (`256×256`) and produces a feathered matte **at mask resolution (256×256)** before bilinear upsampling in `PersonCutout` (~32× fewer pixels than 1080p blur — critical for low-tier iGPUs, AM-28):

```wgsl
// Pass 1 & 2 at 256x256 mask resolution (r == 0 => skipped completely):
a1    = separable_box_blur_256(mask, r = scaled_feather_px)
// Sampled bilinearly at output resolution inside PersonCutout (linear color space):
alpha = saturate((a1 - threshold) / max(1.0 - threshold, 1e-3))
out   = mix(current_bg, camera_linear, alpha)
```

* `threshold` `0.0..=1.0`, `feather_px` `0..=32` (quantized into bands `{0, 1-4, 5-12, 13-32}` so dragging sliders rewrites one uniform and creates zero pipelines — and **never** reloads the ONNX model, AM-31).
* Cost inside the 1.5–2.5 ms composite share (unmeasured, `OPEN` until M2): running at 256×256 keeps even the widest feather band under ~0.05–0.10 ms on integrated GPUs.

## 9. Zero-allocation rulebook for the video render loop (AM-29, AM-33)

| Banned in the render loop | Replacement |
| :--- | :--- |
| `Vec::new`, `vec![]`, `Vec::push`, `Vec::with_capacity` on frame buffers | pre-sized arrays and rings sized once from `GpuLimits` |
| `create_texture`, `create_buffer`, `create_bind_group`, `create_bind_group_layout`, `create_sampler`, `create_render_pipeline`, `create_compute_pipeline` | allocate at startup, preset change, config commit, or plugin load |
| `format!`, `String`, `to_string`; `clone()` / `to_vec()` of full frame data | static labels and numeric counters; GPU→GPU compositing only |
| pipeline-cache insert mid-frame; cross-thread `Queue::submit` | read-only lookup (miss skips pass + `PipelineCacheMiss`++); single Render Thread submitter |

*(Note: `wgpu` requires `BufferView` to be created via `get_mapped_range()` and dropped before `unmap()` on each map cycle — scoped `BufferView` guards are normal zero-copy borrows, not allocations, AM-29. Zero-allocation enforcement via `countme` applies strictly to the video render hot path on mock frames, never to `egui`'s immediate-mode UI tessellation, AM-33.)*

## 10. Budget

| This plane's stage | Median gate | Source |
| :--- | :--- | :--- |
| YUV→RGBA unpack (compute) | ~0.1 ms (estimate, measured at M1) | §3 Stage 1, §8.2.1 |
| Multi-layer compositing (5–10 layers, low-tier optimizations active; 0 ms on passthrough) | 1.5–2.5 ms (≤ 3 ms on CPU-EP fallback machines) | §5, AM-28 |
| RGBA→NV12/YUYV pack + async readback | 1.0 ms | §5 |
| System gate: total active frame time | per capture class; numbers live in `docs/design/06-roadmap.md` | §5 total, AM-11, AM-25 |

## 11. Test plan

| Test | Kind | Gate |
| :--- | :--- | :--- |
| Composable `Vec<Layer>` over mock frames: zero-pass passthrough, `PersonCutout` above/below overlays, `BackgroundOnly`/`ForegroundOnly` filters, batched overlays, `active == 0` skip, mask-res `MatteEdge` bands | `cargo test`, headless | per-stage median + p95, labelled non-gate (`06-roadmap.md` §4) |
| Texture manager: slot lifecycle, LRU eviction, reload invalidation, GIF slice selection + delay clamp, disk re-decode on device-lost | unit (headless device) | exact semantics per §5 |
| Shader load gate: `unbounded_loop.wgsl`, `while.wgsl`, `uniform_bound.wgsl`, `bounded_ok.wgsl` | unit at load | `naga` parse + validate + loop lint (AM-21) |
| Device-lost recovery + third-party shader quarantine | `#[ignore]`, hardware (`amdgpu_gpu_recover` on test GPU) | rebuild device + surface + `egui_wgpu::Renderer`, quarantine third-party shaders, resume built-ins, zero panics (AM-29) |
| Pack + 4-slot readback mailbox | `#[ignore]`, hardware (`v4l2loopback`) | YUYV frames visible in OBS + Chrome, stalled consumer never deadlocks render, packing median ≤ 1.0 ms |
| criterion: `unpack_1080p`, `composite_5layers_1080p`, `composite_10layers_1080p`, `matte_edge_256`, `pack_yuyv_1080p`, `readback_ring_1080p`, `render_loop_alloc` | `cargo bench` | median + p95 vs recorded baseline (AGENTS.md) |

## 12. Open challenges — reconciled with design doc §10 (AM-1 … AM-36)

| ID | Challenge | Owner |
| :--- | :--- | :--- |
| CH-1 | `DrawCommand` / `Vec<Layer>` placement | **resolved by AM-20 + AM-30 + AM-32**: free-order `Vec<Layer>` + uniforms/pass-skip ABI; `DrawCommand`/`CommandBatch` retired from v2.0 |
| CH-2 | Cross-crate `io → gpu` / `ai → gpu` edges & 4-thread `Queue` contention | **resolved by AM-29**: Single GPU Submitter; `ai → core` only; `io → gpu` optional behind `hal-interop` |
| CH-3 | Ingest staging ring ownership | **resolved by AM-29**: 3-slot `MAP_WRITE \| COPY_SRC` ring owned by Render |
| CH-4 | `unsafe` scope | **resolved by AM-10**: confined to `greencam-io` platform modules + optional `greencam-gpu` HAL interop |
| CH-5 | Chain-only DAG vs free multi-layer composition | **resolved by AM-30**: free-order `Vec<Layer>` with movable `PersonCutout` and mask scoping; `PlanRejected` deleted |
| CH-6 | Texture budgets & low-tier `MatteEdge` 256² cost | **open, owned by M2**: load-time ceilings + 256² feather cost verified at M2 gate |
| CH-7 | DMA-BUF export stays a spike behind `dmabuf` | **open, owned by M11** |
| CH-8 | Test-side `GpuDeviceLost` trigger (`Device::lose()` absent) | **open, owned by pre-M2 spike** (AM-5, AM-34) |
| CH-9 | Per-sink format/stride & driver-negotiated `bytesperline` | **resolved by AM-6 + AM-33**: owned by `01`, measured at M3 (Linux) / M9–M10 |
| CH-10 | Pipeline-cache churn under preset/layer changes | **open**, measured at M2 (AM-5, AM-34) |
| CH-11 | `STORAGE \| MAP_READ` invalid usage, `R8Unorm` storage texture, 3-slot sink deadlock | **resolved by AM-29**: GPU scratch → `MAP_READ \| COPY_DST` staging, `Queue::write_texture` mask upload, 4-slot sink mailbox |
| CH-12 | Low-tier iGPU ping-pong bandwidth saturation | **resolved by AM-28**: 256² mask feather blur, overlay batching, `scale = 0.25 \| 0.5`, zero-pass passthrough, built-in op fusion |
| CH-13 | Stateless-model flicker (EMA) and hair/halo refinement (Fast Guided Filter / JBU + color decontamination) | **open — proposed addition (`02` §11 `#19`)**; evaluate after M6 baseline |
