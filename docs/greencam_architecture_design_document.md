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
| (V4L2 / PipeWire) |      |                                                       |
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

To prevent UI interactions, slow AI models, or blocking camera I/O from causing frame drops, the engine is split into five decoupled threads communicating via bounded, lock-free channels (`crossbeam-channel` / triple-buffered `arc-swap`):

| Thread | Responsibility | Cadence |
| :--- | :--- | :--- |
| **Capture Thread** | Reads raw frames from hardware camera (`nokhwa` / `v4l` / `pipewire-rs`), drops stale frames if the pipeline is behind (latest-frame-wins). | Camera native FPS (30/60 Hz) |
| **Inference Thread** | Runs ONNX models (`ort`) on downscaled GPU frames. Maintains recurrent state (e.g., RVM hidden tensors). Can run decoupled at 30 Hz while Render runs at 60 Hz. | 30–60 Hz (Async) |
| **Render Thread** | Owns the `wgpu::Device` & `wgpu::Queue`. Executes Wasm `update()`, uploads uniforms, dispatches the WGSL render graph, and schedules virtual camera readback. | Locked 60 Hz |
| **Output Thread** | Drains completed frames from the GPU staging ring buffer (or DMA-BUF handles) and writes YUYV/NV12/RGB frames to the virtual camera sink. | Locked 60 Hz |
| **UI Thread** | Runs the desktop control surface (`egui`/`iced`), handles user sliders, layer reordering, and asset loading. Sends immutable `PipelineConfig` snapshots to the Render Thread. | Monitor refresh rate |

---

## 3. Pipeline Stages & Technical Design

### Stage 1: Capture & GPU Ingest
* **Capture:** Use `nokhwa` (cross-platform) or native `v4l` / `pipewire-rs` on Linux for lowest latency. Request raw `NV12` or `YUYV` at 1080p60 (avoiding `MJPEG` CPU decoding overhead when USB bandwidth permits). Gate `nokhwa`'s default `decoding` feature explicitly: it pulls in mozjpeg, which needs `nasm` on x86, and Xcode's bundled `nasm` is too old (Homebrew nasm on macOS) — see §8.2.9.
* **Color Conversion:** Land the raw YUV bytes in a `wgpu::Buffer` (`Queue::write_buffer`), then
  unpack `NV12`/`YUYV` $\rightarrow$ `Rgba8Unorm` in a **WGSL Compute Shader**. Uploading raw YUV
  into a staging *texture* is not available in stock `wgpu`: `NV12` is multi-planar and
  sample-only (no `COPY_DST`, no compute writes, every view needs a `TextureAspect`), and `YUYV`
  is not a `wgpu` texture format at all — see §8.2.1 ($\sim 0.1\text{ ms}$ either way).

### Stage 2: Inference Plane (Model-Agnostic AI)
Owned entirely by the `greencam` host so plugins never run heavy ML on the CPU.
* **Runtime:** `ort` (ONNX Runtime) configured with GPU Execution Providers: **ROCm / MIGraphX** (AMD), **CUDA / TensorRT** (Nvidia), **CoreML** (macOS), and **DirectML** (Windows). Register them in preference order so an unsupported operator falls back per-op instead of failing the session. Two constraints the crate docs make explicit: EP availability comes from the linked ONNX Runtime binary, not from the Cargo feature (MIGraphX is not in the prebuilt set — AMD support means self-building ONNX Runtime and pointing `ORT_LIB_PATH` at it), and CoreML needs `with_subgraphs()` + `with_compute_units(CPUAndNeuralEngine)` for RVM-style recurrent graphs. If every EP fails to register, `ort` drops to CPU silently: surface "GPU provider: none" in the UI (§8.2.5).
* **Model-Adapter Trait:** Abstracts stateless and stateful models behind a single interface:
  ```rust
  pub trait VisionModel: Send {
      fn id(&self) -> &str;
      fn input_spec(&self) -> TensorSpec; // e.g., 256x256 RGB
      fn infer(&mut self, gpu_frame: &wgpu::Texture) -> Result<ModelOutput>;
      fn reset_state(&mut self); // Clears recurrent tensors on scene change
  }
  ```
