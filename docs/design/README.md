---
type: process
summary: Index of the v2 design stack — reading order, decisions left to the human, review record, reported gaps
status: approved
date: 2026-12-23
---

# GreenCam v2 — design documents

**Status: Design phase — for human review, nothing implemented.**

This directory is the high-level design stack for v2. The architecture document
[`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) owns
*what* we build and *why*, and keeps ownership of that decision. These files are the layer under it:
component contracts, slice assignments and a roadmap, written as **specs only — no implementation in
this phase**. No file here creates a crate, a Cargo.toml entry, a test, or a line of Rust.

Repo-wide document rules — the metadata block, the status vocabulary, the doc gate — are owned by
[`../README.md`](../README.md) (`../../AGENTS.md` points there); this file only indexes the
stack and records its review state.

## Index

| File | Wave | Covers | Status |
| :--- | :--- | :--- | :--- |
| [`00-component-map.md`](00-component-map.md) | 1 | Component map, frozen shared contracts, dependency direction, slice assignments, open challenges C1–C27 | Written — for review |
| [`01-io-portability.md`](01-io-portability.md) | 2 | Capture + sink backends per OS, host states + remediation strings, `RawCaptureFormat`, per-sink format/stride table, spikes | Written — for review |
| [`02-inference-plane.md`](02-inference-plane.md) | 2 | Demand-driven multi-capability `VisionModel`, 4-tier matting registry (3 direct-download + RVM guided `.onnx` import), `hands`, low-tier EP chain, CPU-EP fallback | Written — for review |
| [`03-control-plane.md`](03-control-plane.md) | 2 | Two-tier `.gcplug` host (declarative Tier 1 + opt-in `wasmi` Tier 2), `PluginManifest`, `FrameContext`/`UpdateResult`, Energy Orb pattern, shader lint, Plugin Manager (`M5b`) | Written — for review |
| [`04-render-plane.md`](04-render-plane.md) | 2 | Single-submitter device ownership, free-order composable `Vec<Layer>`, low-tier GPU optimizations, staging/readback rings, 256² `MatteEdge`, TDR quarantine | Written — for review |
| [`05-ui-and-virtual-camera.md`](05-ui-and-virtual-camera.md) | 2 | `winit` + `egui-wgpu` integration, live Layer Stack editor (`LayerInstance` + Save/Revert) + Plugin Manager (`M5b`) + per-layer cost badges, diagnostics, host-state UX | Written — for review |
| [`06-roadmap.md`](06-roadmap.md) | 4 | Framework-first milestones M0–M11 (incl. M5b) + M-C1, exit tests, measured gates, methods, and spikes | Written — for review |

`06-roadmap.md` is the **single** milestone/gate table; the component map points at it. The rulings
these docs implement are recorded in the design doc's §10 (**AM-1 … AM-36**): contract ownership, the
two top product priorities, composable free-order `Vec<LayerInstance>`, demand-driven multi-capability
AI, two-tier `.gcplug` (`wasmi` opt-in + `active == 0` pass-skipping), Single GPU Submitter,
framework-first milestone order, live experimentation + Plugin Manager (`M5b`), gate rules, and
v2.0/v2.1 scope decisions.

## Review path

Suggested reading order: this file → `00-component-map.md` §2 (the frozen contract rows) and §6
(conflicts C1–C27) → the design doc **§10** (AM-1 … AM-36, the rulings everything reconciles to) →
each slice doc `01`…`05` → `06-roadmap.md` last, because its milestones and gate numbers are the only
place numbers live (AM-11).

**Needs your decision** — the items the stack deliberately leaves to the human:

* `PermissionState` variants: `00:66` and `00:121` carry four proposed names as an **OPEN** set;
  §9.1 fixes only the rule ("queryable before `open`"), not the names.
* `Fmt24` byte order: `01:89` — both `24RGB` and `24BGR` accepted per device (AM-2).
* The per-sink format/stride table (`01:115`): owned by `01`, values measured at M3 (Linux) / M9–M10 (Windows/macOS), not ruled now.
* Windows install split (`01:107`): the COM media source needs a machine-wide (admin) registration
  while `MFVirtualCameraAccess_CurrentUser` is our runtime default — installer shape is unresolved.
* Feature-flag names (`00:177`) and the DirectShow fallback shape (`01:242`): proposals, not settled.
* Milestone shape and every gate number: `06-roadmap.md` M0–M11 + M-C1 (framework-first order, AM-34).
* Phased v2 scope decisions: v2.0.0 builds the framework + Linux output QA (M0–M3), declarative `.gcplug` (M4, 1–2 proof plugins), UI (M5), demand-driven AI + Model Manager + matting plugins (M6), and Plugin Manager (M5b, scheduled after M6); v2.1 (M7) ships opt-in `wasmi` Tier-2 plugins + `hands` ROI tracking (1–2 proof plugins such as Energy Orb), bridges behind feature flags, no GPL/AGPL dependency in the Apache-2.0 core, RVM weights out-of-tree (`03`, `04`, AGENTS.md boundaries).

**Reported gaps, not hidden ones:** `cargo bench` has no criterion targets and no baseline (AGENTS.md:
no baseline, no merge) — the first baseline is recorded at M1; capture and virtual-camera tests stay
`#[ignore]` with their setup command in the comment. **Closed by AM-24:** nokhwa's license is verified
(Apache-2.0 **from 0.5.1**; 0.5.0 and every 0.4.x are MPL-2.0, pin `≥ 0.5.1`). CI is one workflow,
`docs-status` — it writes document status on merge and runs no code gate.

**Review record:** nine review waves closed over the stack — contract, fact and citation passes by
`@advisor` and `@advisor-contract`, ending in `CONTRACT CLEAN` (192 AM-citation sites checked, 0
mismatches; 0 malformed table rows; 41 relative links resolve). Amendments AM-1 … AM-12 close those waves; all
rulings and challenge resolutions are recorded in design doc §10 and `00` §6.

**Tenth wave — architecture review of the whole stack (2026-12-11, PR #22), then an adversarial audit
of that review.** The review posted three Criticals (model-input readback shape and size; MJPG 1080p60
decode excluded from the GPU-EP budget; §5 measuring busy time with no end-to-end latency), a set of
required/consider items, and a dated external-fact pass. The audit confirmed the three Criticals and
every quote, and rejected parts of the prescriptions: the MJPG row added 5 ms to a budget that then
cannot meet its own 11.5 ms gate (**AM-25** rules the gate per capture class and makes MJPG 1080p60 a
30 Hz path), a 2-frame-period latency target unreachable at the design's own depth (**AM-15** states
median ≤ 3 · p95 ≤ 4 periods with the 2-period figure as a stretch measurement), and a proposal to
defer the WGSL loop lint that rested on the false premise that v2.0 has no untrusted plugins (**AM-21**
keeps the lint in v2.0). The audit also found the omissions the review had: sink-ring slot ownership
(**AM-26**), the plugin output ceiling AM-20 deleted with the command caps (**AM-27**), and three
verified facts stated loosely (nokhwa's license boundary, the USB2 isochronous ceiling, wgpu 31 NV12
granting `COPY_DST` — **AM-24** records all three). Rulings are AM-13 … AM-27 in design doc §10, opened
as challenges C10 … C18 in `00` §6, and synced across the stack.

**Eleventh wave — Principal Systems Architect review & product-direction alignment (2026-12-14).**
Codified the project's **two top priorities** — (1) top render performance on low-tier consumer
hardware, (2) composable multi-layer plugin effects (including optional interactive AI plugins such
as the Energy Orb gesture → throw-physics pattern) — and resolved critical real-time pipeline
defects before code lands: **AM-28** (low-tier GPU optimizations: GPU render stays active on CPU-EP
fallback, 256² mask-res `MatteEdge` feather blur, overlay batching, `scale = 0.25 | 0.5`, zero-pass
passthrough, `OpenVINO` + `XNNPACK` EPs); **AM-29** (Single GPU Submitter, 3-slot `MAP_WRITE` ingest
ring + MJPG→planar YUV `tjDecompressToYUV2`, valid GPU scratch → `MAP_READ | COPY_DST` readback
rings, 4-slot sink mailbox separating published vs acquired, `Queue::write_texture` mask upload,
`winit` + `egui-winit` + `egui-wgpu` replacing `eframe`, TDR third-party shader quarantine, disk
asset re-decode); **AM-30** (free-order composable `Vec<Layer>` stack replacing chain-only DAG &
`PlanRejected`); **AM-31** (demand-driven multi-capability `ModelOutput` + timestamped
`TrackingFrame`/`GestureFlags`, 0 ms when unused, `MatteEdge` removed from ONNX reload keys,
Inference Thread owns `reset_state()`); **AM-32** (two-tier `.gcplug` with Tier-1 declarative in M4 and opt-in `wasmi` Tier-2 + `active == 0`
GPU pass skip in M7/v2.1, unified MSRV 1.92); **AM-33** (corrects YUV limited-range typo `60–255` →
`16–235`/`16–240`, adds `pts_ns`, capture negotiation, driver `bytesperline`, 256 B alignment,
stable-ID hot-plug, cancellable shutdown, per-layer/capability cost badges in UI, and
render-loop-only zero-allocation testing); and **AM-34** (framework-first milestone re-sequencing M0–M11: Linux virtual-camera output & visual
QA moved to M3 before plugins/UI/AI, `greencam-ai` moved to M6 right before M7 Tier-2 interactive
plugins, and M4/M7 scoped to 1–2 minimal proof plugins each); and **AM-35** (live drag-drop
experimentation with multi-instance `LayerInstance` + explicit Save/Save-as-Preset/Revert, and
**M5b Plugin Manager** installing/removing pinned GitHub/GitLab `.gcplug` releases over HTTPS via
`ureq`+`rustls`+`zip`, `installed.toml` + `PluginSource`, `trusted = false`, atomic `.staging/`
validation, and safe hot-uninstall). Recorded as challenges C19 … C26 in `00` §6 and synced across
design doc §10 and `00`–`06`.

**Twelfth wave — M6 matting research & Model Manager sync (2026-12-22).** Replaced the bundled
`MODNet` default with a 4-tier Model Manager registry: 3 permissive direct-download tiers
(`BiRefNet-lite` MIT dGPU, `PP-MattingV2-STDC1` Apache-2.0 balanced, `PP-HumanSegV2-Lite`
Apache-2.0 low-tier / CPU-EP; exact URLs + `sha256` digests left for M6 implementation) plus `RVM`
(GPL-3.0) as **guided manual `.onnx` import only** (`[Go to download]` + `[Import .onnx file]`, no
in-app download, no `.pth`), corrected RVM's outputs (`fgr` + `pha` + `r1o..r4o`) and
`downsample_ratio` rule,
and recorded 2026 `ort 2.0.0-rc.15` EP updates (XNNPACK threading, OpenVINO plugin EP, DirectML
maintenance mode, CoreML `MLProgram` + static shapes, TensorRT engine cache). Recorded as **AM-36**
in design doc §10 and **C27** in `00` §6.

## Doc conventions

These govern the stack's specs. Repo-wide conventions (the metadata block, tables, links, citations)
are in [`../README.md`](../README.md).

* **`**FROZEN**` / `**OPEN**` markers** on every contract row. FROZEN means a slice doc must match
  it exactly and only an amendment in `00-component-map.md` — with a reason and a number — may change
  it (AGENTS.md: never quietly re-baseline). OPEN means a slice doc is expected to propose the shape,
  and is allowed to change it with a written reason.
* **Specs only — no implementation in this phase.** Signature sketches are Rust syntax used as
  notation; they are not code, are not compiled, and are not a to-do list. Field and parameter detail
  lands with the code, in the slice wave.
* **Every research fact cites the design doc.** Any claim about an OS API, a crate, a format, a budget
  number, or a licensing constraint carries a section reference in the form §8.1, §8.2.5, §8.3, §8.4,
  §9.1, §9.3, §9.5. Research that is not in the design doc does not enter a design doc here; it goes
  back to the lead to be added upstream first.
* **No new technical claims.** A doc that needs a claim the design doc does not make has not
  finished: it lists the need under "Open challenges" and reports it.
* **"Open challenges" format** — one section per challenge, in `00-component-map.md` §6, each with an
  `C<n>` id and these lines: **Conflict** (the two texts that disagree, with sections), **Options**
  (2–3, named, none silently chosen), **Owner** (lead, or the slice doc that settles it), **Status**
  (open / settled by §9.7 spike n / amended). Challenges are listed and reported, never fixed inside a
  slice doc.
* Gate and budget **numbers live only in `06-roadmap.md`** (AM-11); every other file points at it.

## Gates for this stack

`python3 scripts/check-docs.py` (AGENTS.md "Verification gates") checks the stack's blocks, tables,
links and citations. Code gates — `cargo fmt`/`clippy`/`test`, `cargo bench`, `rayloc scan --staged` —
start applying when code lands, from M0 onward; CI runs no code gate, so an unrun gate is a reported
gap, never a pass.
