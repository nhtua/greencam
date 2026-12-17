---
type: plan
summary: Dependency-ordered TDD implementation plan, atomic tasks, parallelization map, and exit gates for M3 (Linux virtual camera output and visual QA)
status: approved
date: 2026-12-17
---

# Implementation Plan: M3 — Linux Virtual Camera Output & Visual QA

**Spec:** [`spec.md`](spec.md) · **Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 · **Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

This plan breaks M3 (`greencam-gpu::output` pack/readback + `greencam-io` Linux `v4l2loopback` &
PipeWire sinks + visual QA & framework system gate) into **10 atomic, buildable tasks** ordered
bottom-up by dependency. Each task touches 1–5 files, follows TDD (red → green → refactor under
`ponytail`), and maps to **one Conventional Commit** passing `cargo fmt`, `cargo clippy -D warnings`,
and `cargo test --workspace`.

---

## 2. Architecture Decisions

1. **Zero `wgpu` in `greencam-io` runtime dependencies (AM-29, `00` §3):** `greencam-gpu::output` owns `PackPipelines`, `pack.wgsl`, the GPU-only `STORAGE | COPY_SRC` scratch buffer, and the 4-slot `MAP_READ | COPY_DST` `OutputReadbackRing` paired with `greencam_core::SinkMailbox`. `OutputReadbackReader` hands zero-copy `OutputFrame<'_>` slices to `Output::submit` on the Output Thread without calling any `wgpu` API.
2. **Exact V4L2 `VIDEO_OUTPUT` mmap semantics:** Unlike `VIDEO_CAPTURE` (where empty buffers are `QBUF`ed before `STREAMON`), `V4L2_BUF_TYPE_VIDEO_OUTPUT` starts with all `REQBUFS` buffers owned by userspace; `submit()` drains completed buffers via non-blocking `DQBUF`, drops cleanly if none are free (zero blocking, zero alloc), copies into `MmapBuffer::as_mut_slice`, `QBUF`s with `pts_ns` timestamp, and calls `STREAMON` on the first queued frame.
3. **CI parity for `sink-pipewire`:** Because `.github/workflows/ci.yml` runs `cargo clippy --locked --all-targets --all-features -- -D warnings`, adding `pipewire = "0.10"` behind `sink-pipewire` updates `ci.yml` in the same task to install `libpipewire-0.3-dev` and `libclang-dev`.
4. **Test-mode frame-stamp echo (`AM-15`):** `pack.wgsl` keeps the row-0 watermark off by default (`flags & 4 == 0`), enabling it only in `latency_glass_to_glass` to measure capture → render → v4l2loopback echo latency in frame periods cleanly.

---

## 3. Dependency Graph & Parallelization Map

```text
Task 1 (io Cargo features sink-v4l2loopback/sink-pipewire + ci.yml PipeWire deps + v4l2_sys OUTPUT extensions)
   │
   ├──► Task 2 (gpu: output/shaders/pack.wgsl + PackUniforms/PackPass + watermark helper + round-trip tests)
   ├──► Task 3 (io: preview.rs PreviewSink + OutputRouter fallback ladder + OutputDiagnostics)
   ├──► Task 4 (io: linux/v4l2_output.rs V4l2LoopbackOutput + V4l2OutputBackend mock seam + sysfs max_buffers)
   └──► Task 5 (io: linux/pipewire_output.rs PipeWireOutput + PipeWireBackend mock seam + pw-v4l2 hint)
          │
          └── (after Task 2) ────────────► Task 6 (gpu: OutputReadbackRing 4-slot MAP_READ + OutputReadbackReader + RenderEngine single-submit wiring)
                                              │
                                              ├── (after Tasks 3, 4, 5, 6) ──► Task 7 (stalled_sink_no_deadlock + latency_glass_to_glass tests)
                                              ├── (after Tasks 4, 6)       ──► Task 8 (system_gate_framework_p95 + sink_v4l2loopback_obs_chrome Spike 9.7-3)
                                              ├── (after Tasks 3, 4, 5, 6) ──► Task 9 (examples/m3_vcam_qa.rs live OBS+Chrome QA runner)
                                              └── (after Task 6)           ──► Task 10 (criterion pack_yuyv/pack_nv12/readback_ring + full M3 exit gates)
```

