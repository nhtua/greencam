---
type: plan
summary: Dependency-ordered TDD implementation plan, atomic tasks, parallelization map, and exit gates for M1 (Linux capture + GPU ingest)
status: approved
date: 2026-12-17
---

# Implementation Plan: M1 — Linux Capture & GPU Ingest

**Spec:** [`spec.md`](spec.md) · **Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 · **Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

This plan breaks M1 (`greencam-io` Linux capture half + `greencam-gpu` ingest-only slice) into
**8 atomic, buildable tasks** ordered bottom-up by dependency. Each task touches 1–5 files,
follows TDD (write failing tests → implement minimum code under `ponytail` → refactor), and maps to
**one Conventional Commit** passing `cargo fmt`, `cargo clippy -D warnings`, and `cargo test --workspace`.

**Readiness:** Both M1 scoping decisions in [`spec.md`](spec.md) §11 are approved (`greencam-gpu`
ingest slice at M1 + direct V4L2 `nix`/`libc` and `turbojpeg` `pkg-config`). Downstream agents can
execute Tasks 1–8 directly.

---

## 2. Architecture Decisions

1. **Strict seam separation (`greencam-io` vs `greencam-gpu`):** `greencam-io` runtime `[dependencies]` depend only on
   `greencam-core` (plus target-gated `nix`, `libc`, `turbojpeg` on Linux) and never touch
   `wgpu` (`greencam-gpu` appears strictly under `[dev-dependencies]` for M1 cross-crate tests/benches,
   preserving the acyclic `io -> gpu` edge in `00` §3). `greencam-gpu` depends only on `greencam-core` and
   `wgpu` (`unsafe_code = "forbid"`), owning `GpuContext`, the 3-slot `MAP_WRITE | COPY_SRC` `IngestStagingRing`,
   and the shared WGSL `unpack.wgsl` compute shader module.
2. **Direct V4L2 `mmap` + `eventfd` + `turbojpeg` (`pkg-config`):** avoids `nokhwa`'s
   `decoding`/mozjpeg/`nasm` trap (§8.2.9), gives direct access to `bus_info`, `bytesperline`, and
   `eventfd`-cancellable `VIDIOC_DQBUF`, decodes MJPG straight into Render-owned staging slices via
   `tjDecompressToYUV2`, and builds the shared V4L2/`eventfd` layer reused by M3 `v4l2loopback`.
3. **Mock-ioctl testability seam (`V4l2Backend`):** isolates `v4l2_sys` syscalls behind a small
   `pub(crate)` trait so deterministic fallback ranking, `bytesperline` validation, latest-frame-wins
   draining, `errno` → `HostError` mapping, and MJPG planar decode are 100% unit-tested headlessly.
4. **Single shared WGSL unpack module (`AM-17`, `AM-33`):** `crates/greencam-gpu/src/ingest/shaders/unpack.wgsl`
   compiles once with 4 `@compute` entry points (`unpack_yuyv`, `unpack_nv12`, `unpack_planar_yuv`, `swizzle_rgba`)
   sharing `UnpackUniforms` (`YuvRange`, `YuvMatrix`, strides, planar offsets), `read_u8()`, and `yuv_to_rgb()`.

---

## 3. Dependency Graph & Parallelization Map

```text
Task 1 (Workspace Cargo.toml + greencam-io/greencam-gpu manifests + mock re-export)
   │
   ├──► Task 2 (io: RawCaptureFormat, IngestEncoding, CaptureDiagnostics, negotiate.rs ranking)
   ├──► Task 3 (io: linux/v4l2_sys.rs, cancel.rs eventfd, errno -> HostError mapping)
   └──► Task 4 (gpu: GpuContext, UnpackUniforms, WGSL unpack shaders + CPU-ref pixel tests)
          │
          ├── (after Tasks 2 & 3) ──► Task 5 (io: MjpgDecoder + V4l2Capture impl Capture)
          └── (after Task 4)      ──► Task 6 (gpu: IngestStagingRing 3-slot MAP_WRITE + ingest_latest)
                                         │
                                         └── (after Tasks 5 & 6) ──► Task 7 (cross-crate integration + #[ignore] capture_v4l2_1080p60)
                                                                        │
                                                                        ▼
                                                                    Task 8 (criterion unpack_1080p + capture_ingest_1080p + full M1 gates)
```

