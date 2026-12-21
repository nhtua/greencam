---
type: process
summary: Index and agent handoff guide for the M5 (Desktop UI & Composable Layer Stack Editor) UI/UX design, technical spec, and parallel implementation plan
status: approved
date: 2026-12-21
---

# M5 — Desktop UI & Composable Layer Stack Editor (`greencam-ui`)

This directory holds the UI/UX specification, decoupled architecture specification, and dependency-ordered agent implementation plan for **M5** (desktop UI, Composable Layer Stack editor, Dynamic Inspector driven by M4 proof plugins, I/O bar host-state UX, Diagnostics drawer, explicit Save/Revert persistence, and `OPEN-UI-2`/`5`/`10` + `01` #7 closures), the sixth milestone in [`../../design/06-roadmap.md`](../../design/06-roadmap.md). Repo-wide document rules live in [`../../README.md`](../../README.md); contributor gates and engineering boundaries live in [`../../../AGENTS.md`](../../../AGENTS.md).

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`ui-ux.md`](ui-ux.md) | `ui-ux` | Toolkit-agnostic GreenCam Desktop Studio design system: WCAG 2.1 AA contrast-verified Dark Neutral Studio tokens, responsive layout (`≥1440` / `1280` / `1024` / `<1024` tiling WMs), Look vs Device/View draft split, Undo/Redo, 7-state CTA & Remediation UX, and keyboard/AccessKit accessibility spec |
| [`spec.md`](spec.md) | `spec` | Implementation-ready M5 contract spec: 3-layer UI decoupling (`app/` vs `surface/` vs `frontend/egui/`), `EguiWgpu31Renderer` `wgpu 31` + non-sRGB color & CPU atlas-shadow TDR design, `PreviewSlot` / `AppRuntime` / `PipelinePort`, minimal `greencam-{core,io,gpu}` extensions, `OPEN-UI-2`/`5`/`10` & `01` #7 closures, and test gates |
| [`plan.md`](plan.md) | `plan` | Dependency-ordered TDD implementation plan (15 atomic tasks across 4 parallel waves), checkpoints, risk mitigations, and M5 exit-gate checklist |
| [`ui-ux-remediation-plan.md`](ui-ux-remediation-plan.md) | `plan` | Dependency-ordered remediation plan for the screenshot-led UX review (`ui-ux-review.md`): 15 tasks closing UX-01…UX-11 + carryovers A1/I5, frozen copy surface, per-task `ui-ux.md` amendments, runtime-matrix exit gate |
| [`viewport-window-lock-design.md`](viewport-window-lock-design.md) | `spec` | Viewport window-lock design: window height continuously derived from width + rails + chrome + output aspect (Task 12 geometry generalized), 800 px floor, work-area ceiling, stats/rail re-lock triggers |
| [`viewport-window-lock-plan.md`](viewport-window-lock-plan.md) | `plan` | Dependency-ordered implementation plan for the viewport window-lock: controller derivation, shell re-lock triggers, echo-guarded winit wiring, real-WM example + docs amendment; 3 waves, Strata-prioritized |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — workspace boundaries, crate dependency rules, `ponytail` discipline, Rust performance discipline, and local verification gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) — M5 milestone row, named exit tests (`inspector_builds_from_fixture_manifest`, `composable_layer_reorder_save_revert`, `ui_delta`), and `AM-11` gate rules.
3. [`ui-ux.md`](ui-ux.md) — visual tokens, responsive layout, panel interactions, state matrix, and WCAG 2.1 AA accessibility & i18n rules.
4. [`spec.md`](spec.md) — decoupled `app` / `surface` / `frontend` API contracts, `wgpu 31` renderer adapter, minimal workspace extensions, and test/lint gates.
5. [`plan.md`](plan.md) — task-by-task execution order, parallel wave assignments, per-task acceptance criteria, and verification commands.

Upstream authority if a question arises:
[`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§2, §4, §5, §6, §7, §8.1, §9.1–§9.6, §10 AM-2, AM-6, AM-9, AM-11, AM-19, AM-22, AM-28…AM-35),
[`../../design/00-component-map.md`](../../design/00-component-map.md) (§1–§3),
[`../../design/01-io-portability.md`](../../design/01-io-portability.md) (§5–§6, #7),
[`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) (§1–§12), and
[`../../decisions/2026-12-18-virtual-camera-setup-helper.md`](../../decisions/2026-12-18-virtual-camera-setup-helper.md).
