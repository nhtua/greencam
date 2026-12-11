---
type: process
summary: Index of the v2 design stack — reading order, decisions left to the human, review record, reported gaps
status: await-reviewing
date: 2026-12-11
---

# GreenCam v2 — design documents

**Status: Design phase — for human review, nothing implemented.**

This directory is the high-level design stack for v2. The architecture document
[`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) owns
*what* we build and *why*, and keeps ownership of that decision. These files are the layer under it:
component contracts, slice assignments and a roadmap, written as **specs only — no implementation in
this phase**. No file here creates a crate, a Cargo.toml entry, a test, or a line of Rust.

Repo-wide document rules — the metadata block, the status vocabulary, the doc gate — are owned by
[`../README.md`](../README.md) and [`../../AGENTS.md`](../../AGENTS.md); this file only indexes the
stack and records its review state.

## Index

| File | Wave | Covers | Status |
| :--- | :--- | :--- | :--- |
| [`00-component-map.md`](00-component-map.md) | 1 | Component map, frozen shared contracts, dependency direction, slice assignments, open challenges | Written — for review |
| [`01-io-portability.md`](01-io-portability.md) | 2 | Capture + sink backends per OS, host states + remediation strings, `RawCaptureFormat`, per-sink format/stride table, spikes | Written — for review |
| [`02-inference-plane.md`](02-inference-plane.md) | 2 | `VisionModel` impls, model registry, EP chain, preprocess/postprocess, CPU-fallback row | Written — for review |
| [`03-control-plane.md`](03-control-plane.md) | 2 | Wasm host, `PluginManifest`, `ParamBlock`/`DrawCommand`, trust model, shader lint gate | Written — for review |
| [`04-render-plane.md`](04-render-plane.md) | 2 | Device ownership, layer DAG, ping-pong pair, asset→VRAM, `MatteEdge`, device-lost recovery | Written — for review |
| [`05-ui-and-virtual-camera.md`](05-ui-and-virtual-camera.md) | 2 | Control surface, diagnostics, host-state UX, per-OS onboarding, accessibility | Written — for review |
| [`06-roadmap.md`](06-roadmap.md) | 4 | Milestones M0–M10 + M-C1, exit tests, measured gates, methods, spikes, amendment ledger | Written — for review |

`06-roadmap.md` is the **single** milestone/gate table; the component map points at it. The rulings
these docs implement are recorded in the design doc's §10 (AM-1 … AM-12): contract ownership, the
seven `SinkState` names, `denied_by`, `PluginState`, `PipelineError`, `MatteEdge`, the per-frame
`CommandBatch` shape, gate rules, and the v2.0 scope decisions.

## Review path

Suggested reading order: this file → `00-component-map.md` §2 (the frozen contract rows) and §6
(conflicts C1–C9) → the design doc **§10** (AM-1 … AM-12, the rulings everything reconciles to) →
each slice doc `01`…`05` → `06-roadmap.md` last, because its milestones and gate numbers are the only
place numbers live (AM-11).

**Needs your decision** — the items the stack deliberately leaves to the human:

* `PermissionState` variants: `00:66` and `00:134` carry four proposed names as an **OPEN** set;
  §9.1 fixes only the rule ("queryable before `open`"), not the names.
* `Fmt24` byte order: `01:102` — §9.2 lists `24` without saying 24RGB vs 24BGR, so the swizzle is
  unverified and marked OPEN.
* The per-sink format/stride table (`01:129`): owned by `01`, values measured at M6, not ruled now.
* Scene-change trigger ownership (`02:231`): currently "lead", i.e. unassigned in code terms.
* Windows install split (`01:121`): the COM media source needs a machine-wide (admin) registration
  while `MFVirtualCameraAccess_CurrentUser` is our runtime default — installer shape is unresolved.
* Feature-flag names (`00:194`) and the DirectShow fallback shape (`01:256`): proposals, not settled.
* Milestone shape and every gate number: `06-roadmap.md` M0–M10 + the consumer-app milestone.
* v2.0 scope decisions: chain-only compositing, bridges behind feature flags, no GPL/AGPL dependency
  in the Apache-2.0 core, RVM weights out-of-tree (`03`, `04`, AGENTS.md boundaries).

**Reported gaps, not hidden ones:** `cargo bench` has no criterion targets and no baseline (AGENTS.md:
no baseline, no merge) — the first baseline is recorded at M1; capture and virtual-camera tests stay
`#[ignore]` with their setup command in the comment. **Closed by AM-24:** nokhwa's license is verified
(Apache-2.0 **from 0.5.1**; 0.5.0 and every 0.4.x are MPL-2.0, pin `≥ 0.5.1`). CI is one workflow,
`docs-status` — it writes document status on merge and runs no code gate.

**Review record:** nine review waves closed over the stack — contract, fact and citation passes by
`@advisor` and `@advisor-contract`, ending in `CONTRACT CLEAN` (192 AM-citation sites checked, 0
mismatches; 0 malformed table rows; 41 relative links resolve). Amendments AM-1 … AM-12 close those waves; the change
ledger is `06-roadmap.md` §"amendment ledger".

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
as challenges C10 … C18 in `00` §6; ledger rows L10–L14 record the roadmap fixes they require.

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
