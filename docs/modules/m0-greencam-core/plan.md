---
type: plan
summary: Dependency-ordered TDD implementation plan, atomic tasks, parallelization map, and exit gates for M0 (greencam-core)
status: approved
date: 2026-12-17
---

# Implementation Plan: M0 — `greencam-core`

**Spec:** [`spec.md`](spec.md) · **Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 · **Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

This plan breaks M0 (`greencam-core`) into **10 atomic, buildable tasks** ordered bottom-up by
dependency. Each task touches 1–3 files, follows TDD (write failing tests → implement minimum code
under `ponytail` → refactor), and maps to **one Conventional Commit** that passes `cargo fmt`,
`cargo clippy -D warnings`, and `cargo test --workspace`.

**Readiness:** All M0 design decisions in [`spec.md`](spec.md) §11 are approved (`PermissionState`
variants, `greencam_core::mock` with fixed synthetic image data, and Option A `countme = "3.0.1"` +
buffer capacity invariance). Downstream agents can execute Tasks 1–10 directly.

---

## 2. Architecture Decisions

1. **Zero runtime dependencies in `greencam-core`:** every mailbox (`SinkMailbox`, `IngestRing`,
   `ModelInputRing`, `TripleMailbox<T>`) and the metrics ring (`StageTimingRing`) use pure `std::sync::atomic`
   under `#![forbid(unsafe_code)]`. Only `countme = "3.0.1"` is added, strictly under `[dev-dependencies]` (AM-7).
2. **Slot-index state machines for GPU-blind rings:** because `greencam-core` never names `wgpu::Buffer`,
   `SinkMailbox`, `IngestRing`, and `ModelInputRing` own atomic slot-index transitions (`usize`); `greencam-gpu`
   (M2+) binds them to pre-allocated `wgpu::Buffer` arrays, while M0 `mock_loop_300_frames` binds them to
   pre-allocated byte buffers.
3. **Pure-Rust `mock` module in core at M0:** keeps `crates/` strictly matching `[workspace] members`
   (no premature `crates/greencam-io/` directory before M1); `greencam-io::mock` re-exports it at M1.
4. **Canonical §5 constants track `06-roadmap.md` verbatim:** integer nanoseconds/bytes/slots in
   `budget.rs` with compile-time arithmetic assertions; no gate numbers are invented here (AM-11).

---

## 3. Dependency Graph & Parallelization Map

```text
Task 1 (Workspace MSRV 1.92 + Cargo.toml + dev-dep countme)
   │
   ▼
Task 2 (frame.rs + budget.rs — FrameSeq, YuvColorSpace, 256 B align, §5 constants)
   │
   ├──► Task 3 (seam.rs — Capture, Output, CapturedMeta, OutputFrame, SinkState, HostError, PermissionState)
   ├──► Task 4 (inference.rs — VisionModel, ModelOutput, TrackingFrame, EpName, PipelineError)
   ├──► Task 5 (abi.rs — FrameContext, UpdateResult + compile-time size/align asserts)
   ├──► Task 7 (mailbox.rs — SinkMailbox, IngestRing, ModelInputRing, TripleMailbox<T>)
   └──► Task 8 (metrics.rs — StageId, StageTimingRing, StageHistogram median/p95)
          │
          ├── (after Tasks 4 & 5) ──► Task 6 (layer.rs — Presets, MatteEdge, LayerInstance, PipelineConfig)
          │
          └── (after Tasks 3, 6, 7, 8) ──► Task 9 (mock.rs + mock_loop_300_frames.rs)
                                              │
                                              ▼
                                          Task 10 (cfg_and_abi_gates.rs + MSRV 1.92 dependency-ladder re-check)
```

### Multi-agent / parallel execution guide