### Multi-agent / parallel execution guide

* **Sequential foundation:** **Task 1** lands workspace members, Cargo manifests, verified dependency pins, and `greencam_io::mock`.
* **Parallel wave A (after Task 1):** up to 3 agents can work concurrently on **Task 2 (`negotiate.rs`)**, **Task 3 (`v4l2_sys.rs` + `cancel.rs`)**, and **Task 4 (`greencam-gpu` context + WGSL unpack shaders)**.
* **Parallel wave B:** **Task 5 (`V4l2Capture` + `MjpgDecoder`)** runs once Tasks 2 & 3 land; **Task 6 (`IngestStagingRing`)** runs in parallel once Task 4 lands.
* **Sequential verification:** **Task 7** (cross-crate headless integration + `#[ignore] capture_v4l2_1080p60`) → **Task 8** (`unpack_1080p` + `capture_ingest_1080p` criterion baseline + all `AGENTS.md` local gates).

---

## 4. Ordered Task Breakdown

### Phase 1: Workspace & Crate Scaffolding

#### Task 1: Add `crates/greencam-io` and `crates/greencam-gpu` to the Cargo workspace

* **Commit prefix:** `chore(workspace):`
* **Description:** Update root [`../../../Cargo.toml`](../../../Cargo.toml) `members` to `["crates/greencam-core", "crates/greencam-io", "crates/greencam-gpu"]`. Create `crates/greencam-io/Cargo.toml` (runtime deps: `greencam-core`, target-gated `nix`, `libc`, `turbojpeg` with `default-features = false, features = ["pkg-config", "cmake"]`; dev-deps: `greencam-gpu`, `criterion`, `countme`; `[lints.rust] unsafe_code = "deny"`) and `crates/greencam-gpu/Cargo.toml` (`greencam-core`, `wgpu`, `[lints] workspace = true` inheriting `unsafe_code = "forbid"`, `criterion` + `countme` dev-deps). Add `src/lib.rs` stubs and `crates/greencam-io/src/mock.rs` re-exporting `greencam_core::mock::*`.
* **Acceptance criteria:**
  * [ ] `cargo check --workspace --all-targets --all-features` compiles cleanly on Linux without `nasm` or `libclang`.
  * [ ] `greencam_io::mock::{MockCapture, MockOutput}` re-export compiles and `greencam-io` runtime `[dependencies]` have zero `wgpu`.
  * [ ] `cfg_scan_only_greencam_io` in `greencam-core` passes (`crates/greencam-gpu` has zero `#[cfg(target_os)]`).
* **Verification:**
  * [ ] `cargo fmt --all -- --check`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `cargo test --workspace`
* **Dependencies:** None
* **Files touched:** `Cargo.toml`, `Cargo.lock`, `crates/greencam-io/Cargo.toml`, `crates/greencam-io/src/{lib.rs,mock.rs}`, `crates/greencam-gpu/Cargo.toml`, `crates/greencam-gpu/src/lib.rs` (split into 2 commits if > 5 files)
* **Estimated scope:** M (5–7 files)

#### Checkpoint 1: Workspace & Dependency Resolution (after Task 1)

* [ ] `Cargo.lock` resolves `wgpu`, `nix`, `libc`, `turbojpeg` (`pkg-config`), and `criterion` cleanly under MSRV `1.92`
* [ ] `cargo test --workspace` and `cfg_scan_only_greencam_io` pass

---

### Phase 2: Linux Capture Foundation & WGSL Unpack Shaders (Parallel Wave A)

#### Task 2: Implement `greencam-io` ingest types and deterministic negotiation ranking

