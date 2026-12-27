---
type: spec
summary: Crates, frozen contract rows, dependency direction, slice assignments, conflicts C1–C27
status: approved
date: 2026-12-26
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
| Frame & pipeline vocabulary | `greencam-core` | Own the vocabulary every other plane speaks: pixel format, frame geometry + `pts_ns`, composable `Vec<Layer>` config, typed `ModelOutput`/`TrackingFrame`, lock-free mailboxes. | `FrameFormat`, `FrameLayout`, `CapturedMeta`, `OutputFrame`, `PipelineConfig`, `Layer`, `FrameSeq`, `ModelOutput`, `TrackingFrame`, `CapabilityId`; `Capture`/`Output`/`VisionModel` traits | §1, §2, §3 Stages 1–5, §5, §6, §9.1, AM-28…AM-35 |
| Input portability adapter | `greencam-io` (V4L2, AVFoundation, Media Foundation, `MockCapture`) | Turn an OS camera into raw/YUV bytes inside a Render-owned staging slot on the pipeline's clock, latest-frame-wins, with stable-ID hot-plug and poll-cancellable shutdown. | `impl Capture`, `CaptureReq`, `PermissionState`, `RawCaptureFormat`, OS-error→`HostError` mapping | §3 Stage 1, §8.2.1, §8.2.9, §9.1, §9.2, §9.5, AM-29, AM-33 |
| Demand-driven inference plane | `greencam-ai` | Run only the ONNX models required by enabled layers (`matting`, `hands`, future `face`/`pose`) through the low-tier EP chain (`TensorRT/CUDA/CoreML/DirectML/OpenVINO/XNNPACK/CPU`), sleeping at 0 ms when unused. | `VisionModel`, `TensorSpec`, `ModelOutput`, `TrackingFrame`, demand-driven capability scheduler, `"GPU provider: none"` status | §3 Stage 2, §5, §8.1, §8.2.4, §8.2.5, §8.2.10, AM-28, AM-31 |
| Two-tier control plane (plugins, filters, interactive effects) | `greencam-plugin` | Load declarative `.gcplug` bundles (Tier 1, 0 Wasm cost), run optional `plugin.wasm` via `wasmi` under deterministic fuel limits (Tier 2, v2.1), and manage GitHub/GitLab installs (M5b). | `.gcplug` package + `manifest.toml`, `FrameContext`/`UpdateResult` ABI, WGSL lint gate, `PluginState`, Plugin Manager installer | §3 Stage 3, §4, §7, §8.2.6, AM-21, AM-27, AM-32, AM-34, AM-35 |
| Single-submitter render plane | `greencam-gpu` | Own `wgpu::Device`/`Queue`, execute the free-order composable `Vec<Layer>` stack with low-tier optimizations (mask-res feather blur, overlay batching, pass skipping, zero-pass passthrough), and manage assets/readback rings. | `Vec<Layer>` compositor, `MatteEdge`, `GpuLimits`, shader lint at load, `Device::set_device_lost_callback` recovery + third-party shader quarantine | §3 Stage 4, §5, §8.1, §8.2.1, §8.2.6, AM-28, AM-29, AM-30 |
| UI | `greencam-ui` | Drive `winit` + `egui-winit` + `egui-wgpu` over the engine-owned `wgpu::Device`, show live preview, edit/save/revert `LayerInstance`s with per-layer cost badges, manage plugins (M5b), and report host states. | Immutable `PipelineConfig` snapshots out; `SinkKind::Preview` surface in; I/O bar, Save/Revert presets, Plugin Manager + per-layer cost UX | §2 threading table, §4, §8.1, §9.1 rule 2, §9.5, AM-29, AM-33, AM-35 |
| Virtual camera outputs | `greencam-io` sinks + out-of-workspace macOS extension target | Drain acquired readback mailbox slots to preview, virtual cameras, and bridges, degrade along the ladder, expose install/approval as states. | `impl Output`, `SinkKind`, `SinkState`, per-OS frame handoff (4-slot mailbox ring; optional `hal-interop` for IOSurface/DXGI) | §3 Stage 5, §7, §8.2.2, §8.2.3, §8.2.8, §9.1, §9.3, §9.4, §9.5, §9.7, AM-29 |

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
| `GpuFrame` | `greencam-gpu` | internal / optional `hal-interop` | **FROZEN** (AM-1, AM-29) | Internal render texture + `FrameLayout`; exposed to `io` only behind optional feature `hal-interop` (M9/M10 DXGI/IOSurface). Standard capture/sink paths pass mapped byte slices (`CapturedMeta` / `OutputFrame`), eliminating opaque `u32` handle tables across crates. |
| `ModelOutput` & `TrackingFrame` | `greencam-core` | inference → control/render | **FROZEN** (AM-31) | Replaces single-mask `MaskHandle` in `VisionModel::infer`: typed `ModelOutput` (`Mask`, `Hands { hands, gestures, pts_ns }`, extensible) + timestamped `TrackingFrame`. Render uploads `u8` masks directly via `Queue::write_texture`. |
| `Capture` | declared core, implemented io | input seam | **FROZEN** (AM-5, AM-29, AM-33) | `open(CaptureReq) -> Result<FrameLayout, HostError>`, `poll(&mut [u8]) -> Result<Option<CapturedMeta>, HostError>`, `permission()`. Fills Render-owned writable staging slot, carries `pts_ns`, `FrameSeq`, and `YuvColorSpace`. |
| `CapturedMeta` | `greencam-core` | input seam | **FROZEN** (AM-29, AM-33) | `{ seq: FrameSeq, pts_ns: u64, layout: FrameLayout, color: YuvColorSpace }`; raw/YUV bytes live in Render's 3-slot `MAP_WRITE \| COPY_SRC` staging ring. |
| `OutputFrame` | `greencam-core` | render → output seam | **FROZEN** (AM-29, AM-33) | `{ seq: FrameSeq, pts_ns: u64, layout: FrameLayout, bytes: &[u8] }`: slice from an acquired 4-slot readback mailbox slot (`Output::submit` on the Output Thread; no cross-thread `wgpu` calls). |
| `Output` | declared core, implemented io | output seam | **FROZEN** | §9.1 signature is the contract, and §9.1 rule 2 (preview is a sink, always the degradation target) is the seam's most load-bearing rule. |
| `SinkKind` | `greencam-core` | output seam | **FROZEN** | Exactly `Preview`, `VirtualCamera`, `Bridge`; §9.4 assigns every named technology to one of those three, so no fourth kind is admissible. |
| `SinkState` | `greencam-core` | output seam | **FROZEN** (AM-2, AM-9) | Exactly the seven UI-facing names — `Ready`, `PermissionDenied`, `NeedsSystemInstall`, `DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `GpuDeviceLost` (§9.5) — plus the machine-readable `denied_by` detail (`policy` \| `tcc` \| `consent` \| `portal`). |
| `HostError` | `greencam-core` | both seams | **FROZEN** (as a rule) | "OS failures arrive as named states, never raw `io::Error`; panics never cross the seam" (§9.1 rule 4, §9.5) is not negotiable; AM-9 names the seam-facing set — `PermissionDenied`, `NeedsSystemInstall`, `DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `BackendMismatch`, `GpuDeviceLost` — and maps `BackendMismatch` to the UI's `NeedsSystemInstall`. |
| `PermissionState` | `greencam-core` | input seam | **OPEN** | §9.1 fixes the rule "queryable before opening, so the UI prompts deliberately"; the variants and their per-OS meaning (§9.2) are a slice-doc decision. |
| `VisionModel` | `greencam-core` (trait), `greencam-ai` (impls) | inference seam | **FROZEN** (AM-31) | Demand-driven multi-capability trait: `id()`, `capability()`, `input_spec()`, `infer(&mut self, input: &[u8], layout: FrameLayout, pts_ns: u64) -> Result<ModelOutput, PipelineError>`, `reset_state()`. Host owns inference; 0 subscribers = 0 ms. |
| `Layer` stack (`Vec<LayerInstance>`) | `greencam-core` (config), `greencam-gpu` (executes) | ui/control → render | **FROZEN** (AM-30, AM-35); internals **OPEN** (AM-23) | Replaces chain-only DAG + `PlanRejected` + post-1.0 `DrawCommand`/`CommandBatch`. Free-order composable layer instances keyed by `instance_id: u64` (multiple instances of the same plugin supported), independently enabled/disabled/reordered (`PersonCutout`, filters with `All \| BackgroundOnly \| ForegroundOnly` scope, batched overlays, interactive shaders). |
| `PluginManifest` + `FrameContext`/`UpdateResult` ABI | `greencam-core` / `greencam-plugin` | plugin boundary | **FROZEN** (invariants, AM-27, AM-32) | Two-tier `.gcplug`: Tier 1 declarative (0 Wasm cost, v2.0.0), Tier 2 optional `plugin.wasm` via `wasmi` (v2.1). `UpdateResult { active: u32, uniform_len: u32 }` (`active == 0` skips GPU pass; `uniform_len ≤ 65,536 B`). Plain `#[repr(C)]`, compile-time size assertions, deterministic fuel cap, shaders linted at load. |
| Stage budget constants | `greencam-core` | all planes | **FROZEN** | The §5 numbers (1.5 / ≤5.0 MJPG / 3–6 / 0.5 / 1.5–2.5 / 1.0 ms) are the gate, per capture class (AM-25): 11.5 ms p95 on raw NV12/YUYV, 22 ms p95 on MJPG 1080p60 (30 Hz path); §5 also carries end-to-end latency (AM-15) and CPU-EP inference fallback with GPU render active (AM-28). |
| `PipelineConfig` | `greencam-core` | ui → render | **FROZEN** (as a rule) | §2 threading table: the UI sends immutable snapshots (including ordered `layers: Vec<LayerInstance>`, AM-35) to the render thread; exact field shape is OPEN. |
| `PluginState` | `greencam-plugin` | plugin boundary | **FROZEN** (AM-4) | Exactly `Enabled`, `Disabled`, `Trapped`, `Rejected(reason)`; an `api_version` mismatch is `Rejected(api_version)` with no conversion. |
| `PipelineError` | the plane that raises it | control → render → ui | **FROZEN** (AM-3, AM-6, AM-18) | Exactly `ModelLoadFailed` (`greencam-ai`), `ModelRunFailed(EpName)` (`greencam-ai`, AM-18), `ShaderRejected`, `PluginTrapped`, `ProviderUnavailable`, `AssetBudgetExceeded` (AM-6). `EpName` (`TensorRt \| Cuda \| CoreMl \| DirectMl \| OpenVino \| Xnnpack \| Cpu`, AM-28) is core vocabulary. Pipeline-side failures use `PipelineError`, never a sink state. |
| `MatteEdge` | the render plane (`greencam-gpu`) | render ↔ ui | **FROZEN** (AM-3, AM-28) | `MatteEdge { feather_px: 0..=32, threshold: 0.0..=1.0 }`, owned by the render plane; feather blur executes at **256×256 mask resolution** before upsampling (AM-28). |
| `RawCaptureFormat` | `greencam-io` | input seam | **FROZEN** (AM-2, AM-1) | The ingest-side formats (YUYV, NV12, `kCVPixelFormatType_24RGB`, `24BGR` *(macOS `Fmt24` not implemented: AM-37)*, MJPG→planar YUV) live here, not in `FrameFormat`; the seam carries raw/YUV bytes + stride-carrying `FrameLayout` + `YuvColorSpace` (§8.2.1, AM-33). |

