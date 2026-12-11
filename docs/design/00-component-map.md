---
type: spec
summary: Crates, frozen contract rows, dependency direction, slice assignments, conflicts C1–C9
status: await-reviewing
date: 2026-12-11
---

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
| Render plane | `greencam-gpu` | Execute the layer DAG over two ping-pong textures with zero per-frame allocation, owning all asset→VRAM management. | `RenderPlan` / `DrawCommand` execution, texture pair, shader lint at load, `Device::set_device_lost_callback` recovery (§8.2.6) | §3 Stage 4, §5, §8.1, §8.2.1, §8.2.6 |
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
| `GpuFrame` | `greencam-gpu` | io → gpu → io | **FROZEN** (AM-1) | Defined in `greencam-gpu`: a wgpu texture plus the `FrameLayout` from `greencam-core`. `greencam-core` is OS-blind **and** GPU-blind: data only. |
| `MaskHandle` | `greencam-core` (record), value allocated by `greencam-gpu` | inference → render | **FROZEN** (AM-3, AM-8) | A plain core record `{ handle: u32, layout: FrameLayout }`; the `u32` value is allocated and resolved by the greencam-gpu texture manager (AM-8, same precedent as AM-4's `DrawCommand`). |
| `Capture` | declared core, implemented io | input seam | **FROZEN** (AM-5) | Trait name and the three method names (`open`, `poll`, `permission`) are FROZEN from §9.1; `poll` returns `CapturedFrame` (below) — the payload question, challenge C4, is settled by AM-5. |
| `CapturedFrame` | `greencam-io` | input seam | **FROZEN** (AM-5) | `{ staging: BufferHandle, layout: FrameLayout }`: raw bytes in a GPU buffer. The RGBA texture exists only after the unpack pass on the render thread. |
| `FrameHandle` | `greencam-core` (record), value allocated by `greencam-gpu` | render → output seam | **FROZEN** (AM-12) | `{ handle: u32, layout: FrameLayout }`: the `Output::submit` payload. A core signature may not name `GpuFrame` (AM-8 blindness); the texture manager resolves the index. |
| `Output` | declared core, implemented io | output seam | **FROZEN** | §9.1 signature is the contract, and §9.1 rule 2 (preview is a sink, always the degradation target) is the seam's most load-bearing rule. |
| `SinkKind` | `greencam-core` | output seam | **FROZEN** | Exactly `Preview`, `VirtualCamera`, `Bridge`; §9.4 assigns every named technology to one of those three, so no fourth kind is admissible. |
| `SinkState` | `greencam-core` | output seam | **FROZEN** (AM-2, AM-9) | Exactly the seven UI-facing names — `Ready`, `PermissionDenied`, `NeedsSystemInstall`, `DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `GpuDeviceLost` (§9.5) — plus the machine-readable `denied_by` detail (`policy` \| `tcc` \| `consent` \| `portal`). |
| `HostError` | `greencam-core` | both seams | **FROZEN** (as a rule) | "OS failures arrive as named states, never raw `io::Error`; panics never cross the seam" (§9.1 rule 4, §9.5) is not negotiable; AM-9 names the seam-facing set — `PermissionDenied`, `NeedsSystemInstall`, `DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `BackendMismatch`, `GpuDeviceLost` — and maps `BackendMismatch` to the UI's `NeedsSystemInstall`. |
| `PermissionState` | `greencam-core` | input seam | **OPEN** | §9.1 fixes the rule "queryable before opening, so the UI prompts deliberately"; the variants and their per-OS meaning (§9.2) are a slice-doc decision. |
| `VisionModel` | `greencam-core` (trait), `greencam-ai` (impls) | inference seam | **FROZEN** | §3 Stage 2 gives the trait verbatim and the rule that the host owns inference so plugins never run ML on CPU. |
| `RenderPlan`, `DrawCommand` | `greencam-core` (records), `greencam-gpu` (executes) | control → render | **FROZEN** (AM-4); record internals **OPEN** (AM-23); machinery **post-1.0** (AM-20) | `DrawCommand`, `ParamBlock`, `ParamWrite` and `CommandBatch` are plain `#[repr(C)]` records in `greencam-core`; `CommandBatch { param_writes: [ParamWrite; 8], commands: [DrawCommand; 16] }` per plugin per frame. The gpu texture manager only RESOLVES opaque `u32` handles. Challenge C8 is settled by AM-4. |
| `PluginManifest` + uniform ABI | `greencam-plugin` | plugin boundary | **FROZEN** (invariants); `UniformBytes` ceiling **FROZEN** by AM-27 | ABI invariants are AGENTS.md boundaries, not style: plain `#[repr(C)]`, compile-time size assertions, `catch_unwind` at every `extern "C"`, plugins never touch raw frame memory, fuel/epoch limits, shaders validated at load. Byte layout, parameter encoding, versioning: OPEN. |
| Stage budget constants | `greencam-core` | all planes | **FROZEN** | The §5 numbers (1.5 / ≤5.0 MJPG / 3–6 / 0.5 / 1.5–2.5 / 1.0 ms) are the gate, and the gate is **per capture class** (AM-25): 11.5 ms p95 on raw NV12/YUYV, 22 ms p95 on MJPG 1080p60, which is a 30 Hz path; §5 also carries the end-to-end latency rows (AM-15). Moving one is a design-doc change with a written number (AGENTS.md). |
| `PipelineConfig` | `greencam-core` | ui → render | **FROZEN** (as a rule) | §2 threading table: the UI sends immutable snapshots to the render thread; the type's exact shape is a slice-doc decision, mutability is not. |
| `PluginState` | `greencam-plugin` | plugin boundary | **FROZEN** (AM-4) | Exactly `Enabled`, `Disabled`, `Trapped`, `Rejected(reason)`; an `api_version` mismatch is `Rejected(api_version)` with no conversion. |
| `PipelineError` | the plane that raises it | control → render → ui | **FROZEN** (AM-3, AM-6, AM-18) | Exactly `ModelLoadFailed` (`greencam-ai`), `ModelRunFailed(EpName)` (`greencam-ai`, AM-18), `ShaderRejected`, `PluginTrapped`, `ProviderUnavailable`, `AssetBudgetExceeded` (AM-6). `EpName` (`TensorRt \| Cuda \| CoreMl \| DirectMl \| Cpu`) is core vocabulary: it crosses the seam in `ModelOutput.provider` and is the payload of `ModelRunFailed`. Pipeline-side failures use `PipelineError`, never a sink state. |
| `MatteEdge` | the render plane (`greencam-gpu`) | render ↔ ui | **FROZEN** (AM-3) | The one frozen shape `MatteEdge { feather_px: 0..=32, threshold: 0.0..=1.0 }`, owned by the render plane. |
| `RawCaptureFormat` | `greencam-io` | input seam | **FROZEN** (AM-2, AM-1) | The ingest-side formats (YUYV, NV12, `kCVPixelFormatType_24RGB`, `24BGR`) live here, not in `FrameFormat`; the seam carries raw bytes + a stride-carrying `FrameLayout` (§8.2.1). |

Genuinely **OPEN** after the §10 rulings — nothing below may be presented as settled: the per-sink
format/stride table numbers (`01`, measured at M6), the TensorRT engine-cache cost, the `ort`
binding shape, pipeline-cache eviction (churn measured at M3), the `GpuLimits` ceilings (proposed
load-time ceilings, pending M3), and plugin signing (post-1.0: v2.0 enforces no signatures).

### Signature sketches

```rust
// ---- frame vocabulary (core) -------------------------------------------------
// FROZEN — exists in crates/greencam-core/src/lib.rs today
pub enum FrameFormat { Rgba8Unorm, Bgra8Unorm, Yuyv, Nv12 }
pub struct FrameLayout { pub width: u32, pub height: u32, pub stride_bytes: u32, pub format: FrameFormat }

// FROZEN by AM-1 — defined in greencam-gpu: a wgpu texture + the core FrameLayout.
// greencam-core stays OS-blind and GPU-blind (FrameFormat, FrameLayout, geometry only).
pub struct GpuFrame { /* wgpu texture, layout: FrameLayout, seq: FrameSeq */ }   // greencam-gpu

// ---- input seam (§9.1) ------------------------------------------------------
// FROZEN: trait + method names; FROZEN by AM-5: what poll hands back.
pub trait Capture: Send {
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError>;
    fn poll(&mut self) -> Result<Option<CapturedFrame>, HostError>;   // latest-frame-wins, never blocks
    fn permission(&self) -> PermissionState;
}
pub struct CaptureReq { /* device id, width, height, fps, requested FrameFormat */ }
// FROZEN by AM-5 — defined in greencam-io. Raw bytes in a GPU buffer; the RGBA texture exists
// only after the unpack pass on the render thread. `BufferHandle` is an opaque gpu-owned index.
pub struct CapturedFrame { pub staging: BufferHandle, pub layout: FrameLayout }

// ---- output seam (§9.1) -----------------------------------------------------
// FROZEN. AM-12: a core signature names the opaque handle, never GpuFrame (AM-8 blindness).
pub struct FrameHandle { pub handle: u32, pub layout: FrameLayout } // value allocated by greencam-gpu
pub trait Output: Send {
    fn kind(&self) -> SinkKind;
    fn state(&self) -> SinkState;
    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError>;
    fn submit(&mut self, frame: FrameHandle) -> Result<(), HostError>; // no alloc, no block, drops by design
}
pub enum SinkKind { Preview, VirtualCamera, Bridge }
// FROZEN by AM-2/AM-9 — the seven UI-facing SinkState names: Ready, PermissionDenied,
// NeedsSystemInstall, DeviceBusy, DeviceLost, ProducerNotConnected, GpuDeviceLost. Policy denial
// reports as PermissionDenied with a machine-readable `denied_by` detail: policy denial is a detail
// on `PermissionDenied`, not an extra state.
pub enum SinkState { Ready, PermissionDenied /* carries denied_by + remediation string */,
                     NeedsSystemInstall /* carries remediation string */, DeviceBusy, DeviceLost,
                     ProducerNotConnected, GpuDeviceLost }
pub enum DeniedBy { Policy, Tcc, Consent, Portal }   // FROZEN by AM-2: policy | tcc | consent | portal

// ---- host state vocabulary (§9.5) -------------------------------------------
// FROZEN as a named-state rule; AM-9 names both vocabularies. SinkState (UI-facing, 7): Ready,
// PermissionDenied, NeedsSystemInstall, DeviceBusy, DeviceLost, ProducerNotConnected, GpuDeviceLost.
// HostError (seam-facing, 7): the six shared names + BackendMismatch, and no Ready.
// HostError::BackendMismatch (build/config feature-selection failure, §8.2.6 HAL mismatch) surfaces
// in the UI as SinkState::NeedsSystemInstall with a remediation naming the correct build; it is
// never its own UI state.
pub enum HostError { PermissionDenied, NeedsSystemInstall, DeviceBusy, DeviceLost,
                     ProducerNotConnected, BackendMismatch, GpuDeviceLost }
pub enum PermissionState { Unknown, Granted, Denied, NotRequired }   // OPEN set

// ---- inference seam (§3 Stage 2) --------------------------------------------
// FROZEN — AM-8: a core signature names only core data plus opaque handles (no wgpu, OS, ort type).
// `ModelInput.slot` is the model-input readback ring slot, resolved by greencam-gpu; `MaskHandle` is
// a core record whose handle value the greencam-gpu texture manager allocates and resolves, and the
// mask is written into the handle the render plane allocated.
pub trait VisionModel: Send {
    fn id(&self) -> &str;
    fn input_spec(&self) -> TensorSpec;                      // e.g. 256x256 RGB
    fn infer(&self, input: &ModelInput, mask: &mut MaskHandle) -> Result<(), PipelineError>;
    fn reset_state(&mut self);                               // recurrent tensors on scene change
}
pub struct ModelInput { pub slot: u32, pub layout: FrameLayout }
pub struct MaskHandle { pub handle: u32, pub layout: FrameLayout }

// ---- control-plane ABI (§3 Stage 3) ----------------------------------------
// manifest.toml keys (FROZEN set): id, version, params[], requires[], shaders[]
// wasm exports (FROZEN set): init(); update(dt, ui_params, ai_landmarks) -> UniformBytes
#[repr(C)]
pub struct UniformHeader { magic: u32, abi_version: u16, kind: UniformKind, byte_len: u32 }
const _: () = assert!(core::mem::size_of::<UniformHeader>() == 12);   // layout frozen with the code
// FROZEN by AM-4 — plain #[repr(C)] records defined in greencam-core; zero allocation per frame,
// capacity checked against device limits at load. greencam-gpu only resolves opaque u32 handles.
#[repr(C)] pub struct DrawCommand { /* draw id, resolved u32 handles, rect */ }
#[repr(C)] pub struct ParamBlock { /* param id, byte range */ }
#[repr(C)] pub struct ParamWrite { /* param id, value bytes */ }
#[repr(C)] pub struct CommandBatch { param_writes: [ParamWrite; 8], commands: [DrawCommand; 16] }
// OPEN: parameter encoding, landmark buffer layout
```

---

## 3. Dependency direction and the OS-blind rule

One-way, acyclic (§6). Accepted edges (AM-1, AM-3, AM-4, AM-5): `greencam-ui` → {`io`, `ai`,
`plugin`, `gpu`}; `io` → {`core`, `gpu`}; `ai` → {`core`, `gpu`}; `plugin` → `core`; `gpu` →
`core`. Prohibitions are edges that must not exist: `core` depends on nothing; `plugin` never on
`io`/`ai`/`gpu`; `gpu` never on `io`/`ai`/`plugin`; `io` never on `ai`/`plugin`/`ui`; `ai` never on
`io`/`plugin`/`ui`.

| Crate | May depend on | Must never depend on | `#[cfg(target_os)]` | Platform framework linked | `unsafe` sites | License of the linked third party (advisor research pass, Dec 2026) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `greencam-core` | nothing in the workspace | `wgpu`, `ort`, `wasmtime`, any camera/display/OS framework | no | none | none | none — core links nothing |
| `greencam-io` | core, gpu (AM-1, AM-5: the accepted `io → gpu` edge, plus the frame handoff types of §9.3) | `greencam-ai`, `greencam-plugin`, `greencam-ui` | yes — the only crate where it appears | V4L2/`nix`, AVFoundation/CoreMediaIO via `objc2-*`+bindgen, `windows` (MF) | ioctls, COM, `as_hal` — each with `// SAFETY:` | `nix` MIT; `windows` MIT OR Apache-2.0; `libc` MIT OR Apache-2.0; `objc2-*` Zlib OR Apache-2.0 OR MIT (per-crate rows in `01` §7) |
| `greencam-ai` | core, gpu (AM-3: the accepted `ai → gpu` edge) | `greencam-io`, `greencam-plugin`, `greencam-ui` | no | ONNX Runtime via `ort` | `ort` FFI only | `ort` **2.0.0-rc.15 pinned** MIT OR Apache-2.0 (MSRV 1.92 — version-specific: rc.11–13 declare 1.88, rc.14–15 declare 1.92; no stable 2.x exists and 1.16.3 is yanked, §8.2.5; ONNX Runtime itself MIT) |
| `greencam-plugin` | core (its only crate edge, AM-4) | `greencam-io`, `greencam-ai`, `greencam-gpu` | no | `wasmtime`/`extism` | plugin FFI boundary | `wasmtime` Apache-2.0 WITH LLVM-exception (pin **36.0.24**, MSRV 1.86); `extism` BSD-3-Clause — permissive with attribution, **not** Apache-2.0 |
| `greencam-gpu` | core | `greencam-io`, `greencam-ai`, `greencam-plugin` (and `greencam-ui`: that edge points the other way) | no | `wgpu` (Vulkan/Metal/D3D12) | interop module only — see C6 | `wgpu`/`wgpu-core` MIT OR Apache-2.0; `naga` MIT OR Apache-2.0 (MSRV 1.87) |
| `greencam-ui` | core, io, ai, plugin, gpu | — (binary crate, the only integration point) | no | `egui`/`eframe` over the shared `wgpu::Device` | none | `egui`/`eframe` MIT OR Apache-2.0 (eframe 0.35 MSRV 1.92 → ui MSRV 1.92, §9.6) |
| macOS camera extension | its own Swift/ObjC target, outside the workspace | Cargo workspace membership | n/a | CoreMediaIO, CoreVideo, IOSurface | n/a (not Rust) | Apple frameworks — not a Cargo dependency |
| dev/bench only (never shipped) | `criterion`, `countme` | the runtime graph | no | none | n/a | `criterion` Apache-2.0 OR MIT (dev-dep only, MSRV 1.86); `countme` MIT OR Apache-2.0 (bench/dev only) |
| **Excluded — `virtualcam`** | never linked, in any configuration | the Apache-2.0 core | n/a | n/a | n/a | AGPL-3.0 — must stay out; any link contaminates the Apache-2.0 core |
| **Excluded — GStreamer** | never linked, in any configuration | the Apache-2.0 core | n/a | n/a | n/a | LGPL/GPL — rejected (§9.4) |

OS-blind rule (§9.1, §9.6):

* Only `greencam-io` contains `#[cfg(target_os)]`, one module per OS backend; `core`, `ai`,
  `plugin`, `gpu`, `ui` compile with no target-os cfg and no platform framework in their graphs.
* Per-OS dependencies are Cargo features, so a Linux build never links `windows` and a Windows
  build never links `objc2-*` (§9.6). Feature **names are OPEN** (proposed, not settled):
  `capture-v4l2`, `capture-avf`, `capture-mf`, `sink-v4l2loopback`, `sink-pipewire`, `sink-mf`,
  `sink-cmio`, `bridge-ndi`, `bridge-syphon`, `dmabuf` (§8.2.3, §9.4).
* Targets: `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`,
  `x86_64-pc-windows-msvc`; MSRV is **per crate** (§9.6 is the authority; AM-7 records the plugin-host
  pin), not one workspace floor, and a crate
  **inherits the MSRV of what it links** (§9.6): `core`, `io`, `gpu`, `plugin` at 1.88;
  `greencam-ui` at **1.92** (`eframe` 0.35 MSRV 1.92 — advisor research pass, Dec 2026, **pinned:
  `egui = 0.35`**; 0.36+ declare MSRV 1.95, so an egui upgrade raises the UI and app floors);
  `greencam-ai` at 1.92 (`ort` raises it — §8.2.5, C9); the app at 1.92. Note (AM-7): the plugin
  host is pinned to **36.0.24** (MSRV 1.86, Apache-2.0 WITH LLVM-exception) — the most recently
  patched release meeting the 1.88 gate (37.0.3 = 1.87 and 38.0.4 = 1.88 also qualify) — recorded at
  M4, with the ladder re-checked at M0.
* `MockCapture` (§9.6) is a `greencam-io` backend behind the same `Capture` trait, so pipeline
  logic is testable on any OS without hardware; every hardware test is `#[ignore]` with its setup
  command in the comment.
* No CI runs the code gates (AGENTS.md): the only workflow is `docs-status`, which writes document
  status on merge. A gate that was not run locally is a reported gap, never a pass.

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
| `05-ui-and-virtual-camera.md` | UI + output fan-out + host-state UX | `greencam-ui`; I/O bar, layer stack, inspector; sink lifecycle and the fallback ladder; the preview rule (AM-6): preview **targets** 60 fps and sheds to 30 fps only while the system gate is exceeded — the pipeline never sheds | §2 threading table, §4, §9.1 rule 2, §9.3 fallback ladder, §9.5 rules, §8.2.2, §8.2.8 |

Cross-slice rules: the `GpuFrame` question (C1/C4) is **resolved by AM-1/AM-5/AM-8/AM-12** —
`GpuFrame` lives in `greencam-gpu`, `MaskHandle` and `FrameHandle` are core records whose handle
values that texture manager allocates and resolves (an io sink resolves through the `io → gpu`
edge, §9.1 rule 3), and `Capture::poll` returns `CapturedFrame { staging: BufferHandle,
layout: FrameLayout }` from `greencam-io`. `RenderPlan`/`DrawCommand` (`04`) and the plugin ABI
(`03`) are one negotiation, not two, and their vocabulary is settled by AM-4: the `#[repr(C)]`
records, including `CommandBatch { param_writes: [ParamWrite; 8], commands: [DrawCommand; 16] }`,
are defined in `greencam-core`.

---

## 5. Roadmap and gates

Milestones M0..M10 and their measured gates live in [`06-roadmap.md`](06-roadmap.md), the single
gate source for this stack: no threshold is stated here, and no slice doc re-states one (AM-11).
Gate reporting rules are unchanged: median **and** p95 per stage (AGENTS.md), "no numbers, no merge".


---

## 6. Open challenges

These were the conflicts found while mapping, plus the challenges the 2026-12-11 architecture review (PR #22) and its adversarial audit opened as C10 … C18. The accepted rulings in design doc **§10 (AM-1 …
AM-27)** are the authority: each row is marked **RESOLVED by AM-n** with the ruling name, or **open,
owned by Mx**. Nothing here is re-litigated (AGENTS.md).

### C1 — `GpuFrame` sits in a crate that may not name `wgpu`

**RESOLVED by AM-1** (frame types in `greencam-gpu`) and **AM-8** (core signatures are blind):
`GpuFrame` and `IngestContext` are defined in `greencam-gpu`; `MaskHandle` is a core record whose
handle value that texture manager allocates and resolves; `greencam-core` is OS-blind **and**
GPU-blind (`FrameFormat`, `FrameLayout`, geometry only). The accepted `io → gpu` edge lets
`greencam-io` call `device`/`queue` for ingest and readback without owning the `Device`.

### C2 — `SinkState` (4) vs named host states (7)

**RESOLVED by AM-2/AM-9**: `SinkState` is exactly the seven §9.5 names (`Ready`, `PermissionDenied`,
`NeedsSystemInstall`, `DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `GpuDeviceLost`);
`HostError` is the seam-facing seven (the six shared names plus `BackendMismatch`, no `Ready`).
Policy denial reports as `PermissionDenied` with the machine-readable `denied_by` detail
(`policy` | `tcc` | `consent` | `portal`). policy denial is a detail, not an eighth state, and
`BackendMismatch` surfaces in the UI as `NeedsSystemInstall`, never as its own UI state.

### C3 — CPU fallback has no budget row

**RESOLVED by AM-4** (CPU-fallback control share ≤ 2 ms) and AM-6 (preset clamped to M256,
§8.2.10, clamp shown in diagnostics); CPU-path frame gates are gate rows in `06-roadmap.md`.

### C4 — who uploads the captured frame

**RESOLVED by AM-5** (staged raw bytes): `Capture::poll` returns `CapturedFrame { staging:
BufferHandle, layout: FrameLayout }`; the RGBA texture exists only after the unpack pass on the
render thread. `greencam-gpu` runs the unpack compute (AM-1, AM-5).

### C5 — ingest formats outside `FrameFormat`

**RESOLVED by AM-2/AM-5**: raw bytes + a stride-carrying `FrameLayout`, unpacked in compute
(§8.2.1); `kCVPixelFormatType_24RGB` and `24BGR` are accepted ingest formats with the byte order
recorded per device. The per-sink format/stride table is owned by `01` with a "measured at M6" gate.

### C6 — `unsafe` outside `greencam-io`

**RESOLVED**: AM-10 records the ruling — unsafe is confined to `greencam-io` platform modules,
`greencam-gpu` HAL interop (`as_hal` / `create_texture_from_hal`) and the plugin FFI boundary,
each block with a `// SAFETY:` line; panics never cross `extern "C"` (`catch_unwind`).

### C7 — macOS handoff mechanism

**Open, owned by M9** — IOSurface vs shared memory is unmeasured and has no Rust precedent (§8.3,
§9.8); the design doc already calls it a spike.

### C8 — "uniforms" vs "draw commands"

**RESOLVED by AM-4** (records in `greencam-core`): `DrawCommand`, `ParamBlock`, `ParamWrite` and
`CommandBatch` are plain `#[repr(C)]`, `CommandBatch { param_writes: [ParamWrite; 8], commands:
[DrawCommand; 16] }` per plugin per frame, and the render thread consumes the batch and writes
uniforms.

### C9 — workspace MSRV below a dependency's MSRV

**RESOLVED by §9.6 + AM-7** (MSRV per crate, and a crate inherits the MSRV of what it links):
`core`/`io`/`gpu`/`plugin` 1.88, `greencam-ui` 1.92 (`eframe` 0.35, pinned — advisor research pass,
Dec 2026), `greencam-ai` 1.92, the app 1.92, with the AM-7 pin — wasmtime **36.0.24** (MSRV 1.86,
Apache-2.0 WITH LLVM-exception, the most recently patched release meeting the 1.88 gate) recorded at
M4, ladder re-checked at M0.

### C10 — the model-input readback had two sizes and one slot

**RESOLVED by AM-13**: the slot crossing the bus is RGB8 (`w·h·3` = 196,608 B at 256², 786,432 B at 512²) and
the f32 NCHW tensor `ort` consumes is assembled CPU-side from it, so `02` §4's 786,432 B and `04` §7's 196,608 B
are the same path measured at different points, not two numbers; the ring is 2 slots ping-pong so render never
blocks; the mask upload is enumerated as the fourth CPU contact.

### C11 — MJPG 1080p60 decode was excluded from the GPU-EP budget

**RESOLVED by AM-14 + AM-25**: raw YUV 1080p60 needs 248.8 MB/s, above the USB2 isochronous ceiling (24.6 MB/s),
so MJPG is the mainstream 60 Hz capture mode and §5 carries its decode + upload as a row.

### C12 — §5 measured busy time and promised nothing about latency

**RESOLVED by AM-15**: §5 carries glass-to-glass targets (median ≤ 3 frame periods, p95 ≤ 4) whose floor follows
from the design's own depth plus the consumer queue, with the 2-period figure as an M6 stretch measurement at
ring depth 2 and `max_buffers = 2`.

### C13 — the thread census had no thread to run `update()` in

**RESOLVED by AM-16**: §2 gains the Control Thread (fuel/epoch, validation, ticker); render consumes validated
output and never validates.

### C14 — YUV range and matrix were stated only for the macOS formats

**RESOLVED by AM-17**: limited-range default, BT.709 ≥720p / BT.601 legacy SD, range + matrix as uniforms in the
unpack **and** pack shaders, so preview and the sink agree.

### C15 — an EP dying mid-run had no name

**RESOLVED by AM-18**: `PipelineError::ModelRunFailed(EpName)` + keep-last-good-mask + session rebuild on the
inference thread; the variant list in §2 of this map is the canonical set.

### C16 — "Locked 60 Hz" made a 30 Hz camera an edge case

**RESOLVED by AM-19**: pacing is capture-arrival-driven; no thread owns a 60 Hz clock.

### C17 — v2.0 froze machinery whose consumer is out of v2.0 scope, and dropped the caps with it

**RESOLVED by AM-20 + AM-21 + AM-22 + AM-27**: `DrawCommand` / `ParamBlock` / `ParamWrite` / `CommandBatch` move
to a post-1.0 appendix (the overlay/sticker path keeps its v2.0 geometry through `PipelineConfig`); the WGSL
loop lint **stays in v2.0** because AM-4 leaves unsigned plugins untrusted *today*; `P1440`/`P2160` move
post-1.0; and `GpuLimits.max_uniform_bytes` = 65,536 B per plugin per frame restores the ceiling AM-20 deleted.

### C18 — the gate, the sink ring and the verified facts were left unstated

**RESOLVED by AM-24 + AM-25 + AM-26**: facts recorded against source (nokhwa Apache-2.0 from 0.5.1, 0.5.0 and
0.4.x MPL-2.0; v4l2loopback NV12 `#ifdef`-conditional, YUYV unconditional; wgpu 31 NV12 *does* grant `COPY_DST`,
so §8.2.1's "no `COPY_DST`" is a wgpu-25 fact corrected here; `wgpu::Queue` is mutexed); gates stated per
capture class; sink-ring slot ownership ruled (publish/release, render skips held slots).
