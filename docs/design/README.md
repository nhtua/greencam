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
| [`00-component-map.md`](00-component-map.md) | 1 | Component map, frozen shared contracts, dependency direction, slice assignments, roadmap M0..M10, open challenges | Written — for review |
| `01-io-portability.md` | 2 | Capture + sink backends, host states, `MockCapture` | Not written |
| `02-inference-plane.md` | 2 | `VisionModel` impls, EP chain, capability registry | Not written |
| `03-control-plane.md` | 3 | Wasm host, manifest, uniform ABI, shader lint gate | Not written |
| `04-render-plane.md` | 3 | Layer DAG, ping-pong pair, asset→VRAM, device-lost recovery | Not written |
| `05-ui-and-virtual-camera.md` | 4 | Control surface, output fan-out, host-state UX | Not written |

Wave 2+ documents do not exist yet; their scope is defined by §4 of
[`00-component-map.md`](00-component-map.md), which is the entry point for every later wave.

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