Genuinely **OPEN** after the §10 rulings — nothing below may be presented as settled: the per-sink
format/stride table numbers (`01`, measured at M3/M9/M10), the TensorRT engine-cache cost, the `ort`
binding shape (M6), pipeline-cache eviction (churn measured at M2), the `GpuLimits` ceilings (proposed
load-time ceilings, pending M2), and plugin signing (post-1.0: v2.0 enforces no signatures).

### Signature sketches

```rust
// ---- frame vocabulary (core) -------------------------------------------------
// FROZEN — exists in crates/greencam-core/src/lib.rs today
pub enum FrameFormat { Rgba8Unorm, Bgra8Unorm, Yuyv, Nv12 }
pub struct FrameLayout { pub width: u32, pub height: u32, pub stride_bytes: u32, pub format: FrameFormat }

// FROZEN by AM-1 — defined in greencam-gpu: a wgpu texture + the core FrameLayout.
// greencam-core stays OS-blind and GPU-blind (FrameFormat, FrameLayout, geometry only).
pub struct GpuFrame { /* wgpu texture, layout: FrameLayout, seq: FrameSeq */ }   // greencam-gpu

// ---- input seam (§9.1, AM-29, AM-33) ----------------------------------------
pub trait Capture: Send {
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError>;
    fn poll(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError>; // latest-frame-wins, never blocks
    fn permission(&self) -> PermissionState;
}
pub struct CaptureReq { /* stable device_id, width, height, fps, preferred formats */ }
pub struct CapturedMeta { pub seq: FrameSeq, pub pts_ns: u64, pub layout: FrameLayout, pub color: YuvColorSpace }

// ---- output seam (§9.1, AM-29, AM-33) ---------------------------------------
pub struct OutputFrame<'a> { pub seq: FrameSeq, pub pts_ns: u64, pub layout: FrameLayout, pub bytes: &'a [u8] }
pub trait Output: Send {
    fn kind(&self) -> SinkKind;
    fn state(&self) -> SinkState;
    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError>;
    fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError>; // output thread: no alloc, no block, drops if behind
}
pub enum SinkKind { Preview, VirtualCamera, Bridge }
// FROZEN by AM-2/AM-9 — the seven UI-facing SinkState names:
pub enum SinkState { Ready, PermissionDenied /* carries denied_by + remediation string */,
                     NeedsSystemInstall /* carries remediation string */, DeviceBusy, DeviceLost,
                     ProducerNotConnected, GpuDeviceLost }
pub enum DeniedBy { Policy, Tcc, Consent, Portal }   // FROZEN by AM-2

// ---- host state vocabulary (§9.5) -------------------------------------------
pub enum HostError { PermissionDenied, NeedsSystemInstall, DeviceBusy, DeviceLost,
                     ProducerNotConnected, BackendMismatch, GpuDeviceLost }
pub enum PermissionState { Unknown, Granted, Denied, NotRequired }   // OPEN set

// ---- demand-driven inference seam (§3 Stage 2, AM-31) -----------------------
pub enum CapabilityId { Matting, Hands, Face, Pose }
pub trait VisionModel: Send {
    fn id(&self) -> &str;
    fn capability(&self) -> CapabilityId;
    fn input_spec(&self) -> TensorSpec;                      // e.g. 256x256 RGB8 or hand ROI
    fn infer(&mut self, input: &[u8], layout: FrameLayout, pts_ns: u64)
        -> Result<ModelOutput, PipelineError>;
    fn reset_state(&mut self);                               // recurrent tensors on resize/reconnect
}
pub enum ModelOutput {
    Mask { data: Vec<u8>, layout: FrameLayout, pts_ns: u64 },
    Hands { hands: [Option<HandLandmarks>; 2], gestures: GestureFlags, pts_ns: u64 },
}

// ---- two-tier control-plane ABI (§3 Stage 3, AM-27, AM-32) ------------------
// manifest.toml keys (FROZEN set): id, version, api_version, params[], requires[], shaders[], optional wasm/scale/scope
// Tier 1 (declarative): no plugin.wasm — 0 Wasm cost. Tier 2 (interactive, v2.1 via wasmi): init(); update(...)
#[repr(C)]
pub struct FrameContext { pub dt_sec: f32, pub time_sec: f32, pub pts_ns: u64, pub width: u32, pub height: u32 }
#[repr(C)]
pub struct UpdateResult { pub magic: u32, pub abi_version: u16, pub active: u16, pub uniform_len: u32 }
const _: () = assert!(core::mem::size_of::<UpdateResult>() == 12);   // active == 0 skips GPU pass (AM-32)
// OPEN: exact HandLandmarks / GestureFlags / parameter encoding layout
```

