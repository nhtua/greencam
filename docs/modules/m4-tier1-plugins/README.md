---
type: process
summary: Index and agent handoff guide for the M4 (Tier-1 declarative .gcplug plugin framework) module specification and implementation plan
status: approved
date: 2026-12-18
---

# M4 — Tier-1 Declarative `.gcplug` Plugin Framework (`greencam-plugin` + proof plugins)

This directory holds the implementation-ready module specification and task plan for **M4**
(Tier-1 declarative `.gcplug` discovery, manifest/schema validation, `naga` WGSL loop-lint gate,
zero-Wasm uniform packing, `greencam-gpu` Tier-1 filter & JPEG/PNG/GIF asset integration, and 2
minimal proof plugins: `tint-color` and `image-sticker`), the fifth milestone in
[`../../design/06-roadmap.md`](../../design/06-roadmap.md). Repo-wide document rules live in
[`../../README.md`](../../README.md); contributor gates and engineering boundaries live in
[`../../../AGENTS.md`](../../../AGENTS.md).

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`spec.md`](spec.md) | `spec` | Complete M4 contract spec: `greencam-plugin` Tier-1 architecture, `manifest.toml` schema & validation, `PluginState` & `PipelineError` mappings, `naga` AM-21 loop lint + binding validation, WGSL `Tier1UniformHeader` + zero-alloc uniform packing, `greencam-gpu` Tier-1 filter & JPEG/PNG/GIF asset extensions, dependency research for JPEG/PNG/GIF, `tint-color` and `image-sticker` proof plugins, `OPEN-8` uniform-slot verification, and M4 exit tests |
| [`plan.md`](plan.md) | `plan` | Dependency-ordered TDD implementation plan, atomic task breakdown (Tasks 1–9), parallelization map, checkpoints, risk mitigations, and M4 exit-gate checklist |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — workspace boundaries, crate dependency rules, `ponytail` discipline, Rust performance discipline, and local verification gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) — M4 milestone row, named exit tests, `OPEN-8` uniform-slot gate, proof-plugin rule (`AM-34`), and authority rules (`AM-11`).
3. [`spec.md`](spec.md) — exact `greencam-plugin` public API, `manifest.toml` schema, uniform layout, `greencam-gpu` Tier-1 filter/JPEG extensions, and both proof-plugin definitions.
4. [`plan.md`](plan.md) — task-by-task execution order, per-task acceptance criteria, and verification commands.

Upstream authority if a question arises:
[`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§3 Stage 3–4, §5, §6, §7, §10 AM-4, AM-6, AM-20, AM-21, AM-27…AM-35),
[`../../design/00-component-map.md`](../../design/00-component-map.md) (§1–§3, §6 C8, C17, C19–C26),
[`../../design/03-control-plane.md`](../../design/03-control-plane.md) (§1–§11),
[`../../design/04-render-plane.md`](../../design/04-render-plane.md) (§1–§6, §9–§11), and
[`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) (§3–§4, Dynamic Inspector contract).

## M4 scoping decisions

See [`spec.md`](spec.md) §11 for full rationale:

* **Strictly 2 proof plugins (`AM-34`):** `plugins/tint-color.gcplug` (Tier-1 declarative WGSL filter) and `plugins/image-sticker.gcplug` (Tier-1 declarative image sticker supporting **JPEG, PNG, and animated GIF**). Together they exercise all five `03` §4 parameter kinds (`color`, `slider`, `choice`, `vec2`, `toggle`), custom WGSL shading + mask scoping + downscaling, batched overlays, and multi-instance composability without expanding M4 into a broad effect catalog.
* **JPEG + PNG + GIF supported with minimal dependencies:** `greencam-gpu` already ships PNG (`image 0.25.10`, `png` feature) and animated GIF (`gif 0.13.3`) from M2. Enabling `"jpeg"` on the already-locked `image = "0.25"` crate pulls in only pure-Rust `zune-jpeg`, `zune-core` (`MIT OR Apache-2.0 OR Zlib`), and `jpeg-encoder` (`(MIT OR Apache-2.0) AND IJG`, zero C/nasm build dependencies) while reusing `image::Limits` and `TextureManager` disk re-decode.
* **Zero Wasm overhead & strict crate edges (`AM-4`, `AM-32`):** `greencam-plugin` links `greencam-core` as its only workspace runtime dependency (plus `serde`, `toml`, and `naga` already locked in `Cargo.lock` — zero new transitive crates for `greencam-plugin`). `wasmi` and Tier-2 interactive plugins remain strictly deferred to M7 (v2.1); M5b Plugin Manager remote HTTPS installs remain deferred to M5b.
* **OS-blind test & QA split (`9.7-4`):** Headless OS-blind integration tests live in `crates/greencam-plugin/tests/` (zero `#[cfg(target_os)]`). Linux V4L2 + `v4l2loopback` visual QA (`examples/m4_plugin_qa.rs`) and hardware system-gate re-run (`tests/system_gate_m4_plugins_p95.rs`) live in `crates/greencam-io/` (using `greencam-plugin` as a `[dev-dependencies]` entry) so `cfg_scan_only_greencam_io` stays green.
