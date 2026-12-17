---
type: spec
summary: Implementation specification for M3 (Linux virtual camera output and visual QA) covering GPU YUV pack, 4-slot readback mailbox, v4l2loopback, PipeWire, and system gates
status: approved
date: 2026-12-17
---

# Spec: M3 — Linux Virtual Camera Output & Visual QA (`greencam-gpu` output + `greencam-io` Linux outputs)

**Milestone:** M3 in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3.
**Owner crates:** `greencam-gpu` (`crates/greencam-gpu/src/output/`, pack compute + 4-slot readback mailbox ring) and `greencam-io` (`crates/greencam-io/src/{preview.rs,linux/v4l2_output.rs,linux/pipewire_output.rs}`, Linux virtual-camera sinks + preview fallback).
**Upstream authority:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§2, §3 Stage 5, §5, §7, §8.1–§8.2.3, §9.1, §9.3–§9.7, §10 AM-1…AM-35), [`../../design/00-component-map.md`](../../design/00-component-map.md) (§2–§3), [`../../design/01-io-portability.md`](../../design/01-io-portability.md) (§1–§2, §4–§11), [`../../design/04-render-plane.md`](../../design/04-render-plane.md) (§1, §7, §9–§11), [`../../../AGENTS.md`](../../../AGENTS.md).

This specification is **implementation-ready** for downstream coding agents. It assumes **M0**,
**M1**, and **M2** (`RenderEngine`, `LayerCompositor`, `GpuFrame`) are complete, introduces no new
architectural rulings, and changes no frozen contract or budget threshold (AM-11).

---

## 1. Objective & Scope

### Objective

Complete the Linux real-time video framework end-to-end (`Capture → Unpack → Composable Layers →
GPU Pack → 4-Slot Readback Mailbox → v4l2loopback / PipeWire Output + Preview`) so GreenCam feeds
live 1080p YUYV/NV12 frames into **OBS and Chrome** before plugins (M4), UI (M5), or AI (M6) land,
settles **Spike 9.7-3** and Linux stride/`max_buffers`/PCIe-ratio measurements, and establishes the
first **framework system gate** (`p95 ≤ 11.5 ms` raw YUV / `≤ 22 ms` MJPG 30 Hz) and
**glass-to-glass latency** baseline (`median ≤ 3`, `p95 ≤ 4` frame periods) (`06-roadmap.md` §3).

### In scope (M3 deliverables)

1. **WGSL YUV pack compute shaders (`greencam-gpu::output`, `AM-17`, `AM-29`, `AM-33`):** shared `pack.wgsl` module with `pack_yuyv` and `pack_nv12` (luma + chroma) entry points using the exact inverse of M1's `unpack.wgsl` (`Limited` Y `16–235` / CbCr `16–240`, `Full` `0–255`; `Bt709` ≥ 720p / `Bt601` < 720p), honoring **driver-negotiated `bytesperline`** (`dst_stride_bytes`), plus an opt-in **test-mode frame-stamp echo watermark** (`AM-15`, disabled by default in production).
2. **4-slot `MAP_READ | COPY_DST` readback mailbox ring (`greencam-gpu::output`, `AM-26`, `AM-29`):** pairs `greencam_core::SinkMailbox` with 1 GPU-only `STORAGE | COPY_SRC` pack scratch buffer and 4 `MAP_READ | COPY_DST` staging buffers (`Unmapped → CopyPending → MapPending → Mapped`), separating *published-in-mailbox* from *acquired-by-sink*. Render Thread exclusively calls `map_async`/`get_mapped_range`/`drop(BufferView)`/`unmap()`; Output Thread reads only its acquired `&[u8]` slice (`OutputFrame<'_>`) with zero `wgpu` calls, zero allocations, and zero deadlock even when a consumer stalls indefinitely.
3. **Single-submitter `RenderEngine` output integration (`AM-29`):** extends M2's `RenderEngine` so ingest + composite + pack compute + `copy_buffer_to_buffer` into a free readback slot run inside **one `CommandEncoder`, one `Queue::submit`, and one `device.poll(wgpu::PollType::Poll)` per frame**, while keeping the composited `GpuFrame` preview texture simultaneously available with zero copy.
4. **Linux `v4l2loopback` primary sink (`greencam-io`, `SinkKind::VirtualCamera`, Spike `9.7-3`):** extends `v4l2_sys.rs` (sole `#[allow(unsafe_code)]` file) for `V4L2_BUF_TYPE_VIDEO_OUTPUT` + `V4L2_MEMORY_MMAP`, negotiates **unconditional `V4L2_PIX_FMT_YUYV`** (with optional `NV12` only when requested and accepted by kernel `VIDIOC_S_FMT`, `AM-24`), reads back driver-negotiated `bytesperline` (`AM-33`) and sysfs `max_buffers`, writes via V4L2 `mmap` (never `write()`), sets monotonic `pts_ns` timestamps, drops cleanly if the kernel queue is full (never blocks), and returns verbatim `01` §6 remediation (`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`) as `SinkState::NeedsSystemInstall` when absent.
5. **Linux PipeWire secondary sink (`greencam-io`, `SinkKind::VirtualCamera`, named `"pipewire"`, `AM-2`, `§8.2.2`):** target-gated Cargo feature `sink-pipewire` (`pipewire = "0.10"`, MIT) publishing a `MEDIA_CLASS = "Video/Source"`, `MEDIA_ROLE = "Camera"` node over a dedicated PipeWire `MainLoop` thread fed by a latest-frame-wins `TripleMailbox`, with diagnostics naming `pw-v4l2` when V4L2-only apps see no camera (`§8.2.2`).
6. **Preview coexistence & degrade ladder (`greencam-io`, `01` §2 & §5, `§9.3`):** `PreviewSink` (`impl Output`, `SinkKind::Preview`), `OutputRouter` implementing the fallback ladder **VirtualCamera → Preview → no output + remediation string**, and a runnable `crates/greencam-io/examples/m3_vcam_qa.rs` CLI runner for live visual QA in OBS + Chrome.
7. **M3 exit tests, Spike `9.7-3` write-up, & criterion benches (`06-roadmap.md` §3–§5):** `sink_v4l2loopback_obs_chrome` (`#[ignore]`), `system_gate_framework_p95`, `latency_glass_to_glass` (plus 2-period stretch measurement), `stalled_sink_no_deadlock`, and criterion benches `pack_yuyv_1080p`, `pack_nv12_1080p`, and `readback_ring_1080p`.

