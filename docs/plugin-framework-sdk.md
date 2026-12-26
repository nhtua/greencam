---
type: spec
summary: Technical reference for the GreenCam Plugin Framework SDK — pipeline architecture, data channels, Tier-1 declarative and Tier-2 interactive wasmi capabilities, ABI memory layouts, host limits, and fault lifecycle
status: approved
date: 2026-12-26
---

# GreenCam Plugin Framework SDK Reference

**Audience:** Plugin developers, shader authors, and runtime engineers building **Tier-1 declarative** or **Tier-2 interactive (`wasmi`)** `.gcplug` plugins for GreenCam v2.
**Packaging & templates:** For repository layouts, `manifest.toml` field syntax, copy-paste starters, local CLI testing, and publishing to GitHub, see [`plugin-developer-guide.md`](plugin-developer-guide.md).
**Upstream contracts:** [`design/02-inference-plane.md`](design/02-inference-plane.md), [`design/03-control-plane.md`](design/03-control-plane.md), [`design/04-render-plane.md`](design/04-render-plane.md), [`modules/m7-tier2-interactive/spec.md`](modules/m7-tier2-interactive/spec.md).

---

## 1. Pipeline Architecture & How Plugins Work

GreenCam runs a decoupled, zero-allocation real-time video pipeline split across four threads/planes. Plugins never own a capture device, never touch OS APIs, and never copy full-resolution camera frames through CPU memory.

```mermaid
flowchart LR
    subgraph IO["IO Plane (greencam-io)"]
        CAM["Camera / Mock Capture"]
        SINK["Virtual Cam (v4l2 / PipeWire)"]
    end

    subgraph GPU_IN["Render Thread (greencam-gpu)"]
        INGEST["Ingest Ring (3 slots)\nUnpack -> cam_tex"]
        COMP["Single-Submitter Compositor\nPing-Pong / In-Place Passes"]
        OUT_RING["Output Readback Ring\n(4-slot mailbox)"]
    end

    subgraph AI["AI Worker Thread (greencam-ai)"]
        INF["ONNX VisionModel\n(Matting live; Hands/Face/Pose reserved)"]
        SIL["SilhouetteExtractor\n(64x36 grid + summary)"]
        BUS["AiChannelBus\n(lock-free TripleMailboxes)"]
    end

    subgraph CTRL["Control Plane (greencam-plugin)"]
        REG["PluginRegistry\n(load-time validate + lint)"]
        HOST["PluginHost\n(Tier-1 packer + Tier-2 wasmi)"]
    end

    CAM --> INGEST
    INGEST -->|"256²/512² RGB8\n(2-slot ring)"| INF
    INGEST -->|"cam_tex"| COMP
    INF -->|"MatteChannelFrame"| BUS
    INF --> SIL
    SIL -->|"SilhouetteFrame"| BUS
    BUS -->|"mask_tex upload"| COMP
    BUS -->|"SilhouetteFrame / TrackingFrame"| HOST
    REG --> HOST
    HOST -->|"uniform pool\n(<= 64 KiB / slot)"| COMP
    COMP --> OUT_RING
    OUT_RING --> SINK
```

### 1.1 Per-Frame Execution Flow

1. **Ingest:** The capture thread writes raw camera frames into the 3-slot `IngestRing`. The render thread unpacks the latest frame into a GPU-resident `cam_tex` (`Rgba8Unorm`).
2. **Demand-driven AI (0 ms when idle):** If any enabled layer requires a vision capability (explicitly via `requires[]`, or implicitly via `kind == PersonCutout` or `scope != All`), the render thread dispatches a model-input-sized RGB8 readback (`256×256` = `196,608 B` or `512×512` = `786,432 B`) to the AI worker. The AI worker runs the active `VisionModel` and publishes typed snapshots to lock-free `TripleMailbox` channels inside `AiChannelBus`:
   * `MatteChannelFrame` → uploaded to GPU as output-aligned `mask_tex` (`R8Unorm`).
   * `SilhouetteFrame` → `64×36` soft-alpha grid + summary statistics computed by `SilhouetteExtractor` (`crates/greencam-ai/src/silhouette.rs`) for Tier-2 Wasm plugins.
