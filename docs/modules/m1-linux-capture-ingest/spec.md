---
type: spec
summary: Implementation specification for M1 (Linux capture + GPU ingest) covering greencam-io capture and greencam-gpu ingest unpack
status: approved
date: 2026-12-17
---

# Spec: M1 — Linux Capture & GPU Ingest (`greencam-io` + `greencam-gpu` ingest)

**Milestone:** M1 in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3.
**Owner crates:** `greencam-io` (`crates/greencam-io/`, Linux capture half + `mock` re-export) and `greencam-gpu` (`crates/greencam-gpu/`, ingest-only slice).
**Upstream authority:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§3 Stage 1, §5, §8.2.1, §8.2.9, §9.1–§9.2, §9.5–§9.6, §10 AM-1…AM-35), [`../../design/00-component-map.md`](../../design/00-component-map.md) (§2–§3), [`../../design/01-io-portability.md`](../../design/01-io-portability.md) (§1–§4, §6–§8, §10), [`../../design/04-render-plane.md`](../../design/04-render-plane.md) (§1–§2, §7, §9–§11), [`../../../AGENTS.md`](../../../AGENTS.md).

This specification is **implementation-ready** for downstream coding agents. It introduces no new
architectural rulings and changes no frozen contract or budget number (AM-11). Approved M1 scoping
decisions are recorded in §11.

---

## 1. Objective & Scope

### Objective

Replace synthetic M0-only frames with real Linux camera capture (`V4L2 mmap`) feeding the
Render-owned 3-slot `MAP_WRITE | COPY_SRC` staging ring and WGSL compute unpack pipeline (`camera_base:
Rgba8Unorm`), confirming §8.2.1 (`~0.1 ms` WGSL unpack estimate) and establishing the project's
first `cargo bench` performance baseline (`06-roadmap.md` §3–§4).

### In scope (M1 deliverables)

1. **Workspace expansion:** add `"crates/greencam-io"` and `"crates/greencam-gpu"` to root [`../../../Cargo.toml`](../../../Cargo.toml) `[workspace] members` (AGENTS.md: crates join workspace only when their code lands).
2. **`greencam-io` seam & mock re-export:** define `RawCaptureFormat`, `MjpgSubsampling`, `IngestEncoding`, `LinuxCaptureDevice`, and `CaptureDiagnostics`; re-export `greencam_core::mock` under `greencam_io::mock` (completing the M0 placement decision in [`../m0-greencam-core/spec.md`](../m0-greencam-core/spec.md) §11).
3. **Linux V4L2 device enumeration & stable IDs (`AM-33`):** scan `/dev/video*` via `VIDIOC_QUERYCAP`, inspect `device_caps` when `V4L2_CAP_DEVICE_CAPS` is set (excluding UVC `V4L2_CAP_META_CAPTURE` sibling nodes), filter to `V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING`, expose `bus_info` + `card` + `driver` + node path, and select devices strictly by `v4l2_capability.bus_info` (never integer `/dev/videoN` index).
4. **Deterministic `(resolution, fps, format)` negotiation (`AM-14`, `AM-33`):** enumerate formats/sizes/intervals (discrete, stepwise, and continuous with `numerator == 0` guard), apply deterministic fallback ranking (avoiding low-FPS raw USB2 modes when high-FPS MJPG satisfies `req.fps`), negotiate `VIDIOC_S_FMT` / `VIDIOC_S_PARM`, and read back driver-negotiated `fmt.fmt.pix.bytesperline` for raw YUV (handling `bytesperline == 0` + `sizeimage > 0` for compressed `Mjpg`).
5. **V4L2 `mmap` streaming, latest-frame-wins, & cancellable shutdown (`AM-29`, `AM-33`):** 4-buffer `V4L2_MEMORY_MMAP` ring, non-blocking `Capture::poll(&mut [u8])` draining stale frames to deliver only the newest buffer with monotonic `pts_ns` and `FrameSeq`, `poll()` + `eventfd` `CancelHandle` so blocking waits wake immediately on camera switch/shutdown, and `errno` → `HostError` mapping (`01` §6 verbatim remediation strings).
6. **MJPG → planar YUV decode (`AM-14`, `AM-29`, `AM-33`):** decode `Mjpg` frames directly into the Render-owned staging slice via `libjpeg-turbo` `tjDecompressToYUV2` (`turbojpeg` crate with `pkg-config`, zero `nasm`/mozjpeg on the hot path), emitting `YuvColorSpace::for_mjpeg_jfif(height)` (`Full` `0..=255`, BT.709 ≥ 720p / BT.601 < 720p) and reporting chosen decode mode in `CaptureDiagnostics`.
7. **Render-owned 3-slot `MAP_WRITE | COPY_SRC` staging ring (`greencam-gpu::ingest`, `AM-29`):** headless-capable `GpuContext` (Single GPU Submitter owning `wgpu::Instance`/`Adapter`/`Device`/`Queue`) + `IngestStagingRing` pairing `greencam_core::IngestRing` with 3 `MAP_WRITE | COPY_SRC` staging buffers, `BufferViewMut` ownership handoff, and 1 GPU `STORAGE | COPY_DST` ingest buffer.
8. **WGSL compute unpack shaders (`greencam-gpu::ingest`, confirms §8.2.1, `AM-17`, `AM-33`):** `unpack_yuyv`, `unpack_nv12`, `unpack_planar_yuv` (`4:2:0` / `4:2:2` / `4:4:4`), and `swizzle_rgba` unpacking into `camera_base: Rgba8Unorm` with uniform `YuvRange` (`Limited` `16–235`/`16–240`, `Full` `0–255`), `YuvMatrix` (`Bt709`/`Bt601`), and `src_stride_bytes` (`bytesperline`).
9. **Exit tests & criterion baseline (`06-roadmap.md` §3–§4):** headless unit + cross-crate integration tests, `#[ignore]` hardware test `capture_v4l2_1080p60` (with exact setup command comment), and criterion benches `capture_ingest_1080p` and `unpack_1080p` recording the first `cargo bench` baseline (median & p95).

