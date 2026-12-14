---
type: plan
summary: Framework-first milestones M0–M11 and M-C1 with exit tests, measured gates, spikes, amendment ledger
status: await-reviewing
date: 2026-12-14
---

# 06 — Roadmap: milestones, gates, spikes

## 1. What this file is, and the rule that goes with it

This file is the **single source of truth for milestones and gates** in the v2 design. Component and
plane docs point here; they do not carry their own milestone tables, gate numbers, or thresholds.
Where a plane doc states a gate it names the milestone in this file. A gate changes only here, and
only after design doc §5 changes its row with a written number (AGENTS.md: a stage over its budget is
a design-doc change, never a quiet re-baseline). Plane docs follow by pointer, never by copy.
The component map's milestone section is replaced by a pointer to this file (ledger row L8).

Every number below is quoted from design doc §5 (GPU-EP budget rows, §8.2.10 CPU target) or is an
AM-4/AM-5 **proposed** load-time ceiling labelled as a proposal. This file introduces no new numbers.

**SYSTEM GATE** = total active frame time **p95 ≤ 11.5 ms** on the **raw NV12/YUYV capture path**
(§5 total 7.5–11.5 ms, ≥ 5 ms headroom). **The gate is per capture class (AM-25):** with the MJPG
1080p60 row in play the same stages sum to 12.5–16.5 ms, so MJPG 1080p60 is a **30 Hz output path**
with gate **p95 ≤ 22 ms of a 33.3 ms period**. It appears first as an **M3** framework exit test
(Linux end-to-end without AI/plugins), is re-run at **M4/M5** with Tier-1 proof plugins + UI, at
**M6/M7** with live AI matting + Tier-2 interactive proof plugins, and at **M8–M10** across OSes.
Per-stage median gate = the §5 row's median target; per-stage p95 = that row's ceiling (inference
p95 = the §5 "> 8 ms → decouple to 30 Hz" threshold). Median **and** p95, never one run (AGENTS.md).

Frozen facts this roadmap uses, unchanged: **Two top priorities (AM-28)**: (1) top render performance on low-tier consumer hardware, (2) composable multi-layer plugin effects (including optional interactive AI plugins; pay-for-what-you-use, 0 cost when disabled or idle). **Framework-first sequencing (AM-34):** land the core real-time video pipeline and Linux virtual-camera QA output first (**M0 → M1 → M2 → M3**), prove declarative `.gcplug` extensibility (**M4**) and the desktop UI (**M5**) with **1–2 minimal proof plugins** rather than building an effect catalog, and land `greencam-ai` (**M6**) directly ahead of Tier-2 interactive `wasmi` plugins (**M7**, v2.1) so AI never blocks the core framework or visual QA. §5 rows — capture+ingest 1.5 ms; **MJPG 1080p60 planar-YUV decode (`tjDecompressToYUV2`) + upload ≤ 5.0 ms proposed, measured at M1 (AM-14, AM-29)**; inference 3.0–6.0 ms median (decouple > 8 ms; **0 ms when no enabled layer requires AI**, AM-31); control 0.5 ms (0 ms for Tier-1 declarative `.gcplug`; opt-in `wasmi` for Tier-2, AM-32); composite 1.5–2.5 ms (low-tier optimized: 256² mask feather blur, batched overlays, `scale = 0.25 | 0.5`, zero-pass passthrough, AM-28); output 1.0 ms; total 7.5–11.5 ms raw-YUV, 12.5–16.5 ms MJPG (AM-25). §5 also carries the **end-to-end latency** rows (AM-15): median ≤ 3, p95 ≤ 4 frame periods glass-to-glass at the design's depth; the 2-period figure is an **M3** stretch measurement only.
CPU-EP inference fallback = **≤ 50 ms inference cadence (≥ 20 Hz mask) at 256 px input while keeping `wgpu` GPU compositing active** (≤ 3 ms GPU composite, shares 2 / 35 / 2 / 3 / 2 ms, AM-28); **16.67 ms is never a CPU-EP inference target**. Capacities (proposals, verified at **M2**): `max_layers` 32; `max_plugin_shaders` 8; `max_pipelines` 192; `max_uniform_bytes` **65,536 B per plugin per frame (AM-27)**. v2.0 presets are `P360 P720 P1080` (AM-22). Textures: 32 MiB/plugin, 256 MiB/process, 64 array layers (re-decoded from disk on device-lost, AM-29). **Single GPU Submitter (AM-29):** 3-slot `MAP_WRITE | COPY_SRC` ingest ring, 2-slot `MAP_READ | COPY_DST` model-input ring (skip-on-full), `Queue::write_texture` mask upload, 4-slot `MAP_READ | COPY_DST` sink mailbox ring. **Unified workspace MSRV: Rust 1.92 (AM-32)** (`ort 2.0.0-rc.15`, `egui 0.35`, `wasmi`). A crate directory appears in `crates/` only when its code lands and joins `[workspace] members` in the same commit (AGENTS.md).

