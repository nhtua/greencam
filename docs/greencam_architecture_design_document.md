---
type: architecture
summary: Pipeline stages, crate boundaries, host contracts, and the AM-1…AM-27 rulings that own them
status: await-reviewing
date: 2026-12-11
---

# Architecture Design Document: `greencam` Real-Time Video Processing Engine

## 1. System Overview & Performance Targets

`greencam` is a cross-platform (Linux-first) Rust desktop application that captures live webcam video, executes a multi-layer GPU-accelerated effects and AI vision pipeline, previews the result in real time, and outputs to a system virtual camera (usable by OBS, Zoom, Discord, etc.).

To sustain **1080p @ 60 FPS**, the entire end-to-end pipeline must operate within a strict **16.67 ms per-frame budget**. To achieve this without CPU bottlenecks or unsafe native plugins, `greencam` enforces two foundational rules:

1. **GPU-Resident Data Plane:** Video frames are uploaded to VRAM once at ingest and remain in VRAM through color conversion, AI segmentation, multi-layer compositing, and preview rendering.
2. **3-Plane Extensibility:** Plugins are isolated into a **Control Plane (Wasm)** for logic/state, a **Render Plane (WGSL via `wgpu`)** for zero-copy pixel math, and a host-owned **Inference Plane (`ort`)** for AI vision models.

---

## 2. High-Level Architecture

```text
+-------------------+      +-------------------------------------------------------+
|  Physical Webcam  |      |                 greencam Core Engine                  |
| (V4L2/AVF/MSMF)   |      |                                                       |
+---------+---------+      |  +------------------+       +----------------------+  |
          | Raw Frame      |  | Inference Plane  |       |    Control Plane     |  |
          v                |  |  (ort / GPU EP)  |       |  (Wasmtime / Extism) |  |
+-------------------+      |  | - MODNet / RVM   | ----> | - Plugin State/Logic |  |
|  Ingest & Upload  | ===> |  | - Face/Hand/Pose | 1D    | - GIF/Sticker Timing |  |
| (NV12/YUYV -> GPU)|      |  +--------+---------+ Data  +----------+-----------+  |
+-------------------+      |           | 2D Masks                   | Uniforms     |
                           |           | (VRAM)                     | (Bytes)      |
                           |           v                            v              |
                           |  +-------------------------------------------------+  |
                           |  |           Render Plane (wgpu / WGSL)            |  |
                           |  |  Ping-Pong Compositor & Multi-Layer Render DAG  |  |
                           |  +--------+--------------------------------+-------+  |
                           +-----------|--------------------------------|----------+
                                       | Zero-Copy Texture              | Async Readback / DMA-BUF
                                       v                                v
                           +-----------------------+        +-----------------------+
                           |  Desktop UI & Preview |        |    Virtual Camera     |
                           |  (egui / iced + wgpu) |        | (v4l2loop / PipeWire) |
                           +-----------------------+        +-----------------------+
```

### Threading & Concurrency Model

To prevent UI interactions, slow AI models, or blocking camera I/O from causing frame drops, the engine is split into six decoupled threads communicating via bounded, lock-free channels (`crossbeam-channel` / triple-buffered `arc-swap`):

| Thread | Responsibility | Cadence |
| :--- | :--- | :--- |
| **Capture Thread** | Reads raw frames from hardware camera (`nokhwa` / `v4l` / `pipewire-rs`), drops stale frames if the pipeline is behind (latest-frame-wins). | Camera native FPS (30/60 Hz) |
| **Inference Thread** | Runs ONNX models (`ort`) on downscaled GPU frames. Maintains recurrent state (e.g., RVM hidden tensors). Can run decoupled at 30 Hz while Render runs at 60 Hz. | 30–60 Hz (Async) |
| **Control Thread** | Runs Wasm `update()` under fuel/epoch limits, validates plugin command/uniform output, hosts the epoch ticker (AM-16). The render thread consumes validated output and never validates (03 §5). | Same cadence as capture arrival; §5 control row (0.5 ms) is this thread's budget |
| **Render Thread** | Owns the `wgpu::Device` & `wgpu::Queue`. Uploads uniforms, dispatches the WGSL render graph, and schedules virtual camera readback. | Pipeline cadence = capture arrival (AM-19); §5 compositing row is its budget |
| **Output Thread** | Drains completed frames from the GPU staging ring buffer (or DMA-BUF handles) and writes YUYV/NV12/RGB frames to the virtual camera sink. | Sink-paced (DQBUF / client consumption); §5 output row is its budget |
| **UI Thread** | Runs the desktop control surface (`egui`/`iced`), handles user sliders, layer reordering, and asset loading. Sends immutable `PipelineConfig` snapshots to the Render Thread. | Monitor refresh rate |

Pacing rule (AM-19): the pipeline is paced by **capture arrival** — the camera's negotiated FPS is
the pipeline's cadence; 30 Hz cameras are first-class, not an edge case. No thread owns a 60 Hz
clock; preview cadence is the UI thread's own (05 §2), and sinks pace themselves via their buffer
queues. The earlier "Locked 60 Hz" cadences described the 1080p60 test case, not a contract.

"Lock-free" bounds the channels, not `wgpu`: `wgpu::Queue` is internally mutexed, and four threads
submit to it per frame — io (ingest), ai (mask upload), render (all compositor passes + pack), UI
(preview) (AM-24). Four submits/frame is an accepted cost, recorded here so the claim is precise;
the render-loop allocation bans apply on top of it.

---

## 3. Pipeline Stages & Technical Design