3. **Plugin Preparation (`PluginHost::prepare_frame_with_ai`):**
   * Disabled layers and non-`Enabled` plugins emit `active = false` immediately (0 CPU, 0 GPU, 0 AI).
   * **Tier-1 `filter`** plugins pack `Tier1UniformHeader` (`32 B`) + validated/clamped `[[params]]` (`std140`) directly into a pre-sized flat uniform pool with zero heap allocation.
   * **Tier-1 `overlay`** plugins evaluate `OverlayEval` (`asset_index`, `asset_source`, `rect`, `uv_rect`, `opacity`, `active`) with zero heap allocation.
   * **Tier-2 `interactive`** plugins serialize `WasmUpdateInputHeader` (`2,928 B`) once per frame into scratch memory, overwrite `instance_seed` (`24..32`) and packed params (`2928..`) per instance, and call the sandboxed `wasmi` export `gc_update(params_len)`. Returning `active == 0` skips the GPU pass completely (`0.0 ms`).
4. **Compositing (`greencam-gpu`):** The single-submitter compositor runs each active layer in stack order:
   * `Replace` passes render to the opposite ping-pong target and **swap** (`1 swap`).
   * Tier-2 `Additive` / `SrcOver` passes render directly onto the current target with `LoadOp::Load` (**0 swaps**).
   * Tier-1 `overlay` layers batch into textured quads (**0 swaps**).
5. **Output & Preview:** The final composited GPU texture feeds the live preview surface and the 4-slot async `SinkMailbox` for virtual-camera output.

### 1.2 Execution Tiers Compared

| Property | Tier-1 Declarative (`filter` / `overlay`) | Tier-2 Interactive (`interactive`) |
| :--- | :--- | :--- |
| Guest code | None (WGSL and/or static assets only) | Sandboxed `wasm32` module executed via `wasmi` |
| Manifest trigger | `kind = "filter"` or `"overlay"` | `kind = "interactive"` + `wasm = "plugin.wasm"` |
| Control-plane budget | `0 ms` (header + param pack only) | `<= 0.5 ms` total across active plugins |
| Per-layer state | Stateless | Stateful per `LayerInstance` (isolated `wasmi::Store`) |
| AI data access | GPU `mask_tex` only | GPU `mask_tex` + CPU `SilhouetteFrame` (`64×36` + summary) + reserved `WasmTrackingInput` |
| Auto-idle skip | `overlay` skips if `!visible \|\| opacity <= 0.0` | Returns `UpdateResult.active == 0` to skip GPU pass (`0.0 ms`) |
| Bundled `[[assets]]` | Supported (`png`, `jpeg`, `gif`; `@group(1)`) | Disallowed in M7 (`assets = []`) |
| `[[shaders]].blend` | `Replace` for `filter` | `Additive` (0 swaps), `SrcOver` (0 swaps), `Replace` (1 swap) |
| Host imports / I/O | None | Zero imports allowed (no FS, net, WASI, clock, threads) |

### 1.3 Canonical Stage Budgets

Constants mirror `crates/greencam-core/src/budget.rs`:

| Stage | GPU-EP Target | CPU-EP Fallback Ceiling |
| :--- | :--- | :--- |
| Capture + ingest | `1.5 ms` (raw NV12/YUYV) / `5.0 ms` (MJPG proposed) | `2.0 ms` |
| AI inference | `3.0–6.0 ms` median (decouples to 30 Hz above `8.0 ms`) | `35.0 ms` (256 px, `>= 20 Hz`) |
| Control (Tier-1) | `0 ms` | — |
| Control (Tier-2 `wasmi`) | `<= 0.5 ms` across active plugins | `2.0 ms` |
| Compositing | `1.5–2.5 ms` | `3.0 ms` |
| Virtual camera output | `1.0 ms` | `2.0 ms` |
| **System gate (p95)** | **`<= 11.5 ms` (raw 1080p60) / `<= 22.0 ms` (MJPG 30 Hz)** | `<= 50.0 ms` mask cadence |

---

## 2. Capabilities & Subscribable Data Channels

Plugins declare AI dependencies via `requires = [...]` in `manifest.toml`. The manifest validator resolves each string through `capability_from_name()` (`crates/greencam-plugin/src/state.rs`). Any unknown string rejects the plugin with `RejectionReason::CapabilityUnavailable`.

### 2.1 `requires[]` Capability Table