* **Commit prefix:** `feat(io):`
* **Description:** Implement `RawCaptureFormat`, `MjpgSubsampling`, `IngestEncoding`, `LinuxCaptureDevice`, and `CaptureDiagnostics` in `crates/greencam-io/src/lib.rs`. Implement `CaptureModeCandidate`, `rank_candidates()`, `validate_negotiated_layout()`, and `YuvColorSpace` selection in `crates/greencam-io/src/linux/negotiate.rs` per [`spec.md`](spec.md) §5.1–§5.2.
* **Acceptance criteria:**
  * [ ] Unit tests verify exact `(res, fps, fmt)` hit, same-aspect fallback, USB2 rule preferring `30/60 fps Mjpg` over `5 fps raw Yuyv` when `req.fps >= 30`, stepwise/continuous interval clamping + `numerator == 0` guard, driver `bytesperline` validation for raw YUV vs `bytesperline == 0` + `sizeimage > 0` for `Mjpg`, and `YuvColorSpace` (`Limited` for `Yuyv`/`Nv12`, `Full` for `Mjpg`).
  * [ ] Zero `unsafe` code in `lib.rs` and `negotiate.rs`.
* **Verification:**
  * [ ] `cargo test -p greencam-io negotiate`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-io/src/lib.rs`, `crates/greencam-io/src/linux/mod.rs`, `crates/greencam-io/src/linux/negotiate.rs`
* **Estimated scope:** M (3 files)

#### Task 3: Implement V4L2 `v4l2_sys`, `eventfd` cancellation, and `errno` → `HostError` mapping

* **Commit prefix:** `feat(io):`
* **Description:** Implement minimal `#[repr(C)]` V4L2 ioctl structs/wrappers and RAII `MmapBuffer` in `crates/greencam-io/src/linux/v4l2_sys.rs` (the sole `#[allow(unsafe_code)]` file, with `// SAFETY:` on every `unsafe` block and compile-time ABI size assertions). Implement `CancelHandle` (`eventfd` + `wait_readable(fd, timeout_ms)`) in `crates/greencam-io/src/linux/cancel.rs`, device enumeration (`V4L2_CAP_DEVICE_CAPS` check excluding UVC metadata nodes + `bus_info` matching) in `crates/greencam-io/src/linux/mod.rs`, and `errno_to_host_error()` mapping `EACCES`/`EPERM` (exact `01` §6 string), `EBUSY`, and `ENODEV`/`EIO`.
* **Acceptance criteria:**
  * [ ] Compile-time assertions verify `v4l2_sys` struct sizes match `<linux/videodev2.h>`.
  * [ ] Unit tests verify `V4L2_CAP_DEVICE_CAPS` filtering excludes `V4L2_CAP_META_CAPTURE` sibling nodes, `errno_to_host_error` maps `EACCES`, `EPERM`, `EBUSY`, `ENODEV`, `ENOENT`, `EIO` (never leaking raw `std::io::Error`), and `CancelHandle::trigger()` wakes `wait_readable()` immediately on another thread without spinning.
  * [ ] `unsafe_code` stays `deny` everywhere outside `v4l2_sys.rs`.
