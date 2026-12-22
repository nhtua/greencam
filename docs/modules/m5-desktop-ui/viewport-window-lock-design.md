---
type: spec
summary: Lock the window height to the viewport aspect — window width and height resize together so the stage never letterboxes; 800 px floor, work-area ceiling
status: drafting
date: 2026-12-22
---

# Viewport window-lock design

## Intent and why

The shell letterboxes the preview inside the stage whenever the window's aspect
differs from the output aspect (see the user's screenshot of 2026-12-21: empty
bands above and below the well). Task 12 shipped the geometry for a perfect fit
— [`plan_window_fit`](../../../crates/greencam-ui/src/app/controller.rs) — but
only as a one-shot action behind the "Fit window to preview" button. This design
generalizes that geometry into a **continuous lock**: the window's height is
always derived from its width, the visible rails, the vertical chrome, and the
output aspect, so the stage matches the aspect at rest and no band ever appears.
The window and the viewport resize together.

## Goals

* The stage (middle band between the rails) matches the output aspect whenever
  the window is at rest → no letterbox bands above/below the well.
* Window height re-locks on **any chrome-changing geometry change**: user width
  resize, the stats-pane toggle (adding/removing the stats pane height, then
  re-locking), capture-aspect changes, and tier-switch resizes. Rail widths are
  prefs-only with no drag widget, and the compact splitter is vertical, so
  neither produces a release re-lock trigger.
* Floor: the window never scales below **800 px** wide. Ceiling: the monitor
  work area when one is known (existing clamp); maximizing is not a supported
  state.
* The Layers and Inspector panes stay scrollable; adding layers never changes
  the window size.

## Non-goals

* No change to rail-width persistence, clamps, or the 1024/1280 tier
  breakpoints — the lock reads the current values, it does not freeze them.
* Task 10's centered letterbox stays as the honest fallback for the imprecise
  path (WM-refused resize, degenerate window) — untouched.
* No `greencam-gpu`/capture changes; the only measurement surface is `ui_delta`.
* The "Fit window to preview" button keeps working unchanged (still useful to
  re-perfect the window after a clamped/imprecise state).

## Decisions (user, 2026-12-21)

* Trigger: "when open stats, just simply re-calculate the current window height
  by adding the stats pane height, then re-lock to the ratio" — i.e. any
  geometry change re-locks, not just width drags.
* "our greencam won't allow maximize to screensize (because we locked the
  window ratio)" — no maximize support.
* "plugin panes and plugin-setting pane should be scrollable when its content
  exceeds the height of the pane so adding more layers won't change window
  size" — already true via the panes' `ScrollArea`s; locked down by regression
  test.
* Lands as stacked commits on `feat/m5-desktop-ui` (PR #33 grows).
* Minimum width: 800 px.
* Mechanism: approach A (below); rail widths have **no drag widget** (prefs-only,
  persisted), and the compact splitter is vertical, so no rail/splitter release
  re-lock exists or is needed.

## Approaches considered

* **A — resize-driven lock (chosen).** Generalize Task 12's geometry: a
  width-driven derivation (target height = stage width / aspect + vertical
  chrome) in the controller, applied by the winit loop on user-driven `Resized`
  events and by shell-originated re-lock requests through the separate
  `pending_window_lock` channel
  ([`WindowFitRequest`](../../../crates/greencam-ui/src/frontend/egui/panels/mod.rs)),
  each applied as ONE request with the lock echo guard
  ([`apply_window_lock`](../../../crates/greencam-ui/src/frontend/egui/window.rs))
  so no resize loop can form. Reuses the work-area clamp and the imprecise
  explain-once path.
* **B — WM-level constraints only (dropped).** No window-manager protocol
  (xdg-toplevel, X11 hints) can express "height follows width"; only the 800 px
  floor is enforceable that way. Cannot deliver the lock.
* **C — never resize; fill-and-crop (dropped).** Freely resizable window with
  the viewport always filling via center-crop removes the bands but contradicts
  the explicit height-lock request and breaks `Fit (whole frame)` (crop ≠ whole
  frame).

## Calls the builder makes (lead, not user-decided)

* The 800 px floor is expressed in the same units as the tier breakpoints
  (egui points, UI-scale applied) for consistency; enforced by clamping in the
  resize handler (one corrective request), not by depending on WM min-size
  support.
* During an interactive window **width** drag the height follows live — that is
  the request ("window size and viewport change together"). Rail widths have no
  drag widget, and the compact splitter never changes horizontal chrome, so
  neither has a release re-lock trigger.
* No maximize interception: the lock + work-area clamp subsume it. If a WM
  forces a maximized shape, the next `Resized` re-derives and the imprecise path
  explains once.
* The derivation keeps using `output_aspect_px` (the negotiated output dims) —
  the same aspect source Task 12 uses. A preview whose aspect differs from the
  output stays an existing letterbox case, out of scope.

## Constraints

* `ui-ux.md` §4.4 (the centered-letterbox sentence) is amended in the same
  commit that changes the behavior (repo rule).
* Every re-lock is exactly ONE `request_inner_size` per trigger; echoed
  `Resized` events are suppressed by the existing single-shot guard.
* Hardware/WM behavior (does Hyprland honor app-driven resizes?) stays an
  `#[ignore]` hardware test with exact setup steps; unrun gaps are reported,
  never guessed. This host cannot test a real WM.
* Tests run serial (`--test-threads=1`); cargo targets never in `/tmp`.

## What is left to the builder

* The exact event plumbing for the stats-pane toggle and capture-aspect re-locks
  (frontend dispatch → `pending_window_lock` with the current aspect/chrome), and
  how the `Resized` handler distinguishes user-driven resizes from its own
  echoed requests mid-drag.
* Headless geometry tests for the derivation (width → height, stats delta, floor
  clamp, tier change) plus the scroll-invariance regression; the real-WM check
  extends the Task 12 example form.