### Multi-agent / parallel execution guide

* **Sequential foundation:** **Task 1** adds `sink-v4l2loopback` / `sink-pipewire` features, updates `.github/workflows/ci.yml`, and extends `v4l2_sys.rs` with `V4L2_BUF_TYPE_VIDEO_OUTPUT` structs and `MmapBuffer::as_mut_slice`.
* **Parallel wave A (after Task 1):** up to 4 agents can work concurrently on **Task 2 (`greencam-gpu` `pack.wgsl`)**, **Task 3 (`preview.rs` + `OutputRouter`)**, **Task 4 (`v4l2_output.rs`)**, and **Task 5 (`pipewire_output.rs`)** — zero overlapping files!
* **Wave B:** **Task 6 (`OutputReadbackRing` + `RenderEngine` wiring)** runs right after Task 2.
* **Parallel wave C (after Tasks 3–6):** **Task 7 (`stalled_sink_no_deadlock` + `latency_glass_to_glass`)**, **Task 8 (`system_gate_framework_p95` + `sink_v4l2loopback_obs_chrome`)**, **Task 9 (`m3_vcam_qa` CLI runner)**, and **Task 10 (criterion benches + M3 exit gates)** can proceed cleanly (run final full exit gates at Task 10).

---

## 4. Ordered Task Breakdown

### Phase 1: Features, CI Prerequisites & V4L2 Output FFI Extensions

#### Task 1: Add Linux output features, CI PipeWire deps, and `v4l2_sys` OUTPUT extensions

* **Commit prefix:** `chore(io,ci):`
* **Description:** Update `crates/greencam-io/Cargo.toml` to expose `sink-v4l2loopback` (included in `backend-linux`) and optional `sink-pipewire = ["dep:pipewire"]` (`pipewire = "0.10"` under `[target.'cfg(target_os = "linux")'.dependencies]`). Update `.github/workflows/ci.yml` to install `libpipewire-0.3-dev` and `libclang-dev` so `--all-features` clippy/test passes. Extend `crates/greencam-io/src/linux/v4l2_sys.rs` (sole `#[allow(unsafe_code)]` file) with `V4L2_CAP_VIDEO_OUTPUT`, `V4L2_BUF_TYPE_VIDEO_OUTPUT`, `v4l2_outputparm` (with compile-time `size_of` assertion), `v4l2_format::pix()`/`pix_mut()` for OUTPUT, and `MmapBuffer::as_mut_slice(&mut self, len)` with `// SAFETY:`. Add `is_video_output_device()` and `enumerate_output_devices()` in `linux/mod.rs`.
* **Acceptance criteria:**
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes with `sink-pipewire` enabled and zero `unsafe` outside `v4l2_sys.rs`.
  * [ ] Unit tests verify `v4l2_outputparm` ABI size, `is_video_output_device()` honors `V4L2_CAP_DEVICE_CAPS`, and `cfg_scan_only_greencam_io` passes.
* **Verification:**
  * [ ] `cargo test -p greencam-io --all-features v4l2_sys`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** None
* **Files touched:** `crates/greencam-io/Cargo.toml`, `Cargo.lock`, `.github/workflows/ci.yml`, `crates/greencam-io/src/linux/v4l2_sys.rs`, `crates/greencam-io/src/linux/mod.rs`
* **Estimated scope:** M (5 files)

#### Checkpoint 1: Dependencies & V4L2 Output ABI Verified (after Task 1)

* [ ] `Cargo.lock` resolves `pipewire 0.10` cleanly under MSRV `1.92`
* [ ] `cargo test --workspace` passes

---

### Phase 2: GPU Pack Shaders & Linux Output Backends (Parallel Wave A)