### Explicitly out of scope for M3 (do NOT implement)

* No macOS (`CMIO`) or Windows (`MFCreateVirtualCamera`) sinks — deferred to **M9–M10**.
* No DMA-BUF export (`dmabuf`) or NDI/Syphon (`SinkKind::Bridge`) — deferred to **M11**.
* No `greencam-plugin`, `.gcplug` loader, `greencam-ui` (`winit`/`egui`), or `greencam-ai` (`ort`) — deferred to **M4–M7**.
* No `hal-interop` (`io -> gpu` runtime edge) — deferred to **M9–M10** (`greencam-io` runtime `[dependencies]` stay 100% `wgpu`-free!).

---

## 2. Tech Stack, Dependencies & PR Hygiene

| Crate | Dependency | Version / Feature | License | MSRV | Purpose & Justification |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `greencam-gpu` | `greencam-core`, `wgpu`, `naga`, `image`, `gif` | existing (M1/M2) | Apache-2.0 / MIT | ≤ 1.92 | Pack compute shaders + 4-slot `MAP_READ \| COPY_DST` readback ring (`unsafe_code = "forbid"`) |
| `greencam-io` *(Linux, existing)* | `nix`, `libc`, `turbojpeg` | existing (M1) | MIT / Apache-2.0 / Unlicense | ≤ 1.92 | Shared V4L2 `v4l2_sys.rs` ioctls + `MmapBuffer` extended for `V4L2_BUF_TYPE_VIDEO_OUTPUT` |
| `greencam-io` *(Linux, optional)* | `pipewire` | `"0.10"`, `optional = true` under `[target.'cfg(target_os = "linux")'.dependencies]` behind feature `sink-pipewire` | MIT | 1.80 | Secondary Linux virtual-camera sink (`MEDIA_CLASS=Video/Source`, `MEDIA_ROLE=Camera`, §8.1, §8.2.2, AM-2) |
| dev/bench | `greencam-gpu` *(in `greencam-io`)*, `criterion`, `countme` | existing | Apache-2.0 / MIT | ≤ 1.92 | Cross-crate M3 tests, `m3_vcam_qa` example, and `pack_yuyv_1080p` / `pack_nv12_1080p` / `readback_ring_1080p` benches |

**CI & system-prerequisite update (`.github/workflows/ci.yml`):**
Because `ci.yml` runs `cargo clippy --locked --all-targets --all-features -- -D warnings`, adding
`sink-pipewire = ["dep:pipewire"]` requires installing `libpipewire-0.3-dev` and `libclang-dev`
(for `pipewire-sys`/`libspa-sys` `bindgen`) in `.github/workflows/ci.yml` in the same task that adds
the dependency.

**New-dependency PR note requirement (`AGENTS.md`):** The M3 PR description must record `pipewire`
`0.10`: license (`MIT`), MSRV (`1.80`), build-time cost (`pkg-config` + `bindgen` via `libclang`
when `sink-pipewire` is enabled), and why the workspace cannot implement PipeWire SPA pods/protocol
from scratch.

**Boundary & `unsafe` hygiene (`00` §3, `01` §7, `AGENTS.md`):**
* `greencam-gpu` stays `unsafe_code = "forbid"` with zero `#[cfg(target_os)]`.
* `greencam-io` keeps `unsafe_code = "deny"`; `#[allow(unsafe_code)]` stays confined strictly to `src/linux/v4l2_sys.rs` with `// SAFETY:` on every block (`pipewire_output.rs` uses `pipewire` safe Rust APIs; if any SPA pod slice requires `unsafe`, confine and justify with `// SAFETY:` and keep `catch_unwind` at every `Output` boundary).
* `greencam-io` runtime `[dependencies]` never include `wgpu` or `greencam-gpu` (`greencam-gpu` stays `[dev-dependencies]` only).
* `virtualcam` (AGPL-3.0) and GStreamer (LGPL/GPL) remain strictly excluded (`00` §3).

---

## 3. Commands

All commands run from the workspace root:

```sh
# Format & lint gates
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings

# Headless unit + integration tests (all OS)
cargo test --workspace

# Focused M3 headless tests
cargo test -p greencam-gpu --test output_pack_ring
cargo test -p greencam-io --all-features --test stalled_sink_no_deadlock
cargo test -p greencam-io --all-features --test latency_glass_to_glass
cargo test -p greencam-io --all-features --test system_gate_framework_p95

# Spike 9.7-3 & OBS/Chrome visual QA hardware test
# Setup: sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
cargo test -p greencam-io --all-features --test sink_v4l2loopback_obs_chrome -- --ignored --nocapture

# Hardware framework system gate & glass-to-glass echo latency test
# Setup: /dev/videoN webcam + sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
cargo test -p greencam-io --all-features --test system_gate_framework_p95 -- --ignored --nocapture
cargo test -p greencam-io --all-features --test latency_glass_to_glass -- --ignored --nocapture

# Interactive CLI runner for live visual QA in OBS + Chrome
# Setup: sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
cargo run -p greencam-io --all-features --example m3_vcam_qa -- --output /dev/video10

# M3 criterion benches (median + p95 vs M1/M2 baseline)
cargo bench -p greencam-gpu --bench pack_yuyv_1080p
cargo bench -p greencam-gpu --bench pack_nv12_1080p
cargo bench -p greencam-gpu --bench readback_ring_1080p

# Doc & secret gates
python3 scripts/check-docs.py --strict
rayloc scan --staged
```