### Explicitly out of scope for M1 (do NOT implement)

* No output sinks (`v4l2loopback`, `pipewire`, `SinkMailbox` readback ring, `pack_yuyv`/`pack_nv12`) — deferred to **M3**.
* No macOS or Windows capture/output backends — deferred to **M8–M10**.
* No `LayerCompositor`, `Vec<Layer>`, `MatteEdge`, `TextureManager`, `naga` shader loop lint, or TDR device-lost quarantine — deferred to **M2**.
* No `greencam-plugin`, `greencam-ui`, or `greencam-ai` crates — deferred to **M4–M7**.
* No `hal-interop` (`io → gpu` edge) or `dmabuf` — deferred to **M9–M11**.

---

## 2. Tech Stack, Dependencies & PR Hygiene

| Crate | Dependency | Version / Feature | License | MSRV | Purpose & Justification |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `greencam-io` | `greencam-core` | workspace path | Apache-2.0 | 1.92 | Frozen seam traits & vocabulary (`Capture`, `CapturedMeta`, `HostError`, `FrameLayout`, `YuvColorSpace`) |
| `greencam-io` *(Linux)* | `nix` | `0.30.x` (`ioctl`, `poll`, `event`, `mman`, `fs`) | MIT | 1.69+ | Safe/idiomatic Linux `ioctl`, `poll()`, `eventfd`, `mmap` wrappers; avoids raw syscalls where `nix` wraps them (`01` §7) |
| `greencam-io` *(Linux)* | `libc` | `0.2.x` | MIT OR Apache-2.0 | 1.63+ | Linux `errno`, `timespec`, and `v4l2` C types (`01` §7) |
| `greencam-io` *(Linux)* | `turbojpeg` | `1.x`, `default-features = false, features = ["pkg-config", "cmake"]` | Unlicense / public domain | Modern stable | Wraps `libturbojpeg` 3.x (`tjDecompressToYUV2`) via bundled `cmake` fallback on Ubuntu 24.04 (where `apt` ships 2.1.5) or `TURBOJPEG_SOURCE=pkg-config` when system `libturbojpeg >= 3.0` is installed; `require-simd` disabled so missing `nasm` warns instead of failing (§8.2.9) |
| `greencam-gpu` | `greencam-core` | workspace path | Apache-2.0 | 1.92 | `IngestRing`, `FrameLayout`, `YuvColorSpace`, `budget::*`, `metrics::*` |
| `greencam-gpu` | `wgpu` | `31.x` | MIT OR Apache-2.0 | 1.87 | Single GPU Submitter device/queue, `MAP_WRITE \| COPY_SRC` buffers (`WriteOnly` copy), WGSL compute unpack (`00` §3, `04` §1) |
| dev/bench *(`greencam-io` only)* | `greencam-gpu` | workspace path (`[dev-dependencies]`) | Apache-2.0 | 1.92 | Cross-crate M1 `capture_v4l2_1080p60` test and `capture_ingest_1080p` bench; acyclic `io -> gpu` dev-only edge, never in runtime `[dependencies]` |
| dev/bench *(both)* | `criterion` | `0.7.x` (or `0.5.x` if workspace lock prefers) | MIT OR Apache-2.0 | 1.80 | `capture_ingest_1080p` and `unpack_1080p` benchmarks recording M1 baseline (`06` §4) |
| dev/bench *(both)* | `countme` | `"3.0.1"`, `features = ["enable"]` | MIT OR Apache-2.0 | ≤ 1.92 | Steady-state zero-allocation verification in render/ingest loop (`04` §9) |

**New-dependency PR note requirement (`AGENTS.md`):** The M1 PR description must record each
newly added crate's **license**, **MSRV**, **build-time cost** (note: `turbojpeg` with
`pkg-config` avoids `cmake`/`nasm` C builds; `nix` + `libc` replace `nokhwa`/`v4l2-sys-mit`
`bindgen`/`libclang` overhead on Linux), and **why the workspace cannot implement it itself**
(`wgpu` GPU abstraction, `libturbojpeg` SIMD Huffman/IDCT decode, `nix`/`libc` kernel ABI).

**Target gating & `unsafe` hygiene (`00` §3, `01` §7, `AGENTS.md`):**

* `greencam-io/Cargo.toml` places `nix`, `libc`, and `turbojpeg` under
  `[target.'cfg(target_os = "linux")'.dependencies]` as `optional = true` (or enabled via
  `backend-linux`), so non-Linux targets never link Linux libraries.
* `greencam-io/Cargo.toml` uses `[lints.rust] unsafe_code = "deny"` (instead of inheriting
  `"forbid"` from workspace) so `#[allow(unsafe_code)]` can be scoped **strictly** to
  `src/linux/v4l2_sys.rs` (V4L2 ioctl wrappers & `mmap`/`munmap`), with every `unsafe` block
  carrying an explicit `// SAFETY:` justification. All other modules in `greencam-io` and **all**
  of `greencam-gpu` remain `unsafe`-free (`#[forbid(unsafe_code)]` in `greencam-gpu`).
* `#[cfg(target_os)]` is permitted **only** inside `crates/greencam-io/`; `cfg_scan_only_greencam_io`
  from `greencam-core` continues to enforce this across `crates/greencam-gpu/` and all other crates.

---

## 3. Commands

All commands run from the workspace root:

```sh
# Format check
cargo fmt --all -- --check

# Clippy lint gate (zero warnings)
cargo clippy --locked --all-targets --all-features -- -D warnings

# Unit + cross-crate integration tests (headless, all OS)
cargo test --workspace

# Focused test execution examples
cargo test -p greencam-io
cargo test -p greencam-gpu

# Real V4L2 camera hardware test (requires /dev/videoN webcam)
cargo test -p greencam-io --all-features --test capture_v4l2_1080p60 -- --ignored --nocapture

# Criterion baseline benchmarks (M1 records initial baseline)
cargo bench -p greencam-gpu --bench unpack_1080p
cargo bench -p greencam-io --all-features --bench capture_ingest_1080p

# Doc gate & secret scan
python3 scripts/check-docs.py
rayloc scan --staged
```

**System prerequisites on Linux build/test hosts:**
* `turbojpeg` (`default-features = false, features = ["pkg-config", "cmake"]`) builds `libjpeg-turbo` 3.x via `cmake` when `TURBOJPEG_SOURCE` is unset (no `require-simd` failure if `nasm` is absent locally; CI installs `cmake` + `nasm`), or links system `libturbojpeg >= 3.0` instantly via `TURBOJPEG_SOURCE=pkg-config`.
* Linux kernel V4L2 headers (`/usr/include/linux/videodev2.h`, standard; no `libclang` needed).
* Real USB/UVC webcam on `/dev/videoN` (user in `video` group) for `#[ignore]` `capture_v4l2_1080p60`.

---

## 4. Project Structure

```text
Cargo.toml                                          # Add crates/greencam-io and crates/greencam-gpu to members
crates/greencam-io/
├── Cargo.toml                                      # runtime deps: greencam-core + target-gated nix, libc, turbojpeg; dev-deps: greencam-gpu, criterion, countme; unsafe_code = "deny"
├── src/
│   ├── lib.rs                                      # RawCaptureFormat, MjpgSubsampling, IngestEncoding, CaptureDiagnostics, flat re-exports, mock re-export
│   ├── mock.rs                                     # `pub use greencam_core::mock::*;`
│   └── linux/
│       ├── mod.rs                                  # #[cfg(target_os = "linux")] gate, LinuxCaptureDevice, enumeration, bus_info matching
│       ├── v4l2_sys.rs                             # Minimal #[repr(C)] V4L2 ioctl structs/constants + mmap slice wrapper (only #[allow(unsafe_code)] site)
│       ├── negotiate.rs                            # Pure deterministic (res, fps, fmt) ranking, bytesperline validation, YuvColorSpace mapping
│       ├── cancel.rs                               # eventfd CancelHandle + wait_readable(fd, timeout_ms) cancellable poll helper
│       ├── mjpg.rs                                 # Pre-allocated turbojpeg::Decompressor wrapper -> tjDecompressToYUV2 into &mut [u8]
│       └── capture.rs                              # V4l2Capture implementing Capture + V4l2Backend seam for headless mock-ioctl tests
├── benches/
│   └── capture_ingest_1080p.rs                     # Criterion M1 gate bench: V4L2/synthetic YUYV, NV12, & MJPG planar decode + 3-slot staging -> WGSL unpack
└── tests/
    └── capture_v4l2_1080p60.rs                     # Headless cross-crate tests + #[ignore] real hardware 1080p60 raw/MJPG capture + bus_info + eventfd shutdown test

crates/greencam-gpu/
├── Cargo.toml                                      # depends on greencam-core + wgpu; [lints] workspace = true (unsafe_code = "forbid")
├── src/
│   ├── lib.rs                                      # Module declarations + flat public re-exports
│   └── ingest/
│       ├── mod.rs                                  # GpuContext, UnpackInputFormat, UnpackUniforms, IngestPipeline
│       ├── ring.rs                                 # IngestStagingRing (3-slot MAP_WRITE | COPY_SRC + Render-private SlotMapPhase paired with greencam_core::IngestRing)
│       └── shaders/
│           └── unpack.wgsl                         # Shared UnpackUniforms/read_u8/yuv_to_rgb + 4 @compute entry points: unpack_yuyv, unpack_nv12, unpack_planar_yuv, swizzle_rgba
├── benches/
│   └── unpack_1080p.rs                             # Criterion sub-stage bench (`04` §11): WGSL unpack_yuyv, unpack_nv12, unpack_planar_yuv at 1080p
└── tests/
    └── ingest_unpack_tests.rs                      # Headless wgpu tests: YUYV/NV12/PlanarYUV pixel accuracy vs CPU ref + 3-slot ring steady-state zero-alloc
```

---

## 5. Detailed Module & Contract Specifications

### 5.1 `greencam-io/src/lib.rs` — Ingest format vocabulary & diagnostics (`01` §1, §4, AM-2, AM-29)

`greencam_core::FrameFormat` remains strictly pipeline-only (`Rgba8Unorm`, `Bgra8Unorm`, `Yuyv`,
`Nv12`). `RawCaptureFormat` lives in `greencam-io`:

```rust
/// OS-native ingest pixel formats (owned by `greencam-io`, AM-1, 01 §4).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RawCaptureFormat {
    Yuyv,
    Nv12,
    Mjpg,
    Rgba8,
}

/// Planar YUV subsampling produced by `tjDecompressToYUV2` (AM-29).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MjpgSubsampling {
    Yuv420,
    Yuv422,
    Yuv444,
}

/// Exact decoded buffer encoding written into the Render-owned staging slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum IngestEncoding {
    Rgba8,
    Yuyv,
    Nv12,
    PlanarYuv420,
    PlanarYuv422,
    PlanarYuv444,
}

/// Active capture decode/format visibility for diagnostics (AM-2, AM-14, 05 §4).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaptureDiagnostics {
    pub device_id: String,
    pub card_name: String,
    pub raw_format: RawCaptureFormat,
    pub negotiated_layout: FrameLayout,
    pub negotiated_fps: u32,
    pub color: YuvColorSpace,
    pub decode_mode: &'static str, // e.g. "raw-yuv-zero-copy" | "mjpeg-tjDecompressToYUV2-planar"
}
```