#### Task 2: Implement WGSL `pack.wgsl` (`pack_yuyv`, `pack_nv12`) and frame-stamp echo helper in `greencam-gpu`

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `PackUniforms`, `PackPipelines`, `PackPass`, `WatermarkConfig`, and `decode_watermark_seq_yuyv()` in `crates/greencam-gpu/src/output/mod.rs` alongside `crates/greencam-gpu/src/output/shaders/pack.wgsl` (`pack_yuyv`, `pack_nv12_y`, `pack_nv12_uv`) per [`spec.md`](spec.md) §5.1. Read gamma-encoded `Rgba8Unorm` directly (matching M1 `unpack.wgsl` and M2 `TexA`/`TexB` storage) with exact inverse `AM-17`/`AM-33` math (`Limited` `16–235`/`16–240`, `Full` `0–255`; `Bt709`/`Bt601`), 4-byte stride validation (`y_stride % 4 == 0`), driver-negotiated `bytesperline`, and test-only **4 px/bit** (384 px) row-0 `FrameSeq` watermark encoding (disabled by default). Add round-trip pixel tests in `crates/greencam-gpu/tests/output_pack_ring.rs`.
* **Acceptance criteria:**
  * [ ] Headless `wgpu` tests prove `pack_yuyv` and `pack_nv12` round-trip through M1 `unpack_yuyv`/`unpack_nv12` within `±1` LSB across `Limited`+`Bt709`, `Limited`+`Bt601`, `Full`+`Bt709`, and padded driver `bytesperline` > `min_row_bytes`.
  * [ ] Watermark test encodes `FrameSeq(0x0123_4567_89AB_CDEF)` at `P360` and `P1080` and recovers the exact `FrameSeq` via `decode_watermark_seq_yuyv`; watermark disabled leaves row 0 unaltered.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu --test output_pack_ring`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-gpu/src/output/mod.rs`, `crates/greencam-gpu/src/output/shaders/pack.wgsl`, `crates/greencam-gpu/src/lib.rs`, `crates/greencam-gpu/tests/output_pack_ring.rs`
* **Estimated scope:** M (4 files)

#### Task 3: Implement `PreviewSink`, `OutputDiagnostics`, and `OutputRouter` fallback ladder

* **Commit prefix:** `feat(io):`
* **Description:** Implement `PreviewSink` (`impl Output`, `SinkKind::Preview`, zero-alloc `submit()`, immediately `Ready`), `OutputDiagnostics` (recording active sink name, negotiated `FrameLayout` + `bytesperline`, `max_buffers`, PCIe byte ratio, and `pw-v4l2` diagnostic note), and `OutputRouter` implementing the §9.3 degrade ladder (**VirtualCamera → Preview → no output + remediation string**) in `crates/greencam-io/src/preview.rs` and `crates/greencam-io/src/lib.rs`.
* **Acceptance criteria:**
  * [ ] Unit tests prove: (a) VirtualCamera `Ready` + Preview coexist simultaneously; (b) primary `NeedsSystemInstall`, `PermissionDenied`, `DeviceBusy`, `DeviceLost`, and `GpuDeviceLost` each preserve their exact `SinkState`/remediation string while degrading cleanly to `PreviewSink` without panicking; (c) `PreviewSink::submit` allocates zero bytes.
* **Verification:**
  * [ ] `cargo test -p greencam-io preview`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-io/src/preview.rs`, `crates/greencam-io/src/lib.rs`
* **Estimated scope:** S (2 files)

#### Task 4: Implement `V4l2LoopbackOutput` (`impl Output`) and `V4l2OutputBackend` mock seam

* **Commit prefix:** `feat(io):`
* **Description:** Implement `V4l2OutputBackend` seam trait, `RealV4l2OutputDevice`, `V4l2LoopbackOutput` (`impl greencam_core::Output`, `SinkKind::VirtualCamera`), and `read_max_buffers_sysfs()` in `crates/greencam-io/src/linux/v4l2_output.rs` per [`spec.md`](spec.md) §5.3. Negotiate unconditional `V4L2_PIX_FMT_YUYV` (optional `NV12` when requested and accepted), expose driver-negotiated `bytesperline` via `negotiated_layout()`, implement the exact V4L2 `VIDEO_OUTPUT` mmap queue/drain/`STREAMON` state machine dropping cleanly on full queue without blocking or allocating, wrap `start`/`submit` in `catch_unwind`, and return verbatim `01` §6 `NeedsSystemInstall` `modprobe` remediation when absent.
* **Acceptance criteria:**
  * [ ] Headless `MockV4l2OutputDevice` unit tests prove: absent device returns verbatim `NeedsSystemInstall` remediation; `S_FMT` driver `bytesperline` is propagated into `negotiated_layout()`; `NV12` rejection falls back or errors cleanly while `YUYV` succeeds unconditionally; `submit()` drops cleanly without blocking when all kernel buffers are queued; `QBUF` carries `pts_ns` timestamps; `EACCES`/`EBUSY`/`ENODEV` map to exact `HostError` variants.
* **Verification:**
  * [ ] `cargo test -p greencam-io --all-features v4l2_output`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-io/src/linux/v4l2_output.rs`, `crates/greencam-io/src/linux/mod.rs`, `crates/greencam-io/src/lib.rs`