### Stage 1: Capture & GPU Ingest
* **Capture:** Use `nokhwa` (cross-platform) or native `v4l` / `pipewire-rs` on Linux for lowest latency. Request raw `NV12` or `YUYV` at 1080p60 (avoiding `MJPEG` CPU decoding overhead when USB bandwidth permits). USB bandwidth decides what "permits" means (AM-14): raw 1080p60 is 4.15 MB/frame ≈ 249 MB/s, beyond USB2 (~35 MB/s usable), so **on a USB2 webcam the only 1080p60 mode is MJPG** — its CPU decode is a priced §5 row, not an excluded cost, and the decode library is libjpeg-turbo/mozjpeg, never a pure-Rust baseline decoder on the hot path. Gate `nokhwa`'s default `decoding` feature explicitly: it pulls in mozjpeg, which needs `nasm` on x86, and Xcode's bundled `nasm` is too old (Homebrew nasm on macOS) — see §8.2.9.
* **Color Conversion:** Land the raw YUV bytes in a `wgpu::Buffer` (`Queue::write_buffer`), then
  unpack `NV12`/`YUYV` $\rightarrow$ `Rgba8Unorm` in a **WGSL Compute Shader**. Uploading raw YUV
  into a staging *texture* is not available in stock `wgpu`: `NV12` is multi-planar and
  sample-only (no `COPY_DST`, no compute writes, every view needs a `TextureAspect`), and `YUYV`
  is not a `wgpu` texture format at all — see §8.2.1 ($\sim 0.1\text{ ms}$ either way).
  Range/matrix rule (AM-17): V4L2 and MSMF deliver **limited-range** (60–255) YUV, 1080p HD
  sources are BT.709, legacy V4L2 SD is BT.601; range and matrix ride as uniforms in the unpack
  *and* pack shaders (`01` §4, `04` §7) so preview and the sink's read of the same stream match.

### Stage 2: Inference Plane (Model-Agnostic AI)
Owned entirely by the `greencam` host so plugins never run heavy ML on the CPU.
* **Runtime:** `ort` (ONNX Runtime) configured with GPU Execution Providers: **ROCm / MIGraphX** (AMD), **CUDA / TensorRT** (Nvidia), **CoreML** (macOS), and **DirectML** (Windows). Register them in preference order so an unsupported operator falls back per-op instead of failing the session. Two constraints the crate docs make explicit: EP availability comes from the linked ONNX Runtime binary, not from the Cargo feature (MIGraphX is not in the prebuilt set — AMD support means self-building ONNX Runtime and pointing `ORT_LIB_PATH` at it), and CoreML needs `with_subgraphs()` + `with_compute_units(CPUAndNeuralEngine)` for RVM-style recurrent graphs. If every EP fails to register, `ort` drops to CPU silently: surface "GPU provider: none" in the UI (§8.2.5).
* **Model-Adapter Trait:** Abstracts stateless and stateful models behind a single interface:
  ```rust
  pub trait VisionModel: Send {
      fn id(&self) -> &str;
      fn input_spec(&self) -> TensorSpec; // e.g., 256x256 RGB
      // AM-8: a core signature names only core data plus opaque handles. `input.slot` is the
      // model-input readback ring slot (the readback below), resolved by greencam-gpu; the mask
      // is written into the handle the render plane allocated.
      fn infer(&self, input: &ModelInput, mask: &mut MaskHandle) -> Result<(), PipelineError>;
      fn reset_state(&mut self); // Clears recurrent tensors on scene change
  }
  pub struct ModelInput { pub slot: u32, pub layout: FrameLayout }
  pub struct MaskHandle { pub handle: u32, pub layout: FrameLayout } // value allocated by greencam-gpu
  ```
* **Matting Strategy:** Ship **MODNet (Apache-2.0)** as the built-in stateless default, and support **RVM (GPL-3.0)** as an optional user-loaded model plugin to preserve permissive licensing while offering flicker-free recurrent matting.
* **Shared Capability Deduplication:** If multiple plugins declare `requires: ["face_landmarks"]`, the Inference Plane runs the model **once per frame** and broadcasts the small 1D keypoint array to all subscribed Wasm plugins, while keeping 2D spatial masks (like background alpha mattes) in VRAM.
* **Model-input readback (the honest CPU-contact rule, AM-13):** per-frame CPU contact is exactly
  four things — ingest staging of raw capture bytes; the 3-slot mapped readback ring to CPU sinks;
  the **model-input ring of 2 ping-pong RGB8 slots** feeding the inference plane (slot bytes
  $w \cdot h \cdot 3$: 196,608 B at 256², 786,432 B at 512²); and the **mask upload** from the CPU
  side of `ort`'s output into the mask texture (65,536 B for MODNet `R8Unorm` at 256², 262,144 B
  for RVM `Rgba8Unorm` at 256²; `02` §6's write-path input, enumerated here so the count is
  honest). The f32 tensor `ort` consumes (256²×3×4 = 786,432 B) is assembled **CPU-side from the
  RGB8 slot** by the inference thread — f32 never crosses the bus, so the slot byte count is the
  bus number (this closes the f32-vs-RGB8 contradiction in `02` §4). The second slot is what makes
  "`the render thread never blocks on inference`" (`02` §5) true: while inference maps one slot,
  render writes the other. Whole-frame 1080p CPU copies stay banned; the readback and mask-upload
  costs are measured lines in the M2 gate, not assumptions.

### Stage 3: Control Plane (Wasm Plugin Sandbox)
* **Runtime:** `wasmtime` (or `extism` built on `wasmtime`) with fuel/epoch interruption enabled so a misbehaving plugin cannot stall the 16.67 ms render loop.
* **Plugin Package Format (`.gcplug` / folder):**
  * `manifest.toml`: Declares plugin metadata, UI parameters (sliders, color pickers, toggles), required AI capabilities, and WGSL render passes.
  * `plugin.wasm`: Implements `init()`, `update(dt, ui_params, ai_landmarks) -> UniformBytes`.
  * `shaders/*.wgsl`: Validated and compiled by `wgpu`/`naga` at plugin load time (never on the hot render thread).
  * `assets/`: Bundled PNGs, LUTs, or animated GIFs.

### Stage 4: Render Plane (Multi-Layer Compositor)
The Render Plane executes a **Directed Acyclic Graph (DAG)** using two **Ping-Pong `Rgba8Unorm` textures** (`TexA` and `TexB`) to avoid allocating per-layer render targets.

* **Layer Stack Execution Order:**
  1. **Base Layer:** Raw camera frame (color-converted).
  2. **Segmentation / Background Layer:** Applies the VRAM alpha matte from MODNet/RVM to replace, blur, or dim the background.
  3. **Filter Layers (Chained):** Color grading, LUTs, chromatic aberration, stylization shaders (each reads `TexA`, writes `TexB`, then swaps).
  4. **Addon & Overlay Layers (PNG / Animated GIF / Stickers):** Alpha-blended quads positioned via Wasm uniforms (e.g., anchored to face/hand landmarks).
* **PNG & Animated GIF Engine:**
  * Decoded asynchronously on a background worker thread using the `image` and `gif` crates.
  * **PNGs** are uploaded once to a `wgpu::Texture`.
  * **Animated GIFs** are decoded into a **`wgpu::Texture` 2D Array** (or packed into a texture atlas) in VRAM with a frame-delay table. On each render tick, the host selects the active array slice based on monotonic elapsed time—zero CPU decoding during streaming.