| Manifest Name | Core Enum (`CapabilityId`) | AI Bus Channel | Runtime Status |
| :--- | :--- | :--- | :--- |
| `"matting"` | `CapabilityId::Matting` (`0`) | `matting` + `silhouette` | **Live** (BiRefNet-lite, PP-MattingV2-STDC1, PP-HumanSegV2-Lite, manual RVM) |
| `"hands"` | `CapabilityId::Hands` (`1`) | `hands` | **Accepted by schema, not yet shipped** (`WasmTrackingInput` is zero-filled) |
| `"face"` | `CapabilityId::Face` (`2`) | `face` | **Accepted by schema, not yet shipped** (`FaceChannelFrame` not wired to plugin ABI) |
| `"pose"` | `CapabilityId::Pose` (`3`) | `pose` | **Accepted by schema, not yet shipped** (`PoseChannelFrame` not wired to plugin ABI) |

* **Implicit `"matting"` activation:** Even when `requires = []`, `PipelineConfig::effective_requires_capability(CapabilityId::Matting)` returns `true` if any enabled layer sets `kind == LayerKind::PersonCutout` or `scope != LayerScope::All`.
* **Deduplication:** Duplicate entries in `requires[]` (e.g., `["matting", "matting"]`) deduplicate to a single `CapabilityId`.

### 2.2 Complete Data Channel Matrix

Every channel below exists in `greencam-core`, `greencam-ai`, `greencam-plugin`, or `greencam-gpu`.

| Data Channel | Source Type / Texture | Coordinate / Format | Tier-1 Access | Tier-2 Access |
| :--- | :--- | :--- | :--- | :--- |
| Clean camera frame | `cam_tex` (`texture_2d<f32>`) | `Rgba8Unorm`, sRGB-encoded | `@group(0) @binding(2)` | `@group(0) @binding(1)` (`Additive`/`SrcOver`) or `@binding(2)` (`Replace`) |
| Current composited frame | `src_tex` (`texture_2d<f32>`) | `Rgba8Unorm`, sRGB-encoded | `@group(0) @binding(1)` | `@binding(1)` on `Replace` only (**not available** on `Additive`/`SrcOver`) |
| Person matting mask | `MatteChannelFrame` → `mask_tex` | `R8Unorm`, y-down (`0.0` bg, `1.0` fg) | `@group(0) @binding(3)` | `@group(0) @binding(2)` (`Additive`/`SrcOver`) or `@binding(3)` (`Replace`) |
| Compact silhouette + stats | `SilhouetteFrame` (`2,360 B`) | `64×36` `u8` alpha grid (y-down, row 0 = top) + `SilhouetteSummary` | Not exposed | Input buffer bytes `32..2392` |
| Hand landmarks & gestures | `TrackingFrame` → `WasmTrackingInput` (`536 B`) | Up to 2 hands × 21 `Landmark3D` + `GestureFlags` | Not exposed | Input buffer bytes `2392..2928` (**zero-filled** until hand models ship) |
| Face detection | `FaceChannelFrame` | `detected`, `bbox_uv`, `pts_ns`, `provider` | Not exposed | Not yet wired to `WasmUpdateInputHeader` |
| Pose detection | `PoseChannelFrame` | `detected`, `pts_ns`, `provider` | Not exposed | Not yet wired to `WasmUpdateInputHeader` |
| Timing & surface context | `FrameContext` (`24 B`) | `dt_sec`, `time_sec`, `pts_ns`, `width`, `height` | Subset in `Tier1UniformHeader` (no `pts_ns`) | Input buffer bytes `0..24` (full struct) |
| Deterministic instance seed | `LayerInstance::instance_id` (`u64`) | Stable per layer instance | Not exposed | Input buffer bytes `24..32` |
| Layer & edge metadata | `Tier1UniformHeader` (`32 B`) | `opacity`, `scope`, `matte_threshold`, `asset_slice` | `@group(0) @binding(0)` bytes `0..32` | Input buffer bytes `2928..2960` |
| Inspector parameters | `[[params]]` (`std140`) | Validated/clamped in `index` order | `@group(0) @binding(0)` bytes `32..` | Input buffer bytes `2960..` |
| Bundled / custom image or GIF | `asset_tex` (`texture_2d_array<f32>`) | `Rgba8UnormSrgb`, premultiplied linear sample | `@group(1) @binding(0..=1)` (`filter` with `[[assets]]`) or host-drawn (`overlay`) | Disallowed in M7 (`assets = []`) |

### 2.3 What Plugins Cannot Access

By design, **neither Tier-1 nor Tier-2 plugins can access**:

* The host filesystem (user-picked `file` params are resolved host-side into GPU textures and occupy **0 uniform bytes**).
* Network sockets (TCP/UDP/HTTP), DNS, or external URLs.
* WASI interfaces, environment variables, OS threads, or wall-clock time.
* Raw CPU camera pixels (only GPU-resident textures and the downscaled `64×36` silhouette grid reach plugins).
* Other plugins' memory, uniform buffers, or `wasmi::Store` instances.

---

## 3. Tier-1 Declarative SDK Surface

### 3.1 `Tier1UniformHeader` (32 B, `#[repr(C)]`)

Every Tier-1 `filter` shader uniform buffer begins with these exact 8 fields (`crates/greencam-plugin/src/uniform.rs`):

| Byte Offset | Field | WGSL Type | Value / Range |
| :--- | :--- | :--- | :--- |
| `0..4` | `dt_sec` | `f32` | Frame delta time in seconds |
| `4..8` | `time_sec` | `f32` | Monotonic pipeline time in seconds |
| `8..12` | `width` | `f32` | Output surface width in pixels |
| `12..16` | `height` | `f32` | Output surface height in pixels |
| `16..20` | `opacity` | `f32` | Layer opacity, clamped `0.0..=1.0` |
| `20..24` | `scope` | `u32` | `0 = All`, `1 = BackgroundOnly`, `2 = ForegroundOnly` |
| `24..28` | `matte_threshold` | `f32` | Shared `MatteEdge.threshold`, clamped `0.0..=1.0` |
| `28..32` | `asset_slice` | `u32` | Animated GIF frame index for `@group(1)` `asset_tex` (`0` otherwise) |

Non-`file` `[[params]]` follow at byte offset `32` in contiguous `index` order under WGSL `std140` alignment (`slider`: `f32` 4/4, `toggle`: `u32` 4/4, `choice`: `i32` 4/4, `vec2`: `vec2<f32>` 8/8, `color`: `vec4<f32>` 16/16). Total struct size is rounded up to a multiple of `16 B` (minimum `32 B`, ceiling `65,536 B`). Out-of-range values clamp to declared bounds; `NaN` values and invalid `choice` indices fall back to manifest defaults.

### 3.2 Tier-1 Filter Bindings

| Group / Binding | WGSL Declaration | Requirement |
| :--- | :--- | :--- |
| `@group(0) @binding(0)` | `var<uniform> uniforms: T;` | Required; byte span `<= max_uniform_bytes` (`<= 65,536 B`) |
| `@group(0) @binding(1)` | `var src_tex: texture_2d<f32>;` | Optional slot reserved for current ping-pong frame |
| `@group(0) @binding(2)` | `var cam_tex: texture_2d<f32>;` | Optional slot reserved for clean camera frame |
| `@group(0) @binding(3)` | `var mask_tex: texture_2d<f32>;` | Optional slot reserved for person matting mask (`R8Unorm`) |
| `@group(0) @binding(4)` | `var linear_sampler: sampler;` | Optional filtering non-comparison sampler |
| `@group(1) @binding(0)` | `var asset_tex: texture_2d_array<f32>;` | Allowed only when `[[assets]]` is non-empty |
| `@group(1) @binding(1)` | `var asset_sampler: sampler;` | Allowed only when `[[assets]]` is non-empty |

### 3.3 Tier-1 Overlay Evaluation Contract

Overlay plugins (`kind = "overlay"`) ship zero WGSL shaders and `>= 1` asset (`png`, `jpeg`, or `gif`). `eval_overlay_layer()` evaluates five standard parameter names:

| Param Name | Expected Kind | Fallback | Effect |
| :--- | :--- | :--- | :--- |
| `asset` | `choice` | Asset index `0` | Selects bundled asset by name from `[[assets]]` |
| `position` | `vec2` | `[0.0, 0.0]` | Normalized `[x, y]` top-left in y-down target space |
| `size` | `vec2` | `[1.0, 1.0]` | Normalized `[w, h]` in target space |
| `opacity` | `slider` | `1.0` | Multiplied with `layer.opacity`, clamped `0.0..=1.0` |
| `visible` | `toggle` | `true` | `false` or effective opacity `<= 0.0` skips the GPU draw |

If a `file` param holds `ParamValue::File(Some(path))`, `OverlayAssetRef::CustomFileParam(index)` overrides the bundled asset; `File(None)` falls back to the bundled selection. Asset-backed `filter` plugins reuse the same `asset` + `file` resolution via `eval_filter_asset()`.

### 3.4 WGSL Static Lint Gate (`naga`)