* **Estimated scope:** M (3 files)

#### Task 5: Implement `PipeWireOutput` (`sink-pipewire`) secondary Linux sink

* **Commit prefix:** `feat(io):`
* **Description:** Implement `PipeWireBackend` seam trait, `PipeWireOutput` (`impl greencam_core::Output`, `SinkKind::VirtualCamera`, named `"pipewire"`), and dedicated PipeWire `MainLoopRc` worker thread (`ContextRc`, `StreamBox`, `Direction::Output`, `StreamFlags::DRIVER | StreamFlags::MAP_BUFFERS`, `pipewire::spa::pod::serialize::PodSerializer`) fed via `greencam_core::TripleMailbox` in `crates/greencam-io/src/linux/pipewire_output.rs` per [`spec.md`](spec.md) §5.4. Publish `MEDIA_TYPE = "Video"`, `MEDIA_CATEGORY = "Capture"`, `MEDIA_CLASS = "Video/Source"`, `MEDIA_ROLE = "Camera"`, negotiate YUY2/NV12/RGBA via SPA `EnumFormat`, expose `PIPEWIRE_V4L2_HINT` in diagnostics (`§8.2.2`), and wrap `start`/`submit` in `catch_unwind`.
* **Acceptance criteria:**
  * [ ] Headless `MockPipeWireBackend` tests prove stream properties match §8.1 verbatim (`Video/Source`, `Camera`), `Output::submit()` uses latest-frame-wins `TripleMailbox` without blocking or allocating, daemon-missing maps cleanly to `HostError::NeedsSystemInstall`/`DeviceLost`, and `OutputDiagnostics` carries the `pw-v4l2` note.
  * [ ] Compiles cleanly both with `--no-default-features` and with `--all-features` (`sink-pipewire`).
* **Verification:**
  * [ ] `cargo test -p greencam-io --all-features pipewire_output`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 1
* **Files touched:** `crates/greencam-io/src/linux/pipewire_output.rs`, `crates/greencam-io/src/linux/mod.rs`, `crates/greencam-io/src/lib.rs`
* **Estimated scope:** M (3 files)

#### Checkpoint 2: Pack Shaders & All Linux Sinks Verified (after Tasks 2–5)

* [ ] `cargo fmt --all -- --check` passes
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes
* [ ] `cargo test --workspace` passes

---

### Phase 3: 4-Slot Readback Mailbox & Single-Submitter Engine Wiring

#### Task 6: Implement 4-slot `OutputReadbackRing` / `OutputReadbackReader` and wire into `RenderEngine`

* **Commit prefix:** `feat(gpu):`
* **Description:** Implement `OutputReadbackRing` (Render-Thread owner: 1 GPU-only `STORAGE | COPY_SRC` scratch buffer + 4 `MAP_READ | COPY_DST` slots paired with `greencam_core::SinkMailbox` + Render-private `ReadbackSlotPhase`; no persistent `BufferView` stored across `queue.submit()` / `device.poll()`) and `OutputReadbackReader` (Output-Thread scoped `BufferView` `try_consume(|OutputFrame<'_>| ...)` handle touching zero `Device`/`Queue`/`map_async`/`unmap` calls) in `crates/greencam-gpu/src/output/ring.rs` per [`spec.md`](spec.md) §5.2. Extend M2's `RenderEngine` in `crates/greencam-gpu/src/recovery.rs` to optionally attach an `OutputReadbackRing` (configured from `sink.negotiated_layout()` after `sink.start(...)`) so ingest + composite + pack + `copy_buffer_to_buffer` execute in **one `CommandEncoder` and one `Queue::submit`**, while exposing the zero-copy composited `GpuFrame` preview texture simultaneously and cleanly rebuilding the readback ring on `GpuDeviceLost` (dropping without `buffer.destroy()`).
* **Acceptance criteria:**
  * [ ] Headless tests in `crates/greencam-gpu/tests/output_pack_ring.rs` verify: (a) 300 steady-state frames through `RenderEngine` + `OutputReadbackRing` + `OutputReadbackReader` produce exact YUYV/NV12 bytes with zero `countme` allocation growth; (b) `GpuFrame` preview texture remains valid simultaneously; (c) `GpuDeviceLost` cleanly rebuilds the readback ring without panicking on mapped `BufferView`s; (d) configurable 2-slot stretch mode works for `AM-15`.
