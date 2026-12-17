---
type: plan
summary: Framework-first milestones M0–M11 (incl. M5b) and M-C1 with exit tests, measured gates, spikes, and amendment sync record
status: approved
date: 2026-12-17
---

# 06 — Roadmap: milestones, gates, spikes

## 1. Authority & Gate Rules

This file is the **single source of truth for milestones and gates** in the v2 design (AM-11).
[`00-component-map.md`](00-component-map.md) §5 and every slice doc point here by reference; no
other doc carries milestone tables, gate numbers, or regression thresholds. A gate changes only here,
and only after design doc §5 changes its row with a written number (AGENTS.md: a stage over its
budget is a design-doc change, never a quiet re-baseline).

Every number below comes verbatim from design doc §5 (GPU-EP rows, §8.2.10 CPU target) or is an
AM-4/AM-5 **proposed** load-time ceiling labelled as a proposal. This file introduces no new
numbers.

* **System gate (per capture class, AM-25):**
  * **Raw NV12/YUYV capture path:** total active frame time **p95 ≤ 11.5 ms** (§5 total
    7.5–11.5 ms, ≥ 5 ms headroom).
  * **MJPG 1080p60 capture path (USB2 mainstream):** the same stages sum to 12.5–16.5 ms, so
    MJPG 1080p60 is ruled a **30 Hz output path** with gate **p95 ≤ 22 ms of a 33.3 ms period**.
* **Gate cadence:** first verified at **M3** (Linux framework baseline without AI/plugins), re-run
  at **M4/M5** (Tier-1 proof plugins + UI), **M6/M7** (live AI + Tier-2 interactive proof plugins),
  and **M8–M10** (cross-OS).
* **Per-stage reporting:** median target = §5 row median; p95 gate = row ceiling (inference
  p95 ≤ 8 ms; `> 8 ms` decouples to 30 Hz). Every measured gate reports **median and p95**, never a
  single run (AGENTS.md).

Refs: [design doc](../greencam_architecture_design_document.md) §5, §8.2.10, §9.7, §10 ·
[component map](00-component-map.md) · [io slice](01-io-portability.md) ·
[inference slice](02-inference-plane.md) · [control slice](03-control-plane.md) ·
[render slice](04-render-plane.md) · [ui slice](05-ui-and-virtual-camera.md) ·
[AGENTS.md](../../AGENTS.md).

## 2. Frozen Baseline Summary (Design Doc §5 & §10)

* **Top two priorities (AM-28):** (1) top render performance on low-tier consumer hardware; (2)
  composable multi-layer plugin effects (including optional interactive AI plugins;
  pay-for-what-you-use, **0 ms** when disabled or idle).
* **Framework-first order (AM-34, AM-35):** build and visually QA the Linux real-time pipeline
  framework first (`M0 → M1 → M2 → M3`), verify declarative `.gcplug` (`M4`, **1–2 minimal proof
  plugins**), desktop UI (`M5`), and Plugin Manager (`M5b`), then land `greencam-ai` (`M6` + `M-C1`)
  directly ahead of Tier-2 interactive `wasmi` + `hands` (`M7`, v2.1, **1–2 minimal proof plugins**),
  followed by cross-OS preview (`M8`), Windows (`M9`), macOS (`M10`), and deferred spikes (`M11`).
* **§5 GPU-EP stage rows & latency (AM-14, AM-15, AM-25, AM-28, AM-31, AM-32):**
  * Capture + ingest: `1.5 ms` (raw YUV); MJPG 1080p60 planar-YUV decode (`tjDecompressToYUV2`) +
    upload: `≤ 5.0 ms` (proposed, measured at M1, AM-29).
  * Inference: `3.0–6.0 ms` median (decouple `> 8 ms`; **0 ms** when no enabled layer requires AI).
  * Control: `0 ms` (Tier-1 declarative `.gcplug`); `≤ 0.5 ms` (opt-in Tier-2 `wasmi`).
  * Composite: `1.5–2.5 ms` (256² mask feather blur, batched overlays, `scale = 0.25 | 0.5`,
    zero-pass passthrough).
  * Output: `1.0 ms`.
  * Total active frame time: `7.5–11.5 ms` (raw YUV) / `12.5–16.5 ms` (MJPG).
  * End-to-end glass-to-glass latency: **median ≤ 3, p95 ≤ 4 frame periods** at the design's depth;
    the 2-period figure is an **M3** stretch measurement only.
* **CPU-EP inference fallback (AM-28):** **≤ 50 ms inference cadence (≥ 20 Hz mask)** at 256 px
  input while keeping `wgpu` GPU compositing active (`≤ 3 ms`); shares `2 / 35 / 2 / 3 / 2 ms`
  (`M-C1`). **16.67 ms is never a CPU-EP inference target.**