* **Sequential foundation:** Tasks **1 → 2** must land first (establishes MSRV 1.92, `frame.rs`, and `budget.rs`).
* **Parallel wave A (after Task 2):** up to 4 agents can implement **Task 3 (`seam.rs`)**, **Task 4 (`inference.rs`)**, **Task 7 (`mailbox.rs`)**, and **Task 8 (`metrics.rs`)** in parallel (disjoint files; wire `mod` + `pub use` in `lib.rs` on integration).
* **Parallel wave B (after Task 4):** **Task 5 (`abi.rs`)** (needs `PipelineError` from Task 4) and then **Task 6 (`layer.rs`)** (needs `CapabilityId` from Task 4).
* **Sequential integration:** **Task 9** (`mock.rs` + `mock_loop_300_frames.rs`) → **Task 10** (`cfg_and_abi_gates.rs` + dependency-ladder re-check + full M0 verification gates).

---

## 4. Ordered Task Breakdown

### Phase 1: Workspace Skeleton, Frame Vocabulary & §5 Constants

#### Task 1: Bump workspace MSRV to 1.92 and wire `countme` dev-dependency

* **Commit prefix:** `chore(core):`
* **Description:** Update workspace root `rust-version` from `"1.88"` to `"1.92"` (AM-32), confirm `[workspace] members = ["crates/greencam-core"]` and `[workspace.lints.rust] unsafe_code = "forbid"`, and add `countme = "3.0.1"` strictly under `[dev-dependencies]` of `crates/greencam-core/Cargo.toml` (keeping `[dependencies]` empty).
* **Acceptance criteria:**
  * [ ] Root [`../../../Cargo.toml`](../../../Cargo.toml) declares `rust-version = "1.92"` and no extra workspace members.
  * [ ] `crates/greencam-core/Cargo.toml` has zero runtime `[dependencies]` and `countme = "3.0.1"` under `[dev-dependencies]`.
  * [ ] `Cargo.lock` updates cleanly and existing `greencam-core` tests pass.
* **Verification:**
  * [ ] `cargo fmt --all -- --check`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `cargo test --workspace`
* **Dependencies:** None
* **Files touched:** `Cargo.toml`, `crates/greencam-core/Cargo.toml`, `Cargo.lock`
* **Estimated scope:** S (3 files)

#### Task 2: Extract `frame.rs` (`FrameSeq`, `YuvColorSpace`, 256 B align) and add `budget.rs` (§5 constants)

* **Commit prefix:** `feat(core):`
* **Description:** Move `FrameFormat` and `FrameLayout` (and their existing 4 unit tests) from `lib.rs` into `frame.rs` with flat `pub use` re-exports in `lib.rs`. Add `FrameSeq`, `YuvRange`, `YuvMatrix`, `YuvColorSpace` (`for_raw_yuv`, `for_mjpeg_jfif`), and `FrameLayout::{aligned_row_bytes, is_wgpu_row_aligned, is_empty}` per [`spec.md`](spec.md) §5.1. Add `budget.rs` containing every canonical §5 constant and compile-time arithmetic assertion per [`spec.md`](spec.md) §5.6.
* **Acceptance criteria:**
  * [ ] All existing `FrameLayout` tests pass unchanged; new unit tests cover `FrameSeq::next` wrapping, `aligned_row_bytes(256)` on odd/even widths, and `YuvColorSpace` HD (≥720p BT.709) vs. SD (<720p BT.601) and raw (`Limited`) vs. MJPEG (`Full`).
  * [ ] Every constant listed in [`spec.md`](spec.md) §5.6 compiles in `greencam_core::budget` with compile-time assertions verifying exact values against design doc §5 and `06-roadmap.md` §2.
  * [ ] Zero `unsafe` code and zero clippy warnings.