---

## 3. Dependency direction and the OS-blind rule

One-way, acyclic (§6, AM-29). Accepted edges: `greencam-ui` → {`io`, `ai`, `plugin`, `gpu`, `core`};
`gpu` → `core`; `plugin` → `core`; `ai` → `core` (no `wgpu` dependency, AM-29); `io` → `core` (plus
optional `gpu` strictly behind feature `hal-interop` for M9/M10 DXGI/IOSurface spikes). Prohibitions:
`core` depends on nothing; `plugin` never on `io`/`ai`/`gpu`; `gpu` never on `io`/`ai`/`plugin`;
`ai` never on `io`/`plugin`/`gpu`/`ui`; `io` never on `ai`/`plugin`/`ui`.

| Crate | May depend on | Must never depend on | `#[cfg(target_os)]` | Platform framework linked | `unsafe` sites | License of the linked third party |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `greencam-core` | nothing in the workspace | `wgpu`, `ort`, `wasmi`, any camera/display/OS framework | no | none | none | none — core links nothing |
| `greencam-io` | core (optional `gpu` only under `hal-interop`, AM-29) | `greencam-ai`, `greencam-plugin`, `greencam-ui` | yes — the only crate where it appears | V4L2/`nix`, AVFoundation/CoreMediaIO via `objc2-*`+bindgen, `windows` (MF) | ioctls, COM, optional `as_hal` — each with `// SAFETY:` | `nix` MIT; `windows` MIT OR Apache-2.0; `libc` MIT OR Apache-2.0; `objc2-*` Zlib OR Apache-2.0 OR MIT (`01` §7) |
| `greencam-ai` | core only (AM-29 removes `ai → gpu`) | `greencam-io`, `greencam-plugin`, `greencam-gpu`, `greencam-ui` | no | ONNX Runtime via `ort` | `ort` FFI only | `ort` **2.0.0-rc.15 pinned** MIT OR Apache-2.0 (MSRV 1.92; ONNX Runtime itself MIT) |
| `greencam-plugin` | core (its only crate edge, AM-4) | `greencam-io`, `greencam-ai`, `greencam-gpu` | no | `wasmi` (Tier 2 opt-in, AM-32); background installer (`ureq` + `rustls` + `zip`, M5b, AM-35; runtime sandbox stays 100% network-blind) | none required (`wasmi` is safe Rust) | `wasmi` MIT OR Apache-2.0; `ureq` MIT OR Apache-2.0; `rustls` Apache-2.0 OR ISC OR MIT; `zip` MIT |
| `greencam-gpu` | core | `greencam-io`, `greencam-ai`, `greencam-plugin`, `greencam-ui` | no | `wgpu` (Vulkan/Metal/D3D12) | optional HAL interop module only — C6 | `wgpu`/`wgpu-core` MIT OR Apache-2.0; `naga` MIT OR Apache-2.0 |
| `greencam-ui` | core, io, ai, plugin, gpu | — (binary crate, the only integration point) | no | `winit` + `egui-winit` + `egui-wgpu` over engine-owned `wgpu::Device` (AM-29) | none | `winit` Apache-2.0; `egui`/`egui-wgpu` MIT OR Apache-2.0 (pinned `egui = 0.35`, MSRV 1.92) |
| macOS camera extension | its own Swift/ObjC target, outside the workspace | Cargo workspace membership | n/a | CoreMediaIO, CoreVideo, IOSurface | n/a (not Rust) | Apple frameworks — not a Cargo dependency |
| dev/bench only (never shipped) | `criterion`, `countme` | the runtime graph | no | none | n/a | `criterion` Apache-2.0 OR MIT; `countme` MIT OR Apache-2.0 |
| **Excluded — `virtualcam`** | never linked, in any configuration | the Apache-2.0 core | n/a | n/a | n/a | AGPL-3.0 — must stay out |
| **Excluded — GStreamer** | never linked, in any configuration | the Apache-2.0 core | n/a | n/a | n/a | LGPL/GPL — rejected (§9.4) |