Both Tier-1 and Tier-2 shaders pass `crates/greencam-plugin/src/lint.rs` at load time (never on the render thread):

| Lint ID | Rule |
| :--- | :--- |
| `WHILE_NOT_ALLOWED` | Lexical pre-pass rejects standalone `while` tokens (use constant-bounded `for` or `loop` + `break if`). |
| `ARRAY_OVER_LIMIT` | Constant array length must be `<= 1024`. |
| `UNIFORM_BOUND` | No runtime-sized or override-sized arrays; loop bounds must be module constants, never uniforms/storage/locals. |
| `LOOP_UNBOUNDED` | Every loop (including nested loops) needs a constant-initialized `i32`/`u32` counter, constant guard with trip count `<= 1024`, non-wrapping counter arithmetic, and exactly one unconditional `+ 1` step. |
| `ENTRY_POINT_MISSING` | Declared `vertex_entry` (`@vertex`) and `fragment_entry` (`@fragment`) must exist. |
| `STORAGE_FORBIDDEN` | Storage buffers and storage textures are disallowed. |
| `BINDING_OUTSIDE_GROUP_0` | Disallowed on Tier-2 shaders and Tier-1 shaders without `[[assets]]`. |
| `UNIFORM_SPAN_OVER_LIMIT` | `@group(0) @binding(0)` byte span must be `<= max_uniform_bytes` (`<= 65,536 B`). |
| `COMPARISON_SAMPLER_FORBIDDEN` | Comparison samplers are disallowed; use filtering `sampler`. |
| `UNEXPECTED_BINDING` | Any binding slot or type outside the contract table above is rejected. |

All fullscreen triangle fragment shaders must flip Y before sampling `src_tex`, `cam_tex`, or `mask_tex`:

```wgsl
let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
```

---

## 4. Tier-2 Interactive (`wasmi`) SDK Surface

### 4.1 Sandbox Guarantees & Required Exports

The `wasmi` runtime (`crates/greencam-plugin/src/wasm_runtime.rs`) compiles each `.wasm` binary once into a process-wide LRU-64 cache keyed by SHA-256 and instantiates an isolated `Store` per enabled `LayerInstance`.

* **Restricted host imports:** Any module declaring a host import other than the optional allowlisted `env::gc_log(level: i32, ptr: i32, len: i32) -> ()` is rejected at load time (`RejectionReason::WasmInvalid`). `env::gc_log` routes bounded (`<= 256 B`), control-character-sanitized, host-prefixed (`[<plugin_id>]`) messages to the opt-in `LogChannel::PluginGuest` channel (off by default, zero allocation when disabled, capped at `4` messages per `gc_init`/`gc_update` call).
* **Envelope checks:** Binary length `8 B..=4 MiB`, valid `\0asm` magic and version `1`, no `memory64`, initial memory pages `× 65,536 <= linear_memory_bytes`, `max_tables = 4`, `max_instances = 1`.
* **Fuel metering:** Reset before module start/export queries, before `gc_init`, and before every `gc_update`.

| Export | Exact Wasm Signature | Host Validation |
| :--- | :--- | :--- |
| `memory` | `Memory` (32-bit) | Initial bytes `<= linear_memory_bytes`; growth capped by `StoreLimits`. |
| `gc_input_ptr` | `() -> i32` | Treated as `u32` byte offset; `[ptr, ptr + cap)` must lie inside `memory`. |
| `gc_input_cap` | `() -> i32` | Must satisfy `cap >= 2_928 + param_layout.total_bytes`. |
| `gc_output_ptr` | `() -> i32` | Treated as `u32` byte offset; `[ptr, ptr + cap)` must lie inside `memory`. |
| `gc_output_cap` | `() -> i32` | Must satisfy `cap >= 16`. |
| `gc_init` | `() -> i32` | Called once per `LayerInstance`; `0` = ok, non-zero = trap. |
| `gc_update` | `(params_len: i32) -> i32` | Called once per active frame with `params_len = param_layout.total_bytes`; `0` = ok. |

### 4.2 Guest Input Buffer Layout (`gc_input_ptr()`, Little-Endian, y-Down UVs)