---

## 4. Project Structure

```text
.github/workflows/ci.yml                          # Add libpipewire-0.3-dev + libclang-dev for --all-features clippy/test

crates/greencam-gpu/
├── Cargo.toml                                    # Register pack_yuyv_1080p, pack_nv12_1080p, readback_ring_1080p [[bench]] targets
├── src/
│   ├── lib.rs                                    # Export output::{PackUniforms, PackPipelines, PackPass, OutputReadbackRing, OutputReadbackReader, OutputError, ...}
│   ├── recovery.rs                               # Extend RenderEngine to optionally encode PackPass + readback copy in the same single Queue::submit
│   └── output/
│       ├── mod.rs                                # PackUniforms, PackPipelines, PackPass, WatermarkConfig, encode_pack_into(...)
│       ├── ring.rs                               # OutputReadbackRing (4-slot MAP_READ | COPY_DST + SinkMailbox) + OutputReadbackReader (Output Thread)
│       └── shaders/
│           └── pack.wgsl                         # Shared PackUniforms/rgb_to_yuv + @compute entry points: pack_yuyv, pack_nv12_y, pack_nv12_uv
├── benches/
│   ├── pack_yuyv_1080p.rs                        # Criterion + StageHistogram median & p95: RGBA8 -> YUYV pack at 1080p
│   ├── pack_nv12_1080p.rs                        # Criterion + StageHistogram median & p95: RGBA8 -> NV12 pack at 1080p
│   └── readback_ring_1080p.rs                    # Criterion + StageHistogram median & p95: pack + 4-slot MAP_READ pipelined readback at 1080p
└── tests/
    └── output_pack_ring.rs                       # Headless pixel round-trip (unpack <-> pack ±1 LSB), odd bytesperline, watermark decode, 4-slot ring zero-alloc

crates/greencam-io/
├── Cargo.toml                                    # Add sink-v4l2loopback (in backend-linux) & sink-pipewire (optional pipewire = "0.10")
├── src/
│   ├── lib.rs                                    # OutputDiagnostics, OutputRouter (fallback ladder), LinuxOutputDevice, flat re-exports
│   ├── preview.rs                                # PreviewSink (impl Output, SinkKind::Preview) + degrade ladder (VirtualCamera -> Preview -> NoOutput)
│   └── linux/
│       ├── mod.rs                                # Export v4l2_output + pipewire_output, enumerate_output_devices(), PIPEWIRE_V4L2_HINT
│       ├── v4l2_sys.rs                           # Add V4L2_CAP_VIDEO_OUTPUT, V4L2_BUF_TYPE_VIDEO_OUTPUT, v4l2_outputparm, MmapBuffer::as_mut_slice
│       ├── v4l2_output.rs                        # V4l2LoopbackOutput (impl Output) + V4l2OutputBackend mock seam + read_max_buffers_sysfs()
│       └── pipewire_output.rs                    # PipeWireOutput (impl Output, #[cfg(feature = "sink-pipewire")]) + PipeWireBackend mock seam
├── examples/
│   └── m3_vcam_qa.rs                             # Live capture (real V4L2 or MockCapture) -> M2 layers -> M3 pack/ring -> v4l2loopback/PipeWire QA runner
└── tests/
    ├── stalled_sink_no_deadlock.rs               # Non-ignored 1,500-frame stalled Output Thread non-deadlock & zero-torn-frame test
    ├── latency_glass_to_glass.rs                 # Headless + #[ignore] v4l2loopback frame-stamp echo test (AM-15: median <= 3, p95 <= 4 + 2-period stretch)
    ├── system_gate_framework_p95.rs              # Headless + #[ignore] real hardware framework system gate (<= 11.5 ms raw YUV / <= 22 ms MJPG 30 Hz)
    └── sink_v4l2loopback_obs_chrome.rs           # #[ignore] Spike 9.7-3 test: YUYV 1080p60 mmap write, bytesperline/max_buffers/PCIe ratio, OBS + Chrome QA
```

---

## 5. Detailed Module & Contract Specifications

### 5.1 `greencam-gpu/src/output/shaders/pack.wgsl` & `output/mod.rs` — YUV Pack & Frame-Stamp Echo (`AM-15`, `AM-17`, `AM-29`, `AM-33`)

* **Uniform block (`PackUniforms`, 32 bytes, `UNIFORM | COPY_DST`, little-endian `[u8; 32]` — zero `unsafe`):**
  * `width: u32`, `height: u32`, `y_stride: u32` (driver-negotiated `bytesperline`), `uv_stride: u32`
  * `uv_offset: u32` (`y_stride * height` for NV12), `flags: u32` (bit `0`: `0 = Limited`, `1 = Full`; bit `1`: `0 = Bt709`, `1 = Bt601`; bit `2`: `watermark_enable` test-only), `watermark_seq_lo: u32`, `watermark_seq_hi: u32`.
* **Exact inverse color math (`AM-17`, `AM-33` — mirrors M1 `unpack.wgsl`):**
  * `pack.wgsl` reads gamma-encoded `Rgba8Unorm` (`0.0..=1.0`) directly from the composited texture (no `srgb_to_linear`), matching M1 `unpack.wgsl` and M2 `TexA`/`TexB` storage:
  * `Bt709`:
    * `y_n = 0.2126 * r + 0.7152 * g + 0.0722 * b`
    * `cb_n = (b - y_n) / 1.8556` (`-0.5..=0.5`)
    * `cr_n = (r - y_n) / 1.5748` (`-0.5..=0.5`)
  * `Bt601`:
    * `y_n = 0.2990 * r + 0.5870 * g + 0.1140 * b`
    * `cb_n = (b - y_n) / 1.7720`
    * `cr_n = (r - y_n) / 1.4020`
  * Range quantization:
    * `Limited` (`16–235` / `16–240`): `Y = round(16.0 + y_n * 219.0)`, `Cb = round(128.0 + cb_n * 224.0)`, `Cr = round(128.0 + cr_n * 224.0)`, clamped to `16..=235` / `16..=240`.
    * `Full` (`0–255`): `Y = round(y_n * 255.0)`, `Cb = round(128.0 + cb_n * 255.0)`, `Cr = round(128.0 + cr_n * 255.0)`, clamped to `0..=255`.