* **Verification:**
  * [ ] `cargo test -p greencam-gpu --test output_pack_ring`
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Task 2
* **Files touched:** `crates/greencam-gpu/src/output/ring.rs`, `crates/greencam-gpu/src/output/mod.rs`, `crates/greencam-gpu/src/recovery.rs`, `crates/greencam-gpu/tests/output_pack_ring.rs`
* **Estimated scope:** M (4 files)

#### Checkpoint 3: End-to-End Single-Submitter Readback Verified (after Task 6)

* [ ] `cargo fmt --all -- --check` passes
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` passes
* [ ] `cargo test --workspace` passes (including M2 `render_loop_alloc` `create_*` source-scan gate)

---

### Phase 4: M3 Exit Tests, Visual QA Runner, Criterion Benches & Spike `9.7-3`

#### Task 7: Add `stalled_sink_no_deadlock` and `latency_glass_to_glass` exit tests

* **Commit prefix:** `test(io):`
* **Description:** Add `crates/greencam-io/tests/stalled_sink_no_deadlock.rs` (non-ignored headless test spawning a real Output Thread holding 1 `Acquired` `OutputReadbackReader` slot indefinitely while Render cycles 1,500 frames across the remaining 3 slots, asserting zero deadlock, monotonic `FrameSeq`, and clean release recovery). Add `crates/greencam-io/tests/latency_glass_to_glass.rs` containing: (a) non-ignored headless watermark echo test proving `FrameSeq` round-trip & period accounting, and (b) `#[ignore]` hardware test (`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`) writing watermarked YUYV frames to `/dev/video10` while reading back from the loopback capture side, reporting median & p95 frame periods vs `≤ 3` / `≤ 4` (`AM-15`) plus the **2-period stretch variant** (`ring depth 2`, `max_buffers = 2`).
* **Acceptance criteria:**
  * [ ] Non-ignored `stalled_sink_no_deadlock` and headless `latency_glass_to_glass` pass under `cargo test --workspace`.
  * [ ] `#[ignore]` hardware `latency_glass_to_glass` compiles cleanly with exact `modprobe` setup comment and reports both standard-depth and 2-period stretch measurements.
* **Verification:**
  * [ ] `cargo test -p greencam-io --all-features --test stalled_sink_no_deadlock`
  * [ ] `cargo test -p greencam-io --all-features --test latency_glass_to_glass`
* **Dependencies:** Tasks 3, 4, 5, 6
* **Files touched:** `crates/greencam-io/tests/stalled_sink_no_deadlock.rs`, `crates/greencam-io/tests/latency_glass_to_glass.rs`
* **Estimated scope:** S (2 files)

#### Task 8: Add `system_gate_framework_p95` and `sink_v4l2loopback_obs_chrome` (Spike `9.7-3`)

* **Commit prefix:** `test(io):`
* **Description:** Add `crates/greencam-io/tests/system_gate_framework_p95.rs` (headless 300-frame non-gate test + `#[ignore]` hardware V4L2 → M2 5–10 layers → M3 pack/ring → `v4l2loopback` test printing per-stage `StageHistogram` median & p95 for `Capture`, `Unpack`, `Composite`, `Pack`, `Output` and asserting total active p95 against `SYSTEM_GATE_RAW_YUV_P95_NS` `11.5 ms` or `SYSTEM_GATE_MJPG_30HZ_P95_NS` `22.0 ms`, `AM-25`). Add `crates/greencam-io/tests/sink_v4l2loopback_obs_chrome.rs` (`#[ignore]` Spike `9.7-3` test streaming 1080p60 YUYV mmap frames to `/dev/video10`, recording negotiated `bytesperline`, sysfs `max_buffers`, PCIe byte ratio `packed_bytes / rgba_bytes`, and verifying OBS + Chrome visibility).
* **Acceptance criteria:**
  * [ ] Non-ignored headless `system_gate_framework_p95` passes under `cargo test --workspace`.
  * [ ] Both `#[ignore]` hardware tests compile cleanly with exact `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1` setup comments; when run on hardware, record Spike `9.7-3` conclusion in `docs/greencam_architecture_design_document.md` §9 (`AGENTS.md`).