* **Verification:**
  * [ ] `cargo test -p greencam-core frame budget`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-core/src/lib.rs`, `crates/greencam-core/src/frame.rs`, `crates/greencam-core/src/budget.rs`
* **Estimated scope:** M (3 files)

#### Checkpoint 1: Foundation (after Tasks 1–2)

* [ ] `cargo fmt --all -- --check` passes
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes
* [ ] `cargo test --workspace` passes
* [ ] Workspace MSRV is `1.92` and `frame`/`budget` are re-exported cleanly

---

### Phase 2: Plane Boundary Contracts & Control-Plane ABI

#### Task 3: Implement host I/O seam contracts in `seam.rs`

* **Commit prefix:** `feat(core):`
* **Description:** Implement `CaptureReq`, `CapturedMeta`, `OutputFrame<'a>`, `SinkKind`, `DeniedBy`, `SinkState` (exact 7 names), `HostError` (exact 7 names), `PermissionState` (M0-settled variants), `Capture` trait, `Output` trait, `Display`/`Error` impls, and `From<HostError> for SinkState` mapping `BackendMismatch → NeedsSystemInstall` per [`spec.md`](spec.md) §5.2.
* **Acceptance criteria:**
  * [ ] `SinkState` has exactly 7 variants; `HostError` has exactly 7 variants and carries no `std::io::Error`.
  * [ ] Unit tests verify `From<HostError> for SinkState` for all 7 variants (specifically `BackendMismatch → NeedsSystemInstall`), `Send` trait bounds on `Capture`/`Output`, and zero allocation for static `Cow::Borrowed` remediation strings.
  * [ ] Re-exported from `crates/greencam-core/src/lib.rs`.
* **Verification:**
  * [ ] `cargo test -p greencam-core seam`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 2
* **Files touched:** `crates/greencam-core/src/seam.rs`, `crates/greencam-core/src/lib.rs`
* **Estimated scope:** S (2 files)

#### Task 4: Implement demand-driven AI contracts in `inference.rs`

* **Commit prefix:** `feat(core):`
* **Description:** Implement `CapabilityId`, `EpName` (exact 7 names + `PREFERENCE_CHAIN` in AM-28 order), `PipelineError` (exact 6 names + `Display`/`Error`), `DType`, `TensorSpec`, `Handedness`, `Landmark3D`, `HandLandmarks` (`#[repr(C)]`), `GestureFlags` (`#[repr(transparent)]` bitmask helpers), `ModelOutput`, `TrackingFrame`, and `VisionModel` trait per [`spec.md`](spec.md) §5.3.
* **Acceptance criteria:**
  * [ ] Compile-time size assertions pass for `Landmark3D` (12 B), `HandLandmarks` (260 B), and `GestureFlags` (4 B).
  * [ ] Unit tests verify `EpName::PREFERENCE_CHAIN` order (`TensorRt → Cuda → CoreMl → DirectMl → OpenVino → Xnnpack → Cpu`), `GestureFlags` bitwise helpers (`PALM_HOLD | PALM_OPEN`), and `PipelineError` formatting across all 6 variants.
  * [ ] Re-exported from `crates/greencam-core/src/lib.rs`.
* **Verification:**
  * [ ] `cargo test -p greencam-core inference`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 2
* **Files touched:** `crates/greencam-core/src/inference.rs`, `crates/greencam-core/src/lib.rs`
* **Estimated scope:** S (2 files)

#### Task 5: Implement two-tier plugin ABI headers in `abi.rs`

* **Commit prefix:** `feat(core):`
* **Description:** Implement `HOST_API_VERSION`, `UPDATE_RESULT_MAGIC`, `MAX_UNIFORM_BYTES` (65,536 B), `#[repr(C)] FrameContext`, `#[repr(C)] UpdateResult`, compile-time `size_of`/`align_of` assertions (24 B / 8 B and 12 B / 4 B), and `UpdateResult::validate()` per [`spec.md`](spec.md) §5.4.
* **Acceptance criteria:**
  * [ ] Compile-time assertions verify `size_of::<FrameContext>() == 24`, `align_of::<FrameContext>() == 8`, `size_of::<UpdateResult>() == 12`, `align_of::<UpdateResult>() == 4`.
  * [ ] Unit tests verify `UpdateResult::validate()`: valid `active == 0` returns `Ok(false)` (pass skip), valid `active == 1` with `uniform_len == 65_536` returns `Ok(true)`, while bad magic, mismatched `abi_version`, or `uniform_len == 65_537` return `Err(PipelineError::PluginTrapped(_))`.
  * [ ] Re-exported from `crates/greencam-core/src/lib.rs`.