* **Compute entry points (all writing to a single GPU-only `STORAGE | COPY_SRC` `array<u32>` scratch buffer):**
  * **4-byte stride precondition:** `OutputReadbackRing::configure` enforces `y_stride % 4 == 0` for `YUYV` and `y_stride % 4 == 0 && uv_stride % 4 == 0` for `NV12` (returning `OutputError::UnsupportedStride` otherwise), ensuring every `array<u32>` row write is word-aligned and race-free across all `P360`/`P720`/`P1080` layouts.
  * **`pack_yuyv`:** `2 px/thread` (`x0 = gid.x * 2u`, `y = gid.y`, clamping `x0 + 1u < u.width`); averages `cb`/`cr` across `(x0, y)` and `(x0 + 1, y)`, packs `u32 = y0 | (cb << 8) | (y1 << 16) | (cr << 24)` at word index `(y * y_stride + x0 * 2u) >> 2u`.
  * **`pack_nv12_y`:** `4 px/thread` along `x` (`x0 = gid.x * 4u`, `y = gid.y`, clamping `x0 + k < u.width`), packs `u32 = y0 | (y1 << 8) | (y2 << 16) | (y3 << 24)` at `(y * y_stride + x0) >> 2u`.
  * **`pack_nv12_uv`:** `2 chroma pairs (4 luma px) / thread` (`x0 = gid.x * 4u`, `cy = gid.y`), averages each 2×2 RGB block (`(x0..x0+2, 2*cy..2*cy+2)` and `(x0+2..x0+4, 2*cy..2*cy+2)`), packs `u32 = u0 | (v0 << 8) | (u1 << 16) | (v1 << 24)` at `(uv_offset + cy * uv_stride + (x0 >> 1u) * 2u) >> 2u`.
* **Test-mode frame-stamp echo watermark (`AM-15`, design doc §5):**
  * Disabled whenever `(flags & 4u) == 0u` (always off in normal operation).
  * When enabled by `latency_glass_to_glass`, overrides the first row (`y == 0`) with **4 px/bit** high-contrast luma bits (`Y = 235` for `1`, `Y = 16` for `0`; `Cb = Cr = 128`) encoding a 32-bit magic preamble (`0x4743_4C54` `"GCLT"`) followed by 64-bit `FrameSeq` (96 bits × 4 px = **384 px**, fitting `P360` 640×360, `P720`, and `P1080` and aligning cleanly to `u32` word writes in `pack_yuyv` and `pack_nv12_y`). A pure Rust helper `decode_watermark_seq_yuyv(row0: &[u8], width: u32) -> Option<FrameSeq>` recovers the exact `FrameSeq` from the loopback capture side.

### 5.2 `greencam-gpu/src/output/ring.rs` — 4-Slot `MAP_READ | COPY_DST` Readback Mailbox (`AM-26`, `AM-29`)

* **Structure (100% safe Rust under `unsafe_code = "forbid"`):**
  * `OutputReadbackRing` (Render-Thread owner) + `OutputReadbackReader` (Output-Thread handle, `Send`).
  * Shared state: `Arc<ReadbackShared>` holding:
    * `mailbox: greencam_core::SinkMailbox` (exact 4-slot lock-free state machine from M0!).
    * `slots: [Mutex<ReadbackSlot>; SINK_MAILBOX_SLOTS]` (`buffer: wgpu::Buffer`, `layout: FrameLayout`, `seq: FrameSeq`, `pts_ns: u64`, `byte_len: usize`, `aligned_copy_bytes: usize`). **Important `wgpu 31` deadlock guard:** do **not** store a persistent `BufferView` in `ReadbackSlot` across `queue.submit()` / `device.poll()` / `Device::destroy()` (`wgpu 31` warns that active `BufferView`s block device-lost destruction). Instead, `BufferView` is scoped strictly inside `OutputReadbackReader::try_consume` (`04` §9, `AM-29`).
    * `slot_bytes: usize` (rounded up to `wgpu::COPY_BUFFER_ALIGNMENT = 4`).
  * **Startup negotiation order (`AM-33`):** start the sink (`sink.start(requested_layout)`) **first**, read `sink.negotiated_layout()` (driver-negotiated `bytesperline`), and configure `OutputReadbackRing::configure(device, negotiated_layout)` so `PackUniforms::y_stride` and `Output::submit` match driver `bytesperline` identically.
  * Render-private state on `OutputReadbackRing`:
    * `gpu_pack_scratch: wgpu::Buffer` (`STORAGE | COPY_SRC`, never `MAP_READ`!).
    * `phases: [ReadbackSlotPhase; SINK_MAILBOX_SLOTS]` (`Unmapped | CopyPending | MapPending(Arc<AtomicU8>) | Mapped`).
    * `map_signals: [Arc<AtomicU8>; SINK_MAILBOX_SLOTS]`.
