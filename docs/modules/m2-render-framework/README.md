---
type: process
summary: Index and agent handoff guide for the M2 (single-submitter render framework) module specification and implementation plan
status: approved
date: 2026-12-17
---

# M2 — Single-Submitter Render Framework (`greencam-gpu`)

This directory holds the implementation-ready module specification and task plan for **M2**
(`greencam-gpu` composable compositor, `MatteEdge` 256² feather blur, texture manager, `naga` loop
lint, and TDR device-lost quarantine), the third milestone in
[`../../design/06-roadmap.md`](../../design/06-roadmap.md). Repo-wide document rules live in
[`../../README.md`](../../README.md); contributor gates and engineering boundaries live in
[`../../../AGENTS.md`](../../../AGENTS.md).

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`spec.md`](spec.md) | `spec` | Complete M2 contract spec: single-submitter frame execution, ping-pong & scaled scratch targets, `Fit`/`Fill` aspect transform, linear/premultiplied compositing, free-order `Vec<LayerInstance>` compositor, zero-pass passthrough, 256² `MatteEdge`, overlay batching, texture manager + disk re-decode worker, `naga` WGSL loop lint, pipeline cache, TDR device-lost recovery + quarantine, and exit gates |
| [`plan.md`](plan.md) | `plan` | Dependency-ordered TDD implementation plan, atomic task breakdown (Tasks 1–11), parallelization map, checkpoints, and M2 exit-gate checklist |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — workspace boundaries, `unsafe_code = "forbid"` in `greencam-gpu`, `ponytail` discipline, Rust performance discipline, and local verification gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) — M2 milestone row, measured gates, criterion bench names, and authority rules (AM-11).
3. [`spec.md`](spec.md) — exact module layout, `wgpu 31` / `naga 31` contracts, WGSL bindings, and recovery invariants to implement.
4. [`plan.md`](plan.md) — task-by-task execution order, per-task acceptance criteria, and verification commands.

Upstream authority if a question arises:
[`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§2, §3 Stage 4, §5, §7, §8.1, §8.2.6, §10 AM-1…AM-35),
[`../../design/00-component-map.md`](../../design/00-component-map.md) (§2–§3, §6 C19–C26),
[`../../design/03-control-plane.md`](../../design/03-control-plane.md) (§6–§7 shader lint & trust ceilings), and
[`../../design/04-render-plane.md`](../../design/04-render-plane.md) (§1–§12).

## M2 scoping decisions

See [`spec.md`](spec.md) §11 for full rationale:

* **`MatteEdge` 256² blur via `R8Unorm` fragment passes:** WebGPU / `wgpu 31` forbids `STORAGE_BINDING` on `R8Unorm` (AM-29), while `R8Unorm` universally supports `RENDER_ATTACHMENT | TEXTURE_BINDING | COPY_DST`. M2 runs the 2-pass separable box blur at 256×256 as lightweight render passes (`mask` → `matte_tmp` → `matte_feathered`, skipped when `feather_px == 0`) with zero optional device features required.
* **`naga 31` IR lint + WGSL `while` lex pre-pass:** `naga 31.0.1` is already in `Cargo.lock` via `wgpu 31`. Because `naga::front::wgsl::parse_str` lowers WGSL `while` and `for` statements to `naga::Statement::Loop`, M2 pairs a comment/string-aware WGSL keyword pre-pass (`WHILE_NOT_ALLOWED`) with `naga` IR validation (`LOOP_UNBOUNDED`, `UNIFORM_BOUND`, `ARRAY_OVER_LIMIT`).
* **CH-8 device-lost testability:** Because `wgpu::Device` exposes no public `lose()` method, `GpuContext` registers `device.set_device_lost_callback(...)` for real GPU TDRs and provides a deterministic `simulate_device_lost()` trigger so the full 7-step recovery + third-party shader quarantine state machine is verified headlessly in CI, alongside the `#[ignore]` `amdgpu_gpu_recover` hardware test.