* **Matting Strategy:** Ship **MODNet (Apache-2.0)** as the built-in stateless default, and support **RVM (GPL-3.0)** as an optional user-loaded model plugin to preserve permissive licensing while offering flicker-free recurrent matting.
* **Shared Capability Deduplication:** If multiple plugins declare `requires: ["face_landmarks"]`, the Inference Plane runs the model **once per frame** and broadcasts the small 1D keypoint array to all subscribed Wasm plugins, while keeping 2D spatial masks (like background alpha mattes) in VRAM.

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
  * **macOS / Windows:** CoreMediaIO Camera Extension (macOS) and Media Foundation / Virtual Camera driver (Windows). The macOS extension is Swift/ObjC system-extension code that Rust cannot own, and needs signing, notarization, `/Applications`, and admin approval — so the `Output` trait must treat the in-app preview as a first-class output for unsigned dev builds (§8.2.8).
  * **Async Readback (Avoiding Pipeline Stalls):** For sinks that require CPU memory (like `v4l2loopback`), run a WGSL compute shader to pack `Rgba8` $\rightarrow$ `NV12`/`YUYV` on the GPU (cutting bandwidth by 50–62%), then copy into a **3-slot ring buffer of mapped `wgpu::Buffer`s**. Reading frame $N-1$ while the GPU renders frame $N$ eliminates PCIe synchronization stalls.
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
| Camera Capture + Upload + YUV$\rightarrow$RGB | $\sim 1.5\text{ ms}$ | Hardware DMA + WGSL compute shader |
| AI Inference (Matting / Landmarks) | $\sim 3.0\text{--}6.0\text{ ms}$ | GPU EP (`ort`); decoupled to 30 Hz if $> 8\text{ ms}$ |
| Wasm `update()` (All Active Plugins) | $\sim 0.5\text{ ms}$ | Pure math + uniform serialization |
| Multi-Layer WGSL Compositing (5–10 layers) | $\sim 1.5\text{--}2.5\text{ ms}$ | Ping-pong VRAM textures, zero copies |
| Virtual Camera Packing + Async Readback | $\sim 1.0\text{ ms}$ | Pipelined 1 frame behind via ring buffer |
| **Total Active Frame Time** | **$\sim 7.5\text{--}11.5\text{ ms}$** | **$\sim 5+\text{ ms}$ headroom** before dropping a frame |

This budget assumes a **GPU execution provider**. Published whole-pipeline CPU numbers (Intel i7-13620H, 640×480) are MODNet@256px ≈20 FPS, RVM@ratio 0.4 ≈25–29 FPS, BodyPix ≈10 FPS: a CPU-only fallback at 1080p60 is not reachable, so the CPU path gets its own stated target (256px input, ≥20 FPS) and the downscale ratio lives in configuration, not in code (§8.2.10).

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

Dependency direction is one-way: `greencam-ui` → {`io`, `ai`, `plugin`, `gpu`} → `greencam-core`,
and `greencam-core` never links `wgpu`, `ort`, `wasmtime`, a camera framework, or a display server —
it holds the pipeline graph, layer types, and the `Capture`/`Output`/`VisionModel` traits. Platform
frameworks are linked only in `greencam-io`, split by `#[cfg(target_os)]`. The macOS camera
extension is a Swift/ObjC target outside the workspace, fed by `greencam-io` over shared memory.

---

## 7. Key Risks & Mitigations

* **GPU Driver Hangs (TDR) from Plugin Shaders:** `wgpu` validates and instruments accesses, so out-of-bounds VRAM reads are caught — but that is not loop protection, and a `loop`/`while` in a third-party WGSL shader can freeze the GPU. *Mitigation:* lint each shader at plugin load and reject unbounded loops, keep the plugin trust/signing flag for untrusted shaders, and register `Device::on_device_lost` to recreate the render pipeline (recovery drops frames by design — §8.2.6, §8.3).
* **Licensing Contamination (GPL vs. Apache-2.0):** Bundling RVM weights directly in the binary forces GPL-3.0. *Mitigation:* Keep `greencam` Apache-2.0, ship MODNet by default, and load RVM dynamically from a user-selected directory at runtime.
* **Virtual Camera Pixel Format Mismatches:** Some Linux apps reject `RGBA` on `v4l2loopback` and only accept `YUYV` or `NV12`. *Mitigation:* Perform the `RGBA` $\rightarrow$ `YUYV`/`NV12` conversion in a final WGSL compute pass before readback so the CPU never touches pixel-format conversion.
* **Licensing Contamination in the Output Layer:** The `virtualcam` crate is AGPL-3.0 and has no macOS backend; Rust OBS plugin bindings (`obs-wrapper`, GPL-2.0) have been dormant since 2022. *Mitigation:* write the v4l2loopback and CMIO backends in-house under the `Output` trait; if an OBS plugin is ever needed, hand-write the FFI (`crate-type = ["cdylib"]`, `#[repr(C)]` with compile-time size assertions, `catch_unwind` at every `extern "C"` boundary) — §8.2.7.

---

## 8. Research verification pass (Dec 2026)

Every claim below was checked against upstream docs, crate metadata, or platform documentation.
Section references point at the text in this document that each finding affects.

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
   `ort` 2.0.0-rc.15 targets ONNX Runtime 1.31, edition 2024, **MSRV 1.92**.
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
* There is no CI in this repo, so nothing verifies the v1 build after a change to it.
* OBS side: the OBS Browser source needs `--enable-gpu --enable-media-stream` on the OBS launch
  command (on Linux, the `Exec=` line of its `.desktop` file), and Chroma Key with
  **Key Color Type = Green**.