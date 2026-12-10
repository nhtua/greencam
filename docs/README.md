---
type: process
summary: Index of every document under docs/ — the metadata block, the status legend, and the v2 design stack's reading order
status: await-reviewing
date: 2026-12-09
---

# GreenCam docs — index

**Status: Design phase — for human review, nothing implemented.**

This file indexes **everything under `docs/`**, not only the design stack. The rule that governs
these files — where a document lives, what its header says, who may change its status — is owned by
[`../AGENTS.md`](../AGENTS.md) § "Documents and their metadata". `python3 scripts/check-docs.py` is
the gate for it (block shape, table cell counts, relative links, `file:line` citations).

## The metadata block

Every file under `docs/` opens with this block in its **first 6 lines**: nothing before line 1, keys
lowercase in this order, one value per line, blank line 7, the `#` title on line 8.

```markdown
---
type: architecture | spec | plan | ui-ux | research | process
summary: one sentence — what this document decides
status: drafting
date: 2026-12-09
---
```

`date` is the **last material change** (`yyyy-mm-dd`, the UTC day). A material change, a status
transition and the date bump go in the **same commit**. Read the block before the body: it says what
the document is for and whether it is allowed to change.

### Status legend

| Status | Plain meaning | Who sets it |
| :--- | :--- | :--- |
| `drafting` | pre-PR work; the author's own words are allowed in this field | author / agent, locally |
| `await-reviewing` | merged, and named reviewers still have to read it before development starts | CI on merge, when the PR carries `submit-for-review` |
| `approved` | accepted as authority; changes need an amendment | CI on merge, no `submit-for-review` label |
| `WIP` | **the feature this document describes is in progress — in development** | human |
| `Done` | the feature this document describes is in the mainline | human |
| `Outdated` | the document is no longer true | **human only** — CI never sets it and never overwrites it |

`WIP` and `Done` describe the state of the **feature**; `drafting`, `await-reviewing` and `approved`
describe the review state of the **document**. `Outdated` is the human veto over both.
`.github/workflows/docs-status.yml` writes exactly the two CI statuses above and bumps `date`; if an
edge case lands the wrong status, a human corrects it by hand — that is the reserved human set's job.

## Layout

| Path | What lives there |
| :--- | :--- |
| [`greencam_architecture_design_document.md`](greencam_architecture_design_document.md) | `architecture` — the source of truth: pipeline stages, crate boundaries, host contracts, §8 research record, §9 OS boundaries, §10 contract rulings AM-1 … AM-12 |
| [`design/`](design/) | `spec` / `ui-ux` / `plan` — the v2 high-level design stack: component contracts, per-plane specs, the roadmap. Specs only: no crate, Cargo entry, test, or line of Rust |
| `research/`, `decisions/` | reserved for `type: research` notes and `type: process` decision records when they land; same block, same gate |

The v1 app's docs stay in `boneyard/docs/` — they belong to the shipped site and its image links.

## The v2 design stack

| File | Wave | Covers | Status |
| :--- | :--- | :--- | :--- |
| [`design/00-component-map.md`](design/00-component-map.md) | 1 | Component map, frozen shared contracts, dependency direction, slice assignments, open challenges | Written — for review |
| [`design/01-io-portability.md`](design/01-io-portability.md) | 2 | Capture + sink backends per OS, host states + remediation strings, `RawCaptureFormat`, per-sink format/stride table, spikes | Written — for review |
| [`design/02-inference-plane.md`](design/02-inference-plane.md) | 2 | `VisionModel` impls, model registry, EP chain, preprocess/postprocess, CPU-fallback row | Written — for review |
| [`design/03-control-plane.md`](design/03-control-plane.md) | 2 | Wasm host, `PluginManifest`, `ParamBlock`/`DrawCommand`, trust model, shader lint gate | Written — for review |
| [`design/04-render-plane.md`](design/04-render-plane.md) | 2 | Device ownership, layer DAG, ping-pong pair, asset→VRAM, `MatteEdge`, device-lost recovery | Written — for review |
| [`design/05-ui-and-virtual-camera.md`](design/05-ui-and-virtual-camera.md) | 2 | Control surface, diagnostics, host-state UX, per-OS onboarding, accessibility | Written — for review |
| [`design/06-roadmap.md`](design/06-roadmap.md) | 4 | Milestones M0–M10 + M-C1, exit tests, measured gates, methods, spikes, amendment ledger | Written — for review |

`06-roadmap.md` is the **single** milestone/gate table; the component map points at it. The rulings
these docs implement are recorded in the design doc's §10 (AM-1 … AM-12): contract ownership, the
seven `SinkState` names, `denied_by`, `PluginState`, `PipelineError`, `MatteEdge`, the per-frame
`CommandBatch` shape, gate rules, and the v2.0 scope decisions.