* **Verification:**
  * [ ] `cargo test -p greencam-io cancel`
  * [ ] `cargo test -p greencam-io v4l2_sys`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-io/src/linux/v4l2_sys.rs`, `crates/greencam-io/src/linux/cancel.rs`, `crates/greencam-io/src/linux/mod.rs`
* **Estimated scope:** M (3 files)

#### Task 4: Implement `GpuContext`, `UnpackUniforms`, and shared WGSL `unpack.wgsl` in `greencam-gpu`

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `GpuContext::new_headless()`, `UnpackInputFormat`, `UnpackUniforms` (32-byte little-endian serializer), and the shared WGSL compute module `crates/greencam-gpu/src/ingest/shaders/unpack.wgsl` (4 entry points: `unpack_yuyv`, `unpack_nv12`, `unpack_planar_yuv` for 4:2:0/4:2:2/4:4:4, and `swizzle_rgba`) outputting to `camera_base: texture_storage_2d<rgba8unorm, write>` per [`spec.md`](spec.md) §5.4.
* **Acceptance criteria:**
  * [ ] Zero `unsafe` (`unsafe_code = "forbid"`) and zero `#[cfg(target_os)]` in `greencam-gpu`.
  * [ ] Headless `wgpu` tests verify pixel accuracy (within `±1` LSB rounding) against a CPU reference for `Yuyv`, `Nv12`, `PlanarYuv420`, `PlanarYuv422`, and `Bgra8Unorm` across `Limited` + `Bt709`, `Limited` + `Bt601`, `Full` + `Bt709`, odd dimensions (`NV12` odd height), and non-4-byte-aligned `bytesperline` strides.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-gpu/src/lib.rs`, `crates/greencam-gpu/src/ingest/mod.rs`, `crates/greencam-gpu/src/ingest/shaders/unpack.wgsl`
* **Estimated scope:** M (3 files)

#### Checkpoint 2: Capture Building Blocks & Shaders Verified (after Tasks 2–4)

* [ ] `cargo fmt --all -- --check` passes
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes
* [ ] `cargo test --workspace` passes (negotiation, `eventfd` cancellation, and headless WGSL shader pixel tests green)

---

### Phase 3: V4L2 Capture State Machine & 3-Slot GPU Staging Ring (Parallel Wave B)

#### Task 5: Implement `MjpgDecoder` (`tjDecompressToYUV2`) and `V4l2Capture` (`impl Capture`)

* **Commit prefix:** `feat(io):`
* **Description:** Implement `MjpgDecoder` in `crates/greencam-io/src/linux/mjpg.rs` calling `turbojpeg::Decompressor::decompress_to_yuv` (`tjDecompressToYUV2`, `align = 1`) directly into `&mut [u8]` with zero per-frame allocations. Implement `V4l2Backend` seam trait and `V4l2Capture` (`impl greencam_core::Capture`) in `crates/greencam-io/src/linux/capture.rs` supporting `bus_info` selection, clean stream teardown on repeated `open()`, `catch_unwind` at every trait entry (§9.1 rule 4), `permission()` pre-open probe, 4-buffer `mmap` ring, latest-frame-wins draining in non-blocking `poll()`, `wait_for_frame()` delegating to `CancelHandle::wait_readable()`, monotonic `pts_ns` + `FrameSeq`, and `CaptureDiagnostics`.
* **Acceptance criteria:**
  * [ ] Unit tests with `MockV4l2Device` prove: `bus_info` matching selects the right `/dev/videoN` node even if indices reorder; repeated `open()` tears down the prior stream cleanly; `poll()` drains 4 queued frames without blocking and copies only the newest; `poll()` returns `Ok(None)` when empty and `Err(HostError::DeviceLost)` on `ENODEV`.
  * [ ] Real JPEG test vector (in-memory encoded or fixture bytes) decodes via `MjpgDecoder` into `PlanarYuv420`/`PlanarYuv422` inside a pre-allocated buffer with zero allocation growth (`countme`) and corrupt JPEG bytes return `Ok(None)` without panicking.
* **Verification:**
  * [ ] `cargo test -p greencam-io`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Tasks 2, 3
* **Files touched:** `crates/greencam-io/src/linux/mjpg.rs`, `crates/greencam-io/src/linux/capture.rs`, `crates/greencam-io/src/linux/mod.rs`, `crates/greencam-io/src/lib.rs`
* **Estimated scope:** M (4 files)

#### Task 6: Implement 3-slot `IngestStagingRing` (`MAP_WRITE | COPY_SRC`) in `greencam-gpu`

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `IngestStagingRing` in `crates/greencam-gpu/src/ingest/ring.rs` pairing `greencam_core::IngestRing` with Render-private `[SlotMapPhase; 3]` (`Unmapped | MapPending | Mapped`), 3 `MAP_WRITE | COPY_SRC` `wgpu::Buffer` slots, 1 pre-allocated cached-RAM scratch `Vec<u8>` flushed via `wgpu 31` `BufferViewMut::slice(0..len).copy_from_slice(...)`, 4-byte `COPY_BUFFER_ALIGNMENT` rounding on buffers and copies, `take()` + drop of `BufferViewMut` before `unmap()`, 1 GPU-only `STORAGE | COPY_DST` ingest buffer, and `IngestPipeline::ingest_latest()` encoding `copy_buffer_to_buffer` + WGSL unpack into `camera_base` in one `CommandEncoder` and one `Queue::submit` (`AM-29`).
* **Acceptance criteria:**
  * [ ] Headless test in `crates/greencam-gpu/tests/ingest_unpack_tests.rs` runs 300 steady-state frames (`MockCapture` / synthetic YUV + `IngestStagingRing` + WGSL unpack) and asserts zero steady-state allocation growth via `countme` and zero `wgpu::Buffer` recreation.
  * [ ] Multi-thread producer/consumer test proves Capture filling `Writable` slots and Render unmapping/submitting `Filled` slots follow `IngestRing` latest-frame-wins without panicking on `BufferViewMut` / `unmap()`.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 4
* **Files touched:** `crates/greencam-gpu/src/ingest/ring.rs`, `crates/greencam-gpu/src/ingest/mod.rs`, `crates/greencam-gpu/tests/ingest_unpack_tests.rs`
* **Estimated scope:** M (3 files)

#### Checkpoint 3: End-to-End Headless Capture → GPU Unpack Verified (after Tasks 5–6)

* [ ] `cargo fmt --all -- --check` passes
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes
* [ ] `cargo test --workspace` passes

---

### Phase 4: Integration, Hardware Test, Criterion Baseline & M1 Gates

#### Task 7: Add cross-crate integration tests and `#[ignore]` `capture_v4l2_1080p60`