### Stage 5: Preview Window & Virtual Camera Output
* **Preview Window (Zero-Copy):** The desktop UI shares the exact same `wgpu::Device` as the Render Plane. The final composited texture is bound directly as an image widget in the UI viewport with zero memory copies (`egui` does this through `TextureId::User` + a `PaintCallback`; `egui_wgpu::Renderer::render` draws into a caller-owned pass — call `update_buffers()` first and pass the pass through `forget_lifetime`, §8.1).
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
  * **Async Readback (Avoiding Pipeline Stalls):** For sinks that require CPU memory (like `v4l2loopback`), run a WGSL compute shader to pack `Rgba8` $\rightarrow$ `NV12`/`YUYV` on the GPU (cutting bandwidth by 50–62%, to be measured at M6), then copy into a **3-slot ring buffer of mapped `wgpu::Buffer`s**. Reading frame $N-1$ while the GPU renders frame $N$ eliminates PCIe synchronization stalls. This ring is one of the four per-frame CPU contacts (the Stage 2 model-input ring and the mask upload it pairs with, and ingest staging, are the others — AM-13); whole-frame 1080p CPU copies stay banned.
  * **Slot ownership (AM-26):** a slot belongs to the **render thread until published**, then to
    the **sink thread until released**; a publish is `(slot, frame_seq, complete)`. A stalled
    consumer keeps the slot it holds and render's wrap-around **skips held slots**, writing the next
    free one — so a consumer that never calls `DQBUF` never sees a torn frame and never blocks
    render (latest-frame-wins on the write side, not on the read side). The render thread never
    touches a published slot; the sink thread is the only reader of slot memory. Thread split of
    the frozen `Output` trait: `submit` runs on the render thread (it names the published slot),
    drain runs on the output thread, which reads only published slots — no `Output` method that
    locks a mutex per frame, which `04` §9 bans.
  * **DMA-BUF is a spike, not v1:** stock `wgpu` imports external DMA-BUFs (Vulkan, single-plane) but has no sound export path for a texture it allocated — see §8.2.3. Ship the async-readback path as default and put DMA-BUF behind a feature flag with its own milestone.

---

## 4. Desktop UI & Control Surface

**Recommended Toolkit:** `egui` (via `eframe` with `wgpu` backend) or `iced` (native `wgpu` backend). Both allow embedding the live `wgpu::Texture` preview directly without IPC serialization overhead (unlike webview-based frameworks like Tauri, which struggle with 60 FPS zero-copy video previews).

**Core UI Panels:**
* **Live Viewport:** Real-time 60 FPS preview with optional overlay toggles (FPS/frame-time graph, AI landmark debug view, safe-area guides).
* **Layer Stack Panel:** Drag-and-drop reordering, visibility toggles, opacity sliders, and blend modes for filters, PNGs, and GIFs.
* **Dynamic Inspector:** Auto-generates sliders, dropdowns, and color pickers directly from each active plugin's `manifest.toml`.
* **I/O Bar:** Source camera selector (resolution/FPS), AI model selector (MODNet/RVM + GPU provider status), and Virtual Camera Start/Stop toggle.

---

## 5. Latency Budget (1080p @ 60 FPS = 16.67 ms)

| Stage | Target Time | Notes |
| :--- | :--- | :--- |
| Camera Capture + Upload + YUV$\rightarrow$RGB | $\sim 1.5\text{ ms}$ | Hardware DMA + WGSL compute shader; **raw NV12/YUYV at 1080p60 requires USB3-class bandwidth** (AM-14) |
| MJPG 1080p60 decode + full-frame upload | $\le 5.0\text{ ms}$ (proposed; measured at M1) | The USB2 mainstream: MJPG is the only 1080p60 mode most installed webcams offer. libjpeg-turbo/mozjpeg decode 2–5 ms + 8.3 MB/frame upload, charged to **this row** (AM-14), never excluded from the GPU-EP budget. Printed as its own stage in the per-stage histogram; the 16.67 ms claim is conditional on camera class, which is the truth |
| AI Inference (Matting / Landmarks) | $\sim 3.0\text{--}6.0\text{ ms}$ | GPU EP (`ort`); decoupled to 30 Hz if $> 8\text{ ms}$ |
| Wasm `update()` (All Active Plugins) | $\sim 0.5\text{ ms}$ | Pure math + uniform serialization; executed and validated on the Control Thread (AM-16) |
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
call feels. Pipeline depth (output designed 1 frame behind, the 3-slot ring, the sink's own buffer
queue) inflates glass-to-glass to several frame periods, and no §5 row priced that until now.

| Metric | Target | Notes |
| :--- | :--- | :--- |
| Glass-to-glass latency, capture→v4l2loopback out | median ≤ **3 frame periods** (50.0 ms at 60 fps; 100.0 ms at a 30 Hz camera), p95 ≤ 4 periods | The floor is arithmetic, not a wish: output is designed 1 frame behind + ring in-flight 1 + consumer queue ⇒ **≥3 periods at the design's own depth**. Measured by frame-stamp echo (carrier: a test-mode seq watermark in the packed frame's first row, off in release; release builds pair by frame content-hash), reported at the M6 gate (spike 9.7-3), re-run M8/M9 (rows in `06-roadmap.md`) |
| Stretch target | 2 periods (33.3 ms at 60 fps) — reachable **only** with ring depth 2 *and* the consumer queue at the v4l2loopback default (`max_buffers = 2`, cap 32, a module parameter) | Recorded as an M6 variant measurement, **not** a v2.0 gate: the 2-period target is unreachable at depth 3 with any consumer queue ≥2, so it is not promised (AM-15) |
| Depth rules | Ring depth stays 3; the ring is pipelining, not a queue — the sink always takes the newest complete slot (latest-frame-wins). v4l2loopback queue depth is consumer-side: default 2, raisable only by module parameter, recorded at M6 | Depth beyond the in-flight pair buys no latency; it hides the stall this row measures |

This budget assumes a **GPU execution provider**. Published whole-pipeline CPU numbers (Intel i7-13620H, 640×480) are MODNet@256px ≈20 FPS, RVM@ratio 0.4 ≈25–29 FPS, BodyPix ≈10 FPS: a CPU-only fallback at 1080p60 is not reachable, so the CPU path gets its own stated target (256px input, ≥20 FPS) and the downscale ratio lives in configuration, not in code (§8.2.10).