* **Exact per-frame Render-Thread protocol (`AM-26`, `AM-29`):**
  1. **Reclaim released slots (`poll_and_publish`):**
     * Drain `while let Some(released) = mailbox.drain_released()`: lock `slots[released]`, call `slot.buffer.unmap()`, set `phases[released] = Unmapped`.
     * Issue `map_async(MapMode::Read, ...)` for any slot in `CopyPending` → transition to `MapPending(signal)`.
     * Poll `device.poll(wgpu::PollType::Poll)` (non-blocking).
     * For each `MapPending(signal)` whose `signal == MAP_OK`: set `phases[slot] = Mapped` and call `mailbox.publish(slot)` (no `BufferView` created on Render Thread).
     * If `mailbox.publish(slot)` returns `Some(displaced)` (an older unacquired `Published` frame): immediately call `slots[displaced].buffer.unmap()` and set `phases[displaced] = Unmapped`!
  2. **Encode pack + copy into a free slot (`encode_pack_and_copy`):**
     * Call `mailbox.claim_free()` (`Free -> InFlight`). If `None` (rare burst), skip readback cleanly for this frame (never blocks, increments `skipped_readbacks`).
     * Record `slot.layout`, `slot.seq`, `slot.pts_ns`, `slot.byte_len`, `slot.aligned_copy_bytes`.
     * Inside the caller's **single `CommandEncoder`**: encode `PackPass` (`composited_texture → gpu_pack_scratch`) + `encoder.copy_buffer_to_buffer(&gpu_pack_scratch, 0, &slot.buffer, 0, aligned_copy_bytes)`.
     * After caller's single `queue.submit([encoder.finish()])`, call `mark_copy_submitted(slot)` (`CopyPending`) and immediately call `poll_and_publish(device)` so `map_async(Read)` starts asynchronously right away while frame $N+1$ begins!
  3. **Device-lost cleanup (`AM-29`):** drop `OutputReadbackRing` (never call `buffer.destroy()` explicitly while `OutputReadbackReader` may hold an `Acquired` slot) and allocate a fresh `OutputReadbackRing` on the rebuilt `Device`.
* **Exact Output-Thread protocol (`OutputReadbackReader`):**
  ```rust
  impl OutputReadbackReader {
      /// Acquires the latest `Published` slot (`Published -> Acquired`), obtains a scoped
      /// `BufferView` (`slice(0..aligned_copy_bytes).get_mapped_range()`), passes a zero-copy
      /// `OutputFrame<'_>` slice to `f`, drops the `BufferView`, and releases the slot
      /// (`Acquired -> Released`). Never calls `Device`, `Queue`, `map_async`, or `unmap`.
      pub fn try_consume<R>(
          &self,
          f: impl FnOnce(OutputFrame<'_>) -> R,
      ) -> Option<R>;
  }
  ```
  * Guarantees: Output Thread never touches `wgpu` APIs, never allocates, never blocks, and even if `f` blocks forever holding 1 `Acquired` slot, Render continues cycling the other 3 slots indefinitely with zero deadlock and zero torn frames (`stalled_sink_no_deadlock`).
* **Stretch-mode ring depth option (`AM-15`):** exposes a test-only `max_in_flight_slots: usize` (default `SINK_MAILBOX_SLOTS = 4`; configurable to `2` for the `AM-15` 2-period stretch measurement variant in `latency_glass_to_glass`).

### 5.3 `greencam-io/src/linux/v4l2_output.rs` — `v4l2loopback` Primary Sink (`01` §5–§6, Spike `9.7-3`, `AM-24`, `AM-33`)

* **`v4l2_sys.rs` extensions (sole `#[allow(unsafe_code)]` file in `greencam-io`):**
  * Constants: `V4L2_CAP_VIDEO_OUTPUT = 0x0000_0002`, `V4L2_BUF_TYPE_VIDEO_OUTPUT = 2`.
  * `#[repr(C)] pub struct v4l2_outputparm` inside `v4l2_streamparm_union` with compile-time `size_of` assertion (`40` bytes, `v4l2_streamparm` stays `204` bytes).
  * `v4l2_format::pix()` / `pix_mut()` accept both `V4L2_BUF_TYPE_VIDEO_CAPTURE` and `V4L2_BUF_TYPE_VIDEO_OUTPUT`.
  * `MmapBuffer::as_mut_slice(&mut self, len: usize) -> &mut [u8]` with `// SAFETY:` comment (`MAP_SHARED`, `PROT_READ | PROT_WRITE`, unique `&mut self` borrow).
* **`V4l2LoopbackOutput` construction (`Output::start` takes only `FrameLayout`):**
  * `V4l2LoopbackOutput::new(device_path: Option<PathBuf>)` (defaulting `None` to the first `V4L2_CAP_VIDEO_OUTPUT` node from `enumerate_output_devices()`, or explicit `/dev/video10` path) and `negotiated_layout(&self) -> Option<FrameLayout>`.
* **Discovery & `NeedsSystemInstall` (`01` §6, `05` §5):**
  * `enumerate_output_devices() -> Vec<LinuxOutputDevice>` scans `/dev/video*` sorted lexicographically, opens `O_RDWR | O_NONBLOCK | O_CLOEXEC`, checks `effective_caps` (`V4L2_CAP_DEVICE_CAPS`) for `V4L2_CAP_VIDEO_OUTPUT | V4L2_CAP_STREAMING`, and records `path`, `card`, `driver`, `bus_info`.
  * If target `/dev/videoN` is missing (`ENOENT` / `ENODEV` at `start`) or no output loopback device exists: transition `state` to and return `HostError::NeedsSystemInstall { remediation: Cow::Borrowed("`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`") }` (verbatim `01` §6 / `05` §5). App never loads kernel modules or asks for root (`§9.5`).
* **Format negotiation & `bytesperline` (`AM-24`, `AM-33`):**
  * Negotiates `V4L2_PIX_FMT_YUYV` by default (unconditional in `v4l2loopback`, `AM-24`). If `layout.format == FrameFormat::Nv12`, attempts `V4L2_PIX_FMT_NV12` via `VIDIOC_S_FMT` and verifies the driver echoed back `V4L2_PIX_FMT_NV12` (if the kernel `v4l2loopback` build lacks NV12 `#ifdef`, returns `HostError::BackendMismatch` / falls back to negotiated YUYV layout cleanly).
  * Reads back driver-returned `width`, `height`, `bytesperline` (`fmt.fmt.pix.bytesperline`), and `sizeimage`, verifies `negotiated.stride_is_valid()`, and stores `negotiated_layout` so the caller configures `PackUniforms` with exact driver `bytesperline` (`AM-33`).
