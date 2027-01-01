---
type: architecture
summary: Pipeline stages, crate boundaries, host contracts, and the AM-1…AM-39 rulings that own them
status: approved
date: 2027-01-01
---

# Architecture Design Document: `greencam` Real-Time Video Processing Engine

## 1. System Overview, Priorities & Performance Targets

`greencam` is a cross-platform (Linux-first) Rust desktop application that captures live webcam video, executes a composable, multi-layer GPU-accelerated effects and AI vision pipeline, previews the result in real time, and outputs to a system virtual camera (usable by OBS, Zoom, Discord, etc.).

### Top Two Product Priorities (AM-28)

Every architectural decision in v2 is governed by two explicit priorities, in order:

1. **Top Render Performance on Low-Tier Consumer Hardware:** Smooth real-time video rendering on integrated GPUs (Intel UHD/Iris Xe, AMD Vega/RDNA iGPU, base Apple Silicon), shared-memory laptops, USB2 MJPG webcams, and machines without discrete NVIDIA GPUs.
2. **Composable Multi-Layer Plugin Effects (Including Optional Interactive AI Effects):** Every stage in the processing stack—background matting, filters, overlays, and stateful gesture/AI-driven effects (e.g., *"palm hold → palm open → spawn & throw a glowing energy orb"*)—is a composable layer that can be freely enabled, disabled, or reordered. **Pay-for-what-you-use:** optional interactive plugins are the user's choice; disabled layers and unused AI capabilities cost **0 ms** (zero GPU passes, zero AI inference, zero Wasm execution), and idle armed plugins skip GPU rendering completely so users on low-tier hardware can simply disable heavy effects.

To sustain **1080p @ 60 FPS** (raw YUV / USB3-class) or **1080p @ 30 FPS** (USB2 MJPG mainstream) within strict frame budgets on consumer hardware, `greencam` enforces three foundational rules:

1. **GPU-Resident, Single-Submitter Data Plane (AM-29):** Video frames upload to VRAM once at ingest via a single GPU submitter (the Render Thread) and stay in VRAM through color conversion, multi-layer compositing, and preview rendering.
2. **Composable, Pay-for-What-You-Use Pipeline (AM-28, AM-30, AM-31):** An ordered `Vec<Layer>` stack where every layer—including `PersonCutout` (matting), filters, batched overlays, and interactive plugins—can be toggled and reordered freely, and AI models run **only** when at least one enabled layer requires their capability.
3. **Two-Tier Extensibility (AM-32):** Simple effects are zero-overhead declarative `.gcplug` bundles (`manifest.toml` + WGSL + PNG/GIF assets). Interactive effects optionally include a `plugin.wasm` brain executed by **`wasmi`** (lightweight pure-Rust Wasm interpreter) consuming typed AI `TrackingFrame`s (landmarks, gestures, capture timestamps) from the host-owned **Inference Plane (`ort`)** and emitting `UpdateResult { active, uniforms }` to the **Render Plane (`wgpu` / WGSL)**.

---

## 2. High-Level Architecture

```text
+-------------------+      +-------------------------------------------------------+
|  Physical Webcam  |      |                 greencam Core Engine                  |
| (V4L2/AVF/MSMF)   |      |                                                       |
+---------+---------+      |  +------------------+       +----------------------+  |
          | Raw / YUV      |  | Inference Plane  |       |  Interactive Control |  |
          v                |  |  (ort / Demand-  |       |  (Opt-in wasmi, Tier |  |
+-------------------+      |  |   Driven AI)     | ----> |   2 .gcplug only)    |  |
| Mapped Staging    | ===> |  | - Matting (opt)  | Typed | - Gesture State Mach |  |
| Ring (Capture Th) |      |  | - Hands/Gestures | Track | - Physics / Timing   |  |
+-------------------+      |  +--------+---------+ Frame +----------+-----------+  |
                           |           | u8 Mask                    | active +     |
                           |           | (write_texture)            | Uniforms     |
                           |           v                            v              |
                           |  +-------------------------------------------------+  |
                           |  |    Render Plane (wgpu / WGSL, Single Submitter) |  |
                           |  |   Composable Vec<Layer> + Ping-Pong Compositor  |  |
                           |  +--------+--------------------------------+-------+  |
                           +-----------|--------------------------------|----------+
                                       | Zero-Copy Texture              | Mapped Readback Ring
                                       v                                v
                           +-----------------------+        +-----------------------+
                           | Desktop UI & Preview  |        |    Virtual Camera     |
                           | (winit + egui-wgpu)   |        | (v4l2loop / PipeWire) |
                           +-----------------------+        +-----------------------+
```

### Threading & Concurrency Model

To prevent blocking camera I/O, slow AI models, or virtual-camera sink stalls from dropping frames while eliminating cross-thread `wgpu::Queue` lock contention (AM-29), the engine uses **four core threads** (plus a background asset-decode worker) communicating via bounded channels and lock-free triple-buffer mailboxes (`crossbeam-channel` / atomic slot swaps):

| Thread | Responsibility | Cadence |
| :--- | :--- | :--- |
| **Capture Thread** | Reads raw frames from hardware camera (`nokhwa` / `v4l` / `pipewire-rs`) and decodes MJPG directly to planar YUV (`tjDecompressToYUV2`) into a writable staging slot; drops stale frames (latest-frame-wins). Never calls `wgpu::Queue::submit`. | Camera native FPS (30/60 Hz, VFR-safe) |
| **Inference Thread** | Demand-driven ONNX scheduler (`ort`): runs **only** the models required by currently enabled layers (e.g., matting, hand landmarks, gesture hints), each on its own cadence (15–30 Hz decoupled, ROI-tracked for hands). Sleeps at 0 ms when 0 layers require AI. Never calls `wgpu::Queue::submit`. | Demand-driven (0 Hz when unused; 15–30 Hz async) |
| **Render + UI Thread (Main)** | **Single GPU Submitter (AM-29):** owns `wgpu::Device`, `wgpu::Queue`, `wgpu::Surface`, and `winit` + `egui-wgpu`. Unmaps ingest staging, uploads latest AI mask (`Queue::write_texture`), runs opt-in `wasmi` `update()` for active Tier-2 plugins (under deterministic fuel cap, skipping GPU passes when `active == 0`), executes the composable `Vec<Layer>` stack + pack + readback copy in **one `CommandEncoder` and one `Queue::submit`**, calls `Device::poll(Maintain::Poll)`, and renders the preview/UI pass. | Pipeline cadence = capture arrival (AM-19); preview caps at 60 Hz and sheds to 30 Hz under gate pressure |
| **Output Thread** | Drains newly mapped slots from the readback mailbox and writes YUYV/NV12 frames to the virtual camera sink (`v4l2loopback` mmap / CMIO / MF). Never touches `wgpu::Device` or `Queue`. | Sink-paced (DQBUF / client consumption); §5 output row is its budget |
| **Asset Worker (Background)** | Decodes PNG/GIF/LUT files off the hot path and re-decodes from disk on `GpuDeviceLost` (no permanent 256 MiB CPU shadow store, AM-29). | Event-driven (plugin load / device-lost) |

Pacing rule (AM-19): the pipeline is paced by **capture arrival** — the camera's negotiated FPS is
the pipeline's cadence; 30 Hz cameras and low-light VFR drops are first-class, not edge cases. No
thread owns a fixed 60 Hz clock; preview cadence targets capture arrival capped at 60 Hz (shedding
to 30 Hz under gate pressure, `05` §2), and sinks pace themselves via their buffer queues.

**Single GPU Submitter rule (AM-29):** Supersedes AM-24's 4-submitter model and AM-16's 6th Control
Thread. Only the Render Thread calls `wgpu::Device` / `wgpu::Queue` methods — one `Queue::submit`
and one `Device::poll(Maintain::Poll)` per frame — eliminating cross-thread `wgpu_core` mutex
contention, non-deterministic submission ordering, and AM-16's broken same-thread epoch ticker.
Opt-in `wasmi` plugin execution is bounded by deterministic fuel metering (microseconds per plugin),
with an optional separate watchdog thread only if wall-clock interruption is ever enabled alongside fuel.

---

## 3. Pipeline Stages & Technical Design

### Stage 1: Capture & GPU Ingest
* **Capture:** Use `nokhwa` (cross-platform; macOS uses direct `objc2` AVFoundation bindings and needs no `nasm`, AM-37) or native `v4l` / `pipewire-rs` on Linux for lowest latency. Negotiate raw `NV12` or `YUYV` via deterministic `(resolution, fps, format)` fallback ranking (AM-33). USB bandwidth decides when raw 1080p60 is available (AM-14): raw 1080p60 is 4.15 MB/frame ≈ 249 MB/s, beyond USB2 isochronous bandwidth (24.6 MB/s), so **on a USB2 webcam the only 1080p60 mode is MJPG** — decoded via `libjpeg-turbo` **`tjDecompressToYUV2`** directly to planar YUV (3.1–4.15 MB/frame, half the bandwidth of 8.3 MB RGBA and skipping CPU YUV→RGB, AM-29), never a pure-Rust baseline decoder on the hot path. Every captured frame carries monotonic capture `pts_ns`, `FrameSeq`, and color-matrix/range flags (AM-33). Gate `nokhwa`'s default `decoding` feature explicitly: it pulls in mozjpeg, which needs `nasm` on x86, and Xcode's bundled `nasm` is too old (Homebrew nasm on macOS) — see §8.2.9.
* **Color Conversion & Mapped Staging Ring (AM-29):** The Render Thread pre-allocates a **3-slot `MAP_WRITE | COPY_SRC` ingest staging ring** and hands a writable slot to the Capture Thread (zero `StagingBelt` double-copy and zero cross-thread `wgpu::Queue` lock contention). Render unmaps the received slot, copies/binds it to its single GPU ingest buffer, and runs a **WGSL Compute Shader** (`unpack_nv12` / `unpack_yuyv`) into `camera_base` (`Rgba8Unorm`). Uploading raw YUV directly into a writable texture is unsupported in portable `wgpu` (`NV12` has no compute storage bindings and requires per-plane `TextureAspect`; `YUYV` is not a `wgpu` texture format — see §8.2.1, AM-24).
  **Range/matrix rule (AM-17, corrected by AM-33):** V4L2 and MSMF YUV deliver **limited-range (Y: `16–235`, Cb/Cr: `16–240`)** by default; **MJPEG JFIF delivers full-range (`0–255`)**; ≥720p HD sources default to BT.709 and legacy V4L2 SD to BT.601. Range and matrix ride as uniforms in the unpack *and* pack shaders (`01` §4, `04` §7) so preview and virtual-camera output match.

### Stage 2: Demand-Driven Inference Plane (Model-Agnostic, Multi-Capability AI)
Owned entirely by the `greencam` host so plugins never run heavy ML on the CPU — and **strictly demand-driven (AM-31)**: if 0 enabled layers declare a capability (including `matting`), that model sleeps at **0 ms** (no downscale readback, no ONNX run, no mask upload).
* **Runtime & Low-Tier EP Chain (AM-28, updated by AM-36):** `ort` (`2.0.0-rc.15`, ONNX Runtime `1.31`) configured with GPU and accelerated CPU Execution Providers in preference order: **TensorRT → CUDA → CoreML → DirectML → OpenVINO → XNNPACK → CPU** (plus self-built **MIGraphX/ROCm** when linked via `ORT_LIB_PATH`). CoreML uses `with_subgraphs()`, `ModelFormat = MLProgram`, static input shapes, and `CPUAndNeuralEngine` for recurrent graphs. DirectML is in maintenance mode (Windows 11 24H2+ targets Windows ML / WebGPU EP), legacy built-in OpenVINO EP is deprecated in favor of the standalone `onnxruntime-ep-openvino` plugin EP, XNNPACK requires ORT intra-op threads = `1` with `allow_spinning = "0"`, and adding `EpName::WebGpu` (`onnxruntime-ep-webgpu`) is tracked in `02` §11 `#15`. If every GPU EP fails to register, `ort` falls back to XNNPACK/CPU silently: surface `"GPU provider: none"` in the UI (§8.2.5) while **keeping the `wgpu` GPU render plane active** (AM-28).
* **Multi-Capability `VisionModel` Trait (AM-31, supersedes AM-8 single-mask signature):** Abstracts matting, hand/face landmarks, and future gesture models behind one typed `ModelOutput` contract:
  ```rust
  pub trait VisionModel: Send {
      fn id(&self) -> &str;
      fn capability(&self) -> CapabilityId;                  // Matting | Hands | Face | ...
      fn input_spec(&self) -> TensorSpec;                    // e.g., 256x256 RGB8 or ROI crop
      fn infer(&mut self, input: &[u8], layout: FrameLayout, pts_ns: u64)
          -> Result<ModelOutput, PipelineError>;
      fn reset_state(&mut self);                             // Clears recurrent tensors on resize/reconnect
  }
  pub enum ModelOutput {
      Mask { data: Vec<u8>, layout: FrameLayout, pts_ns: u64 },          // pre-allocated buffer reused
      Hands { hands: [Option<HandLandmarks>; 2], gestures: GestureFlags, pts_ns: u64 },
  }
  ```
* **Matting Strategy (Opt-in Capability `matting`, AM-36):** Bundle **no** model weights in the repo or base installer. A compact **Model Manager** (`02` §3.1–§3.2) offers 3 direct-download permissive tiers from hardcoded pinned GitHub/HuggingFace URLs (exact URLs + `sha256` digests left for M6 implementation): (1) **BiRefNet-lite** (MIT, best quality, slow, dGPU required); (3) **PP-MattingV2-STDC1** (Apache-2.0, balanced quality and speed); and (4) **PP-HumanSegV2-Lite** (Apache-2.0, acceptable quality, fast on low-tier / CPU-EP devices). Tier (2) **RVM** (GPL-3.0, good quality, fast, dGPU recommended; `mobilenetv3` also runs on iGPU/CoreML/CPU) uses **guided manual import only** (`[Go to download]` + `[Import .onnx file]`, accurate GPL-3.0 notice, attribution, no in-app download, no `.pth`). Plus `model.user_path` for custom `.onnx` files. No model runs when no active layer requests `matting`.
* **Interactive Tracking & Shared Capability Deduplication (AM-31):** If multiple plugins declare `requires: ["hands"]` (e.g., an interactive "Energy Orb" gesture effect), the Inference Plane schedules the capability **once** (supporting independent cadences and ROI tracking: palm detector until hand lock, then lightweight cropped hand landmarks) and broadcasts a typed, timestamped `TrackingFrame` (`hands`, `gestures`, `pts_ns`) so plugins can recognize gesture sequences (`PalmHold → PalmOpen`) and compute throw velocity (`Δpos / Δt`) accurately even when inference is decoupled at 15–30 Hz.
* **Model-input readback & mask upload (AM-13, corrected by AM-29 & AM-36):** Only active when at least one AI capability is enabled. Render downscales `camera_base` into a GPU `STORAGE | COPY_SRC` scratch buffer, then issues `copy_buffer_to_buffer` into a free slot of the **2-slot `MAP_READ | COPY_DST` model-input ring** (RGB8: `196,608 B` at `256²`, `786,432 B` at `512²`). If no slot is free (inference slower than render), Render **skips** the downscale + readback for that frame (AM-29). The Inference Thread assembles the tensor CPU-side (`NCHW`/`NHWC` + per-model normalization), runs `ort`, quantizes the output to `u8` (`65,536 B` `256²` / `262,144 B` `512²` / `1,048,576 B` `1024²` `R8Unorm` for 1-ch alpha models; `262,144 B` `256²` / `1,048,576 B` `512²` `Rgba8Unorm` with `R/G/B = fgr`, `A = pha` for RVM), and returns it via a pre-allocated buffer mailbox. The Render Thread uploads the mask directly via **`Queue::write_texture`** (`COPY_DST | TEXTURE_BINDING`) — no invalid `R8Unorm` compute storage write and no extra GPU submit.