**CPU-fallback budget** — the same stages on the 256 px path with no GPU execution provider. The
2/35/2/5/2 ms split is an **allocation** from the 50 ms/frame target (20 FPS), not a measured
per-stage profile: §8.2.10's published v1 numbers (MODNet@256 px ≈20 FPS, RVM@ratio 0.4 ≈25–29 FPS,
BodyPix ≈10 FPS) are whole-pipeline totals, not per-stage shares. The split is validated at the M-C1
gate, and every share that fails there is re-baselined with a measured number.

| Stage | Ceiling | Notes |
| :--- | :--- | :--- |
| Capture + Ingest | ≤ 2 ms | CPU-side staging of raw bytes; no GPU unpack pass (§8.2.1) |
| Preprocess + Inference + Postprocess | ≤ 35 ms | MODNet@256 px on the CPU EP (§8.2.10) |
| Control (all active plugins) | ≤ 2 ms | `update()` + uniform serialization |
| Composite | ≤ 5 ms | CPU compositing path |
| Output | ≤ 2 ms | Packing + readback into the sink |
| **Total** | **50 ms/frame** | **256 px input, ≥ 20 FPS** |

---

## 6. Recommended Cargo Workspace Layout

```text
greencam/
├── Cargo.toml                  # Workspace root
├── boneyard/                   # Frozen v1 JS app (fixes only; published by netlify.toml)
├── crates/
│   ├── greencam-core/          # Pipeline graph, layer types, lock-free state channels
│   ├── greencam-io/            # Camera capture (nokhwa/v4l) & Virtual Cam sinks (PipeWire/v4l2loopback)
│   ├── greencam-ai/            # ort wrapper, VisionModel trait, MODNet/RVM adapters
│   ├── greencam-plugin/        # Wasmtime/Extism host, manifest parser, uniform ABI
│   ├── greencam-gpu/           # wgpu device, ping-pong compositor, WGSL shaders, PNG/GIF texture manager
│   └── greencam-ui/            # Desktop app binary (egui/iced) wiring all crates together
└── plugins/                    # Example first-party plugins (blur, color-grade, gif-sticker)
```

Dependency direction is one-way and acyclic. Accepted edges (AM-4/AM-5): `greencam-ui` →
{`io`, `ai`, `plugin`, `gpu`}; `greencam-io` → {`core`, `gpu`}; `greencam-ai` → {`core`, `gpu`};
`greencam-plugin` → `core`; `greencam-gpu` → `core`. The `io → gpu` and `ai → gpu` edges carry the
`CapturedFrame`→texture handoff (§9.1) and the model-input readback ring (§3 Stage 2);
`greencam-plugin` never depends on `io`, `ai`, or `gpu`, and `gpu` never depends on `io`, `ai`,
`plugin`, or `ui`. `greencam-core` links nothing — not `wgpu`, `ort`, `wasmtime`, a camera
framework, or a display server — it holds the pipeline graph, layer types, and the
`Capture`/`Output`/`VisionModel` traits. Platform frameworks are linked only in `greencam-io`,
split by `#[cfg(target_os)]`, and per-OS dependencies are Cargo features, so a Linux build never
links the `windows` crate and a Windows build never links `objc2-*` (§9.6). The macOS camera
extension is a Swift/ObjC target outside the workspace, fed by `greencam-io` to the extension as
IOSurface-backed `CMSampleBuffer`s (§9.3); whether the handoff is IOSurface or shared memory is the
**open** spike §9.7-1 (§8.4), so no mechanism is claimed as settled here.

---

## 7. Key Risks & Mitigations

* **GPU Driver Hangs (TDR) from Plugin Shaders:** `wgpu` validates and instruments accesses, so out-of-bounds VRAM reads are caught — but that is not loop protection, and a `loop`/`while` in a third-party WGSL shader can freeze the GPU. *Mitigation:* lint **every** shader at load and reject unbounded loops — `03` §6 validates all plugins and applies the stricter static-trip-count rule to unsigned packages, and v2.0 **has** unsigned (therefore untrusted) packages because AM-4 enforces no signatures: the adversary is present in v2.0, so the lint ships in v2.0 (AM-21). Keep the trust flag for the wider resource ceilings, and register `Device::set_device_lost_callback` (the current wgpu surface, taking `DeviceLostReason` + message; the pre-22 name was `on_device_lost`) to recreate the render pipeline (recovery drops frames by design — §8.2.6, §8.3).
* **Licensing Contamination (GPL vs. Apache-2.0):** Bundling RVM weights directly in the binary forces GPL-3.0. *Mitigation:* Keep `greencam` Apache-2.0, ship MODNet by default, and load RVM dynamically from a user-selected directory at runtime.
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
   default/optional split in §7 is correct. Also avoid the `virtualcam` crate (AGPL-3.0; Windows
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
    640×480): MODNet@256 ≈20 FPS, RVM@ratio 0.4 ≈25–29 FPS, BodyPix ≈10 FPS. A CPU-only fallback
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
    /// Enumerate, open, then pull frames. `poll` is latest-frame-wins: it never blocks, and hands
    /// back staged raw bytes plus their FrameLayout; the RGBA texture exists only after the unpack
    /// compute pass runs on the render thread (§3 Stage 1).
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError>;
    fn poll(&mut self) -> Result<Option<CapturedFrame>, HostError>;
    /// Permission state is queryable before opening, so the UI can prompt deliberately.
    fn permission(&self) -> PermissionState;
}

/// `poll` hands back staged raw bytes; the render thread unpacks them into the RGBA texture.
pub struct CapturedFrame { pub staging: BufferHandle, pub layout: FrameLayout }

/// Core signatures name core data plus opaque handles only (AM-8, AM-12). The value behind
/// `FrameHandle` is allocated and resolved by `greencam-gpu`, as with `BufferHandle`.
pub struct FrameHandle { pub handle: u32, pub layout: FrameLayout }

