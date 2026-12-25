---
type: process
summary: Index and agent handoff guide for M7 (Tier-2 interactive wasmi plugin runtime, compact silhouette channel, and Golden Aura & Soap Bubble Play proof plugins)
status: drafting
date: 2026-12-25
---

# M7 — Tier-2 Interactive `.gcplug` (`wasmi`) & Matting-Driven Proof Plugins (`greencam-plugin`, `greencam-gpu`, `greencam-ai`, `greencam-ui`)

This directory holds the UI/UX design specification, technical architecture & contract specification, and dependency-ordered TDD implementation plan for **M7** (v2.1 Tier-2 interactive plugin runtime). Repo-wide document rules live in [`../../README.md`](../../README.md); contributor gates and engineering boundaries live in [`../../../AGENTS.md`](../../../AGENTS.md).

## Scope decision (M7 vs deferred AI capabilities)

M7 delivers the complete **Tier-2 interactive `.gcplug` (`wasmi`) runtime**, zero-swap blended interactive shader pipeline, compact matting silhouette channel (`SilhouetteFrame`), Studio UI integration, and **two matting-driven interactive proof plugins** (`golden-aura.gcplug` and `soap-bubble-play.gcplug`) powered by M6's existing matting plane (`requires = ["matting"]`).

* **Deferred to a later milestone:** `hands.mediapipe.v1` (palm detector + hand landmark ONNX models), new AI model downloads, and `energy-orb.gcplug`. The frozen Tier-2 Wasm Guest ABI (`WasmUpdateInputHeader`, `HOST_API_VERSION = 1`) reserves `WasmTrackingInput` (`hands` + `GestureFlags` + `pts_ns`, zero-filled in M7) so adding hand tracking later requires **zero ABI breakage**.
* **Unchanged performance gates (`06-roadmap.md` §3):** `wasmi` `update()` median and p95 `≤ 0.5 ms` across 8 active plugins (settling `03` OPEN-3), `0.0 ms` GPU when `active == 0`, `0.0 ms` Wasm/AI when disabled, zero render-loop allocations (`countme`), and system gate `p95 ≤ 11.5 ms` (raw YUV) / `≤ 22 ms` (MJPG 30 Hz).

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`ui-ux.md`](ui-ux.md) | `ui-ux` | Toolkit-agnostic Studio Dark UI/UX specification for Tier-2 interactive layers: Layer Stack `Tier 2 Wasm` / `Idle (0 ms GPU)` / `Trapped` indicators, Dynamic Inspector controls for `Golden Aura` and `Soap Bubble Play`, trapped-plugin inline `[Reset & Re-enable]` remediation, Diagnostics `Control (Wasm)` timing row & plugin fault table, and WCAG 2.1 AA / `StringTable` rules |
| [`spec.md`](spec.md) | `spec` | Implementation-ready M7 architecture & contract specification: `greencam-core` `#[repr(C)]` `SilhouetteFrame` + `WasmUpdateInputHeader` ABI, `greencam-ai` zero-alloc `64×36` silhouette extractor & channel, `greencam-plugin` fuel-metered `wasmi` sandbox & Tier-2 WGSL lint, `greencam-gpu` zero-swap `Additive`/`SrcOver` & ping-pong `Replace` interactive shader pipelines, `golden-aura.gcplug` & `soap-bubble-play.gcplug` guest crates/shaders, `greencam-ui` `PipelineSession` & controller wiring, and named M7 exit tests & benchmarks |
| [`plan.md`](plan.md) | `plan` | Dependency-ordered TDD implementation plan for a parallel AI agents team: 14 atomic tasks across 6 waves (Wave 0 + Waves A–E) with strictly disjoint file ownership, verification checkpoints, risks/mitigations, and M7 exit-gate checklist |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — workspace boundaries, crate dependency rules, `unsafe_code = "forbid"`, `ponytail` discipline, license rules (no GPL/AGPL in core), and local verification gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) — M7 milestone gates (`≤ 0.5 ms` across 8 active `wasmi` plugins, `0.0 ms` GPU when `active == 0`, `0.0 ms` AI/Wasm when disabled) and `AM-11` gate rules.
3. [`ui-ux.md`](ui-ux.md) — Tier-2 layer badges, trapped-plugin recovery UX, `Control (Wasm)` diagnostics, and `StrKey` localization rules.
4. [`spec.md`](spec.md) — exact Rust/Wasm/WGSL contracts, byte layouts, fuel/memory ceilings, proof-plugin algorithms, and test specifications.
5. [`plan.md`](plan.md) — task-by-task execution order, dependency DAG, parallel wave assignments, per-task acceptance criteria, and verification commands.

Upstream authority if a question arises:
[`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§3 Stage 2–4, §4–§7, §10 AM-4, AM-20, AM-21, AM-27…AM-35),
[`../../design/00-component-map.md`](../../design/00-component-map.md) (§1–§3),
[`../../design/03-control-plane.md`](../../design/03-control-plane.md) (§1–§11),
[`../../design/04-render-plane.md`](../../design/04-render-plane.md) (§2–§9),
[`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) (§2–§6),
[`../m4-tier1-plugins/spec.md`](../m4-tier1-plugins/spec.md),
[`../m5b-plugin-manager/spec.md`](../m5b-plugin-manager/spec.md), and
[`../m6-ai-inference/spec.md`](../m6-ai-inference/spec.md).