* **Single GPU Submitter rings, presets & ceilings (AM-22, AM-27, AM-29):**
  * Rings: 3-slot `MAP_WRITE | COPY_SRC` ingest ring; 2-slot `MAP_READ | COPY_DST` model-input ring
    (skip-on-full: `196,608 B` at 256², `786,432 B` at 512²); `Queue::write_texture` mask upload;
    4-slot `MAP_READ | COPY_DST` sink mailbox ring (published vs acquired).
  * v2.0 presets: `P360 P720 P1080`.
  * Capacities (proposals verified at **M2**): `max_layers` 32, `max_plugin_shaders` 8,
    `max_pipelines` 192, textures `32 MiB/plugin` / `256 MiB/process` / `64` array layers (disk
    re-decode on device-lost). **Frozen:** `max_uniform_bytes` = **65,536 B per plugin per frame**.
* **Workspace & v2.0 scope (AM-32, AM-34):** unified MSRV **Rust 1.92** (`ort 2.0.0-rc.15`,
  `egui 0.35`, `wasmi`). Crates join `crates/` and `[workspace] members` only when code lands
  (AGENTS.md). Out of scope for v2.0.0: text rendering; plugin signing/revocation (local trust + loop
  lint + post-TDR quarantine in v2.0); DirectShow source-filter fallback until spike 9.7-2;
  NDI/Syphon (`SinkKind::Bridge` feature flags); `P1440`/`P2160`; `DrawCommand`/`CommandBatch`.
  Tier-2 `wasmi` + `hands` ROI tracking freeze core contracts at M0 and ship in **M7 (v2.1)**.

## 3. Milestones M0–M11 & M-C1 (Framework-First Order, AM-34)

Real capture frames land at M1 and drive every graphics/output gate from **M2 onward**. Only **M0**
(and unit-level logic tests) runs solely on mock frames; **no hot-path gate beyond M0 passes on
mock data alone**.