pub trait Output: Send {
    /// Preview | VirtualCamera | Bridge — the in-app preview is a sink like any other.
    fn kind(&self) -> SinkKind;
    /// Ready | PermissionDenied (denied_by: policy \| tcc \| consent \| portal) | NeedsSystemInstall
    /// | ProducerNotConnected (§9.5). There is no DisabledByPolicy sink state.
    fn state(&self) -> SinkState;
    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError>;
    /// Render-thread handoff: no allocation, no blocking, drops by design if the sink is behind.
    fn submit(&mut self, frame: FrameHandle) -> Result<(), HostError>;
}
```

Five rules make the seam real rather than decorative:

1. A type naming an OS object (`CMSampleBuffer`, `ID3D12Resource`, a V4L2 buffer index) may appear
   **only** inside a `greencam-io` backend module. `GpuFrame` is the shared handle **defined in
   `greencam-gpu`**: a `wgpu` texture plus the `FrameLayout` from `greencam-core`. `Capture::poll`
   hands back `CapturedFrame { staging: BufferHandle, layout: FrameLayout }` — raw bytes uploaded
   into a GPU buffer, not a texture; the RGBA texture exists only after the unpack pass on the
   render thread. `Output::submit` names `FrameHandle`, never `GpuFrame` (AM-12): an opaque index
   whose texture `greencam-gpu` allocates and resolves, the same precedent as `BufferHandle`.
2. The in-app preview is a `SinkKind::Preview`, not a special case. It is the only sink with no
   install, signing, registration, or permission step — so it is always the degradation target.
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
| Rust path | `nokhwa` `input-native`, or `v4l` directly | `nokhwa` `input-native` (AVFoundation) | `nokhwa` `input-native` (MSMF) |
| Native formats at ingest | `YUYV`, `NV12`, `MJPG` | `420v`, `420y`, `24`, `MJPG` | `NV12`, `YUY2`, `RGB32`, `MJPG` |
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
macOS also needs a placeholder frame on the source stream when no producer is feeding it, so the
device never shows black-and-dead in a client's camera picker. The **extension target produces that
placeholder itself** (AM-24): it owns the source stream, so it enqueues its own frame when the sink
stream has been quiet past a set interval — `greencam-io` never injects frames into the extension.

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
  workspace is OS-blind. Per-OS dependencies are Cargo features, so a Linux build never links
  `windows`, and a Windows build never links `objc2-*`.
* Targets: `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`,
  `x86_64-pc-windows-msvc`. MSRV is per crate (§9.6 is the authority; AM-7 records the plugin-host
  pin), not one workspace floor: `ort` raises the
  inference crate above the rest (§8.2.5).

  | Crate set | MSRV | Source |
  | :--- | :--- | :--- |
  | `core`, `io`, `gpu`, `plugin` | 1.88 | no linked crate raises it (AM-5) |
  | `greencam-ui` | 1.92 | `egui`/`eframe` 0.35 MSRV 1.92 (advisor research pass, Dec 2026); **pin `egui = 0.35`** — 0.36+ declare MSRV 1.95, so an egui upgrade raises the UI and app floors to 1.95 and needs a new MSRV row |
  | `greencam-ai` | 1.92 | `ort` **2.0.0-rc.15** MSRV 1.92 — version-specific (rc.11–13 declare 1.88, rc.14–15 declare 1.92); the pin is **forced**, not chosen: `ort` has no stable 2.x release and 1.16.3 is yanked (§8.2.5, roadmap M0 ladder) |
  | shipped app (whole workspace) | 1.92 | the `greencam-ai` and `greencam-ui` floors propagate |

  Rule: a crate **inherits the MSRV of what it links**, so its floor is set by its own dependency
  graph, never by a workspace convention (advisor research pass, Dec 2026).
* Toolchain by OS: Linux — libc/ioctl only, no frameworks; macOS — full Xcode for the extension
  target, Homebrew `nasm` for nokhwa's `decoding` feature (§8.2.9), codesign/notarize in the release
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
   no per-frame `CVPixelBufferLockBaseAddress`).
2. **Windows**: `MFCreateVirtualCamera` + registered COM media source, `CurrentUser` access,
   1080p60 in the Camera app, OBS, Edge. Accept: end-to-end capture→camera latency, and whether the
   frame server accepts a `MFCreateDXGISurfaceBuffer` (GPU) buffer or forces the 2D CPU path.
3. **Linux**: v4l2loopback mmap write, YUYV 1080p60, consumed by OBS **and** Chrome (the
   `exclusive_caps=1` check).
4. **Seam honesty**: the same render thread and the same pipeline code drive preview on all three OS
   with no `#[cfg]` outside `greencam-io`.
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

## 10. Contract rulings (AM-1 … AM-27)

The design docs in `docs/design/` implement these rulings. A ruling is the record of *what was
frozen and where it is consumed*; re-opening one needs a new challenge entry in
`docs/design/00-component-map.md`, not an edit to this table. Numbers below are §5 rows or
measurements, never new thresholds; AM-15, AM-25 and AM-27 therefore write their number
into §5 (a gate row, a target row, a ceiling) and §10 only quotes it. AM-1 … AM-12 closed the wave-2 contract reviews; AM-13 … AM-27
are the lead's rulings on the 2026-12-11 architecture review (PR #22) and on the adversarial audit of
that review, opened as challenge rows **C10 … C18** in `00` §6 before being ruled here.

