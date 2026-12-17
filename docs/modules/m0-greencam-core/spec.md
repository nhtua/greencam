---
type: spec
summary: Implementation specification for M0 (greencam-core) — frozen contracts, ABI layouts, lock-free mailboxes, metrics, and headless mock harness
status: approved
date: 2026-12-17
---

# Spec: M0 — `greencam-core` (Framework Contracts & Workspace Skeleton)

**Milestone:** M0 in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3.
**Owner crate:** `greencam-core` (`crates/greencam-core/`).
**Upstream authority:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§2, §3, §5, §6, §9, §10 AM-1…AM-35), [`../../design/00-component-map.md`](../../design/00-component-map.md) (§2–§3), [`../../design/01-io-portability.md`](../../design/01-io-portability.md), [`../../design/02-inference-plane.md`](../../design/02-inference-plane.md), [`../../design/03-control-plane.md`](../../design/03-control-plane.md), [`../../design/04-render-plane.md`](../../design/04-render-plane.md), [`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md), [`../../../AGENTS.md`](../../../AGENTS.md).

This specification is **implementation-ready** for downstream coding agents. It introduces no new
architectural rulings and changes no frozen contract or budget number (AM-11). Where upstream specs
leave an item `OPEN` for M0, this document states the proposed resolution explicitly in §11 for
human sign-off before coding starts.

---

## 1. Objective & Scope

### Objective

Establish the single, zero-dependency, OS-blind and GPU-blind vocabulary crate (`greencam-core`) and
the workspace skeleton (unified MSRV Rust 1.92) that every later milestone (`M1`–`M11`, `M-C1`) builds
against without circular dependencies or contract drift.

### In scope (M0 deliverables)

1. **Workspace skeleton update:** bump `workspace.package.rust-version` in [`../../../Cargo.toml`](../../../Cargo.toml) from `1.88` to **`1.92`** (AM-32); keep `[workspace] members = ["crates/greencam-core"]` only (`AGENTS.md`: a crate directory appears only when its code lands).
2. **Frame & color vocabulary:** retain and extend existing `FrameFormat` and `FrameLayout` in [`../../../crates/greencam-core/src/lib.rs`](../../../crates/greencam-core/src/lib.rs) with `FrameSeq`, `YuvRange`, `YuvMatrix`, `YuvColorSpace`, and 256-byte row-alignment helpers (AM-17, AM-33).
3. **Host I/O seam contracts:** `Capture`, `Output`, `CaptureReq`, `CapturedMeta`, `OutputFrame<'_>`, `SinkKind`, `DeniedBy`, `SinkState` (exact 7 names), `HostError` (exact 7 names), and `PermissionState` (OPEN item settled at M0 per `06-roadmap.md` §6) (AM-2, AM-5, AM-9, AM-29, AM-33).
4. **Demand-driven AI inference contracts:** `VisionModel`, `CapabilityId`, `DType`, `TensorSpec`, `EpName` (exact 7 names), `PipelineError` (exact 6 names), `Handedness`, `Landmark3D`, `HandLandmarks`, `GestureFlags`, `ModelOutput`, `TrackingFrame` (AM-3, AM-6, AM-18, AM-28, AM-31).
5. **Two-tier control-plane ABI:** `HOST_API_VERSION`, `UPDATE_RESULT_MAGIC`, `MAX_UNIFORM_BYTES`, `#[repr(C)] FrameContext`, `#[repr(C)] UpdateResult` (with compile-time `size_of`/`align_of` assertions and validator) (AM-27, AM-32).
6. **Composable layer stack & immutable config snapshot:** `OutputPreset` (`P360 | P720 | P1080`), `ModelInputPreset` (`M256 | M512`), `AspectMode`, `LayerScope`, `BlendMode`, `PassScale`, `#[repr(C)] MatteEdge`, `ParamValue`, `LayerKind`, `LayerInstance`, `PipelineConfig` (AM-3, AM-22, AM-28, AM-30, AM-33, AM-35).
7. **Canonical §5 budget & ring constants:** all frozen §5 targets, ceilings, ring depths, bus byte sizes, and YUV range bounds compiled in `greencam_core::budget` (values owned by `06-roadmap.md` / design doc §5, AM-11).
8. **Lock-free safe mailboxes & ring state machines:** `IngestRing` (3-slot), `ModelInputRing` (2-slot skip-on-full), `SinkMailbox` (4-slot separating *published* vs. *acquired*, AM-26/AM-29), and `TripleMailbox<T>` (wait-free 3-slot latest-value handoff with in-place buffer reuse) — all 100% safe Rust under `#![forbid(unsafe_code)]` with zero third-party runtime crates.
9. **Zero-allocation stage timing ring & histogram fold:** `StageId` (8 pipeline stages), `StageTimingRing` (lock-free SPSC `AtomicU32` ns ring), and zero-allocation bucket fold returning `(median_ns, p95_ns)` (`06-roadmap.md` §4).
10. **Headless mock harness & exit gates:** `MockCapture`, `MockOutput`, integration test `mock_loop_300_frames` (headless, zero steady-state allocation growth via `countme`), `cfg_scan_only_greencam_io` preparation test (prepares spike 9.7-4), and documented MSRV 1.92 dependency-ladder re-check (`ort = "=2.0.0-rc.15"`, `egui = "0.35"`, `wasmi`).

### Explicitly out of scope for M0 (do NOT implement)

* No other crates in `crates/` (`greencam-io`, `greencam-gpu`, `greencam-ai`, `greencam-plugin`, `greencam-ui` do not exist at M0).
* No `wgpu`, `ort`, `wasmi`, `winit`, `egui`, `nokhwa`, `serde`, `toml`, or OS-framework dependencies in `greencam-core`.
* No `RawCaptureFormat` (owned by `greencam-io` at M1, `01` §1), no `GpuFrame` / `GpuLimits` (owned by `greencam-gpu` at M2, `04` §1), no `PluginManifest` / `PluginState` / `PluginSource` (owned by `greencam-plugin` at M4/M5b, `03` §2–§12).
* No `P1440`/`P2160` presets (AM-22) and no retired `DrawCommand`/`ParamBlock`/`ParamWrite`/`CommandBatch` types (AM-20, AM-32).
* No `cargo bench` baseline or performance gate numbers (M0 reports no perf numbers; baseline starts at M1 per `06-roadmap.md` §3–§4).

---

## 2. Tech Stack & Dependency Hygiene

| Item | Requirement | Authority |
| :--- | :--- | :--- |
| Rust edition | `2021` (workspace root [`../../../Cargo.toml`](../../../Cargo.toml)) | Existing workspace |
| Unified MSRV | `rust-version = "1.92"` in root `Cargo.toml` | AM-32, design doc §9.6 |
| Runtime `[dependencies]` of `greencam-core` | **None** (`std` / `core` only) | `00` §3 ("none — core links nothing") |
| `[dev-dependencies]` of `greencam-core` | `countme = "3.0.1"` (MIT OR Apache-2.0; dev/bench only, never shipped) | AM-7, `00` §3, `06` §3–§4 |
| `unsafe` policy | `[workspace.lints.rust] unsafe_code = "forbid"` — zero `unsafe` anywhere in `greencam-core` | `00` §3, AM-10 |
| `#[cfg(target_os)]` | Forbidden in `greencam-core` (enforced by source-scan test) | §9.1, §9.6, `06` §4 |

**Dependency ladder re-check (M0 exit requirement, `06-roadmap.md` §3):** verify in an out-of-tree
scratch check (never committed to workspace `Cargo.toml` or `Cargo.lock`) that `ort = "=2.0.0-rc.15"`,
`egui = "0.35"` (pinned so 0.36+'s 1.95 bump stays opt-in), `wasmi` (latest 1.92-compatible release),
and `countme = "3.0.1"` resolve and check cleanly under Rust 1.92 with Apache-2.0-compatible licenses.
Record exact verified versions and licenses in the M0 PR description.

---

## 3. Commands

All commands run from the workspace root:

```sh
# Format check
cargo fmt --all -- --check

# Clippy lint gate (zero warnings)
cargo clippy --locked --all-targets --all-features -- -D warnings

# Unit + integration tests (including mock_loop_300_frames and cfg/ABI gates)
cargo test --workspace

# Focused test execution examples
cargo test -p greencam-core --test mock_loop_300_frames -- --nocapture
cargo test -p greencam-core --test cfg_and_abi_gates

# Doc gate (must pass on any doc edits)
python3 scripts/check-docs.py

# Secret scan before commit
rayloc scan --staged
```

Note: `cargo bench` has **no** targets and **no** baseline at M0 (`06-roadmap.md` §4: baseline starts at M1).

---

## 4. Project Structure

```text
Cargo.toml                                  # Update rust-version = "1.92"; members stays ["crates/greencam-core"]
crates/greencam-core/
├── Cargo.toml                              # Zero runtime deps; dev-dep countme = "3.0.1"
├── src/
│   ├── lib.rs                              # Crate doc, module declarations, flat public re-exports
│   ├── frame.rs                            # FrameFormat, FrameLayout, FrameSeq, YuvRange, YuvMatrix, YuvColorSpace
│   ├── seam.rs                             # Capture, Output, CaptureReq, CapturedMeta, OutputFrame, SinkKind, DeniedBy, SinkState, HostError, PermissionState
│   ├── inference.rs                        # VisionModel, CapabilityId, DType, TensorSpec, EpName, PipelineError, Handedness, Landmark3D, HandLandmarks, GestureFlags, ModelOutput, TrackingFrame
│   ├── abi.rs                              # HOST_API_VERSION, UPDATE_RESULT_MAGIC, MAX_UNIFORM_BYTES, FrameContext, UpdateResult + compile-time size/align asserts
│   ├── layer.rs                            # OutputPreset, ModelInputPreset, AspectMode, LayerScope, BlendMode, PassScale, MatteEdge, ParamValue, LayerKind, LayerInstance, PipelineConfig
│   ├── budget.rs                           # All canonical §5 target/ceiling/ring/bus/YUV constants (tracking 06-roadmap.md & design doc §5)
│   ├── mailbox.rs                          # IngestRing (3-slot), ModelInputRing (2-slot), SinkMailbox (4-slot), TripleMailbox<T>
│   ├── metrics.rs                          # StageId (8 stages), StageTimingRing (lock-free SPSC AtomicU32), StageHistogram (median + p95 zero-alloc fold)
│   └── mock.rs                             # MockCapture, MockOutput (headless synthetic Rgba8Unorm backend for M0 tests and cross-OS M1–M8 unit tests)
└── tests/
    ├── mock_loop_300_frames.rs             # M0 exit test: 300-frame headless loop with countme zero-allocation-growth assertion + stalled-sink test
    └── cfg_and_abi_gates.rs                # Source-scan test (no #[cfg(target_os)] outside greencam-io) + ABI/constant regression assertions
```

**Design note on `mock.rs` placement:** `00-component-map.md` §3 and `01-io-portability.md` §7 place
`MockCapture` under `greencam-io::mock`, while `06-roadmap.md` §3 lists `MockCapture` in M0 where only
`greencam-core` lands (`AGENTS.md` forbids creating empty crate directories ahead of their milestone).
Placing pure-Rust, zero-OS `MockCapture` / `MockOutput` in `greencam_core::mock` satisfies M0 cleanly
without creating `crates/greencam-io/` early; at M1, `greencam-io::mock` re-exports `greencam_core::mock`.

---

## 5. Detailed Module & Contract Specifications

### 5.1 `frame.rs` — Frame geometry, sequence, and YUV color space

Preserve all existing public items and unit tests from [`../../../crates/greencam-core/src/lib.rs`](../../../crates/greencam-core/src/lib.rs) verbatim (`FrameFormat`, `FrameLayout`, `min_row_bytes`, `stride_is_valid`, `byte_len`), re-exported from crate root.

Add:

* **`FrameSeq(pub u64)`** (`Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash`):
  * `pub const fn next(self) -> Self` (wrapping increment `self.0.wrapping_add(1)`).
  * `pub const fn raw(self) -> u64`.
* **`FrameLayout` helpers (AM-33):**
  * `pub const fn aligned_row_bytes(&self, alignment: u32) -> usize` — rounds `min_row_bytes(width)` up to a power-of-two/nonzero `alignment` (used with `WGPU_COPY_BYTES_PER_ROW_ALIGNMENT = 256`).
  * `pub const fn is_wgpu_row_aligned(&self) -> bool` — `self.stride_bytes % 256 == 0`.
  * `pub const fn is_empty(&self) -> bool` — `self.width == 0 || self.height == 0`.
* **`YuvRange`** (`Clone, Copy, Debug, Default, Eq, PartialEq`):
  * `#[default] Limited` — Y `16..=235`, Cb/Cr `16..=240` (V4L2 / MSMF / `Fmt420v` default, AM-17 + AM-33).
  * `Full` — `0..=255` (MJPEG JFIF / macOS `Fmt420y`, AM-17 + AM-33).
* **`YuvMatrix`** (`Clone, Copy, Debug, Default, Eq, PartialEq`):
  * `#[default] Bt709` — HD ≥ 720p (`height >= 720`).
  * `Bt601` — legacy SD (`height < 720`).
* **`YuvColorSpace`** (`Clone, Copy, Debug, Default, Eq, PartialEq`):
  * `{ pub range: YuvRange, pub matrix: YuvMatrix }`.
  * `pub const fn for_raw_yuv(height: u32) -> Self` (`Limited` + `Bt709` if `height >= 720` else `Bt601`).
  * `pub const fn for_mjpeg_jfif(height: u32) -> Self` (`Full` + `Bt709` if `height >= 720` else `Bt601`).

### 5.2 `seam.rs` — Host I/O seam contracts (AM-2, AM-5, AM-9, AM-29, AM-33)

Every type here is OS-blind and GPU-blind. No `std::io::Error` or platform handle appears anywhere.

```rust
/// Stable hardware capture request. Internals are OPEN (AM-23) and refined at M1.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaptureReq {
    /// Stable hardware identifier (`bus_info` on Linux, `uniqueID` on macOS,
    /// `SYMBOLIC_LINK` on Windows; `None` selects the default device). Never an integer index (AM-33).
    pub device_id: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Ordered preference list for deterministic fallback ranking (AM-33).
    pub preferred_formats: Vec<FrameFormat>,
}

/// Metadata returned with each captured frame (FROZEN, AM-29, AM-33).
/// Raw/YUV bytes live in the Render-owned 3-slot `MAP_WRITE | COPY_SRC` staging ring.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CapturedMeta {
    pub seq: FrameSeq,
    pub pts_ns: u64,
    pub layout: FrameLayout,
    pub color: YuvColorSpace,
}

/// Output payload over an acquired 4-slot readback mailbox slice (FROZEN, AM-29, AM-33).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutputFrame<'a> {
    pub seq: FrameSeq,
    pub pts_ns: u64,
    pub layout: FrameLayout,
    pub bytes: &'a [u8],
}

/// Exact three output sink kinds (FROZEN, §9.1, §9.4).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SinkKind {
    Preview,
    VirtualCamera,
    Bridge,
}

/// Machine-readable permission denial detail (FROZEN, AM-2, AM-9).
/// Reserved strictly for OS policy values; never used for shader lint.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DeniedBy {
    Policy,
    Tcc,
    Consent,
    Portal,
}

/// Exact seven UI-facing host states (FROZEN, §9.5, AM-2, AM-9).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SinkState {
    Ready,
    PermissionDenied {
        denied_by: DeniedBy,
        remediation: Cow<'static, str>,
    },
    NeedsSystemInstall {
        remediation: Cow<'static, str>,
    },
    DeviceBusy,
    DeviceLost,
    ProducerNotConnected,
    GpuDeviceLost,
}

/// Exact seven seam-facing errors (FROZEN, AM-9). Never wraps raw `std::io::Error`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostError {
    PermissionDenied {
        denied_by: DeniedBy,
        remediation: Cow<'static, str>,
    },
    NeedsSystemInstall {
        remediation: Cow<'static, str>,
    },
    DeviceBusy,
    DeviceLost,
    ProducerNotConnected,
    /// Build/config HAL backend mismatch (§9.1 rule 3). Maps to `SinkState::NeedsSystemInstall` in UI.
    BackendMismatch {
        remediation: Cow<'static, str>,
    },
    GpuDeviceLost,
}

/// Camera permission state queryable before `Capture::open` (OPEN item settled at M0, 06 §6).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PermissionState {
    /// OS does not expose permission status before first open (e.g. macOS before prompt or sandboxed portal).
    Unknown,
    /// Camera access is confirmed available to this process.
    Granted,
    /// Camera access is explicitly denied by OS policy, TCC, consent toggle, or portal.
    Denied(DeniedBy),
    /// Platform/backend requires no permission prompt (e.g. `MockCapture` or already-permitted non-sandboxed node).
    NotRequired,
}

pub trait Capture: Send {
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError>;
    /// Latest-frame-wins, never blocks. Writes captured frame bytes into Render-owned `dst`.
    fn poll(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError>;
    /// Queryable before `open` so the UI prompts deliberately (§9.1).
    fn permission(&self) -> PermissionState;
}

pub trait Output: Send {
    fn kind(&self) -> SinkKind;
    fn state(&self) -> SinkState;
    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError>;
    /// Runs on the Output Thread over an acquired mailbox slice: zero alloc, non-blocking, drops if behind.
    fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError>;
}
```

**Invariants:**
* `impl From<HostError> for SinkState` maps every variant 1-to-1 and maps `HostError::BackendMismatch { remediation }` → `SinkState::NeedsSystemInstall { remediation }` (AM-9).
* `HostError` implements `core::fmt::Display` and `std::error::Error`.
* Using `Cow<'static, str>` ensures zero heap allocations for static remediation keys/strings on the hot path.
* **Approved M0 ruling:** `PermissionState::Denied(DeniedBy)` carries the OS denial source before `open()` is called.

### 5.3 `inference.rs` — Demand-driven multi-capability AI contracts (AM-3, AM-6, AM-18, AM-28, AM-31)

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u32)]
pub enum CapabilityId {
    Matting = 0,
    Hands = 1,
    Face = 2,
    Pose = 3,
}