* **V4L2 `VIDEO_OUTPUT` + `MMAP` streaming state machine (`submit`):**
  1. `start(layout)`: `QUERYCAP` → `S_FMT` (`VIDEO_OUTPUT`) → optional `S_PARM` (tolerating `ENOTTY`/`EINVAL`) → `REQBUFS(count = 2..=4, V4L2_BUF_TYPE_VIDEO_OUTPUT, V4L2_MEMORY_MMAP)` → `QUERYBUF` + `MmapBuffer::new` for each buffer → populate `free_indices = [0..count]` (fixed-size array, zero heap alloc in `submit`) → set `state = SinkState::Ready`, `streaming = false`.
  2. `submit(frame: OutputFrame<'_>)`:
     * Validate `frame.layout == negotiated_layout` and `frame.bytes.len() >= negotiated_layout.byte_len()`.
     * If `streaming`: loop non-blocking `VIDIOC_DQBUF` until `EAGAIN`, pushing each reclaimed `buf.index` back into `free_indices`.
     * Pop one free index from `free_indices`. If empty (consumer stalled / driver queue full), increment `dropped_frames` and return `Ok(())` immediately — **never blocks, never allocates** (`AM-26`, `AM-29`).
     * Copy `&frame.bytes[..copy_len]` into `mmap_buffers[idx].as_mut_slice(copy_len)`.
     * Fill `v4l2_buffer { index: idx, type_: V4L2_BUF_TYPE_VIDEO_OUTPUT, memory: V4L2_MEMORY_MMAP, bytesused: copy_len as u32, field: V4L2_FIELD_NONE, timestamp: pts_ns_to_timeval(frame.pts_ns), .. }` and call `VIDIOC_QBUF`.
     * If `!streaming`: call `VIDIOC_STREAMON(V4L2_BUF_TYPE_VIDEO_OUTPUT)` and set `streaming = true`.
  3. Wrap `start` and `submit` in `std::panic::catch_unwind` (`§9.1` rule 4); map `errno` to `HostError` (`EACCES`/`EPERM` → `PermissionDenied(Policy)` verbatim `01` §6 string, `EBUSY` → `DeviceBusy`, `ENODEV`/`EIO` → `DeviceLost`).
  4. `read_max_buffers_sysfs() -> Option<u32>` reads `/sys/module/v4l2loopback/parameters/max_buffers` for diagnostics and the M3 gate report (`01` §5).
  5. Isolate all ioctl/`mmap` calls behind `pub(crate) trait V4l2OutputBackend: Send` with `MockV4l2OutputDevice` so every state transition, `bytesperline` readback, queue-full drop, and `errno` mapping is unit-tested headlessly.

### 5.4 `greencam-io/src/linux/pipewire_output.rs` — PipeWire Secondary Sink (`AM-2`, `§8.1`, `§8.2.2`)

* Gated behind `#[cfg(all(target_os = "linux", feature = "sink-pipewire"))]` (with mock/diagnostics constants available in `linux/mod.rs`).
* Implements `greencam_core::Output` with `kind() == SinkKind::VirtualCamera`, sink name `"pipewire"`.
* **PipeWire `0.10` stream & properties (`§8.1`, `§3 Stage 5`):**
  * Uses `pipewire::main_loop::MainLoopRc`, `pipewire::context::ContextRc`, `pipewire::stream::StreamBox`, `pipewire::direction::Direction::Output`, `StreamFlags::DRIVER | StreamFlags::MAP_BUFFERS`, and `pipewire::spa::pod::serialize::PodSerializer` (re-exported via `pipewire::spa`, requiring no separate `libspa` Cargo dependency).
  * Properties: `MEDIA_TYPE = "Video"`, `MEDIA_CATEGORY = "Capture"`, `MEDIA_CLASS = "Video/Source"`, `MEDIA_ROLE = "Camera"`, `NODE_NAME = "greencam"`, `NODE_DESCRIPTION = "GreenCam Virtual Camera"`.
  * Negotiates `YUY2` (YUYV), `NV12`, or `RGBA` via SPA `EnumFormat` pod.
* **Non-blocking thread handoff:**
  * Spawns a dedicated PipeWire `MainLoop` thread on `start(layout)` (with clean quit-channel teardown on `stop()` / `Drop`).
  * `Output::submit(frame)` copies into a pre-sized `TripleMailbox<PipeWireFrameBuf>` back slot and publishes wait-free (zero allocation after `start()`, never blocks on PipeWire daemon), while the PipeWire `process` callback pulls the newest buffer into `pw_buffer` (dropping stale frames, latest-frame-wins).
* **Diagnostics (`§8.2.2`, `01` §5):**
  * Exposes `pub const PIPEWIRE_V4L2_HINT: &str = "V4L2-only apps see the PipeWire Video/Source camera only through PipeWire's pw-v4l2 shim.";` in `OutputDiagnostics`.
* Headless unit-testable via `pub(crate) trait PipeWireBackend: Send` mocking stream creation, SPA format properties, frame delivery, and daemon-missing error mapping.

### 5.5 `greencam-io/src/preview.rs` — Preview Coexistence & Fallback Ladder (`01` §2 & §5, `§9.3`)