* **Verification:**
  * [ ] `cargo test -p greencam-io --all-features --test system_gate_framework_p95`
  * [ ] `cargo test -p greencam-io --all-features --test sink_v4l2loopback_obs_chrome -- --ignored --nocapture` *(on Linux with `v4l2loopback`)*
* **Dependencies:** Tasks 4, 6
* **Files touched:** `crates/greencam-io/tests/system_gate_framework_p95.rs`, `crates/greencam-io/tests/sink_v4l2loopback_obs_chrome.rs`
* **Estimated scope:** S (2 files)

#### Task 9: Add `examples/m3_vcam_qa.rs` live visual QA runner for OBS + Chrome

* **Commit prefix:** `feat(io):`
* **Description:** Add `crates/greencam-io/examples/m3_vcam_qa.rs` wiring real `V4l2Capture` (under `#[cfg(all(target_os = "linux", feature = "backend-linux"))]`, with cross-platform `--mock` fallback), M2 `RenderEngine` (configurable passthrough or sample composable layers), M3 `OutputReadbackRing` (configured from `sink.negotiated_layout()`) + Output Thread, and `OutputRouter` (`v4l2loopback` `/dev/video10` or `--pipewire`, degrading gracefully to `PreviewSink` with verbatim remediation string). Prints periodic (1 Hz) `StageHistogram` median & p95, `bytesperline`, `max_buffers`, and `pw-v4l2` diagnostic note so a human can open OBS and Chrome and visually inspect the live stream before M4/M5/M6 land (`AM-34`).
* **Acceptance criteria:**
  * [ ] `cargo build -p greencam-io --all-features --example m3_vcam_qa` compiles with zero warnings.
  * [ ] Running `--mock --frames 30` completes cleanly headlessly without requiring `/dev/video*`, printing `StageHistogram` median & p95 and degrade-ladder status.
* **Verification:**
  * [ ] `cargo run -p greencam-io --all-features --example m3_vcam_qa -- --mock --frames 30`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Dependencies:** Tasks 3, 4, 5, 6
* **Files touched:** `crates/greencam-io/examples/m3_vcam_qa.rs`
* **Estimated scope:** S (1 file)

#### Task 10: Implement M3 criterion benches (`pack_yuyv_1080p`, `pack_nv12_1080p`, `readback_ring_1080p`) and run M3 exit gates

* **Commit prefix:** `perf(gpu):`
* **Description:** Register and implement `pack_yuyv_1080p.rs`, `pack_nv12_1080p.rs`, and `readback_ring_1080p.rs` under `crates/greencam-gpu/benches/` (`06-roadmap.md` §4, `04` §11), each printing `StageHistogram` **median and p95** + adapter info alongside criterion results (target `≤ 1.0 ms` median and p95 on hardware GPU). Execute all `AGENTS.md` local gates and record M3 baseline + Spike `9.7-3` status in the M3 PR report.
* **Acceptance criteria:**
  * [ ] All three M3 benches compile and run cleanly, reporting median & p95 vs the M1/M2 baseline.
  * [ ] All local gates in §6 exit `0`.
* **Verification:**
  * [ ] `cargo bench -p greencam-gpu --bench pack_yuyv_1080p`
  * [ ] `cargo bench -p greencam-gpu --bench pack_nv12_1080p`
  * [ ] `cargo bench -p greencam-gpu --bench readback_ring_1080p`
  * [ ] `cargo fmt --all -- --check`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `cargo test --workspace`
  * [ ] `python3 scripts/check-docs.py --strict`
  * [ ] `rayloc scan --staged`
* **Dependencies:** Tasks 7, 8, 9
* **Files touched:** `crates/greencam-gpu/Cargo.toml`, `crates/greencam-gpu/benches/{pack_yuyv_1080p.rs,pack_nv12_1080p.rs,readback_ring_1080p.rs}`
* **Estimated scope:** M (4 files)