### Stage 3: Two-Tier Control Plane (Declarative + Opt-In Interactive `wasmi` Plugins, AM-32)
* **Tier 1 — Declarative `.gcplug` (v2.0.0, zero Wasm cost):** Most visual filters, LUTs, color grades, background blurs, and static/animated PNG/GIF overlays ship only `manifest.toml` + `shaders/*.wgsl` + `assets/`. Uniforms flow directly from `PipelineConfig` + `dt` into the WGSL uniform buffer — **0 bytes of Wasm RAM, 0 CPU cycles**.
* **Tier 2 — Interactive `.gcplug` (v2.0 ABI frozen now; runtime lands in v2.1 / M7):** Plugins needing stateful CPU logic across frames (e.g., gesture state machines, velocity tracking, ballistic projectile physics for an Energy Orb effect) optionally include `plugin.wasm`, executed by **`wasmi`** (pure-Rust WebAssembly interpreter, MIT/Apache-2.0, tiny footprint, built-in deterministic fuel metering, zero JIT memory or macOS JIT-entitlement friction). Instantiated **only** for enabled plugins declaring `wasm = "plugin.wasm"`.
* **Interactive ABI (`FrameContext` → `UpdateResult`):**
  * `init()` once at load; `update(ctx: FrameContext, ui_params, tracking: TrackingFrame) -> UpdateResult { active: u32, uniform_len: u32 }`.
  * **Zero-cost idle pass-skipping (AM-32):** When an enabled interactive plugin is idle (e.g., waiting for `PalmHold → PalmOpen`), it returns `active = 0` and the Render Thread **skips its GPU pass completely (0 GPU bandwidth)**. When active, it outputs validated uniform bytes (≤ 65,536 B, AM-27) consumed by its WGSL pass.
* **Plugin Package Format (`.gcplug` / folder):**
  * `manifest.toml`: Declares plugin metadata, UI parameters (`sliders`, `toggles`, `choices`, `color`, `vec2`), `requires[]` AI capabilities, optional `wasm`, optional pass `scale` (`0.25 | 0.5 | 1.0`), `scope` (`All | BackgroundOnly | ForegroundOnly`), and `shaders/*.wgsl`.
  * `plugin.wasm` *(optional)*: Stateful interactive logic run in `wasmi`.
  * `shaders/*.wgsl`: Validated (`naga` + loop lint, AM-21) and compiled at plugin load time (never on the hot render loop).
  * `assets/`: Bundled PNGs, LUTs, or animated GIFs.

### Stage 4: Render Plane (Composable Multi-Layer Compositor, AM-28 & AM-30)
The Render Plane executes a **free-order, composable `Vec<Layer>` stack** (replacing the earlier chain-only DAG and `PlanRejected` validator, AM-30) over two **Ping-Pong `Rgba8Unorm` textures** (`TexA` and `TexB`), with `camera_base` and (when active) `mask` bound as **read-only source textures** on every pass.

* **Composable Layer Primitives (Every Layer Independently Toggleable & Reorderable):**
  1. **Zero-Pass Fast Path:** When 0 layers are enabled (raw camera passthrough), `unpack` feeds preview and virtual-camera `pack` directly with **0 composite passes** (AM-28).
  2. **Background / Filter Layers (Built-in or `.gcplug`):** Each pass reads the active ping-pong input plus read-only `camera_base` and `mask`, and can scope to `All`, `BackgroundOnly`, or `ForegroundOnly`. Built-in pixel-local ops (exposure/contrast/saturation/LUT) fuse into a single pass to save memory bandwidth on low-tier iGPUs; blur/glow/background-blur passes declare downscaled intermediates (`scale = 0.25 | 0.5`).
  3. **`PersonCutout` Layer (Movable):** Composites `camera_base` over the current buffer using `mask` + `MatteEdge` (with **mask-resolution 256² feather blur**, ~32× cheaper than 1080p blur, AM-28). Because `PersonCutout` is just a movable layer in `Vec<Layer>`, users can place stickers, backgrounds, or interactive Energy Orbs **behind or in front of themselves** with no DAG complexity.
  4. **Overlay & Interactive Effect Layers (PNG / Animated GIF / Additive Shaders):** Consecutive `SrcOver`/`Additive` overlay quads **batch into one render pass** (zero ping-pong swaps per sticker, AM-28). Any interactive layer returning `active == 0` is skipped at 0 GPU cost.
* **PNG & Animated GIF Engine:**
  * Decoded asynchronously on the background asset worker using the `image` and `gif` crates; never permanently duplicated in CPU RAM (re-decoded from disk on rare `GpuDeviceLost`, AM-29).
  * **PNGs** upload once to a `wgpu::Texture`; **Animated GIFs** upload to a `wgpu::Texture` 2D Array with a frame-delay table and monotonic slice selection.