/// Exact seven ONNX Execution Provider names in preference-chain vocabulary (FROZEN, AM-18, AM-28).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum EpName {
    TensorRt,
    Cuda,
    CoreMl,
    DirectMl,
    OpenVino,
    Xnnpack,
    Cpu,
}

/// Exact six pipeline-side errors (FROZEN, AM-3, AM-6, AM-18). Never a `SinkState`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PipelineError {
    ModelLoadFailed(Cow<'static, str>),
    ModelRunFailed(EpName),
    ShaderRejected(Cow<'static, str>),
    PluginTrapped(Cow<'static, str>),
    ProviderUnavailable(Cow<'static, str>),
    AssetBudgetExceeded(Cow<'static, str>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DType {
    Rgb8,
    Rgba8,
    R8,
    F32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TensorSpec {
    pub width: u32,
    pub height: u32,
    pub channels: u32,
    pub dtype: DType,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u32)]
pub enum Handedness {
    #[default]
    Left = 0,
    Right = 1,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Landmark3D {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// 21 normalized 3D hand keypoints + confidence + handedness (`#[repr(C)]`, ABI-ready for Tier 2).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct HandLandmarks {
    pub points: [Landmark3D; 21],
    pub confidence: f32,
    pub handedness: Handedness,
}

/// Bitmask of host-classified gesture hints (AM-31).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
#[repr(transparent)]
pub struct GestureFlags(pub u32);
// Bit constants: NONE = 0, PALM_HOLD = 1 << 0, PALM_OPEN = 1 << 1, PINCH = 1 << 2, FIST = 1 << 3.
// Methods: is_empty(), contains(other), insert(&mut self, other), union(self, other).

#[derive(Clone, Debug, PartialEq)]
pub enum ModelOutput {
    Mask {
        data: Vec<u8>,
        layout: FrameLayout,
        pts_ns: u64,
    },
    Hands {
        hands: [Option<HandLandmarks>; 2],
        gestures: GestureFlags,
        pts_ns: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackingFrame {
    pub hands: [Option<HandLandmarks>; 2],
    pub gestures: GestureFlags,
    pub pts_ns: u64,
    pub provider: EpName,
}

pub trait VisionModel: Send {
    fn id(&self) -> &str;
    fn capability(&self) -> CapabilityId;
    fn input_spec(&self) -> TensorSpec;
    fn infer(
        &mut self,
        input: &[u8],
        layout: FrameLayout,
        pts_ns: u64,
    ) -> Result<ModelOutput, PipelineError>;
    fn reset_state(&mut self);
}
```

**Compile-time size assertions in `inference.rs`:**
* `assert!(core::mem::size_of::<Landmark3D>() == 12);`
* `assert!(core::mem::size_of::<HandLandmarks>() == 260);` (`21 * 12 + 4 + 4 = 260`, 4-byte aligned, zero implicit padding)
* `assert!(core::mem::size_of::<GestureFlags>() == 4);`
* `PipelineError` implements `Display` and `std::error::Error`.
* `EpName::PREFERENCE_CHAIN: [EpName; 7]` lists `[TensorRt, Cuda, CoreMl, DirectMl, OpenVino, Xnnpack, Cpu]` in exact AM-28 order.

### 5.4 `abi.rs` — Two-tier plugin ABI headers (AM-27, AM-32, AGENTS.md)

Reconciles the prose sketch in design doc §3 Stage 3 with the normative `#[repr(C)]` layout in `00-component-map.md` §2:

```rust
pub const HOST_API_VERSION: u32 = 1;
/// ASCII "GCUR" (GreenCam UpdateResult) in little-endian.
pub const UPDATE_RESULT_MAGIC: u32 = 0x5255_4347;
/// FROZEN per AM-27: 64 KiB per plugin per frame.
pub const MAX_UNIFORM_BYTES: usize = 65_536;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct FrameContext {
    pub dt_sec: f32,
    pub time_sec: f32,
    pub pts_ns: u64,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct UpdateResult {
    pub magic: u32,
    pub abi_version: u16,
    /// `0` skips the plugin's GPU pass completely (0 GPU bandwidth, AM-32); non-zero executes it.
    pub active: u16,
    /// Validated against `MAX_UNIFORM_BYTES` (65,536 B, AM-27).
    pub uniform_len: u32,
}

const _: () = assert!(core::mem::size_of::<FrameContext>() == 24);
const _: () = assert!(core::mem::align_of::<FrameContext>() == 8);
const _: () = assert!(core::mem::size_of::<UpdateResult>() == 12);
const _: () = assert!(core::mem::align_of::<UpdateResult>() == 4);
```

**Validation method on `UpdateResult`:**
* `pub fn validate(&self) -> Result<bool, PipelineError>`:
  * Rejects bad `magic != UPDATE_RESULT_MAGIC` → `Err(PipelineError::PluginTrapped("invalid UpdateResult magic".into()))`.
  * Rejects `u32::from(self.abi_version) != HOST_API_VERSION` → `Err(PipelineError::PluginTrapped("UpdateResult abi_version mismatch".into()))`.
  * Rejects `self.uniform_len as usize > MAX_UNIFORM_BYTES` → `Err(PipelineError::PluginTrapped("uniform_len exceeds MAX_UNIFORM_BYTES".into()))`.
  * Returns `Ok(self.active != 0)`.

### 5.5 `layer.rs` — Composable layer stack & immutable `PipelineConfig` (AM-3, AM-22, AM-28, AM-30, AM-33, AM-35)

```rust
/// v2.0 output resolution presets (FROZEN, AM-22; P1440/P2160 are post-1.0).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum OutputPreset {
    P360,
    P720,
    #[default]
    P1080,
}

/// Model input resolution presets (02/04/05 OPEN-UI-9; CPU-EP clamps to M256 per AM-6).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ModelInputPreset {
    #[default]
    M256,
    M512,
}

/// Aspect-ratio mapping when capture aspect differs from output preset (AM-33).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum AspectMode {
    #[default]
    Fit,
    Fill,
}

/// Mask scoping for filter/effect passes (FROZEN, AM-30).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum LayerScope {
    #[default]
    All,
    BackgroundOnly,
    ForegroundOnly,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum BlendMode {
    #[default]
    SrcOver,
    Additive,
    Replace,
}

/// Intermediate render scale for low-tier GPU blur/glow passes (AM-28).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum PassScale {
    Quarter, // 0.25
    Half,    // 0.50
    #[default]
    Full,    // 1.00
}

/// Mask-resolution feather & threshold parameters (FROZEN, AM-3, AM-28).
/// Semantics owned by `greencam-gpu`; NEVER triggers an ONNX model reload (AM-31).
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct MatteEdge {
    pub feather_px: u32, // clamped 0..=32, default 2
    pub threshold: f32,  // clamped 0.0..=1.0, default 0.5
}
const _: () = assert!(core::mem::size_of::<MatteEdge>() == 8);
const _: () = assert!(core::mem::align_of::<MatteEdge>() == 4);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MatteEdgeBand {
    None,   // 0
    Small,  // 1..=4
    Medium, // 5..=12
    Wide,   // 13..=32
}

/// Parameter values matching `03-control-plane.md` §4 parameter kinds.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamValue {
    Slider(f32),
    Toggle(bool),
    Choice(i32),
    Color([f32; 4]),
    Vec2([f32; 2]),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum LayerKind {
    Background,
    Filter,
    PersonCutout,
    Overlay,
    Interactive,
}

/// One placed layer in the composable free-order stack (FROZEN shape, AM-30, AM-35).
#[derive(Clone, Debug, PartialEq)]
pub struct LayerInstance {
    pub instance_id: u64,
    pub plugin_id: String,
    pub kind: LayerKind,
    pub enabled: bool,
    pub scope: LayerScope,
    pub opacity: f32,
    pub blend: BlendMode,
    pub scale: PassScale,
    pub requires: Vec<CapabilityId>,
    pub params: Vec<(String, ParamValue)>,
}

/// Immutable pipeline configuration snapshot published via `Arc<PipelineConfig>` (AM-6, AM-35).
/// Exact field set beyond `layers` remains OPEN for M5 refinement (OPEN-UI-2).
#[derive(Clone, Debug, PartialEq)]
pub struct PipelineConfig {
    pub layers: Vec<LayerInstance>,
    pub output_preset: OutputPreset,
    pub model_input: ModelInputPreset,
    pub aspect_mode: AspectMode,
    pub matte_edge: MatteEdge,
    pub mirror_preview: bool,
    pub mirror_output: bool,
    pub model_id: String,
}
```

**Helper methods:**
* `OutputPreset::dimensions(self) -> (u32, u32)` (`(640, 360)`, `(1280, 720)`, `(1920, 1080)`).
* `ModelInputPreset::side_px(self) -> u32` (`256`, `512`) and `rgb8_byte_len(self) -> usize` (`196_608`, `786_432`).
* `PassScale::factor(self) -> f32` (`0.25`, `0.5`, `1.0`).
* `MatteEdge::clamped(feather_px: u32, threshold: f32) -> Self` (handles `NaN` safely by clamping to default `0.5`) and `band(&self) -> MatteEdgeBand` (`04` §8 bands `{0, 1-4, 5-12, 13-32}`).
* `PipelineConfig::is_passthrough(&self) -> bool` (`!self.layers.iter().any(|l| l.enabled)` — AM-28 zero-pass check).
* `PipelineConfig::requires_capability(&self, cap: CapabilityId) -> bool` (true iff ≥1 **enabled** layer declares `cap` in `requires` — AM-31 demand-driven check, zero allocation).

### 5.6 `budget.rs` — Canonical §5 constants (AM-11 authority rule)

**Authority rule (AM-11):** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §2 and
[`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) §5
own every budget and gate value. `greencam_core::budget` mirrors those exact values as compile-time
constants so downstream crates and tests never hardcode magic numbers; a constant here changes **only**
after design doc §5 and `06-roadmap.md` change first.

Constants to define (all `pub const`, integer `u64` / `u32` / `usize` — no floats):

| Group | Constant names | Source |
| :--- | :--- | :--- |
| GPU-EP stage targets (ns) | `CAPTURE_INGEST_RAW_TARGET_NS`, `CAPTURE_INGEST_MJPG_PROPOSED_NS`, `INFERENCE_GPU_MEDIAN_MIN_NS`, `INFERENCE_GPU_MEDIAN_MAX_NS`, `INFERENCE_DECOUPLE_THRESHOLD_NS`, `CONTROL_TIER1_TARGET_NS`, `CONTROL_TIER2_TARGET_NS`, `COMPOSITE_MIN_NS`, `COMPOSITE_MAX_NS`, `OUTPUT_TARGET_NS` | Design doc §5, `06` §2 |
| System gates per capture class (ns) | `SYSTEM_GATE_RAW_YUV_P95_NS`, `SYSTEM_GATE_MJPG_30HZ_P95_NS`, `FRAME_PERIOD_60HZ_NS`, `FRAME_PERIOD_30HZ_NS` | AM-25, `06` §1–§2 |
| Glass-to-glass latency (periods) | `GLASS_TO_GLASS_MEDIAN_MAX_PERIODS`, `GLASS_TO_GLASS_P95_MAX_PERIODS` | AM-15, `06` §2 |
| CPU-EP fallback ceilings (ns; never compared to 16.67 ms) | `CPU_EP_CAPTURE_INGEST_MAX_NS`, `CPU_EP_INFERENCE_MAX_NS`, `CPU_EP_CONTROL_MAX_NS`, `CPU_EP_GPU_COMPOSITE_MAX_NS`, `CPU_EP_OUTPUT_MAX_NS`, `CPU_EP_MASK_CADENCE_MAX_NS` | AM-28, `06` §2–§3 M-C1 |
| Ring depths & alignment | `INGEST_RING_SLOTS` (3), `MODEL_INPUT_RING_SLOTS` (2), `SINK_MAILBOX_SLOTS` (4), `WGPU_COPY_BYTES_PER_ROW_ALIGNMENT` (256) | AM-13, AM-29, AM-33 |
| Bus & ABI byte sizes | `MODEL_INPUT_RGB8_256_BYTES` (`196_608`), `MODEL_INPUT_RGB8_512_BYTES` (`786_432`), `MASK_R8_256_BYTES` (`65_536`), `MASK_RGBA8_256_BYTES` (`262_144`), `MAX_UNIFORM_BYTES` (`65_536`) | AM-13, AM-27, AM-29 |
| YUV range bounds | `YUV_LIMITED_Y_MIN` (`16`), `YUV_LIMITED_Y_MAX` (`235`), `YUV_LIMITED_UV_MIN` (`16`), `YUV_LIMITED_UV_MAX` (`240`), `YUV_FULL_MIN` (`0`), `YUV_FULL_MAX` (`255`) | AM-17, AM-33 |

Compile-time sanity assertions verify arithmetic invariants (e.g., `MODEL_INPUT_RGB8_256_BYTES == 256 * 256 * 3`, `MASK_R8_256_BYTES == 256 * 256`, `INGEST_RING_SLOTS == 3`, `MODEL_INPUT_RING_SLOTS == 2`, `SINK_MAILBOX_SLOTS == 4`, `SYSTEM_GATE_RAW_YUV_P95_NS < FRAME_PERIOD_60HZ_NS`, `SYSTEM_GATE_MJPG_30HZ_P95_NS < FRAME_PERIOD_30HZ_NS`).

### 5.7 `mailbox.rs` — Lock-free, `#![forbid(unsafe_code)]` slot rings & triple buffer

All concurrency primitives use `std::sync::atomic` with zero `unsafe` code and zero external
dependencies. Because `greencam-core` is GPU-blind, slot state machines manage **slot indices**
(`usize`), which `greencam-gpu` (at M2+) pairs with its pre-allocated `wgpu::Buffer` arrays and
`mock_loop_300_frames` pairs with pre-allocated byte vectors.

1. **`SinkMailbox` (4-slot readback mailbox state machine — AM-26, AM-29):**
   * Packed into a single `AtomicU32` (4 slots × 3-bit state + 3-bit `published_slot` + generation counter) so every transition is a single atomic CAS.
   * Per-slot states: `Free`, `InFlight`, `Published`, `Acquired`, `Released`.
   * Operations:
     * `claim_free(&self) -> Option<usize>` (Render Thread: `Free → InFlight`; returns `None` if all slots are busy).
     * `publish(&self, slot: usize) -> Option<usize>` (Render Thread: `InFlight → Published`, making `slot` the sole published slot; if an older slot was `Published` and unacquired, transitions that older slot to `Free` and returns `Some(displaced_slot)` so Render immediately calls `unmap()` on the Render Thread).
     * `try_acquire(&self) -> Option<usize>` (Output Thread: atomically transitions current `Published` slot → `Acquired`; never blocks; returns `None` if no frame is published).
     * `release(&self, slot: usize)` (Output Thread: transitions `Acquired → Released`; never touches `wgpu::Buffer::unmap`).
     * `drain_released(&self) -> Option<usize>` (Render Thread: pops one `Released` slot → `Free` so Render calls `unmap()` on the Render Thread).
   * **Safety & liveness guarantee:** if the Output Thread acquires 1 slot and stalls indefinitely, the remaining 3 slots continue cycling through `Free → InFlight → Published → displaced Free` with zero deadlock, zero tearing, and zero `unmap()` on an `Acquired` slot.
2. **`IngestRing` (3-slot capture→render latest-frame-wins state machine — AM-29):**
   * Packed into a single `AtomicU32` (3 slots × 2-bit state: `Unmapped`, `Writable`, `Filled`, `Consuming` + 2-bit `latest_filled` + generation).
   * Render transitions `Unmapped → Writable` after `map_async(Write)` completes; Capture acquires a `Writable` slot, fills it via `Capture::poll(&mut [u8])`, and publishes `Writable → Filled` (recycling any older unconsumed `Filled` slot back to `Writable`, latest-frame-wins); Render claims the latest `Filled → Consuming`, unmaps & submits, then marks `Consuming → Unmapped`.
   * Latest-frame-wins proven: pushing `N` frames without Render polling drops `N - 1` stale frames without blocking and hands Render only the newest slot.
3. **`ModelInputRing` (2-slot render→inference skip-on-full state machine — AM-13, AM-29):**
   * Packed into a single `AtomicU32` (2 slots × 2-bit state: `Free`, `InFlight`, `Ready`, `Reading` + `Released` flag).
   * Render calls `try_claim_free() -> Option<usize>`: returns `None` when both slots are occupied so Render **skips** downscale + readback (zero blocking).
   * Render publishes `InFlight → Ready`; Inference acquires `Ready → Reading` and releases back to Render for `unmap()`.
4. **`TripleMailbox<T>` / `(TripleProducer<T>, TripleConsumer<T>)`:**
   * Classic 3-slot wait-free triple-buffer protocol (`AtomicU8` encoding `(middle_idx, dirty_bit)`) backing `[Mutex<T>; 3]` inside `Arc`.
   * Because producer (`write_idx`), consumer (`read_idx`), and shared (`middle_idx`) are strictly disjoint at all times, `try_lock()` on the caller's owned slot can never contend or block, requires zero `unsafe`, and allocates zero bytes after initial construction.
   * Supports in-place mutation (`producer.write_with(|slot: &mut T| ...)`, `producer.publish()`) so `ModelOutput::Mask` byte vectors, `TrackingFrame`, and `Arc<PipelineConfig>` snapshots transfer with zero per-frame allocation.

### 5.8 `metrics.rs` — Per-stage SPSC timing ring & zero-allocation histogram (`06-roadmap.md` §4)

* **`StageId`** (`#[repr(u8)]`, `Clone, Copy, Debug, Eq, PartialEq, Hash`):
  `Capture = 0`, `Unpack = 1`, `Preprocess = 2`, `Inference = 3`, `Control = 4`, `Composite = 5`, `Pack = 6`, `Output = 7` (`StageId::COUNT = 8`).
* **`StageTimingRing`:**
  * Fixed-capacity power-of-two ring (default `512` samples per stage, holding ≥ 300-frame window per `05` §4) backed by `[AtomicU32; CAP]` + `head: AtomicUsize` + `tail: AtomicUsize`.
  * `push(&self, duration_ns: u32)` — lock-free single-producer write, overwrites oldest or drops if consumer lags (never blocks, zero allocation).
  * `drain_into(&self, hist: &mut StageHistogram)` — single-consumer fold into pre-allocated histogram buckets.
* **`StageHistogram`:**
  * Pre-allocated fixed bucket array `[u32; 1024]` (4 KiB, zero heap allocation):
    * Buckets `0..500`: `0..25_000 µs` (25 ms) at **50 µs** resolution (covers GPU-EP rows & system gates).
    * Buckets `500..1000`: `25_000..125_000 µs` (25–125 ms) at **200 µs** resolution (covers CPU-EP 35–50 ms & glass-to-glass 100 ms).
    * Buckets `1000..1024`: coarse overflow up to `u32::MAX` ns.
  * `record_ns(&mut self, duration_ns: u32)`, `reset(&mut self)`, `count(&self) -> u64`.
  * `percentile_ns(&self, pct: u8) -> Option<u32>` and `summary(&self) -> Option<StageSummary { count: u64, median_ns: u32, p95_ns: u32 }>` computed by single linear bucket scan with zero allocation (`06-roadmap.md` §4).

### 5.9 `mock.rs` — Headless `MockCapture` & `MockOutput` (`01` §10, `06` §3)

* **`MockCapture`:**
  * Implements `Capture` over synthetic `FrameFormat::Rgba8Unorm` frames (`01` §4: `Rgba8` identity mock row).
  * Supports two deterministic modes:
    1. **Fixed-image generator mode** (for `mock_loop_300_frames` and deterministic downstream tests): copies a pre-built fixed synthetic `Rgba8Unorm` image (e.g. a deterministic color-bar/checkerboard frame allocated once at `open()`) directly into `dst: &mut [u8]` with monotonic `FrameSeq` and synthetic `pts_ns` (`seq * frame_period_ns`), **zero allocations in `poll()`**.
    2. **Queued/pushed latest-frame-wins mode** (for unit tests): feeding `N` frames before `poll()` drops `N - 1` stale frames and returns only the latest frame (`01` §10).
  * Configurable `PermissionState` and injectable `HostError` fault trigger so downstream UI/IO tests can exercise every one of the 7 `HostError`/`SinkState` paths headlessly.
* **`MockOutput`:**
  * Implements `Output` (`kind: SinkKind`, configurable `SinkState`).
  * `submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError>` records received `FrameSeq`, `pts_ns`, byte count, and optional simulated stall/drop without allocating.

---

## 6. Code Style & Conventions

* Rust 2021 edition, workspace MSRV `1.92`, formatted with `cargo fmt`, zero `clippy -D warnings` findings.
* `#![forbid(unsafe_code)]` via `[lints] workspace = true` in `crates/greencam-core/Cargo.toml`.
* Every public type and trait carries a concise doc comment naming its governing ruling (e.g., `AM-29`, `AM-31`) where applicable.
* Prefer flat `pub use` re-exports from `crates/greencam-core/src/lib.rs` so downstream crates import `greencam_core::{FrameLayout, CapturedMeta, OutputFrame, Capture, Output, VisionModel, LayerInstance, FrameContext, UpdateResult, ...}` cleanly while keeping submodules organized.
* Representative style (zero-allocation, explicit invariants, compile-time ABI assertions):

```rust
/// Validates magic, ABI version, and the frozen 65,536 B uniform ceiling (AM-27, AM-32).
/// Returns `Ok(true)` when the GPU pass should run, or `Ok(false)` when `active == 0` (skip pass).
impl UpdateResult {
    pub fn validate(&self) -> Result<bool, PipelineError> {
        if self.magic != UPDATE_RESULT_MAGIC {
            return Err(PipelineError::PluginTrapped(Cow::Borrowed(
                "invalid UpdateResult magic",
            )));
        }
        if u32::from(self.abi_version) != HOST_API_VERSION {
            return Err(PipelineError::PluginTrapped(Cow::Borrowed(
                "UpdateResult abi_version mismatch",
            )));
        }
        if (self.uniform_len as usize) > MAX_UNIFORM_BYTES {
            return Err(PipelineError::PluginTrapped(Cow::Borrowed(
                "UpdateResult uniform_len exceeds MAX_UNIFORM_BYTES",
            )));
        }
        Ok(self.active != 0)
    }
}
```

---

## 7. Testing Strategy

| Test level | Location | What it proves |
| :--- | :--- | :--- |
| Unit tests (colocated `#[cfg(test)]`) | `crates/greencam-core/src/*.rs` | Frame geometry & NV12 odd-height padding, 256 B row alignment, YUV color-space defaults, `HostError → SinkState` mapping (`BackendMismatch → NeedsSystemInstall`), `UpdateResult::validate` edge cases, `MatteEdge` clamping/bands, `PipelineConfig::is_passthrough` & `requires_capability`, `SinkMailbox` 4-slot stalled-consumer liveness & multi-thread stress test, `IngestRing` latest-frame-wins, `ModelInputRing` skip-on-full, `TripleMailbox` multi-thread reuse, `StageHistogram` exact median & p95 buckets, `MockCapture` latest-frame-wins & fault injection |
| M0 exit integration test | `crates/greencam-core/tests/mock_loop_300_frames.rs` | Runs 300 steady-state frames through `MockCapture → IngestRing → mock composite + PipelineConfig → SinkMailbox → MockOutput` with `StageTimingRing` recording; asserts **zero allocation growth** across the 300-frame loop via `countme` instrumentation and asserts stalled-sink non-deadlock (`SinkMailbox` holds 1 slot while 300 frames cycle cleanly). Explicitly labels any synthetic timing printout as **non-gate** (`06-roadmap.md` §3–§4) |
| Seam & ABI gate test | `crates/greencam-core/tests/cfg_and_abi_gates.rs` | Scans all `.rs` files under `crates/` outside `crates/greencam-io/` and fails if `cfg(target_os` appears (prepares spike 9.7-4); verifies ABI struct sizes/alignments and §5 budget constant relationships |

**Zero-allocation measurement note (`countme` + `unsafe_code = "forbid"`):** `countme = "3.0.1"`
(approved in AM-7, `00` §3) tracks live and total allocations of instrumented types via safe
`countme::Count<Self>` fields with zero `unsafe`. Because `[workspace.lints.rust] unsafe_code = "forbid"`
prevents implementing `unsafe trait GlobalAlloc` inside `crates/greencam-core/`, `mock_loop_300_frames`
instruments its frame-buffer and packet wrapper types with `countme::Count<T>` (asserting `total_created`
growth == `0` between frame 1 and frame 300) AND verifies `Vec::capacity()` invariance on every
pre-allocated staging/mailbox buffer (Approved Option A, §11; no extra dev-dependency needed at M0).

---

## 8. Boundaries

* **Always do:**
  * Keep `greencam-core` at zero runtime dependencies, zero `unsafe`, and zero `#[cfg(target_os)]`.
  * Follow TDD (`test-driven-development`: write failing test first, make it pass, refactor) and `ponytail` (smallest clean implementation that satisfies every frozen contract without speculative abstractions).
  * Run `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --workspace`, `python3 scripts/check-docs.py`, and `rayloc scan --staged` before finishing.
* **Ask first:**
  * Adding **any** new Cargo dependency beyond dev-only `countme = "3.0.1"` (requires PR note per `AGENTS.md`: license, MSRV, build-time cost, and why workspace cannot do it).
  * Changing any FROZEN variant name, trait signature, ABI byte layout, or §5 constant value.
  * Creating any directory under `crates/` other than `crates/greencam-core/`.
* **Never do:**
  * Link `wgpu`, `ort`, `wasmi`, `egui`, `winit`, or any OS framework into `greencam-core`.
  * Relax `unsafe_code = "forbid"` in `greencam-core` or add `#[allow(unsafe_code)]`.
  * Wrap `std::io::Error` in `HostError` or `PipelineError`, or allow panics across seam boundaries.
  * Report synthetic M0 headless timings as a performance baseline or gate (`06-roadmap.md` §4: baseline starts at M1).
  * Edit `boneyard/` or commit model weights, secrets, or generated artifacts.

---

## 9. Success Criteria (M0 Exit Gate)

M0 is complete when every condition below is verified with command output:

1. Root [`../../../Cargo.toml`](../../../Cargo.toml) sets `rust-version = "1.92"` and `members = ["crates/greencam-core"]`.
2. `crates/greencam-core/Cargo.toml` has **zero** `[dependencies]` and only `countme = "3.0.1"` under `[dev-dependencies]`.
3. All contracts listed in §5.1–§5.9 compile cleanly, including compile-time `size_of`/`align_of` assertions for `FrameContext` (24 B), `UpdateResult` (12 B), `MatteEdge` (8 B), `Landmark3D` (12 B), `HandLandmarks` (260 B), and `GestureFlags` (4 B).
4. All §5 budget, ring-depth, bus-size, and YUV-range constants from `06-roadmap.md` §2 and design doc §5 compile and pass sanity assertions in `greencam_core::budget`.
5. `cargo test --workspace` passes, including `mock_loop_300_frames` (zero steady-state allocation growth over 300 frames + stalled-sink non-deadlock) and `cfg_and_abi_gates` (zero `#[cfg(target_os)]` outside `greencam-io`).
6. Dependency-ladder re-check confirms `ort = "=2.0.0-rc.15"`, `egui = "0.35"`, `wasmi`, and `countme = "3.0.1"` against Rust 1.92 (recorded in PR notes, not added to workspace deps).
7. `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `python3 scripts/check-docs.py`, and `rayloc scan --staged` all exit `0`.

---

## 10. Traceability to Upstream Rulings

| M0 Module | Upstream Refs |
| :--- | :--- |
| `frame.rs` | `00` §2, `01` §4, design doc §3 Stage 1, §8.2.1, AM-17, AM-33 |
| `seam.rs` | `00` §2, `01` §2 & §6, design doc §9.1 & §9.5, AM-2, AM-5, AM-9, AM-29, AM-33 |
| `inference.rs` | `00` §2, `02` §2 & §5, design doc §3 Stage 2, AM-3, AM-6, AM-18, AM-28, AM-31 |
| `abi.rs` | `00` §2, `03` §4, design doc §3 Stage 3, AM-20, AM-27, AM-32 |
| `layer.rs` | `00` §2, `03` §4, `04` §3–§4 & §8, `05` §3 & §7, AM-3, AM-22, AM-28, AM-30, AM-33, AM-35 |
| `budget.rs` | `06` §1–§3, design doc §5, AM-11, AM-13, AM-14, AM-15, AM-25, AM-27, AM-28, AM-29, AM-33 |
| `mailbox.rs` | `01` §2 & §5, `02` §4, `04` §7, design doc §2 & §3 Stage 5, AM-13, AM-26, AM-29 |
| `metrics.rs` | `05` §4, `06` §4, AGENTS.md |
| `mock.rs` | `00` §3, `01` §4 & §7 & §10, `06` §3, design doc §9.6 |

---

## 11. Approved M0 Decisions

All M0 open questions are resolved; downstream agents may start implementing without blocking on design clarifications:

1. **`PermissionState` variants (`06-roadmap.md` §6):** **Approved** — `Unknown | Granted | Denied(DeniedBy) | NotRequired`.
2. **`MockCapture` / `MockOutput` placement at M0:** **Approved** — pure-Rust `greencam_core::mock` using a pre-allocated fixed synthetic image for `MockCapture` (re-exported by `greencam-io::mock` at M1, so `crates/greencam-io/` is not created before M1).
3. **Zero-allocation test enforcement under `unsafe_code = "forbid"`:** **Approved (Option A)** — `countme = "3.0.1"` type-level allocation counting plus pre-allocated buffer `Vec::capacity()` invariance (zero extra dependencies, zero `unsafe`; uninstrumented temporary allocations can be tightened later if profiling flags a performance issue).
