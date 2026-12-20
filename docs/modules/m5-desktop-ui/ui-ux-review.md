---
type: process
summary: Screenshot-led M5 UX review with prioritized findings from six captures and the earlier code audit.
status: drafting
date: 2026-12-20
---

# M5 Desktop UI — screenshot-led UX review

## Scope and evidence

This revision replaces the earlier code-only alignment verdict with a consolidated review of six
user-supplied captures: the annotated studio, start screen, unsaved-Look quit dialog, wide window,
preview-only narrow window, and compact right-rail window. The captures are not committed.

The previous findings were compared with the screenshots and spot-checked against source at
`adb9d94` (2026-12-20). **The capture build ID was not supplied.** A current-source path may therefore
already contain a fix for something visible in an older capture.

Evidence labels used below:

* **Seen** — visible in a capture, or explicitly reported by the user for that capture.
* **Code** — the mechanism is present in the cited current source.
* **Verify** — reproduce on the captured build before changing code; static images cannot prove
  timing, streaming state, keyboard behavior, or screen-reader behavior.

## Verdict and priorities

**Not ready for visual sign-off.** The studio structure is recognizable and the preview remains the
largest element, but output feedback, transparent overlays, missing glyphs, and narrow-layout
clipping affect primary tasks. The earlier statement that spacing, host-state UX, and the quit modal
were simply “aligned” is withdrawn: tokens or handlers existing in code do not prove that the
rendered experience works.

* **P0:** output correctness or potential work loss; reproduce and fix first.
* **P1:** primary-workflow or responsive blocker; fix before visual sign-off.
* **P2:** next polish/accessibility pass.
* **Defer:** low-value, cosmetic, latent, or better handled outside this UX report.

## Prioritized findings

### UX-01 · P0 · Verify — Virtual-camera liveness is not communicated (mark 5)

**Evidence.** Every capture shows green **▶ Start** and **○ Preview only**. The user reports that
Start actually streams to `v4l2loopback` while those indicators remain unchanged. This is a
user-reported runtime state, not something a still image can independently prove.

Current source already has an intended real-liveness path: `AppController::cta()` can return `Stop`
from `active_sink` (`crates/greencam-ui/src/app/controller.rs:595-600`), the pipeline gates that
identity on output-active state (`crates/greencam-ui/src/app/pipeline.rs:836-845`), and the shell
uses it for the tally (`crates/greencam-ui/src/frontend/egui/window.rs:618-622`). Reproduce with the
captured commit before changing this path.

**Required behavior.** Show **Starting…** immediately after activation, then **■ Stop** plus
**● Virtual camera on — <sink>** only when that sink is actually live. Stop must reverse both.
Failure, permission, and retry states must never retain the healthy green Start presentation. Do
not infer liveness from a selected preference plus `Ready`.

**Related carryover (S1/S2).** The current source still maps `PermissionDenied` and `GpuDeviceLost`
to `Cta::None` (`crates/greencam-ui/src/app/controller.rs:595-600`), rendered as a disabled empty
button (`crates/greencam-ui/src/frontend/egui/panels/io_bar.rs:331-344`). Remove the blank dead end:
either provide an enabled, labelled retry/remediation action or omit the CTA and put the action in
the remediation row. Reconcile the contradictory CTA matrix in `ui-ux.md:148-161` at the same time.

