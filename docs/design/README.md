# GreenCam v2 — design documents

**Status: Design phase — for human review, nothing implemented.**

This directory is the high-level design stack for v2. The architecture document
[`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) owns
*what* we build and *why*, and keeps ownership of that decision. These files are the layer under
it: component contracts, slice assignments and a roadmap, written as **specs only — no
implementation in this phase**. No file here creates a crate, a Cargo.toml entry, a test, or a
line of Rust.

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

## Doc conventions

* **`**FROZEN**` / `**OPEN**` markers** on every contract row. FROZEN means a slice doc must match
  it exactly and only an amendment in `00-component-map.md` — with a reason and a number — may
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
* **"Open challenges" format** — one section per challenge, in `00-component-map.md` §6, each with
  an `C<n>` id and these lines: **Conflict** (the two texts that disagree, with sections),
  **Options** (2–3, named, none silently chosen), **Owner** (lead, or the slice doc that settles
  it), **Status** (open / settled by §9.7 spike n / amended). Challenges are listed and reported,
  never fixed inside a slice doc.
* Tables stay well-formed: header, separator, and every row with the same cell count.
* Links are relative and must resolve; the link set is checked, not assumed.

## Gates that apply to these docs

There is no CI (AGENTS.md). For a design doc, "done" means: markdown table cell counts verified,
relative links verified, and the wave's findings reported to the lead. Code gates
(`cargo fmt`/`clippy`/`test`, `cargo bench`, `rayloc scan --staged`) start applying when code
lands, from M0 onward. Contributor and agent process rules live in
[`../../AGENTS.md`](../../AGENTS.md).