---

## 5. Risks & Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| V4L2 `VIDEO_OUTPUT` mmap differs from `VIDEO_CAPTURE` (`QBUF`/`STREAMON` order and initial buffer ownership) | High | Userspace starts owning all `REQBUFS` output buffers; `submit()` drains completed buffers via non-blocking `DQBUF`, drops if none free, `QBUF`s with `pts_ns`, and calls `STREAMON` on first queued frame; verified by `MockV4l2OutputDevice` and hardware `sink_v4l2loopback_obs_chrome` (Task 4 & Task 8) |
| Chrome / OBS reject `v4l2loopback` when loaded without `exclusive_caps=1` or when fed `RGBA` (`§7`, `9.7-3`) | High | Negotiate unconditional `V4L2_PIX_FMT_YUYV` via `pack_yuyv` (`AM-24`) and include exact `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1` in both `NeedsSystemInstall` remediation and test setup comments |
| `pipewire = "0.10"` requires `libpipewire-0.3-dev` + `libclang-dev` during `--all-features` CI clippy | High | Gate behind `sink-pipewire` Linux-only feature and install `libpipewire-0.3-dev libclang-dev` in `.github/workflows/ci.yml` in Task 1 |
| Output Thread keeping `BufferView` alive across `queue.submit()`/`device.poll()` or calling `Buffer::unmap()` causes `wgpu 31` deadlocks/races | High | Do not store persistent `BufferView`s in `ReadbackSlot`; `OutputReadbackReader::try_consume` maps a scoped `BufferView` inside `try_consume`, drops it before `SinkMailbox::release()`, and Render Thread exclusively calls `unmap()` on `drain_released()` or displaced publish without calling `buffer.destroy()` on `GpuDeviceLost` (Task 6) |
| Non-4-byte-aligned `bytesperline` in `pack_yuyv` / `pack_nv12` `array<u32>` writes | Med | Validate `y_stride % 4 == 0` at ring configure (guaranteed for standard even-width YUYV/NV12 presets) and test padded driver strides (`> min_row_bytes`) in `output_pack_ring` (Task 2) |
| Headless CI lacks `/dev/video10` (`v4l2loopback`) and PipeWire daemon | Med | All state machines run headlessly via `MockV4l2OutputDevice` / `MockPipeWireBackend` and `stalled_sink_no_deadlock`; hardware tests carry `#[ignore]` and unrun hardware gates are explicitly reported as gaps (`AGENTS.md`) |

---

## 6. Final M3 Exit-Gate Checklist

Before opening the M3 PR, the implementing agent must run and paste output for every gate (plus the
`AGENTS.md` new-dependency PR note for `pipewire 0.10` and the **Spike `9.7-3`** written conclusion
appended to `docs/greencam_architecture_design_document.md` §9 once measured on hardware):

* [ ] `cargo fmt --all -- --check` → exit `0`
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` → exit `0`
* [ ] `cargo test --workspace` (incl. `cfg_scan_only_greencam_io`, `output_pack_ring`, `stalled_sink_no_deadlock`, headless `latency_glass_to_glass`, headless `system_gate_framework_p95`, and `v4l2_output`/`pipewire_output`/`preview` unit tests) → exit `0`
* [ ] `cargo bench -p greencam-gpu` (`pack_yuyv_1080p`, `pack_nv12_1080p`, `readback_ring_1080p`) → median & p95 reported vs M1/M2 baseline (`≤ 1.0 ms` target)
* [ ] `cargo run -p greencam-io --all-features --example m3_vcam_qa -- --mock --frames 30` → exit `0`
* [ ] `#[ignore]` hardware tests (`sink_v4l2loopback_obs_chrome`, `system_gate_framework_p95`, `latency_glass_to_glass`) → run on Linux with `v4l2loopback` (`bytesperline`, `max_buffers`, PCIe ratio, framework p95 gate, glass-to-glass latency, OBS + Chrome visual QA, Spike `9.7-3` written conclusion) or explicitly reported as unrun hardware gaps
* [ ] `python3 scripts/check-docs.py --strict` → exit `0`
* [ ] `rayloc scan --staged` → exit `0`