| Byte Range | Size | Struct / Region | Notes |
| :--- | :--- | :--- | :--- |
| `0..24` | `24 B` | `FrameContext` | `dt_sec: f32` (`0`), `time_sec: f32` (`4`), `pts_ns: u64` (`8`), `width: u32` (`16`), `height: u32` (`20`) |
| `24..32` | `8 B` | `instance_seed: u64` | Stable `LayerInstance::instance_id` for deterministic PRNG seeding |
| `32..88` | `56 B` | `SilhouetteSummary` | See §4.3 |
| `88..2392` | `2,304 B` | `SilhouetteFrame.grid` | Row-major `[u8; 64 * 36]`, row `0` = top, soft alpha `0..=255` |
| `2392..2928` | `536 B` | `WasmTrackingInput` | See §4.4 (reserved zero-filled in M7) |
| `2928..2960` | `32 B` | `Tier1UniformHeader` | Identical to §3.1 (`opacity` is at `2944..2948`) |
| `2960..(2928 + params_len)` | variable | Packed `[[params]]` | Validated/clamped `std140` params at `2928 + slot.offset` |

### 4.3 `SilhouetteSummary` Layout (56 B, Align 8)

Relative offsets from `gc_input_ptr() + 32` (`crates/greencam-core/src/abi.rs`):

| Rel. Offset | Field | Type | Semantics |
| :--- | :--- | :--- | :--- |
| `0..4` | `valid` | `u32` | `1` when live matting silhouette is present, `0` otherwise |
| `4..8` | `coverage` | `f32` | Fraction of active cells (`alpha >= 128`), `0.0..=1.0` |
| `8..24` | `bbox_uv` | `[f32; 4]` | `[min_u, min_v, max_u, max_v]` in normalized y-down UV (`[0; 4]` if empty) |
| `24..32` | `centroid_uv` | `[f32; 2]` | Alpha-weighted `[u, v]` center of mass (`[0.5, 0.5]` if empty) |
| `32..36` | `motion_energy` | `f32` | Mean frame-to-frame L1 silhouette delta, `0.0..=1.0` |
| `36..40` | `grid_width` | `u32` | Always `64` (`SILHOUETTE_GRID_W`) |
| `40..44` | `grid_height` | `u32` | Always `36` (`SILHOUETTE_GRID_H`) |
| `44..48` | `_pad` | `u32` | Explicit alignment padding (`0`) |
| `48..56` | `pts_ns` | `u64` | Capture timestamp of the matting frame in nanoseconds |

`SilhouetteExtractor` un-pads letterbox UV rects (`LetterboxUv`) into output-preset UV space and downscales with a `2×2` box average. Both `MaskFormat::AlphaR8` and `MaskFormat::FgrAlphaRgba8` produce identical `SilhouetteFrame` output.

### 4.4 `WasmTrackingInput` Layout (536 B, Align 8, Reserved Zero-Filled in M7)

Relative offsets from `gc_input_ptr() + 2392`:

| Rel. Offset | Field | Type | Notes |
| :--- | :--- | :--- | :--- |
| `0..4` | `hand_mask` | `u32` | Bit `0` = `hands[0]`, bit `1` = `hands[1]` |
| `4..8` | `gestures` | `u32` | `GestureFlags`: `PALM_HOLD = 1<<0`, `PALM_OPEN = 1<<1`, `PINCH = 1<<2`, `FIST = 1<<3` |
| `8..16` | `pts_ns` | `u64` | Hand-tracking frame timestamp (ns) |
| `16..536` | `hands` | `[HandLandmarks; 2]` | `2 × 260 B`: `points: [Landmark3D; 21]` (`252 B`), `confidence: f32` (`4 B`), `handedness: u32` (`0 = Left`, `1 = Right`) |

### 4.5 Guest Output Buffer Layout (`gc_output_ptr()`, Little-Endian)

| Byte Range | Size | Field | Validation |
| :--- | :--- | :--- | :--- |
| `0..4` | `4 B` | `UpdateResult.magic` | Must equal `0x5255_4347` (ASCII `"GCUR"` LE) |
| `4..6` | `2 B` | `UpdateResult.abi_version` | Must equal `1` (`HOST_API_VERSION`) |
| `6..8` | `2 B` | `UpdateResult.active` | `0` skips GPU pass (`0` bytes copied); non-zero executes shader |
| `8..12` | `4 B` | `UpdateResult.uniform_len` | When `active != 0`, must be `>= 1`; aligned up to 16 B, must fit `output_cap` and `max_uniform_bytes` (`<= 65,536 B`) |
| `12..16` | `4 B` | `_pad` | Zero padding (`WASM_OUTPUT_HEADER_BYTES = 16`) |
| `16..(16 + uniform_len)` | variable | Shader uniform payload | Host zero-pads trailing bytes up to the next 16 B boundary |

