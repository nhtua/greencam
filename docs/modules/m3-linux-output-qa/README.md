---
type: process
summary: Index and agent handoff guide for the M3 (Linux virtual camera output and visual QA) module specification and implementation plan
status: drafting
date: 2026-12-17
---

# M3 — Linux Virtual Camera Output & Visual QA (`greencam-gpu` output + `greencam-io` Linux outputs)

This directory holds the implementation-ready module specification and task plan for **M3**
(`greencam-gpu` YUV pack & 4-slot readback mailbox + `greencam-io` Linux `v4l2loopback` and
PipeWire outputs + visual QA harness), the fourth milestone in
[`../../design/06-roadmap.md`](../../design/06-roadmap.md). Repo-wide document rules live in
[`../../README.md`](../../README.md); contributor gates and engineering boundaries live in
[`../../../AGENTS.md`](../../../AGENTS.md).

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`spec.md`](spec.md) | `spec` | Complete M3 contract spec: WGSL `pack_yuyv`/`pack_nv12` shaders (with `AM-17`/`AM-33` color uniforms & test-mode frame-stamp watermark), 4-slot `MAP_READ \| COPY_DST` readback mailbox ring, `v4l2loopback` OUTPUT mmap backend (driver `bytesperline`, `max_buffers`, spike `9.7-3`), PipeWire secondary sink (`pw-v4l2` diagnostic hint), preview coexistence & degrade ladder, system-gate & glass-to-glass latency exit tests |
| [`plan.md`](plan.md) | `plan` | Dependency-ordered TDD implementation plan, atomic task breakdown (Tasks 1–10), parallelization map, CI dependency updates, checkpoints, and M3 exit-gate checklist |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — workspace boundaries, `unsafe` rules, `ponytail` discipline, Rust performance discipline, and local verification gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) — M3 milestone row, framework system gate, spike `9.7-3`, criterion bench names, and authority rules (AM-11).
3. [`spec.md`](spec.md) — exact GPU pack/readback contracts, V4L2 OUTPUT mmap state machine, PipeWire sink properties, and latency measurement protocol.
4. [`plan.md`](plan.md) — task-by-task execution order, per-task acceptance criteria, and verification commands.

Upstream authority if a question arises:
[`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§2, §3 Stage 5, §5, §7, §8.1–§8.2.3, §9.1, §9.3–§9.7, §10 AM-1…AM-35),
[`../../design/00-component-map.md`](../../design/00-component-map.md) (§2–§3, §6 C12–C26),
[`../../design/01-io-portability.md`](../../design/01-io-portability.md) (§1–§2, §4–§11), and
[`../../design/04-render-plane.md`](../../design/04-render-plane.md) (§1, §7, §9–§11).

## M3 scoping decisions

See [`spec.md`](spec.md) §11 for full rationale:

* **GPU pack + readback ownership (`greencam-gpu::output`):** `greencam-gpu` owns `pack.wgsl`, the GPU-only `STORAGE | COPY_SRC` scratch buffer, and the 4-slot `MAP_READ | COPY_DST` `OutputReadbackRing` paired with `greencam_core::SinkMailbox`, keeping `greencam-io` runtime `[dependencies]` 100% `wgpu`-free (AM-29, `00` §3).
* **Primary `v4l2loopback` (YUYV unconditional) + secondary `pipewire` feature:** `v4l2loopback` reuses `v4l2_sys.rs` (sole `#[allow(unsafe_code)]` file in `greencam-io`) with `V4L2_PIX_FMT_YUYV` unconditional (`AM-24`) and driver-negotiated `bytesperline` (`AM-33`). `pipewire = "0.10"` (MIT, MSRV 1.80) sits behind target-gated feature `sink-pipewire` with `.github/workflows/ci.yml` installing `libpipewire-0.3-dev` + `libclang-dev` so `--all-features` passes CI.
* **Live preview coexistence without `winit`/`egui`:** M3 keeps `winit` and `egui` strictly deferred to M5 (`greencam-ui`, `00` §3). Preview coexistence is verified via simultaneous zero-copy `GpuFrame` preview texture availability + 4-slot virtual-camera readback in one `Queue::submit`, `PreviewSink` (`SinkKind::Preview`) in the degrade ladder, and a runnable `examples/m3_vcam_qa.rs` runner for live OBS + Chrome visual QA.
