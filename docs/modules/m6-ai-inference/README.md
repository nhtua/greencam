---
type: process
summary: Index and agent handoff guide for M6 + M-C1 (general multi-capability AI inference engine, 4-tier matting Model Manager, green-backdrop and virtual-background plugins, and UI integration)
status: drafting
date: 2026-12-23
---

# M6 — Demand-Driven AI Inference Plane, Model Manager & Matting Plugins (`greencam-ai`)

This directory holds the UI/UX design specification, architecture & code design specification, and dependency-ordered TDD implementation plan for **M6** (plus **M-C1** CPU-EP inference fallback), scheduled directly after M5 and ahead of M5b in [`../../design/06-roadmap.md`](../../design/06-roadmap.md). Repo-wide document rules live in [`../../README.md`](../../README.md); contributor gates and engineering boundaries live in [`../../../AGENTS.md`](../../../AGENTS.md).

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`ui-ux.md`](ui-ux.md) | `ui-ux` | Toolkit-agnostic UI/UX specification extending M5's Dark Neutral Studio design system: 4-tier Model Manager cards, guided manual RVM `.onnx` import, unblocked matting controls (`Person Cutout`, `Background Blur`, `BG`/`FG` scope, `MatteEdge`), `Green Backdrop` & `Virtual Background` plugin UX, shared capability cost badges, AI Diagnostics readouts, and WCAG 2.1 AA accessibility |
| [`spec.md`](spec.md) | `spec` | Implementation-ready M6 + M-C1 contract spec: extensible multi-capability `InferenceEngine` & typed pipeline channel bus (`matting` active; `hands`/`face`/`pose` channel contracts ready for M7+), 4-tier matting adapters (`BiRefNet-lite`, `RVM`, `PP-MattingV2-STDC1`, `PP-HumanSegV2-Lite`) on `ort 2.0.0-rc.15`, background HTTPS Model Manager (`ureq` + `rustls`), `greencam-gpu` 2-slot model-input downscale ring & un-padding `MattePipeline`, Tier-1 `@group(1)` asset-backed filter contract, `green-backdrop.gcplug` & `virtual-background.gcplug`, `greencam-ui` integration, M6 open-item closures (`02` §11 `#6, #11, #15–#20`), and exit tests |
| [`plan.md`](plan.md) | `plan` | Dependency-ordered TDD implementation plan (14 atomic tasks across 4 parallel waves), checkpoints, risk mitigations, and M6 / M-C1 exit-gate checklist |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — workspace boundaries, crate dependency rules, `ponytail` discipline, Rust performance discipline, license boundaries (no bundled weights, no GPL/AGPL in core, RVM manual import only), and local verification gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) — M6 and M-C1 milestone rows, named exit tests, `AM-11` gate rules, and open-item ownership.
3. [`ui-ux.md`](ui-ux.md) — Model Manager UX, guided RVM card, matting onboarding, plugin inspector flows, Diagnostics AI readouts, and WCAG 2.1 AA / `StringTable` rules.
4. [`spec.md`](spec.md) — exact `greencam-core`, `greencam-ai`, `greencam-gpu`, `greencam-plugin`, `greencam-ui`, and `.gcplug` contracts, threading & zero-allocation guarantees, and open-item rulings.
5. [`plan.md`](plan.md) — task-by-task execution order, parallel wave assignments, per-task acceptance criteria, and verification commands.

Upstream authority if a question arises:
[`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§2, §3 Stage 2–4, §4–§7, §8.1–§8.3, §9.1–§9.6, §10 AM-3, AM-6, AM-11, AM-13, AM-18, AM-25, AM-27…AM-36),
[`../../design/00-component-map.md`](../../design/00-component-map.md) (§1–§3, §6 C25–C27),
[`../../design/02-inference-plane.md`](../../design/02-inference-plane.md) (§1–§11),
[`../../design/03-control-plane.md`](../../design/03-control-plane.md) (§1–§6),
[`../../design/04-render-plane.md`](../../design/04-render-plane.md) (§3–§9), and
[`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) (§3–§4, §7–§9).