| Ruling | What it froze | Consumed by |
| :--- | :--- | :--- |
| AM-1 | `GpuFrame`, `IngestContext` (device + queue + pre-sized staging, built once) and `MaskHandle` live in `greencam-gpu`; `greencam-core` is OS-blind **and** GPU-blind (`FrameFormat`, `FrameLayout`, geometry only). `greencam-io` links wgpu and calls `device`/`queue` for ingest and readback but never owns the `Device`; the new edge `io → gpu` is acyclic and `gpu` links no platform framework. | `00` §2–§3 sketches, `01` §2, `04` §2 |
| AM-2 | `SinkState` is exactly the seven §9.5 names; policy denial reports as `PermissionDenied` with a machine-readable `denied_by` detail (`policy` \| `tcc` \| `consent` \| `portal`). JPEG/MJPEG CPU decode is charged to the CPU-fallback row only, and the chosen decode mode is printed in diagnostics. `kCVPixelFormatType_24RGB` and `24BGR` are both accepted ingest formats with the byte order recorded per device. PipeWire Video/Source + `pw-v4l2` is a second Linux `Output` backend inside `greencam-io` `backend-linux` (`SinkKind::VirtualCamera`, named `pipewire`), not a new plane. DirectShow stays unspecified until spike §9.7-2 reports numbers. | `01` §5–§6, `05` §5 |
| AM-3 | Allowed CPU contact per frame: ingest staging, the 3-slot mapped ring, and **one model-input-sized readback** (196,608 B at 256², 786,432 B at 512²) feeding the inference plane; whole-frame 1080p copies stay banned and the readback cost is a measured line in the M2 gate. `greencam-ai → greencam-gpu` is an accepted edge; `MaskHandle` is an opaque `u32` from the gpu texture manager plus `FrameLayout`. Pipeline-side failures use `PipelineError`, never a sink state. Gates reuse §5 numbers only. `MatteEdge` is owned by the render plane. Registry keys `matting.modnet.v1`, `matting.rvm.v1`; `landmark.*` reserved and out of scope for v2.0. TensorRT engine cache lives in the OS app-config dir, never the repo. | `02` §5–§8, `04` §7, `06` §2 |
| AM-4 | `DrawCommand`, `ParamBlock`, `ParamWrite` and `CommandBatch` are plain `#[repr(C)]` records defined in `greencam-core`; the per-frame plugin return is `CommandBatch { param_writes: [ParamWrite; 8], commands: [DrawCommand; 16] }`, capacity checked against device limits at load, zero allocation per frame. `greencam-plugin → greencam-core` is its only crate edge. `PluginState` = `Enabled`, `Disabled`, `Trapped`, `Rejected(reason)`; an `api_version` mismatch is `Rejected(api_version)` with no conversion. v2.0 enforces no plugin signatures: installing is the user's act, and the local trust flag gates untrusted WGSL. CPU-fallback control share ≤ 2 ms. | `03` §2–§7, `05` §3 |
| AM-5 | Prohibitions stated as edges that must not exist: `core` depends on nothing; `plugin` never on `io`/`ai`/`gpu`; `gpu` never on `io`/`ai`/`plugin`; `io` never on `ai`/`plugin`/`ui`; `ai` never on `io`/`plugin`/`ui`. `Capture::poll` returns `CapturedFrame { staging: BufferHandle, layout: FrameLayout }` — raw bytes in a GPU buffer; the RGBA texture exists only after the unpack pass on the render thread. v2.0 is chain-only DAG (fan-out/merge → `PlanRejected`) and text rendering is out of scope. `Device::lose()` is a pre-M3 spike. Pipeline cache stays OPEN with churn measured at M3. `GpuLimits` and texture budgets are **proposed load-time ceilings verified at the M3 gate**, and the 50–62% PCIe saving is "to be measured at M6". | `00` §3, `01` §2, `04` §2–§6 |
| AM-6 | Render-loop invariants: a pass reads read-only **source** textures (camera base, background, sticker) and writes the ping-pong target — no pass reads and writes the same target, which is what "chain-only" means. Device-lost rebuild re-issues `IngestContext` to `greencam-io` and republishes texture handles. All GPU memory is allocated by the render thread at startup and shared to sinks; sinks never allocate. Matte/filter uniforms live in a pre-sized dynamic uniform buffer written per frame (`Queue::write_buffer`); a plan rebuild happens on structural change, not on a slider. Preview targets 60 fps and sheds to 30 fps only while the system gate is exceeded; the pipeline never sheds. `PipelineError` gains `AssetBudgetExceeded`. The per-sink format/stride table is owned by `01` with a "measured at M6" gate. On the CPU fallback the preset is clamped to M256 (§8.2.10) and the clamp is shown in diagnostics; `PlanRejected` is not a preset mechanism. | `01` §7, `04` §2–§8, `05` §2–§4 |
| AM-7 | Dependency facts from the advisor research pass (Dec 2026): wasmtime latest stable 51.0.1 has MSRV 1.97 (the 1.94 figure was 46.0.1 and is stale), so the plugin host is pinned to **36.0.24** — MSRV 1.86, Apache-2.0 WITH LLVM-exception — the most recently patched release meeting the 1.88 crate gate — 37.0.3 (MSRV 1.87) and 38.0.4 (MSRV 1.88) also qualify, so the criterion ("most recently patched") is recorded with the pin: pin recorded at M4, ladder re-checked at M0; `extism` 1.41.0 is BSD-3-Clause (permissive with attribution, allowed, listed in the license inventory, **not** Apache-2.0); `countme` 3.0.1 is MIT OR Apache-2.0 and stays a bench/dev dependency. macOS has three camera surfaces and each remediation string names the one holding the control: app camera access (TCC) in `System Settings` › Privacy & Security › Camera (macOS 13+; macOS 12 and earlier: `Security & Privacy` › Privacy › Camera); the one-time **Allow** of a newly installed camera extension in the blocked-extension prompt inside `Privacy & Security`, answered by an admin and offered only for a Developer ID-signed, notarized app in `/Applications`; and the persistent enable toggle in `General` › `Login Items & Extensions` › **Camera Extensions**. GPU recovery is an amdgpu module parameter (`amdgpu.gpu_recovery`, read-only at runtime, so set at driver load; its `-1` auto default already enables recovery on current ASICs and `=1` matters only on legacy ones) — the test trigger is the debugfs read `/sys/kernel/debug/dri/N/amdgpu_gpu_recover`, never a `v4l2loopback` modprobe option. License inventory stays: MODNet Apache-2.0 bundled, RVM GPL-3.0 user-loaded, `virtualcam` AGPL-3.0 excluded, GStreamer LGPL/GPL rejected, NDI proprietary and bridge-only behind a feature flag. | `00` §3, `01` §6, `03` §3, `05` §5, `AGENTS.md` |
| AM-8 | Core signatures are blind: a trait declared in `greencam-core` names only core data plus opaque handles — no `wgpu`, OS or `ort` type in a signature. `MaskHandle` is the plain core record `{ handle: u32, layout: FrameLayout }`, its value allocated and resolved by the `greencam-gpu` texture manager, and the model-input slot is `ModelInput { slot: u32, layout: FrameLayout }` naming the AM-3 readback ring slot, so `VisionModel::infer(&self, input: &ModelInput, mask: &mut MaskHandle) -> Result<(), PipelineError>` writes the mask into the handle the render plane allocated — the AM-4 `DrawCommand` precedent. | `00` §2 sketches, `02` §2, `04` §1, `04` §8 |
| AM-9 | The two host vocabularies are distinct and each has an exact name set: `SinkState` (UI-facing, 7) = `Ready`, `PermissionDenied`, `NeedsSystemInstall`, `DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `GpuDeviceLost`; `HostError` (seam-facing, 7) = `PermissionDenied`, `NeedsSystemInstall`, `DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `BackendMismatch`, `GpuDeviceLost`. `HostError::BackendMismatch` (build/config feature-selection failure, the §8.2.6 HAL mismatch) surfaces in the UI as `SinkState::NeedsSystemInstall` with a remediation naming the correct build and is never its own UI state. | §9.5 table, `00` §2, `01` §6 |
| AM-10 | Unsafe scope, recorded as a ruling: `unsafe` is confined to `greencam-io` platform modules, `greencam-gpu` HAL interop (`as_hal` / `create_texture_from_hal`) and the plugin FFI boundary, each block carrying a `// SAFETY:` line; panics never cross `extern "C"` (`catch_unwind` at every boundary). | `00` §3 C6, `01` §7, `04` §1, `AGENTS.md` |
| AM-11 | Gate citation rule: a slice doc states its own §5 row targets and points to `docs/design/06-roadmap.md` for milestone gates; milestone/gate numbers live only in `06-roadmap.md`. | `00` §5, `01` §3–§5, `02` §7, `04` §10–§11 |
| AM-12 | AM-8 extends to the output seam: no `greencam-gpu` type appears in a core signature, so `Output::submit` takes `FrameHandle { handle: u32, layout: FrameLayout }` — a plain `greencam-core` record whose value the `greencam-gpu` **texture manager** allocates and resolves; the precedents are `BufferHandle` (AM-5, allocated by the gpu **staging/buffer** manager, not the texture manager) and `MaskHandle` (AM-8). Output slots are a **pre-allocated stable pool** — the ping-pong pair and the 3-slot ring, allocated at startup (`04` §3, §7): `submit` resolves an existing slot and allocates nothing per frame. A handle generation bumps on evict/reload and **on device-lost: the manager bumps generation and republishes every handle**, so a stale handle is caught at resolve time — a `submit` carrying a stale `FrameHandle` returns `HostError::DeviceLost`, which surfaces as `SinkState::GpuDeviceLost` (AM-9); no new error name is added to the frozen set. `GpuFrame` stays the gpu-side object that `greencam-io` receives from `IngestContext` and hands to sinks through the interop module. | `00` §2–§3, `01` §2, `04` §1, §2, §5, design doc §9.1 |
| AM-13 | Model-input readback reconciled to one honest number and a non-blocking ring (challenge C10): the slot crossing the bus is **RGB8** — `w·h·3` = 196,608 B at 256², 786,432 B at 512² (`04` §7's numbers, §3 Stage 2) — and the f32 NCHW tensor `ort` consumes (786,432 B at 256²) is assembled **CPU-side from the slot** by the inference thread, never crossing the bus; the model-input ring is **2 slots ping-pong**, so render never blocks while inference maps a slot (`02` §5's rule, made implementable); the **mask upload** (`ort` CPU output → mask texture, 65,536 B MODNet `R8Unorm` at 256² → 1,048,576 B RVM `Rgba8Unorm` at 512²) is enumerated as the fourth allowed per-frame CPU contact. §3 Stage 2 carries the four-contact list; `02` §4 carries the format path. Readback + upload costs are measured lines at the M2 gate. | `02` §4–§5, `04` §7, `06` §1–§2 (M2), design doc §3 Stage 2 |
| AM-14 | MJPG 1080p60 is the mainstream capture mode and is priced in the §5 **GPU-EP** budget: a decode + full-frame-upload row (proposed ≤ 5.0 ms, measured at M1, its own stage in the per-stage histogram), decode via libjpeg-turbo/mozjpeg, chosen decode mode printed in diagnostics (the AM-2 visibility rule stands). The AM-2 clause "charged to the CPU-fallback row **only**" is superseded. Raw 1080p60 needs USB3-class bandwidth: YUYV/NV12 1080p60 ≈ 248.8 MB/s against the USB2 high-speed isochronous ceiling of 24.6 MB/s (3 × 1024 B × 8000 microframes). What the row costs the total is AM-25's ruling, not a footnote. (Challenge C11.) | `01` §3, §8, `02` §5, `06` §1–§2 (M1, M-C1), design doc §3 Stage 1, §5 |
| AM-15 | §5 gains an **end-to-end latency** block: glass-to-glass capture→v4l2loopback, measured by frame-stamp echo, **median ≤ 3 frame periods, p95 ≤ 4** at the design's own depth — 50.0 ms median at 60 fps, 100.0 ms at a 30 Hz camera. The floor is arithmetic, not a wish: output 1 frame behind + ring in-flight 1 + the consumer's own queue ⇒ ≥ 3 periods. The 2-period figure is kept as an **M6 stretch measurement**, reachable only at ring depth 2 with the consumer queue at the v4l2loopback default (`max_buffers = 2`, cap 32, a module parameter); it is not a v2.0 gate. Ring depth stays 3 — pipelining, not a queue: the sink takes the newest complete slot; queue depth is recorded at M6. The busy-time rows and this latency row are different metrics; passing one says nothing about the other. (Challenge C12.) | `01` §5, `06` §1–§2 (M6, M8, M9), design doc §5 |
| AM-16 | The thread census is **six**: §2 gains the **Control Thread**, which runs Wasm `update()` under fuel/epoch, validates command/uniform output, and hosts the epoch ticker; the §5 0.5 ms control row is its budget. The render thread consumes validated output and never validates, which is what `03` §5's "control thread" always named — it is now a §2 row, and `03` §7's ticker has a home. No thread census outside §2. (Challenge C13.) | `03` §1, §5, §7, `05` §2, design doc §2 |
| AM-17 | The YUV range/matrix rule covers every ingest format, not just the macOS rows: **limited-range (60–255) default**; BT.709 matrix for ≥720p sources, BT.601 for legacy V4L2 SD; range and matrix are **uniforms in one shader**, not variant shaders (`01` §4's 420v/420y precedent generalized); the identical matrix applies to `pack_nv12`/`pack_yuyv` so preview and sink pixels agree. (Challenge C14.) | `01` §4, `04` §7, design doc §3 Stage 1 |
| AM-18 | The closed `PipelineError` set (AM-3, AM-6) gains exactly one variant: `ModelRunFailed(EpName)` — an execution provider failing **during** a run (TDR, CUDA OOM, CoreML blow-up), which `ModelLoadFailed` and `ProviderUnavailable` cannot name. Policy: keep the last good mask (`02` §5 already composites it), relabel "GPU provider: none", rebuild the session on the inference thread; pipeline-side, never a sink state. (Challenge C15.) | `02` §2, §5, §8, `03` §3, `00` §2 |
| AM-19 | Pacing is **capture-arrival-driven**: the camera's negotiated FPS is the pipeline cadence, 30 Hz cameras are first-class, and no thread owns a 60 Hz clock — "Locked 60 Hz" leaves §2's cadence column. Preview cadence is the UI thread's own (`05` §2 shedding rule); sinks pace via their own buffer queues. (Challenge C16.) | design doc §2, `04` §2, `05` §2, `06` §1 |
| AM-20 | The v2.0 plugin ABI is **uniforms-only**: `update(dt, ui_params, ai_landmarks) -> UniformBytes` (§3 Stage 3's own contract). `DrawCommand`, `ParamBlock`, `ParamWrite`, `CommandBatch` (AM-4) move to a **post-1.0 appendix, unfrozen** — their per-frame consumer (landmark-anchored overlays, `02` §11 #7 out of v2.0 scope) is out of v2.0 scope, so v2.0 ships four frozen records no plugin emits. v2.0 sticker/overlay geometry is manifest params through `PipelineConfig`; the command-validation spec and the 128-command device-total arithmetic go with the appendix. (Challenge C17.) | `00` §2, §4, `03` §1–§6, §9, §11, `04` §1, §4, §6, `05` §3, §11, `06` §1–§2, §6 |
| AM-21 | The WGSL bounded-loop lint ships **in v2.0, on every plugin**: `03` §6 validates all shaders at load and applies the stricter static-trip-count rule to unsigned packages, and v2.0 **has** unsigned (therefore untrusted) packages because AM-4 enforces no signatures — the adversary the lint guards is present in v2.0, so the lint is not deferrable. Post-1.0 signing adds the trust root and the wider resource ceilings (`03` §6), never the lint. v2.0 shader gate: `naga` parse + validate + loop lint at load, wgpu runtime access checks, device-lost recovery. (Challenge C17.) | `03` §2–§3, §6–§7, §10, `04` §6, §11–§12, `06` §2 (M3), design doc §7 |
| AM-22 | v2.0 presets are `P360 P720 P1080`; `P1440/P2160` are post-1.0 (a webcam app whose sink is OBS at ≤1080p does not carry 12.4 MB ring slots and preset-change allocations in v2.0). Milestone order: the M6 system-gate exit is measured **with the control plane feature-gated off**, and re-run at M7 with plugin layers active — the gate is proven before the plugin host (its three example plugins) can inflate it. (Challenge C17.) | `04` §3, `05` §3, §11, `06` §2, design doc §5 |
| AM-23 | What FROZEN means, stated: crate edges and dependency prohibitions, trait names plus the blind-signature rule (AM-8), the two state vocabularies (AM-9), and the §5 budget rows. **Record internals are OPEN proposals verified at gates** (AM-5's precedent): array sizes, numeric ceilings, `MatteEdge` bounds, texture budgets. A FROZEN record shape freezes its names and layout semantics, not its numbers; the amendment ledger's churn (L1–L9, then C10–C17) is the evidence. | `00` §2, `02` §2, §6, `04` §5–§6, §8, `06` §1, §6 |
| AM-24 | Facts verified 2026-12-11, then re-verified against source the same day, which corrected three of them: `nokhwa` is **Apache-2.0 from 0.5.1** — 0.5.0 and every 0.4.x are **MPL-2.0** (crates.io version list; latest 0.10.11), so the pin is `≥ 0.5.1`; **v4l2loopback NV12 is `#ifdef` kernel-header conditional, YUYV unconditional** — M6/spike 9.7-3 negotiates YUYV; `wgpu::Queue` is internally mutexed with four submitters per frame (§2 note, so "lock-free" is scoped to channels); the macOS placeholder frame is produced by the extension target, not injected by `greencam-io` (§9.3). **wgpu 31 NV12 usages:** `guaranteed_format_features` grants NV12 `COPY_SRC \| COPY_DST \| TEXTURE_BINDING \| RENDER_ATTACHMENT \| TRANSIENT_ATTACHMENT` with no storage flags, so §8.2.1's "no `COPY_DST`" is a wgpu-25 fact and is corrected; the buffer+compute ingest stays ruled on the surviving reasons — no storage bindings (compute cannot write a NV12 texture), multi-planar views need an explicit aspect, and YUYV is not a wgpu format at all. | `01` §5, §7, `04` §7, `06` §2 (M0), design doc §2, §8.2.1, §9.3 |
| AM-25 | **Capture class decides the gate.** The §5 rows sum to 7.5–11.5 ms on raw NV12/YUYV and to 12.5–16.5 ms on MJPG 1080p60, so MJPG 1080p60 is ruled a **30 Hz output path**: gate p95 ≤ 22 ms of a 33.3 ms period, keeping the ≥11 ms headroom rule. The 11.5 ms system gate is the raw-YUV gate. Quoting 60 fps / 16.67 ms without naming the capture class is a doc defect, not a style issue. (Challenge C18.) | design doc §5, `01` §3, §8, `02` §5, `06` §1–§2 (M1, M6, M-C1) |
| AM-26 | **Sink-ring slot ownership:** a slot belongs to the render thread until published as `(slot, frame_seq, complete)`, then to the sink thread until released. Render's wrap-around **skips held slots**, so a consumer that stalls never sees a torn frame and never blocks render; the render thread never touches a published slot. `Output::submit` runs on the render thread, drain on the output thread, and no `Output` method locks a mutex per frame (`04` §9). The same rule the model-input ring got in AM-13, applied to the sink ring. (Challenge C18.) | design doc §3 Stage 5, §9.1, `01` §2, §5, `04` §7, `00` §2–§3 |
| AM-27 | AM-20 removed the caps that bounded plugin output, so the ceiling is restored where the v2.0 ABI lives: `GpuLimits.max_uniform_bytes` = **65,536 B per plugin per frame** (the `03` §4 64 KiB argument cap; device total 8 × 64 KiB), and `UniformBytes.byte_len` is validated against it — an over-run drops the write and counts `PluginTrapped`++, the same shape as the post-1.0 command validation. `03` §7's "Space bounded" evidence has no v2.0 referent until this number exists. (Challenge C17.) | `00` §2, `03` §4–§5, §7, §9, `04` §6, `06` §2 (M3) |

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