| M | Goal | Crates that land | Exit test (named, runnable) | Measured gate (stage · median target · p95 gate) | §9.7 spike / OPEN settled | Top risk |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| M0 | **Framework contracts & workspace skeleton:** core types (`FrameSeq`, `FrameLayout`, `CapturedMeta`, `OutputFrame`, `ModelOutput`, `TrackingFrame`, `LayerInstance`, `FrameContext`, `UpdateResult`), `MockCapture`, lock-free mailboxes, unified MSRV 1.92 (AM-29…AM-35) | `greencam-core` | `cargo test --workspace`; `mock_loop_300_frames` (headless, countme allocation counter); dependency ladder re-check (`ort = 2.0.0-rc.15`, `egui = 0.35`, `wasmi`) against MSRV 1.92 | **No perf numbers at M0** — baseline starts at M1. Gate = zero render-loop allocation growth + all §5 constants + ABI size assertions compiled in core | none — prepares 9.7-4 | headless (llvmpipe-class) numbers are non-gate |
| M1 | **Linux capture + GPU ingest:** V4L2 mmap + deterministic negotiation + stable `bus_info` hot-plug + cancellable shutdown → Render-owned 3-slot `MAP_WRITE \| COPY_SRC` staging ring → WGSL unpack (`16–235`/`16–240` YUV, `0–255` MJPG→planar YUV `tjDecompressToYUV2`, AM-29/AM-33) | `greencam-io` (backend-linux, capture half) | `capture_v4l2_1080p60` — `#[ignore]`; criterion `capture_ingest_1080p` | capture+ingest · median ≤ 1.5 ms · p95 ≤ 1.5 ms (raw YUV; unpack ~0.1 ms estimate verified here); MJPG 1080p60 planar-YUV decode+upload ≤ 5.0 ms (proposed, AM-14/AM-25/AM-29); **criterion baseline recorded here** | confirms §8.2.1 | `nokhwa` `decoding`→mozjpeg→`nasm` (§8.2.9); MJPG USB2 bandwidth ceiling (AM-14) |
| M2 | **Single-submitter render framework:** composable free-order `Vec<Layer>`, zero-pass passthrough, 256² mask-res `MatteEdge` plumbing (verified with static/mock mask until M6), batched overlays, `scale = 0.25 \| 0.5`, `naga` loop lint, TDR rebuild + third-party shader quarantine (AM-28…AM-30) | `greencam-gpu` | `composable_layers_real_capture` (passthrough, `PersonCutout` above/below overlays, `BackgroundOnly`/`ForegroundOnly`, batched overlays); `shader_loop_lint`; `device_lost_recovery_quarantine` — `#[ignore]` | composite · median 1.5–2.5 ms at 5–10 layers on real capture · p95 ≤ 2.5 ms (0 ms on passthrough); 256² `MatteEdge` + pipeline-cache churn measured; load-time ceilings accepted (`max_layers` 32, `max_pipelines` 192, texture budgets 32/256 MiB, `max_uniform_bytes` 65,536 B, AM-27) | settles CH-6, CH-8 (pre-M2 device-lost spike), CH-10, OPEN-UI-4 | hostile shader triggers device reset; quarantine prevents infinite TDR loops (AM-29) |
| M3 | **Linux virtual camera output & visual QA (AM-34):** `v4l2loopback` primary sink (`bytesperline` negotiated) + PipeWire secondary sink, 4-slot `MAP_READ \| COPY_DST` mailbox ring, WGSL YUYV/NV12 pack (`16–235`/`16–240`), live preview coexists — **enables visual QA in OBS + Chrome before plugins, UI, or AI** | `greencam-io` (Linux output backends) | `sink_v4l2loopback_obs_chrome` — `#[ignore]`; **`system_gate_framework_p95`** (framework baseline without AI/plugins); **`latency_glass_to_glass`**; `stalled_sink_no_deadlock` | output · median ≤ 1.0 ms · p95 ≤ 1.0 ms; **framework system gate p95 ≤ 11.5 ms (raw YUV) / ≤ 22 ms of 33.3 ms (MJPG 30 Hz, AM-25)**; glass-to-glass median ≤ 3 · p95 ≤ 4 periods (AM-15, plus 2-period stretch variant); YUYV `bytesperline` + `v4l2loopback` `max_buffers` + PCIe byte ratio recorded | **9.7-3** + Linux stride row (`01` §5) | consumers rejecting `RGBA` (§7); `pw-v4l2` diagnostic naming (§8.2.2) |
| M4 | **Tier-1 declarative `.gcplug` plugin framework (AM-32, AM-34):** external package discovery, `manifest.toml` + WGSL + PNG/GIF/LUT loader, 0 Wasm cost, `scale`/`scope`/`requires[]` validation, shader lint — **implement only 1–2 minimal proof plugins** (e.g., 1 color-grade filter + 1 PNG/GIF overlay) to prove composability & portability via M3 visual QA | `greencam-plugin` (Tier 1) | `fixture_declarative_proof_plugins` (1 filter + 1 overlay, 0 Wasm instances, visually QA'd through M3 output); `shader_lint_rejects_unbounded`; `abi_size_assertions` | control · **0.0 ms** Wasm overhead for Tier-1 plugins; system gate re-run with proof plugins active; uniform slots verified against `GpuLimits` (OPEN-8); zero render-loop allocation via countme | verifies OPEN-8 uniform slots | manifest schema + asset budget enforcement; keep plugin scope strictly minimal (1–2 proofs) |
| M5 | **Desktop UI & Composable Layer Stack Editor:** `winit` + `egui-winit` + `egui-wgpu` (engine-owned device, AM-29), live preview, Layer Stack (**drag-drop reorder, add/remove multi-instance `LayerInstance`s, independent enable/disable, live experimentation with explicit Save / Save-as-Preset / Revert**, **per-layer/capability cost badges**, AM-33/AM-35), dynamic manifest inspector (driven by M4 proof plugins), I/O bar host states | `greencam-ui` + app binary | `inspector_builds_from_fixture_manifest`; `composable_layer_reorder_save_revert`; `ui_delta` (capture-arrival preview capped at 60 fps, shedding to 30 fps under gate pressure) | **UI delta measured and reported at M5** on its own line outside system gate; render composite stays median 1.5–2.5 ms · p95 ≤ 2.5 ms; zero shader recompile on layer reorder | settles OPEN-UI-2, OPEN-UI-5, OPEN-UI-10, `01` #7 | `winit` + `egui-wgpu` `Surface` rebuild on `GpuDeviceLost` + Wayland fractional scaling |
| M5b | **Plugin Manager (GitHub/GitLab Install & Hot-Uninstall, AM-35):** background HTTPS installer (`ureq` + `rustls` + `zip`, allowlisted `github.com`/`gitlab.com` + release CDN redirects, pinned tags/assets, `installed.toml` lockfile + extensible `PluginSource`), pre-install permissions preview (`requires[]`, `wasm`, `sha256`, `trusted = false`), zip-slip/size-cap/atomic `.staging/` validation, and safe hot-uninstall UI | `greencam-plugin` (installer module) + `greencam-ui` (Plugin Manager panel) | `plugin_manager_install_reject_zipslip`; `plugin_manager_github_redirect_atomic`; `plugin_manager_hot_uninstall_active_layer` | install/uninstall runs strictly off the render thread (**0 dropped frames** during background download/extract); runtime sandbox stays 100% network-blind | none | GitHub release CDN 302 redirects; Windows open-file handle release during hot-uninstall |
| M6 | **Demand-driven AI Inference Plane (AM-31, AM-34):** MODNet matting + multi-capability scheduler + low-tier EP chain (`TensorRT/CUDA/CoreML/DirectML/OpenVINO/XNNPACK/CPU`, AM-28); sleeps at **0 ms** when no enabled layer requires AI; `greencam-ai` links `core` only; `Queue::write_texture` mask upload — lands directly before M7 so AI never stalls M2–M5 | `greencam-ai` | `matting_modnet_mock_cpu` (unit, incl. 0 ms when 0 subscribers); `matting_on_camera_1080p` — `#[ignore]`; **`system_gate_total_active_p95`** (full pipeline with live matting + proof plugins); criterion `inference_modnet_256` | inference · median 3.0–6.0 ms · **p95 ≤ 8 ms** (decouple `> 8 ms`); **SYSTEM GATE re-verified with live AI: p95 ≤ 11.5 ms (raw YUV) / ≤ 22 ms (MJPG 30 Hz, AM-25)**; model-input 2-slot read (`196,608 B`, skip-on-full) + `Queue::write_texture` upload (`65,536 B`) measured; `MatteEdge` changes verified not to reload session | settles `02` #6 (`ort` binding) & #11 (TRT cache) | Apple Silicon CoreML unmeasured (§8.3); MIGraphX needs self-built ORT (§8.2.5) |
| M7 *(v2.1)* | **Tier-2 interactive `.gcplug` (`wasmi`) + demand-driven `hands` ROI tracking (AM-31, AM-32, AM-34):** fuel-metered `wasmi` runtime + `active == 0` GPU pass skip + `hands.mediapipe.v1` (`TrackingFrame` + `GestureFlags` + `pts_ns`) — **implement only 1–2 minimal interactive proof plugins** (e.g., Energy Orb `PalmHold → PalmOpen` throw) to prove zero-refactor extensibility | `greencam-plugin` (Tier 2 `wasmi`) + `greencam-ai` (`hands.mediapipe.v1`) | `fixture_energy_orb_proof_plugin` (`PalmHold → PalmOpen` → throw physics; asserts `active == 0` skips GPU pass and disabled plugin = 0 ms AI/Wasm); `wasmi_fuel_exhaustion`; criterion `plugin_update_8_wasmi` | control · median ≤ 0.5 ms across 8 active `wasmi` plugins · p95 ≤ 0.5 ms; **0.0 ms GPU** when `active == 0`; **0.0 ms AI** when plugin disabled; system gate re-verified | settles OPEN-3 | multi-model cadence balancing (matting + hands ROI) on low-tier hardware |
| M8 | **Cross-OS seam honesty:** same single-submitter pipeline drives preview on Linux, macOS, Windows with zero `#[cfg(target_os)]` outside `greencam-io` | cross-crate tests only | `preview_demo_linux` / `preview_demo_macos` / `preview_demo_windows` — `#[ignore]`; `cfg_scan_only_greencam_io` | preview delivery reported per OS (median + p95); system gate re-run per capture class (AM-25) on all three OS | **9.7-4** | macOS unsigned dev builds use preview sink (§8.2.8) |
| M9 | **Windows virtual camera output:** `MFCreateVirtualCamera` + registered COM media source (`CurrentUser`), `pts_ns`→`SetSampleTime`, optional `hal-interop` DXGI spike | `greencam-io` (backend-windows) | `mf_virtual_camera_1080p60` — `#[ignore]` (Camera app, OBS, Edge; build ≥ 22000, COM DLL registered) | output · median ≤ 1.0 ms · p95 ≤ 1.0 ms; glass-to-glass latency + stride recorded (`01` §5); system gate p95 ≤ 11.5 ms | **9.7-2** + `01` #2, #8, #11 | frame-server `MFCreateDXGISurfaceBuffer` acceptance unproven (§9.3) |
| M10 | **macOS virtual camera output:** CMIO camera extension, `pts_ns`→`CMSampleTimingInfo`, optional `hal-interop` Metal→IOSurface spike | `greencam-io` (backend-macos) + Swift/ObjC extension target | `cmio_sink_1080p60` — `#[ignore]` (Zoom + OBS; signed+notarized in `/Applications`; instruments: no `CVPixelBufferLockBaseAddress`) | sustained 1080p60, per-frame p95 reported against §5 rows; proof of no pixel copy; stride recorded (`01` §5); system gate p95 ≤ 11.5 ms | **9.7-1** + C7, `01` #1, #12 | multi-client CMIO queue stalls (§9.8) |
| M11 | **Deferred spikes behind feature flags:** DMA-BUF export, NDI/Syphon bridge UX | spike branches only | spike branch deliverable = written conclusion appended to design doc | n/a — spike gate is measurement write-up | **9.7-5** + `01` #3, #4, CH-7, OPEN-UI-8 | wgpu DMA-BUF export unsound (§8.2.3); NDI runtime install (§9.8) |

### M-C1 — CPU-EP inference fallback (GPU render plane stays active, AM-28)

Lands alongside or immediately after **M6** (`greencam-ai`):

| M | Goal | Crates that land | Exit test (named, runnable) | Measured gate | Spike / §5 row settled | Top risk |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| M-C1 | CPU-EP inference fallback (`XNNPACK`/CPU at 256 px, ≥ 20 Hz mask) while keeping **`wgpu` GPU unpack/compositing/pack active** (no separate CPU software compositor, AM-28); 0 ms AI when matting disabled | `greencam-ai` (XNNPACK/CPU-EP profile) + config downscale clamp (`M256`) | `cpu_ep_fallback_fps_256` — measured on low-tier iGPU + CPU class (Intel i7-13620H / Intel UHD/Iris Xe); criterion `cpu_fallback_profile` | capture+ingest ≤ 2 ms · preprocess+inference+postprocess ≤ 35 ms (decoupled ~20 Hz; 0 ms if matting disabled) · control ≤ 2 ms · **GPU composite ≤ 3 ms** · output ≤ 2 ms · **mask cadence ≤ 50 ms (≥ 20 Hz) while GPU video renders at 30–60 Hz** | closes §5 CPU-EP fallback row (AM-28) | thermal throttling on 15 W laptops when MJPG decode + CPU inference run concurrently |

M-C1 is **reported separately from the GPU-EP budget**: its numbers never enter the 11.5 ms system
gate, are never added to it, and are never compared with 16.67 ms. A PR touching the CPU path reports
median and p95 of the shares above and the measured FPS.

## 4. Verification & Measurement Method

* **Per-stage histogram.** The render thread writes fixed-size `u32` durations (ns) into a pre-sized
  SPSC ring; a fold pass builds buckets per stage: `capture → unpack → preprocess → inference →
  control → composite → pack → output`. Histograms are built by bucket scan with zero allocation.
* **Criterion benches** live in `crates/*/benches/`:
  * Primary milestone benches: `capture_ingest_1080p`, `inference_modnet_256`,
    `composite_5layers_1080p`, `composite_10layers_1080p`, `pack_yuyv_1080p`, `pack_nv12_1080p`,
    `readback_ring_1080p`, `plugin_update_8_wasmi`, `render_loop_alloc`, `cpu_fallback_profile`.
  * Crate sub-stage benches: `unpack_1080p` and `matte_edge_256` (`04` §11); `preprocess_256`,
    `infer_modnet_cpu`, `infer_modnet_gpu_ep`, `postprocess_mask_write`, and `first_run_warmup`
    (`02` §10).
* **Median AND p95** for every measured gate, from histograms and criterion (AGENTS.md). A single
  run never passes a gate.
* **Allocation check.** `render_loop_alloc` uses `countme` on the global allocator and asserts zero
  per-frame growth in the video render loop (never applied to `egui` UI tessellation, AM-33); the
  **source-scan test** fails if any `create_*` constructor (`create_buffer`, `create_texture`,
  `create_pipeline_layout`, `create_bind_group`, …) appears in the frame-loop module source.
* **`cfg_scan_only_greencam_io`** scans crate sources and fails if `#[cfg(target_os)]` appears
  outside `greencam-io` (design doc §9 seam rule, spike 9.7-4).
* **Hardware tests** are `#[ignore]` with their exact setup command in the test comment
  (`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`; force a GPU reset with
  `sudo cat /sys/kernel/debug/dri/0/amdgpu_gpu_recover` on a test-only GPU; Windows media-source
  registration; macOS codesign + notarize, **Allow** at System Settings › Privacy & Security (admin),
  then enable under General › Login Items & Extensions › Camera Extensions). Logic is unit-tested
  against mock frames at M0 and unit suites across M4–M7; real-time frame-time gates from M1 onward
  run on real hardware/capture.
* **AGENTS.md local gates**, run and reported on every milestone commit:

  ```sh
  cargo fmt --all -- --check
  cargo clippy --locked --all-targets --all-features -- -D warnings
  cargo test --workspace
  cargo bench   # compare against the recorded baseline
  python3 scripts/check-docs.py
  rayloc scan --staged
  ```

* **No baseline before M1.** `cargo bench` has no recorded baseline until the first hot-path crate
  lands at M1, so M0 reports **no perf numbers** (synthetic headless histograms are labelled
  non-gate). M1 records the criterion baseline that `cargo bench` compares against thereafter.

## 5. Spikes (§9.7) & Milestone Ownership

| Spike | Acceptance, quoted from §9.7 | Settled at | Notes |
| :--- | :--- | :--- | :--- |
| 9.7-1 macOS | wgpu Metal texture → IOSurface → `CMSampleBuffer` → sink stream → frames visible in Zoom and OBS; 1080p60 sustained, per-frame p95, proof of no pixel copy (no per-frame `CVPixelBufferLockBaseAddress`) | M10 | numbers land in the M10 gate line |
| 9.7-2 Windows | `MFCreateVirtualCamera` + registered COM media source, `CurrentUser`, 1080p60 in the Camera app, OBS, Edge; end-to-end capture→camera latency; whether the frame server accepts a `MFCreateDXGISurfaceBuffer` (GPU) buffer or forces the 2D CPU path | M9 | DirectShow fallback stays unspecified until these numbers exist (AM-2) |
| 9.7-3 Linux | v4l2loopback mmap write, YUYV 1080p60, consumed by OBS **and** Chrome (the `exclusive_caps=1` check) | M3 | second Linux output backend `pipewire` reports the same test shape; enables early visual QA before plugins/UI/AI (AM-34) |
| 9.7-4 Seam honesty | the same render thread and the same pipeline code drive preview on all three OS with no `#[cfg]` outside `greencam-io` | M8 | enforced by `cfg_scan_only_greencam_io` |
| 9.7-5 Deferred | DMA-BUF export (§8.2.3), NDI bridge | M11 | behind feature flags |

Per AGENTS.md: a `spike/` branch may be deleted — **its deliverable is a written conclusion appended
to the design doc, not a merged branch**. Spike branches are never merged into `main`.

## 6. Contributor Rules & Design-Phase Closure

* **Proof-plugin rule (AM-34):** M4 and M7 each implement **1–2 minimal reference proof plugins**
  only, proving external plugin discovery, composability, shader linting, and budget adherence without
  expanding core milestones into a broad effect catalog.
* **Criterion & PR gate rules:** M1 records the `cargo bench` baseline; every subsequent hot-path PR
  reports before/after median and p95 numbers ("no numbers, no merge", AGENTS.md).
* **Branch & commit hygiene:** keep `main` linear (`git rebase origin/main`, integrate through a PR,
  never force-push `main`); one commit per plan task, buildable and formatted, all §4 gates run.
* **Budget rule:** a stage over its §5 budget requires a **design-doc change with a written number**
  before code lands — never a re-baselined gate.
* **Design-phase open-item assignment (every `OPEN` item across `00`–`05` maps to a §3/§5 milestone or post-1.0):**
  * `M0`: `PermissionState` variants (`00` §2)
  * `M2`: `GpuLimits` ceilings & texture budgets (`04` CH-6, `05` OPEN-UI-4), `MatteEdge` 256² cost (`04` CH-6), pipeline-cache churn (`04` CH-10), pre-M2 device-lost trigger (`04` CH-8)
  * `M3`: Linux `v4l2loopback` format/stride & `max_buffers` (`01` §5), PCIe byte ratio (`01` §4), spike `9.7-3`
  * `M4`: uniform slot verification against `GpuLimits` (`03` OPEN-8)
  * `M5`: UI-thread delta, `PipelineConfig` field schema (`05` OPEN-UI-2), Wayland fractional scaling (`05` OPEN-UI-5), histogram window / `TIMESTAMP_QUERY` fallback (`05` OPEN-UI-10), Win32 Insider camera prompt UX (`01` #7)
  * `M6`: `ort` IO-binding shape (`02` #6), TensorRT engine-cache persistence (`02` #11)
  * `M7` *(v2.1)*: 8-plugin `wasmi` `update()` cost (`03` OPEN-3)
  * `M8`: cross-OS preview delivery & seam honesty (`9.7-4`)
  * `M9`: Windows MF virtual camera & DXGI buffer spike (`9.7-2`, `01` #2), HKLM COM installer split (`01` #8), DirectShow fallback decision (`01` #11)
  * `M10`: macOS CMIO extension & IOSurface spike (`9.7-1`, `00` C7), multi-client queue stalls (`01` #1), dev-build loop (`01` #12)
  * `M11`: DMA-BUF export (`9.7-5`, `01` #4, `04` CH-7), `wgpu` external-memory export (`01` #3), NDI/Syphon bridge picker UX (`05` OPEN-UI-8)
  * `post-1.0`: `.gcplug` cryptographic signature format & trust root (`03` OPEN-7)

## 7. Amendment & Sync Record (L1–L22 — All Applied & Verified)

All rows below are **historical verification records**, not pending to-dos. Every target file
mentioned below has been checked and synced in place so a reader inspecting any doc directly sees the
active ruling without needing to read this roadmap. Early Wave-4 rows that were later superseded by
subsequent AM rulings preserve their original ID and record the final active state.

| # | Target doc & section | Original gap | Final state & sync verification |
| :--- | :--- | :--- | :--- |
| L1 | `03-control-plane.md` §6 | draw commands per frame listed `32` trusted / `8` untrusted | Applied `32 → 16`, then **superseded by AM-20/AM-27/AM-32**: `DrawCommand` retired from v2.0; `max_uniform_bytes = 65,536 B` + `shader passes per plugin` (`4` trusted / `2` untrusted) verified in `03` §6 |
| L2 | `04-render-plane.md` §6 | `max_draw_commands 128` in `GpuLimits` proposals | Applied device total vs per-plugin note, then **superseded by AM-20/AM-27**: `max_draw_commands` moved post-1.0; `GpuLimits.max_uniform_bytes = 65,536 B` frozen in `04` §6 |
| L3 | `01-io-portability.md` §4; design doc §3 Stage 5 | `"cut readback bandwidth by 50–62%"` stated without estimate/milestone qualifier | Applied and synced to **AM-34**: labelled as an **estimate** measured at **M3** in both `01` §4 and design doc §3 Stage 5 |
| L4 | `01-io-portability.md` §3; `04-render-plane.md` §1, §10 | `"measured ~0.1 ms either way (§8.2.1)"` | Applied and synced: labelled as an **estimate** measured at **M1** in `01` §3 and `04` §1/§10 |
| L5 | `02-inference-plane.md` §4 | `"256×256×3 f32 = 786 KiB"` KiB/byte slip | Applied and verified in `02` §4: **`196,608 B`** (`256²` RGB8 slot) / `786,432 B` (`512²`), and CPU-side `f32` NCHW tensor **`786,432 B = 768 KiB`** |
| L6 | `05-ui-and-virtual-camera.md` §4 | invented `"amber ≥ 90% of gate, red > gate"` threshold | Applied and verified in `05` §4: 90% bar removed; bar states derive from the per-capture-class system gate in `06-roadmap.md` (AM-25) |
| L7 | `05-ui-and-virtual-camera.md` §9 | invented `"baseline recorded at M5, then +10% regression gate"` | Applied and verified in `05` §9: +10% rule removed; M5 records the measured UI-thread delta on its own line outside the system gate |
| L8 | `00-component-map.md` §5 | full milestone table duplicated in component map | Applied and verified in `00` §5: replaced by a pointer to `06-roadmap.md`, keeping frozen budget constants in `00` §2 |
| L9 | `greencam_architecture_design_document.md` §5; `02-inference-plane.md` §11 #4 | no CPU-fallback row in §5 | Applied, then updated by **AM-28**: §5 carries the CPU-EP fallback table (**`2 / 35 / 2 / 3 / 2 ms`** of a 50 ms frame, 256 px, ≥ 20 FPS, `wgpu` GPU composite ≤ 3 ms active) synced across design doc §5, `02` §11, and `06` §3 M-C1 |
| L10 | `06` §1–§3 (M1, M-C1) | MJPG decode `"charged to M-C1, never this row"` | Applied (**AM-14, AM-25**): §5 carries the MJPG row (≤ 5.0 ms, measured at M1) and rules MJPG 1080p60 a 30 Hz path (p95 ≤ 22 ms) |
| L11 | `06` §2, §3 (M6); `02` §11 #3 | single-slot / 3-slot model-input readback confusion | Applied (**AM-13, AM-29, AM-34**): 2-slot `MAP_READ` model-input ring + `Queue::write_texture` mask upload enumerated and measured at **M6** (synced in `02` §11 #3 and design doc §10 AM-13) |
| L12 | `06` §3 (M2, M4) | 128-device-total command ceilings at M3/M4 gates | Applied (**AM-20, AM-27, AM-34**): command ceilings retired post-1.0; `max_uniform_bytes = 65,536 B` accepted at **M2** and verified with plugins at **M4** |
| L13 | `06` §3 (M3, M5, M8); design doc §5; `01` §11 #15 | no latency gate; invented preview `"median ≤ 16.67 ms"` | Applied (**AM-15, AM-19, AM-34**): glass-to-glass latency (`median ≤ 3 · p95 ≤ 4` periods + 2-period stretch) measured at **M3** and re-run at **M9/M10** (synced in design doc §5 and `01` §11 #15); preview reported at **M5**/**M8** with no invented threshold |
| L14 | `06` §2; design doc §5 | presets, sink-ring depth & ownership unstated | Applied (**AM-22, AM-26, AM-29**): `P360 P720 P1080` in v2.0; 4-slot sink mailbox ring (published vs acquired, render skips held slots) synced in design doc §3/§5 |
| L15 | design doc §1, §5, `02` §5/§11, `04` §4/§8 | no low-tier priority; separate CPU compositor; 1080p matte blur; unbatched overlays; missing `OpenVINO`/`XNNPACK` | Applied (**AM-28**): two top priorities codified; GPU render stays active on CPU-EP fallback (`2/35/2/3/2`); 256² mask feather blur; overlay batching; `scale = 0.25 \| 0.5`; zero-pass passthrough; `OpenVINO` + `XNNPACK` added |
| L16 | design doc §2–§7, §10; `00`–`05` | 4-thread `wgpu::Queue` submits; invalid `STORAGE \| MAP_READ` & `R8Unorm` storage texture; 3-slot sink deadlock; `eframe` conflict; TDR loop | Applied (**AM-29**): Single GPU Submitter; 3-slot `MAP_WRITE` ingest + MJPG→planar YUV; GPU scratch → `MAP_READ \| COPY_DST` rings; 4-slot sink mailbox; `Queue::write_texture` mask upload; `winit`+`egui-wgpu`; TDR third-party shader quarantine; disk asset re-decode; superseded `00` §6 & `02` §11 notes updated |
| L17 | design doc §3 Stage 4; `00`, `04` §4, `05` §3 | chain-only `"DAG"` + `PlanRejected` blocked free layering | Applied (**AM-30**): free-order composable `Vec<Layer>` with movable `PersonCutout`, `All \| BackgroundOnly \| ForegroundOnly` scope, every layer independently toggleable; stale `DAG`/`RenderPlan` refs removed from `00` §4 |
| L18 | design doc §3 Stage 2; `00`, `02` §1–§8, §11 | `VisionModel::infer` hardcoded single mask; always-on matting; `MatteEdge` triggered ONNX reload; unowned `reset_state()` | Applied (**AM-31**): demand-driven multi-capability `ModelOutput` + timestamped `TrackingFrame`/`GestureFlags` (0 ms when 0 subscribers); multi-model ROI scheduling; `MatteEdge` removed from reload keys; Inference Thread owns `reset_state()`; `02` §11 #7 synced |
| L19 | design doc §3 Stage 3, §5, §9.6; `00`, `03`, `06` | mandatory `wasmtime 36.0.24` JIT + broken Control Thread epoch ticker + leftover `CommandBatch` + split 1.88/1.92 MSRV | Applied (**AM-32, AM-34**): two-tier `.gcplug` (Tier 1 declarative 0 Wasm cost in **M4**; Tier 2 opt-in `wasmi` + `active == 0` GPU pass skip in **M7 / v2.1**); Render+UI Thread execution; unified MSRV 1.92; stale `00` §4/§6, `02` §11, and design doc §5 Control Thread refs synced |
| L20 | design doc §3 Stage 1, §10 AM-17; `01`, `04`, `05` | YUV `60–255` typo; missing `pts_ns`/aspect/negotiation/shutdown; index-based hot-plug; impossible `egui` UI zero-alloc test; no per-layer cost UX | Applied (**AM-33**): Y `16–235` / UV `16–240` (MJPG `0–255`); `pts_ns` + fallback ranking + `bytesperline` + 256B alignment + stable-ID hot-plug + cancellable shutdown; per-layer/capability cost badges in UI; render-loop-only zero-alloc testing |
| L21 | `06` §1–§7; design doc §3/§5/§6/§9/§10; `00`–`05` | `greencam-ai` at M2 blocked render/output/plugins; Linux output at M6 delayed visual QA; plugin milestones lacked minimal proof-plugin scope | Applied (**AM-34**): framework-first order `M0 core → M1 Linux capture → M2 render framework → M3 Linux virtual-camera output & visual QA → M4 Tier-1 .gcplug (1–2 proofs) → M5 UI → M5b Plugin Manager → M6 greencam-ai (+ M-C1) → M7 Tier-2 wasmi + hands (1–2 proofs) → M8 cross-OS preview → M9 Windows → M10 macOS → M11 spikes`; all stale milestone refs across design doc & `00`–`05` synced |
| L22 | design doc §4, §10; `00`, `03` §12, `04`, `05`, `06` | `05` §7 auto-saved on commit/quit; params keyed by `plugin_id` blocked multi-instance plugins; remote GitHub/GitLab install/uninstall unspecified | Applied (**AM-35**): `LayerInstance` (`instance_id: u64`, synced across `00`, `04`, `05`), live drag-drop experimentation + explicit Save/Save-as-Preset/Revert (`*` dirty state), and **M5b Plugin Manager** (`ureq`+`rustls`+`zip`, pinned GitHub/GitLab releases + CDN redirects, `installed.toml` + `PluginSource`, `trusted = false`, atomic `.staging/` validation, safe hot-uninstall) |