**Acceptance.** Start → Starting → Stop/live tally → Start/preview tally works on the real sink and
survives a repaint with no new frame. Denied/install/retry states always expose a labelled next
action. See [NN/g: Visibility of System Status](https://www.nngroup.com/articles/visibility-system-status/).

### UX-02 · P0 · Verify — Transparent PNG becomes an opaque black rectangle (mark 7)

**Evidence.** The sticker's transparent area hides the camera inside the selection bounds. This is
an output-compositing correctness bug, not a request for a darker theme.

Current source already contains premultiplied-alpha decode
(`crates/greencam-gpu/src/texture.rs:124-145`), premultiplied `SrcOver` shader output
(`crates/greencam-gpu/src/shaders/overlay_batch.wgsl:82-89`), hardware `OVER` blending
(`crates/greencam-gpu/src/compositor/mod.rs:1680-1697`), and a transparent-border regression test
(`crates/greencam-plugin/tests/fixture_declarative_proof_plugins.rs:745-780`). Reproduce with the
user's `cherry.png` and captured build; investigate the custom-file path, asset generation/binding,
blend state, and preview presentation rather than assuming the current built-in test covers it.

**Acceptance.** Alpha 0 preserves the camera exactly, partial alpha blends without dark fringes,
and alpha 255 remains opaque; preview and virtual-camera output match. Use a checkerboard only in
asset thumbnails/pickers to communicate transparency—never as a substitute for fixing the live
composite.

Do not conflate this with intentional black bars produced by output-side **Fit** when source and
output aspect ratios differ (`crates/greencam-gpu/src/shaders/blit_aspect.wgsl:53-65`). Mark 7 is
black *inside the sticker bounds*, where transparency should reveal the camera.

### UX-03 · P1 · Seen + Code — Hollow-square glyphs and small targets make controls ambiguous (mark 4)

**Evidence.** Hollow squares appear in layer drag/menu controls, Foreground/Background anchors,
Add Layer, Look actions, and diagnostics. Their purpose is not discoverable. The start play triangle,
preview circle, and settings gear render, so this is a per-glyph coverage problem, not a blanket
“all icons are broken” statement.

The affected panel constants include `⠿`, `⋯`, `▲`, `▼`, and `▾`
(`crates/greencam-ui/src/frontend/egui/panels/layer_stack.rs:105-112`) and diagnostics
`●`/`▾`/`▴` (`crates/greencam-ui/src/frontend/egui/panels/diagnostics.rs:96-101`).

**Action.** Inventory every user-facing glyph. Prefer vector/painted icons or plain text; if a font is
bundled, verify its coverage and record its license in the PR. Do not ship fallback boxes. Give
icon-only controls visible tooltips and AccessKit names. Enlarge their interactive rectangles—not
necessarily their visible glyphs—to the design's 28×28 minimum. Include drag handles and gizmo
handles in that hit-target audit. This consolidates previous **A2**; WCAG 2.2's lower 24×24 minimum
and spacing exception are explained in
[W3C: Target Size (Minimum)](https://www.w3.org/WAI/WCAG22/Understanding/target-size-minimum.html).

**Acceptance.** No fallback glyphs at 100/125/150/200% UI scale; every icon-only action has an
accessible name, tooltip, and ≥28×28 target; text anchors remain understandable if an icon fails.

### UX-04 · P1 · Seen + Code — Reserve the logo slot and eliminate blank selectors (mark 1)

**Evidence.** The far-left top-bar position has no GreenCam identity. The camera selector is also
blank in every capture; this blank combo must not become the de facto logo placeholder.

**Action.** Reserve a square 32×32 logo slot at the far left, vertically aligned with the 48 px I/O
bar, with a neutral placeholder until the real asset lands. It need not be a button unless it has a
real action. Separately, render explicit **Select camera** / **Select output** placeholders when no
selection matches. Current combo boxes convert a missing match to `String::new()`
(`crates/greencam-ui/src/frontend/egui/panels/io_bar.rs:140-149` and `:307-316`).

Keep the selected name visible with truncation + full tooltip. Defer stable-ID suffixes for actual
name collisions (previous **C3**) until after the blank-state fix.

### UX-05 · P1 · Seen + Code — Apply the spacing and alignment system to the rails (mark 3)

**Evidence.** Look/layer headings touch or clip at the left edge, rows stick to rail boundaries, and
inspector labels/controls are densely packed against the preview. The problem is visual application,
not absence of tokens: the 4 px spacing scale exists (`crates/greencam-ui/src/frontend/egui/theme.rs:184-198`),
but wide/compact rails are bare child UIs (`crates/greencam-ui/src/frontend/egui/panels/mod.rs:973-1042`)
and the layer panel starts directly with its content
(`crates/greencam-ui/src/frontend/egui/panels/layer_stack.rs:146-159`).

**Action.** Use 8 px outer rail padding, 8 px section gaps, and 4 px row/control gaps on the existing
4 px base. Align section titles, field labels, values, and action buttons to consistent left/right
edges; use hairlines to separate header, stack, and inspector sections. Do not wrap every control in
a card or add uniform large padding that starves the preview at 1024×768. Microsoft's guidance also
recommends alignment for hierarchy and 4 px increments for margins/padding:
[Alignment, margin, and padding](https://learn.microsoft.com/en-us/windows/apps/develop/ui/alignment-margin-padding).

**Acceptance.** No clipped headings at minimum rail widths 240/260 px or 200% UI scale; related
labels and fields share edges; the viewport remains dominant at 1024×768.

### UX-06 · P1 · Seen + Code — Narrow mode overlaps the drawer toggle and cadence readout

**Evidence.** In the 932×618 capture, the gear toggle covers the beginning of the FPS readout, leaving
only a fragment visible. The camera selector is blank as noted in UX-04.

**Code.** Narrow mode renders the viewport into all of `mid`, then places the 28 px toggle at the same
`mid.min` (`crates/greencam-ui/src/frontend/egui/panels/mod.rs:923-950`). The toolbar independently
lays out its cadence at the leading edge (`crates/greencam-ui/src/frontend/egui/panels/viewport.rs:162-181`).

**Action.** Reserve a real leading gutter for the toggle or move it into a dedicated chrome row;
never paint it over toolbar content. Reflow/hide secondary badges by priority, but never clip the
primary Start/Stop action, output state, or all access to Layers/Inspector. Give the drawer toggle a
label such as **Studio panels**.

**Acceptance.** At 932 px and around the 1024 px breakpoint, at every UI scale, no control or readout
is obscured and every panel remains reachable. W3C's reflow exception for video does **not** extend
to the surrounding controls ([WCAG 1.4.10](https://www.w3.org/WAI/WCAG21/Understanding/reflow.html)).
This replaces the previous minor, abstract **R1** badge-hiding finding with the observed blocker.

### UX-07 · P1 · Seen + Code — Fix compact-rail space allocation, scrolling, and focus geometry

**Evidence.** In the 1230×618 compact capture, one layer leaves a large blank area above the
Inspector while the Inspector is confined to the lower half. In the tall captures, both rails also
retain large unused areas.

**Code.** Compact mode uses a fixed 50/50 split (`crates/greencam-ui/src/frontend/egui/panels/mod.rs:876-921`).
Only the narrow drawer has a `ScrollArea`; wide/compact layers and Inspector do not scroll
(`crates/greencam-ui/src/frontend/egui/panels/mod.rs:923-1042`). Focus rectangles separately hardcode
280/300 widths and the same 50/50 split (`crates/greencam-ui/src/frontend/egui/panels/mod.rs:1137-1178`).

**Action.** Make the compact splitter resizable and persist its ratio; choose a content-aware default
instead of 50/50. Give Layers and Inspector independent vertical scrolling in **every** tier so one
layer and 32 layers are both usable. Derive layout and focus rectangles from the same persisted rail
widths and split ratio. Collapsible rails should return space to the preview without making panels
unreachable.

**Acceptance.** Test 1 and 32 layers, a long Inspector, custom rail widths, and the captured
wide/compact/narrow sizes. No unreachable rows, clipped controls, or misplaced F6 focus ring. This
consolidates previous **L1/L2/L3**.

### UX-08 · P1 · Seen + Code — Make the unsaved-Look dialog safe and understandable

**Evidence.** The dialog says “You have 10 unsaved changes in 'Default'”, shows an empty **Save as
name** field, and presents an active green **Save & Quit** beside an equally prominent red
**Discard & Quit**. The backdrop/dialog separation is weak in the capture.

**Code.** The count comes from undo depth (`crates/greencam-ui/src/frontend/egui/panels/modals.rs:110-118`),
the Default name field starts empty (`:130-146`), and Save remains clickable (`:148-163`). The current
comments acknowledge that an empty name falls through to a `DefaultReadOnly` refusal
(`crates/greencam-ui/src/frontend/egui/panels/modals.rs:34-39`): the UI currently permits a click
that can only fail.

**Action.**

* Prefer **“Unsaved changes to ‘Default’.”** If a count is retained, define what one change means;
  this resolves previous **D2** instead of exposing undo-ring depth as a user concept.
* Explain **“Default is read-only. Enter a name to save a copy.”** Suggest a valid name and disable
  Save & Quit until the trimmed name is nonempty. Focus the name field when one is required;
  otherwise focus Cancel. Enter saves only from a valid name field; Escape always cancels.
* Reduce the visual prominence of Discard & Quit and never focus it by default. Strengthen backdrop
  separation and restore trigger focus on close.
* Preserve the existing good behavior: failed save keeps the dialog open and never discards the draft.

**Acceptance.** Empty/whitespace names cannot submit; save failure preserves both draft and dialog;
Tab/Escape stay inside; focus returns on close; the dialog remains usable at 200% scale. W3C APG
recommends initial focus inside the dialog, focus return, and least-destructive initial focus for
hard-to-reverse actions ([Dialog (Modal) Pattern](https://www.w3.org/WAI/ARIA/apg/patterns/dialog-modal/)).

### UX-09 · P1 · Seen + Code — Center-fit the stage; add optional window auto-fit (mark 8)

**Evidence.** In the tall captures, the 16:9 frame is top-aligned and nearly all leftover space is
below it. The area reads as unused application chrome rather than part of the preview.

**Code.** The viewport computes an aspect-locked size and allocates only that rect at the current
cursor; it paints `BG_VIEWPORT` only inside the fitted frame
(`crates/greencam-ui/src/frontend/egui/panels/viewport.rs:313-335`). Fit/Fill exists, but is buried in
the Camera & Output popover (`crates/greencam-ui/src/frontend/egui/panels/io_bar.rs:245-258`).

**Research and options considered.**

* **Stretch to fill:** reject—distorts the camera and breaks WYSIWYG editing.
* **Crop/Fill by default:** reject—removes visible content without consent. Android Media3 recommends
  **Fit** by default and making later crop/zoom changes user-driven, with an interactive scaling
  toggle ([Scale media content across form factors](https://developer.android.com/media/media3/ui/compose-scaling)).
* **Blurred duplicate/background artwork:** reject for GreenCam's default—it can imply an output
  effect and distract from color/alpha judgement.
* **Center-fit + manual window resize:** adopt as the baseline. Centering balances the opposing
  letterbox areas and is robust across window managers. Manual resizing remains available, but exact
  manual aspect-fitting is fiddly and must not be required; centering alone does not remove letterbox.
* **Automatic window resize:** adopt as a **P2 convenience**, not a replacement for center-fit. An
  explicit button can remove avoidable letterbox without making the user calculate window geometry.

**Recommended behavior.**

1. **P1 — center-fit:** paint the **whole available stage** with the neutral viewport token, center
   the fitted output rect horizontally and vertically, and keep a hairline around the actual output.
   Expose **Output fit: Fit (whole frame) / Fill (center-crop)** beside Guides/Compare, using a
   labelled overflow menu in narrow tiers. The existing preference is output-side
   (`crates/greencam-ui/src/app/controller.rs:1336-1340`), so label it as such; do not present it as
   preview-only zoom. Fill must crop, never stretch.
2. **P2 — explicit auto-fit:** add **Fit window to preview** to the viewport toolbar/overflow menu.
   On click, choose the nearest target inner size to the current window using the actual output aspect
   ratio, current visible rail widths (`crates/greencam-ui/src/frontend/egui/panels/mod.rs:846-848`),
   OS/UI scale, and stable chrome heights (I/O bar, viewport toolbar, diagnostics, persistent banners).
   Wide/standard layouts include **left rail → camera viewport → right rail**; compact/narrow layouts
   use their currently visible rails and never switch tiers unexpectedly. Clamp to the current
   monitor's usable work area. Never change camera/output resolution, aspect mode, layers, or Look
   dirty state.
3. **Window-manager fallback:** a tiling WM may ignore or clamp the request. Apply the actual resulting
   size, never retry in a loop, and show a non-blocking explanation if exact fit is impossible.
   Center-fit remains the fallback. Later rail/banner/drawer changes can reintroduce letterbox; the
   user can apply the action again. Transient toasts stay overlaid per UX-10.

Do not fill letterbox space with unrelated cards or decorations. NN/g's empty-state guidance supports
status/help/direct actions for containers that genuinely lack content; geometric letterbox around a
live frame is not missing content
([Designing Empty States](https://www.nngroup.com/articles/empty-state-interface-design/)).
The start screen's **Warm tint / Add sticker** pathways are a good example to keep.

**Acceptance.** Output-side Fit preserves the whole source and the UI stage shows the whole output;
opposing UI letterbox areas are balanced within 1 physical px; Fill is explicit and center-cropped;
gizmo projection stays aligned. When the WM honors auto-fit, the result has no avoidable letterbox
within 1 physical px across UI scales, custom rail widths, and current layout tiers, without changing
output configuration or dirty state. A clamped/denied request leaves a usable centered stage and no
resize loop. UI letterbox, output-side Fit bars, and PNG transparency remain visually distinct.

### UX-10 · P2 · Seen + Code — Collapse empty message space and stop notices shifting the studio (mark 2)

**Evidence.** Mark 2 identifies a message region with no message. The start screen otherwise has a
useful layer empty state, so the fix is not “hide every empty panel”.

**Code.** The shell always creates and measures a remediation/banner child
(`crates/greencam-ui/src/frontend/egui/panels/mod.rs:687-764`). Browser, undo, and notice toasts render
inside that same flow (`crates/greencam-ui/src/frontend/egui/panels/host_banner.rs:68-99` and
`:295-350`), rather than as non-layout-shifting overlays.

**Action.** Return exactly zero height when there is no persistent remediation or GPU banner. Keep
persistent remediation inline; move transient notices/advisories to a dismissible bottom-right
overlay that does not resize the viewport. Support Escape and focus restoration. Add the missing
10-second auto-dismiss for the recovered-GPU banner found in previous **S3**; no such timer was found
in the current spot-check.

This consolidates previous **C1/I3/S3/E1/E2**. Acceptance: no empty band, no preview resize when a
toast appears, and no countdown/spam announcements.

### UX-11 · P2 · Seen + Code — Simplify the start screen's future AI controls

**Evidence.** The start screen shows a full AI Model/Mask Quality inspector while inference is marked
as M6-only. The RVM radio label is clipped at the right edge, and **Choose Weights Folder…** is shown
even with MODNet selected.

**Code.** Both model radios share one horizontal row, the folder button is unconditional, and mask
quality is always shown (`crates/greencam-ui/src/frontend/egui/panels/inspector.rs:658-725`).

**Action.** For M5, use one collapsed disclosure labelled **“AI matting arrives in M6”**, with its
controls disabled until then. Keep the camera, Start, and layer starter actions as the primary
onboarding path. If the full controls remain, wrap radio choices vertically in narrow rails and show
the weights picker only when RVM is selected. This requires a small revision to the current
global-view specification in `ui-ux.md:229`; it is a deliberate simplification, not a request to add
more controls.

## Code-only carryovers still worth retaining

These were not provable from screenshots and should not block visual polish unless runtime testing
confirms impact.

| Previous | Current disposition |
| :--- | :--- |
| **A1** live-region announcements | `last_announcement` is produced in the layer panel, but the frontend spot-check found no shell consumer. Specify a portable AccessKit mechanism or revise `ui-ux.md:249`; test with a real screen reader. |
| **I5** slider numeric editing and PageUp/Home/End | Current plugin sliders are still bare `Slider`s (`crates/greencam-ui/src/frontend/egui/panels/inspector.rs:316-359`). Retain as an accessibility task, not a visual-polish prerequisite. |

## Previous-review triage: what was removed or deferred

| Previous items | Disposition in this revision |
| :--- | :--- |
| **S1/S2** | Folded into UX-01; the blank disabled CTA remains a carryover. |
| **L1/L2/L3/R1/A2** | Made concrete in UX-03/UX-06/UX-07 with screenshot evidence. |
| **C1/I3/S3/E1/E2/D2** | Consolidated into UX-08/UX-10 instead of separate toast/copy findings. |
| **C3** | Blank selector addressed in UX-04; collision suffix deferred. |
| **C2/I1/I2/I4/I6** | Defer the M6 scope pill, insertion/shortcut tweaks, GIF/thumbnail polish, and latent standalone-`vec2` UI until a workflow needs them. |
| **T1/T2/X1** | Removed from this UX action list: contrast-table arithmetic, radius tiers, and literal-lint cleanup are documentation/engineering chores. |

## Recommended order and minimum runtime matrix

1. **P0 correctness:** reproduce UX-01/UX-02 on the captured build; remove the dead-end CTA; protect
   unsaved work in UX-08.
2. **Responsive blockers:** UX-03, UX-06, UX-07—glyphs/targets, overlap, scrolling, and split geometry.
3. **Visual system:** UX-04, UX-05, UX-09 center-fit, UX-10—identity, spacing, preview stage, and
   message layout.
4. **P2 simplification/accessibility:** UX-09 auto-fit, UX-11, and the code-only carryovers.

Use each finding's **Acceptance** block as its exit test. At minimum, exercise the captured sizes
(932×618, 1230×618, 1475×588, and the two tall captures), 1024×768, every UI scale, 1 and 32 layers,
custom rail widths, a real `v4l2loopback` start/stop, transparent and semi-transparent PNGs, mismatched
aspect ratios, auto-fit with the WM honoring/clamping/denying the request, and a dirty-Default quit
with an empty name and a failed save. Hardware tests stay
`#[ignore]` with their exact setup command, per `AGENTS.md`; keyboard and screen-reader checks need a
real runtime, not another source-only review.

## Status

Recorded 2026-12-20. This is a review and prioritization only; no implementation or approved design
specification has been changed. All recommendations **await lead approval**. Where a recommendation
changes `ui-ux.md` (CTA matrix, global AI view, live-region mechanism, or empty-state behavior), amend
that document in the same change rather than letting implementation and design drift apart.