* **Verification:**
  * [ ] `cargo test -p greencam-core abi`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 4
* **Files touched:** `crates/greencam-core/src/abi.rs`, `crates/greencam-core/src/lib.rs`
* **Estimated scope:** S (2 files)

#### Task 6: Implement composable layer stack & `PipelineConfig` in `layer.rs`

* **Commit prefix:** `feat(core):`
* **Description:** Implement `OutputPreset` (`P360 | P720 | P1080`), `ModelInputPreset` (`M256 | M512`), `AspectMode`, `LayerScope`, `BlendMode`, `PassScale`, `#[repr(C)] MatteEdge` (8 B assert + `clamped` + `MatteEdgeBand`), `ParamValue`, `LayerKind`, `LayerInstance`, and `PipelineConfig` (`is_passthrough`, `requires_capability`) per [`spec.md`](spec.md) §5.5.
* **Acceptance criteria:**
  * [ ] Compile-time assertion confirms `size_of::<MatteEdge>() == 8`; unit tests verify `MatteEdge::clamped` (including `NaN` and `> 32`) and all 4 feather bands (`0`, `1..=4`, `5..=12`, `13..=32`).
  * [ ] Unit tests verify `OutputPreset::dimensions()`, `ModelInputPreset::rgb8_byte_len()` (`196_608` / `786_432`), `PipelineConfig::is_passthrough()` (true when all layers disabled), and `requires_capability()` (false when only disabled layers declare a capability, true when ≥1 enabled layer declares it).
  * [ ] Unit test verifies multiple `LayerInstance`s sharing the same `plugin_id` with distinct `instance_id`s and independent params (AM-35).
* **Verification:**
  * [ ] `cargo test -p greencam-core layer`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 4
* **Files touched:** `crates/greencam-core/src/layer.rs`, `crates/greencam-core/src/lib.rs`
* **Estimated scope:** S (2 files)

#### Checkpoint 2: All Static Contracts Compiled (after Tasks 3–6)

* [ ] `cargo fmt --all -- --check` passes
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes
* [ ] `cargo test --workspace` passes
* [ ] All frozen types, traits, and `#[repr(C)]` compile-time size assertions are live in `greencam-core`

---

### Phase 3: Lock-Free Mailboxes & Zero-Allocation Metrics

#### Task 7: Implement lock-free `SinkMailbox`, `IngestRing`, `ModelInputRing`, and `TripleMailbox<T>` in `mailbox.rs`

* **Commit prefix:** `feat(core):`
* **Description:** Implement the four zero-`unsafe`, zero-dependency lock-free concurrency primitives specified in [`spec.md`](spec.md) §5.7 using `std::sync::atomic` (`AtomicU32` / `AtomicU8`). Ensure strict *published* vs. *acquired* separation in `SinkMailbox` (AM-26, AM-29), latest-frame-wins overwrite in `IngestRing`, skip-on-full in `ModelInputRing`, and in-place slot reuse in `TripleMailbox<T>`.
* **Acceptance criteria:**
  * [ ] `SinkMailbox` unit + multi-thread tests prove: holding 1 `Acquired` slot indefinitely never blocks or deadlocks producer publishing across the remaining 3 slots, never reclaims an `Acquired` slot, and returns every displaced `Published` or `Released` slot to the Render Thread for `unmap()`.
  * [ ] `IngestRing` tests prove latest-frame-wins (pushing 10 frames without polling delivers only frame 10 with zero blocking).
  * [ ] `ModelInputRing` tests prove skip-on-full (`try_claim_free()` returns `None` when both slots are busy).
  * [ ] `TripleMailbox<Vec<u8>>` multi-thread test transfers ≥ 1,000 updates with zero reallocation (`capacity()` unchanged across all 3 pre-allocated slots).