* **`mock` re-export:** `pub mod mock { pub use greencam_core::mock::*; }` so callers use `greencam_io::mock::{MockCapture, MockOutput}` cleanly (`00` §3, `01` §7, M0 §11).
* **Cross-crate MJPG planar-YUV sizing rule:** When `V4l2Capture::open` negotiates `RawCaptureFormat::Mjpg`, it returns `FrameLayout { width, height, stride_bytes: width * 2, format: FrameFormat::Yuyv }` (4,147,200 B at 1080p) so Render's 3-slot staging ring pre-allocates enough space for both `PlanarYuv420` (3,110,400 B) and `PlanarYuv422` (4,147,200 B) (`01` §4, `04` §3) — and exposes `pub fn max_staging_bytes(&self) -> usize` (returning `width * height * 3` for MJPG so rare 4:4:4 streams never underflow) plus `pub fn active_ingest_encoding(&self) -> IngestEncoding` updated per frame.

### 5.2 `greencam-io/src/linux/negotiate.rs` — Deterministic fallback ranking (`AM-14`, `AM-33`)

Pure, OS-free module testable without `/dev/video*`:

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureModeCandidate {
    pub format: RawCaptureFormat,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}
```

**Deterministic ranking order (`rank_candidates(req: &CaptureReq, candidates: &[CaptureModeCandidate])`):**

1. **Resolution & aspect match:**
   * Tier 0: exact `(width == req.width && height == req.height)`.
   * Tier 1: same aspect ratio (`width * req.height == height * req.width`), ordered by smallest `|area - target_area|`.
   * Tier 2: all remaining resolutions, ordered by smallest `|area - target_area|`.
2. **FPS tier satisfaction (prevents USB2 5 fps YUYV trap, `AM-14`):**
   * Tier 0: `candidate.fps >= req.fps`.
   * Tier 1: when `req.fps >= 30`, any mode with `candidate.fps >= 30` ranks ahead of `< 30` raw modes (so 30/60 Hz `Mjpg` beats 5 fps raw `Yuyv` on USB2 webcams).
   * Tier 2: highest available `fps < req.fps`.
3. **Format preference (`CaptureReq.preferred_formats`):**
   * Index in `req.preferred_formats` (if empty, default order `[Nv12, Yuyv, Mjpg]`); `RawCaptureFormat::from_frame_format` maps `FrameFormat::Nv12 -> Nv12`, `Yuyv -> Yuyv`, `Rgba8Unorm -> Rgba8` and appends `Mjpg` as fallback.
4. **FPS closeness tie-breaker:** smallest `candidate.fps.abs_diff(req.fps)`, then higher `fps`.

**Post-`VIDIOC_S_FMT` validation:**
* Always read back driver-returned `width`, `height`, `pixelformat`, `bytesperline` (`fmt.fmt.pix.bytesperline`), and `sizeimage` (`fmt.fmt.pix.sizeimage`).
* For **raw YUV formats** (`Yuyv`, `Nv12`): construct `FrameLayout` with driver-returned `bytesperline` and verify `width > 0 && height > 0 && layout.stride_is_valid()`; reject invalid stride with `HostError::DeviceLost` (never silently assume `min_row_bytes`, `AM-33`).
* For **compressed `Mjpg`** (`V4L2_PIX_FMT_MJPEG`): Linux V4L2 drivers legally report `bytesperline == 0`; instead verify `width > 0 && height > 0 && sizeimage > 0`, and return the decoded staging contract `FrameLayout { width, height, stride_bytes: width * 2, format: FrameFormat::Yuyv }` (with `max_staging_bytes() == width * height * 3` for rare 4:4:4 streams).
* For **frame-interval enumeration** (`VIDIOC_ENUM_FRAMEINTERVALS`): support `DISCRETE` (`fps = denominator / numerator`, skipping `numerator == 0`) as well as `STEPWISE`/`CONTINUOUS` (clamping `req.fps` into `[min_fps, max_fps]`).
* Assign `YuvColorSpace::for_raw_yuv(height)` (`Limited` + BT.709/601) for `Yuyv`/`Nv12`, and `YuvColorSpace::for_mjpeg_jfif(height)` (`Full` + BT.709/601) for `Mjpg`.

### 5.3 `greencam-io/src/linux/{v4l2_sys.rs, cancel.rs, mjpg.rs, capture.rs}` — V4L2 Capture & Shutdown (`AM-29`, `AM-33`)

* **Internal testability seam (`V4l2Backend` trait):**
  Isolate raw ioctl/`mmap` calls behind an internal `pub(crate) trait V4l2Backend: Send` implemented by `RealV4l2Device` (using `v4l2_sys.rs`) and by a `MockV4l2Device` in `#[cfg(test)]`. Every state machine transition, `bytesperline` readback, `VIDIOC_DQBUF` drain loop, `errno` mapping, and `Mjpg` decode path is unit-tested headlessly without real hardware.
