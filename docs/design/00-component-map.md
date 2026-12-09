# 00 — Component map

**Status: Design phase — for human review, nothing implemented.**

Owner: Wave 1 (high-level architecture). This file is the top of the v2 design stack. Later waves
write one document per component (§4) and inherit the contract table (§2) and the dependency rule
(§3) unchanged; changing a FROZEN row needs a written amendment here, with a reason and a number,
not a quiet edit in a slice doc (AGENTS.md: "never quietly re-baseline").

Reading conventions used throughout:

* Citations written `§n`, `§8.2.1`, `§9.5` refer to
  [`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md).
  Citations written `AGENTS.md: …` refer to the repo process file.
* **FROZEN** — slice docs must match it exactly; change needs an amendment.
* **OPEN** — expected to change when a real challenge (spike result, measurement, API gap)
  appears; slice docs may propose a shape for it, they may not treat it as settled.
* Contradictions found while writing this map are listed in §6 and reported to the lead. They are
  not silently fixed here, because fixing them changes the design doc, which the design doc owns.

---

## 1. Component map

| Plane | Owner crate | Responsibility (one sentence) | Boundary it exposes | Inherits (design doc) |
| :--- | :--- | :--- | :--- | :--- |
| Frame & pipeline vocabulary | `greencam-core` | Own the vocabulary every other plane speaks: pixel format, frame geometry, pipeline config, bounded lock-free channels. | `FrameFormat`, `FrameLayout`, `PipelineConfig`, `FrameSeq`; the `Capture` / `Output` / `VisionModel` trait declarations | §2, §3 Stages 1–5, §5, §6, §9.1 |
| Input portability adapter | `greencam-io` (V4L2, AVFoundation, Media Foundation, `MockCapture`) | Turn an OS camera into pipeline frames on the pipeline's clock, latest-frame-wins, and report permission and device state. | `impl Capture`, `CaptureReq`, `PermissionState`, OS-error→`HostError` mapping | §3 Stage 1, §8.2.1, §8.2.9, §9.1, §9.2, §9.5 |
| Inference plane | `greencam-ai` | Run matting and landmark models through the `ort` execution-provider chain, publishing small 1D capability outputs while 2D masks stay in VRAM. | `VisionModel`, `TensorSpec`, `ModelOutput`, capability subscription, "GPU provider: none" status | §3 Stage 2, §5, §8.1, §8.2.4, §8.2.5, §8.2.10 |
| Control plane (plugins, filters, effects) | `greencam-plugin` | Run Wasm plugin logic under fuel/epoch limits and turn parameters plus landmark data into uniforms and draw requests. | `.gcplug` package + `manifest.toml`, `PluginManifest`, uniform ABI, WGSL lint gate, `extern "C"` boundary with `catch_unwind` | §3 Stage 3, §4, §7, §8.2.6 |
| Render plane | `greencam-gpu` | Execute the layer DAG over two ping-pong textures with zero per-frame allocation, owning all asset→VRAM management. | `RenderPlan` / `DrawCommand` execution, texture pair, shader lint at load, `Device::on_device_lost` recovery | §3 Stage 4, §5, §8.1, §8.2.1, §8.2.6 |
| UI | `greencam-ui` | Show the live preview, edit the layer stack and plugin parameters, and report host states with their remediation strings. | Immutable `PipelineConfig` snapshots out; `SinkKind::Preview` surface in; I/O bar state reporting | §2 threading table, §4, §8.1, §9.1 rule 2, §9.5 |
| Virtual camera outputs | `greencam-io` sinks + out-of-workspace macOS extension target | Fan the final frame out to preview, virtual cameras and bridges, degrade along the ladder, expose install/approval as states. | `impl Output`, `SinkKind`, `SinkState`, per-OS frame handoff (mapped ring, IOSurface, DXGI surface) | §3 Stage 5, §7, §8.2.2, §8.2.3, §8.2.8, §9.1, §9.3, §9.4, §9.5, §9.7 |

"Boundary it exposes" is the whole surface other planes may use. No row in that column may name an
OS type outside `greencam-io` (§9.1 rule 1). Crate directories appear only when code lands
(AGENTS.md), so nothing above implies a directory exists today.

---

## 2. Shared contracts at plane boundaries

Names are fixed by the design doc (`§9.1`, `§3 Stage 2`) or by `greencam-core` as it exists today;
sketches are signatures, not implementations. Field and parameter detail lands with the code.

| Contract | Owner | Boundary | Status | Reason (one line) |
| :--- | :--- | :--- | :--- | :--- |
| `FrameFormat` | `greencam-core` | all planes | **FROZEN** | Exists in core; §8.2.1 settled that raw YUV never lives in a texture, so the ingest-side formats are decided. |
| `FrameLayout` | `greencam-core` | all planes | **FROZEN** | Exists in core; width/height/stride/format is the only geometry any plane needs, and the readback ring depends on it. |
| `GpuFrame` | `greencam-core` (placement) | io → gpu → io | **OPEN** | Name is FROZEN, contents are not: §9.1 rule 1 makes it "a wgpu texture plus the core `FrameLayout`", which pulls a GPU type into the crate AGENTS.md forbids — challenges C1, C4. |
| `Capture` | declared core, implemented io | input seam | **OPEN** | Trait name and the three method names (`open`, `poll`, `permission`) are FROZEN from §9.1; `poll`'s payload is OPEN (uploaded frame vs. staged raw bytes, challenge C4). |
| `Output` | declared core, implemented io | output seam | **FROZEN** | §9.1 signature is the contract, and §9.1 rule 2 (preview is a sink, always the degradation target) is the seam's most load-bearing rule. |
| `SinkKind` | `greencam-core` | output seam | **FROZEN** | Exactly `Preview`, `VirtualCamera`, `Bridge`; §9.4 assigns every named technology to one of those three, so no fourth kind is admissible. |
| `SinkState` | `greencam-core` | output seam | **OPEN** | The four names in §9.1 are FROZEN; how they relate to §9.5's seven named host states (who owns `DeviceBusy`, `DeviceLost`) is challenge C2. |
| `HostError` | `greencam-core` | both seams | **FROZEN** (as a rule) | "OS failures arrive as named states, never raw `io::Error`; panics never cross the seam" (§9.1 rule 4, §9.5) is not negotiable; the variant list is OPEN (C2). |
| `PermissionState` | `greencam-core` | input seam | **OPEN** | §9.1 fixes the rule "queryable before opening, so the UI prompts deliberately"; the variants and their per-OS meaning (§9.2) are a slice-doc decision. |
| `VisionModel` | `greencam-core` (trait), `greencam-ai` (impls) | inference seam | **FROZEN** | §3 Stage 2 gives the trait verbatim and the rule that the host owns inference so plugins never run ML on CPU. |
| `RenderPlan`, `DrawCommand` | `greencam-gpu` | control → render | **OPEN** | Neither name appears in the design doc; the seed is README "plugins … emit draw commands", so the vocabulary is new at this layer (C8) and must be specified, not assumed. |
| `PluginManifest` + uniform ABI | `greencam-plugin` | plugin boundary | **FROZEN** (invariants) | ABI invariants are AGENTS.md boundaries, not style: plain `#[repr(C)]`, compile-time size assertions, `catch_unwind` at every `extern "C"`, plugins never touch raw frame memory, fuel/epoch limits, shaders validated at load. Byte layout, parameter encoding, versioning: OPEN. |
| Stage budget constants | `greencam-core` | all planes | **FROZEN** | The §5 numbers (1.5 / 3–6 / 0.5 / 1.5–2.5 / 1.0 ms, 16.67 ms total) are the gate; moving one is a design-doc change with a written number (AGENTS.md). |
| `PipelineConfig` | `greencam-core` | ui → render | **FROZEN** (as a rule) | §2 threading table: the UI sends immutable snapshots to the render thread; the type's exact shape is a slice-doc decision, mutability is not. |

### Signature sketches

```rust
// ---- frame vocabulary (core) -------------------------------------------------
// FROZEN — exists in crates/greencam-core/src/lib.rs today
pub enum FrameFormat { Rgba8Unorm, Bgra8Unorm, Yuyv, Nv12 }
pub struct FrameLayout { pub width: u32, pub height: u32, pub stride_bytes: u32, pub format: FrameFormat }

// OPEN — placement + GPU coupling: challenges C1 and C4
// §9.1 rule 1: "a wgpu texture plus the FrameLayout from greencam-core"
pub struct GpuFrame { /* texture handle, layout: FrameLayout, seq: FrameSeq */ }

// ---- input seam (§9.1) ------------------------------------------------------
// FROZEN: trait + method names. OPEN: what poll hands back (C4).
pub trait Capture: Send {
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError>;
    fn poll(&mut self) -> Result<Option<GpuFrame>, HostError>;   // latest-frame-wins, never blocks
    fn permission(&self) -> PermissionState;
}
pub struct CaptureReq { /* device id, width, height, fps, requested FrameFormat */ }

// ---- output seam (§9.1) -----------------------------------------------------
// FROZEN
pub trait Output: Send {
    fn kind(&self) -> SinkKind;
    fn state(&self) -> SinkState;
    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError>;
    fn submit(&mut self, frame: &GpuFrame) -> Result<(), HostError>; // no alloc, no block, drops by design
}
pub enum SinkKind { Preview, VirtualCamera, Bridge }
pub enum SinkState { Ready, NeedsSystemInstall /* carries remediation string */, DisabledByPolicy, ProducerNotConnected }

// ---- host state vocabulary (§9.5) -------------------------------------------
// FROZEN as a named-state rule; variant list OPEN (C2)
pub enum HostError { PermissionDenied, NeedsSystemInstall, DeviceBusy, DeviceLost,
                     ProducerNotConnected, BackendMismatch, GpuDeviceLost }
pub enum PermissionState { Unknown, Granted, Denied, NotRequired }   // OPEN set

// ---- inference seam (§3 Stage 2) --------------------------------------------
// FROZEN — verbatim from the design doc
pub trait VisionModel: Send {
    fn id(&self) -> &str;
    fn input_spec(&self) -> TensorSpec;                      // e.g. 256x256 RGB
    fn infer(&mut self, gpu_frame: &wgpu::Texture) -> Result<ModelOutput>;
    fn reset_state(&mut self);                               // recurrent tensors on scene change
}

// ---- control-plane ABI (§3 Stage 3) ----------------------------------------
// manifest.toml keys (FROZEN set): id, version, params[], requires[], shaders[]
// wasm exports (FROZEN set): init(); update(dt, ui_params, ai_landmarks) -> UniformBytes
#[repr(C)]
pub struct UniformHeader { magic: u32, abi_version: u16, kind: UniformKind, byte_len: u32 }
const _: () = assert!(core::mem::size_of::<UniformHeader>() == 12);   // layout frozen with the code
// OPEN: parameter encoding, landmark buffer layout, DrawCommand representation (C8)
```

---

## 3. Dependency direction and the OS-blind rule

One-way, acyclic (§6): `greencam-ui` → {`io`, `ai`, `plugin`, `gpu`} → `greencam-core`.

| Crate | May depend on | Must never depend on | `#[cfg(target_os)]` | Platform framework linked | `unsafe` sites |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `greencam-core` | nothing in the workspace | `wgpu`, `ort`, `wasmtime`, any camera/display/OS framework | no | none | none |
| `greencam-io` | core (+ the frame handoff types of §9.3) | `greencam-ai`, `greencam-plugin`, `greencam-gpu`, `greencam-ui` | yes — the only crate where it appears | V4L2/`nix`, AVFoundation/CoreMediaIO via `objc2-*`+bindgen, `windows` (MF) | ioctls, COM, `as_hal` — each with `// SAFETY:` |
| `greencam-ai` | core | `greencam-io`, `greencam-plugin`, `greencam-ui` | no | ONNX Runtime via `ort` | `ort` FFI only |
| `greencam-plugin` | core | `greencam-io`, `greencam-ai`, `greencam-ui` | no | `wasmtime`/`extism` | plugin FFI boundary |
| `greencam-gpu` | core | `greencam-io`, `greencam-plugin`, `greencam-ui` | no | `wgpu` (Vulkan/Metal/D3D12) | interop module only — see C6 |
| `greencam-ui` | core, io, ai, plugin, gpu | — (binary crate, the only integration point) | no | `egui`/`eframe` over the shared `wgpu::Device` | none |
| macOS camera extension | its own Swift/ObjC target, outside the workspace | Cargo workspace membership | n/a | CoreMediaIO, CoreVideo, IOSurface | n/a (not Rust) |

OS-blind rule (§9.1, §9.6):

* Only `greencam-io` contains `#[cfg(target_os)]`, one module per OS backend; `core`, `ai`,
  `plugin`, `gpu`, `ui` compile with no target-os cfg and no platform framework in their graphs.
* Per-OS dependencies are Cargo features, so a Linux build never links `windows` and a Windows
  build never links `objc2-*` (§9.6). Feature **names are OPEN** (proposed, not settled):
  `capture-v4l2`, `capture-avf`, `capture-mf`, `sink-v4l2loopback`, `sink-pipewire`, `sink-mf`,
  `sink-cmio`, `bridge-ndi`, `bridge-syphon`, `dmabuf` (§8.2.3, §9.4).
* Targets: `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`,
  `x86_64-pc-windows-msvc`; MSRV 1.88 as §9.6 states it — see C9, `ort` raises that floor.
* `MockCapture` (§9.6) is a `greencam-io` backend behind the same `Capture` trait, so pipeline
  logic is testable on any OS without hardware; every hardware test is `#[ignore]` with its setup
  command in the comment.
* No CI exists (AGENTS.md): a gate that was not run locally is a reported gap, never a pass.

---

## 4. Slice assignments for later waves

Each row is one later wave, one file. A slice doc owns the internals of its component and may
detail OPEN contracts; it may not re-open FROZEN ones.

| Doc file | Component | Crates/types it owns | Must not contradict |
| :--- | :--- | :--- | :--- |
| `01-io-portability.md` | Input + output adapters (capture, sinks, host states) | `greencam-io` backends; `CaptureReq`, `PermissionState`, `HostError` variant list; `MockCapture` | §9.1 rules 1–5, §9.2, §9.3, §9.4 (no new boundary), §9.5, §9.6, §8.2.1–8.2.3, §8.2.8, §8.2.9 |
| `02-inference-plane.md` | Inference plane | `greencam-ai`; `TensorSpec`, `ModelOutput`, EP chain, capability registry, MODNet/RVM adapters | §3 Stage 2, §5 inference line, §8.1, §8.2.4, §8.2.5, §8.2.10, §7 licensing |
| `03-control-plane.md` | Plugins, filters, effects | `greencam-plugin`; `PluginManifest`, uniform ABI bytes, `DrawCommand` emission proposal, lint gate | §3 Stage 3, §7 (TDR, trust flag), §8.2.6, plugin ABI rules in AGENTS.md |
| `04-render-plane.md` | Render plane | `greencam-gpu`; `RenderPlan`, DAG, ping-pong pair, PNG/GIF array manager, device-lost recovery | §3 Stage 4, §5 compositing line, §8.1 (array textures, egui zero-copy), §8.2.1, §8.2.3 (DMA-BUF stays a spike) |
| `05-ui-and-virtual-camera.md` | UI + output fan-out + host-state UX | `greencam-ui`; I/O bar, layer stack, inspector; sink lifecycle and the fallback ladder | §2 threading table, §4, §9.1 rule 2, §9.3 fallback ladder, §9.5 rules, §8.2.2, §8.2.8 |

Cross-slice rules: the `GpuFrame` question (C1/C4) is settled by the lead before wave 2 starts,
because both `01` and `04` depend on its answer. `RenderPlan`/`DrawCommand` (`04`) and the plugin
ABI (`03`) are one negotiation, not two: wave 3 and wave 4 must agree on the command vocabulary.

---

## 5. Roadmap M0..M10

Every measured gate reports **median and p95** per stage (AGENTS.md); the thresholds below are the
§5 numbers, and no threshold is invented. "No numbers, no merge" applies to every row that touches
the hot path. Hardware exit tests are `#[ignore]` with the setup command in the test comment (§9.6).

| ID | Goal | Exit test (runnable) | Measured gate (median + p95) | Top risk | §9.7 spike settled |
| :--- | :--- | :--- | :--- | :--- | :--- |
| M0 | Workspace skeleton: core types, `MockCapture`, bounded channels, a window showing a synthetic frame through the real traits | `cargo test --workspace` green; mock loop pushes 300 frames headless with an allocation counter showing zero per-frame growth | Synthetic (headless, llvmpipe-class): report per-stage median + p95, labelled non-gate; no stage may exceed its §5 number | Headless perf is not representative; numbers must be labelled synthetic | none — prepares 9.7-4 |
| M1 | Linux capture + ingest: V4L2 mmap → buffer → WGSL unpack to `Rgba8Unorm` | `#[ignore]` real-camera 1080p60 capture test; setup: camera attached, user in the `video` group | Capture + upload + YUV→RGB median ≤ 1.5 ms (§5), p95 reported | `nokhwa` `decoding`→mozjpeg→`nasm`; MJPEG USB fallback when bandwidth fails (§8.2.9) | none — confirms §8.2.1 |
| M2 | Inference plane: MODNet via `ort` EP chain, provider status surfaced | Unit test over mock frames (CPU EP) green; `#[ignore]` on-camera matting test | Inference median ≤ 3–6 ms, decouple to 30 Hz above 8 ms (§5) | Apple Silicon CoreML unmeasured (§8.3); MIGraphX needs a self-built ONNX Runtime (§8.2.5) | none — measures the §8.3 inference risk |
| M3 | Render plane: ping-pong DAG, PNG/GIF array atlas, zero-copy preview in egui | DAG test over mock frames; lint-gate test rejects an unbounded `loop` shader; device-lost recovery test | Compositing (5–10 layers) median 1.5–2.5 ms (§5), p95 reported | Hostile shader still costs a device reset; recovery drops frames by design (§8.2.6, §8.3) | none |
| M4 | Control plane: wasmtime host, manifest parser, uniform ABI, draw requests | Fixture plugin (blur) runs in-process; fuel/epoch kill test on a spinning plugin; ABI size assertion passes | All active plugins `update()` median ≤ 0.5 ms (§5), measured at 8 plugins | Per-frame Wasm→uniform serialization cost is unmeasured (§8.3) | none — measures the §8.3 Wasm cost risk |
| M5 | Control surface: layer stack, dynamic inspector from manifest, I/O bar with host states | UI test: inspector builds from a fixture manifest; preview shows the composited frame | Report render-thread median + p95 with UI open and closed; the delta is the UI's cost, threshold set in `05-ui-and-virtual-camera.md` | egui zero-copy API shape (`update_buffers`, `forget_lifetime`) (§8.1) | none |
| M6 | Linux output: v4l2loopback primary sink, readback ring, WGSL YUYV/NV12 pack, preview coexists | `#[ignore]` sink test: frames visible in OBS **and** Chrome; setup: `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1` | Packing + async readback median ≤ 1.0 ms; end-to-end median ≤ 16.67 ms (§5) | Consumers rejecting `RGBA` (§7); `pw-v4l2` naming in diagnostics (§8.2.2) | **9.7-3** |
| M7 | Seam honesty: one render thread and one pipeline drive preview on all three OS | Per-OS `#[ignore]` preview demo + a cfg-scan test asserting `#[cfg(target_os)]` appears only in `greencam-io` | Preview end-to-end median ≤ 16.67 ms per OS, p95 reported | macOS has no signed extension in dev builds, so preview is the dev sink (§8.2.8) | **9.7-4** |
| M8 | Windows output: `MFCreateVirtualCamera` + registered COM media source, `CurrentUser` | `#[ignore]` end-to-end test: 1080p60 in Camera app, OBS, Edge; setup: Windows build ≥ 22000, media-source DLL registered (HKLM, admin) | Capture→camera latency measured end-to-end; frame-time median ≤ 16.67 ms | Frame server accepting a `MFCreateDXGISurfaceBuffer` is unproven (§9.3, §8.4) | **9.7-2** |
| M9 | macOS output: CMIO camera extension, wgpu Metal texture → IOSurface → sink stream | `#[ignore]` test: 1080p60 sustained, frames in Zoom and OBS, no per-frame `CVPixelBufferLockBaseAddress`; setup: app in `/Applications`, codesign + notarize, approve in System Settings › Login Items | Sustained 1080p60 with per-frame p95 reported, plus proof of no pixel copy | Multi-client CMIO queue stalls (§9.8); no Rust precedent for the handoff (§8.3) | **9.7-1** |
| M10 | Deferred spikes behind feature flags: DMA-BUF export, NDI bridge | Spike branch deliverable is a written conclusion appended to the design doc (AGENTS.md `spike/` rule) | n/a — a spike's gate is its measurement write-up, not a merge | wgpu export is unsound in stock wgpu (§8.2.3); NDI SDK licensing (§9.8) | **9.7-5** |

The CPU-fallback path (§8.2.10: 256 px input, ≥ 20 FPS) is not a milestone: it has no §5 budget row,
so its gate is undefined — see C3.

---

## 6. Open challenges

These are conflicts found while mapping, listed not fixed. Each names the section that must amend.

### C1 — `GpuFrame` sits in a crate that may not name `wgpu`

* **Conflict:** §9.1 rule 1 defines `GpuFrame` as "a `wgpu` texture plus the `FrameLayout` from
  `greencam-core`", and §9.1 puts the `Capture`/`Output` traits in `greencam-core`; AGENTS.md and
  the core crate's own header forbid core from knowing `wgpu`.
* **Options:** (a) move the two traits and `GpuFrame` into `greencam-io` (core stays GPU- and
  OS-blind, `greencam-ui` gains an `io` edge it already has); (b) keep them in core with an opaque
  frame handle (`FrameSeq` index into a gpu-owned frame table) and a lookup at the seam; (c) let
  core link `wgpu` for types only — weakest, it contradicts AGENTS.md text.
* **Owner:** lead, before wave 2. **Status:** open; `GpuFrame` marked OPEN above.

### C2 — `SinkState` (4) vs named host states (7)

§9.1 lists four sink states; §9.5 lists seven named host states including `DeviceBusy`,
`DeviceLost`, `PermissionDenied`. Which set a sink reports, and which live only on `HostError`, is
unassigned. **Owner:** `01-io-portability.md`. **Status:** open.

### C3 — CPU fallback has no budget row

§5's budget is GPU-EP-only (§8.2.10) and states a CPU target (256 px, ≥ 20 FPS) with no per-stage
numbers, so no milestone can gate a CPU-only run. **Owner:** design doc (needs a §5 line, written
as a number). **Status:** open.

### C4 — who uploads the captured frame

§9.1's `Capture::poll` "hands back a frame already uploaded into a wgpu texture", and §2's
threading table says the **render thread owns the `wgpu::Device`**. So `greencam-io` needs the
device to do ingest, which pushes a `gpu`-shaped dependency into the capture backend and a `wgpu`
type into the core-declared trait. **Options:** (a) pass `&wgpu::Device` into the backend (core
names `wgpu` — hits C1); (b) `poll` returns raw bytes into a caller-provided staging buffer plus
`FrameLayout`, and `greencam-gpu` runs the unpack compute (keeps core clean, changes §9.1's stated
contract — an amendment). **Owner:** lead, with `01` and `04`. **Status:** open.

### C5 — ingest formats outside `FrameFormat`

§9.2 names `420v`, `420y`, `24`, `YUY2`, `RGB32` at ingest; `FrameFormat` has four variants and is
FROZEN. The seam's answer is "raw bytes + a stride-carrying `FrameLayout`, unpacked in compute
(§8.2.1)", not new variants — recording that as a variant set would be a silent design-doc change.
**Owner:** `01-io-portability.md`. **Status:** open (rule stated, representation unspec'd).

### C6 — `unsafe` outside `greencam-io`

§9.1 rule 3 allows `as_hal` / `create_texture_from_hal` in `greencam-io` **and** "the `gpu` interop
module"; AGENTS.md confines `unsafe` to `greencam-io` platform modules and the plugin FFI.
**Owner:** AGENTS.md (needs an amendment naming the gpu interop module, with its `// SAFETY:` rule).
**Status:** open; the design doc's rule is followed in this map, the process file lags.

### C7 — macOS handoff mechanism

IOSurface vs shared memory is unmeasured and has no Rust precedent (§8.3, §9.8); M9 settles it.
**Status:** open by design — the design doc already calls it a spike.

### C8 — "uniforms" vs "draw commands"

§3 Stage 3 says `update(...) -> UniformBytes`; README says plugins "emit draw commands". If
`DrawCommand` crosses the Wasm boundary, the ABI is wider than uniform bytes and the manifest's
shader declarations need a binding story. **Owner:** `03-control-plane.md` + `04-render-plane.md`
(joint). **Status:** open; `RenderPlan`/`DrawCommand` marked OPEN above.

### C9 — workspace MSRV below a dependency's MSRV

§9.6 states MSRV 1.88 (citing §8.2.5), and §8.2.5 states that `ort` 2.0.0-rc.15 is **MSRV 1.92**.
A workspace containing `ort` cannot build on 1.88, so the §9.6 floor is stale from M2 onward, and
README's "Rust 1.88 or newer" moves with it. **Owner:** design doc §9.6 (written amendment naming
one number). **Status:** open; this map cites §9.6 as written and does not pick a number.