* **Verification:**
  * [ ] `cargo test -p greencam-core mailbox`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 2
* **Files touched:** `crates/greencam-core/src/mailbox.rs`, `crates/greencam-core/src/lib.rs`
* **Estimated scope:** M (2 files)

#### Task 8: Implement `StageId`, `StageTimingRing`, and zero-allocation `StageHistogram` in `metrics.rs`

* **Commit prefix:** `feat(core):`
* **Description:** Implement `StageId` (all 8 stages from `06-roadmap.md` §4), `StageTimingRing` (lock-free SPSC `[AtomicU32; 512]`), and `StageHistogram` (fixed 1,024-bucket zero-allocation fold computing `median_ns` and `p95_ns`) per [`spec.md`](spec.md) §5.8.
* **Acceptance criteria:**
  * [ ] Unit tests verify `StageId::COUNT == 8` and exact bucket/percentile accuracy on known distributions (uniform, bimodal, outlier-heavy p95, overflow > 125 ms, empty histogram returns `None`).
  * [ ] Multi-thread producer/consumer test pushes 2,000 samples into `StageTimingRing` without blocking or losing memory safety, then folds into `StageHistogram`.
  * [ ] Zero heap allocations inside `push`, `record_ns`, `drain_into`, and `summary`.
* **Verification:**
  * [ ] `cargo test -p greencam-core metrics`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 2
* **Files touched:** `crates/greencam-core/src/metrics.rs`, `crates/greencam-core/src/lib.rs`
* **Estimated scope:** S (2 files)

#### Checkpoint 3: Concurrency & Metrics Verified (after Tasks 7–8)

* [ ] `cargo fmt --all -- --check` passes
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes
* [ ] `cargo test --workspace` passes (including multi-thread mailbox stress tests)

---

### Phase 4: Headless Mock Backend & M0 Exit Gates

#### Task 9: Implement `mock.rs` (`MockCapture`, `MockOutput`) and M0 exit test `mock_loop_300_frames`

* **Commit prefix:** `feat(core):`
* **Description:** Implement `MockCapture` (pre-allocated fixed synthetic `Rgba8Unorm` image + pushed latest-frame-wins mode) and `MockOutput` in `crates/greencam-core/src/mock.rs` per [`spec.md`](spec.md) §5.9. Add the named M0 exit integration test `crates/greencam-core/tests/mock_loop_300_frames.rs` exercising a complete 300-frame headless pipeline (`MockCapture → IngestRing → mock composite + PipelineConfig → SinkMailbox → MockOutput` + `StageTimingRing`), asserting zero steady-state allocation growth via `countme` and buffer capacity invariance, plus a stalled-consumer test over 300 frames.
* **Acceptance criteria:**
  * [ ] `MockCapture` unit tests verify non-blocking `poll()`, latest-frame-wins (feeding N frames returns only the latest), `PermissionState` query before `open()`, and injectable `HostError` fault states.
  * [ ] `MockOutput` unit tests verify `SinkKind`, `SinkState`, and zero-allocation `submit()`.
  * [ ] `cargo test -p greencam-core --test mock_loop_300_frames` passes: 300 steady-state frames complete with `countme` allocation growth == `0`, zero staging buffer reallocations, valid `StageSummary` median/p95 folded (labelled non-gate), and stalled-sink non-deadlock verified.
* **Verification:**
  * [ ] `cargo test -p greencam-core mock`
  * [ ] `cargo test -p greencam-core --test mock_loop_300_frames -- --nocapture`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Tasks 3, 6, 7, 8
* **Files touched:** `crates/greencam-core/src/mock.rs`, `crates/greencam-core/src/lib.rs`, `crates/greencam-core/tests/mock_loop_300_frames.rs`
* **Estimated scope:** M (3 files)