* **Commit prefix:** `test(io):`
* **Description:** Add `crates/greencam-io/tests/capture_v4l2_1080p60.rs` containing: (a) non-ignored headless end-to-end tests driving `MockCapture` and synthetic `MjpgDecoder` output into `greencam_gpu::ingest::IngestPipeline` (verifying `Yuyv`, `Nv12`, and `Mjpg` → `PlanarYuv420`/`422` unpack into `camera_base`), and (b) `#[ignore]` hardware test `capture_v4l2_1080p60` (with exact setup command comment) running 300 real V4L2 frames (`raw YUV` and/or `MJPG` per camera capability), printing `CaptureDiagnostics` decode mode, verifying `bus_info` lookup and `CancelHandle` shutdown, and printing `StageHistogram` median & p95 (`StageId::Capture`, `StageId::Unpack`).
* **Acceptance criteria:**
  * [ ] Non-ignored integration tests pass headlessly under `cargo test --workspace`.
  * [ ] `capture_v4l2_1080p60` compiles cleanly under `--all-targets --all-features`, carries `#[ignore]` with exact setup instructions in its doc comment, and passes when run against a real Linux webcam (or documents lack of camera hardware explicitly).
* **Verification:**
  * [ ] `cargo test -p greencam-io --all-features --test capture_v4l2_1080p60`
  * [ ] `cargo test -p greencam-io --all-features --test capture_v4l2_1080p60 -- --ignored --nocapture` *(on Linux hardware with `/dev/videoN`)*
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Tasks 5, 6
* **Files touched:** `crates/greencam-io/tests/capture_v4l2_1080p60.rs`
* **Estimated scope:** S (1 file)

#### Task 8: Implement criterion benches (`unpack_1080p`, `capture_ingest_1080p`), record baseline, and run M1 exit gates

* **Commit prefix:** `perf(gpu,io):`
* **Description:** Add `crates/greencam-gpu/benches/unpack_1080p.rs` (`04` §11) and `crates/greencam-io/benches/capture_ingest_1080p.rs` (`06` §3–§4) measuring 1080p `Yuyv`, `Nv12`, and `Mjpg` (`tjDecompressToYUV2` planar decode + 3-slot staging upload + WGSL unpack) reporting **median and p95**. Run `cargo bench` to record the initial M1 baseline, confirm §8.2.1 (`~0.1 ms` WGSL unpack), and run every `AGENTS.md` local gate.
* **Acceptance criteria:**
  * [ ] `cargo bench -p greencam-gpu --bench unpack_1080p` completes and records median & p95 for `Yuyv`, `Nv12`, and `PlanarYuv420`/`422` unpack at 1920×1080.
  * [ ] `cargo bench -p greencam-io --bench capture_ingest_1080p` completes and records median & p95 for raw YUV staging+unpack (target ≤ 1.5 ms) and MJPG planar decode+staging+unpack (proposed ≤ 5.0 ms).
  * [ ] All local gates in §6 exit `0`.
* **Verification:**
  * [ ] `cargo fmt --all -- --check`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `cargo test --workspace`
  * [ ] `cargo bench -p greencam-gpu --bench unpack_1080p`
  * [ ] `cargo bench -p greencam-io --all-features --bench capture_ingest_1080p`
  * [ ] `python3 scripts/check-docs.py`
  * [ ] `rayloc scan --staged`
