---
type: plan
summary: Milestones M0–M10 and M-C1 with exit tests, measured gates, spikes, amendment ledger
status: await-reviewing
date: 2026-12-11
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
with gate **p95 ≤ 22 ms of a 33.3 ms period**. It appears as an M6 exit test and is re-run at M7–M9. Per-stage median gate = the §5
row's median target; per-stage p95 = that row's ceiling (inference p95 = the §5 "> 8 ms → decouple
to 30 Hz" threshold). Median **and** p95, never one run (AGENTS.md).

Frozen facts this roadmap uses, unchanged: §5 rows — capture+ingest 1.5 ms; **MJPG 1080p60 decode +
upload ≤ 5.0 ms proposed, measured at M1 (AM-14)**; inference 3.0–6.0 ms median (decouple > 8 ms);
control 0.5 ms; composite 1.5–2.5 ms; output 1.0 ms; total 7.5–11.5 ms raw-YUV, 12.5–16.5 ms MJPG
(AM-25). §5 also carries the **end-to-end latency** rows (AM-15): median ≤ 3, p95 ≤ 4 frame periods
glass-to-glass at the design's depth; the 2-period figure is an M6 stretch measurement only.
CPU fallback = 50 ms/frame at 256 px input, ≥ 20 FPS, shares 2 / 35 / 2 / 5 / 2 ms; **16.67 ms is
never a CPU target**. Capacities (proposals, verified at M3): `max_layers` 32; `max_plugin_shaders` 8; `max_pipelines` 192;
`max_uniform_bytes` **65,536 B per plugin per frame (AM-27, the v2.0 output ceiling)**. The command
machinery and its ceilings (`CommandBatch` M=16/N=8, device total 128, `max_commands_ring`) are
post-1.0 with the appendix (AM-20). v2.0 presets are `P360 P720 P1080` (AM-22). Textures: 32 MiB/plugin, 256 MiB/process, 64 array
layers. Per-frame CPU contacts (AM-13): ingest staging; the 3-slot sink ring; the **2-slot ping-pong
model-input ring** (RGB8: 196,608 B at 256², 786,432 B at 512²); the **mask upload** (65,536 B
MODNet `R8Unorm` 256² → 1,048,576 B RVM `Rgba8Unorm` 512²). Whole-frame 1080p CPU copies stay banned. MSRV per crate, inherited from what each
crate links (§9.6 is the authority for the per-crate MSRV; AM-7 records the wasmtime pin):
  core/io/gpu/plugin 1.88, greencam-ui 1.92 (`eframe` 0.35 — advisor research
pass, Dec 2026), greencam-ai 1.92, app 1.92. A crate directory appears in `crates/` only when its
code lands and
joins `[workspace] members` in the same commit (AGENTS.md).

Out of scope for v2.0 — stated as scope, no milestone plans work for it: text rendering; plugin
signing/revocation (v2.0 is local trust only; recorded as a known security gap, post-1.0); the
DirectShow source-filter fallback until spike 9.7-2 reports numbers; landmark models (registry
`landmark.*` reserved); NDI, off by default.

Refs (relative, resolving in the integrated v2 tree): [design doc](../greencam_architecture_design_document.md)
§5, §8.2.10, §9.7 · [component map](00-component-map.md) · [io slice](01-io-portability.md) ·
[inference slice](02-inference-plane.md) · [control slice](03-control-plane.md) ·
[render slice](04-render-plane.md) · [ui slice](05-ui-and-virtual-camera.md) ·
[AGENTS.md](../../AGENTS.md).

## 2. Milestones M0–M10

Mock frames may carry a gate only at M0–M2. **No milestone beyond M2 passes on mock data** (D3).

| M | Goal | Crates that land | Exit test (named, runnable) | Measured gate (stage · median target · p95 gate) | §9.7 spike settled | Top risk |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| M0 | Workspace skeleton: core types (incl. `FrameSeq`, `FrameLayout`, `FrameFormat` — `04` §1 names `FrameSeq` in `GpuFrame`), `MockCapture`, bounded channels, a window showing a synthetic frame through the real traits | `greencam-core` | `cargo test --workspace`; `mock_loop_300_frames` (headless, countme allocation counter); **dependency ladder re-check (AM-7): wasmtime pin `36.0.24`, `egui = 0.35` and the forced `ort = 2.0.0-rc.15` pin (no stable 2.x, 1.16.3 yanked) re-verified against the per-crate MSRV floors, result recorded in the PR** | **No perf numbers at M0** — there is no `cargo bench` baseline until the first hot-path crate lands at M1. Gate = zero per-frame allocation growth + all §5 constants compiled in core | none — prepares 9.7-4 | headless (llvmpipe-class) numbers are not representative; they are labelled non-gate |
| M1 | Linux capture + ingest: V4L2 mmap → `wgpu::Buffer` → WGSL unpack to `Rgba8Unorm` | `greencam-io` (backend-linux, capture half) | `capture_v4l2_1080p60` — `#[ignore]`, real camera attached, user in the `video` group; criterion `capture_ingest_1080p` | capture+ingest · median ≤ 1.5 ms · p95 ≤ 1.5 ms; **criterion baseline recorded here** | confirms §8.2.1 | `nokhwa` `decoding`→mozjpeg→`nasm`; MJPEG USB fallback (§8.2.9); the §5 **MJPG row is measured here** (AM-14): a USB2 webcam at 1080p60, decode+upload median ≤ 5.0 ms · p95 ≤ 5.0 ms, printed as its own stage; the raw-YUV row stays ≤ 1.5 ms — the two are the two capture classes (AM-25) |
| M2 | Inference plane: MODNet via the `ort` EP chain (TensorRT/CUDA → CoreML → DirectML → CPU), provider status surfaced | `greencam-ai` | `matting_modnet_mock_cpu` (unit, CPU EP over mock frames); `matting_on_camera_1080p` — `#[ignore]`; criterion `inference_modnet_256` | inference · median 3.0–6.0 ms · **p95 ≤ 8 ms** (the §5 decouple threshold); the two AM-13 CPU contacts measured: model-input ring read **196,608 B from the 2-slot ping-pong ring** + mask upload **65,536 B** (MODNet `R8Unorm` 256²); ort tensor-binding shape measured (mini-spike, OPEN until then) | none — measures the §8.3 inference risk | Apple Silicon CoreML unmeasured (§8.3); MIGraphX needs a self-built ONNX Runtime (§8.2.5) |
| M3 | Render plane: ping-pong DAG, PNG/GIF array atlas, zero-copy preview, `GpuLimits` verified | `greencam-gpu` | `dag_composite_real_capture` (DAG over **real capture frames** — mock frames end at M2); `shader_loop_lint` rejects an unbounded `loop`; `device_lost_recovery` — `#[ignore]`, setup comment `sudo cat /sys/kernel/debug/dri/0/amdgpu_gpu_recover` (test-only GPU) | composite · median 1.5–2.5 ms at 5–10 layers on real capture · p95 ≤ 2.5 ms; load-time ceilings accepted at the gate: 32 layers, 8 plugin shaders, 192 pipelines, **65,536 B uniform bytes per plugin per frame (AM-27)**, 32 MiB/plugin, 256 MiB/process, 64 array layers — the draw-command ceilings are post-1.0 (AM-20) and are not accepted at this gate — **proposals verified at load, never presented as measured performance**; pipeline-cache churn measured | settles CH-8 (`Device::lose()` is a pre-M3 spike) | hostile shader still costs a device reset; recovery drops frames by design (§8.2.6, §8.3) |
| M4 | Control plane: wasmtime host, manifest parser, uniform ABI (v2.0 is uniforms-only, AM-20) | `greencam-plugin` | `fixture_blur_plugin_in_process`; `epoch_kill_spinning_plugin`; `abi_size_assertions` (compile-time `#[repr(C)]` sizes); the wasmtime pin `36.0.24` recorded in the workspace manifest with its MSRV (AM-7); criterion `plugin_update_8_plugins` on real capture frames | control · median ≤ 0.5 ms measured with 8 plugins each emitting ≤ 65,536 B of uniform bytes (AM-27) · p95 ≤ 0.5 ms; zero per-frame allocation via countme | none — measures the §8.3 Wasm cost risk | per-frame Wasm→uniform serialization is unmeasured (§8.3) |
| M5 | Control surface: layer stack, manifest-driven inspector, I/O bar host states | `greencam-ui` + the app binary | `inspector_builds_from_fixture_manifest`; `ui_thread_delta` (render-thread median/p95 with the UI loop at the 30 Hz preview cadence, minus the same measurement with the UI loop suspended) | **UI-thread delta = the number measured and reported at M5** (05 §10, OPEN-UI-1 baseline): its own line, **outside** the 11.5 ms system gate; render-thread rows unchanged — composite must stay median 1.5–2.5 ms · p95 ≤ 2.5 ms | none | egui zero-copy API shape (`update_buffers`, `forget_lifetime`) (§8.1) |
| M6 | Linux output: v4l2loopback primary sink, readback ring, WGSL YUYV/NV12 pack, preview coexists | `greencam-io` (output backends) + app binary sink-install states | `sink_v4l2loopback_obs_chrome` — `#[ignore]`, setup comment `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`; **`system_gate_total_active_p95`**, **`latency_glass_to_glass`** (frame-stamp echo, OBS + Chrome readers) | output · median ≤ 1.0 ms · p95 ≤ 1.0 ms; **SYSTEM GATE exit test: total active frame time p95 ≤ 11.5 ms with ≥ 5 ms headroom on the raw-YUV path, and ≤ 22 ms of a 33.3 ms period on the MJPG path (AM-25)**; **glass-to-glass latency median ≤ 3 · p95 ≤ 4 frame periods recorded (AM-15), with the ring-depth-2 / `max_buffers = 2` variant measured as the 2-period stretch**; the negotiated sink format (`YUYV` — NV12 is kernel-`#ifdef`-conditional, AM-24), the measured strides, and the consumer queue depth are recorded here; PCIe byte ratio reported (the 50–62% packing claim is an estimate until this measurement) | **9.7-3** | consumers rejecting `RGBA` (§7); `pw-v4l2` naming in diagnostics (§8.2.2) |
| M7 | Seam honesty: one render thread and one pipeline drive preview on all three OS | none (cross-crate tests only) | `preview_demo_linux` / `preview_demo_macos` / `preview_demo_windows` — each `#[ignore]`; `cfg_scan_only_greencam_io` | preview delivery **reported** per OS (median + p95, its own line: preview cadence is the UI thread's own, AM-19, and 05 §10 keeps it outside the system gate — no 16.67 ms bar is invented); system gate re-run per capture class (AM-25) on all three OS | **9.7-4** | macOS has no signed extension in dev builds, so preview is the dev sink (§8.2.8) |
| M8 | Windows output: `MFCreateVirtualCamera` + registered COM media source, `CurrentUser` | `greencam-io` (backend-windows) | `mf_virtual_camera_1080p60` — `#[ignore]`: 1080p60 in Camera app, OBS, Edge; setup comment: Windows build ≥ 22000, media-source DLL registered (HKLM, admin) | output · median ≤ 1.0 ms · p95 ≤ 1.0 ms; capture→camera end-to-end latency reported; system gate p95 ≤ 11.5 ms | **9.7-2** | frame-server acceptance of a `MFCreateDXGISurfaceBuffer` is unproven (§9.3) — the DirectShow fallback stays unspecified until this spike's numbers are written up |
| M9 | macOS output: CMIO camera extension, wgpu Metal texture → IOSurface → sink stream | `greencam-io` (backend-macos) + the Swift/ObjC extension target (out of process) | `cmio_sink_1080p60` — `#[ignore]`: frames in Zoom and OBS; setup comment: app in `/Applications`, codesign + notarize, Allow the extension at the System Settings › Privacy & Security prompt (admin), enable it under General › Login Items & Extensions › Camera Extensions (AM-7); instruments check: no per-frame `CVPixelBufferLockBaseAddress` | sustained 1080p60, per-frame p95 reported against the §5 rows (no new thresholds); proof of no pixel copy; system gate p95 ≤ 11.5 ms | **9.7-1** | multi-client CMIO queue stalls (§9.8); no Rust precedent for the handoff (§8.3) |
| M10 | Deferred spikes behind feature flags: DMA-BUF export, NDI bridge | none (spike branches only) | spike branch deliverable = a written conclusion appended to the design doc (AGENTS.md `spike/` rule); branch is not merged | n/a — a spike's gate is its measurement write-up, not a merge | **9.7-5** | wgpu export is unsound in stock wgpu (§8.2.3); NDI SDK licensing and runtime install (§9.8) |

Milestone notes: M3's gate is measured on real capture, not mock frames (advisor-audit); M5's gate is
the measured UI-thread delta with no invented threshold; M6 carries the system gate as an exit test;
no gate past M2 runs on mock data.

## 3. M-C1 — the CPU-fallback milestone

| M | Goal | Crates that land | Exit test (named, runnable) | Measured gate | Spike it settles | Top risk |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| M-C1 | CPU-EP pipeline: 256 px model input, ≥ 20 FPS, every stage inside its share of a 50 ms frame | `greencam-ai` (CPU-EP profile) + the config path that carries the downscale ratio (§8.2.10) | `cpu_fallback_fps_256` — measured FPS at 256 px on the Appendix A CPU class (Intel i7-13620H, 640×480): the v1 baseline is MODNet@256 ≈ 20 FPS, RVM@ratio 0.4 ≈ 25–29 FPS, BodyPix ≈ 10 FPS; criterion `cpu_fallback_profile` | capture+ingest ≤ 2 ms · preprocess+inference+postprocess ≤ 35 ms · control ≤ 2 ms · composite ≤ 5 ms · output ≤ 2 ms · **frame ≤ 50 ms → ≥ 20 FPS at 256 px** | closes the §5 CPU-row gap (map C3): the row is written into §5 with these shares | JPEG/MJPEG CPU decode is charged to this row (AM-2) and the chosen decode mode prints in diagnostics; 16.67 ms is never quoted for CPU |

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
  Logic is unit-tested
  against mock frames only at M0–M2.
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
| 9.7-1 macOS | wgpu Metal texture → IOSurface → `CMSampleBuffer` → sink stream → frames visible in Zoom and OBS; 1080p60 sustained, per-frame p95, proof of no pixel copy (no per-frame `CVPixelBufferLockBaseAddress`) | M9 | the numbers land in the M9 gate line |
| 9.7-2 Windows | `MFCreateVirtualCamera` + registered COM media source, `CurrentUser`, 1080p60 in the Camera app, OBS, Edge; end-to-end capture→camera latency; whether the frame server accepts a `MFCreateDXGISurfaceBuffer` (GPU) buffer or forces the 2D CPU path | M8 | the DirectShow fallback stays unspecified until these numbers exist (AM-2) |
| 9.7-3 Linux | v4l2loopback mmap write, YUYV 1080p60, consumed by OBS **and** Chrome (the `exclusive_caps=1` check) | M6 | second Linux output backend `pipewire` reports the same test shape |
| 9.7-4 Seam honesty | the same render thread and the same pipeline code drive preview on all three OS with no `#[cfg]` outside `greencam-io` | M7 | enforced by `cfg_scan_only_greencam_io` |
| 9.7-5 Deferred | DMA-BUF export (§8.2.3), NDI bridge | M10 | behind feature flags |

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


## 7. Sequencing rules

* **One crate lands per milestone** (M0 core, M1 io, M2 ai, M3 gpu, M4 plugin, M5 ui + app, M6 io
  output backends, M8 io backend-windows, M9 io backend-macos). A crate directory joins
  `[workspace] members` in the same commit as its code (AGENTS.md).
* The criterion **baseline is recorded at M1**; every later hot-path PR compares against it, median
  and p95.
* **No merge without measured frame times before and after** (AGENTS.md): a PR touching the hot path
  ships with its numbers, and "no numbers, no merge" applies to every row in §2 above.
* `main` stays linear (`git rebase origin/main`, integrate through a PR, never force-push `main`);
  one commit per plan task, each buildable and formatted, all §4 gates run.
* A stage over its §5 budget is a **design-doc change with a written number**, decided before the
  code, never a re-baselined gate.
* The **design phase closes** when every doc's OPEN items are assigned to a milestone in §2 —
  including the tensor-binding shape mini-spike (M2), pipeline-cache churn (M3), `OPEN-3`/`OPEN-8`
  (M4), the UI-thread delta (M5), the PCIe byte ratio (M6), and the §9.7 spikes (§5 above).