* **`PreviewSink` (`impl Output`):** `kind() == SinkKind::Preview`, `state() == SinkState::Ready` immediately (zero install/permission step, `§9.1` rule 2), tracks `frames_submitted`, `last_seq`, `last_pts_ns`, zero allocation in `submit()`. In production (`M5`), `SinkKind::Preview` renders zero-copy from `GpuFrame` via `egui-wgpu` without triggering `PackPass` or `OutputReadbackRing`; in M3, `PreviewSink` satisfies the uniform `Output` seam for `OutputRouter` fallback testing while `GpuFrame` provides simultaneous zero-copy preview availability.
* **`OutputRouter`:** manages an optional primary `VirtualCamera` sink + always-present `PreviewSink`, implementing the exact §9.3 fallback ladder:
  1. Primary `VirtualCamera` (`Ready`) + `Preview` coexist (both active simultaneously).
  2. Primary returns `NeedsSystemInstall | PermissionDenied | DeviceBusy | DeviceLost | GpuDeviceLost` → records `SinkState` + verbatim remediation string, **degrades automatically to `Preview`** while pipeline keeps running without panicking.
  3. No active sink → `"no output"` state with the preserved remediation string.

---

## 6. Code Style & Conventions

* Rust 2021 edition, workspace MSRV `1.92`, `cargo fmt`, zero `clippy -D warnings` findings.
* `greencam-gpu` remains `unsafe_code = "forbid"` with zero `#[cfg(target_os)]`.
* `greencam-io` confines `unsafe` to `src/linux/v4l2_sys.rs` with `// SAFETY:` on every block, and wraps all `Output` trait entries in `catch_unwind`.
* Zero per-frame heap allocations in `PackPass::encode`, `OutputReadbackRing`, `OutputReadbackReader::try_consume`, `V4l2LoopbackOutput::submit`, `PipeWireOutput::submit`, and `PreviewSink::submit`.

---

## 7. Testing & Benchmark Strategy

| Test / Bench | Location | What it proves |
| :--- | :--- | :--- |
| GPU pack + 4-slot readback ring (`output_pack_ring`) | `crates/greencam-gpu/tests/output_pack_ring.rs` | Round-trip pixel accuracy (`unpack.wgsl` ↔ `pack.wgsl` within ±1 LSB) for `Yuyv` & `Nv12` across `Limited`/`Full` and `Bt709`/`Bt601`, driver `bytesperline` stride padding, frame-stamp echo watermark encode/decode, and 300-frame zero-alloc `countme` check |
| `V4l2LoopbackOutput` & `PipeWireOutput` & `OutputRouter` unit tests | `crates/greencam-io/src/{preview.rs,linux/v4l2_output.rs,linux/pipewire_output.rs}` | Mock `V4l2OutputBackend`: `V4L2_CAP_VIDEO_OUTPUT` discovery, absent module → verbatim `NeedsSystemInstall` `modprobe` remediation, `bytesperline` readback, `YUYV` default + `NV12` rejection fallback, queue-full drop without blocking, `errno` → `HostError`; Mock `PipeWireBackend`: `Video/Source`+`Camera` props + `pw-v4l2` hint; `OutputRouter`: VirtualCamera → Preview degrade ladder |
| Stalled consumer non-deadlock (`stalled_sink_no_deadlock`) | `crates/greencam-io/tests/stalled_sink_no_deadlock.rs` | Non-ignored headless test: Output Thread holds 1 `Acquired` slot indefinitely while Render cycles 1,500 frames across the 4-slot `OutputReadbackRing` with zero deadlock, zero torn frames, and clean recovery on release (`AM-26`, `AM-29`) |
| Glass-to-glass latency (`latency_glass_to_glass`) | `crates/greencam-io/tests/latency_glass_to_glass.rs` | Non-ignored headless watermark echo test + `#[ignore]` hardware `v4l2loopback` write-and-readback echo test (gated by `#[cfg(all(target_os = "linux", feature = "backend-linux"))]`) measuring median & p95 frame periods against `≤ 3` / `≤ 4` (`AM-15`) plus 2-period stretch variant (`ring depth 2`, `max_buffers = 2`) |
| Framework system gate (`system_gate_framework_p95`) | `crates/greencam-io/tests/system_gate_framework_p95.rs` | Non-ignored headless 300-frame pipeline test + `#[ignore]` real hardware V4L2 capture → M2 layers (5–10) → M3 pack/ring → `v4l2loopback` (Linux-gated as above) reporting per-stage `StageHistogram` median & p95 (`Capture`, `Unpack`, `Composite`, `Pack`, `Output`) against `≤ 11.5 ms` raw YUV / `≤ 22.0 ms` MJPG 30 Hz (`AM-25`) |
| Spike 9.7-3 visual QA (`sink_v4l2loopback_obs_chrome`) | `crates/greencam-io/tests/sink_v4l2loopback_obs_chrome.rs` | `#[ignore]` hardware test (`#[cfg(all(target_os = "linux", feature = "backend-linux"))]`, `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`): writes sustained 1080p60 YUYV mmap frames, prints `bytesperline`, `max_buffers`, PCIe byte ratio (`packed_bytes / rgba_bytes` = 50% YUYV / 37.5% NV12 → 50–62.5% reduction), verifies OBS + Chrome visibility |
| M3 criterion benches (`06` §4, `04` §11) | `crates/greencam-gpu/benches/{pack_yuyv_1080p,pack_nv12_1080p,readback_ring_1080p}.rs` | Reports median **and** p95 for 1080p `pack_yuyv`, `pack_nv12`, and pipelined 4-slot `readback_ring` (target `≤ 1.0 ms` median and p95) |

---

## 8. Boundaries

* **Always do:**
  * Keep `greencam-io` runtime `[dependencies]` `wgpu`-free (`greencam-gpu` only in `[dev-dependencies]`, `00` §3).
  * Use V4L2 `mmap` streaming (`VIDIOC_REQBUFS`/`QUERYBUF`/`QBUF`/`DQBUF`/`STREAMON`) — never `write()` (`01` §5, §9.3).
  * Adopt driver-negotiated `bytesperline` from `VIDIOC_S_FMT` (`AM-33`).
  * Keep `Output::submit` on the Output Thread free of `wgpu` calls, heap allocations, and blocking waits (`AM-29`).
  * Append the written **Spike 9.7-3** conclusion to `docs/greencam_architecture_design_document.md` §9 once measured on real Linux hardware (`AGENTS.md`, `06-roadmap.md` §5).