OS-blind rule (§9.1, §9.6):

* Only `greencam-io` contains `#[cfg(target_os)]`, one module per OS backend; `core`, `ai`,
  `plugin`, `gpu`, `ui` compile with no target-os cfg and no platform framework in their graphs.
* Per-OS dependencies are Cargo features, so a Linux build never links `windows` and a Windows
  build never links `objc2-*` (§9.6). Feature **names are OPEN** (proposed, not settled):
  `capture-v4l2`, `capture-avf`, `capture-mf`, `sink-v4l2loopback`, `sink-pipewire`, `sink-mf`,
  `sink-cmio`, `bridge-ndi`, `bridge-syphon`, `hal-interop`, `dmabuf` (§8.2.3, §9.4, AM-29).
* Targets: `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`,
  `x86_64-pc-windows-msvc`; **unified workspace MSRV = Rust 1.92 (AM-32)** (`ort 2.0.0-rc.15` and
  `egui 0.35` both require 1.92; `wasmi` replaces the pinned `wasmtime 36.0.24`).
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
| `02-inference-plane.md` | Inference plane | `greencam-ai`; `TensorSpec`, `ModelOutput`, EP chain, 4-tier matting registry (3 direct-download + RVM guided `.onnx` import), `hands` ROI | §3 Stage 2, §5 inference line, §8.1, §8.2.4, §8.2.5, §8.2.10, §7 licensing |
| `03-control-plane.md` | Plugins, filters, effects | `greencam-plugin`; two-tier `.gcplug` host (Tier-1 declarative + Tier-2 opt-in `wasmi`), `PluginManifest`, `FrameContext`/`UpdateResult` ABI, lint gate, Plugin Manager (`M5b`) | §3 Stage 3, §7 (TDR, trust flag), §8.2.6, plugin ABI rules in AGENTS.md |
| `04-render-plane.md` | Render plane | `greencam-gpu`; single-submitter `LayerCompositor`, composable free-order `Vec<Layer>`, 256² `MatteEdge`, ping-pong pair, PNG/GIF array manager, TDR quarantine & device-lost recovery | §3 Stage 4, §5 compositing line, §8.1 (array textures, egui zero-copy), §8.2.1, §8.2.3 (DMA-BUF stays a spike) |
| `05-ui-and-virtual-camera.md` | UI + output fan-out + host-state UX | `greencam-ui`; I/O bar, `LayerInstance` stack + Save/Revert + per-layer cost badges, inspector, Plugin Manager (`M5b`); sink lifecycle and the fallback ladder; the preview rule (AM-6): preview **targets** 60 fps and sheds to 30 fps only while the system gate is exceeded — the pipeline never sheds | §2 threading table, §4, §9.1 rule 2, §9.3 fallback ladder, §9.5 rules, §8.2.2, §8.2.8 |

