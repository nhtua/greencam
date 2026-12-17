---
type: process
summary: Index and agent handoff guide for the M1 (Linux capture + GPU ingest) module specification and implementation plan
status: approved
date: 2026-12-17
---

# M1 — Linux Capture & GPU Ingest (`greencam-io` + `greencam-gpu` ingest)

This directory holds the implementation-ready module specification and task plan for **M1**
(`greencam-io` Linux capture half + `greencam-gpu` ingest-only slice), the second milestone in
[`../../design/06-roadmap.md`](../../design/06-roadmap.md). Repo-wide document rules live in
[`../../README.md`](../../README.md); contributor gates and engineering boundaries live in
[`../../../AGENTS.md`](../../../AGENTS.md).

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`spec.md`](spec.md) | `spec` | Complete M1 contract spec: crate boundaries, dependencies, V4L2 mmap capture, deterministic negotiation, `bus_info` hot-plug, `eventfd` shutdown, `tjDecompressToYUV2` MJPG planar-YUV decode, 3-slot `MAP_WRITE \| COPY_SRC` staging ring, WGSL unpack shaders, testing, and exit gates |
| [`plan.md`](plan.md) | `plan` | Dependency-ordered TDD implementation plan, atomic task breakdown (Tasks 1–8), parallelization map, checkpoints, and M1 exit-gate checklist |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — workspace boundaries, `unsafe` rules, `ponytail` discipline, Rust performance discipline, and local verification gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) — M1 milestone row, measured gates, and authority rules (AM-11).
3. [`spec.md`](spec.md) — exact crate layout, Rust contracts, WGSL math, and error mappings to implement.
4. [`plan.md`](plan.md) — task-by-task execution order, per-task acceptance criteria, and verification commands.

Upstream authority if a question arises:
[`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§3 Stage 1, §5, §8.2.1, §8.2.9, §9.1–§9.2, §9.5–§9.6, §10 AM-1…AM-35),
[`../../design/00-component-map.md`](../../design/00-component-map.md) (§2–§3),
[`../../design/01-io-portability.md`](../../design/01-io-portability.md) (§1–§4, §6–§8, §10), and
[`../../design/04-render-plane.md`](../../design/04-render-plane.md) (§1–§2, §7, §9–§11).

## Approved M1 scoping decisions

See [`spec.md`](spec.md) §11 for full context (no open design blockers remain before M1 coding starts):

* **GPU ingest placement at M1 (`greencam-gpu` ingest slice):** **Approved** — M1 lands `crates/greencam-io` (Linux capture half + `mock` re-export) **and** the minimal ingest-only slice of `crates/greencam-gpu` (`GpuContext`, 3-slot `MAP_WRITE | COPY_SRC` `IngestStagingRing`, WGSL unpack compute shaders, and `unpack_1080p` / `capture_ingest_1080p` benches). `greencam-io`'s runtime `[dependencies]` remain 100% `wgpu`-free per `00-component-map.md` §3 (`greencam-gpu` appears only under `[dev-dependencies]` for M1 cross-crate tests/benches), and M2 builds the compositor on top of `greencam-gpu::ingest` with zero throwaway code.
* **Linux V4L2 capture & MJPG decode path:** **Approved** — direct V4L2 `mmap` via `nix`/`libc` ioctls (with `poll()` + `eventfd` cancellation, exact `bus_info` matching, and driver-negotiated `bytesperline`) plus `turbojpeg` (`default-features = false, features = ["pkg-config"]`) calling `tjDecompressToYUV2` directly into the mapped staging slice, avoiding `nokhwa`'s `decoding`/mozjpeg/`nasm` toolchain hazard (§8.2.9) and building the shared V4L2/`eventfd` foundation reused by M3 `v4l2loopback` output.
