---
type: spec
summary: Device ownership, layer DAG, ping-pong targets, asset→VRAM, device-lost recovery
status: await-reviewing
date: 2026-12-11
---

# 04 — Render plane (`greencam-gpu`)

**Status: design phase — specs and tables, nothing implemented.** Owner: Wave 2, slice D. Siblings:
[`00-component-map.md`](00-component-map.md) ("map", FROZEN contract list), [`03-control-plane.md`](03-control-plane.md)
("CP", the `DrawCommand` vocabulary this plane consumes).

Citations: `§n` → [`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md); `AGENTS.md: …` → [`../../AGENTS.md`](../../AGENTS.md).
**FROZEN** rows (map §2, AM-1 … AM-24) are followed exactly, not re-opened; **OPEN** rows are proposals; unanchored claims are marked `OPEN`.

## 1. Purpose, boundary types, budget share

Executes the layer DAG (§3 Stage 4) over a two-texture ping-pong pair with zero per-frame allocation, owns every asset→VRAM path, and
produces the frame that preview and the virtual-camera sinks consume. Owner crate `greencam-gpu`; edges gpu → core, io → gpu (AM-1), ai → core + gpu (AM-3); links `wgpu`, no platform framework, no `#[cfg(target_os)]` (AGENTS.md, map §3).

| Edge | Type | Direction / owner | Source |
| :--- | :--- | :--- | :--- |
| defines | `GpuFrame` (the gpu-side texture + `FrameLayout` + `FrameSeq`) | gpu defines; other planes pass the `FrameHandle` index (AM-12) | AM-1, AM-12 |
| defines | `IngestContext` (device + queue + pre-sized staging, built once at startup, reused) | gpu → io | AM-1 |
| defines | `MaskHandle` (core record `{ handle: u32, layout: FrameLayout }`, its value allocated by this plane's texture manager) | core defines, gpu allocates, ai fills | AM-8 |
| defines | `MatteEdge { feather_px: 0..=32, threshold: 0.0..=1.0 }` | this slice owns semantics + cost (AM-3: the render plane owns it) | §8 here |
| defines | `RenderPlan`, `GpuLimits`, `TextureHandle` (opaque `u32`) | gpu | map §2 (the `#[repr(C)]` records are FROZEN by AM-4; `GpuLimits` ceilings are proposed, pending M3 — AM-5), CP §5 |
| consumes | v2.0: **uniform bytes from the Control Thread** (`update() -> UniformBytes`, AM-20) — the render thread consumes validated output and writes the uniforms; post-1.0 appendix (AM-20): `DrawCommand`, `ParamBlock`, `ParamWrite`, `CommandBatch` as plain `#[repr(C)]` data, validated batches — the render thread never validates in any version | core → gpu; handle resolved by §5 | AM-4 (records, now post-1.0), AM-16, AM-20; CP §5 |
| exposes | HAL interop module: `as_hal`, `create_texture_from_hal` | gpu → io | §9.1 rule 3, map C6 (AGENTS.md names this module) |

Budget share (§5 rows, FROZEN per map §2): unpack ~0.1 ms, compositing 1.5–2.5 ms, pack + async readback 1.0 ms.
The system gate is a gate row in `06-roadmap.md` (AM-11), not restated here. Detail in §10.

## 2. Device ownership

| Item | Spec | Source |
| :--- | :--- | :--- |
| Creation | `Instance` → `request_adapter` → `request_device` on the render thread, once, at startup; the render thread owns the `Device` | map C4 (§2 threading table) |
| Cardinality | exactly one `Device` + one `Queue` per process; `greencam-ui` shares it for zero-copy preview (`TextureId::User` + `PaintCallback`, `update_buffers()`, pass `forget_lifetime`) | §3 Stage 5, §8.1 |
| Exposure to io | `IngestContext { device, queue, staging }` handed to io backends at `Capture::open`; io writes raw capture bytes into pre-sized staging buffers, gpu runs the unpack compute | AM-1, AM-10 (HAL interop); map C4 **RESOLVED by AM-5** (CH-3) |
| Submission policy | one `Queue::submit` per producer per frame: io submits the ingest command buffer, the render thread submits exactly one buffer holding all compositor passes + the pack compute; no submit per layer, count fixed per frame | §3 Stage 4, AGENTS.md hot-path rule |
| `unsafe` | only in this plane's HAL interop module (`as_hal` / `create_texture_from_hal`), every block carrying `// SAFETY:` | §9.1 rule 3, AM-10, map C6 (CH-4) |

Device-lost (`Device::set_device_lost_callback` registered at startup — the current wgpu surface, taking `DeviceLostReason` + message; the pre-22 name was `Device::on_device_lost`, verified against the pinned wgpu at the M3 spike, §7 + §8.2.6): the closure only sets an atomic flag and posts a state
event on a core channel; the **render thread** rebuilds. (1) mark lost, stop submitting, drop in-flight frames (latest-frame-wins, never
queue); (2) drop targets, pipeline cache, shader modules, staging; (3) re-request adapter + device on the same backend, rebuild pair,
pipelines, staging, rings; (4) **re-issue `IngestContext` (device + queue + pre-sized staging) to `greencam-io`** — io never owns the
`Device`, so ingest is re-armed before capture resumes (AM-1, AM-6); (5) re-upload from the CPU-side decoded store and **republish the
texture handles**: generation bumps, so the `greencam-gpu` texture manager re-publishes them and every consumer
  (`greencam-io` sinks, `greencam-ai`) re-reads its opaque `u32` index — resolution is the manager's, not the
  consumer's (AM-6, AM-12);
(6) report `HostError::GpuDeviceLost` (map §2) + counter for the UI host state; (7) resume next frame — rebuild drops are by design (§8.2.6), no panic, no queue growth.

## 3. Ping-pong targets

`TexA`/`TexB`: `Rgba8Unorm`, usage `RENDER_ATTACHMENT | TEXTURE_BINDING | COPY_SRC`, float sample type; allocated as a pair at startup,
preset change, and plan rebuild — never in the frame loop (AGENTS.md: "Nothing allocates in the render loop"). Presets, with the NV12 ring slot (`w*h*3/2`) each implies:

| Preset | RGBA target pair (2×) | NV12 ring slot | Allocation point |
| :--- | :--- | :--- | :--- |
| `P360` | 640×360 | 345,600 B | startup |
| `P720` | 1280×720 | 1,382,400 B | startup |
| `P1080` | 1920×1080 | 3,110,400 B | startup |
| `M256` / `M512` (model input, RGB8) | 256×256 / 512×512 | 196,608 B / 786,432 B | model load |

Preset scope (AM-22): v2.0 ships `P360 P720 P1080`. `P1440` (5,529,600 B/slot) and `P2160`
(12,441,600 B/slot) are **post-1.0** — a webcam app whose sink is OBS at ≤1080p does not carry 4K
ring slots, their preset-change allocations, or gate rows for them in v2.0.

* Resize: preset changes arrive only as immutable `PipelineConfig` snapshots from the UI (map §2, FROZEN as a rule); apply = drop old
  pair, allocate new — two allocations per snapshot event, off the hot path, ≤ 2 preset pairs live.
* Clear/reuse: `camera_base` covers 100% of the target with `Replace` and `load: DontCare`, so neither target is cleared per frame;
  filter/overlay passes write `SrcOver` onto the live target; scratch textures clear once, at allocation; no per-frame creation (§9).

## 4. Layer DAG

One node = one pass; execution is topological and ascending in `layer_id` (`0..=31`, assigned by the `RenderPlan` from `PipelineConfig.layers[]` in v2.0 — AM-20), base layer first (§3 Stage 4 order). The v1 node set is text-free (no glyph node, CH-5).

| Node kind | Reads | Writes | Uniform source |
| :--- | :--- | :--- | :--- |
| `background` | unpacked frame (dim/blur of it) | TexB | radius, level |
| `camera_base` | unpacked `GpuFrame` | TexA | none |
| `matte_composite` | **read-only source textures**: `MaskHandle`, `camera_base`, `background` — each written by an earlier pass and read-only after the swap | the ping-pong target | `MatteEdge` (§8) |
| `filter_pass` | read-only source texture (the chain output so far) | the ping-pong target | uniforms written by the **render thread** from the **Control Thread's validated `UniformBytes`** (AM-16, AM-20) (LUT index, grade params) — plugins never write gpu uniforms (AM-4) |
| `overlay` (PNG / animated GIF / sticker quad) | TexA + `TextureHandle` slice | TexB | rect, scale, opacity — manifest params through `PipelineConfig` (AM-20); landmark anchors are post-1.0 (out of v2.0 scope, `02` §11 #7) |

Ping-pong rule: node *k* reads TexA, writes TexB, targets swap after the pass — no per-layer render target (§3 Stage 4). Invariant (AM-6):
**no pass reads and writes the same target** — every pass reads read-only **source** textures (camera base, background, sticker) and writes
the ping-pong target, which is precisely what "chain-only" means. A 2-texture pair
supports a chain only: fan-out (one target read by two nodes), merge (a node reading two non-adjacent targets), and cycles are rejected at plan build with `PlanRejected` + counter; `camera_base` is the implicit chain head (CH-5).

| Pass step | Where | Rule |
| :--- | :--- | :--- |
| validate | **Control Thread** (AM-16) | v2.0: the host adapter validates the plugin's uniform output — bad header, unknown param index, out-of-range value (CP §4): the write is dropped, the previous block is reused, `PluginTrapped`++; valid output in the same frame still lands, frame keeps rendering. Post-1.0 appendix (AM-20): the CP §5 **command** validation (unknown/zero handle, out-of-range `rect`/`param_index`/`blend_op`, unowned `layer_id`, oversize batch) runs on the same thread. The render thread never validates |
| hand off | validated uniform bytes → pre-sized uniform buffer ring (`GpuLimits`); post-1.0: `CommandBatch` → pre-sized fixed-capacity command ring | bounded depth, no allocation |
| resolve, record | render thread: `(layer_id, pipeline key)` → pre-created pipeline + bind-group set; append pass, swap TexA/TexB | lookup only, a miss drops the pass update + `PipelineCacheMiss`++ (no creation mid-frame); one `Queue::submit` per frame (§2) |
| finish | append pack compute + ring copy at chain end (§7) | pack runs once, after the chain |

## 5. Texture manager

PNG and GIF decode runs on a background worker thread with the `image` + `gif` crates; the host decodes, plugins never do (§3 Stage 4, CP §7).
New-dep rule (AGENTS.md boundaries): license, MSRV, and build-time cost named in the PR; no GPL/AGPL dependency enters the Apache-2.0 core. The licensing `OPEN` these crates carried is closed: the facts above come from the advisor research pass, Dec 2026 (not by a spike): `image` MIT OR Apache-2.0; `gif` MIT OR Apache-2.0 (MSRV 1.62, `Decoder::read_next_frame` streams RGBA frames); `countme` MIT OR Apache-2.0 (bench/dev only).

| Asset | VRAM storage | Selection |
| :--- | :--- | :--- |
| static PNG, sticker set (≤ 64) | one `Rgba8Unorm` texture, or one 2D **array** texture per plugin, uploaded once (§3 Stage 4; slices need no packed atlas, §8.1: `array_layer_count`, `base_array_layer`) | handle (+ slice index), fixed |
| animated GIF | array texture (one slice per frame) + pre-sized per-frame delay table | host picks the slice each tick, zero CPU decode while streaming (§3 Stage 4) |

| Handle event | Action | Cost site |
| :--- | :--- | :--- |
| load | allocate slot, `u32` = slot index + generation, budget check (over budget → the **pipeline-side** `PipelineError::AssetBudgetExceeded`, never a sink state — AM-6, AM-3, AM-9) + counter for the inspector | plugin load, off hot path |
| frame use | resolve → array index; generation mismatch = invalid → command dropped + counter (CP §5); the same rule on the output seam: `Output::submit` with a stale `FrameHandle` returns `HostError::DeviceLost` → `SinkState::GpuDeviceLost` (AM-9, AM-12) | one index in the frame loop |
| evict | LRU within the owning plugin's byte budget, generation++ so outstanding handles invalidate | off hot path |
| reload / unload | release slots, shader modules, uniform slots, texture handles (CP §6 unload row) | at unload |
| device-lost | **generation++ on every slot** — wgpu invalidates all device resources on loss, so the manager republishes handles and consumers re-read their indices (AM-6, AM-12) — then re-upload from the CPU-side decoded store (§2 step 5) | rebuild |

Budgets (proposals, `OPEN` until M3): `max_texture_bytes_per_plugin` 32 MiB VRAM (slices at full RGBA), `max_texture_bytes_process` 256 MiB,
`max_array_layers` 64, one GIF slice ≤ the active preset area; over budget at load → load rejected with `AssetBudgetExceeded`. GIF timeline:
`idx` = first frame whose cumulative delay exceeds monotonic elapsed time, modulo frame count; delays clamped ≥ 16 ms; a skipped tick jumps to the time-correct slice (latest-wins, no catch-up).

## 6. Shader pipeline

Shaders are parsed and validated with `naga` and compiled by `create_shader_module` at plugin load, never on the hot render thread (§3 Stage 3). **The loop lint below is a v2.0 gate, on every plugin (AM-21)**: `03` §6 validates every shader at load and applies the stricter static-trip-count rule to unsigned packages, and v2.0 has unsigned (therefore untrusted) packages because AM-4 enforces no signatures — the adversary exists today, so the lint is not deferrable. Rejection is a load-time error naming function and lint id, and the shader never reaches the device. What moves post-1.0 with signing is the trust root and the wider ceilings (`03` §6), not the lint. Bounds checking is not loop protection (§7, §8.2.6); device-lost recovery (§2, §8.2.6) is the backstop, not the answer.

| Lint id (v2.0 load gate, AM-21) | Rejects | Rule |
| :--- | :--- | :--- |
| `LOOP_UNBOUNDED` | `loop` with no `break` guarded by a scalar counter compared to a module constant | counter update must be a literal `+= 1`; declared trip bound ≤ 1024 |
| `WHILE_NOT_ALLOWED` | any `while` | bounded `loop` shape only |
| `UNIFORM_BOUND` | loop bounds, trip bounds, or array lengths supplied by a uniform | all loop bounds are shader constants |
| `ARRAY_OVER_LIMIT` | `array<_, N>` above `GpuLimits.max_array_len` | module-constant `N` |

* Pipeline cache key: `(layer-set hash, MatteEdge band, src format, dst format, blend op, preset)`; built at plan
  rebuild, plugin load, and preset change; frame-time lookups are read-only (§9).
* `GpuLimits` (gpu-owned) — proposals, `OPEN` until M3 (AM-5, AM-23: numeric ceilings are OPEN
  proposals, not frozen numbers): `max_layers` 32, `max_plugin_shaders` 8, `max_pipelines` 192,
  `max_array_layers` 64. **Post-1.0** with the machinery they price (AM-20, AM-21):
  `max_draw_commands` 128 (device total: 8 plugins × the 16 per-plugin ceiling AM-4 fixes, `03` §5),
  `max_array_len` (the array-length ceiling the §6 `ARRAY_OVER_LIMIT` lint enforces),
  `max_uniform_bytes` **65,536 B per plugin per frame (AM-27 — the ceiling AM-20 removed; frozen now, not OPEN)**,
  `max_commands_ring` 4.

## 7. YUV pack + readback

| Item | Spec | Source |
| :--- | :--- | :--- |
| Pack compute | `Rgba8Unorm` → `NV12` (Y plane + interleaved UV) and `YUYV` (packed 4:2:2), one workgroup per 8×8 tile, writing into the ring slot; the CPU never does pixel-format conversion. The pack side carries the **same range/matrix uniform as the unpack** (limited-range default, BT.709 ≥720p — AM-17), so preview and sink pixels match | §3 Stage 1, §3 Stage 5, §7 mitigation, AM-17 |
| Bandwidth claim | packing on the GPU cuts PCIe bandwidth by **50–62%** versus shipping RGBA; M6 reports the measured byte ratio with median + p95 | §3 Stage 5 (measurement `OPEN`) |
| Ring | depth **3**, one mapped `wgpu::Buffer` per slot, **allocated by the render thread at startup together with the ping-pong targets and shared to sinks** — a sink never allocates GPU memory, `Output::start(layout)` only receives the shared slots (AM-6); stride = target `FrameLayout.stride_bytes` (NV12 `w*h*3/2` rounded to the sink stride, YUYV `w*2`); sizes fixed per preset, reused every frame | §3 Stage 5, AGENTS.md pre-size rule, AM-6 |
| Pipelining | GPU writes slot `N mod 3` while the sink thread reads slot `(N-1) mod 3`: `map_async` on the read slot, `BufferView` reused, no allocation, no PCIe sync stall | §3 Stage 5 |
| Slot ownership (AM-26) | a slot belongs to the **render thread until published** as `(slot, frame_seq, complete)`, then to the **sink thread until released**; render's wrap-around **skips held slots**, so a stalled consumer never sees a torn frame and never blocks render; render never touches a published slot. `Output::submit` on the render thread, drain on the output thread, no per-frame mutex (§9) | §3 Stage 5, design doc AM-26 |
| Model-input ring | **2-slot ping-pong** mapped ring for `greencam-ai`, RGB8: 256×256×3 = 196,608 B, 512×512×3 = 786,432 B per slot. Inference maps one slot while render writes the other — the render thread never blocks on inference (AM-13) | §3 Stage 2, AM-3, AM-13 |
| Mask upload | the inverse direction, enumerated as the fourth CPU contact (AM-13): `ort`'s CPU output is written into a pre-allocated storage buffer (`Queue::write_buffer`) and one compute dispatch fills the mask texture (`02` §6) — 65,536 B (MODNet `R8Unorm` at 256²) to 1,048,576 B (RVM `Rgba8Unorm` at 512²) | §3 Stage 2, AM-13 |
| Ordering + CPU contact | latest-frame-wins: slots are overwritten, never queued, the sink takes the newest complete slot; per frame the CPU touches **exactly the four contacts §3 Stage 2 lists** — ingest staging, the 3-slot sink ring, the model-input ring read, the mask upload (AM-13) — whole-frame 1080p CPU copies stay banned | §3 Stage 5, map §2 `Output::submit`, AM-3, AM-13 |

## 8. `MatteEdge` (owned by this slice)

Consumes a `MaskHandle` (core record `{ handle: u32, layout: FrameLayout }` whose value the texture manager allocates, AM-8) and produces the composite alpha:

```wgsl
a1    = separable_box_blur(mask, r = feather_px)   // r == 0 → identity, no extra pass
alpha = saturate((a1 - threshold) / max(1.0 - threshold, 1e-3))
out   = mix(background, camera_rgba, alpha)
```

* `threshold` `0.0..=1.0`: cut point of matte coverage. `feather_px` `0..=32`: edge band width in source pixels; out-of-range
  values are clamped/rejected before submission (CP §5 validation).
* Cost as a shader variant: `feather_px` is quantized into bands `{0, 1-4, 5-12, 13-32}`; the blur radius is baked as a shader constant
  (unrolled separable taps) and the exact radius rides in the uniform, so 4 pipelines cover all 33 values and the cache key (§6) uses
  the band, not the raw value — dragging the slider rewrites one uniform and creates nothing.
* Cost inside the 1.5–2.5 ms composite share, 1080p, unmeasured (`OPEN`, M3): band 0 → +0 passes ≈ 0.05 ms; 1–4 → 2 passes × 5 taps
  ≈ 0.15 ms; 5–12 ≈ 0.35 ms; 13–32 → 2 passes × 33 taps ≈ 0.7 ms.
* Parameter path (AM-6): UI slider → `ParamWrite` (core, AM-4) → the render thread writes the matte/filter uniform into a **pre-sized
  dynamic uniform buffer written per frame** (`Queue::write_buffer`, no reallocation, no new bind group) →
  `struct MatteEdgeU { feather_px: u32, threshold: f32 }` with a compile-time `size_of` assert (AGENTS.md plugin ABI rule). A
  **plan rebuild happens only on structural change** (layer set, formats, blend ops, preset), never on a slider (AM-6). Kernel shape (box vs. gaussian ramp): `OPEN` (CH-6).

## 9. Zero-allocation rulebook for the render loop

| Banned in the frame loop | Replacement |
| :--- | :--- |
| `Vec::new`, `vec![]`, `Vec::push`, `Vec::with_capacity` | fixed-capacity arrays in `GpuLimits`-sized rings (command ring, delay tables) |
| `create_texture`, `create_buffer`, `create_bind_group`, `create_bind_group_layout`, `create_sampler`, `create_render_pipeline`, `create_compute_pipeline` | allocate at startup, preset change, plan rebuild, plugin load |
| `format!`, `String`, `to_string`; `clone()` / `to_vec()` of frame data | static labels and numeric counters; GPU→GPU only, CPU contact limited to §7's allowed sites |
| pipeline-cache insert mid-frame; new `BufferView` in `map_async` callbacks | read-only lookup (a miss drops the command + counter, §4); reuse the mapped view per ring slot |
| `Box::new`, `Rc`, per-frame `Mutex::lock` | atomics + core channels |

Pre-size and reuse: every per-frame structure is sized once from `GpuLimits` — targets, staging, the 3-slot ring, the 2-slot model-input ring, uniform slots, bind groups, pipeline cache (the command ring is post-1.0, AM-20) (AGENTS.md: "Pre-size and reuse the ping-pong targets"). Enforcement: (1)
`benches/render_loop.rs` pushes 300 mock frames with a crate-allocator counter (`countme`) asserting **zero per-frame growth** — the M0 exit
test (map §5); (2) a unit test scans the frame-loop module source and fails if any `create_*` constructor appears in it; (3) criterion reports median + p95 per stage (§10).

## 10. Budget

| This plane's stage | Median gate | Source |
| :--- | :--- | :--- |
| YUV→RGBA unpack (compute) | ~0.1 ms | §3 Stage 1, §8.2.1 |
| Multi-layer compositing (5–10 layers, incl. `MatteEdge` variants in use) | 1.5–2.5 ms | §5 |
| RGBA→NV12/YUYV pack + async readback | 1.0 ms | §5 |
| System gate: total active frame time | the §5 total row target; the p95 system-gate number lives in `docs/design/06-roadmap.md` | §5 total, AM-3, AM-11 |
| CPU fallback: composite share | the §8.2.10 derived share (256 px input); the CPU-path gate row lives in `docs/design/06-roadmap.md` | §8.2.10, AM-3, AM-11 |

Capture + upload (1.5 ms, §5) is io's row; this plane's half is the ~0.1 ms unpack. p95 method: per-stage frame-time histograms (capture →
unpack → inference → composite → pack → output) plus criterion medians, median **and** p95 in every hot-path PR — no numbers, no merge (AGENTS.md).
Synthetic headless (llvmpipe-class) numbers are reported labelled non-gate (docs/design/06-roadmap.md §4 (method)). 16.67 ms is never quoted for the CPU path (§8.2.10).

## 11. Test plan

| Test | Kind | Gate |
| :--- | :--- | :--- |
| DAG over mock frames (`MockCapture`, synthetic `Rgba8Unorm`): chain, `matte_composite`, overlay, each `MatteEdge` band | `cargo test`, headless | per-stage median + p95, labelled non-gate (docs/design/06-roadmap.md §4 (method)) |
| Plan-build rejection: fan-out, merge, cycle, `layer_id` out of range, layer ceiling | unit, no device | `PlanRejected` + counter, frame keeps running |
| Texture manager: slot/generation lifecycle, invalid-handle drop, LRU eviction, reload invalidation, GIF slice selection + delay clamp | unit (CPU store + headless device) | exact handle semantics per §5 |
| Shader load gate: fixtures `unbounded_loop.wgsl`, `while.wgsl`, `uniform_bound.wgsl`, `bounded_ok.wgsl` | unit at load | v2.0: `naga` parse + validate **and the loop lint** — accepted shaders compile at load, an unbounded loop is rejected naming function + lint id and the plugin is refused (`ShaderRejected`, `03` §6, AM-21) |
| Device-lost recovery | `#[ignore]`, hardware; comment: force a reset with `sudo cat /sys/kernel/debug/dri/0/amdgpu_gpu_recover` (debugfs name since Linux 4.16; run on a test-only GPU — it kills the display server). `amdgpu.gpu_recovery` is read-only at runtime and set at driver load; its `-1` auto default already enables recovery on current ASICs, so `gpu_recovery=1` matters only on legacy ones. Trigger per CH-8 | rebuild + resume + `GpuDeviceLost` reported, zero panics |
| Pack + readback ring | `#[ignore]`, hardware; comment: `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1` | NV12 + YUYV frames visible in OBS, packing median ≤ 1.0 ms (§5 row; the M6 gate row lives in `docs/design/06-roadmap.md`) |
| criterion: `unpack_1080p`, `composite_5layers_1080p`, `composite_10layers_1080p`, `matte_edge_bands_1080p`, `pack_nv12_1080p`, `pack_yuyv_1080p`, `readback_ring_1080p`, `render_loop_alloc` | `cargo bench` | median + p95 vs the recorded baseline (AGENTS.md) |

## 12. Open challenges — reconciled with design doc §10 (AM-1 … AM-24)

| ID | Challenge | Owner |
| :--- | :--- | :--- |
| CH-1 | `DrawCommand` placement: one vocabulary for the records | lead + slice C (map C8, CP OPEN-1) — **resolved by AM-4**: the `#[repr(C)]` records are defined in `greencam-core`; gpu only resolves opaque `u32` handles |
| CH-2 | AM edges `io → gpu` and `ai → gpu` vs map §3 "must never depend on" rows | lead (map §3) — **resolved by AM-1/AM-3/AM-5**: accepted edges, map §3 records them with the prohibition list |
| CH-3 | who uploads capture bytes (map C4): `IngestContext` in io means io stages raw bytes and gpu unpacks | lead + slice A — **resolved by AM-5**: `CapturedFrame { staging: BufferHandle, layout: FrameLayout }`; the RGBA texture exists only after the unpack pass on the render thread |
| CH-4 | `unsafe` scope used here per §9.1 rule 3 (gpu interop module) | AGENTS.md — **resolved**: AGENTS.md names the `greencam-gpu` HAL interop module with the `// SAFETY:` rule (map C6) |
| CH-5 | v1 node-set limits: fan-out/merge need more than 2 targets (rejected via `PlanRejected`), and the set is text-free | design doc §3 Stage 4 — **resolved by AM-5**: v2.0 is chain-only DAG (fan-out/merge → `PlanRejected`) and text rendering is out of scope |
| CH-6 | texture budgets (32 MiB/plugin, 256 MiB/process, 64 layers) and MatteEdge kernel + band costs | **open, owned by M3**: AM-5 keeps `GpuLimits` and texture budgets as proposed load-time ceilings verified at the M3 gate |
| CH-7 | DMA-BUF export stays a spike behind the `dmabuf` feature flag; stock wgpu has no sound export path | **open, owned by M10** (spike) |
| CH-8 | the recovery path is named (`Device::set_device_lost_callback`, wgpu docs.rs, taking `DeviceLostReason` + message); what is unverified is a **test-side trigger** for loss — `Device::lose()` is not in the public surface, so `device_lost_recovery` drives it via the driver reset (`amdgpu_gpu_recover`) on a test GPU | **open, owned by the pre-M3 spike** (AM-5) |
| CH-9 | per-sink format/stride table (which consumer wants NV12 vs. YUYV; v4l2loopback stride alignment) | **resolved by AM-6**: the table is owned by `01` with a "measured at M6" gate |
| CH-10 | pipeline-cache growth under slider and preset churn (`max_pipelines` eviction policy) | **open** (genuinely OPEN list in map §2): churn measured at M3 (AM-5) |
| CH-11 | model-input path: single mapped slot serialized render→inference, and `02` §4's f32 crossing (786,432 B at 256²) contradicted §7's RGB8 slot (196,608 B) 4×; the mask upload was unenumerated | map C10 — **resolved by AM-13**: 2-slot ping-pong ring, RGB8 slot is the bus number, f32 assembled CPU-side, mask upload enumerated as the fourth contact (§7) |
| CH-12 | 4K presets and the command-channel ceilings priced consumers v2.0 excludes | map C17 — **resolved by AM-20/AM-22/AM-27**: presets cut to P360/P720/P1080, command machinery moved to the post-1.0 appendix **with its ceilings**, and `max_uniform_bytes` 65,536 B restored as the v2.0 output ceiling (§3, §6). The loop lint is **not** part of the cut: AM-21 keeps it in v2.0, because AM-4 leaves unsigned plugins untrusted today |