Cross-slice rules: under **AM-29 (Single GPU Submitter)**, `greencam-gpu` owns `wgpu::Device`/`Queue`
exclusively; `greencam-io` and `greencam-ai` exchange mapped byte slices and typed `ModelOutput`
buffers through `greencam-core` (no opaque `u32` handle tables across crates; optional `io → gpu`
exists only under `hal-interop` for M9/M10 DXGI/IOSurface). Under **AM-30** and **AM-32**, the render
stack is a free-order composable `Vec<Layer>` and the plugin ABI is two-tier (`manifest.toml` + WGSL
Tier 1; opt-in `wasmi` `FrameContext → UpdateResult { active, uniform_len }` Tier 2).

---

## 5. Roadmap and gates

Milestones M0–M11 (including M5b) and M-C1 and their measured gates live in [`06-roadmap.md`](06-roadmap.md), the single
gate source for this stack: no threshold is stated here, and no slice doc re-states one (AM-11).
Gate reporting rules are unchanged: median **and** p95 per stage (AGENTS.md), "no numbers, no merge".


---

## 6. Open challenges

These were the conflicts found while mapping, plus challenges C10 … C18 (PR #22 review) and
**C19 … C26** (2026-12-14 Principal Architecture review & product-direction alignment). The accepted
rulings in design doc **§10 (AM-1 … AM-36)** are the authority: each row is marked **RESOLVED by AM-n**
with the ruling name, or **open, owned by Mx**. Nothing here is re-litigated (AGENTS.md).

### C1 — `GpuFrame` sits in a crate that may not name `wgpu`

**RESOLVED by AM-1; SUPERSEDED by AM-29 & AM-31 (see C20):** AM-1 originally placed `IngestContext` in
`greencam-gpu`, `MaskHandle` in `greencam-core`, and an unconditional `io → gpu` edge. AM-29
removes `IngestContext` and `MaskHandle`: `greencam-core` stays OS-blind **and** GPU-blind, standard
capture/sink paths pass mapped byte slices (`CapturedMeta` / `OutputFrame`), `ai → core` only, and
`io → gpu` exists solely behind the optional `hal-interop` feature for M9/M10 DXGI/IOSurface spikes.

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

**RESOLVED by AM-5; SUPERSEDED by AM-29 & AM-33 (see C20):** AM-5 originally proposed
`Capture::poll` returning `CapturedFrame { staging: BufferHandle, layout: FrameLayout }`. Under
AM-29 and AM-33, `Capture::poll(&mut [u8]) -> Result<Option<CapturedMeta>, HostError>` fills a
Render-owned writable `MAP_WRITE | COPY_SRC` staging slice directly; `greencam-gpu` unmaps it and
runs the WGSL unpack compute pass to `Rgba8Unorm`.

### C5 — ingest formats outside `FrameFormat`

**RESOLVED by AM-2/AM-5/AM-34:** raw bytes + a stride-carrying `FrameLayout`, unpacked in compute
(§8.2.1); `kCVPixelFormatType_24RGB` and `24BGR` *(not implemented on macOS: AM-37)* are accepted ingest formats with the byte order
recorded per device. The per-sink format/stride table is owned by `01` and measured at M3 (Linux) /
M9–M10 (Windows/macOS).

### C6 — `unsafe` outside `greencam-io`

**RESOLVED**: AM-10 records the ruling — unsafe is confined to `greencam-io` platform modules,
`greencam-gpu` HAL interop (`as_hal` / `create_texture_from_hal`) and the plugin FFI boundary,
each block with a `// SAFETY:` line; panics never cross `extern "C"` (`catch_unwind`).

### C7 — macOS handoff mechanism

**Open, owned by M10** — IOSurface vs shared memory is unmeasured and has no Rust precedent (§8.3,
§9.8); the design doc already calls it a spike.

### C8 — "uniforms" vs "draw commands"

**RESOLVED by AM-4; SUPERSEDED by AM-20 + AM-32 (see C17, C23):** AM-4 initially defined
`DrawCommand`, `ParamBlock`, `ParamWrite`, and `CommandBatch`. AM-20 retired those four records
from v2.0, and AM-32 finalized the two-tier `.gcplug` ABI (`FrameContext` → `UpdateResult { active,
uniform_len }` + validated uniform bytes ≤ 65,536 B, AM-27).

### C9 — workspace MSRV below a dependency's MSRV

**RESOLVED by §9.6 + AM-7; SUPERSEDED by AM-29 + AM-32 (see C20, C23):** the earlier per-crate
1.88/1.92 split (`eframe 0.35` + `wasmtime 36.0.24`) is superseded. The workspace uses one unified
MSRV (**Rust 1.92**, AM-32) with `ort 2.0.0-rc.15`, `winit` + `egui-wgpu` (`egui 0.35`, AM-29), and
opt-in `wasmi` (AM-32).

### C10 — the model-input readback had two sizes and one slot

**RESOLVED by AM-13**: the slot crossing the bus is RGB8 (`w·h·3` = 196,608 B at 256², 786,432 B at 512²) and
the f32 NCHW tensor `ort` consumes is assembled CPU-side from it, so `02` §4's 786,432 B and `04` §7's 196,608 B
are the same path measured at different points, not two numbers; the ring is 2 slots ping-pong so render never
blocks; the mask upload is enumerated as the fourth CPU contact.

### C11 — MJPG 1080p60 decode was excluded from the GPU-EP budget

**RESOLVED by AM-14 + AM-25**: raw YUV 1080p60 needs 248.8 MB/s, above the USB2 isochronous ceiling (24.6 MB/s),
so MJPG is the mainstream 60 Hz capture mode and §5 carries its decode + upload as a row.

### C12 — §5 measured busy time and promised nothing about latency

**RESOLVED by AM-15 + AM-34:** §5 carries glass-to-glass targets (median ≤ 3 frame periods, p95 ≤ 4) whose floor follows
from the design's own depth plus the consumer queue, with the 2-period figure as an **M3** stretch measurement at
ring depth 2 and `max_buffers = 2`.

### C13 — the thread census had no thread to run `update()` in

**RESOLVED by AM-16; SUPERSEDED by AM-29 + AM-32 (see C20, C23):** AM-16's 6th Control Thread and
same-thread epoch ticker are superseded; opt-in Tier-2 `wasmi` `update()` and uniform validation run
on the Render + UI Thread under deterministic fuel metering (AM-29, AM-32).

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
post-1.0; and `GpuLimits.max_uniform_bytes` = 65,536 B per plugin per frame restores the ceiling AM-20 deleted (with `UniformBytes` refined to `UpdateResult.uniform_len` by AM-32).

### C18 — the gate, the sink ring and the verified facts were left unstated

**RESOLVED by AM-24 + AM-25 + AM-26 + AM-29**: facts recorded against source (nokhwa Apache-2.0 from 0.5.1, 0.5.0 and
0.4.x MPL-2.0; v4l2loopback NV12 `#ifdef`-conditional, YUYV unconditional; wgpu 31 NV12 *does* grant `COPY_DST`,
so §8.2.1's "no `COPY_DST`" is a wgpu-25 fact corrected here; `wgpu::Queue` is mutexed); gates stated per
capture class; 4-slot sink-ring ownership ruled (published vs acquired, render skips held slots).

### C19 — low-tier consumer hardware bottlenecks & separate CPU software compositor

**RESOLVED by AM-28**: establishes the two top priorities (low-tier hardware render optimization +
composable multi-layer plugins). Removes the separate CPU software compositor (keep `wgpu` GPU
compositing active even on CPU-EP inference), moves `MatteEdge` feather blur to 256×256 mask
resolution (~32× cheaper), batches consecutive overlays into 1 pass, allows `scale = 0.25 | 0.5`
filter intermediates, adds zero-pass passthrough when 0 layers are enabled, and adds `OpenVINO` +
`XNNPACK` to the `ort` EP chain.

### C20 — 4-thread `wgpu::Queue` contention, invalid `STORAGE | MAP_READ`, `eframe` ownership & TDR loops

**RESOLVED by AM-29**: Single GPU Submitter (Render Thread only calls `wgpu::Device`/`Queue` and
`Device::poll`), 3-slot `MAP_WRITE | COPY_SRC` ingest ring + MJPG→planar YUV decode, GPU scratch →
`MAP_READ | COPY_DST` readback rings with 4-slot sink mailbox separation (published vs acquired),
model-input drop-on-full, `Queue::write_texture` mask upload (replacing invalid `R8Unorm` compute
storage write), `winit` + `egui-winit` + `egui-wgpu` replacing `eframe`, third-party shader
quarantine on `GpuDeviceLost`, and disk re-decode instead of a permanent 256 MiB CPU shadow store.

### C21 — chain-only "DAG" blocked free multi-layer composition

**RESOLVED by AM-30**: replaces the chain-only DAG and `PlanRejected` validator with a free-order
composable `Vec<Layer>` stack where every layer (including `PersonCutout`) can be enabled, disabled,
and reordered freely, with `All | BackgroundOnly | ForegroundOnly` mask scoping.

### C22 — `VisionModel::infer` could not return landmarks and matting was always-on

**RESOLVED by AM-31**: every AI capability (including `matting` and `hands`) is demand-driven from
enabled layers' `requires` (0 subscribers = 0 ms); `VisionModel::infer` returns typed `ModelOutput`
with monotonic `pts_ns` and optional host `GestureFlags`; multi-model scheduling supports ROI
tracking; `MatteEdge` removed from ONNX reload keys; `reset_state()` owned by Inference Thread.

### C23 — `wasmtime` JIT + broken same-thread epoch ticker vs. opt-in interactive plugins

**RESOLVED by AM-32**: two-tier `.gcplug` model — Tier 1 declarative (0 Wasm cost, v2.0.0) and Tier 2
optional `plugin.wasm` via `wasmi` (v2.1, deterministic fuel, tiny RAM, no JIT pages) with
`UpdateResult { active, uniform_len }` (`active == 0` skips GPU pass); leftover `CommandBatch`/`DrawCommand`
references removed; unified workspace MSRV 1.92.

### C24 — YUV `60–255` typo, missing `pts_ns`/negotiation/shutdown & per-layer cost UX

**RESOLVED by AM-33**: corrects AM-17 limited-range YUV to Y `16–235` / UV `16–240` (MJPEG full-range
`0–255`), adds `pts_ns`/`FrameSeq`/`YuvColorSpace`, deterministic capture fallback ranking,
driver-negotiated `bytesperline`, 256-byte `wgpu` alignment rules, stable hardware-ID hot-plug,
cancellable shutdown, per-layer/capability cost badges in the UI, and reconciles preview cadence +
render-loop-only zero-allocation testing.

### C25 — AI at M2 blocked core framework and Linux output at M6 delayed visual QA

**RESOLVED by AM-34**: re-sequences milestones into framework-first order (**M0 core → M1 Linux
capture → M2 render framework → M3 Linux virtual-camera output & visual QA → M4 Tier-1 `.gcplug`
→ M5 UI → M6 `greencam-ai` + Model Manager → M5b Plugin Manager (label kept, deferred after M6)
→ M7 Tier-2 `wasmi` + `hands` → M8 cross-OS preview → M9 Windows → M10 macOS → M11 deferred spikes**),
scoping M4 and M7 to **1–2 minimal proof plugins** each.

### C26 — Auto-save conflicted with live experimentation; remote plugin install/uninstall unspecified

**RESOLVED by AM-35**: layer state is keyed per `LayerInstance { instance_id: u64, plugin_id, ... }`
supporting multiple instances of the same plugin; live drag-drop experimentation uses explicit
**Save / Save-as-Preset / Revert** (`*` dirty state) instead of auto-saving on every edit; and
**M5b (Plugin Manager)** adds pinned GitHub/GitLab HTTPS archive install/remove via a background
worker (`ureq` + `rustls` + `zip`, extensible `PluginSource` + `installed.toml` lockfile,
`trusted = false` for unsigned community installs, atomic `.staging/` validation, safe hot-uninstall)
while keeping the plugin execution sandbox 100% network-blind.

### C27 — Bundled MODNet default, RVM output/ratio errors, and `ort 2.0.0-rc.15` EP updates

**RESOLVED by AM-36**: replaces the bundled `MODNet` default with a 4-tier Model Manager registry:
3 permissive direct-download models (`BiRefNet-lite` MIT dGPU, `PP-MattingV2-STDC1` Apache-2.0
balanced, `PP-HumanSegV2-Lite` Apache-2.0 low-tier / CPU-EP) plus `RVM` (GPL-3.0) as **guided
manual import only** (`[Go to download]` + `[Import .onnx file]`, no in-app download, no `.pth`);
no model weights ship in the repo or base installer; exact download URLs and `sha256` digests for
the 3 direct-download models are left for M6 implementation. Corrects RVM's outputs (`fgr` + `pha` +
`r1o..r4o`, never `fgv/mgv/bgv`) and
`downsample_ratio` rule, and records 2026 `ort 2.0.0-rc.15` EP updates (XNNPACK threading, OpenVINO
plugin EP, DirectML maintenance mode, CoreML `MLProgram` + static shapes, TensorRT engine cache).
`EpName::WebGpu`, `ModelOutput::Mask` buffer-return/letterbox/`TensorSpec`, RVM full-res readback
vs `AM-3`/`AM-13`, and EMA / Fast Guided Filter stay tracked as M6 open items (`02` §11 `#15–#20`).