* **`v4l2_sys.rs` (sole `#[allow(unsafe_code)]` module in `greencam-io`):**
  * Minimal `#[repr(C)]` kernel structs matching `<linux/videodev2.h>` (`v4l2_capability`, `v4l2_fmtdesc`, `v4l2_frmsizeenum`, `v4l2_frmivalenum`, `v4l2_format`, `v4l2_streamparm`, `v4l2_requestbuffers`, `v4l2_buffer`, `v4l2_timeval`) with compile-time `size_of` / field-offset assertions verified against Linux x86_64/aarch64 ABI (`01` §7).
  * `nix::ioctl_read!` / `nix::ioctl_readwrite!` wrappers for `VIDIOC_QUERYCAP`, `VIDIOC_ENUM_FMT`, `VIDIOC_ENUM_FRAMESIZES`, `VIDIOC_ENUM_FRAMEINTERVALS`, `VIDIOC_S_FMT`, `VIDIOC_S_PARM`, `VIDIOC_REQBUFS`, `VIDIOC_QUERYBUF`, `VIDIOC_QBUF`, `VIDIOC_DQBUF`, `VIDIOC_STREAMON`, `VIDIOC_STREAMOFF`.
  * RAII `MmapBuffer` calling `nix::sys::mman::mmap` on creation and `munmap` on `Drop`, exposing `&[u8]` strictly for the queued/dequeued buffer range `[..bytesused]`. Every `unsafe` block carries a `// SAFETY:` comment.
* **Device matching, seam panic safety & `permission()` (`§9.1` rule 4, `§9.5`, `01` §6):**
  * `enumerate_devices() -> Vec<LinuxCaptureDevice>` scans `/dev/video*` sorted lexicographically, queries `VIDIOC_QUERYCAP`, computes `effective_caps = if (cap.capabilities & V4L2_CAP_DEVICE_CAPS) != 0 { cap.device_caps } else { cap.capabilities }` (critical on Linux UVC cameras so `/dev/video1` `V4L2_CAP_META_CAPTURE` sibling nodes are excluded), keeps only nodes with `V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING`, and records `bus_info` (trimmed UTF-8 lossy), `card`, `driver`, and `path`.
  * `V4l2Capture::open()` tears down any previously active stream (`VIDIOC_STREAMOFF`, unmap buffers, close fd) before opening the new device so repeated `open()` calls (camera switch/reconnect) never leak resources.
  * Every `Capture` trait entry (`open`, `poll`, `permission`) wraps platform work in `std::panic::catch_unwind` (mapping a caught panic to `HostError::DeviceLost` / `PermissionState::Unknown`) so no panic ever crosses the seam (`§9.1` rule 4).
  * `permission(&self) -> PermissionState`: checks `/dev/video*` `R_OK | W_OK` access — returns `PermissionState::Denied(DeniedBy::Policy)` if `EACCES`/`EPERM` on all matching nodes, `PermissionState::Granted` when accessible, or `PermissionState::Unknown` if no nodes exist yet.
  * `errno` → `HostError` mapping (zero `std::io::Error` leakage, `AM-9`):
    * `EACCES | EPERM` → `HostError::PermissionDenied { denied_by: DeniedBy::Policy, remediation: Cow::Borrowed("Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in.") }`
    * `EBUSY` → `HostError::DeviceBusy`
    * `ENODEV | ENXIO | ENOENT | EIO | ESHUTDOWN` → `HostError::DeviceLost`
* **Latest-frame-wins `poll(&mut [u8])` (`AM-29`, `AM-33`):**
  1. Opens device with `O_RDWR | O_NONBLOCK | O_CLOEXEC`.
  2. Allocates 4 `MMAP` buffers (`VIDIOC_REQBUFS`), queues all 4 (`VIDIOC_QBUF`), starts streaming (`VIDIOC_STREAMON`).
  3. Inside `poll(&mut [u8]) -> Result<Option<CapturedMeta>, HostError>`:
     * Loops calling `VIDIOC_DQBUF` while frames are ready (`<= 4` iterations): if an earlier dequeued index exists from this `poll()` call, immediately re-queue (`VIDIOC_QBUF`) the stale index without copying/decoding it!
     * If `EAGAIN` on first dequeue, returns `Ok(None)` immediately (never blocks).
     * For the single newest dequeued buffer:
       * Extract monotonic `pts_ns` from `v4l2_buffer.timestamp` when `V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC` is set (else `clock_gettime(CLOCK_MONOTONIC)`).
       * Increment `self.seq = self.seq.next()`.
       * If `RawCaptureFormat::Yuyv | Nv12`: copy `&mmap[..expected_len]` into `dst[..expected_len]` (checking `dst.len() >= expected_len`).
       * If `RawCaptureFormat::Mjpg`: call `MjpgDecoder::decode_to_yuv_planes(&mmap[..bytesused], dst)` (`tjDecompressToYUV2`), updating `self.last_encoding`; if JPEG frame is corrupt, re-queue buffer, increment `corrupt_frames`, and return `Ok(None)` without panicking.
       * Immediately re-queue (`VIDIOC_QBUF`) the dequeued buffer before returning `Ok(Some(CapturedMeta))`.
  4. `CancelHandle` (`eventfd` + `nix::poll::poll` in `cancel.rs`): exposes `CancelHandle::wait_readable(fd, timeout_ms) -> Result<WaitOutcome, HostError>` polling `[fd(POLLIN), cancel_fd(POLLIN)]`; `V4l2Capture::wait_for_frame(&self, cancel: &CancelHandle, timeout_ms: i32)` delegates to it so a Capture Thread loop never blocks indefinitely during camera switch or app exit (`AM-33`).
* **`MjpgDecoder` (`mjpg.rs`):**
  * Holds one `turbojpeg::Decompressor` initialized once at `open()`.
  * `decode_to_yuv_planes(&mut self, jpeg: &[u8], dst: &mut [u8]) -> Result<(MjpgSubsampling, usize), MjpgDecodeError>`:
    * Reads JPEG header (`width`, `height`, `subsamp`), rejects dimension mismatch or unsupported subsampling cleanly, computes `turbojpeg::yuv_pixels_len(width, 1, height, subsamp)`, verifies `dst.len() >= needed`, and calls `decompress_to_yuv` (`align = 1`) directly into `&mut dst[..needed]`. Zero per-frame heap allocation!