* **Ask first:**
  * Adding any dependency beyond `pipewire = "0.10"` (`sink-pipewire`).
  * Changing any frozen `greencam-core` contract or `06-roadmap.md` gate threshold.
* **Never do:**
  * Link `virtualcam` (AGPL-3.0) or GStreamer (LGPL/GPL).
  * Spawn `modprobe` or request root/sudo from inside the application (`§9.5`).
  * Combine `BufferUsages::STORAGE | BufferUsages::MAP_READ` on a `wgpu::Buffer` (`AM-29`).
  * Call `wgpu::Device`/`Queue`/`Buffer::unmap` from the Output Thread (`AM-29`).
  * Put `#[cfg(target_os)]` outside `crates/greencam-io/`.

---

## 9. Success Criteria (M3 Exit Gate)

M3 is complete when every condition below is verified with command output:

1. `greencam-gpu` stays `unsafe_code = "forbid"` with zero `#[cfg(target_os)]`; `greencam-io` runtime `[dependencies]` stay `wgpu`-free (`cfg_scan_only_greencam_io` passes).
2. `cargo test --workspace` passes all headless M3 suites (`output_pack_ring`, `stalled_sink_no_deadlock`, headless `latency_glass_to_glass`, headless `system_gate_framework_p95`, and `v4l2_output` / `pipewire_output` / `preview` unit tests).
3. Criterion benches `pack_yuyv_1080p`, `pack_nv12_1080p`, and `readback_ring_1080p` run and report **median and p95** against the M1/M2 baseline (output target `≤ 1.0 ms` median and p95).
4. Hardware tests (`sink_v4l2loopback_obs_chrome`, `system_gate_framework_p95`, `latency_glass_to_glass`) compile cleanly under `--all-targets --all-features` with exact setup comments (`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`); when run on Linux hardware, record:
   * Output median & p95 (`≤ 1.0 ms`), framework system gate (`p95 ≤ 11.5 ms` raw YUV / `≤ 22.0 ms` MJPG 30 Hz, `AM-25`),
   * Glass-to-glass latency (`median ≤ 3`, `p95 ≤ 4` frame periods, plus 2-period stretch measurement, `AM-15`),
   * Negotiated YUYV `bytesperline`, `v4l2loopback` `max_buffers`, and PCIe byte ratio (`01` §4–§5),
   * OBS + Chrome live visual QA confirmation and written **Spike 9.7-3** conclusion appended to design doc §9 (or explicitly report hardware unavailability as an unrun gap per `AGENTS.md`).
5. `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `python3 scripts/check-docs.py --strict`, and `rayloc scan --staged` all exit `0`.

---

## 10. Traceability to Upstream Rulings

| M3 Component | Upstream Refs |
| :--- | :--- |
| WGSL `pack_yuyv` / `pack_nv12` with `16–235`/`16–240` + BT.709/601 uniforms | `01` §4, `04` §7, design doc §3 Stage 1 & Stage 5, AM-17, AM-33 |
| GPU `STORAGE \| COPY_SRC` scratch → 4-slot `MAP_READ \| COPY_DST` mailbox ring (`Published` vs `Acquired`) | `04` §7, `01` §5, design doc §3 Stage 5, AM-26, AM-29 |
| `v4l2loopback` mmap `VIDEO_OUTPUT`, unconditional YUYV, driver `bytesperline`, `max_buffers`, Spike `9.7-3` | `01` §5–§6 & §9, design doc §3 Stage 5, §8.2.2, §9.3, §9.5, §9.7-3, AM-24, AM-33 |
| PipeWire secondary sink (`Video/Source`, `Camera`, `pw-v4l2` diagnostic hint) | `01` §5 & §11 #9, design doc §3 Stage 5, §8.1, §8.2.2, AM-2 |
| Preview coexistence (`SinkKind::Preview`) & fallback ladder | `01` §2 & §5, `05` §5, design doc §9.1 rule 2 & §9.3 |
| Framework system gate (per capture class) & glass-to-glass latency echo | `06` §1–§4, design doc §5, AM-15, AM-25, AM-34 |

---

## 11. M3 Scoping Decisions

No blocking design ambiguities remain before M3 coding starts:

1. **GPU pack + readback lives in `greencam-gpu::output`:** Preserves AM-29 Single GPU Submitter and `00` §3 (`greencam-io` runtime deps stay `wgpu`-free); `greencam-io` consumes `OutputFrame<'_>` slices over `Output` and keeps `greencam-gpu` strictly in `[dev-dependencies]` for M3 cross-crate tests/examples.
2. **Primary `v4l2loopback` YUYV + feature-gated `sink-pipewire`:** Extends M1's `v4l2_sys.rs` (sole `unsafe` module) for `V4L2_BUF_TYPE_VIDEO_OUTPUT` with unconditional `YUYV` (`AM-24`) and driver-negotiated `bytesperline` (`AM-33`); adds `pipewire = "0.10"` behind Linux-only feature `sink-pipewire` alongside CI `apt` packages (`libpipewire-0.3-dev`, `libclang-dev`) so `--all-features` passes CI.
3. **Preview coexistence without `winit`/`egui`:** Defers windowing/UI strictly to M5 (`greencam-ui`, `00` §3); M3 verifies zero-copy preview texture + virtual-camera coexistence inside one `Queue::submit`, provides `PreviewSink` + `OutputRouter`, and ships `examples/m3_vcam_qa.rs` for live OBS + Chrome visual QA.
4. **Test-mode watermark for `AM-15` latency echo:** Disabled by default (`flags & 4 == 0`), toggled only in `latency_glass_to_glass` so production virtual-camera output carries zero altered pixels.