### 4.6 `greencam-wasm-abi` Guest Helper Crate

First-party and community Rust guest plugins can depend on [`plugins/wasm-src/greencam-wasm-abi/`](../plugins/wasm-src/greencam-wasm-abi/src/lib.rs) (`#![no_std]`, zero external dependencies). It mirrors every host ABI struct with compile-time `size_of`/`align_of`/`offset_of` assertions and exports:

* Constants: `HOST_API_VERSION`, `UPDATE_RESULT_MAGIC`, `MAX_UNIFORM_BYTES`, `SILHOUETTE_GRID_W`, `SILHOUETTE_GRID_H`, `SILHOUETTE_GRID_LEN`, `WASM_INPUT_HEADER_BYTES` (`2_928`), `WASM_OUTPUT_HEADER_BYTES` (`16`), `TIER1_UNIFORM_HEADER_BYTES` (`32`), `TIER1_HEADER_OFFSET` (`2_928`), `PARAMS_OFFSET` (`2_960`).
* Structs: `FrameContext`, `UpdateResult`, `Handedness`, `Landmark3D`, `HandLandmarks`, `SilhouetteSummary`, `SilhouetteFrame`, `WasmTrackingInput`, `WasmUpdateInputHeader`, `Tier1UniformHeader`.
* Helpers: `write_output_header(dst, active, uniform_len)`, `read_u32_le`, `read_u64_le`, `read_f32_le`, `write_f32_le`, `write_u32_le`.

### 4.7 Interactive WGSL Shader Contracts

All Tier-2 shaders allow **`@group(0)` only** (`@group(1)` fails with `BINDING_OUTSIDE_GROUP_0`).

| `blend` Mode | Render Target & Swaps | `@group(0)` Bindings | Hardware `BlendState` |
| :--- | :--- | :--- | :--- |
| `"Additive"` | `targets[*current].srgb_view` (`LoadOp::Load`, **0 swaps**) | `0: uniform` (req), `1: cam_tex` (opt), `2: mask_tex` (opt), `3: linear_sampler` (opt). No `src_tex`. | Color `(One, One, Add)`, Alpha `(Zero, One, Add)` |
| `"SrcOver"` | `targets[*current].srgb_view` (`LoadOp::Load`, **0 swaps**) | `0: uniform` (req), `1: cam_tex` (opt), `2: mask_tex` (opt), `3: linear_sampler` (opt). No `src_tex`. | Premultiplied Color `(One, OneMinusSrcAlpha, Add)`, Alpha `(One, OneMinusSrcAlpha, Add)` |
| `"Replace"` | `targets[1 - *current].view` (`LoadOp::Clear(BLACK)`, **1 swap**) | 5-binding layout identical to Tier-1 (§3.2). | `None` (replace) |

---

## 5. Host Limits, Lifecycle States & Fault Recovery

### 5.1 Manifest & Trust-Tier Ceilings (`crates/greencam-plugin/src/manifest.rs`)

All v2.0/v2.1 packages are treated as untrusted (`trusted` is host-derived and rejected if present in TOML).

| Limit | Untrusted Ceiling (Active) | Trusted Ceiling (Reserved) |
| :--- | :--- | :--- |
| `id` length | `1..=128` ASCII `[a-z0-9_.-]` | `1..=128` |
| `icon` size | `<= 64 KiB` (`.png`/`.jpg`/`.jpeg`) | `<= 64 KiB` |
| `[[shaders]]` count | `<= 2` (`1` required for `filter`/`interactive`) | Schema max `16` |
| `[[assets]]` count | `<= 16` (`0` for `interactive` in M7) | Schema max `64` |
| Single asset size | `<= 32 MiB` | `<= 32 MiB` |
| `[[params]]` count | `<= 64` (contiguous `index` `0..len`) | `<= 64` |
| `.wasm` binary size | `8 B..=4 MiB` | `8 B..=4 MiB` (`MAX_WASM_BYTES` in `manifest.rs` / `wasm_runtime.rs`) |
| `[limits].wasmi_fuel` | `1..=150_000` | `500_000` |
| `[limits].linear_memory_bytes` | `65_536..=4_194_304` (`4 MiB`) | `8_388_608` (`8 MiB`) |
| `[limits].max_uniform_bytes` | `16..=65_536` (multiple of `16`) | `65_536` |

### 5.2 Render-Plane Ceilings (`GpuLimits`, `crates/greencam-gpu/src/limits.rs`)