### 5.4 `greencam-gpu/src/ingest/` — Single-Submitter 3-Slot Ring & WGSL Unpack (`AM-17`, `AM-29`, `AM-33`)

* **`GpuContext` (`ingest/mod.rs`):**
  * Headless-compatible `wgpu` bootstrap: `GpuContext::new_headless()` (`wgpu::Instance` → `request_adapter` → `request_device`) owning `Device` and `Queue` on the Render Thread (`04` §2).
* **`IngestStagingRing` (`ingest/ring.rs`):**
  * Wraps `greencam_core::IngestRing` (`INGEST_RING_SLOTS = 3`), Render-private `[SlotMapPhase; 3]` (`Unmapped | MapPending(Arc<AtomicBool>) | Mapped`), and `[Mutex<IngestSlot>; 3]` (`wgpu::Buffer` with `BufferUsages::MAP_WRITE | BufferUsages::COPY_SRC`, `Option<wgpu::BufferViewMut>`, `Option<CapturedMeta>`, `UnpackInputFormat`, and `copy_bytes: usize`), plus 1 pre-allocated cached-RAM capture scratch `Vec<u8>` (allocated once on init/resize, zero per-frame allocation).
  * **Critical `wgpu 31` `WriteOnly` & `MapPending` rules:**
    * In `wgpu 31`, `BufferViewMut` does **not** implement `DerefMut<Target = [u8]>` (write-combining GPU memory is write-only); writes use `view.slice(0..len).copy_from_slice(&src[0..len])` (`wgpu::WriteOnly<[u8]>`). `Capture::poll(&mut scratch)` writes into the pre-allocated cached-RAM scratch slice (fast for `tjDecompressToYUV2` and preserves frozen `Capture::poll(&mut [u8])`), then linearly streams `&scratch[0..byte_len]` into `view.slice(0..byte_len).copy_from_slice(...)` with zero `unsafe` and zero per-frame heap allocations.
    * Because `greencam_core::IngestRing::claim_unmapped()` is read-only and does not mutate state, the Render Thread tracks `SlotMapPhase` per slot so `map_async(MapMode::Write, ...)` is issued at most once per unmap cycle (preventing double-`map_async` panics).
    * All staging buffer sizes, `gpu_ingest_buf` size, and `copy_bytes` passed to `copy_buffer_to_buffer` are rounded up to a multiple of `4` (`wgpu::COPY_BUFFER_ALIGNMENT`).
  * Lifecycle (100% safe Rust under `unsafe_code = "forbid"`, zero `wgpu::Device`/`Queue`/`Buffer` calls outside Render Thread):
    1. **Prime (`render_prepare_slots`):** for each slot in `SlotMapPhase::Unmapped`, issue `buffer.slice(..).map_async(MapMode::Write, ...)` setting `SlotMapPhase::MapPending(flag)`. After `device.poll(wgpu::PollType::Poll)`, for each `MapPending` slot whose `flag` is ready, call `buffer.slice(..).get_mapped_range_mut()?`, store `BufferViewMut`, set `SlotMapPhase::Mapped`, and call `ingest_ring.mark_writable(slot)`.
    2. **Capture fill (`fill_from_capture` / `publish_filled`):** Capture Thread acquires a `Writable` slot (`ingest_ring.acquire_writable()`), calls `capture.poll(&mut scratch)`, copies `&scratch[0..byte_len]` into `slot.view_mut.slice(0..byte_len).copy_from_slice(...)`, records `CapturedMeta` + `UnpackInputFormat` + `byte_len`, and calls `ingest_ring.publish_filled(slot)` (latest-frame-wins automatically recycles unconsumed `Filled` slots back to `Writable`).
    3. **Render consume (`ingest_latest`):** Render Thread calls `ingest_ring.take_latest_filled()`, explicitly `take()`s and drops `slot.view_mut` before `slot.buffer.unmap()`, encodes `copy_buffer_to_buffer(&slot.buffer, 0, &gpu_ingest_buf, 0, aligned_copy_bytes)` + WGSL compute unpack pass into `camera_base: Rgba8Unorm`, calls `queue.submit([encoder.finish()])` + `device.poll(wgpu::PollType::Poll)`, sets `SlotMapPhase::Unmapped`, calls `ingest_ring.finish_consuming(slot)`, and immediately calls `render_prepare_slots()` to re-arm `map_async(MapMode::Write)`.
