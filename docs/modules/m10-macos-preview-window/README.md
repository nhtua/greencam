---
type: process
summary: Index and agent handoff guide for M10 macOS preview-window output, approved decisions, scope, and reading order
status: drafting
date: 2026-12-29
---

# M10 — macOS Preview Window Output

This directory holds the approved design, specification, and implementation plan for **M10 macOS
Preview Window Output** ([`design.md`](design.md)). M10 provides GPU-resident output to a macOS popup
window for Window Capture or Screen Sharing. The signed/notarized CMIO Camera Extension is deferred to
a later **M10b** milestone and is not implemented here.

Repo-wide document rules live in [`../../README.md`](../../README.md); contributor gates and engineering
boundaries live in [`../../../AGENTS.md`](../../../AGENTS.md). The current roadmap authority is
[`../../design/06-roadmap.md`](../../design/06-roadmap.md); Task 1 in [`plan.md`](plan.md) performs the
required roadmap and architecture amendment before implementation.

## Scope

* **In scope:** macOS-only Start/Stop popup lifecycle; one clean composited preview window; direct GPU
  blit; combined main-UI/popup submit; multi-window events, resize, and TDR recovery; explicit macOS
  Quit/Cmd+W shell behavior; headless tests and real-macOS QA.
* **Out of scope:** CMIO extension, system camera registration, paid signing/notarization, video player,
  CPU decoding/encoding, whole-frame CPU readback, new sink/state/error enums, and changes to Linux or
  Windows output behavior.
* **Gates:** the existing §5 and AM-25 budgets remain unchanged. Popup UI delta is measured separately
  with median and p95; no estimated blit timing becomes a gate number.

## Decisions taken

| # | Decision | Source |
| :--- | :--- | :--- |
| D1 | M10 is the preview-window milestone; CMIO moves to M10b with spike 9.7-1 preserved. | user, 2026-12-28 |
| D2 | Keep frames on the GPU. No video player, CPU decoding, or CPU readback fallback. | user, 2026-12-28 |
| D3 | Use a combined-submit coordinator so the engine retains one submit/poll and main UI plus popup share one UI submit/poll. | user, 2026-12-28 |
| D4 | Bypass the main preview cadence governor for the popup while presentable; this is an explicit, measured cadence amendment. | user, 2026-12-28 |
| D5 | Initial size follows the output preset, clamps to 80% of the primary monitor while preserving aspect, resets on each Start, and is not persisted. | user, 2026-12-28 |
| D6 | Use a normal non-always-on-top resizable window; Escape does not close the popup. | user, 2026-12-28 |
| D7 | Reuse `SinkKind::Preview`; never fake an `ActiveSink` or claim a system virtual camera. | approved design §1, §6 |
| D8 | The popup samples the clean `preview_slot`, preserves output-mirror orientation, and uses centered Fit scaling. | approved design §5.2 |

No design questions remain. Real-macOS consumer compatibility and measured performance are verification
items, not permission to weaken the design.

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`design.md`](design.md) | `spec` | Approved intent, approaches, combined-submit architecture, window/cadence contracts, and approval record |
| [`spec.md`](spec.md) | `spec` | Current-code findings, target layout, detailed implementation contracts, and verification plan |
| [`plan.md`](plan.md) | `plan` | Dependency-ordered tasks, file ownership, acceptance criteria, risks, and exit checklist |
| [`results.md`](results.md) | `research` | Host details, headless gate results, real-macOS QA outcomes, measurements, and remaining verification gaps |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — boundaries, `unsafe` rules, licenses, and local gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §1, §3, §5 — milestone and gate authority.
3. [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md)
   §8, §9, §10 — host boundary, AM-29, AM-33, and AM-34.
4. [`design.md`](design.md) — approved design and defaults.
5. [`spec.md`](spec.md) §2–§6 — findings and contracts; then [`plan.md`](plan.md) §2–§3 before starting a task.

Upstream proposal: [`../m8-for-macos/preview-window-output-design.md`](../m8-for-macos/preview-window-output-design.md).
