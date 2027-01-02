---
type: process
summary: How documents live in this repo — the metadata block, the status vocabulary, the layout, and the doc gate
status: approved
date: 2027-01-01
---

# GreenCam docs — process

This file is the **process** document for `docs/` and it **owns** the rules stated here: where a
document belongs, what its header says, who may change its status, and which gate checks it.
[`../AGENTS.md`](../AGENTS.md) § "Documents" keeps only the pointer to this file; the code gates and
the engineering process stay there. It indexes every document in the repo; it deliberately contains
**no technical design content** — that lives in the documents it indexes.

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
the document is for and whether it is allowed to change. Adding a document means adding its block in
the same commit.

## Status legend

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

`.github/workflows/docs-status.yml` writes exactly the two CI statuses above and bumps `date`: on a
merge to `main`/`master` it resolves the merged pull request from the pushed commit, reads its
labels, and sets `approved` — or `await-reviewing` when the PR carries `submit-for-review`, for
documents that must pass through several people before development starts. Labels are read live, not
as a snapshot: an edge case is corrected by hand, which is what the human-owned statuses are for —
do not build label-timestamp matching for it.

## Layout

| Path | What lives there |
| :--- | :--- |
| [`greencam_architecture_design_document.md`](greencam_architecture_design_document.md) | `architecture` — the source of truth: two top priorities, pipeline stages, crate boundaries, host contracts, §8 research record, §9 OS boundaries, §10 contract rulings AM-1 … AM-37 |
| [`design/README.md`](design/README.md) | `process` — index of the v2 design stack: reading order, decisions left to the human, review record, reported gaps |
| [`design/`](design/) | `spec` / `ui-ux` / `plan` — the v2 design stack: component map, five slice specs, roadmap. Specs only: no crate, Cargo entry, test, or line of Rust |
| [`modules/m0-greencam-core/README.md`](modules/m0-greencam-core/README.md) | `process` / `spec` / `plan` — M0 (`greencam-core`) module specification and agent implementation plan |
| [`modules/m1-linux-capture-ingest/README.md`](modules/m1-linux-capture-ingest/README.md) | `process` / `spec` / `plan` — M1 (Linux capture + GPU ingest: `greencam-io` + `greencam-gpu` ingest) module specification and agent implementation plan |
| [`modules/m2-render-framework/README.md`](modules/m2-render-framework/README.md) | `process` / `spec` / `plan` — M2 (Single-submitter render framework: `greencam-gpu` compositor, `MatteEdge`, texture manager, WGSL loop lint, TDR quarantine) module specification and agent implementation plan |
| [`modules/m3-linux-output-qa/README.md`](modules/m3-linux-output-qa/README.md) | `process` / `spec` / `plan` — M3 (Linux virtual camera output & visual QA: `greencam-gpu` pack/readback + `greencam-io` `v4l2loopback` & PipeWire) module specification and agent implementation plan |
| [`modules/m4-tier1-plugins/README.md`](modules/m4-tier1-plugins/README.md) | `process` / `spec` / `plan` — M4 (Tier-1 declarative `.gcplug` plugin framework: `greencam-plugin`, `greencam-gpu` Tier-1 filter & JPEG/PNG/GIF assets, `tint-color` & `image-sticker` proof plugins) module specification and agent implementation plan |
| [`modules/m5-desktop-ui/README.md`](modules/m5-desktop-ui/README.md) | `process` / `ui-ux` / `spec` / `plan` — M5 (Desktop UI & Composable Layer Stack Editor: decoupled `greencam-ui` `app`/`surface`/`frontend/egui`, `wgpu 31` zero-copy preview, Dynamic Inspector, Diagnostics, explicit Save/Revert) UI/UX design, module specification, and parallel implementation plan |
| [`modules/m6-ai-inference/README.md`](modules/m6-ai-inference/README.md) | `process` / `ui-ux` / `spec` / `plan` — M6 + M-C1 (General multi-capability AI Inference Plane `greencam-ai`, typed pipeline channels, 4-tier matting Model Manager, CPU-EP fallback, `green-backdrop` & `virtual-background` matting plugins, and UI integration) UI/UX design, module specification, and parallel implementation plan |
| [`modules/m5b-plugin-manager/README.md`](modules/m5b-plugin-manager/README.md) | `process` / `ui-ux` / `spec` / `plan` — M5b (Plugin Manager popup modal with Marketplace / GitHub / Installed tabs, standalone & multi-plugin GitHub repo installer with checkbox selection, pre-download risk warning & `.staging/` validation, `[Check Updates]`, safe hot-uninstall, and extensible `PluginCatalogProvider` architecture) |
| [`modules/m7-tier2-interactive/README.md`](modules/m7-tier2-interactive/README.md) | `process` / `ui-ux` / `spec` / `plan` — M7 (Tier-2 interactive `.gcplug` `wasmi` runtime, zero-alloc `64×36` matting `SilhouetteFrame` channel, zero-swap `Additive`/`SrcOver` interactive GPU passes, `golden-aura` & `soap-bubble-play` proof plugins, and Studio Diagnostics/recovery UX) |
| [`modules/m8-for-macos/README.md`](modules/m8-for-macos/README.md) | `process` / `spec` / `plan` — M8 on macOS (macOS preview & seam honesty: AVFoundation capture in `greencam-io`, OS-blind `preview_demo_*` and system-gate tests, `cfg_scan_only_greencam_io`, macOS part of spike 9.7-4, `scripts/bootstrap/MacOS.sh`, macOS Dependencies Installer path, macOS adapters for `greencam-ai`/Model Manager and `greencam-plugin`/Plugin Manager, macOS runtime fixes in `greencam-ui`, `greencam-io` desktop-shell facade; Windows reviewed separately) module specification and implementation plan |
| [`modules/m8-m9-for-windows-11/README.md`](modules/m8-m9-for-windows-11/README.md) | `process` / `spec` / `plan` — M8 + M9 on Windows 11 (Windows 11 preview, seam honesty & virtual camera output: Media Foundation `IMFSourceReader` capture and ConsentStore probe, M9 `MFCreateVirtualCamera` + `greencam_media_source.dll` COM media source + Session 0 IPC + spike 9.7-2, `greencam-plugin` compile and file-locking fixes, cross-platform Python venv and script re-exec fixes, Windows ONNX Runtime AMD/DirectML spike and Dependencies Installer path, `scripts/bootstrap/Windows.ps1`, generalized EP fallback chain, `write_atomic` handle fix, pure GUI release build, UI runtime checks, and WiX `.msi` packaging) module specification and implementation plan |
| [`modules/m10-macos-preview-window/README.md`](modules/m10-macos-preview-window/README.md) | `process` / `spec` / `plan` — M10 on macOS (GPU-resident preview-window output with a combined-submit coordinator; CMIO deferred to M10b) |
| [`plugin-developer-guide.md`](plugin-developer-guide.md) | `spec` — first GreenCam plugin developer guide & repository specification: standalone and multi-plugin GitHub repo layouts, `manifest.toml` reference, Tier-1 WGSL shader & asset contracts, copy-paste templates, local testing, and publishing checklist |
| [`plugin-framework-sdk.md`](plugin-framework-sdk.md) | `spec` — technical reference for the GreenCam Plugin Framework SDK: pipeline architecture, data channels, Tier-1 & Tier-2 capabilities, ABI memory layouts, host limits, and fault lifecycle |
| [`manual/how-to-use-your-phone-as-a-webcam.md`](manual/how-to-use-your-phone-as-a-webcam.md) | `process` — user manual for connecting an Android phone (native USB UVC webcam) or iPhone (macOS Continuity Camera) as a GreenCam camera source, including standard setup flows and troubleshooting |
| [`superpowers/specs/2027-01-01-wifi-phone-camera-design.md`](superpowers/specs/2027-01-01-wifi-phone-camera-design.md) | `spec` — Dedicated `greencam-companion` crate design: local self-signed HTTPS + WebRTC WHIP server, QR/PIN pairing modal, Studio Dark mobile webapp (Stream + Remote Control tiles), and viewport waiting state |
| [`superpowers/specs/2027-01-01-wifi-webapp-ui-ux.md`](superpowers/specs/2027-01-01-wifi-webapp-ui-ux.md) | `ui-ux` — Complete UI/UX design for the GreenCam Mobile Companion Webapp (Studio Dark palette, shared logo architecture, wireframes, custom SVG icons, orientation-lock sheet, and accessibility contract) |
| [`superpowers/plans/2027-01-01-wifi-phone-camera.md`](superpowers/plans/2027-01-01-wifi-phone-camera.md) | `plan` — 5-wave parallel subagent (`se-swarm`) implementation plan for dedicated `greencam-companion` crate (WebRTC WHIP server, companion webapp, Remote Control seam, portrait pipeline, and desktop UI) |
| [`2027-redesign/README.md`](2027-redesign/README.md) | `process` / `ui-ux` / `spec` / `plan` — 2027 GreenCam OSS macOS Tahoe (*Quiet Broadcast Desk*) UI redesign: Apple Mac App Store compliance & UX guide (`ui-ux-2027-redesign.md`), exported `1440×900` PNG references (`references/`), Option 1 `egui 0.35` technical spec (`spec.md`), and 5-wave parallel implementation plan (`plan.md`) |
| `research/`, `decisions/` | reserved for `type: research` notes and `type: process` decision records when they land; same block, same gate |