Out of scope for v2.0.0 — stated as scope: text rendering; plugin signing/revocation (local trust + loop lint + post-TDR quarantine in v2.0); DirectShow source-filter fallback until spike 9.7-2; NDI (feature flag); `P1440`/`P2160` and `DrawCommand`/`CommandBatch`. **Interactive Tier-2 `wasmi` plugins + demand-driven `hands` ROI tracking (Energy Orb proof plugin)** freeze their core contracts at M0 and ship in **M7 (v2.1)**.

Refs (relative, resolving in the integrated v2 tree): [design doc](../greencam_architecture_design_document.md)
§5, §8.2.10, §9.7 · [component map](00-component-map.md) · [io slice](01-io-portability.md) ·
[inference slice](02-inference-plane.md) · [control slice](03-control-plane.md) ·
[render slice](04-render-plane.md) · [ui slice](05-ui-and-virtual-camera.md) ·
[AGENTS.md](../../AGENTS.md).

## 2. Milestones M0–M11 (Framework-First Order, AM-34)

Real capture frames land at M1 and drive every graphics/output gate from **M2 onward**. Only **M0** (and unit-level logic tests) runs solely on mock frames; **no hot-path gate beyond M0 passes on mock data alone**.

| M | Goal | Crates that land | Exit test (named, runnable) | Measured gate (stage · median target · p95 gate) | §9.7 spike settled | Top risk |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| M0 | **Framework contracts & workspace skeleton:** core types (`FrameSeq`, `FrameLayout`, `CapturedMeta`, `OutputFrame`, `ModelOutput`, `TrackingFrame`, `Layer`, `FrameContext`, `UpdateResult`), `MockCapture`, lock-free mailboxes, unified MSRV 1.92 (AM-29…AM-34) | `greencam-core` | `cargo test --workspace`; `mock_loop_300_frames` (headless, countme allocation counter); dependency ladder re-check (`ort = 2.0.0-rc.15`, `egui = 0.35`, `wasmi`) against unified MSRV 1.92 | **No perf numbers at M0** — baseline starts at M1. Gate = zero render-loop allocation growth + all §5 constants + ABI size assertions compiled in core | none — prepares 9.7-4 | headless (llvmpipe-class) numbers are non-gate |
| M1 | **Linux capture + GPU ingest:** V4L2 mmap + deterministic negotiation + stable `bus_info` hot-plug + cancellable shutdown → Render-owned 3-slot `MAP_WRITE \| COPY_SRC` staging ring → WGSL unpack (`16–235`/`16–240` YUV, `0–255` MJPG→planar YUV `tjDecompressToYUV2`, AM-29/AM-33) | `greencam-io` (backend-linux, capture half) | `capture_v4l2_1080p60` — `#[ignore]`; criterion `capture_ingest_1080p` | capture+ingest · median ≤ 1.5 ms · p95 ≤ 1.5 ms (raw YUV); MJPG 1080p60 planar-YUV decode+upload ≤ 5.0 ms (AM-14, AM-25, AM-29); **criterion baseline recorded here** | confirms §8.2.1 | `nokhwa` `decoding`→mozjpeg→`nasm` (§8.2.9); MJPG USB2 bandwidth ceiling (AM-14) |
| M2 | **Single-submitter render framework:** composable free-order `Vec<Layer>`, zero-pass passthrough, 256² mask-res `MatteEdge` plumbing (verified with static/mock mask until M6), batched overlays, `scale = 0.25 \| 0.5`, `naga` loop lint, TDR rebuild + third-party shader quarantine (AM-28…AM-30) | `greencam-gpu` | `composable_layers_real_capture` (passthrough, `PersonCutout` above/below overlays, `BackgroundOnly`/`ForegroundOnly`, batched overlays); `shader_loop_lint`; `device_lost_recovery_quarantine` — `#[ignore]` | composite · median 1.5–2.5 ms at 5–10 layers on real capture · p95 ≤ 2.5 ms (0 ms on passthrough); 256² `MatteEdge` measured; load-time ceilings accepted (`max_layers` 32, `max_pipelines` 192, `max_uniform_bytes` 65,536 B, AM-27) | settles CH-8 (pre-M2 device-lost spike) | hostile shader triggers device reset; quarantine prevents infinite TDR loops (AM-29) |
| M3 | **Linux virtual camera output & visual QA (AM-34):** `v4l2loopback` primary sink (`bytesperline` negotiated) + PipeWire secondary sink, 4-slot `MAP_READ \| COPY_DST` mailbox ring, WGSL YUYV/NV12 pack (`16–235`/`16–240`), live preview coexists — **enables visual QA in OBS + Chrome before plugins, UI, or AI** | `greencam-io` (Linux output backends) | `sink_v4l2loopback_obs_chrome` — `#[ignore]`; **`system_gate_framework_p95`** (framework baseline without AI/plugins); **`latency_glass_to_glass`**; `stalled_sink_no_deadlock` | output · median ≤ 1.0 ms · p95 ≤ 1.0 ms; **framework system gate p95 ≤ 11.5 ms (raw YUV) / ≤ 22 ms of 33.3 ms (MJPG 30 Hz, AM-25)**; glass-to-glass median ≤ 3 · p95 ≤ 4 periods (AM-15, plus 2-period stretch variant); YUYV `bytesperline` + PCIe byte ratio recorded | **9.7-3** | consumers rejecting `RGBA` (§7); `pw-v4l2` diagnostic naming (§8.2.2) |
| M4 | **Tier-1 declarative `.gcplug` plugin framework (AM-32, AM-34):** external package discovery, `manifest.toml` + WGSL + PNG/GIF/LUT loader, 0 Wasm cost, `scale`/`scope`/`requires[]` validation, shader lint — **implement only 1–2 minimal proof plugins** (e.g., 1 color-grade filter + 1 PNG/GIF overlay) to prove composability & portability via M3 visual QA | `greencam-plugin` (Tier 1) | `fixture_declarative_proof_plugins` (1 filter + 1 overlay, 0 Wasm instances, visually QA'd through M3 output); `shader_lint_rejects_unbounded`; `abi_size_assertions` | control · **0.0 ms** Wasm overhead for Tier-1 plugins; system gate re-run with proof plugins active; zero render-loop allocation via countme | none | manifest schema + asset budget enforcement; keep plugin scope strictly minimal (1–2 proofs) |
| M5 | **Desktop UI & Composable Layer Stack Editor:** `winit` + `egui-winit` + `egui-wgpu` (engine-owned device, AM-29), live preview, Layer Stack (**drag-drop reorder, add/remove multi-instance `LayerInstance`s, independent enable/disable, live experimentation with explicit Save / Save-as-Preset / Revert**, **per-layer/capability cost badges**, AM-33/AM-35), dynamic manifest inspector (driven by M4 proof plugins), I/O bar host states | `greencam-ui` + app binary | `inspector_builds_from_fixture_manifest`; `composable_layer_reorder_save_revert`; `ui_delta` (capture-arrival preview capped at 60 fps, shedding to 30 fps under gate pressure) | **UI delta measured and reported at M5** on its own line outside system gate; render composite stays median 1.5–2.5 ms · p95 ≤ 2.5 ms; zero shader recompile on layer reorder | none | `winit` + `egui-wgpu` `Surface` rebuild on `GpuDeviceLost` + Wayland fractional scaling |
| M5b | **Plugin Manager (GitHub/GitLab Install & Hot-Uninstall, AM-35):** background HTTPS installer (`ureq` + `rustls` + `zip`, allowlisted `github.com`/`gitlab.com` + release CDN redirects, pinned tags/assets, `installed.toml` lockfile + extensible `PluginSource`), pre-install permissions preview (`requires[]`, `wasm`, `sha256`, `trusted = false`), zip-slip/size-cap/atomic `.staging/` validation, and safe hot-uninstall UI | `greencam-plugin` (installer module) + `greencam-ui` (Plugin Manager panel) | `plugin_manager_install_reject_zipslip`; `plugin_manager_github_redirect_atomic`; `plugin_manager_hot_uninstall_active_layer` | install/uninstall runs strictly off the render thread (**0 dropped frames** during background download/extract); runtime sandbox stays 100% network-blind | none | GitHub release CDN 302 redirects; Windows open-file handle release during hot-uninstall |
| M6 | **Demand-driven AI Inference Plane (AM-31, AM-34):** MODNet matting + multi-capability scheduler + low-tier EP chain (`TensorRT/CUDA/CoreML/DirectML/OpenVINO/XNNPACK/CPU`, AM-28); sleeps at **0 ms** when no enabled layer requires AI; `greencam-ai` links `core` only; `Queue::write_texture` mask upload — lands directly before M7 so AI never stalls M2–M5 | `greencam-ai` | `matting_modnet_mock_cpu` (unit, incl. 0 ms when 0 subscribers); `matting_on_camera_1080p` — `#[ignore]`; **`system_gate_total_active_p95`** (full pipeline with live matting + proof plugins); criterion `inference_modnet_256` | inference · median 3.0–6.0 ms · **p95 ≤ 8 ms** (decouple > 8 ms); **SYSTEM GATE re-verified with live AI: p95 ≤ 11.5 ms (raw YUV) / ≤ 22 ms (MJPG 30 Hz, AM-25)**; model-input 2-slot read (196,608 B, skip-on-full) + `Queue::write_texture` upload (65,536 B) measured; `MatteEdge` changes verified not to reload session | none — measures §8.3 inference risk | Apple Silicon CoreML unmeasured (§8.3); MIGraphX needs self-built ORT (§8.2.5) |
| M7 *(v2.1)* | **Tier-2 interactive `.gcplug` (`wasmi`) + demand-driven `hands` ROI tracking (AM-31, AM-32, AM-34):** fuel-metered `wasmi` runtime + `active == 0` GPU pass skip + `hands.mediapipe.v1` (`TrackingFrame` + `GestureFlags` + `pts_ns`) — **implement only 1–2 minimal interactive proof plugins** (e.g., Energy Orb `PalmHold → PalmOpen` throw) to prove zero-refactor extensibility | `greencam-plugin` (Tier 2 `wasmi`) + `greencam-ai` (`hands.mediapipe.v1`) | `fixture_energy_orb_proof_plugin` (`PalmHold → PalmOpen` → throw physics; asserts `active == 0` skips GPU pass and disabled plugin = 0 ms AI/Wasm); `wasmi_fuel_exhaustion`; criterion `plugin_update_8_wasmi` | control · median ≤ 0.5 ms across 8 active `wasmi` plugins · p95 ≤ 0.5 ms; **0.0 ms GPU** when `active == 0`; **0.0 ms AI** when plugin disabled; system gate re-verified | none — settles OPEN-3 | multi-model cadence balancing (matting + hands ROI) on low-tier hardware |
| M8 | **Cross-OS seam honesty:** same single-submitter pipeline drives preview on Linux, macOS, Windows with zero `#[cfg(target_os)]` outside `greencam-io` | cross-crate tests only | `preview_demo_linux` / `preview_demo_macos` / `preview_demo_windows` — `#[ignore]`; `cfg_scan_only_greencam_io` | preview delivery reported per OS (median + p95); system gate re-run per capture class (AM-25) on all three OS | **9.7-4** | macOS unsigned dev builds use preview sink (§8.2.8) |
| M9 | **Windows virtual camera output:** `MFCreateVirtualCamera` + registered COM media source (`CurrentUser`), `pts_ns`→`SetSampleTime`, optional `hal-interop` DXGI spike | `greencam-io` (backend-windows) | `mf_virtual_camera_1080p60` — `#[ignore]` (Camera app, OBS, Edge; build ≥ 22000, COM DLL registered) | output · median ≤ 1.0 ms · p95 ≤ 1.0 ms; glass-to-glass latency reported; system gate p95 ≤ 11.5 ms | **9.7-2** | frame-server `MFCreateDXGISurfaceBuffer` acceptance unproven (§9.3) |
| M10 | **macOS virtual camera output:** CMIO camera extension, `pts_ns`→`CMSampleTimingInfo`, optional `hal-interop` Metal→IOSurface spike | `greencam-io` (backend-macos) + Swift/ObjC extension target | `cmio_sink_1080p60` — `#[ignore]` (Zoom + OBS; signed+notarized in `/Applications`; instruments: no `CVPixelBufferLockBaseAddress`) | sustained 1080p60, per-frame p95 reported against §5 rows; proof of no pixel copy; system gate p95 ≤ 11.5 ms | **9.7-1** | multi-client CMIO queue stalls (§9.8) |
| M11 | **Deferred spikes behind feature flags:** DMA-BUF export, NDI bridge | spike branches only | spike branch deliverable = written conclusion appended to design doc | n/a — spike gate is measurement write-up | **9.7-5** | wgpu DMA-BUF export unsound (§8.2.3); NDI runtime install (§9.8) |

Milestone notes (AM-34): **M0–M3 build and visually verify the complete Linux real-time video
processing framework** (capture → composable GPU render → virtual camera + preview QA in OBS/Chrome)
without waiting on AI; **M4** and **M7** each ship **1–2 minimal proof plugins only** to verify
extensibility and composability without spending milestone time building an effect library; **M6**
lands `greencam-ai` directly before **M7** (v2.1 interactive plugins).

## 3. M-C1 — the CPU-EP inference fallback milestone (GPU render plane stays active, AM-28)

Lands alongside or immediately after **M6** (`greencam-ai`):

| M | Goal | Crates that land | Exit test (named, runnable) | Measured gate | Spike it settles | Top risk |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| M-C1 | CPU-EP inference fallback (`XNNPACK`/CPU at 256 px, ≥ 20 Hz mask) while keeping **`wgpu` GPU unpack/compositing/pack active** (no separate CPU software compositor, AM-28); 0 ms AI when matting disabled | `greencam-ai` (XNNPACK/CPU-EP profile) + config downscale clamp (`M256`) | `cpu_ep_fallback_fps_256` — measured on low-tier iGPU + CPU class (Intel i7-13620H / Intel UHD/Iris Xe); criterion `cpu_fallback_profile` | capture+ingest ≤ 2 ms · preprocess+inference+postprocess ≤ 35 ms (decoupled ~20 Hz; 0 ms if matting disabled) · control ≤ 2 ms · **GPU composite ≤ 3 ms** · output ≤ 2 ms · **mask cadence ≤ 50 ms (≥ 20 Hz) while GPU video renders at 30–60 Hz** | closes §5 CPU-EP fallback row (AM-28) | thermal throttling on 15 W laptops when MJPG decode + CPU inference run concurrently |

M-C1 is **reported separately from the GPU-EP budget**: its numbers never enter the 11.5 ms system
gate, are never added to it, and are never compared with 16.67 ms. A PR touching the CPU path reports
median and p95 of the shares above and the measured FPS.

## 4. Method — how every gate in this file is measured

* **Per-stage histogram.** The render thread writes fixed-size `u32` durations (ns) into a pre-sized
  SPSC ring; a fold pass builds buckets per stage: capture → unpack → preprocess → inference →
  control → composite → pack → output. Histograms are built by bucket scan, no allocation.
* **criterion benches** live in `crates/*/benches/` and name the stage: `capture_ingest_1080p`,
  `inference_modnet_256`, `composite_5layers_1080p`, `composite_10layers_1080p`, `pack_yuyv_1080p`,
  `pack_nv12_1080p`, `readback_ring_1080p`, `plugin_update_8_plugins`, `render_loop_alloc`,
  `cpu_fallback_profile`.
* **Median AND p95** for every measured gate, from the histograms and criterion (AGENTS.md). A
  single run never passes a gate.
* **Allocation check.** `render_loop_alloc` uses `countme` on the global allocator and asserts zero
  per-frame growth in the render loop; the **source-scan test** fails if any `create_*` constructor
  (`create_buffer`, `create_texture`, `create_pipeline_layout`, `create_bind_group`, …) appears in the
  frame-loop module source (AGENTS.md: nothing allocates in the render loop).
* **cfg scan test.** `cfg_scan_only_greencam_io` scans crate sources and fails if `#[cfg(target_os)]`
  appears outside `greencam-io` (design doc §9 seam rule, spike 9.7-4).
* **Hardware tests** are `#[ignore]` with their exact setup command in the test comment
  (`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`; force a GPU reset with
  `sudo cat /sys/kernel/debug/dri/0/amdgpu_gpu_recover` on a test-only GPU; Windows media-source
  registration; macOS codesign + notarize, **Allow** at the System Settings › Privacy & Security
  prompt (admin), then enable under General › Login Items & Extensions › Camera Extensions).
  Logic is unit-tested against mock frames at M0 (and unit tests in M4/M6/M7), while every real-time
  frame-time gate from M1 onward runs on real hardware/capture.
* **AGENTS.md gates**, run and reported on every milestone commit:

  ```sh
  cargo fmt --all -- --check
  cargo clippy --locked --all-targets --all-features -- -D warnings
  cargo test --workspace
  cargo bench   # compare against the recorded baseline
  rayloc scan --staged
  ```

* **No baseline before M1.** `cargo bench` has no recorded baseline until the first hot-path crate
  lands, so M0 reports **no perf numbers** (only its non-gate synthetic headless histogram is
  labelled non-gate); M1 records the criterion baseline that `cargo bench` compares against
  thereafter. Synthetic headless (llvmpipe-class) numbers are always labelled non-gate.

## 5. Spikes (design doc §9.7) and the milestone that settles each

| Spike | Acceptance, quoted from §9.7 | Settled at | Notes |
| :--- | :--- | :--- | :--- |
| 9.7-1 macOS | wgpu Metal texture → IOSurface → `CMSampleBuffer` → sink stream → frames visible in Zoom and OBS; 1080p60 sustained, per-frame p95, proof of no pixel copy (no per-frame `CVPixelBufferLockBaseAddress`) | M10 | the numbers land in the M10 gate line |
| 9.7-2 Windows | `MFCreateVirtualCamera` + registered COM media source, `CurrentUser`, 1080p60 in the Camera app, OBS, Edge; end-to-end capture→camera latency; whether the frame server accepts a `MFCreateDXGISurfaceBuffer` (GPU) buffer or forces the 2D CPU path | M9 | the DirectShow fallback stays unspecified until these numbers exist (AM-2) |
| 9.7-3 Linux | v4l2loopback mmap write, YUYV 1080p60, consumed by OBS **and** Chrome (the `exclusive_caps=1` check) | M3 | second Linux output backend `pipewire` reports the same test shape; enables early visual QA before plugins/UI/AI (AM-34) |
| 9.7-4 Seam honesty | the same render thread and the same pipeline code drive preview on all three OS with no `#[cfg]` outside `greencam-io` | M8 | enforced by `cfg_scan_only_greencam_io` |
| 9.7-5 Deferred | DMA-BUF export (§8.2.3), NDI bridge | M11 | behind feature flags |

Per AGENTS.md: a `spike/` branch may be deleted — **its deliverable is a written conclusion appended
to the design doc, not a merged branch**. Spike branches are never merged into `main`.

## 6. Amendment ledger — fixes this roadmap needs in other files

Written here only; this roadmap changes no other file. Owners are the Wave 4b–4f writers.

**Status after the review waves (lead, Dec 2026):** L1, L3, L4, L5, L7, L8 and L9 are **applied** in
the files named; **L10–L14 are applied by the 2026-12-11 architecture review and its audit (AM-13 …
AM-27), each in the same commit as the ruling that requires it**; L2 is applied in the sense the row requires — `04` keeps `max_draw_commands` **128 as
the device total** and `03` §5 states the per-plugin ceiling **16** beside it (8 × 16, AM-4); L6 is
**applied** — the invented 90 % bar is gone and the bar states derive from the gate row in this file.
Rows are kept verbatim below as the record of what the review found.

| # | File:line | Now | Required change |
| :--- | :--- | :--- | :--- |
| L1 | `docs/design/03-control-plane.md:132` | draw commands per frame: `32` trusted / `8` untrusted | trusted default **32 → 16** (AM-4 per-plugin `M=16`); note that 128 is the device total (8 plugins × 16) and lives in `GpuLimits` |
| L2 | `docs/design/04-render-plane.md:135` | `max_draw_commands 128` in the proposals list | keep **128 as the device total** and state the per-plugin ceiling 16 beside it (8 × 16 = 128) |
| L3 | `docs/design/01-io-portability.md:103` | "cut the readback bandwidth by 50–62%" | label as an **estimate to be measured at M6** (the measured byte ratio, median + p95) |
| L4 | `docs/design/01-io-portability.md:85` | "measured ~0.1 ms either way (§8.2.1)" | label as an **estimate**; the number is measured at the M1 (unpack) and M3 (composite) gates |
| L5 | `docs/design/02-inference-plane.md:123` | "256×256×3 f32 = 786 KiB" | fix the KiB/byte slip: state **196,608 B (256² model-input readback)** and 786,432 B (512²); the f32 tensor is 786,432 B = 768 KiB |
| L6 | `docs/design/05-ui-and-virtual-camera.md:56` | "amber ≥ 90% of gate, red > gate" | drop the invented 90% bar: bar states derive from the **11.5 ms system gate** only |
| L7 | `docs/design/05-ui-and-virtual-camera.md:136` | "baseline recorded at M5, then a regression gate of +10%" | drop the invented +10%: M5 records the **measured UI-thread delta** and reports it on its own line, outside the 11.5 ms system gate |
| L8 | `docs/design/00-component-map.md` §5 (milestone table, lines ~177–192) | full milestone table, CPU fallback excluded | replace the table with a **pointer to this file**; keep the map's frozen-constants row |
| L9 | `docs/greencam_architecture_design_document.md` §5 | no CPU-fallback row | add the CPU row (2 / 35 / 2 / 5 / 2 ms of a 50 ms frame, 256 px, ≥ 20 FPS) so M-C1's gate cites a §5 row, not a proposal |
| L10 | `06` §1, §2 M1/M-C1 | MJPG decode "charged to M-C1, never this row" | **applied (AM-14)**: §5 carries the MJPG row, M1 measures it, and the gate is stated per capture class (AM-25) |
| L11 | `06` §1, §2 M2 | "model-input readback, one per frame in the 3-slot mapped ring" | **applied (AM-13)**: 2-slot ping-pong model-input ring + the mask upload enumerated as the fourth CPU contact, both measured at M2 |
| L12 | `06` §2 M3/M4 | 128-device-total command ceilings accepted at the M3/M4 gates | **applied (AM-20/AM-27)**: command ceilings move post-1.0 with the appendix; `max_uniform_bytes` 65,536 B is the v2.0 ceiling accepted at these gates |
| L13 | `06` §2 M6/M7 | no latency gate; preview bar "median ≤ 16.67 ms" | **applied (AM-15/AM-19)**: M6 records glass-to-glass median ≤ 3 · p95 ≤ 4 frame periods with the stretch variant; M7 reports preview delivery with no invented bar |
| L14 | `06` §1 capacities | presets, ring depth, slot ownership unstated | **applied (AM-22/AM-26)**: `P360 P720 P1080` in v2.0; sink-ring slot ownership ruled (publish/release, render skips held slots) |
| L15 | design doc §1, §5, `02` §5, `04` §4/§8 | no explicit low-tier priority; separate CPU software compositor; 1080p 33-tap matte blur; unbatched overlays; missing `OpenVINO`/`XNNPACK` | **applied (AM-28)**: two top priorities codified; GPU render stays active on CPU-EP fallback; 256² mask-res feather blur; overlay batching; `scale = 0.25 \| 0.5`; zero-pass passthrough; `OpenVINO`+`XNNPACK` added |
| L16 | design doc §2, §3, §4, §6, `00`–`05` | 4-thread `wgpu::Queue` submits; invalid `STORAGE \| MAP_READ` & `R8Unorm` storage texture; 3-slot sink deadlock; `eframe` ownership conflict; TDR loop | **applied (AM-29)**: Single GPU Submitter; 3-slot `MAP_WRITE` ingest + MJPG→planar YUV; GPU scratch → `MAP_READ \| COPY_DST` rings; 4-slot sink mailbox; `Queue::write_texture` mask upload; `winit`+`egui-wgpu`; TDR third-party shader quarantine; disk asset re-decode |
| L17 | design doc §3 Stage 4, `00`, `04` §4, `05` §3 | chain-only "DAG" + `PlanRejected` blocked free layering | **applied (AM-30)**: free-order composable `Vec<Layer>` with movable `PersonCutout`, `All \| BackgroundOnly \| ForegroundOnly` scope, every layer independently toggleable |
| L18 | design doc §3 Stage 2, `00`, `02` §1–§8 | `VisionModel::infer` hardcoded single mask; always-on matting; `MatteEdge` triggered ONNX reload; unowned `reset_state()` | **applied (AM-31)**: demand-driven multi-capability `ModelOutput` + timestamped `TrackingFrame`/`GestureFlags` (0 ms when 0 subscribers); multi-model ROI scheduling; `MatteEdge` removed from reload keys; Inference Thread owns `reset_state()` |
| L19 | design doc §3 Stage 3, §9.6, `00`, `03`, `06` | mandatory `wasmtime 36.0.24` JIT + broken same-thread epoch ticker + leftover `CommandBatch` + split 1.88/1.92 MSRV | **applied (AM-32)**: two-tier `.gcplug` (Tier 1 declarative 0 Wasm cost in M4a; Tier 2 opt-in `wasmi` + `active == 0` GPU pass skip in M4b/v2.1); unified MSRV 1.92 |
| L20 | design doc §3 Stage 1, §10 AM-17, `01`, `04`, `05` | YUV `60–255` typo; missing `pts_ns`/aspect/negotiation/shutdown; index-based hot-plug; impossible `egui` UI zero-alloc test; no per-layer cost UX | **applied (AM-33)**: Y `16–235` / UV `16–240` (MJPG `0–255`); `pts_ns` + fallback ranking + `bytesperline` + 256B alignment + stable-ID hot-plug + cancellable shutdown; per-layer/capability cost badges in UI; render-loop-only zero-alloc testing |
| L21 | `06` §1–§7, design doc §10, `00`–`05` | `greencam-ai` at M2 blocked render/output/plugins; Linux output at M6 delayed visual QA; plugin milestones lacked minimal proof-plugin scope | **applied (AM-34)**: framework-first order M0 core → M1 Linux capture → M2 render framework → M3 Linux virtual-camera output & visual QA → M4 Tier-1 `.gcplug` (1–2 proof plugins) → M5 UI → M6 `greencam-ai` → M7 Tier-2 `wasmi` + `hands` (1–2 proof plugins) → M8 cross-OS seam → M9 Windows → M10 macOS → M11 spikes |
| L22 | design doc §4, §10, `00`, `03` §12, `05` §3/§7/§10, `06` §2/§7 | `05` §7 auto-saved on commit/quit (conflicting with live experimentation); params keyed by `plugin_id` blocked multi-instance plugins; remote GitHub/GitLab install/uninstall unspecified | **applied (AM-35)**: `LayerInstance` (`instance_id: u64`), live drag-drop experimentation + explicit Save/Save-as-Preset/Revert (`*` dirty state), and **M5b Plugin Manager** (`ureq`+`rustls`+`zip`, pinned GitHub/GitLab releases + CDN redirects, `installed.toml` + `PluginSource`, `trusted = false`, atomic `.staging/` validation, safe hot-uninstall) |


## 7. Sequencing rules (AM-34, AM-35)

* **Framework-first crate landing order:** M0 `greencam-core` → M1 `greencam-io` (Linux capture) →
  M2 `greencam-gpu` (render framework) → M3 `greencam-io` (Linux virtual-camera outputs & visual QA)
  → M4 `greencam-plugin` (Tier-1 declarative framework + 1–2 proof plugins) → M5 `greencam-ui` +
  app binary (live Layer Stack editor + Save/Revert) → **M5b Plugin Manager** (GitHub/GitLab install
  & hot-uninstall) → M6 `greencam-ai` (demand-driven AI + M-C1 CPU-EP fallback) → M7 `greencam-plugin`
  Tier-2 `wasmi` + `greencam-ai` `hands` (1–2 interactive proof plugins) → M8 cross-OS preview →
  M9 `greencam-io` Windows → M10 `greencam-io` macOS → M11 deferred spikes. A crate directory joins
  `[workspace] members` in the same commit as its code (AGENTS.md).
* **Proof-plugin rule (AM-34):** M4 and M7 each implement **1–2 minimal reference proof plugins**
  only to prove external plugin loading, composability, shader linting, and budget adherence without
  expanding core milestone scope into a broad effect catalog.
* The criterion **baseline is recorded at M1**; every later hot-path PR compares against it, median
  and p95.
* **No merge without measured frame times before and after** (AGENTS.md): a PR touching the hot path
  ships with its numbers, and "no numbers, no merge" applies to every row in §2 above.
* `main` stays linear (`git rebase origin/main`, integrate through a PR, never force-push `main`);
  one commit per plan task, each buildable and formatted, all §4 gates run.
* A stage over its §5 budget is a **design-doc change with a written number**, decided before the
  code, never a re-baselined gate.
* The **design phase closes** when every doc's OPEN items are assigned to a milestone in §2 —
  including pipeline-cache churn (M2), PCIe byte ratio & per-sink strides (M3), `OPEN-8` (M4),
  the UI delta (M5), tensor-binding shape mini-spike (M6), `OPEN-3` (M7), and the §9.7 spikes (§5 above).