* **WGSL Unpack Compute Shaders (`ingest/shaders/unpack.wgsl`, confirms §8.2.1):**
  * Single shared WGSL module compiled once via `create_shader_module` with 4 `@compute` entry points (`unpack_yuyv`, `unpack_nv12`, `unpack_planar_yuv`, `swizzle_rgba`) sharing `UnpackUniforms`, `read_u8()`, and `yuv_to_rgb()` (zero shader duplication).
  * Output texture `camera_base`: `TextureFormat::Rgba8Unorm`, usage `TEXTURE_BINDING | STORAGE_BINDING | COPY_SRC | COPY_DST`, bound in WGSL as `texture_storage_2d<rgba8unorm, write>`.
  * Uniform buffer `UnpackUniforms` (32 bytes, `UNIFORM | COPY_DST`, serialized with `u32::to_le_bytes` — zero `unsafe`, zero `bytemuck` needed):
    * `width: u32`, `height: u32`, `y_stride: u32`, `uv_stride: u32`
    * `u_offset: u32`, `v_offset: u32`, `flags: u32` (bits: `0`: range `0=Limited, 1=Full`; `1`: matrix `0=Bt709, 1=Bt601`; `2`: `chroma_shift_x` `0|1`; `3`: `chroma_shift_y` `0|1`; `4`: `is_bgra` `0|1`), `reserved: u32`.
  * Exact plane layouts & odd-dimension bounds:
    * `unpack_yuyv`: `2 px/thread` (`dispatch_x = width.div_ceil(2).div_ceil(8)`), guarding `if (x0 >= width || y >= height) { return; }` and `if (x0 + 1u < width)` for the second pixel.
    * `unpack_nv12`: `u_offset = y_stride * height`; chroma sample at `u_offset + (y / 2u) * uv_stride + (x / 2u) * 2u` (matching `FrameLayout::byte_len()` odd-height chroma padding).
    * `unpack_planar_yuv`: matches `tjDecompressToYUV2(..., align = 1)` with `y_stride = width`, `uv_stride = width.div_ceil(1 << chroma_shift_x)`, `u_offset = y_stride * height`, `v_offset = u_offset + uv_stride * height.div_ceil(1 << chroma_shift_y)`.
  * Exact color math (`AM-17`, `AM-33`):
    * `Limited`: `y = clamp((y8 - 16.0) / 219.0, 0.0, 1.0)`, `u = (u8 - 128.0) / 224.0`, `v = (v8 - 128.0) / 224.0`.
    * `Full`: `y = y8 / 255.0`, `u = (u8 - 128.0) / 255.0`, `v = (v8 - 128.0) / 255.0`.
    * `Bt709`: `r = y + 1.5748 * v`, `g = y - 0.187324 * u - 0.468124 * v`, `b = y + 1.8556 * u`.
    * `Bt601`: `r = y + 1.402 * v`, `g = y - 0.344136 * u - 0.714136 * v`, `b = y + 1.772 * u`.
    * Alpha output: `1.0` for YUV formats; preserved for `Rgba8`/`Bgra8`.
  * Byte-level `read_u8(byte_idx)` helper over `array<u32>` handles arbitrary driver-negotiated `bytesperline` (even non-4-byte-aligned strides). Workgroup size `@workgroup_size(8, 8, 1)`.

---

## 6. Code Style & Conventions

* Rust 2021 edition, workspace MSRV `1.92`, `cargo fmt`, zero `clippy -D warnings` findings.
* Zero `unsafe` in `greencam-gpu` (`unsafe_code = "forbid"`); `unsafe` in `greencam-io` confined strictly to `src/linux/v4l2_sys.rs` with `// SAFETY:` on every block.
* Zero heap allocations in `V4l2Capture::poll()`, `MjpgDecoder::decode_to_yuv_planes()`, and `IngestPipeline::ingest_latest()` after `open()`/`resize()`.
* Every `HostError` variant maps OS `errno` cleanly at the seam; zero `std::io::Error` or panics cross `Capture`.

---

## 7. Testing & Benchmark Strategy

| Test / Bench | Location | What it proves |
| :--- | :--- | :--- |
| Negotiation & format unit tests | `crates/greencam-io/src/linux/negotiate.rs` | Exact match, aspect-preserving fallback, USB2 `Mjpg` 30/60 fps preferred over 5 fps raw `Yuyv`, driver `bytesperline` acceptance/rejection, `YuvColorSpace` defaults |
| `V4l2Capture` headless state & MJPG tests | `crates/greencam-io/src/linux/{capture,mjpg,cancel}.rs` | Mock `V4l2Backend`: `bus_info` selection, `errno` → `HostError` (`EACCES` exact `01` §6 string, `EBUSY`, `ENODEV`), latest-frame-wins draining 4 queued buffers to 1, `eventfd` cancellation, real JPEG → planar YUV420/422 `tjDecompressToYUV2` decode + corrupt JPEG drop |
| WGSL unpack & ring tests (headless `wgpu`) | `crates/greencam-gpu/tests/ingest_unpack_tests.rs` | Pixel-accurate `unpack_yuyv`, `unpack_nv12`, `unpack_planar_yuv` (4:2:0 + 4:2:2, `Limited`+`Bt709`, `Limited`+`Bt601`, `Full`+`Bt709`), `swizzle_rgba`, odd `bytesperline` stride, and 300-frame zero-allocation `countme` check on `IngestStagingRing` |
| M1 hardware exit test (`#[ignore]`) | `crates/greencam-io/tests/capture_v4l2_1080p60.rs` | Real `/dev/videoN` 1080p60 raw YUV & MJPG capture → `IngestStagingRing` → WGSL unpack, `bus_info` matching, `eventfd` shutdown, per-stage `StageHistogram` median & p95 vs §5 gates (`1.5 ms` raw / `5.0 ms` MJPG); exact setup command in test comment |
| M1 criterion benches (`06` §3–§4, `04` §11) | `crates/greencam-gpu/benches/unpack_1080p.rs`, `crates/greencam-io/benches/capture_ingest_1080p.rs` | Records initial `cargo bench` baseline: `unpack_1080p` (confirms §8.2.1 `~0.1 ms` WGSL unpack) and `capture_ingest_1080p` (raw YUV + MJPG `tjDecompressToYUV2` + staging + WGSL unpack) reporting **median and p95** |
| Workspace seam gate | `crates/greencam-core/tests/cfg_and_abi_gates.rs` | Automatically verifies `crates/greencam-gpu/` contains zero `#[cfg(target_os)]` |

---

## 8. Boundaries