A subdirectory of `docs/` may carry its own `README.md` index; it is a document like any other and
carries the block. The v1 app's docs stay in `boneyard/docs/` — they belong to the shipped site and
its image links.

## Doc conventions

* **Every document lives under `docs/`, tracked in git**: no design doc, spec, plan, UI/UX sheet,
  research note, or decision record goes in the repo root, in `crates/`, in a chat log, or in an
  email. Root `README.md` and `AGENTS.md` are tool/app files and are exempt.
* **Every document carries the metadata block above**, added with the document, and its `date` moves
  with every material change.
* **Documents do not re-state the rules.** Ownership is singular: architecture is owned by the
  design document, the document rules by this file, the code gates and contributor process by
  `AGENTS.md`. A document points at its owner instead of copying it.
* **Design content lives in the design document it belongs to**, not in an index. Index files list,
  order, and report status; they carry no technical claims of their own.
* Tables stay well-formed: header, separator, and every row with the same cell count.
* Links are relative and must resolve; the link set is checked, not assumed.
* Cross-references by `file:line` are recomputed whenever a document's line numbers move — a header
  insertion shifts every line, and a stale citation is a defect, not noise.
* Slice- and stack-level conventions (`**FROZEN**` / `**OPEN**` markers, the open-challenges format,
  "specs only") belong to the stack they govern; see
  [`design/README.md`](design/README.md) § "Doc conventions".

## Gates that apply to these docs

`python3 scripts/check-docs.py` runs over `docs/**.md` and is listed in AGENTS.md "Verification
gates": it fails on a missing or malformed metadata block, a ragged table, an unresolved relative
link, or a `file:line` citation that points past the end of its target. Exit 0 is a pass, exit 1 is a
finding; `--strict` makes a pre-PR free-text status a finding too.

CI runs only `docs-status` (the status writer above), so **code gates are local**:
`cargo fmt`/`clippy`/`test`, `cargo bench`, `rayloc scan --staged` apply from M0 onward, and a gate
skipped locally is a reported gap, never a pass. Contributor and agent process rules live in
[`../AGENTS.md`](../AGENTS.md).