| Field | Default Value | Meaning |
| :--- | :--- | :--- |
| `max_layers` | `32` | Max simultaneous layers in the compositor stack |
| `max_plugin_shaders` | `8` | Max concurrently registered plugin WGSL shaders (5 bundled, 3 slots free) |
| `max_pipelines` | `192` | Max cached render pipelines |
| `max_array_layers` | `64` | Max texture-array layers (animated GIF slices) |
| `max_array_len` | `1024` | Max constant WGSL array length |
| `max_loop_trip_bound` | `1024` | Max provable WGSL loop trip count |
| `max_texture_bytes_per_plugin` | `32 MiB` | Per-plugin GPU texture budget |
| `max_texture_bytes_process` | `256 MiB` | Process-wide plugin GPU texture budget |
| `max_uniform_bytes` | `65_536 B` | Frozen per-plugin per-frame uniform buffer ceiling |

### 5.3 Lifecycle States, Rejections & Traps

* **`PluginState` (4 frozen variants):** `Enabled`, `Disabled`, `Trapped`, `Rejected(RejectionReason)`.
* **`RejectionReason` (load-time, machine-stable `Display` prefixes):**
  * `ApiVersion` (`api_version:`) — `api_version != 1`.
  * `ShaderLint` (`shader_lint:`) — Stage A/B WGSL or binding violation (§3.4).
  * `CapabilityUnavailable` (`capability_unavailable:`) — unknown string in `requires[]`.
  * `AssetBudget` (`asset_budget:`) — exceeded count, byte, fuel, memory, or uniform ceiling.
  * `ManifestInvalid` (`manifest_invalid:`) — malformed TOML, unknown key, invalid `id`/date/version, path traversal.
  * `Tier2Unavailable` (`tier2_unavailable`) — reserved for hosts built without Tier-2 support.
  * `WasmInvalid` (`wasm_invalid:`) — invalid binary, forbidden import, missing/wrong export signature, initial memory over limit.
* **`WasmTrapReason` (runtime, zero-alloc):** `FuelExhausted`, `RuntimeTrap`, `NonZeroReturn`, `BadHeader`, `MemoryOutOfBounds`, `EmptyActiveUniforms`, `UniformOverrun`. Any trap transitions the plugin to `PluginState::Trapped` without affecting sibling layers; `PluginRegistry::reset_trapped()` (UI **`[Reset & Re-enable]`**) restores it.
* **`ShaderHealth` (GPU plane):** `Active` or `Quarantined` (third-party shaders only; built-ins are never quarantined).
* **`PluginDiagnostics`:** exposes `plugin_id`, `state`, `tier` (`Tier1Declarative` / `Tier2Wasm`), `trusted`, `trapped_count`, `uniform_overrun_count`, and `last_trap_reason` to the Studio Diagnostics panel.

---

## 6. Reference Plugins

| Plugin ID | Tier | Kind | `requires[]` | `blend` | `[[assets]]` | Source |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `tint-color` | Tier-1 | `filter` | `[]` | `Replace` | None | [`plugins/tint-color.gcplug/`](../plugins/tint-color.gcplug/manifest.toml) |
| `image-sticker` | Tier-1 | `overlay` | `[]` | `SrcOver` | PNG / GIF | [`plugins/image-sticker.gcplug/`](../plugins/image-sticker.gcplug/manifest.toml) |
| `green-backdrop` | Tier-1 | `filter` | `["matting"]` | `Replace` | None | [`plugins/green-backdrop.gcplug/`](../plugins/green-backdrop.gcplug/manifest.toml) |
| `virtual-background` | Tier-1 | `filter` | `["matting"]` | `Replace` | PNG / GIF | [`plugins/virtual-background.gcplug/`](../plugins/virtual-background.gcplug/manifest.toml) |
| `golden-aura` | Tier-2 | `interactive` | `["matting"]` | `Additive` | None | [`plugins/golden-aura.gcplug/`](../plugins/golden-aura.gcplug/manifest.toml) · [`wasm-src`](../plugins/wasm-src/golden-aura/src/lib.rs) |
| `soap-bubble-play` | Tier-2 | `interactive` | `["matting"]` | `SrcOver` | None | [`plugins/soap-bubble-play.gcplug/`](../plugins/soap-bubble-play.gcplug/manifest.toml) · [`wasm-src`](../plugins/wasm-src/soap-bubble-play/src/lib.rs) |
