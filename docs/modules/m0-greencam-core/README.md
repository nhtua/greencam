---
type: process
summary: Index and agent handoff guide for the M0 (greencam-core) module specification and implementation plan
status: approved
date: 2026-12-17
---

# M0 — `greencam-core` design specs & implementation plan

This directory holds the implementation-ready module specification and task plan for **M0**
(`greencam-core`), the first milestone in [`../../design/06-roadmap.md`](../../design/06-roadmap.md).
Repo-wide document rules live in [`../../README.md`](../../README.md); contributor gates and
engineering boundaries live in [`../../../AGENTS.md`](../../../AGENTS.md).

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`spec.md`](spec.md) | `spec` | Complete M0 contract spec for `greencam-core`: types, traits, `#[repr(C)]` ABI, lock-free mailboxes, metrics ring, mock backend, boundaries, and open questions |
| [`plan.md`](plan.md) | `plan` | Dependency-ordered TDD implementation plan, atomic task breakdown (Tasks 1–10), parallelization map, checkpoints, and M0 exit-gate checklist |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — workspace boundaries, `unsafe` rules, `ponytail` discipline, and local verification gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) — M0 milestone row, exit tests, and authority rules (AM-11).
3. [`spec.md`](spec.md) — exact Rust contracts, invariants, and module layout to implement in `crates/greencam-core/`.
4. [`plan.md`](plan.md) — task-by-task execution order, per-task acceptance criteria, and verification commands.

Upstream authority if a question arises:
[`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§5, §6, §9, §10 AM-1…AM-35)
and [`../../design/00-component-map.md`](../../design/00-component-map.md) (§2–§3).

## Approved M0 decisions

See [`spec.md`](spec.md) §11 for full context (no open decisions remain before M0 coding starts):

* **`PermissionState` variants** (**Approved**): `Unknown | Granted | Denied(DeniedBy) | NotRequired`.
* **`MockCapture` / `MockOutput` home at M0** (**Approved**): `greencam_core::mock` with deterministic fixed-image synthetic data (re-exported by `greencam-io::mock` at M1).
* **Zero-allocation test harness under `unsafe_code = "forbid"`** (**Approved — Option A**): `countme = "3.0.1"` type-level counting + pre-allocated buffer capacity invariance (uninstrumented temporary allocations can be tightened later if profiling shows a hotspot).