### Stage 5: Preview Window & Virtual Camera Output
* **Preview Window (Zero-Copy, Engine-Owned Device, AM-29):** The desktop UI integrates **`winit` + `egui-winit` + `egui-wgpu`** directly (not `eframe`), so the engine owns `wgpu::Instance`, `Device`, `Queue`, and `Surface` and can cleanly rebuild both the surface and `egui_wgpu::Renderer` on `GpuDeviceLost`. The final composited texture binds directly via `TextureId::User` + `PaintCallback` with zero memory copies (`update_buffers()` + `forget_lifetime`, §8.1).
* **Virtual Camera Output:**
  * **Linux:** Primary target is **`v4l2loopback`** (`/dev/videoX`, written via V4L2 **mmap streaming**, not `write()`) — it is what OBS and every plain V4L2 consumer opens, and OBS's PipeWire virtual-camera support (PR #5377) was still a draft in late 2026. **PipeWire** (`MEDIA_CLASS=Video/Source`, `MEDIA_ROLE=Camera`) is the secondary sink for browser camera paths; V4L2-only apps see it only through PipeWire's `pw-v4l2` shim, so name `pw-v4l2` in the diagnostic when a V4L2 app reports no camera (§8.2.2). The device is a system prerequisite: `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1` (`exclusive_caps=1` is what makes Chrome/OBS treat it as a camera); the app never loads kernel modules — it fails with that command in the error message.
  * **macOS:** CMIO **camera extension** (Swift/ObjC system-extension code that Rust cannot own;
    needs signing, notarization, `/Applications`, admin approval). Frames cross into it as
    IOSurface-backed `CMSampleBuffer`s on the extension's **sink stream**; the extension re-sends
    them on its **source stream** for every CMIO client — §9.3 is the contract. Unsigned dev builds
    use the in-app preview, which is why the `Output` trait makes preview a first-class output
    (§8.2.8).
  * **Windows:** `MFCreateVirtualCamera(MFVirtualCameraType_SoftwareCameraSource, …)` gives a camera
    visible to Media Foundation *and* DirectShow clients, min build 22000 — but its `sourceId` is a
    **COM-registered custom media source** (machine-wide registration, admin), so shipping is app +
    registered source DLL. §9.3 is the contract; the DirectShow source filter (OBS's own route) is
    the fallback.
  * **Async Readback (Avoiding Pipeline Stalls, AM-29):** For sinks that require CPU memory (like `v4l2loopback`), run a WGSL compute shader to pack `Rgba8` $\rightarrow$ `NV12`/`YUYV` on the GPU into a single GPU-only `STORAGE | COPY_SRC` scratch buffer (cutting bandwidth by an estimated 50–62%, to be measured at M3), then issue `copy_buffer_to_buffer` into a free slot of a **mapped `MAP_READ | COPY_DST` staging ring** (`MAP_READ` cannot be combined with `STORAGE` in `wgpu`). Reading frame $N-1$ while the GPU renders frame $N$ eliminates PCIe synchronization stalls. Render drives `map_async` + `Device::poll(Maintain::Poll)` once per frame; slots follow explicit `Unmapped → CopyPending → MapPending → Mapped` transitions with a scoped `BufferView` dropped before `unmap()`.
  * **Slot ownership & mailbox reclaim (AM-26, extended by AM-29):** Separate **"published in mailbox"** (newest unconsumed frame) from **"acquired by sink"** (actively being copied/written by the Output Thread). With a **4-slot ring** (1 GPU-writing/in-flight, 1 latest-published mailbox, 1 acquired by sink, 1 free) — or 3 slots where Render skips the readback copy if no slot is free — a stalled consumer holding 1 slot never deadlocks Render, and Render may always reclaim and `unmap()` an unacquired mailbox slot when a newer frame finishes mapping. Only the Render Thread touches `wgpu::Buffer` map/unmap; the Output Thread reads only its acquired slice.
  * **DMA-BUF is a spike, not v1:** stock `wgpu` imports external DMA-BUFs (Vulkan, single-plane) but has no sound export path for a texture it allocated — see §8.2.3. Ship the async-readback path as default and put DMA-BUF behind a feature flag with its own milestone.

---

## 4. Desktop UI & Control Surface

**Recommended Toolkit:** **`winit` + `egui-winit` + `egui-wgpu`** directly (not `eframe`, AM-29), so the engine owns `wgpu::Instance`, `Device`, `Queue`, and `Surface` and can rebuild both the surface and `egui_wgpu::Renderer` cleanly on `GpuDeviceLost`. Embeds the live `wgpu::Texture` preview directly without IPC serialization overhead.

**Core UI Panels:**
* **Live Viewport:** Real-time preview (targeting capture arrival, capped at 60 FPS and shedding to 30 FPS under gate pressure) with optional overlay toggles (FPS/frame-time graph, AI landmark debug view, safe-area guides, self-view mirror toggle).
* **Composable Layer Stack Panel:** Drag-and-drop reordering, add/remove independent layer instances (`instance_id: u64`, allowing multiple instances of the same plugin at different stack positions), independent **Enable/Disable toggles** for every layer (including `PersonCutout` / matting, filters, overlays, and optional interactive plugins), opacity sliders, blend modes, mask scope (`All`/`BackgroundOnly`/`ForegroundOnly`), **live experimentation with explicit Save / Save-as-Preset / Revert** (`*` dirty indicator, never silently overwriting saved presets), and **per-layer / per-capability cost badges** (ms) so low-tier hardware users can immediately see and disable heavy layers (AM-28, AM-33, AM-35).
* **Plugin Manager (M5b, AM-35):** Install and remove `.gcplug` bundles from pinned GitHub/GitLab release tags/assets over HTTPS on a background worker (with pre-install `requires[]`/`wasm`/`sha256` confirmation, atomic `.staging/` validation, and safe hot-uninstall).
* **Dynamic Inspector:** Auto-generates sliders, dropdowns, toggles, and color pickers directly from each active plugin's `manifest.toml` (scoped per `instance_id`).
* **I/O Bar:** Source camera selector (resolution/FPS), AI Model Manager / selector (`BiRefNet-lite` / `RVM` / `PP-MattingV2-STDC1` / `PP-HumanSegV2-Lite` + active capabilities + GPU provider status, AM-36), and Virtual Camera Start/Stop toggle.

---

## 5. Latency Budget (1080p @ 60 FPS = 16.67 ms)

| Stage | Target Time | Notes |
| :--- | :--- | :--- |
| Camera Capture + Upload + YUV$\rightarrow$RGB | $\sim 1.5\text{ ms}$ | Hardware DMA + WGSL compute shader; **raw NV12/YUYV at 1080p60 requires USB3-class bandwidth** (AM-14) |
| MJPG 1080p60 decode + full-frame upload | $\le 5.0\text{ ms}$ (proposed; measured at M1) | The USB2 mainstream: MJPG is the only 1080p60 mode most installed webcams offer. libjpeg-turbo/mozjpeg decode 2–5 ms + 8.3 MB/frame upload, charged to **this row** (AM-14), never excluded from the GPU-EP budget. Printed as its own stage in the per-stage histogram; the 16.67 ms claim is conditional on camera class, which is the truth |
| AI Inference (Matting / Landmarks) | $\sim 3.0\text{--}6.0\text{ ms}$ | GPU EP (`ort`); decoupled to 30 Hz if $> 8\text{ ms}$ |
| Control — Tier-2 `wasmi` `update()` (Active Interactive Plugins) | $\sim 0.5\text{ ms}$ | 0 ms for Tier-1 declarative plugins (AM-32); opt-in `wasmi` + uniform validation run on the Render + UI Thread under deterministic fuel metering (AM-29, AM-32; supersedes AM-16 Control Thread) |
| Multi-Layer WGSL Compositing (5–10 layers) | $\sim 1.5\text{--}2.5\text{ ms}$ | Ping-pong VRAM textures, zero copies |
| Virtual Camera Packing + Async Readback | $\sim 1.0\text{ ms}$ | Pipelined 1 frame behind via ring buffer |
| **Total Active Frame Time — raw NV12/YUYV (USB3-class)** | **$\sim 7.5\text{--}11.5\text{ ms}$** | **$\sim 5+\text{ ms}$ headroom** before dropping a frame: the 11.5 ms system gate |
| **Total Active Frame Time — MJPG 1080p60 (USB2 mainstream)** | **$\sim 12.5\text{--}16.5\text{ ms}$** | **No headroom at 60 fps** (AM-25): 12.5 ms of busy time leaves 2.0 ms for inference against the 3.0–6.0 ms band, so this path **targets 30 Hz output** (33.3 ms period, ~17–21 ms headroom) |

System gate = total active frame time p95 ≤ 11.5 ms **on the raw-YUV capture path**, preserving the
≥5 ms headroom rule. **The gate is per capture class (AM-25):** the same rows with the MJPG row in
play sum to 12.5–16.5 ms, which exceeds both the 11.5 ms gate and (at the ceiling) one 60 fps
period. So 1080p60 **MJPG is ruled a 30 Hz path**, gate p95 ≤ 22 ms of a 33.3 ms period (the same
≥11 ms headroom rule). The 60 fps claim is a USB3-class claim, never a mainstream-camera claim.
Per-stage median gates are the rows above; per-stage p95 is measured and reported.

**End-to-end latency (AM-15)** — the rows above are *busy time*; they are not the number a user in a
call feels. Pipeline depth (output designed 1 frame behind, the 4-slot sink mailbox ring per AM-29,
and the sink's own buffer queue) inflates glass-to-glass to several frame periods, and no §5 row priced that until now.

| Metric | Target | Notes |
| :--- | :--- | :--- |
| Glass-to-glass latency, capture→v4l2loopback out | median ≤ **3 frame periods** (50.0 ms at 60 fps; 100.0 ms at a 30 Hz camera), p95 ≤ 4 periods | The floor is arithmetic, not a wish: output is designed 1 frame behind + ring in-flight 1 + consumer queue ⇒ **≥3 periods at the design's own depth**. Measured by frame-stamp echo (carrier: a test-mode seq watermark in the packed frame's first row, off in release; release builds pair by frame content-hash), reported at the M3 gate (spike 9.7-3), re-run M9/M10 (rows in `06-roadmap.md`, AM-34) |
| Stretch target | 2 periods (33.3 ms at 60 fps) — reachable **only** with ring depth 2 *and* the consumer queue at the v4l2loopback default (`max_buffers = 2`, cap 32, a module parameter) | Recorded as an M3 variant measurement, **not** a v2.0 gate: the 2-period target is unreachable at depth 3 with any consumer queue ≥2, so it is not promised (AM-15, AM-34) |
| Depth rules | Sink mailbox stays 4-slot non-queuing (pipelined 1 frame behind, AM-29; ingest ring is 3-slot) — the sink always takes the newest complete slot (latest-frame-wins, never a queue). v4l2loopback queue depth is consumer-side: default 2, raisable only by module parameter, recorded at M3 | Depth beyond the in-flight pair buys no latency; it hides the stall this row measures |

This budget assumes a **GPU execution provider**. Published whole-pipeline CPU numbers (Intel i7-13620H, 640×480) are MODNet@256px ≈20 FPS, RVM@ratio 0.4 (`256×192` backbone on 640×480 input) ≈25–29 FPS, BodyPix ≈10 FPS: a CPU-only fallback at 1080p60 is not reachable, so the CPU path gets its own stated target (≤256px input, ≥20 FPS) and the downscale ratio lives in configuration, not in code (§8.2.10).

**CPU-EP Inference Fallback Budget (GPU Render Plane Stays Active, AM-28)** — when no GPU ONNX
Execution Provider is available (`"GPU provider: none"`, e.g. Linux AMD/Intel without custom ORT),
**`wgpu` GPU unpack, compositing, and packing stay active** — there is no separate CPU software
compositor. Only ONNX inference runs on CPU (`XNNPACK`/CPU EP at 256 px, decoupled at 15–20 Hz),
while the GPU renders video at full camera cadence (30–60 Hz) using the latest mask. When 0 layers
require AI (`requires = []`), inference drops to **0 ms** (pay-for-what-you-use, AM-31). The table
below is the allocation for the 256 px CPU-EP inference path (validated at M-C1):

| Stage | Ceiling | Notes |
| :--- | :--- | :--- |
| Capture + Ingest | ≤ 2 ms | Mapped staging ring + GPU WGSL unpack (§8.2.1, AM-29) |
| Preprocess + Inference + Postprocess | ≤ 35 ms | Lightweight matting model (e.g. `PP-HumanSegV2-Lite`) at ≤256 px on XNNPACK/CPU EP (decoupled ~20 Hz; 0 ms when matting disabled; measured at M-C1) (§8.2.10, AM-31, AM-36) |
| Control (opt-in `wasmi` Tier-2 plugins only) | ≤ 2 ms | 0 ms for declarative Tier-1 plugins (AM-32) |
| Composite (`wgpu` GPU, low-tier optimized) | ≤ 3 ms | GPU ping-pong + mask-res feather blur + overlay batching (no CPU software compositor, AM-28) |
| Output | ≤ 2 ms | GPU pack + mapped readback ring |
| **Inference Cadence Total** | **≤ 50 ms (≥ 20 Hz mask)** | **256 px input; GPU video render continues smoothly at 30–60 Hz** |

---

## 6. Recommended Cargo Workspace Layout

```text
greencam/
├── Cargo.toml                  # Workspace root (unified MSRV 1.92, AM-32)
├── boneyard/                   # Frozen v1 JS app (fixes only; published by netlify.toml)
├── crates/
│   ├── greencam-core/          # Frame/TrackingFrame/ModelOutput/Layer types, lock-free mailboxes
│   ├── greencam-io/            # Camera capture (nokhwa/v4l) & Virtual Cam sinks (v4l2loopback/PipeWire/CMIO/MF)
│   ├── greencam-companion/     # Local HTTPS/WebRTC WHIP phone camera server, embedded webapp, and Remote Control seam
│   ├── greencam-ai/            # ort demand-driven scheduler + 4-tier Model Manager + Hands
│   ├── greencam-plugin/        # Two-tier .gcplug manifest parser + opt-in wasmi runtime (Tier 2)
│   ├── greencam-gpu/           # Single-submitter wgpu device, Vec<Layer> compositor, WGSL shaders, asset manager
│   └── greencam-ui/            # Desktop app binary (winit + egui-winit + egui-wgpu) wiring all crates
└── plugins/                    # Example first-party plugins (blur, color-grade, gif-sticker, energy-orb)
```

Dependency direction is one-way and acyclic. Under AM-29 (Single GPU Submitter), **`greencam-ai`
depends only on `greencam-core`** (no `wgpu` dependency — it consumes RGB8 slices and returns typed
`ModelOutput` byte buffers/landmarks), and **`greencam-io` depends only on `greencam-core`** on the
standard mapped-buffer path (an optional `hal-interop` feature adds the `io → gpu` edge strictly for
M9/M10b DXGI/IOSurface zero-copy spikes). Accepted edges: `greencam-ui` → {`io`, `companion`, `ai`, `plugin`,
`gpu`, `core`}; `greencam-companion` → `core`; `greencam-gpu` → `core`; `greencam-plugin` → `core`;
`greencam-ai` → `core`; `greencam-io` → `core` (plus optional `gpu` under `hal-interop` for M9/M10b
DXGI/IOSurface spikes). `greencam-core` links nothing —
not `wgpu`, `ort`, `wasmi`, a camera framework, or a display server. Platform frameworks are linked
only in `greencam-io`, split by `#[cfg(target_os)]`, and per-OS dependencies are Cargo features
(§9.6). The macOS camera extension is a Swift/ObjC target outside the workspace (§9.3; spike §9.7-1).

---

## 7. Key Risks & Mitigations

* **GPU Driver Hangs (TDR) from Plugin Shaders:** `wgpu` validates and instruments accesses, so out-of-bounds VRAM reads are caught — but that is not loop protection, and a `loop`/`while` or nested bounded loop in a third-party WGSL shader can freeze the GPU. *Mitigation:* lint **every** shader at load and reject unbounded loops (`03` §6, AM-21), keep the trust flag for wider resource ceilings, register `Device::set_device_lost_callback` to rebuild the render pipeline and `egui_wgpu::Renderer` (recovery drops frames by design — §8.2.6, §8.3), and **quarantine all active third-party plugin shaders on `GpuDeviceLost`** (transitioning them to `Disabled`/`Trapped` and requiring explicit user re-enable so a hostile shader never causes an infinite TDR reboot loop, AM-29).
* **Licensing Contamination (GPL vs. Apache-2.0):** Bundling RVM weights directly in the binary forces GPL-3.0. *Mitigation:* Keep `greencam` Apache-2.0 and bundle no model weights; the Model Manager downloads only MIT (`BiRefNet-lite`) and Apache-2.0 (`PP-MattingV2-STDC1`, `PP-HumanSegV2-Lite`) weights directly into the OS data dir, while `RVM` (GPL-3.0) uses guided manual `.onnx` import only (no in-app download; `02` §3.2, AM-36).
* **Virtual Camera Pixel Format Mismatches:** Some Linux apps reject `RGBA` on `v4l2loopback` and only accept `YUYV` or `NV12`. *Mitigation:* Perform the `RGBA` $\rightarrow$ `YUYV`/`NV12` conversion in a final WGSL compute pass before readback so the CPU never touches pixel-format conversion.
* **Licensing Contamination in the Output Layer:** The `virtualcam` crate is AGPL-3.0 and has no macOS backend; Rust OBS plugin bindings (`obs-wrapper`, GPL-2.0) have been dormant since 2022. *Mitigation:* write the v4l2loopback and CMIO backends in-house under the `Output` trait; if an OBS plugin is ever needed, hand-write the FFI (`crate-type = ["cdylib"]`, `#[repr(C)]` with compile-time size assertions, `catch_unwind` at every `extern "C"` boundary) — §8.2.7.
* **macOS multi-client buffer-queue stalls:** CMIO buffer queues on sink streams are reported to stall when a third client attaches with a different consumption cadence. *Mitigation:* drop, never queue (§3 latest-frame-wins), keep the queue depth fixed, and treat `ProducerNotConnected` as a normal state with a 2 s retry cadence (§9.5).
* **Host-side install steps are part of the product:** Linux needs the loopback module loaded, macOS needs an approved system extension, Windows needs a machine-wide COM media-source registration (and build ≥ 22000). *Mitigation:* expose each as a named `NeedsSystemInstall` state with the exact remediation string, degrade to preview, and never ask the user to run GreenCam as root/admin — use `MFVirtualCameraAccess_CurrentUser` (§9.3, §9.5).

---

## 8. Research verification pass (Dec 2026)

Every claim below was checked against upstream docs, crate metadata, or platform documentation.
Section references point at the text in this document that each finding affects. Section 8.4 is the
host-boundary research pass; the rulings that pass produced are recorded in §10.

### 8.1 Confirmed by research

* **`ort` execution providers exist for every platform this document names**: Cargo features
  `tensorrt`, `cuda`, `coreml`, `directml`, `migraphx`, `rocm`, `openvino`, `onednn`, `xnnpack`,
  `webgpu`. `ep::MIGraphX` exposes `with_fp16`, `with_int8`, `with_exhaustive_tune`,
  `with_save_model`/`with_load_model`. Registering EPs in preference order gives automatic
  per-operator fallback down to CPU — the design's EP chain is valid.
* **`pipewire` (Rust bindings, v0.10.1, MIT, MSRV 1.80) supports video streams** with the exact
  properties the design assumes: `MEDIA_CLASS = "Video/Source"`, `MEDIA_ROLE = "Camera"`,
  `MEDIA_TYPE = "Video"`, `MEDIA_CATEGORY = "Capture"`, driver-flagged stream, YUY2/I420/RGB(A)
  enum-format negotiation.
* **wgpu array textures are available** for the GIF atlas (`array_layer_count` on texture and
  view descriptors, `base_array_layer` on subresource ranges), so per-frame slice selection
  without a packed atlas is implementable.
* **egui can display an app-owned `wgpu::Texture` without a copy** through `TextureId::User` and
  `PaintCallback`; `egui_wgpu::Renderer::render` draws into a caller-owned render pass (call
  `update_buffers()` first; the pass must be `forget_lifetime`'d).

### 8.2 Corrections (applied to §§1–7; the fix text below is the record, not a to-do)

1. **§3 Stage 1 — raw YUV ingest is not implementable as written.** In wgpu, `NV12` is a
   multi-planar format that is **sample-only**: every view needs an explicit `TextureAspect`,
   `TextureFormat::sample_type` returns `None` for multi-planar + `All`, and multi-planar
   `COPY_DST`/compute writes are unsupported. **`YUYV` is not a wgpu texture format at all.**
   *Fix:* land the raw camera bytes in a `wgpu::Buffer` (`Queue::write_buffer`, or
   `copy_buffer_to_texture` into an `R8Unorm` staging texture), then unpack `YUYV`/`NV12` →
   `Rgba8Unorm` in a compute shader. The ~0.1 ms estimate stands; the staging-texture wording
   does not.
2. **§3 Stage 5 — swap the Linux output priority.** OBS consumes **v4l2loopback**, not PipeWire:
   OBS's PipeWire support is *source* (input) only, and its PipeWire virtual-camera PR (#5377)
   was still a draft as of late 2026. A `Video/Source` node is seen by browser camera paths and,
   for V4L2-only apps, only through PipeWire's `pw-v4l2` LD_PRELOAD shim. *Fix:* v4l2loopback is
   the primary sink (OBS and everything that opens `/dev/videoX`); PipeWire is the secondary sink
   for browsers. Diagnostics should name `pw-v4l2` when a V4L2-only app sees no device.
3. **§1 and §3 Stage 5 — DMA-BUF zero-copy is a spike, not a v1 feature.** wgpu has no portable
   external-memory API. `wgpu-hal` exposes **import** only
   (`texture_from_dmabuf_fd`, Vulkan, single-plane, needs `Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF`).
   Exporting a wgpu-managed texture is unsound in stock wgpu: images are optimal-layout
   suballocations with no external-image/allocation chain, and the state tracker cannot represent
   `VK_QUEUE_FAMILY_FOREIGN_EXT`. The third-party `wgpu-dmabuf` crate exports via an `ash` escape
   hatch — single plane only, no timeline semaphores, and explicit `sync_file` fencing is required
   because Mesa treats implicit sync as deprecated. *Fix:* ship the async-readback path as
   default; put DMA-BUF behind a feature flag with its own milestone.
4. **§3 Stage 2 — CoreML needs explicit configuration for recurrent models:**
   `ep::CoreML::default().with_subgraphs().with_compute_units(ComputeUnits::CPUAndNeuralEngine)`;
   without subgraphs, control-flow-heavy RVM graphs fall out of the EP.
5. **EP availability is a property of the ONNX Runtime binary, not of Cargo features.** All
   prebuilt Windows binaries ship DirectML, all macOS binaries ship CoreML, CUDA and TensorRT
   ship together, and enabling `cuda` + `webgpu` together is a compile error. `MIGraphX` is not in
   the standard prebuilt set, so AMD support implies building ONNX Runtime ourselves and pointing
   `ORT_LIB_PATH` at it. `is_available()` reports what the linked runtime was compiled with; it
   does not guarantee the EP is usable for a given model, and ort falls back to CPU silently when
   every EP fails to register — surface that as a user-visible "GPU provider: none" state.
   `ort` 2.0.0-rc.15 targets ONNX Runtime 1.31, edition 2024, **MSRV 1.92**. The pin is forced, not
   chosen (advisor research pass, Dec 2026, index.crates.io + crates.io API): no stable `ort` 2.x
   exists (`max_stable_version` is null) and the highest 1.x, 1.16.3, is **yanked**; MSRV is
   release-specific inside the RC line — rc.11/12/13 declare 1.88, rc.14/15 declare 1.92 — so every
   claim about the 1.92 floor must name `2.0.0-rc.15`. License `MIT OR Apache-2.0`; ONNX Runtime
   itself `MIT`.
6. **§7 TDR mitigation is incomplete:** bounds checking (wgpu validates and instruments accesses)
   is not loop protection. Add a WGSL lint gate at plugin load that rejects unbounded
   `loop`/`while`, register `Device::on_device_lost` recovery, and keep the trust flag.
7. **§7 licensing, verified:** MODNet weights are Apache-2.0, RVM weights are GPL-3.0 — the
   default/optional split in §7 is correct *(default choice superseded by **AM-36**: no bundled weights; Model Manager downloads BiRefNet-lite MIT, PP-MattingV2-STDC1 Apache-2.0, PP-HumanSegV2-Lite Apache-2.0; RVM GPL-3.0 is guided manual `.onnx` import only)*. Also avoid the `virtualcam` crate (AGPL-3.0; Windows
   Media Foundation + Linux v4l2loopback, **no macOS backend**), and treat Rust OBS plugin
   bindings as absent: `obs-wrapper` (GPL-2.0, last release 2022) is dormant, so any OBS plugin is
   hand-written FFI — `crate-type = ["cdylib"]`, `#[repr(C)]` structs with compile-time size
   assertions, and `catch_unwind` at every `extern "C"` boundary.
8. **§3 Stage 5 macOS cost is higher than the table implies.** DAL plug-ins are dead (deprecated
   macOS 12.3, removed by 13/14; Chrome 145 stopped enumerating them). A CMIO Camera Extension
   requires codesigning + notarization, the app in `/Applications`, the
   `com.apple.developer.system-extension.install` entitlement, System Extension + App Groups
   capabilities, admin approval in System Settings, and Swift/ObjC extension code (Rust cannot own
   that target). *Consequence for the plan:* the macOS virtual camera cannot run in CI or in an
   unsigned dev build, so the `Output` trait must make preview (and optionally Syphon via
   `syphon-rs`, which needs a main-thread `NSRunLoop` and a full Xcode for its `vendored` feature)
   a first-class substitute during development.
9. **§3 Stage 1 capture:** `nokhwa`'s default `decoding` feature pulls in mozjpeg, which needs
   `nasm` on x86 — Xcode's bundled nasm is too old, so macOS builds need Homebrew nasm. Gate
   `decoding` explicitly when the plan is to request raw NV12/YUYV.
10. **§5 latency budget is a GPU-EP budget.** Published whole-pipeline CPU numbers (i7-13620H,
    640×480): MODNet@256 ≈20 FPS, RVM@ratio 0.4 (`256×192` backbone on 640×480 input) ≈25–29 FPS, BodyPix ≈10 FPS. A CPU-only fallback
    at 1080p60 is not achievable; state an explicit CPU-fallback target (e.g. 256px input,
    ≥20 FPS) and put the downscale ratio in configuration, not in code.

### 8.3 Open risks research did not settle

* 1080p60 end-to-end on Apple Silicon through the CoreML EP is unmeasured; the 3–6 ms inference
  budget is extrapolated from NVIDIA numbers.
* Cost of per-frame Wasm → uniform serialization at 60 Hz across many plugins (fuel accounting,
  memory copies in/out of the Wasm linear memory).
* Frame handoff into the macOS camera extension (shared memory vs IOSurface) has no Rust
  precedent to copy.
* `wgpu`-side plugin shader validation is static only; a hostile shader can still cost a device
  reset, and device-lost recovery drops frames by design.

### 8.4 Host-boundary research (2026-12-09), what §9 rests on

| Claim | Source checked | Outcome |
| :--- | :--- | :--- |
| `MFCreateVirtualCamera` creates a system-registered camera; only `MFVirtualCameraType_SoftwareCameraSource` is supported; `sourceId` is a registered COM media source (CLSID string); min Windows build 22000; `mfvirtualcamera.h` / `mfsensorgroup.lib` / `.dll`; the pipeline appends "Windows Virtual Camera" to the friendly name; `AllUsers` access requires admin; non-admin `categories` are restricted to the KSCATEGORY camera set; same parameters re-open the same camera | Microsoft Learn (API + MF virtual camera overview) | Confirmed |
| The creating app and the media source handshake via `IMFCameraSyncObject`; `IMFVirtualCamera::Start/Stop/Remove/Shutdown`; `E_ACCESSDENIED` when camera privacy denies access | Microsoft Learn | Confirmed |
| `MFCreateDXGISurfaceBuffer` accepts `IID_ID3D11Texture2D`/`IID_ID3D12Resource` and returns an `IMFMediaBuffer` (`IMFDXGIBuffer`, `IMF2DBuffer2`), enabling zero-copy MF frames from GPU memory | Microsoft Learn | Confirmed API; frame-server acceptance for a software camera source → spike §9.7-2 |
| windows-rs exposes `MFCreateVirtualCamera`, `IMFVirtualCamera`, `IMFCameraSyncObject`, `MFCreateDXGISurfaceBuffer`; no working Rust virtual-camera implementation found in the windows-rs ecosystem | docs.rs / windows-docs-rs, GitHub search | Confirmed bindings; repo gap → spike §9.7-2 |
| macOS camera extensions expose a **source** stream (what clients open) and a **sink** stream (what the app writes); the app writes `CMSampleBuffer`s and the extension forwards them | Apple WWDC22 session **10022** "Create camera extensions with Core Media I/O" and the documentation article "Creating a camera extension with Core Media I/O" (advisor research pass, Dec 2026; the session number an earlier draft cited does not resolve) | Confirmed |
| Producer side: find the device by `kCMIODevicePropertyDeviceUID`, copy the queue with `CMIOStreamCopyBufferQueue`, enqueue with `CMSimpleQueueEnqueue`; the extension re-sends the same IOSurface on the source stream with no pixel copy | Three independent shipping CMIO sink implementations (SimulatorCamera architecture doc, BlackHole-2ch, ScreenDecimated `CMSink.m`) | Confirmed — mechanism is public and reproduced, not reverse-engineered guesswork |
| XPC/Mach-service is not the frame path for a plain producer app (extension is sandboxed, runs as `_cmiodalassistants`; source/sink streams are the supported route) | Camera-extension developer threads quoting OBS's implementation notes | Confirmed as the rejected path (§9.3) |
| Swift/ObjC bindings exist for the needed Apple types: `objc2-core-video` (incl. `CVMetalTextureCache`, `CVPixelBuffer`↔IOSurface interop), `objc2-core-media`, `objc2-io-surface`; `apple-cf-rs` ships `cm`, `cv`, `iosurface` | docs.rs + zed-industries/apple-cf-rs | Confirmed |
| CoreMediaIO's C API is **not** bound by objc2 (`core-media-io`, `core-media-io-binder` absent from docs.rs; no `cmio` module in apple-cf-rs) → CMIO calls are bindgen/manual territory | docs.rs (404), apple-cf-rs module list | Confirmed gap; §9.6 rule for bindgen |
| PipeWire is Linux-only | pipewire.org | Confirmed → PipeWire cannot be the portability abstraction (§9.4) |
| GStreamer covers portable *inputs* (`v4l2src`, `avfvideosrc`, `ksvideosrc`, `mfvideosrc`, the last two requiring a custom Windows install) but has no virtual-camera sink; plugins LGPL/GPL | GStreamer 1.24 release notes, Windows capture plugin docs, user reports | Confirmed → rejected as the boundary (§9.4) |
| NDI SDK runs on Windows/macOS/Linux; `grafton-ndi` 3.0 needs Rust 1.88, loads the SDK at runtime (no SDK at build time) | grafton-ndi README + crates.io metadata | Confirmed → `SinkKind::Bridge`, proprietary-SDK caveat (§9.4) |
| wgpu can import OS-native textures (`Device::create_texture_from_hal`, `as_hal` accessors, `wgpu_core`-only, unsafe); wgpu-native's C API exposes no external-memory import at all | wgpu docs, gfx-rs/wgpu-native issue #621 | Confirmed → §9.1 rule 3 |
| Win32 camera access today is one global "let desktop apps access your camera" toggle; per-app prompts and revoke for desktop apps appear in Windows 11 Insider Experimental builds (26340.x, Aug 2026) | Microsoft Learn (CAM/ConsentStore), Windows Latest 2026-08-19 | Forward-looking Insider feature: recorded as such in §9.2, not assumed in UI copy |
| Syphon shares IOSurface-backed frames app-to-app only; it is not a camera device, so browsers and conferencing clients never see it | Syphon docs (no camera-bridge claim), §8.2.8 | Confirmed by absence → bridge only, never the boundary (§9.4) |

Corrections applied from this pass: §2's webcam node was labeled "(V4L2 / PipeWire)" — capture is
V4L2/AVFoundation/MSMF, PipeWire is a Linux-only input; §3 Stage 5's macOS line said "CoreMediaIO
plugin" (DAL plug-ins are deprecated — the camera extension is the only route) and its Windows line
said "Media Foundation / Virtual Camera driver" with no mention of the COM media-source registration
or the 22000 floor; the `Output` trait name used in §7 and §8.2.8 is kept as-is rather than renaming
it mid-document. §8.2.8's conclusion (preview first-class) is strengthened, not changed: on all three
OSes the preview is the only sink with no install, approval, or registration step.

---

## 9. Host boundary — the portability layer

Goal: one codebase builds and runs on Linux, macOS and Windows, with the hot path identical on all
three. The design answer is a **single OS-facing seam** plus a per-OS frame handoff. PipeWire is a
Linux backend behind that seam (it is a Linux-only project, per pipewire.org); it is never the
abstraction itself.

### 9.1 The seam

`greencam-io` owns the only OS-facing types in the workspace. Everything above it — `core`, `ai`,
`gpu`, `plugin`, `ui` — compiles with no `#[cfg(target_os)]` and no platform framework in its
dependency graph.

```rust
// The traits are declared in greencam-core (no OS types in their signatures) and implemented
// per OS in greencam-io. Signatures sketch the contract; field/param detail lands with the code.
pub trait Capture: Send {
    /// Enumerate, open, then pull frames via deterministic (res, fps, format) fallback ranking
    /// (AM-33). `poll` is latest-frame-wins: it never blocks, fills a Render-owned writable staging
    /// slot (AM-29), and hands back frame metadata + capture timestamp (`pts_ns`, AM-33).
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError>;
    fn poll(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError>;
    /// Permission state is queryable before opening, so the UI can prompt deliberately.
    fn permission(&self) -> PermissionState;
}

/// Metadata returned with each captured frame (AM-29, AM-33); bytes live in the Render-owned
/// 3-slot `MAP_WRITE | COPY_SRC` staging ring (no `wgpu` calls on the Capture Thread).
pub struct CapturedMeta {
    pub seq: FrameSeq,
    pub pts_ns: u64,
    pub layout: FrameLayout,
    pub color: YuvColorSpace, // range (limited 16-235 vs full 0-255) + matrix (BT.709 vs BT.601)
}

/// Core output payload (AM-29, AM-33): either a mapped CPU byte slice from the 4-slot readback
/// mailbox (standard path) or an optional HAL-interop handle behind feature `hal-interop`.
pub struct OutputFrame<'a> {
    pub seq: FrameSeq,
    pub pts_ns: u64,
    pub layout: FrameLayout,
    pub bytes: &'a [u8],
}

pub trait Output: Send {
    /// Preview | VirtualCamera | Bridge — the in-app preview is a sink like any other.
    fn kind(&self) -> SinkKind;
    /// Ready | PermissionDenied (denied_by: policy | tcc | consent | portal) | NeedsSystemInstall
    /// | DeviceBusy | DeviceLost | ProducerNotConnected | GpuDeviceLost (§9.5, AM-9).
    fn state(&self) -> SinkState;
    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError>;
    /// Output-thread handoff on an acquired mailbox slot: no allocation, drops if behind (AM-29).
    fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError>;
}
```

Five rules make the seam real rather than decorative:

1. A type naming an OS object (`CMSampleBuffer`, `ID3D12Resource`, a V4L2 buffer index) may appear
   **only** inside a `greencam-io` backend module. Under AM-29 (Single GPU Submitter), standard
   capture and sink backends never touch `wgpu::Device`/`Queue`: Capture writes raw/YUV bytes into a
   Render-owned `MAP_WRITE | COPY_SRC` staging slot (`CapturedMeta`), Render unpacks into
   `camera_base` (`Rgba8Unorm`), and Output drains acquired slices from the readback mailbox
   (`OutputFrame`). Zero-copy HAL interop (`io → gpu` under feature `hal-interop`) is used only by
   the macOS IOSurface / Windows DXGI spikes (M9/M10).
2. The in-app preview is a `SinkKind::Preview`, not a special case. It is the only sink with no
   install, signing, registration, or permission step — so it is always the degradation target.
   M10's macOS popup is a presentation mode of that preview, not a system camera; a Window Capture
   or Screen Sharing consumer may still require its own Screen Recording permission.
3. OS-to-GPU interop uses `wgpu::Device::as_hal` / `Texture::as_hal` / `Device::create_texture_from_hal`
   as the **only** escape hatch, and only inside `greencam-io` and the `gpu` interop module. These
   are `wgpu_core`-only APIs, unsafe, and a backend mismatch is an error (`HostError::BackendMismatch`),
   never a fallback.
4. OS failures arrive as named states (§9.5), never as raw `io::Error`, and panics never cross the
   seam (`catch_unwind` at every entry point, same rule as the plugin FFI).
5. Installation/approval/registration is an explicit, user-visible state on the sink — the app never
   pretends a virtual camera exists.

### 9.2 Input side per OS

| | Linux | macOS | Windows |
| :--- | :--- | :--- | :--- |
| Mechanism | V4L2 (mmap streaming) | AVFoundation / Core Media I/O device graph | Media Foundation capture engine (`IMFSourceReader`) |
| Rust path | `nokhwa` `input-native`, or `v4l` directly | direct AVFoundation bindings (`objc2-av-foundation`, `objc2-core-media`, `objc2-core-video`); no `nokhwa` on macOS (AM-37) | direct Media Foundation bindings (`windows = "0.62"`, `IMFSourceReader` async callback); no `nokhwa` on Windows (AM-38) |
| Native formats at ingest | `YUYV`, `NV12`, `MJPG` | `420v`, `420f` (other subtypes, incl. MJPG, converted by AVFoundation; AM-37) | `NV12`, `YUY2`, `RGB32`, `MJPG` |
| Permission gate | device node access (`video` group); camera portal for sandboxed apps | TCC: `NSCameraUsageDescription`, prompt on **open**, not on enumerate | Capability Access Manager: today one global "let desktop apps access the camera" toggle for Win32; Windows 11 Insider builds 26340.x add per-app prompts for desktop apps |
| Hot-plug reality | device disappears → node gone | Continuity Camera / sidecar devices enumerate, then disconnect mid-session | device-change notifications, `IMFSourceReader` fails on unplug |

Ingest rule from §8.2.1 applies everywhere: raw bytes land in a `wgpu::Buffer` and unpack to
`Rgba8Unorm` in compute — no OS gives us a writable YUV texture.

### 9.3 Output side per OS

| | Linux | macOS | Windows |
| :--- | :--- | :--- | :--- |
| Virtual camera | **v4l2loopback** `/dev/videoN`, V4L2 **mmap** streaming | **CMIO Camera Extension** (system extension, out of process) | **Media Foundation virtual camera** (`MFCreateVirtualCamera`) |
| Frame entry point | `V4L2_BUF_TYPE_VIDEO_OUTPUT` ring: `QUERYCAP` → `S_FMT` → `S_PARM` → `REQBUFS` → `QUERYBUF`+`mmap` → `QBUF` → `STREAMON`, then DQBUF/QBUF per frame | extension's **sink stream**: producer finds the device by `kCMIODevicePropertyDeviceUID`, copies the queue with `CMIOStreamCopyBufferQueue`, enqueues `CMSampleBuffer`s with `CMSimpleQueueEnqueue`; the extension re-sends them on its **source stream** for Zoom/Teams/OBS/browsers | `IMFVirtualCamera` created with `MFVirtualCameraType_SoftwareCameraSource`, a `sourceId` = CLSID of a **COM-registered media source**, `MFVirtualCameraLifetime::{Session,System}`, `MFVirtualCameraAccess::{CurrentUser,AllUsers}` (AllUsers needs admin); then `Start`/`Stop`/`Remove`. Min Windows build 22000; `mfsensorgroup.dll` |
| Registration/install | `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1` (system prerequisite; the app never loads modules) | codesign + notarize, app in `/Applications`, `com.apple.developer.system-extension.install` entitlement, System Extension + App Groups, admin approval; extension is sandboxed and runs as `_cmiodalassistants` | media-source DLL registered machine-wide (`regsvr32` → HKLM, admin) because the frame server loads it from other processes. The pipeline appends "Windows Virtual Camera" to the `friendlyName` we pass; a non-admin caller's `categories` must be a subset of `KSCATEGORY_VIDEO_CAMERA`/`VIDEO`/`CAPTURE`/`SENSOR_CAMERA`; calling with the same parameters re-opens the same camera, `Remove` deletes it |
| Consumer reach | OBS + everything opening `/dev/videoX`; browsers also via PipeWire's `pw-v4l2` | every AVFoundation/CMIO client (Zoom, Teams, OBS, Chrome, Safari, FaceTime) | Media Foundation **and** DirectShow consumers (frame server), plus Windows Camera app and browser ImageCapture |
| Rust path | `v4l2` ioctls via `libc`/`nix` in `greencam-io` | Swift/ObjC extension target (Rust cannot own it) + CoreMediaIO C API via bindgen/`apple-cf-rs` | `windows` crate: `Win32::Media::MediaFoundation::{MFCreateVirtualCamera, IMFVirtualCamera, IMFCameraSyncObject, MFCreateDXGISurfaceBuffer}` + COM impls of `IMFMediaSource`/`IMFActivate` |
| Zero-copy frame sharing | readback ring (mapped `wgpu::Buffer`) → WGSL-packed YUYV/NV12 → `mmap` pages; DMA-BUF stays a spike (§8.2.3) | **IOSurface**: `CVMetalTextureCacheCreateTextureFromImage` turns the wgpu Metal texture into a `CVImageBuffer`, CoreMediaIO carries the IOSurface across the process boundary — three shipping projects report no pixel copy on this path | **DXGI surface**: `MFCreateDXGISurfaceBuffer(IID_ID3D12Resource, tex, subresource, bottom_up)` → `IMFMediaBuffer` (`IMFDXGIBuffer`/`IMF2DBuffer2`); accepted by the frame server for a software camera source is a spike, not an assumption |
| CPU fallback | the same mapped ring (§3 Stage 5) | `CVPixelBuffer` from IOSurface (`CVPixelBufferCreateWithIOSurface`) filled by the readback ring | `MFCreate2DMediaBuffer` NV12 filled by the readback ring |

Fallback ladder on every OS: **virtual camera → preview → "no output" with a remediation string**.
For unsigned and ad-hoc-signed macOS development builds, M10 provides a normal popup preview window
fed by the GPU-resident compositor; it is not a system virtual camera and does not publish a fake
`ActiveSink`. The signed/notarized CMIO Camera Extension remains **M10b**. macOS also needs a
placeholder frame on the source stream when no producer is feeding it, so the device never shows
black-and-dead in a client's camera picker. The **extension target produces that placeholder itself**
(AM-24): it owns the source stream, so it enqueues its own frame when the sink stream has been quiet
past a set interval — `greencam-io` never injects frames into the extension.

### 9.4 No, not these

Evaluated and rejected as *the* boundary, with reasons:

* **PipeWire** — Linux only. Secondary Linux sink (§8.2.2), cannot carry the abstraction.
* **GStreamer** — portable *inputs* (`v4l2src`, `avfvideosrc`, `ksvideosrc`/`mfvideosrc`, the last
  two needing a custom Windows install) but **no virtual-camera sink**; its plugins are LGPL/GPL and
  the runtime is a heavy install, against an Apache-2.0 core.
* **`virtualcam` crate** — AGPL-3.0, Windows + Linux v4l2, no macOS backend (§8.2.7).
* **NDI** — genuinely cross-OS (SDK for Windows/macOS/Linux; `grafton-ndi` 3.0, Rust 1.88,
  runtime-loaded, no SDK at build time) and a good *bridge* for multi-machine and OBS-adjacent
  workflows, but the SDK is royalty-free **proprietary** with product restrictions, and browsers and
  conferencing apps do not see an NDI source. It is `SinkKind::Bridge` behind a feature flag, not a
  boundary.
* **Syphon** — macOS-only app-to-app sharing, needs a main-thread `NSRunLoop` and full Xcode for the
  `vendored` feature (§8.2.8). `SinkKind::Bridge`, macOS only.

### 9.5 Named host states

The UI's I/O bar reports these; the pipeline treats them as recoverable, never as panics.

| State | Linux | macOS | Windows |
| :--- | :--- | :--- | :--- |
| `Ready` | sink open and streaming | sink stream accepting frames | MF virtual camera started |
| `PermissionDenied` | node perms / portal denied | TCC denied (camera) | consent denied → `E_ACCESSDENIED`, also from `MFCreateVirtualCamera` |
| `NeedsSystemInstall` | loopback module absent | extension not approved | media source not registered; pre-22000 OS |
| `DeviceBusy` | `EBUSY` | device in another process | source already acquired |
| `DeviceLost` | node vanished | Continuity Camera/sidecar disconnected | device-change / unplug |
| `ProducerNotConnected` | — | sink stream not yet found (retry ~2 s cadence, app may start before the user approves the extension) | camera not `Start`ed |
| `GpuDeviceLost` | `wgpu::DeviceLost` on all OS: rebuild pipelines, drop frames by design (§8.2.6) | | |

AM-9 names the two vocabularies: the UI-facing `SinkState` is exactly the seven names in this table
(`Ready` … `GpuDeviceLost`); the seam-facing `HostError` is `PermissionDenied`, `NeedsSystemInstall`,
`DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `BackendMismatch`, `GpuDeviceLost`.
`HostError::BackendMismatch` — a build/config feature-selection failure, the §8.2.6 HAL mismatch —
surfaces in the UI as `SinkState::NeedsSystemInstall` with a remediation naming the correct build;
it is never its own UI state.

Rules: map every OS error into this set at the seam; the remediation string carries the exact
command/entitlement (`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`, "register the media
source"); no hot-loop retry — back off on a timer; degrade to preview; never ask the user to run the
app as root/admin, and use `MFVirtualCameraAccess_CurrentUser` by default.

macOS has **three** camera surfaces, and a remediation string must name the one that actually holds
the control (advisor research pass, Dec 2026): (a) the app's own camera access (TCC) — `System
Settings` › Privacy & Security › Camera on macOS 13+, `Security & Privacy` › Privacy › Camera on
macOS 12 and earlier; (b) the **one-time Allow** when a newly installed camera extension is first
loaded — the blocked-extension prompt answered inside `Privacy & Security` by an admin, which offers
that button only for a Developer ID-signed, notarized app living in `/Applications`; (c) the
**persistent enable toggle** after approval — `General` › `Login Items & Extensions` › **Camera
Extensions**. Naming only (a) leaves the user in a pane with no toggle; naming only (b) leaves the
extension approved but switched off.

### 9.6 Portability engineering rules

* `#[cfg(target_os)]` lives in `greencam-io` only, one module per OS backend; the rest of the
  workspace is OS-blind. The rule covers every platform predicate (`unix`, `windows`,
  `target_family`), with a reviewed allowlist (AM-37). Per-OS dependencies are Cargo features, so a Linux build never links
  `windows`, and a Windows build never links `objc2-*`.
* Targets: `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`,
  `x86_64-pc-windows-msvc`. **Unified workspace MSRV: Rust 1.92 (AM-32, supersedes per-crate
  1.88/1.92 split):** `greencam` ships as a single desktop application binary whose `ort 2.0.0-rc.15`
  and `egui 0.35` dependencies already require 1.92, and swapping `wasmtime 36.0.24` for `wasmi`
  removes the contrived 1.88 plugin pin. Keep `rust-version = "1.92"` once in the workspace root
  `Cargo.toml` (pin `egui = 0.35` so 0.36+'s 1.95 bump is opt-in, and re-verify `ort = 2.0.0-rc.15`
  at M0).
* Toolchain by OS: Linux — libc/ioctl only, no frameworks; macOS — full Xcode for the extension
  target, Homebrew `nasm` for nokhwa's `decoding` feature (§8.2.9; *not needed on macOS since AM-37 drops `nokhwa` there*), codesign/notarize in the release
  script; Windows — MSVC, the `windows` crate (MIT/Apache-2.0), `libclang` if bindgen is used.
* `unsafe` at the seam: every `as_hal`/ioctl/COM call site gets a `// SAFETY:` line, per the
  AGENTS.md boundary; COM objects are `#[repr(C)]` with compile-time size assertions and
  `catch_unwind` at every `extern "C"`/COM entry.
* Headless testing: a `MockCapture` backend feeds synthetic frames through the same traits, so
  pipeline logic is testable on any OS; every hardware test is `#[ignore]` with its setup command in
  the comment (§9.3 column 3). Per-OS gate scripts run the AGENTS.md gates on each platform — CI here
  is only the `docs-status` status writer, so an unrun gate is a reported gap, not a pass.

### 9.7 Spikes to settle the seam (measured numbers, written conclusions)

1. **macOS**: wgpu Metal texture → IOSurface → `CMSampleBuffer` → sink stream → frames visible in
   Zoom and OBS. Accept: 1080p60 sustained, per-frame p95, and proof of no pixel copy (instruments:
   no per-frame `CVPixelBufferLockBaseAddress`). **Owned by M10b; the M10 preview window does not
   settle this spike.**
2. **Windows**: `MFCreateVirtualCamera` + registered COM media source, `CurrentUser` access,
   1080p60 in the Camera app, OBS, Edge. Accept: end-to-end capture→camera latency, and whether the
   frame server accepts a `MFCreateDXGISurfaceBuffer` (GPU) buffer or forces the 2D CPU path.
   *Wave D status note (2026-12-27):* the 2D CPU `MFCreate2DMediaBuffer` seqlock ring baseline
   shipped (`vcam_shm.rs`, `greencam_media_source.dll`, `MfVirtualCameraOutput`); `hal-interop`
   DXGI remains an optional follow-up. Live elevated `.msi` Frame Server verification and
   `mf_virtual_camera_1080p60` remain pending (see
   [`modules/m8-m9-for-windows-11/results.md`](modules/m8-m9-for-windows-11/results.md)).
3. **Linux**: v4l2loopback mmap write, YUYV 1080p60, consumed by OBS **and** Chrome (the
   `exclusive_caps=1` check).
   **Conclusion — spike 9.7-3 (M3, measured 2026-12-18, real hardware):** v4l2loopback 7.3.9,
   `exclusive_caps=1`, `max_buffers=2`. The production `V4l2LoopbackOutput` sink negotiated YUYV
   1920×1080 unconditionally (`bytesperline=3840`, AM-24) and streamed 300 frames (~5 s at 60 fps)
   with `frames_submitted=300`, `dropped_frames=0`, state `Ready`; a sustained 30 s run added 1800
   frames, 0 drops. PCIe packed/RGBA byte ratio **0.500** (50% reduction; NV12 reference 0.375 /
   62.5%). Manual verdict: an OBS Video Capture Device source **and** a Chrome getUserMedia page
   (Zen) both showed live scrolling color bars while streaming, and the node is visible to readers
   **only** while a producer streams — OUTPUT-only caps when idle, CAPTURE-only when streaming — so
   the `exclusive_caps=1` check passes.
4. **Seam honesty**: the same render thread and the same pipeline code drive preview on all three OS
   with no `#[cfg]` outside `greencam-io`. *M8 note (AM-37):* `cfg_scan_only_greencam_io` scans
   every platform predicate (`cfg(target_os`, `cfg(unix`, `cfg(windows`, their `not(...)` forms,
   `target_family`) and `[target.'cfg(` tables in `Cargo.toml` outside `greencam-io`, with a reviewed
   `(path, reason)` allowlist (`m8-for-macos/spec.md` §10).
5. Deferred: DMA-BUF export (§8.2.3), NDI bridge.

### 9.8 Open risks from this pass

* Multi-client CMIO behaviour: buffer-queue stalls reported when a third client attaches with a
  different consumption cadence — our design must drop, not queue (§3 latest-frame-wins).
* Windows requires an installer step (HKLM COM registration) and admin for machine-wide cameras;
  per-app Win32 camera prompts are landing in Windows 11 Insider builds, so first-run UX changes.
* wgpu has no stable external-memory export API (import-only via `as_hal`/`create_texture_from_hal`,
  wgpu-native exposes no external import at all); every OS handoff is hand-built interop.
* NDI licensing and the runtime-install requirement for a bridge sink.

### 9.9 Sources checked in this pass

Microsoft Learn: `MFCreateVirtualCamera`, `mfvirtualcamera.h` (`IMFVirtualCamera`,
`IMFCameraSyncObject`), `MFCreateDXGISurfaceBuffer`, image-stride/2D-buffer docs. windows-rs API
docs for `MFCreateVirtualCamera` / `IMFVirtualCamera`. Apple: "Creating a camera extension with
Core Media I/O", WWDC22 camera-extension session, Developer Forums (Mach-service naming under an App
Group, sink→source buffering with multiple clients, IOSurface to a camera system extension). objc2
`objc2-core-video` feature surface (`CVMetalTextureCache`, `CVPixelBuffer` + IOSurface interop),
zed-industries `apple-cf-rs` (`cm`, `cv`, `iosurface`). wgpu docs for `as_hal`, wgpu-native issue
#621. grafton-ndi README platform matrix, GStreamer `winks`/`ksvideosrc` docs and `avfvideosrc`
usage, pipewire.org, Wikipedia NDI. Shipping CMIO sink-stream designs (OBS pattern as documented by
independent projects feeding `CMIOStreamCopyBufferQueue` + `CMSimpleQueueEnqueue`).

---

## 10. Contract rulings (AM-1 … AM-39)

The design docs in `docs/design/` implement these rulings. A ruling is the record of *what was
frozen and where it is consumed*; re-opening one needs a new challenge entry in
`docs/design/00-component-map.md`, not an edit to this table. Numbers below are §5 rows or
measurements, never new thresholds; AM-15, AM-25 and AM-27 therefore write their number
into §5 (a gate row, a target row, a ceiling) and §10 only quotes it. AM-1 … AM-12 closed the wave-2 contract reviews; AM-13 … AM-27
are the lead's rulings on the 2026-12-11 architecture review (PR #22) and its audit (C10 … C18);
**AM-28 … AM-35** are the 2026-12-14 Principal Architecture review and product-direction rulings
(C19 … C26): two top priorities (low-tier hardware render optimization + composable multi-layer
plugins), interactive AI plugin readiness (Energy Orb class), free-order composable `Vec<Layer>`,
demand-driven multi-capability inference, single GPU submitter, real-time video correctness fixes,
framework-first roadmap re-sequencing, and live layer experimentation + Plugin Manager (`M5b`).
**AM-37** records the 2026-12-26 M8 macOS decisions (`modules/m8-for-macos/README.md` D1, D6, D7,
H1, H2). **AM-38** records the 2026-12-27 M8 + M9 Windows 11 decisions
(`modules/m8-m9-for-windows-11/README.md` W1–W4). **AM-39** records the approved 2026-12-28 M10
preview-window and M10b CMIO sequencing decisions (`modules/m10-macos-preview-window/design.md`).

| Ruling | What it froze | Consumed by |
| :--- | :--- | :--- |
| AM-1 | `GpuFrame`, `IngestContext` (device + queue + pre-sized staging, built once) and `MaskHandle` live in `greencam-gpu`; `greencam-core` is OS-blind **and** GPU-blind (`FrameFormat`, `FrameLayout`, geometry only). `greencam-io` links wgpu and calls `device`/`queue` for ingest and readback but never owns the `Device`; the new edge `io → gpu` is acyclic and `gpu` links no platform framework. *(Superseded in part by **AM-29** & **AM-31**: `IngestContext` and `MaskHandle` are removed; standard `io` uses mapped slices with `io → gpu` gated behind optional `hal-interop` for M9/M10.)* | `00` §2–§3 sketches, `01` §2, `04` §2 |
| AM-2 | `SinkState` is exactly the seven §9.5 names; policy denial reports as `PermissionDenied` with a machine-readable `denied_by` detail (`policy` \| `tcc` \| `consent` \| `portal`). JPEG/MJPEG CPU decode is charged to the CPU-fallback row only, and the chosen decode mode is printed in diagnostics. `kCVPixelFormatType_24RGB` and `24BGR` are both accepted ingest formats with the byte order recorded per device *(macOS `Fmt24` not implemented: AM-37)*. PipeWire Video/Source + `pw-v4l2` is a second Linux `Output` backend inside `greencam-io` `backend-linux` (`SinkKind::VirtualCamera`, named `pipewire`), not a new plane. DirectShow stays unspecified until spike §9.7-2 reports numbers. *(MJPEG "CPU row only" clause superseded by **AM-14** & **AM-25**.)* | `01` §5–§6, `05` §5 |
| AM-3 | Allowed CPU contact per frame: ingest staging, the 3-slot mapped ring, and **one model-input-sized readback** (196,608 B at 256², 786,432 B at 512²) feeding the inference plane; whole-frame 1080p copies stay banned and the readback cost is a measured line in the M2 gate. `greencam-ai → greencam-gpu` is an accepted edge; `MaskHandle` is an opaque `u32` from the gpu texture manager plus `FrameLayout`. Pipeline-side failures use `PipelineError`, never a sink state. Gates reuse §5 numbers only. `MatteEdge` is owned by the render plane. Registry keys `matting.modnet.v1`, `matting.rvm.v1`; `landmark.*` reserved and out of scope for v2.0. TensorRT engine cache lives in the OS app-config dir, never the repo. *(`greencam-ai → greencam-gpu` and `MaskHandle` superseded by **AM-29**/**AM-31**; `hands` added for v2.1/M7 by **AM-31**/**AM-34**; readback measurement moved M2 → **M6** by **AM-34**; bundled `matting.modnet.v1` superseded by 4-tier Model Manager registry in **AM-36**.)* | `02` §5–§8, `04` §7, `06` §2 |
| AM-4 | `DrawCommand`, `ParamBlock`, `ParamWrite` and `CommandBatch` are plain `#[repr(C)]` records defined in `greencam-core`; the per-frame plugin return is `CommandBatch { param_writes: [ParamWrite; 8], commands: [DrawCommand; 16] }`, capacity checked against device limits at load, zero allocation per frame. `greencam-plugin → greencam-core` is its only crate edge. `PluginState` = `Enabled`, `Disabled`, `Trapped`, `Rejected(reason)`; an `api_version` mismatch is `Rejected(api_version)` with no conversion. v2.0 enforces no plugin signatures: installing is the user's act, and the local trust flag gates untrusted WGSL. CPU-fallback control share ≤ 2 ms. *(`DrawCommand`, `ParamBlock`, `ParamWrite`, `CommandBatch` retired from v2.0 by **AM-20** & **AM-32**.)* | `03` §2–§7, `05` §3 |
| AM-5 | Prohibitions stated as edges that must not exist: `core` depends on nothing; `plugin` never on `io`/`ai`/`gpu`; `gpu` never on `io`/`ai`/`plugin`; `io` never on `ai`/`plugin`/`ui`; `ai` never on `io`/`plugin`/`ui`. `Capture::poll` returns `CapturedFrame { staging: BufferHandle, layout: FrameLayout }` — raw bytes in a GPU buffer; the RGBA texture exists only after the unpack pass on the render thread. v2.0 is chain-only DAG (fan-out/merge → `PlanRejected`) and text rendering is out of scope. `Device::lose()` is a pre-M3 spike. Pipeline cache stays OPEN with churn measured at M3. `GpuLimits` and texture budgets are **proposed load-time ceilings verified at the M3 gate**, and the 50–62% PCIe saving is "to be measured at M6". *(`CapturedFrame`/`BufferHandle` superseded by **AM-29**/**AM-33**; chain-only DAG & `PlanRejected` replaced by free-order `Vec<Layer>` in **AM-30**; `Device::lose()`, cache churn & `GpuLimits` moved to **M2** and PCIe saving to **M3** by **AM-34**.)* | `00` §3, `01` §2, `04` §2–§6 |
| AM-6 | Render-loop invariants: a pass reads read-only **source** textures (camera base, background, sticker) and writes the ping-pong target — no pass reads and writes the same target, which is what "chain-only" means. Device-lost rebuild re-issues `IngestContext` to `greencam-io` and republishes texture handles. All GPU memory is allocated by the render thread at startup and shared to sinks; sinks never allocate. Matte/filter uniforms live in a pre-sized dynamic uniform buffer written per frame (`Queue::write_buffer`); a plan rebuild happens on structural change, not on a slider. Preview targets 60 fps and sheds to 30 fps only while the system gate is exceeded; the pipeline never sheds. `PipelineError` gains `AssetBudgetExceeded`. The per-sink format/stride table is owned by `01` with a "measured at M6" gate. On the CPU fallback the preset is clamped to M256 (§8.2.10) and the clamp is shown in diagnostics; `PlanRejected` is not a preset mechanism. *(`IngestContext`, texture handles, and chain-only/`PlanRejected` superseded by **AM-29**/**AM-30**; stride gate moved to **M3/M9–M10** by **AM-34**.)* | `01` §7, `04` §2–§8, `05` §2–§4 |
| AM-7 | Dependency facts from the advisor research pass (Dec 2026): wasmtime latest stable 51.0.1 has MSRV 1.97 (the 1.94 figure was 46.0.1 and is stale), so the plugin host is pinned to **36.0.24** — MSRV 1.86, Apache-2.0 WITH LLVM-exception — the most recently patched release meeting the 1.88 crate gate — 37.0.3 (MSRV 1.87) and 38.0.4 (MSRV 1.88) also qualify, so the criterion ("most recently patched") is recorded with the pin: pin recorded at M4, ladder re-checked at M0; `extism` 1.41.0 is BSD-3-Clause (permissive with attribution, allowed, listed in the license inventory, **not** Apache-2.0); `countme` 3.0.1 is MIT OR Apache-2.0 and stays a bench/dev dependency. macOS has three camera surfaces and each remediation string names the one holding the control: app camera access (TCC) in `System Settings` › Privacy & Security › Camera (macOS 13+; macOS 12 and earlier: `Security & Privacy` › Privacy › Camera); the one-time **Allow** of a newly installed camera extension in the blocked-extension prompt inside `Privacy & Security`, answered by an admin and offered only for a Developer ID-signed, notarized app in `/Applications`; and the persistent enable toggle in `General` › `Login Items & Extensions` › **Camera Extensions**. GPU recovery is an amdgpu module parameter (`amdgpu.gpu_recovery`, read-only at runtime, so set at driver load; its `-1` auto default already enables recovery on current ASICs and `=1` matters only on legacy ones) — the test trigger is the debugfs read `/sys/kernel/debug/dri/N/amdgpu_gpu_recover`, never a `v4l2loopback` modprobe option. License inventory stays: MODNet Apache-2.0 bundled, RVM GPL-3.0 user-loaded, `virtualcam` AGPL-3.0 excluded, GStreamer LGPL/GPL rejected, NDI proprietary and bridge-only behind a feature flag. *(`wasmtime 36.0.24` pin and `1.88`/`1.92` MSRV split superseded by **AM-32**: opt-in `wasmi`, unified workspace MSRV **1.92**.)* | `00` §3, `01` §6, `03` §3, `05` §5, `AGENTS.md` |
| AM-8 | Core signatures are blind: a trait declared in `greencam-core` names only core data plus opaque handles — no `wgpu`, OS or `ort` type in a signature. `MaskHandle` is the plain core record `{ handle: u32, layout: FrameLayout }`, its value allocated and resolved by the `greencam-gpu` texture manager, and the model-input slot is `ModelInput { slot: u32, layout: FrameLayout }` naming the AM-3 readback ring slot, so `VisionModel::infer(&self, input: &ModelInput, mask: &mut MaskHandle) -> Result<(), PipelineError>` writes the mask into the handle the render plane allocated — the AM-4 `DrawCommand` precedent. *(Superseded by **AM-29** & **AM-31**: `MaskHandle` and `ModelInput` removed; `VisionModel::infer` takes RGB8 `&[u8]` + `pts_ns` and returns typed `ModelOutput`, uploaded by Render via `Queue::write_texture`.)* | `00` §2 sketches, `02` §2, `04` §1, `04` §8 |
| AM-9 | The two host vocabularies are distinct and each has an exact name set: `SinkState` (UI-facing, 7) = `Ready`, `PermissionDenied`, `NeedsSystemInstall`, `DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `GpuDeviceLost`; `HostError` (seam-facing, 7) = `PermissionDenied`, `NeedsSystemInstall`, `DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `BackendMismatch`, `GpuDeviceLost`. `HostError::BackendMismatch` (build/config feature-selection failure, the §8.2.6 HAL mismatch) surfaces in the UI as `SinkState::NeedsSystemInstall` with a remediation naming the correct build and is never its own UI state. | §9.5 table, `00` §2, `01` §6 |
| AM-10 | Unsafe scope, recorded as a ruling: `unsafe` is confined to `greencam-io` platform modules, `greencam-gpu` HAL interop (`as_hal` / `create_texture_from_hal`) and the plugin FFI boundary, each block carrying a `// SAFETY:` line; panics never cross `extern "C"` (`catch_unwind` at every boundary). | `00` §3 C6, `01` §7, `04` §1, `AGENTS.md` |
| AM-11 | Gate citation rule: a slice doc states its own §5 row targets and points to `docs/design/06-roadmap.md` for milestone gates; milestone/gate numbers live only in `06-roadmap.md`. | `00` §5, `01` §3–§5, `02` §7, `04` §10–§11 |
| AM-12 | AM-8 extends to the output seam: no `greencam-gpu` type appears in a core signature, so `Output::submit` takes `FrameHandle { handle: u32, layout: FrameLayout }` — a plain `greencam-core` record whose value the `greencam-gpu` **texture manager** allocates and resolves; the precedents are `BufferHandle` (AM-5, allocated by the gpu **staging/buffer** manager, not the texture manager) and `MaskHandle` (AM-8). Output slots are a **pre-allocated stable pool** — the ping-pong pair and the 3-slot ring, allocated at startup (`04` §3, §7): `submit` resolves an existing slot and allocates nothing per frame. A handle generation bumps on evict/reload and **on device-lost: the manager bumps generation and republishes every handle**, so a stale handle is caught at resolve time — a `submit` carrying a stale `FrameHandle` returns `HostError::DeviceLost`, which surfaces as `SinkState::GpuDeviceLost` (AM-9); no new error name is added to the frozen set. `GpuFrame` stays the gpu-side object that `greencam-io` receives from `IngestContext` and hands to sinks through the interop module. *(Superseded by **AM-29**: `FrameHandle` and `IngestContext` removed; `Output::submit` takes `OutputFrame<'_>` over an acquired 4-slot readback mailbox slot.)* | `00` §2–§3, `01` §2, `04` §1, §2, §5, design doc §9.1 |
| AM-13 | Model-input readback reconciled to one honest number and a non-blocking ring (challenge C10): the slot crossing the bus is **RGB8** — `w·h·3` = 196,608 B at 256², 786,432 B at 512² (`04` §7's numbers, §3 Stage 2) — and the f32 NCHW tensor `ort` consumes (786,432 B at 256²) is assembled **CPU-side from the slot** by the inference thread, never crossing the bus; the model-input ring is **2 slots ping-pong**, so render never blocks while inference maps a slot (`02` §5's rule, made implementable); the **mask upload** (`ort` CPU output → mask texture, 65,536 B MODNet `R8Unorm` at 256² → 1,048,576 B RVM `Rgba8Unorm` at 512²) is enumerated as the fourth allowed per-frame CPU contact. §3 Stage 2 carries the four-contact list; `02` §4 carries the format path. Readback + upload costs are measured lines at the M2 gate. *(Mask upload uses `Queue::write_texture` per **AM-29**; M2 readback/upload measurement moved to **M6** by **AM-34**.)* | `02` §4–§5, `04` §7, `06` §1–§3 (M6), design doc §3 Stage 2 |
| AM-14 | MJPG 1080p60 is the mainstream capture mode and is priced in the §5 **GPU-EP** budget: a decode + full-frame-upload row (proposed ≤ 5.0 ms, measured at M1, its own stage in the per-stage histogram), decode via libjpeg-turbo/mozjpeg, chosen decode mode printed in diagnostics (the AM-2 visibility rule stands). The AM-2 clause "charged to the CPU-fallback row **only**" is superseded. Raw 1080p60 needs USB3-class bandwidth: YUYV/NV12 1080p60 ≈ 248.8 MB/s against the USB2 high-speed isochronous ceiling of 24.6 MB/s (3 × 1024 B × 8000 microframes). What the row costs the total is AM-25's ruling, not a footnote. (Challenge C11.) *(Decode uses `tjDecompressToYUV2` directly to planar YUV per **AM-29**.)* | `01` §3, §8, `02` §5, `06` §1–§3 (M1, M-C1), design doc §3 Stage 1, §5 |
| AM-15 | §5 gains an **end-to-end latency** block: glass-to-glass capture→v4l2loopback, measured by frame-stamp echo, **median ≤ 3 frame periods, p95 ≤ 4** at the design's own depth — 50.0 ms median at 60 fps, 100.0 ms at a 30 Hz camera. The floor is arithmetic, not a wish: output 1 frame behind + ring in-flight 1 + the consumer's own queue ⇒ ≥ 3 periods. The 2-period figure is kept as an **M6 stretch measurement**, reachable only at ring depth 2 with the consumer queue at the v4l2loopback default (`max_buffers = 2`, cap 32, a module parameter); it is not a v2.0 gate. Ring depth stays 3 — pipelining, not a queue: the sink takes the newest complete slot; queue depth is recorded at M6. The busy-time rows and this latency row are different metrics; passing one says nothing about the other. (Challenge C12.) *(Sink mailbox updated to 4-slot by **AM-29**; M6/M8/M9 measurement points moved to **M3/M9/M10** by **AM-34**.)* | `01` §5, `06` §1–§3 (M3, M9, M10), design doc §5 |
| AM-16 | The thread census is **six**: §2 gains the **Control Thread**, which runs Wasm `update()` under fuel/epoch, validates command/uniform output, and hosts the epoch ticker; the §5 0.5 ms control row is its budget. The render thread consumes validated output and never validates, which is what `03` §5's "control thread" always named — it is now a §2 row, and `03` §7's ticker has a home. No thread census outside §2. (Challenge C13.) *(Superseded by **AM-29** & **AM-32**: Render + UI Thread runs opt-in `wasmi` under deterministic fuel metering; no 6th Control Thread.)* | `03` §1, §5, §7, `05` §2, design doc §2 |
| AM-17 | The YUV range/matrix rule covers every ingest format, not just the macOS rows: **limited-range (Y: 16–235, Cb/Cr: 16–240; corrected from the erroneous 60–255 typo by AM-33) default** for V4L2/MSMF YUV, **full-range (0–255)** for MJPEG JFIF; BT.709 matrix for ≥720p sources, BT.601 for legacy V4L2 SD; range and matrix are **uniforms in one shader**, not variant shaders (`01` §4's 420v/420y precedent generalized); the identical matrix applies to `pack_nv12`/`pack_yuyv` so preview and sink pixels agree. (Challenge C14, C24.) | `01` §4, `04` §7, design doc §3 Stage 1 |
| AM-18 | The closed `PipelineError` set (AM-3, AM-6) gains exactly one variant: `ModelRunFailed(EpName)` — an execution provider failing **during** a run (TDR, CUDA OOM, CoreML blow-up), which `ModelLoadFailed` and `ProviderUnavailable` cannot name. Policy: keep the last good mask (`02` §5 already composites it), relabel "GPU provider: none", rebuild the session on the inference thread; pipeline-side, never a sink state. (Challenge C15.) | `02` §2, §5, §8, `03` §3, `00` §2 |
| AM-19 | Pacing is **capture-arrival-driven**: the camera's negotiated FPS is the pipeline cadence, 30 Hz cameras are first-class, and no thread owns a 60 Hz clock — "Locked 60 Hz" leaves §2's cadence column. Preview cadence is the UI thread's own (`05` §2 shedding rule); sinks pace via their own buffer queues. (Challenge C16.) | design doc §2, `04` §2, `05` §2, `06` §2 |
| AM-20 | The v2.0 plugin ABI is **uniforms-only**: `update(dt, ui_params, ai_landmarks) -> UniformBytes` (§3 Stage 3's own contract). `DrawCommand`, `ParamBlock`, `ParamWrite`, `CommandBatch` (AM-4) move to a **post-1.0 appendix, unfrozen** — their per-frame consumer (landmark-anchored overlays, `02` §11 #7 out of v2.0 scope) is out of v2.0 scope, so v2.0 ships four frozen records no plugin emits. v2.0 sticker/overlay geometry is manifest params through `PipelineConfig`; the command-validation spec and the 128-command device-total arithmetic go with the appendix. (Challenge C17.) *(ABI refined to `FrameContext` + `TrackingFrame` → `UpdateResult { active, uniform_len }` + uniform bytes by **AM-32**.)* | `00` §2, §4, `03` §1–§6, §9, §11, `04` §1, §4, §6, `05` §3, §11, `06` §2–§3, §6 |
| AM-21 | The WGSL bounded-loop lint ships **in v2.0, on every plugin**: `03` §6 validates all shaders at load and applies the stricter static-trip-count rule to unsigned packages, and v2.0 **has** unsigned (therefore untrusted) packages because AM-4 enforces no signatures — the adversary the lint guards is present in v2.0, so the lint is not deferrable. Post-1.0 signing adds the trust root and the wider resource ceilings (`03` §6), never the lint. v2.0 shader gate: `naga` parse + validate + loop lint at load, wgpu runtime access checks, device-lost recovery. (Challenge C17.) *(Verified at **M2**/**M4** per **AM-34**.)* | `03` §2–§3, §6–§7, §10, `04` §6, §11–§12, `06` §3 (M2, M4), design doc §7 |
| AM-22 | v2.0 presets are `P360 P720 P1080`; `P1440/P2160` are post-1.0 (a webcam app whose sink is OBS at ≤1080p does not carry 12.4 MB ring slots and preset-change allocations in v2.0). Milestone order: the M6 system-gate exit is measured **with the control plane feature-gated off**, and re-run at M7 with plugin layers active — the gate is proven before the plugin host (its three example plugins) can inflate it. (Challenge C17.) *(Milestone sequencing superseded by **AM-34**: M3 framework gate → M4/M5 Tier-1 + UI → M6/M7 live AI + Tier-2.)* | `04` §3, `05` §3, §11, `06` §2–§3, design doc §5 |
| AM-23 | What FROZEN means, stated: crate edges and dependency prohibitions, trait names plus the blind-signature rule (AM-8), the two state vocabularies (AM-9), and the §5 budget rows. **Record internals are OPEN proposals verified at gates** (AM-5's precedent): array sizes, numeric ceilings, `MatteEdge` bounds, texture budgets. A FROZEN record shape freezes its names and layout semantics, not its numbers; the design-review churn (C1–C26) is the evidence. | `00` §2, `02` §2, §6, `04` §5–§6, §8, `06` §1, §6 |
| AM-24 | Facts verified 2026-12-11, then re-verified against source the same day, which corrected three of them: `nokhwa` is **Apache-2.0 from 0.5.1** — 0.5.0 and every 0.4.x are **MPL-2.0** (crates.io version list; latest 0.10.11), so the pin is `≥ 0.5.1`; **v4l2loopback NV12 is `#ifdef` kernel-header conditional, YUYV unconditional** — M6/spike 9.7-3 negotiates YUYV; `wgpu::Queue` is internally mutexed with four submitters per frame (§2 note, so "lock-free" is scoped to channels); the macOS placeholder frame is produced by the extension target, not injected by `greencam-io` (§9.3). **wgpu 31 NV12 usages:** `guaranteed_format_features` grants NV12 `COPY_SRC \| COPY_DST \| TEXTURE_BINDING \| RENDER_ATTACHMENT \| TRANSIENT_ATTACHMENT` with no storage flags, so §8.2.1's "no `COPY_DST`" is a wgpu-25 fact and is corrected; the buffer+compute ingest stays ruled on the surviving reasons — no storage bindings (compute cannot write a NV12 texture), multi-planar views need an explicit aspect, and YUYV is not a wgpu format at all. *(4-submitter model superseded by **AM-29** Single GPU Submitter; spike 9.7-3 moved to **M3** by **AM-34**.)* | `01` §5, §7, `04` §7, `06` §3 (M0, M3), design doc §2, §8.2.1, §9.3 |
| AM-25 | **Capture class decides the gate.** The §5 rows sum to 7.5–11.5 ms on raw NV12/YUYV and to 12.5–16.5 ms on MJPG 1080p60, so MJPG 1080p60 is ruled a **30 Hz output path**: gate p95 ≤ 22 ms of a 33.3 ms period, keeping the ≥11 ms headroom rule. The 11.5 ms system gate is the raw-YUV gate. Quoting 60 fps / 16.67 ms without naming the capture class is a doc defect, not a style issue. (Challenge C18.) | design doc §5, `01` §3, §8, `02` §5, `06` §1–§3 (M1, M3, M6, M-C1) |
| AM-26 | **Sink-ring slot ownership:** a slot belongs to the render thread until published as `(slot, frame_seq, complete)`, then to the sink thread until released. Render's wrap-around **skips held slots**, so a consumer that stalls never sees a torn frame and never blocks render; the render thread never touches a published slot. `Output::submit` runs on the render thread, drain on the output thread, and no `Output` method locks a mutex per frame (`04` §9). The same rule the model-input ring got in AM-13, applied to the sink ring. (Challenge C18.) *(Extended by **AM-29**: 4-slot mailbox ring separating published vs acquired; `Output::submit` drains acquired slice on the Output Thread.)* | design doc §3 Stage 5, §9.1, `01` §2, §5, `04` §7, `00` §2–§3 |
| AM-27 | AM-20 removed the caps that bounded plugin output, so the ceiling is restored where the v2.0 ABI lives: `GpuLimits.max_uniform_bytes` = **65,536 B per plugin per frame** (the `03` §4 64 KiB argument cap; device total 8 × 64 KiB), and `UniformBytes.byte_len` is validated against it — an over-run drops the write and counts `PluginTrapped`++, the same shape as the post-1.0 command validation. `03` §7's "Space bounded" evidence has no v2.0 referent until this number exists. (Challenge C17.) *(Payload field refined to `UpdateResult.uniform_len` by **AM-32**; limits verified at **M2/M4** by **AM-34**.)* | `00` §2, `03` §4–§5, §7, §9, `04` §6, `06` §3 (M2, M4) |
| AM-28 | **Top two priorities & low-tier GPU optimization:** Priority 1 = top render performance on low-tier consumer hardware (iGPUs, shared DDR4/LPDDR4, USB2 webcams, CPU-EP fallback); Priority 2 = composable multi-layer plugin effects (including optional interactive AI plugins; pay-for-what-you-use so users on weak hardware can disable heavy plugins for 0 cost). Supersedes the §5 "CPU compositing path": `wgpu` GPU unpack/composite/pack stays active even when `ort` uses CPU EP (only inference decouples to ~20 Hz). Low-tier GPU rules: (1) `MatteEdge` feather blur runs at **256×256 mask resolution** before upsampling (~32× cheaper than 1080p); (2) consecutive `SrcOver`/`Additive` overlay quads **batch into one render pass** (zero ping-pong swaps per overlay); (3) blur/glow plugin passes may declare `scale = 0.25 \| 0.5 \| 1.0` in `manifest.toml`; (4) zero enabled layers = **zero-pass passthrough**; (5) add **`OpenVINO`** and **`XNNPACK`** to the `ort` EP chain. (Challenge C19.) | design doc §1, §3, §5, `02` §5, `04` §4, §8, `06` §2–§3 |
| AM-29 | **Single GPU Submitter & valid `wgpu` buffer/ring mechanics (supersedes AM-24 4-submitter model and AM-16 Control Thread):** Only the Render Thread owns and calls `wgpu::Device`/`Queue` (1 `CommandEncoder`, 1 `Queue::submit`, 1 `Device::poll(Maintain::Poll)` per frame), eliminating 4-thread `Queue` contention and removing `wgpu` from `greencam-ai` and standard `greencam-io` (optional `hal-interop` feature only for M9/M10b DXGI/IOSurface spikes). Ingest uses a Render-owned **3-slot `MAP_WRITE \| COPY_SRC` staging ring**; MJPG decodes directly to planar YUV (`tjDecompressToYUV2`) instead of 8.3 MB RGBA. Readback rings (`model-input` and `sink`) separate GPU `STORAGE \| COPY_SRC` scratch buffers from `MAP_READ \| COPY_DST` staging slots (`BufferView` scoped per map, never reused); sink ring separates *published-in-mailbox* from *acquired-by-sink* (4 slots, or 3 slots with drop-on-full) so a stalled consumer never deadlocks Render; Render skips model-input downscale when no model-input slot is free; mask upload uses `Queue::write_texture` (`COPY_DST \| TEXTURE_BINDING`) instead of invalid `R8Unorm` compute storage write. UI integrates **`winit` + `egui-winit` + `egui-wgpu`** (not `eframe`) so the engine owns `Device`/`Surface` recovery, **quarantines active third-party shaders on `GpuDeviceLost`** (preventing infinite TDR loops), and re-decodes assets from disk on device-lost instead of keeping a permanent 256 MiB CPU shadow copy. (Challenge C20.) | design doc §2, §3, §4, §6, §7, `00` §2–§3, `01` §2–§5, `02` §4–§6, `04` §2, §5, §7, §9, `05` §2 |
| AM-30 | **Composable free-order layer stack (`Vec<Layer>`) replaces the chain-only DAG (supersedes AM-5/AM-6 DAG & `PlanRejected`):** Every layer (built-in or `.gcplug`) is independently toggleable and freely reorderable. `camera_base` and (when active) `mask` are bound as read-only source textures on every pass; `PersonCutout` is a regular movable layer in `Vec<Layer>`, and filter passes support `scope: All \| BackgroundOnly \| ForegroundOnly`. Stickers, filters, and interactive effects (e.g., Energy Orb) can be placed behind or in front of the user using 2 ping-pong textures + `camera_base` + `mask`, with invalid graph topologies unrepresentable (`PlanRejected` deleted). (Challenge C21.) | design doc §3 Stage 4, §4, `00` §2, `04` §4, `05` §3–§4 |
| AM-31 | **Demand-driven multi-capability Inference Plane (supersedes AM-8 single-mask `VisionModel::infer`):** Every AI capability (including `matting`, `hands`, future `face`/`pose`) is demand-driven from the union of `requires` across currently enabled layers; 0 subscribers = **0 ms** (model sleeps, no readback). `VisionModel::infer` takes `(&mut self, input: &[u8], layout: FrameLayout, pts_ns: u64)` and returns typed `ModelOutput` (`Mask`, `Hands { hands, gestures, pts_ns }`, etc.), broadcasting timestamped `TrackingFrame`s with optional host-classified `GestureFlags` (`PalmHold`, `PalmOpen`, `Pinch`, `Fist`) so interactive plugins compute accurate velocity (`Δpos / Δt`) under variable/decoupled cadences. Multi-model scheduling supports independent cadences + hand ROI tracking. `MatteEdge` is removed from `02` §8's ONNX reload keys; `reset_state()` is owned by the Inference Thread and fires automatically on input-size change or camera reconnect. (Challenge C22.) | design doc §3 Stage 2, `00` §2, `02` §1–§8, `06` §2 |
| AM-32 | **Two-tier interactive plugin architecture (`wasmi` opt-in + pass-skipping `active` flag, supersedes AM-7 `wasmtime 36.0.24` pin and AM-16 Control Thread):** Tier 1 = declarative `.gcplug` (`manifest.toml` + `.wgsl` + assets, v2.0.0 / M4, **0 Wasm cost**); Tier 2 = optional `plugin.wasm` run via **`wasmi`** (pure-Rust interpreter, MIT/Apache-2.0, deterministic fuel metering, tiny RAM footprint, zero JIT pages; contracts frozen in v2.0, runtime lands in v2.1 / M7). Interactive ABI: `update(FrameContext, ui_params, TrackingFrame) -> UpdateResult { active: u32, uniform_len: u32 }`; `active == 0` skips the plugin's GPU pass completely (0 bandwidth while idle). All leftover `CommandBatch`/`DrawCommand` v2.0 references are removed cleanly; workspace adopts one unified MSRV (**Rust 1.92**). (Challenge C23.) | design doc §1–§3, §6, §9.6, `00` §2–§3, `03` §1–§10, `04` §1, §4, `05` §3, `06` §1–§2 |
| AM-33 | **Real-time video correctness, hot-plug/shutdown & per-plugin cost UX (amends AM-17, `01`, `04`, `05`):** Limited-range YUV is **Y: `16–235`, Cb/Cr: `16–240`** (never `60–255`), MJPEG JFIF defaults to full-range `0–255`; frames carry monotonic `pts_ns`, `FrameSeq`, and color-matrix/range flags; explicit aspect-ratio fit/fill policy (no silent stretch) and linear/premultiplied-alpha compositing contract; deterministic capture `(resolution, fps, format)` fallback ranking; `v4l2loopback` adopts driver-negotiated `bytesperline`; explicit `wgpu` 256-byte row alignment; hot-plug matches stable hardware IDs (`bus_info`/`uniqueID`/`SYMBOLIC_LINK`), not integer index; blocking capture calls support poll/eventfd cancellation for clean shutdown. UI Layer Stack shows **per-layer / per-capability cost badges** (ms) so low-tier users can toggle off heavy plugins; impossible `egui` global zero-alloc UI-thread test is removed (zero-alloc applies strictly to the video render hot path), and UI preview cadence reconciles to capture-arrival capped at 60 fps (shedding to 30 fps under gate pressure). (Challenge C24.) | design doc §3 Stage 1, §4, `01` §3–§6, `04` §3, §7–§9, `05` §2–§4, §9–§10, `06` §2 |
| AM-34 | **Framework-first roadmap sequencing & minimal proof-plugin scope:** Build and visually verify the Linux real-time video processing framework before plugins, UI, or AI (**M0 core contracts → M1 Linux capture → M2 render framework → M3 Linux virtual-camera output & visual QA**). Defer `greencam-ai` to **M6**, directly ahead of Tier-2 interactive `wasmi` plugins + `hands` ROI tracking (**M7**, v2.1), so AI never blocks M2–M5. Both plugin milestones (**M4** Tier-1 declarative and **M7** Tier-2 interactive) implement only **1–2 minimal reference proof plugins** to validate external plugin discovery, portability, composability, and budget without expanding core milestone scope into a broad effect catalog. Cross-OS preview lands at **M8**, Windows output at **M9**, macOS preview-window output at **M10**, deferred macOS CMIO output at **M10b**, deferred spikes at **M11**, and CPU-EP fallback (`M-C1`) alongside/after **M6**. (Challenge C25.) | `06` §1–§6, `00` §2–§6, `01` §5, `02` §3/§11, `03` §1/§5/§8/§10, `04` §1/§12, `05` §11–§12 |
| AM-35 | **Live layer experimentation (`LayerInstance` + explicit Save/Revert) & Plugin Manager (`M5b`):** Each placed layer in `PipelineConfig.layers: Vec<LayerInstance>` carries a unique `instance_id: u64` referencing `plugin_id` (allowing multiple independent instances of the same plugin at different positions in the pipeline). Drag-drop reordering, adding/removing layers, and slider tweaks update the live preview immediately with zero shader recompile, while disk persistence uses explicit **Save / Save-as-Preset / Revert** (`*` dirty state, superseding `05` §7 auto-save on commit/quit). **Plugin Manager (`M5b`, label kept; scheduled after M6 AI):** installs/removes `.gcplug` bundles from pinned GitHub/GitLab release tags/assets over HTTPS on a background worker (`ureq` + `rustls` + `zip`, MIT/Apache-2.0 — no OpenSSL, no `tokio`, no `git` CLI; plugin execution sandbox stays 100% network-blind). Allowlist covers `github.com`, `gitlab.com`, and official release-asset CDN redirect hosts (`objects.githubusercontent.com`, `release-assets.githubusercontent.com`); enforces 32 MiB compressed / 64 MiB uncompressed caps, zip-slip/symlink rejection, pre-install manifest permission preview (`requires[]`, `wasm`, `sha256`), atomic `.staging/<tmp>` validate-before-move, extensible `PluginSource` + `installed.toml` lockfile (`id`, `version`, `source`, `resolved_ref`, `sha256`, `signature`), `trusted` derived strictly from signature verification (GitHub/GitLab installs stay `trusted = false`), and safe hot-uninstall (strip active `LayerInstance`s → wait 1 frame for GPU/AI/`wasmi` release → delete directory). (Challenge C26.) | design doc §4, `00` §2–§3, §6, `03` §3, §6, §12, `05` §3, §7, §10, `06` §2–§3, §6 |
| AM-36 | **4-tier matting registry (3 direct-download + RVM guided `.onnx` import), Model Manager & `ort 2.0.0-rc.15` / RVM corrections (supersedes bundled `MODNet` in AM-3 / AM-7):** No model weights are bundled in the repo or base installer. A compact Model Manager (`02` §3.1–§3.2) uses a background `ureq` + `rustls` HTTPS downloader (same stack adopted by M5b, adding HuggingFace Hub/Xet/LFS redirect allowlist, separate model size cap `1,200 MiB` proposed vs M5b 32/64 MiB, `models/.staging/` + `sha256` + atomic rename, `models/installed.toml` in OS user data dir, session drain on uninstall) for the 3 permissive tiers only: (1) `matting.birefnet_lite.v1` (**BiRefNet-lite**, MIT, best quality / slow / dGPU required); (3) `matting.pp_mattingv2.v1` (**PP-MattingV2-STDC1**, Apache-2.0, balanced); (4) `matting.pp_humansegv2_lite.v1` (**PP-HumanSegV2-Lite**, Apache-2.0, low-tier / CPU-EP). Tier (2) `matting.rvm.v1` (**RVM**, GPL-3.0, good quality / fast / dGPU recommended; `mobilenetv3` also runs on iGPU/CoreML/CPU) is excluded from the in-app downloader and uses **guided manual import only**: project summary, attribution, accurate GPL-3.0 notice, recommended `.onnx` filename, `[Go to download]` (opens upstream Releases in browser), and `[Import .onnx file]` (native picker → `model.user_path`, not `.pth`). Exact hardcoded GitHub/HuggingFace URLs, `sha256` digests, and `paddle2onnx` exports for Paddle models are left for M6 implementation; custom `model.user_path` stays supported. Corrects RVM ONNX outputs to `fgr` (`[B,3,H,W]`) + `pha` (`[B,1,H,W]`) + `r1o..r4o` (`Rgba8Unorm`: `R/G/B = fgr`, `A = pha`, never `fgv/mgv/bgv`) and `downsample_ratio` semantics (backbone `256–512 px`; never `256²` + `0.4`). Updates `ort 2.0.0-rc.15` EP guidance: `Session::builder()`, TensorRT engine cache, CoreML `MLProgram` + static shapes, XNNPACK threadpool (`intra_threads = 1`, `allow_spinning = "0"`), OpenVINO standalone plugin EP, and DirectML maintenance mode. Leaves `EpName::WebGpu`, `ModelOutput::Mask` buffer-return/letterbox/`TensorSpec`, RVM full-res readback cap, EMA/FGF/decontamination, and `ort-artifacts` bundle verification as M6 open items (`02` §11 `#15–#20`). (Challenge C27.) | design doc §3 Stage 2, §4–§7, §8.2, `00` §4, §6, `02` §1–§11, `04` §7, §12, `05` §3–§4, §7, `06` §3–§4, §6, `m5-desktop-ui/ui-ux.md`, `AGENTS.md` |
| AM-37 | **M8 macOS host boundary: direct AVFoundation bindings, raw-NV12 capture class, two OS-facing areas of `greencam-io`, widened seam scan, one app-folder identity (amends §9.2, §9.6, §9.7 item 4, `01` §3–§4, §7; decisions D1, D6, D7, H1, H2):** (1) **D1:** macOS capture binds AVFoundation directly (`objc2-av-foundation`, `objc2-core-media`, `objc2-core-video`, feature `backend-macos`) behind the `Capture` trait, matching the Linux backend's direct ioctls; `nokhwa` is dropped on macOS, so the macOS build needs no `nasm`. (2) **H2:** AVFoundation delivers bi-planar NV12: `420v` → `Fmt420v` (limited range), `420f` → `Fmt420y` (full range); every other native subtype (`yuvs`, `2vuy`, `dmb1` MJPG) is requested as `420v` and converted by AVFoundation; `Fmt24` is not implemented. MJPG cameras are therefore decoded by AVFoundation before the delegate: that cost lies outside the per-stage histogram and is **unmeasured**, and the macOS capture class for the AM-25 per-class system-gate re-run is **raw NV12 at ingest**. No §5 number changes. (3) **D6:** `greencam-io` owns two OS-facing areas — **host I/O** (capture, output, permissions, Dependencies Installer, runtime-library lookup) and the **desktop shell** (`greencam-io::shell`, feature `desktop-shell`: window-shell hooks `winit` does not abstract). Selection rule: a **trait object** when several implementations coexist in one build and one is chosen at runtime (`Capture`, `Output`); a **conditional facade** (`host.rs` style: OS-blind functions dispatching with `#[cfg(target_os)]`, no-op or `Unsupported` elsewhere) when there is exactly one implementation per target. New OS-specific UI behavior is another shell facade function, never `cfg` in `greencam-ui`. (4) **H1:** the seam rule covers every platform predicate, not only `target_os`: `cfg_scan_only_greencam_io` fails on `cfg(target_os`, `cfg(unix`, `cfg(windows`, `cfg(not(unix`, `cfg(not(windows`, `target_family`, and `[target.'cfg(` Cargo tables outside `crates/greencam-io/`, unless the hit is on a `(path, reason)` allowlist in the test file; the allowlist starts with the four test-only `cfg(unix)` sites (CORE-1) and each new entry is a reviewed change. (5) **D7:** one app-folder identity on every OS, `greencam-core::APP_DIRS_ID = ("com", "greencam", "GreenCam")`, used by every `ProjectDirs::from` call and matching the bundle identifier `com.greencam.GreenCam`; Linux paths are unchanged, so no migration. (M8, 2026-12-26.) | design doc §9.2, §9.6, §9.7 item 4, `01` §3–§4, §7, `06` §3 (M8), `modules/m8-for-macos/spec.md` §2.2–§2.3, §5.3, §8.1, §10 |
| AM-38 | **M8 + M9 Windows 11 host boundary: direct Media Foundation bindings, built-in MJPEG MFT decode, pure GUI release build, and WiX v5 `.msi` installer (amends §9.2, `01` §3–§4, §7; decisions W1–W4):** (1) **W1:** Windows capture binds Media Foundation directly via the already-locked `windows = "0.62"` crate (`IMFSourceReader` async callback, feature `backend-windows`) behind the `Capture` trait, matching Linux V4L2 and macOS AVFoundation (AM-37); `nokhwa` is dropped on Windows. (2) **W2:** MJPG cameras on Windows decode via Media Foundation's built-in MJPEG Decoder MFT (native `NV12`/`YUY2` preferred first without video processing), keeping `wire_format = Some(RawCaptureFormat::Mjpg)` so AM-25 enforces the 30 Hz gate (p95 ≤ 22.0 ms of 33.3 ms); no `turbojpeg`, `nasm`, or `cmake` is required on Windows. (3) **W3:** Windows release builds use the pure GUI subsystem (`windows_subsystem = "windows"` — no console window; fatal startup errors show `MessageBoxW` + `crash.log`, runtime diagnostics logs live in Studio UI, and a Help/Docs link opens the GitHub docs); debug builds keep console output for local development. (4) **W4:** add `windows-latest` to CI and ship a WiX v5 `.msi` installer (no Microsoft Store dependency; 64-bit `perMachine` install to `Program Files\GreenCam\`, declarative `HKLM` COM registration, Start Menu shortcut, clean uninstall; no portable `.zip` artifact). No §5 budget number and no `06-roadmap.md` gate changes. (M8 + M9, 2026-12-27.) | design doc §9.2, `01` §3–§4, §7, `modules/m8-m9-for-windows-11/README.md`, `modules/m8-m9-for-windows-11/plan.md` |
| AM-39 | **M10 macOS preview window before CMIO (amends the UI submission accounting of AM-29 and the M10 sequence in AM-34):** M10 presents the clean GPU-resident compositor in one normal macOS popup window using `SinkKind::Preview`; it does not create a system camera, publish a fake `ActiveSink`, or change `SinkKind`, `SinkState`, or `HostError`. The engine keeps its single submit/poll; the main Studio UI and popup blit share one combined UI encoder, submit, and poll, so a rendered frame uses at most one engine submit plus one UI submit. The popup bypasses the main Studio cadence governor only while unminimized and presentable; capture wakeups may coalesce, and no CPU readback, video player, or per-frame GPU resource creation is allowed. The signed/notarized CMIO Camera Extension and spike 9.7-1 move to **M10b**. No §5 budget or AM-25 gate number changes. (M10, 2026-12-28.) | design doc §9.1, §9.3, §9.7, `05` §2, §5, §9, `06` §3 (M10/M10b), `modules/m10-macos-preview-window/design.md` |

---

## Appendix A — Legacy JS app (`boneyard/`), facts needed to maintain it

This code still ships live at greencam.netlify.app, so these are the facts an agent gets wrong
without help. No features land here — fixes only. Every path below is inside `boneyard/`.

* `npm install` is required before opening anything in a browser: `index.html` / `player.html`
  load `node_modules/@tensorflow/...` by relative path, which is why the whole app moves as one
  directory. There is no bundler, transpiler, or type checker, and `npm test` is a stub
  (`echo "No test!"`).
* **`boneyard/docs/how-to-use-browser-in-obs.md` tells users to run `npm start`; that script has
  never existed in `package.json`.** Serve from `boneyard/` with `python3 -m http.server 3000`
  (or `npx serve -l 3000`) and open `http://localhost:3000/player.html?...`. Camera access needs a
  secure context (`file://`, `http://localhost`, https) — a LAN IP silently breaks `getUserMedia`.
* `app.js` is a classic script of globals shared by both entrypoints (`player.html` calls
  `loadapp()` from an inline script). Do not convert it to a module.
* Parameters travel only as URL query params: `getLoadParams()` (model-load knobs) and
  `getModelParams()` (per-frame knobs) parse them. The editor builds the `player.html?...` URL from
  each control's `name` + `data-input-type` attribute (`load` re-triggers `loadapp()`; `model`
  applies live). Adding a tunable needs all three: control, attribute, and a read in `app.js`.
* The bottleneck the README roadmap calls out: `transformFrame()` does `drawImage` → hidden
  `bufferVideo` canvas → `segmentPerson` → `toMask` → `drawMask`, rescheduled by
  `requestAnimationFrame` — a CPU readback plus upload every frame. Locked versions: tfjs 1.7.4,
  body-pix 2.0.5.
* `npm run build` rsyncs everything (including `node_modules`) into `dist/`, so it needs Linux or
  macOS. Verified after the move into `boneyard/`: `npm install && npm run build` produces
  `boneyard/dist/index.html` plus every `node_modules/...` path the HTML asks for. The root
  `netlify.toml` carries the publish settings (`base = "boneyard/"`,
  `command = "npm run build"`, `publish = "dist/"`), so moving v1 files further means moving that
  file in the same commit. Known quirk, not fixed: the script's `rsync -rv * dist --exclude ./dist`
  pattern does not match the source path, so `dist/dist/` is created — dead weight in the publish
  dir, harmless to the site.
* The repo's one CI workflow writes document status only, so nothing verifies the v1 build after a
  change to it.
* OBS side: the OBS Browser source needs `--enable-gpu --enable-media-stream` on the OBS launch
  command (on Linux, the `Exec=` line of its `.desktop` file), and Chroma Key with
  **Key Color Type = Green**.