* **Dependencies:** Task 7
* **Files touched:** `crates/greencam-gpu/benches/unpack_1080p.rs`, `crates/greencam-io/benches/capture_ingest_1080p.rs`, `crates/greencam-gpu/Cargo.toml`, `crates/greencam-io/Cargo.toml`
* **Estimated scope:** S (4 files)

---

## 5. Risks & Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| `turbojpeg` crate fails build if `nasm` is absent or Ubuntu `apt` only ships `libturbojpeg` 2.1.5 | High | Set `default-features = false, features = ["pkg-config", "cmake"]` (no `require-simd`, so missing `nasm` never fails locally), install `cmake`/`nasm` in CI, and allow `TURBOJPEG_SOURCE=pkg-config` where system `libturbojpeg >= 3.0` exists (§8.2.9) |
| `v4l2_sys.rs` `#[repr(C)]` struct layout mismatch across `x86_64` / `aarch64` | High | Include compile-time `size_of` / `offset_of!` assertions verified against `<linux/videodev2.h>` in Task 3 and test on real `/dev/videoN` in Task 7 |
| `wgpu 31` `BufferViewMut` lacks `DerefMut<Target = [u8]>` & `claim_unmapped()` is read-only | High | Fill pre-allocated cached-RAM scratch `Vec<u8>` via `Capture::poll(&mut scratch)`, copy linearly via `BufferViewMut::slice(0..len).copy_from_slice(...)`, track Render-private `SlotMapPhase::MapPending` per slot to prevent double `map_async`, and explicitly `take()` + drop `BufferViewMut` before `buffer.unmap()` |
| Linux UVC webcams expose sibling `V4L2_CAP_META_CAPTURE` nodes (`/dev/video1`) and return `bytesperline == 0` for `MJPG` | High | Check `cap.device_caps` when `V4L2_CAP_DEVICE_CAPS` is set (Task 3) and validate `sizeimage > 0` instead of `bytesperline` for compressed `Mjpg` (Task 2) |
| Odd test frame sizes violate WebGPU 4-byte `COPY_BUFFER_ALIGNMENT` | Med | Round staging buffer capacity, `gpu_ingest_buf` capacity, and `copy_buffer_to_buffer` byte counts up to multiples of `4` (Task 6) |
| USB2 webcam advertises `1080p @ 5 fps` raw `Yuyv` alongside `1080p @ 30/60 fps` `Mjpg` | Med | `negotiate.rs` FPS-tier ranking prefers `>= 30 fps` modes before `< 30 fps` raw modes when `req.fps >= 30` (AM-14) |
| Headless CI/sandbox host lacks `/dev/video*` or hardware GPU adapter | Med | `capture_v4l2_1080p60` is `#[ignore]` per `AGENTS.md`; all unit & integration tests run via `MockV4l2Device` + `wgpu` fallback adapter, and any unrun hardware gate is explicitly reported as a gap |

---

## 6. Final M1 Exit-Gate Checklist

Before opening the M1 PR, the implementing agent must run and paste output for every gate (plus the
`AGENTS.md` new-dependency PR note for `nix`, `libc`, `turbojpeg`, `wgpu`, `criterion`):

* [ ] `cargo fmt --all -- --check` → exit `0`
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` → exit `0`
* [ ] `cargo test --workspace` (including `cfg_scan_only_greencam_io`, negotiation/cancel/MJPG tests, and headless `wgpu` unpack/zero-alloc tests) → exit `0`
* [ ] `cargo bench -p greencam-gpu --bench unpack_1080p` and `cargo bench -p greencam-io --all-features --bench capture_ingest_1080p` → baseline median & p95 recorded (`§8.2.1` ~0.1 ms unpack + MJPG planar decode+upload measured)
* [ ] `cargo test -p greencam-io --all-features --test capture_v4l2_1080p60 -- --ignored --nocapture` → run on Linux webcam hardware (or explicitly reported as an unrun hardware gap if no camera is attached)
* [ ] `python3 scripts/check-docs.py` → exit `0`
* [ ] `rayloc scan --staged` → exit `0`