## Review path

Suggested reading order: this file → `design/00-component-map.md` §2 (the frozen contract rows) and §6
(conflicts C1–C9) → the design doc **§10** (AM-1 … AM-12, the rulings everything reconciles to) →
each slice doc `01`…`05` → `design/06-roadmap.md` last, because its milestones and gate numbers are
the only place numbers live (AM-11).

**Needs your decision** — the items the stack deliberately leaves to the human:

* `PermissionState` variants: `00:66` and `00:134` carry four proposed names as an **OPEN** set;
  §9.1 fixes only the rule ("queryable before `open`"), not the names.
* `Fmt24` byte order: `01:98` — §9.2 lists `24` without saying 24RGB vs 24BGR, so the swizzle is
  unverified and marked OPEN.
* The per-sink format/stride table (`01:129`): owned by `01`, values measured at M6, not ruled now.
* Scene-change trigger ownership (`02:219`): currently "lead", i.e. unassigned in code terms.
* Windows install split (`01:238`): the COM media source needs a machine-wide (admin) registration
  while `MFVirtualCameraAccess_CurrentUser` is our runtime default — installer shape is unresolved.
* Feature-flag names (`00:193`) and the DirectShow fallback shape (`01:241`): proposals, not settled.
* Milestone shape and every gate number: `design/06-roadmap.md` M0–M10 + the consumer-app milestone.
* v2.0 scope decisions: chain-only compositing, bridges behind feature flags, no GPL/AGPL dependency
  in the Apache-2.0 core, RVM weights out-of-tree (`03`, `04`, AGENTS.md boundaries).

**Reported gaps, not hidden ones:** `cargo bench` has no criterion targets and no baseline (AGENTS.md:
no baseline, no merge) — the first baseline is recorded at M1; nokhwa's license is recorded as
"unverified in the review pass — verify at M1" in the `01` backend license column (`01:174-175`);
capture and virtual-camera tests stay `#[ignore]` with their setup command in the comment. CI is one
workflow, `docs-status` — it writes document status on merge and runs no code gate.

**Review record:** nine review waves closed over the stack — contract, fact and citation passes by
`@advisor` and `@advisor-contract`, ending in `CONTRACT CLEAN` (192 AM-citation sites checked, 0
mismatches; 0 malformed table rows; 36 relative links resolve). Amendments are AM-1 … AM-12 in the
design doc §10; the change ledger is `design/06-roadmap.md` §"amendment ledger".

## Doc conventions

* **`**FROZEN**` / `**OPEN**` markers** on every contract row. FROZEN means a slice doc must match
  it exactly and only an amendment in `design/00-component-map.md` — with a reason and a number — may
  change it (AGENTS.md: never quietly re-baseline). OPEN means a slice doc is expected to propose
  the shape, and is allowed to change it with a written reason.
* **Specs only — no implementation in this phase.** Signature sketches are Rust syntax used as
  notation; they are not code, are not compiled, and are not a to-do list. Field and parameter
  detail lands with the code, in the slice wave.
* **Every research fact cites the design doc.** Any claim about an OS API, a crate, a format, a
  budget number, or a licensing constraint carries a section reference in the form §8.1, §8.2.5,
  §8.3, §8.4, §9.1, §9.3, §9.5. Research that is not in the design doc does not enter a design doc
  here; it goes back to the lead to be added upstream first.
* **No new technical claims.** A doc that needs a claim the design doc does not make has not
  finished: it lists the need under "Open challenges" and reports it.
* **"Open challenges" format** — one section per challenge, in `design/00-component-map.md` §6, each
  with an `C<n>` id and these lines: **Conflict** (the two texts that disagree, with sections),
  **Options** (2–3, named, none silently chosen), **Owner** (lead, or the slice doc that settles
  it), **Status** (open / settled by §9.7 spike n / amended). Challenges are listed and reported,
  never fixed inside a slice doc.
* Tables stay well-formed: header, separator, and every row with the same cell count.
* Links are relative and must resolve; the link set is checked, not assumed.
* **Every document carries the metadata block above**, added in the same commit as the document, and
  its `date` moves with every material change (AGENTS.md: "Documents and their metadata").

## Gates that apply to these docs

`python3 scripts/check-docs.py` runs over `docs/**.md` and is listed in AGENTS.md "Verification
gates": it fails on a missing or malformed metadata block, a ragged table, an unresolved relative
link, or a `file:line` citation that points past the end of its target. CI runs only
`docs-status` (the status writer above), so **code gates are local**: `cargo fmt`/`clippy`/`test`,
`cargo bench`, `rayloc scan --staged` start applying when code lands, from M0 onward, and a gate
skipped locally is a reported gap, never a pass. Contributor and agent process rules live in
[`../AGENTS.md`](../AGENTS.md).