#### Task 10: Add `cfg_and_abi_gates.rs` and run MSRV 1.92 dependency-ladder re-check + full M0 verification

* **Commit prefix:** `test(core):`
* **Description:** Add `crates/greencam-core/tests/cfg_and_abi_gates.rs` implementing the `cfg_scan_only_greencam_io` source-scan gate (prepares spike 9.7-4, scanning `crates/` outside `crates/greencam-io/` for `cfg(target_os`) plus public ABI & §5 constant regression tests. Run the out-of-tree MSRV 1.92 dependency-ladder re-check (`ort = "=2.0.0-rc.15"`, `egui = "0.35"`, `wasmi`, `countme = "3.0.1"`) in a temporary directory outside the repo and record verified versions/licenses for the M0 PR description. Run all AGENTS.md local gates.
* **Acceptance criteria:**
  * [ ] `cfg_scan_only_greencam_io` passes on the workspace and includes a self-test proving a synthetic `#[cfg(target_os = "linux")]` string is detected by the scanner helper.
  * [ ] Out-of-tree MSRV 1.92 check succeeds for `ort = "=2.0.0-rc.15"`, `egui = "0.35"`, `wasmi`, and `countme = "3.0.1"` without modifying workspace `Cargo.toml` or `Cargo.lock`.
  * [ ] All local gates in §6 pass with exit code `0`.
* **Verification:**
  * [ ] `cargo fmt --all -- --check`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `cargo test --workspace`
  * [ ] `python3 scripts/check-docs.py`
  * [ ] `rayloc scan --staged`
* **Dependencies:** Task 9
* **Files touched:** `crates/greencam-core/tests/cfg_and_abi_gates.rs`
* **Estimated scope:** S (1 file)

---

## 5. Risks & Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| Subtle CAS race or ABA bug in packed `AtomicU32` `SinkMailbox` / `IngestRing` | High | Include explicit generation bits in the packed word, test every single-thread state transition exhaustively, and run multi-thread stress tests (10,000+ iterations) in Task 7 |
| Downstream agent mistakes `countme` for a `GlobalAlloc` wrapper and tries adding `unsafe` | Med | [`spec.md`](spec.md) §7 explicitly documents `countme::Count<T>` + `unsafe_code = "forbid"`; Task 9 specifies exact `countme` + capacity-invariance checks |
| Downstream agent creates `crates/greencam-io/` prematurely for `MockCapture` | Med | [`spec.md`](spec.md) §1 & §4 and Task 9 pin `MockCapture` in `greencam_core::mock` at M0 and defer `crates/greencam-io/` creation to M1 |
| Synthetic M0 headless timings cited as a baseline | Low | `mock_loop_300_frames` prints `"non-gate (M0 synthetic)"`; M0 PR reports zero perf baseline per `06-roadmap.md` §4 |
| `ort = "=2.0.0-rc.15"` / `egui = "0.35"` / `wasmi` MSRV drift in crates.io | Med | Task 10 runs out-of-tree dependency-ladder re-check against Rust 1.92 before M0 closes so any pin surprise surfaces before M1 |

---

## 6. Final M0 Exit-Gate Checklist

Before opening the M0 PR, the implementing agent must run and paste output for every gate:

* [ ] `cargo fmt --all -- --check` → exit `0`
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` → exit `0`
* [ ] `cargo test --workspace` (incl. `mock_loop_300_frames` and `cfg_and_abi_gates`) → exit `0`
* [ ] `python3 scripts/check-docs.py` → exit `0`
* [ ] `rayloc scan --staged` → exit `0`
* [ ] Out-of-tree MSRV 1.92 dependency-ladder re-check (`ort = "=2.0.0-rc.15"`, `egui = "0.35"`, `wasmi`, `countme = "3.0.1"`) recorded in PR description
* [ ] `cargo bench` explicitly reported as **not run — no baseline until M1** (`06-roadmap.md` §4; `AGENTS.md`: unrun gate is reported, never hidden)