* **Always do:**
  * Keep `greencam-io` runtime `[dependencies]` `wgpu`-free (`greencam-gpu` appears only under `[dev-dependencies]` for M1 cross-crate tests/benches) and keep `greencam-gpu` OS-blind (`00` §3).
  * Follow TDD (`test-driven-development`) and `ponytail` (no speculative abstractions beyond M1).
  * Report **median AND p95** for every measured M1 stage (`06-roadmap.md` §4, `AGENTS.md`).
  * Include the `AGENTS.md` new-dependency note (license, MSRV, build-time cost, justification) in the M1 PR description.
* **Ask first:**
  * Adding any dependency not listed in §2.
  * Changing any frozen `greencam-core` contract or `06-roadmap.md` gate threshold.
* **Never do:**
  * Enable `nokhwa`'s `decoding` feature (`mozjpeg` + `nasm` hazard, §8.2.9).
  * Put `#[cfg(target_os)]` outside `crates/greencam-io/`.
  * Call `wgpu::Device`/`Queue` from the Capture Thread (`AM-29`).
  * Perform whole-frame 1080p CPU YUV→RGB conversion or allocate buffers in `poll()` / `ingest_latest()`.
  * Assume `min_row_bytes` instead of driver-negotiated `bytesperline` (`AM-33`).

---

## 9. Success Criteria (M1 Exit Gate)

M1 is complete when every condition below is verified with command output:

1. Root `Cargo.toml` includes `"crates/greencam-io"` and `"crates/greencam-gpu"`; `cfg_scan_only_greencam_io` passes with zero `#[cfg(target_os)]` in `greencam-gpu` or `greencam-core`.
2. `greencam-io` runtime `[dependencies]` have zero `wgpu` (`greencam-gpu` is `[dev-dependencies]` only) and `#[allow(unsafe_code)]` is confined strictly to `src/linux/v4l2_sys.rs` with `// SAFETY:` comments; `greencam-gpu` compiles under `unsafe_code = "forbid"`.
3. `cargo test --workspace` passes all headless unit and integration tests (negotiation ranking, mock V4L2 `bus_info`/`bytesperline`/latest-frame-wins/`eventfd`/errno mapping, MJPG `tjDecompressToYUV2` decode, and `wgpu` WGSL unpack pixel verification + 300-frame zero-alloc check).
4. `cargo bench -p greencam-gpu --bench unpack_1080p` and `cargo bench -p greencam-io --bench capture_ingest_1080p` run and record the initial `cargo bench` baseline (median & p95), confirming §8.2.1 (`~0.1 ms` WGSL unpack) and MJPG planar-YUV decode + upload timing (`≤ 5.0 ms` proposed target).
5. `capture_v4l2_1080p60` (`#[ignore]`) compiles cleanly under `--all-targets --all-features` and documents its exact hardware setup command; when run on real Linux camera hardware, reports `capture+ingest` median ≤ 1.5 ms, p95 ≤ 1.5 ms (raw YUV) and ≤ 5.0 ms (MJPG 1080p60), or documents hardware unavailability explicitly as a reported gap (`AGENTS.md`).
6. `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `python3 scripts/check-docs.py`, and `rayloc scan --staged` all exit `0`.

---

## 10. Traceability to Upstream Rulings

| M1 Component | Upstream Refs |
| :--- | :--- |
| `RawCaptureFormat`, `Capture`, `HostError`, `PermissionState` | `00` §2, `01` §1–§2 & §6, design doc §9.1 & §9.5, AM-1, AM-2, AM-9, AM-29, AM-33 |
| V4L2 `mmap`, `bus_info`, `bytesperline`, negotiation, `eventfd` | `01` §3 & §6–§7, design doc §3 Stage 1, §9.2, AM-14, AM-29, AM-33 |
| MJPG `tjDecompressToYUV2` planar YUV decode | `01` §3–§4 & §8, design doc §3 Stage 1, §5, §8.2.9, AM-14, AM-25, AM-29, AM-33 |
| 3-slot `MAP_WRITE \| COPY_SRC` ring & WGSL unpack | `01` §4, `04` §1–§2 & §7 & §9–§11, design doc §3 Stage 1, §8.2.1, AM-17, AM-24, AM-29, AM-33 |
| M1 exit tests, `capture_ingest_1080p`, `unpack_1080p`, baseline | `06` §1–§4, `04` §11, `AGENTS.md` |

---

## 11. Approved M1 Decisions

All M1 scoping questions are settled; downstream agents may implement without blocking:

1. **`greencam-gpu` ingest slice at M1:** **Approved** — land `crates/greencam-io` (Linux capture half + `mock` re-export) alongside `crates/greencam-gpu` (ingest-only module: `GpuContext`, 3-slot `IngestStagingRing`, WGSL unpack shaders, and `unpack_1080p` bench), keeping `greencam-io` runtime `[dependencies]` 100% `wgpu`-free (`00` §3; `greencam-gpu` appears only under `[dev-dependencies]` for M1 cross-crate tests/benches) and avoiding throwaway GPU code. M2 adds the compositor, `Vec<Layer>`, `MatteEdge`, texture manager, readback rings, loop lint, and TDR recovery to `greencam-gpu`.
2. **Direct V4L2 (`nix`/`libc`) + `turbojpeg` (`pkg-config`) on Linux:** **Approved** — use direct V4L2 `mmap` ioctls via `nix`/`libc` + system `libturbojpeg` via `turbojpeg` (`pkg-config`) instead of `nokhwa`, avoiding the `nokhwa` `decoding`/mozjpeg/`nasm` trap (§8.2.9), enabling `eventfd`-cancellable waits, exact `bus_info` / `bytesperline` control, zero-copy decode directly into mapped staging slices, and establishing the V4L2/`eventfd` foundation reused by M3 `v4l2loopback` output.
