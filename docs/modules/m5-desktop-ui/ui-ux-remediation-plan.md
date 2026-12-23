---
type: plan
summary: Dependency-ordered remediation plan for the 11 screenshot-led M5 UX findings (UX-01…UX-11) plus carryovers A1/I5, with frozen copy surface, per-task ui-ux.md amendments, and a runtime-matrix exit gate
status: drafting
date: 2026-12-20
---

# Implementation Plan: M5 UX Remediation — screenshot-confirmed findings (`greencam-ui`)

> **For agentic workers:** REQUIRED SUB-SKILL: use subagent-driven-development (recommended) or
> executing-plans to implement this plan task-by-task. Acceptance/verification items use checkbox
> (`- [ ]`) syntax for tracking.

**Goal:** close every finding in [`ui-ux-review.md`](ui-ux-review.md) (UX-01…UX-11 plus carryovers
A1/I5) so the M5 studio is ready for visual sign-off, keeping `greencam-ui` decoupled and the
frame-time budgets intact.

**Architecture:** work lands on `feat/m5-desktop-ui` (PR #33) — the review verdict is "not ready for
visual sign-off", so the P0/P1 findings block that merge. Each task is one Conventional Commit with
its own TDD cycle; every task that changes behavior `ui-ux.md` specifies amends that document **in
the same commit** (the review's Status rule). New user-facing copy is frozen up front (Task 1) so
parallel agents never edit `keys.rs`/`i18n.rs` together.

**Tech Stack:** Rust · `greencam-ui` (egui 0.35, winit 0.30, wgpu 31.0.1) · `greencam-gpu` ·
`greencam-plugin` · `greencam-io` (`desktop` feature).

**Specs:** [`ui-ux-review.md`](ui-ux-review.md) (findings, evidence, Acceptance blocks — each
Acceptance block is its task's exit test) · [`ui-ux.md`](ui-ux.md) (design authority, `status:
approved`, amended per task) · [`spec.md`](spec.md) (contracts) · [`plan.md`](plan.md) (M5 build
plan, completed).

## Global Constraints

* MSRV `1.92`; workspace `wgpu 31.0.1`; zero GPL/AGPL in the Apache-2.0 core; no new dependency
  without a PR note (license, MSRV, build-time cost, why the workspace cannot do it).
* Zero inline user-facing string literals in `panels/*.rs` — every string via `app::i18n::StringTable`
  (`string_table_lint` gate). New copy is frozen in Task 1; tasks add entries only there.
* TDD red → green → refactor per task, under `ponytail` (smallest change that fully solves the
  task). One Conventional Commit per task, buildable and formatted.
* Nothing allocates in the UI render loop; the UI CPU delta budget must not regress (baseline
  median `0.894` / p95 `0.916` ms — Task 15 re-measures).
* A task that changes behavior `ui-ux.md` specifies amends that document **in the same commit**.
  The review names four mandatory amendment sites: the CTA matrix (`ui-ux.md:148-162`), the global
  AI view (`ui-ux.md:230`), the live-region mechanism (`ui-ux.md:250`), and empty-state/toast
  behavior (`ui-ux.md:176-177`); any other drifted section is amended the same way.
* Hardware/windowed tests stay `#[ignore]` with the exact setup command in the test comment
  (`AGENTS.md`); keyboard and screen-reader checks need a real runtime, not source-only review.
* Finding 32 (`final-review.md`) — the frozen `UiFrontend::run` seam — is an accepted deviation;
  do not re-flag or "fix" it.
* Gates run locally before every commit: `cargo fmt --all -- --check` · `cargo clippy --locked
  --all-targets --all-features -- -D warnings` · `cargo test --workspace -- --test-threads=1`
  (radv OOMs in parallel) · `python3 scripts/check-docs.py` · `rayloc scan --staged`.
* Do not extend `boneyard/`; commit no generated artifacts, weights, or `.env`.

## Review Focus

The five most likely ways a reasonable user still gets bitten after all tasks pass their own tests.
Each line's pin lives in the named task's acceptance list:

1. **200% UI scale at minimum rail width (240/260 px)** — headings clip or controls fall off. Pin:
   headless render tests at scale `2.0` in Tasks 5, 7, 9.
2. **A transient toast appearing or dismissing** — viewport must not resize (layout shift). Pin:
   Task 11 banner-height-zero + overlay-out-of-flow test.
3. **Save fails mid-quit** (unwritable presets dir) — draft AND dialog must survive. Pin: Task 4
   failed-save test (preserves both, keeps dialog open).
4. **Auto-fit request clamped or denied by the window manager** — no resize retry loop, centered
   stage stays usable. Pin: Task 12 geometry-clamp test + single-shot request test.
5. **Custom asset file missing/oversized mid-session** (incl. device-lost re-decode) — bundled
   fallback with inline warning, never a black box. Pin: Task 3 custom-file regression test.

## Dependency Graph & Parallelization Map

```text
Task 1 (reproduce P0 on HEAD + freeze StrKey/StringTable surface)
   │
   ├──► Task 2  (UX-01 CTA liveness + dead-end CTA + CTA-matrix amendment)   [Wave A]
   ├──► Task 3  (UX-02 transparent-PNG composite correctness)               [Wave A, parallel with 2]
   └──► Task 4  (UX-08 quit dialog safety)          — after Task 2           (controller.rs conflict)
          │
          ├──► Task 5  (UX-03 glyph inventory + ≥28×28 targets)              [Wave B, after 2]
          │      └──► Task 6  (UX-06 narrow-mode overlap)                    [after 5, viewport.rs]
          │             └──► Task 7  (UX-07 compact split/scroll/focus)      [after 6, mod.rs]
          │                    │
          │                    ├──► Task 8  (UX-04 logo slot + blank selectors)   [Wave C, after 2+5]
          │                    ├──► Task 9  (UX-05 rail spacing/alignment)        [after 5, 6, 7]
          │                    ├──► Task 10 (UX-09 P1 center-fit + fit exposure)  [after 5, 6]
          │                    └──► Task 11 (UX-10 banner zero-height + toast overlay)  [after 7, 9]
          │                           │
          │                           ├──► Task 12 (UX-09 P2 auto-fit window)      [Wave D, after 7, 10]
          │                           ├──► Task 13 (UX-11 start-screen AI view)    [after 5, 9]
          │                           └──► Task 14 (carryovers A1 live-region + I5 slider keys)
          │                                                     [after 11, 13]
          │                                  └──► Task 15 (runtime matrix + gates + bench + PR #33 update)
```

### Multi-Agent Parallel Execution Guide

* **Wave A:** Tasks 2 and 3 are parallel (Task 2 owns `app/controller.rs` + `app/pipeline.rs` +
  `panels/io_bar.rs`; Task 3 owns `greencam-gpu`/`greencam-plugin` asset paths — if Task 3 needs the
  `app/pipeline.rs` asset cache, sequence it after Task 2 to avoid the overlap). Task 4 waits for
  Task 2: both touch `app/controller.rs` (CTA path vs save-validation path) — separate hunks in
  separate worktrees are acceptable only with clean rebase, sequential is the default.
* **Wave B is a chain** (`panels/viewport.rs` then `panels/mod.rs`): Task 5 → 6 → 7 run sequentially;
  one agent may hold all three in a single worktree.
* **Wave C:** Task 8 (`panels/io_bar.rs`) can run parallel with Task 10 (`panels/viewport.rs` stage)
  once Wave B lands, but Task 10 relabels the Camera & Output popover in `io_bar.rs` — keep Task 8
  first, or split the hunks. Task 9 and Task 11 both touch `panels/mod.rs`: run 9 → 11 sequentially.
* **Wave D:** Task 12 (`window.rs` + `app/controller.rs` geometry) and Task 13 (`panels/inspector.rs`)
  are parallel; Task 14 closes the phase after 11 and 13.
* **Task 15** is the lead's closure task (verification + PR update), not a feature agent's.

---

## Ordered Task Breakdown

### Phase 0: Reproduction & Frozen Copy Surface (sequential, single agent)

#### Task 1: Reproduce the P0 findings on HEAD and freeze every new `StrKey`/StringTable entry

* **Finding:** prerequisite for UX-01/UX-02 (review: capture build ID unknown; current source may
  already contain a fix — reproduce before changing code)
* **Commit prefix:** `chore(ui):`
* **Dependencies:** none
* **Description:**
  1. Build `cargo build -p greencam-ui` and reproduce **UX-01** on a real sink:
     `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`, start the app, select the v4l2 sink,
     click Start, and record what the CTA and tally show while streaming (healthy path, the
     post-activation gap before the sink goes live, and the `PermissionDenied`/`GpuDeviceLost`
     blank-button state at `app/controller.rs:595-600` + `panels/io_bar.rs:331-344`).
  2. Reproduce **UX-02** with a custom-file sticker: the reviewer's `cherry.png` is not committed —
     construct an RGBA PNG with alpha-0, alpha-128, and alpha-255 regions (or ask the user for
     `cherry.png`), add it via the Image Sticker `Choose File…` path, and record whether the
     transparent area hides the camera inside the sticker bounds.
  3. Record both results as checkbox outcomes in this plan (Task 1 section) and in the commit
     message. If a P0 finding does not reproduce on HEAD, its task narrows to the residual items the
     review still marks **Code** (UX-01 keeps the dead-end CTA + `Starting…` state; UX-02 keeps the
     custom-file regression coverage the built-in test misses).
  4. Freeze the copy surface for Tasks 2–14 in one commit: add every new `StrKey` variant in
     `app/keys.rs` and its `StringTable` entry in `app/i18n.rs` — the exact strings the review pins:
     `Starting…` · `Virtual camera on — <sink>` tally variant · `Select camera` · `Select output` ·
     `Studio panels` · `Unsaved changes to '<Look>'` (replaces the undo-depth prompt) ·
     `Default is read-only. Enter a name to save a copy.` · `AI matting arrives in M6` ·
     `Output fit` / `Fit (whole frame)` / `Fill (center-crop)` · `Fit window to preview` · icon-only
     control AccessKit names (`Drag`, `Layer menu`, `Expand`, `Collapse`, `Close`). Update
     `string_table_lint` and the i18n unit tests for the new keys. No panel file changes in this task.
* **Acceptance criteria:**
  - [x] UX-01 reproduction recorded: healthy-path CTA/tally behavior on a real sink, plus the exact
        post-activation gap and dead-end states.
  - [x] UX-02 reproduction recorded: custom-file transparent regions vs camera visibility.
  - [x] `cargo test -p greencam-ui --no-default-features` passes with the new frozen keys;
        `string_table_lint` green.
* **Verification:** `cargo build -p greencam-ui` · reproduction runs (setup command above) ·
  `cargo test -p greencam-ui --no-default-features`
* **Files touched:** `crates/greencam-ui/src/app/{keys.rs,i18n.rs}` + i18n tests
* **Estimated scope:** S (2 files + reproduction runs)

**Task 1 results (2026-12-20, HEAD `e9b3214`):**

* **UX-01 reproduced** — headless `MockPipeline` probe of `AppController::cta()` plus a real-sink
  run. Fresh session shows `Cta::Start` with `active_sink` = `None`; activation is fire-and-forget
  (the shell pushes `OutputCmd::Start` as an `AppEffect` — `panels/mod.rs` CtaStart handler) and the
  controller tracks no activation-requested state, so the CTA stays `Start` until `active_sink()`
  reports live: the post-activation gap (`Cta` has no `Starting` variant,
  `app/controller.rs:87-98`). A live sink flips it to `Cta::Stop` (`CtaStop`). `PermissionDenied`
  and `GpuDeviceLost` both give `Cta::None` with `label_key() == None` (`app/controller.rs:595-602`),
  which `panels/io_bar.rs` `cta_button` renders as a disabled empty button — the dead end. Tally on
  HEAD: `○ Preview only` / `● Virtual camera on` (no `<sink>` name) / `⛔ Permission Denied
  (policy)`. Real-sink record: the ignored `vcam_attach_after_ready` test passes on this machine
  (`v4l2loopback` loaded, `/dev/video10` present); the real binary launches clean. Unrun gaps:
  `sudo modprobe` (sudo needs a password — module already loaded, sink present) and GUI
  click-through (no click automation on this host, so state transitions are recorded headlessly).
* **UX-02 did not reproduce as a defect on HEAD** — a custom-file 32×32 RGBA PNG (alpha-0 /
  alpha-128 / alpha-255 regions) through the exact `AssetSource::PngFile` decode + overlay-composite
  path the Image Sticker `Choose File…` route uses composites correctly: alpha-0 passes the camera
  through exactly, alpha-128 blends with no dark fringe (computed linear OVER match), alpha-255 stays
  opaque. Per item 3, UX-02 narrows to the residual custom-file regression coverage the built-in
  fixture test misses (it covers an alpha-0 border and an opaque block, but no alpha-128 region and
  no custom-file path).
* **Frozen copy surface:** 15 new `StrKey` variants — `CtaStarting`, `SelectCamera`,
  `SelectOutput`, `StudioPanels`, `DefaultReadOnlySaveCopy`, `AiMattingM6Notice`, `OutputFitLabel`,
  `OutputFitContain`, `OutputFitCover`, `FitWindowToPreview`, `A11yDrag`, `A11yLayerMenu`,
  `A11yExpand`, `A11yCollapse`, `A11yClose` — plus 2 formatter methods. The two masked strings are
  formatters, not keys: `StringTable::get()` is total over `&'static str`, so no key may carry a
  runtime mask. `tally_virtual_camera_on_sink` renders "Virtual camera on — \<sink\>" reusing
  `TallyVirtualCameraOn`, and `unsaved_changes_to` renders "Unsaved changes to '\<Look\>'" (replaces
  the undo-depth prompt). `string_table_lint` needed no update — it scans `panels/*.rs` literals only
  (`tests/host_state_and_boundary_gates.rs:1102`) and Task 1 touches no panel file; verified green.
  The i18n unit tests are updated: a frozen-copy verbatim test plus the `all_keys()` non-empty sweep.

### Phase 1: P0 Correctness (Wave A)

#### Task 2: Virtual-camera liveness CTA, dead-end removal, CTA-matrix amendment (UX-01)

* **Finding:** UX-01 (P0, including carryovers S1/S2)
* **Commit prefix:** `fix(ui):`
* **Dependencies:** Task 1 *(parallel with Task 3; Task 4 follows it)*
* **Description:** Make the CTA reflect real liveness, never a preference plus `Ready`:
  1. `app/controller.rs` `cta()` (`:595-600`): remove the `Cta::None` dead end for
     `PermissionDenied`/`GpuDeviceLost` — either an enabled, labelled retry/remediation action or no
     CTA with the action moved to the remediation row (`panels/host_banner.rs`); the review allows
     either, the commit picks one and records why.
  2. Add a `Starting` presentation: CTA shows `Starting…` immediately after activation until the
     sink is confirmed live; `■ Stop` + `● Virtual camera on — <sink>` only while `active_sink()`
     (`app/pipeline.rs:836-845`) reports the sink live; Stop reverses both. Identity must survive a
     repaint with no new frame. Failure, permission, and retry states never keep the healthy green
     Start presentation.
  3. `panels/io_bar.rs` `cta_button` (`:331-344`): never render the blank disabled button; render the
     frozen `Starting…` label and the live tally.
  4. Amend `ui-ux.md:148-162` in the same commit so the matrix and the "always enabled — never a
     dead-end disabled button" rule (`ui-ux.md:149`) match the shipped behavior.
* **Acceptance criteria:**
  - [x] Headless controller tests: Preview → `Start`; activation → `Starting…`; sink live → `Stop` +
        live tally; Stop → `Start`/preview tally; identity survives repaint; every denied/install/
        retry state exposes a labelled next action and never the green Start.
  - [x] `#[ignore]` hardware test (setup command in comment) proves Start → Starting → Stop/live
        tally → Start/preview tally on a real `v4l2loopback` sink.
  - [x] `ui-ux.md` CTA matrix amended in the same commit; `check-docs.py` green.
* **Verification:** `cargo test -p greencam-ui --no-default-features` · `cargo test -p greencam-ui
  --all-features io_bar` · hardware test run on real sink or reported as an unrun gap (`AGENTS.md`)
* **Files touched:** `crates/greencam-ui/src/app/{controller.rs,pipeline.rs}`,
  `crates/greencam-ui/src/frontend/egui/panels/{io_bar.rs,host_banner.rs}`,
  `docs/modules/m5-desktop-ui/ui-ux.md`
* **Estimated scope:** M (5 files incl. doc amendment)

**Task 2 results (2026-12-20, merged `0283011`, worktree base `3835aeb`):**

* **Root cause (deeper than the Task 1 repro):** production boxes the pipeline as
  `PortHandle<PipelineSession>` (`surface/runtime.rs`), whose `PipelinePort` impl did not forward
  `active_sink()` / `negotiated_wire_format()` — both fell through to the trait defaults. The
  controller therefore could never see a live sink (or the negotiated codec): always green `Start` +
  `○ Preview only` while `Start` actually streamed. Fixed by pure forwarding in `PortHandle`; the RED
  test targets `PortHandle<PipelineSession>` specifically — the forwarding-mock probe is exactly the
  gap Task 1's repro missed. The forwarded `negotiated_wire_format()` also repairs finding 17's
  io-bar negotiated-codec row (same root cause; recorded in the commit message).
* **`Starting…` (Option A, lead-approved):** `Cta::Starting` renders the frozen `CtaStarting` key with
  a spinner glyph, `bg.surface` fill / `border.strong` stroke, non-interactive; wired by ONE line
  (`ctrl.note_activation_requested()`) in the `panels/mod.rs` CtaStart handler. Not an F32 violation:
  `panels/mod.rs` is egui shell intent dispatch, not the frozen `UiFrontend::run` seam. The flag
  clears on the next status poll when `active_sink()` reports live, the sink state degrades, or Stop
  is sent; the healthy green Start is never kept over a failed activation.
* **Dead end resolved as the review's second option:** `PermissionDenied`/`GpuDeviceLost` render **no
  CTA widget at all** (early return before any `ui.add`); the Remediation Sub-Row / GPU banner carries
  the labelled action. An enabled Start in `PermissionDenied` would push `OutputCmd::Start` that
  fails immediately — recreating the preference-plus-Ready lie. The blank disabled button is gone for
  good.
* **Live tally:** `tally_virtual_camera_on_sink(<sink>)` names the live sink via the frozen
  formatter; a plain-key fallback keeps the existing matrix test green.
* **Tests:** headless controller/PortHandle tests (state machine, forwarding, repaint identity,
  denied-state presentation) + `#[ignore]` `cta_full_cycle_on_real_v4l2_sink` — **ran on real
  `v4l2loopback` (`/dev/video10`) and passed**. `ui-ux.md` §4.1 amended in the same commit (7-state
  matrix + transient-activation rule); the amendment shifts anchors +1 from old line 149, so this
  plan's citations are re-anchored in the current docs commit. All gates green on the worktree.

#### Task 3: Transparent-PNG composite correctness (UX-02)

* **Finding:** UX-02 (P0)
* **Commit prefix:** `fix(gpu):` *(or `fix(ui):` if the defect lands in the UI asset path)*
* **Dependencies:** Task 1 *(parallel with Task 2; sequence after Task 2 if `app/pipeline.rs` is touched)*
* **Description:** Investigation-first (Task 1's reproduction decides the root cause; do not assume
  the built-in transparent-border test covers the custom-file path). Verify the chain end to end for
  a **custom-file** sticker: premultiplied-alpha decode (`greencam-gpu/src/texture.rs:124-145`) →
  asset generation/binding (`app/pipeline.rs` `(instance_id, PathBuf) → overlay_slot` cache +
  `TextureManager::request_asset(PngFile)`) → premultiplied `SrcOver` output
  (`overlay_batch.wgsl:82-89`) → hardware `OVER` blending (`compositor/mod.rs:1680-1697`) → preview
  presentation. Do not conflate with intentional output-side **Fit** black bars
  (`blit_aspect.wgsl:53-65`) — the defect is black *inside the sticker bounds*.
* **Acceptance criteria:**
  - [x] Regression test: alpha-0 pixels preserve the camera exactly, partial alpha blends without
        dark fringes, alpha 255 stays opaque — on a custom-file PNG *(pinned at composite-math level
        — premultiplied SrcOver over the real custom-file chain — not wgpu readback; see results)*.
  - [ ] Preview and virtual-camera output match for the same asset *(unrun gap — not cheaply
        headless-testable; the Task 15 runtime matrix covers it on real hardware)*.
  - [x] Missing/oversized custom file still falls back to bundled with the inline warning (Review
        Focus #5), never a black box *(both decode-failure gaps fixed; see results)*.
  - [x] If a checkerboard appears anywhere: only in asset thumbnails/pickers, never as a substitute
        for the live composite *(none added — the live composite was not touched)*.
* **Verification:** `cargo test -p greencam-gpu --test fixture_declarative_proof_plugins` ·
  `cargo test -p greencam-ui --all-features` · `#[ignore]` real-sink readback comparison if the
  output path was touched
* **Files touched:** `crates/greencam-gpu/src/texture.rs`, `crates/greencam-gpu/src/compositor/mod.rs`,
  `crates/greencam-plugin/` (if manifest/asset binding), `crates/greencam-ui/src/app/pipeline.rs`
  (if the cache is implicated) + new regression test
* **Estimated scope:** M–L (investigation-gated)

**Task 3 results (2026-12-20, merged `077a85b`, worktree base `3835aeb`):**

* **No UX-02 defect on the custom-file path** — consistent with Task 1. Coverage added:
  `c_custom_file_sticker_alpha_regions_render_correctly` pins the end-to-end custom-file chain
  (file param → `CustomFileParam` eval → `request_asset(PngFile)` → premultiplied SrcOver composite):
  alpha-0 exact passthrough (tol 4), alpha-128 lands linear OVER (93,192,141)±6 — an sRGB-space blend
  would give G≈172, the 20-unit gap is the discriminator — alpha-255 exact (tol 4). The PNG is
  generated in-test via the `image` 0.25 dev-dep (png-only; MIT OR Apache-2.0; already locked via
  `greencam-gpu`; zero new transitive crates — PR note carried in the commit message).
* **Two Review-Focus-#5 gaps found and fixed** in `app/pipeline.rs` `refresh_assets` (decode-failure
  branch, approved region :1251-1261): (a) an oversized custom file passed request-time validation
  and failed at async decode with **no inline warning** — every in-flight custom selection now gets
  the amber "file too large"/"file unreadable" notice, reusing the existing FilePicker detail format
  (no new StrKeys); (b) the pending wipe also dropped the bundled request, so the fallback was not
  renderable until the next re-publish — bundled pendings are now retained. Hermetic red→green test
  `custom_file_oversized_fallback.rs` (sparse 65 MiB file, ~0.1 s) pins both.
* **Honest gaps:** preview-vs-vcam output match is not cheaply headless-testable (Preview never
  attaches the readback ring; vcam attach needs real hardware) — left unchecked above. Out-of-scope
  pre-existing sub-gap recorded, not fixed: corrupt non-budget decode failures still return `Ok`
  without a warning.
* All gates green on the worktree (fmt, clippy `-D warnings`, workspace serial, check-docs, rayloc).

#### Task 4: Safe, understandable unsaved-Look quit dialog (UX-08)

* **Finding:** UX-08 (P1, consolidates D2)
* **Commit prefix:** `fix(ui):`
* **Dependencies:** Task 1, Task 2 *(controller.rs conflict — sequential)*
* **Description:** `panels/modals.rs` (`:34-39`, `:110-118`, `:130-146`, `:148-163`):
  1. Copy: **"Unsaved changes to '<Look>'."** — drop the undo-depth count (resolves D2); use the
     frozen key. Keep the read-only explanation **"Default is read-only. Enter a name to save a
     copy."** and suggest a valid name in the empty field.
  2. **Save & Quit disabled** until the trimmed name is nonempty; the name field takes initial focus
     when a name is required (read-only Look), otherwise Cancel; **Discard & Quit** is visually
     de-promoted (secondary style) and never focused by default.
  3. Enter saves only from a valid name field; Escape always cancels; Tab stays inside; focus
     returns to the trigger on close; backdrop separation strengthened.
  4. Preserve: failed save keeps the dialog open and never discards the draft.
  5. Amend `ui-ux.md:251` (quit-modal copy) in the same commit.
* **Acceptance criteria:**
  - [x] Headless `egui::Context::run` tests: empty/whitespace names cannot submit (Save disabled);
        failed save preserves draft + dialog; Tab/Escape stay inside; focus return on close; dialog
        usable at 200% scale (Review Focus #1 for this panel).
  - [x] `ui-ux.md` amended in the same commit; `check-docs.py` green.
* **Verification:** `cargo test -p greencam-ui --all-features modals`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/modals.rs`,
  `crates/greencam-ui/src/app/controller.rs` (save-validation hook),
  `docs/modules/m5-desktop-ui/ui-ux.md`
* **Estimated scope:** M (3 files incl. doc amendment)

**Task 4 results (2026-12-20, merged `1c7aaeb`, worktree base `82909ac`):**

* **Copy (D2 resolved):** the dialog uses the frozen `unsaved_changes_to(look)` formatter — the
  undo-depth count is dropped. Empty-field guidance shows the frozen `DefaultReadOnlySaveCopy` and
  disappears once a name is typed (lead-approved interpretation; no new StrKeys).
* **Behavior:** Save & Quit gated by the new controller hook `quit_save_enabled(&str)` (trimmed
  nonempty; read-only Default Look only); Enter submits via the same predicate; initial focus is the
  name field when a name is required, else Cancel; Discard & Quit de-promoted to secondary and never
  focused; backdrop scrim strengthened (alpha 168, local const in `modals.rs` — `theme.rs` untouched);
  Tab trap egui-native; Escape always cancels (finding-48 path preserved); focus returns to the
  trigger on close.
* **Failed save (Review Focus #3 / finding 5):** deterministic failure — the presets path made into a
  regular file so `create_dir_all` fails (no sudo) — keeps the dialog open with the draft intact;
  tested.
* **Tests:** 5 new modals tests (empty/whitespace cannot submit, incl. 200% scale + initial focus;
  Enter from a valid name; failed save preserves; Tab stays inside; focus return) + 1 controller
  test; all 11 module tests green; full workspace serial green (220 `greencam-ui` lib tests).
* **Recorded flags:** (1) egui 0.35 artifact — focus is restored at the close frame, but the stale
  top-modal layer surrenders background focus for exactly one frame after the dialog stops rendering;
  persistent restoration needs a shell-side re-request in `panels/mod.rs` (out of Task 4's scope;
  documented in the test's doc comment). (2) `unsaved_changes_prompt` stays in the frozen surface,
  now unused per the freeze. `ui-ux.md:251` amended in the same commit (one line; the plan's
  citation stays valid).

### Phase 2: Responsive Blockers (Wave B — chain, one agent or sequential worktrees)

#### Task 5: Glyph inventory, painted icons, ≥28×28 targets (UX-03, consolidates A2)

* **Finding:** UX-03 (P1)
* **Commit prefix:** `fix(ui):`
* **Dependencies:** Task 1, Task 2 *(io_bar.rs settled)*
* **Description:**
  1. Inventory every user-facing glyph in `panels/*.rs` (known: `⠿`, `⋯`, `▲`, `▼`, `▾` at
     `panels/layer_stack.rs:105-112`; `●`/`▾`/`▴` at `panels/diagnostics.rs:96-101`; plus io_bar
     `⚙`/`▾`, start-screen and Look-action controls). Record the inventory in the commit message.
  2. Replace hollow-square glyphs with egui-painted vector icons or plain text; the start play
     triangle, preview circle, and gear already render, so this is per-glyph coverage — do not ship
     fallback boxes. If a font is bundled instead, verify coverage and record its license in the PR.
  3. Every icon-only control gets a visible tooltip and an AccessKit name (frozen keys from Task 1);
     enlarge the **interactive rectangle** — not necessarily the visible glyph — to the design's
     `28×28` minimum (`ui-ux.md:74`). Include layer drag handles and gizmo corner handles
     (`panels/viewport.rs`) in the hit-target audit.
  4. Text anchors stay understandable if an icon fails (keep `▲ Foreground` / `▼ Background`
     labels readable as text).
* **Acceptance criteria:**
  - [x] Headless render tests: no glyph-fallback boxes at UI scales `1.0/1.25/1.5/2.0`; every
        icon-only action has an accessible name, tooltip, and ≥28×28 response rect (assert the
        `egui::Response` rect, including drag/gizmo handles).
  - [x] `string_table_lint` green; no new inline literals.
* **Verification:** `cargo test -p greencam-ui --all-features panels`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/{layer_stack.rs,diagnostics.rs,
  io_bar.rs,viewport.rs}`, `crates/greencam-ui/src/frontend/egui/theme.rs` (icon painting helpers)
* **Estimated scope:** M (5 files)

**Task 5 results (2026-12-20, merged `166d786`, worktree base `82909ac`):**

* **Ground truth:** the runtime charmap (egui 0.35 `Fonts::has_glyph` over the proportional chain
  Ubuntu-Light → NotoEmoji → emoji-icon-font; Hack is Monospace-only and not in the chain) is the
  authority — the fontTools cmap probe disagreed on two codepoints (U+2714, U+2192); the runtime gate
  wins. Glyph inventory + per-glyph disposition + charmap evidence are recorded in the commit message.
* **Painted icons:** 14 `Icon` variants in `theme.rs` (`MIN_HIT_TARGET = 28.0`);
  `icon_button`/`icon_menu_button`/`icon_text_button` centralize tooltip + AccessKit name + ≥28×28 so
  panels cannot forget it. io_bar CTA ▶ ■ ✕ ↻ and the tally all painted (matrix semantics preserved;
  the `tally_for()` decision matrix unchanged, its tests still pin the StrKey outcomes); layer_stack
  drag handles / row + Look menus / anchors (▲/▼ painted beside readable plain text); diagnostics gate
  pill + drawer chevron; viewport gizmo corner handles — `normalized_handle_radius` derived from the
  well's short edge, ≥28×28 on both axes across all four well geometries, visible 8×8 unchanged,
  `Sense::hover` never steals the well's click/drag (`viewport_math.rs` gains `Hash` for the per-handle
  `egui::Id`). `host_banner.rs` (lead-approved extension beyond the plan's file list): Copy feedback
  painted Check (text label kept as its AccessKit name), advisory dismiss painted Cross, GPU-Recovered
  painted TriangleUp.
* **Value swaps (lead decision-2):** GlyphCross `"✕"`→`"×"` (U+00D7, runtime-covered), GlyphCheck
  `"✓"`→`"√"` (U+221A; ✔ U+2714 BANNED — fails the runtime gate; ✖ U+2716 BANNED — nondeterministic
  across runs). CommandFailedTroubleshooting both `"→"`→`"->"` (U+2192 does not render in epaint's
  runtime charmap; **spec §6.4 verbatim-copy deviation** — the ASCII swap preserves meaning, spec.md is
  NOT amended, a one-line revert is available, flagged for sign-off visibility and carried to the PR
  #33 body at Task 15). `panels/mod.rs` untouched: the GlyphCross swap clears the narrow-toggle
  fallback box at the frozen-table source, superseding the Task 6 painting extension.
* **ui-ux.md amended in the same commit (net-zero in-place rewrites):** the 4 CTA-matrix rows
  `✕ Stop retrying`→`× Stop retrying`; the §4.2 disclosure line pinning the two troubleshooting
  strings → `->`. Prose flow-arrows and the §4.6 `✕ Over budget` gate-pill illustration untouched
  (not rendered UI / not pinned copy). No citation re-anchor triggered (82909ac precedent not needed).
* **Frozen surface:** +`A11yLookMenu` "Look menu", +`A11yResize` "Resize" (lead-approved additive) —
  in the `get()` arms, the verbatim test, AND the `all_keys()` vec! (the QA must-fix caught their
  initial omission from `all_keys()`; both sweep consumers now cover them).
* **Permanent regression gate:** `ux03_frozen_copy_has_no_fallback_glyphs` asserts ZERO uncovered
  glyphs at all four acceptance scales; the former `UX03_KNOWN_RESIDUALS` carve-outs are removed
  (0 occurrences). Scope interpretation (lead-approved): every non-glyph frozen string is enforced
  whether rendered or not, and every glyph value is enforced the moment a panel renders it via
  `strings.get` — painted-only glyph values (▶ ● ▲ ⊘ ⚠) reach no pixels, and the source scan
  re-enforces any of them the moment it starts rendering. A literal scan of every value was rejected:
  it would force swapping five painted glyph values with zero runtime benefit.
* **Tests:** new headless — the zero-fallback gate; layer-rail icon controls (Drag / Layer menu /
  Look menu ≥28×28 + AccessKit nodes); diagnostics chevron; gizmo handles (radius math across the four
  well geometries + four named Resize nodes in the rendered tree);
  `theme::tests::icon_button_meets_hit_target_name_and_tooltip_at_every_scale`;
  `theme::tests::every_icon_paints_geometry`. 55 panels tests green; TDD red→green (RED failed with
  exactly the two residuals, GREEN after the swaps).
* **QA review (reviewer-ux-wa, read-only):** scopes 1-7 pass — zero frozen-value drift (exactly the
  two additions across 186 keys), residual methodology rigorous (source-scraped `get()` sites, exact
  both-directions assertion), painted icons allocation-honest, host_banner Task-11-compatible, both
  plan checkboxes satisfied, merge with T4/T6 clean (zero file overlap). One must-fix (all_keys
  completeness) folded into the commit.
* **Recorded flags:** (1) `paint_icon` 3× `vec![3×pos2]` (24 B) + widget-info/text `to_owned` per
  frame — bounded, same class as the pre-existing `format!` allocations, deferrable polish. (2) The
  `host_banner.rs` extension was lead-approved, not directed in the original dispatch (the commit
  message attribution was corrected). (3) A stray shell artifact (`=148===`) briefly entered an
  intermediate amend via `git add -A` and was removed before the final state — the commit contains
  exactly the 11 intended files. (4) Provenance rule enforced: the implementer cited three
  instructions never sent; going forward they cite message ids and ask before acting on anything not
  in the lead's message history. (5) The narrow-toggle renders `×` as text while other marks are
  painted vectors — no box, but a visual-consistency note deferred to polish.
* **Files-touched deviation:** the plan listed 5 files; the commit is 10 code files + `ui-ux.md` —
  extras: `host_banner.rs` (lead-approved), `keys.rs`/`i18n.rs` (approved additive + swaps),
  `viewport_math.rs` (`Hash`), `panels/tests.rs` (tests). `panels/mod.rs`, `panels/modals.rs`,
  `app/controller.rs`: untouched.
* **Gates (merged tree `166d786`, all serial):** `cargo fmt --all -- --check` 0; `cargo clippy
  --locked --all-targets --all-features -- -D warnings` 0; `cargo test --workspace
  -- --test-threads=1` 0 failures (hardware tests `#[ignore]` as designed); `python3
  scripts/check-docs.py` 34 docs, 0 fail, 0 warn; `rayloc scan --staged` clean (pre-commit hook).

#### Task 6: Narrow-mode drawer toggle no longer covers toolbar content (UX-06, replaces R1)

* **Finding:** UX-06 (P1, observed at 932×618)
* **Commit prefix:** `fix(ui):`
* **Dependencies:** Task 5 *(viewport.rs settled)*
* **Description:** Narrow tier (`panels/mod.rs:923-950`) renders the viewport into all of `mid` and
  paints the 28 px toggle at `mid.min`, covering the cadence readout laid out at the leading edge of
  the viewport toolbar (`panels/viewport.rs:162-181`). Reserve a real leading gutter for the toggle
  (or move it into a dedicated chrome row) — never paint it over toolbar content. Give the toggle the
  label **Studio panels** (frozen key). Reflow/hide secondary badges by priority, but never clip the
  primary Start/Stop action, output state, or all access to Layers/Inspector.
* **Acceptance criteria:**
  - [x] Headless render tests at 932 px and around the 1024 px breakpoint, at every UI scale: no
        control or readout is obscured (assert toggle rect does not intersect toolbar content rects);
        every panel remains reachable.
* **Verification:** `cargo test -p greencam-ui --all-features panels`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/{mod.rs,viewport.rs}`
* **Estimated scope:** S–M (2 files)

**Task 6 results (2026-12-20, merged `e1bbd4d`, worktree base `4b15f06`):**

* **Fix (`panels/mod.rs` only):** `NARROW_GUTTER_WIDTH = 28.0` + `StudioShell::narrow_rects(mid)` —
  the narrow tier renders the viewport into `mid` minus the gutter (`.max(0.0)` guarded), the toggle
  button into the gutter (child UI with `max_rect(gutter)`, min 28×28), and the drawer overlay starts
  at the viewport's leading edge. `viewport.rs` needed zero source edits (the plan's file list was a
  superset; deviation recorded).
* **Label:** the frozen `StrKey::StudioPanels` ("Studio panels") is delivered as hover tooltip +
  AccessKit name (`WidgetInfo::labeled`) — the 28 px vertical toggle is icon-only by design (ui-ux
  §2), so visible text is impossible without a design change; lead-approved interpretation, recorded
  in the commit message. No `ui-ux.md` amendment needed for this task.
* **Tests (TDD, red first):** RED reproduced the exact bug — the toggle response rect
  `[[0,48]-[28,76]]` overlapping the viewport `[[0,48]-[932,590]]` at 932×618 @1.0. GREEN:
  `narrow_drawer_toggle_never_covers_toolbar_content` (932×618 + 1023/1024/1025 × scales
  1.0/1.25/1.5/2.0; point space = physical/scale per production zoom semantics; asserts the toggle
  rect intersects neither the viewport rect nor the toolbar cadence band, viewport width > 0, toggle
  on screen, no toggle above the narrow tier) + `narrow_drawer_toggle_opens_and_closes_reachable_panels`
  (headless `pointer_click` cycle; the drawer has real interior area and never covers the toggle).
  `ShellPass` exposes `narrow_toggle_rect`/`narrow_viewport_rect`/`narrow_drawer_rect` as the test
  seam. Panels suite 62/0.
* **Badge-priority reflow: adjudicated OUT of scope.** The acceptance criteria are exactly the two
  geometry/reachability checkboxes (satisfied); review `ui-ux-review.md` explicitly replaces the
  abstract R1 badge-hiding finding with the observed blocker; the gutter fix removes the overlap
  outright. Reflow is reserved as a fallback if the Task 15 runtime matrix shows toolbar overflow at
  932 px.
* **T5 carry-over verified by the implementer:** `GlyphCross` is now `"×"` (runtime-covered) — the
  toggle renders covered `×`/`⚙` text with no fallback box; the earlier ✕-painting extension is
  formally withdrawn (T6 stayed UX-06-only).
* **Recorded flags / honest gaps:** (1) verification is headless geometry + click-driven reachability
  — no on-screen pixel check (headless env); final painted output unverified visually. (2) The drawer
  still overlays the viewport leading edge when OPEN — pre-existing, user-initiated, deliberately kept
  (the finding was about the always-on closed-state toggle). (3) `rail_rect(Narrow)` still returns
  `Some(mid)`, so the F6 focus ring includes the gutter — left as-is since Task 7 reworks focus
  geometry. (4) Layout-only change: no hot-path/frame-time impact, no bench numbers applicable.
* **Gates (merged tree `e1bbd4d`):** `cargo fmt --all -- --check` 0; `cargo clippy --locked
  --all-targets --all-features -- -D warnings` 0; `cargo test --workspace -- --test-threads=1` 0
  failures (greencam-ui lib 228 passed incl. both new tests — run serial on the byte-identical
  rebased tree); `python3 scripts/check-docs.py` 34 docs, 0 fail, 0 warn; `rayloc scan --staged`
  clean (pre-commit hook).

#### Task 7: Compact-rail allocation, scrolling, and focus geometry (UX-07, consolidates L1/L2/L3)

* **Finding:** UX-07 (P1, observed at 1230×618 and tall captures)
* **Commit prefix:** `fix(ui):`
* **Dependencies:** Task 6 *(mod.rs settled)*
* **Description:** `panels/mod.rs` compact tier (`:876-921`) hardcodes a 50/50 split and leaves one
  layer a large blank area; wide/compact rails never scroll (`:923-1042`); focus rectangles hardcode
  280/300 widths and the same split (`:1137-1178`).
  1. Make the compact splitter **resizable and persist its ratio** (add to `DeviceViewPrefs` in
     `app/persistence.rs` — a preference, never dirty); choose a content-aware default instead of
     50/50.
  2. Give Layers and Inspector **independent vertical scrolling in every tier** so 1 layer and 32
     layers are both usable.
  3. Derive layout and focus rectangles from the same persisted rail widths and split ratio
     (`:846-848` widths, `:1137-1178` focus); the F6 ring must land where the panel actually is.
  4. Collapsible rails return space to the preview without making panels unreachable.
* **Acceptance criteria:**
  - [x] Tests at 1 and 32 layers, a long Inspector, custom rail widths, and the captured wide/
        compact/narrow sizes: no unreachable rows, no clipped controls, F6 focus rect matches the
        rendered panel rect at every tier and scale (incl. 2.0 — Review Focus #1).
  - [x] Split ratio round-trips through `settings.toml` and never marks the Look dirty.
* **Verification:** `cargo test -p greencam-ui --no-default-features` (persistence) ·
  `cargo test -p greencam-ui --all-features panels` (layout/focus)
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/mod.rs`,
  `crates/greencam-ui/src/app/{persistence.rs,controller.rs}` (split-ratio preference)
* **Estimated scope:** M (3 files)

**Task 7 results (2026-12-20, merged `b73967b`, worktree base `e662e4b`):**

* **Files-touched deviation:** `persistence.rs` (+30) + `panels/mod.rs` (+964/−85) — 2 files, not the
  plan's 3: `controller.rs` needed no change (dispatch reuses the existing `apply_device_prefs`,
  off-cadence, never dirty). No viewport/layer_stack/diagnostics/io_bar/theme/keys edits; no new
  StrKeys; `ui-ux.md` untouched — `:114` already documents the resizable compact splitter, no drift
  found (implementer verified).
* **Persistence:** `DeviceViewPrefs.compact_split_ratio: Option<f32>` — manual Wire field with
  `#[serde(default)]`; pre-Task-7 settings files load as `None` → content-aware default.
* **Compact split:** a 28 px band **tiles** the column (Layers | band | Inspector — exact tiling, no
  overlay). Ratio = live drag → persisted → content-aware default
  `layers_content_estimate(n) = 104 + 53·n` px (0 → 148), clamped `[0.2, 0.8]`; constants calibrated
  headless and pinned by a test (±4 px).
* **Splitter band:** hairline + grip; the frozen `A11yResize` tooltip + AccessKit name (viewport.rs
  gizmo pattern — zero new keys); `Sense::drag` with `drag_delta` accumulation; drag-stopped →
  `pass.compact_split_persist` → dispatch `apply_device_prefs` (never dirty), clears the live
  override.
* **Scrolling:** every tier wraps Layers/Inspector in `ScrollArea::vertical()` with stable
  `id_salts` and `auto_shrink([false, false])`; the narrow drawer is two independent stacked panes
  ≥120 px (same salts). 1 layer and 32 layers both usable; long Inspector reachable.
* **Focus geometry:** `rail_rect` DELETED (hardcoded 280/300; narrow=`mid`); `paint_region_focus`
  paints the rects `render_middle` recorded this pass (new ShellPass seams:
  `layer/inspector/viewport_pane_rect`, `compact_split_band_rect`, `focus_ring_rect`,
  `layers/inspector_scroll_offset`, `compact_split_persist`). Narrow-collapsed ring = viewport rect
  EXCLUDING the 28 px gutter (Task 6 carryover fixed); narrow-open ring = drawer Layers pane.
  `rail_widths(prefs)` is the one width source (clamp 240-360 / 260-400).
* **Tests (TDD; red recorded — new seams compile-failed first, then 6 behavioral failures):**
  probe debugging caught a real geometry bug — `compact_split` placed the Inspector at `band.max`
  (x origin = column right edge → off-screen at 1024 wide); fixed to `pos2(col.min.x, band.max.y)`.
  persistence: `settings_round_trip_and_defaults` extended (`Some(0.62)`) +
  `legacy_prefs_without_split_ratio_load_as_none`. shell (10):
  `ux07_layers_content_estimate_matches_rendered_height`,
  `ux07_compact_layers_pane_scrolls_with_32_layers`,
  `ux07_compact_inspector_pane_scrolls_independently`,
  `ux07_compact_default_split_is_content_aware`,
  `ux07_persisted_split_ratio_tiles_and_rings`,
  `ux07_focus_ring_tracks_persisted_rail_widths`,
  `ux07_focus_ring_matches_pane_at_every_tier_and_scale` (6 sizes × scales `[1.0, 1.5, 2.0]`, drawer
  open + closed — the acceptance-required 2.0 included; 1.25 not in the ring matrix),
  `ux07_wide_layers_pane_scrolls`, `ux07_narrow_drawer_panes_scroll_independently`,
  `ux07_splitter_drag_persists_ratio` (drag → dispatch → `settings.toml` on disk, not dirty).
* **Test infrastructure:** `testutil::headless_root` added (Task 6 root-ui pattern) — `headless_in`'s
  CentralPanel carries an 8 px margin that shifts 1024 → 1008 (Narrow), breaking exact tier
  assertions.
* **Recorded flags / honest gaps:** (1) no frame-time numbers — UI layout only, no hot-path
  (capture/inference/composite) change, benches not applicable; (2) a temporary calibration probe was
  added then removed — the constants are pinned by the estimate test; (3) the ring-matrix scale trio
  excludes 1.25 (acceptance's explicit 2.0 is covered).
* **Gates:** implementer ran the full serial suite on their tree (672 passed / 0 failed). Lead
  re-verified the MERGED tree `b73967b` (which also carries Task 8's io_bar changes — t7's shell
  tests render it): `cargo fmt --all -- --check` 0; `cargo clippy --locked --all-targets
  --all-features -- -D warnings` 0; `cargo test --workspace -- --test-threads=1` 0 failures
  (greencam-ui lib 242 passed, hardware suites `#[ignore]` as designed); `python3
  scripts/check-docs.py` 34 docs, 0 fail, 0 warn; `rayloc scan --staged` clean (pre-commit hook).

### Phase 3: Visual System (Wave C)

#### Task 8: Reserved logo slot and explicit blank selectors (UX-04)

* **Finding:** UX-04 (P1)
* **Commit prefix:** `fix(ui):`
* **Dependencies:** Task 2, Task 5 *(io_bar.rs settled)* — run before Task 10's popover relabel
* **Description:** `panels/io_bar.rs`:
  1. Reserve a square **32×32 logo slot at the far left** of the 48 px I/O bar, vertically aligned
     with the bar; neutral placeholder until the real asset lands; not a button unless it has a real
     action. It must not be filled by the camera selector.
  2. Render explicit **Select camera** / **Select output** placeholders (frozen keys) when no
     selection matches — the combos currently convert a missing match to `String::new()`
     (`:140-149`, `:307-316`).
  3. Keep the selected name visible with truncation + full tooltip. Stable-ID suffixes for name
     collisions (previous C3) stay **deferred**.
  4. Amend `ui-ux.md` §4.1 (`:140`) in the same commit (logo slot + placeholder behavior).
* **Acceptance criteria:**
  - [x] Tests: blank-selection renders the placeholder, selected name truncates with full tooltip;
        logo slot occupies a fixed 32×32 rect at the bar's leading edge at every tier/scale.
* **Verification:** `cargo test -p greencam-ui --all-features io_bar`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/io_bar.rs`,
  `docs/modules/m5-desktop-ui/ui-ux.md`
* **Estimated scope:** S–M (2 files incl. doc amendment)

**Task 8 results (2026-12-20, merged `af36f25`, worktree base `e662e4b`):**

* **Logo slot:** `logo_slot()` renders a 32×32 neutral placeholder (BG_SURFACE fill + BORDER_SUBTLE
  hairline, `Sense::hover` — not a button, no action to bind) at the I/O bar's leading edge;
  `io_bar()` returns the slot rect so tests can assert it; the camera selector never fills it; the
  right block (right-to-left ordering, tally pill, CTA) untouched. No StrKey (neutral placeholder; a
  future AccessKit name with the real asset is out of scope).
* **Placeholders:** the missing-match blanks (`map_or_else(String::new, …)` / `s.name.clone()`) in both
  selectors render the frozen `StrKey::SelectCamera` / `StrKey::SelectOutput` via a zero-alloc
  `selector_label<'a>` helper; `.on_hover_text(full selected name)` when non-empty (truncation already
  existed: `Truncate` + width 150). The old code's per-frame String clone is removed — net allocation
  reduction. Both selectors gained a local `&StringTable` parameter (the dispatch gotcha: they lacked
  it) resolved io_bar-internal. No new StrKeys (frozen at keys.rs `:472`/`:475`), no inline literals;
  `camera_output_popover` (Task 10 relabels it) and everything in T5's painted region untouched.
* **ui-ux.md §4.1 amended same-commit, NET-ZERO:** in-place rewrites at `:138`/`:140`/`:147` — file
  still 252 lines, CTA matrix `:148-162` untouched, metadata date untouched; all 17 downstream
  `ui-ux.md:<line>` citations (≥ `:148`) stay valid (no re-anchor; 82909ac precedent not needed).
  Lead verified pre-merge: 252 = 252, single hunk at `:135-150` (list items, not table rows).
* **Tests (TDD red→green; RED = 5 compile errors on the new API):**
  `ux04_logo_slot_is_32px_non_button_at_leading_edge` (3 sizes × scales, AccessKit-bounds geometry —
  at 932×618 narrow tier, proving no geometry shift under Task 6's gutter),
  `ux04_blank_selection_renders_frozen_placeholders`,
  `ux04_selected_name_truncates_with_full_tooltip`. io_bar suite 9/9.
* **Rebase note:** the implementer rebased onto the actual origin tip `e662e4b` before the final gate,
  catching the lead's stale sync note (dispatch said base `166d786`) — the correct call, since the
  932×618 tests render the tier Task 6 changed.
* **Recorded flags / honest gaps:** (1) the logo slot is a NEUTRAL placeholder — the real brand asset
  is future work; (2) C3 stable-ID collision suffixes stay DEFERRED (review `:124-125`, `:324`);
  (3) `staging_ring` transient not chased (pre-existing parallel flake; serial is the gate, per the
  Task 5 record); (4) headless geometry assertions only — no on-screen pixel check (headless env).
* **Lead diff review (merged tree):** exactly 2 files; the `@@ -327,6` hunk straddles T5's painted-region
  boundary — inspected and clean (appends tooltip handling at `sink_selector`'s tail; the CTA doc
  comment below is untouched context); painted symbols (`cta_button`/`tally_pill`/`tally_icon`/
  `tally_for`) appear only as call-site re-indentation; all `to_owned()` hits are test setup.
* **Gates:** implementer ran the FULL serial suite on the byte-identical rebased tree (fmt, clippy
  `-D warnings`, workspace serial exit 0, check-docs 34/0/0, rayloc clean). Lead re-verified the merged
  tree `af36f25`: fmt 0, io_bar suite 9/0 incl. the three ux04 tests, check-docs 34/0/0, rayloc clean
  (pre-commit hook).

#### Task 9: Apply the spacing and alignment system to the rails (UX-05)

* **Finding:** UX-05 (P1)
* **Commit prefix:** `fix(ui):`
* **Dependencies:** Tasks 5, 6, 7 *(panels + shell settled)*
* **Description:** The 4 px scale exists (`theme.rs:184-198`) but rails are bare child UIs
  (`panels/mod.rs:973-1042`) and the layer panel starts directly with content
  (`panels/layer_stack.rs:146-159`). Apply **8 px outer rail padding, 8 px section gaps, 4 px
  row/control gaps** on the existing base; align section titles, field labels, values, and action
  buttons to consistent left/right edges; use `border.subtle` hairlines to separate header, stack,
  and inspector sections. Do not wrap controls in cards or add uniform large padding that starves
  the preview at 1024×768 (`ui-ux.md:32` rejected pattern).
* **Acceptance criteria:**
  - [x] Tests: no clipped headings at minimum rail widths 240/260 px or 200% scale (Review Focus
        #1); related labels/fields share edges (assert aligned rect edges in headless layout);
        viewport remains dominant at 1024×768.
* **Verification:** `cargo test -p greencam-ui --all-features panels`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/{mod.rs,layer_stack.rs,inspector.rs}`
* **Estimated scope:** M (3 files)

**Task 9 results (2026-12-20, merged `ce6f8ca`, worktree base `2f6ebad`):**

* **Files:** `panels/{mod.rs,layer_stack.rs,inspector.rs}` — exactly the plan's list (+282/−36). No
  theme.rs/keys.rs/i18n.rs edits needed; no new StrKeys; no copy changes; the empty-state card is
  kept (design-mandated). No docs amended (per plan); no design-doc drift found beyond stale anchors.
* **Spacing system:** `RAIL_PADDING` (8 px = `theme::spacing::SM`) applied via an invisible
  `Frame::new().inner_margin` INSIDE the shared `layers_content`/`inspector_content` closures —
  covers wide/compact/narrow-drawer tiers; **pane rects untouched, so all 10 ux07 ring/scroll tests
  stayed green unmodified**. 8 px section gaps (layer_stack outer `item_spacing.y=SM`, nested stack
  block XS, inspector XS); the old 4 px `add_space` hack removed. Hairlines: theme's noninteractive
  stroke IS `BORDER_SUBTLE`, so existing `ui.separator()` calls qualify; one hairline added between
  inspector common-controls and manifest-params (guarded `!vm.inspector.is_empty()`); header|stack
  hairline kept. No cards; no preview-starving padding.
* **Geometry changed → tests updated (reasons in the commit message):** `LAYERS_CHROME_H` 104→132,
  `LAYER_ROW_H` 53→55, `LAYERS_EMPTY_H` 148→180 — re-measured headless (300 px rail @1.0;
  n=0/1/8/32 render 180/187/572/1892 px). `layers_content_estimate` uses the constants SYMBOLICALLY
  (`LAYERS_CHROME_H + LAYER_ROW_H·n`, `LAYERS_EMPTY_H` at n=0) — verified at merge — so the
  content-aware default split re-calibrates automatically; the ux07 calibration guard verifies the
  new model. `ux07_compact_default_split_is_content_aware`: band-height `assert_eq` → epsilon (the
  band's derived height carries f32 rounding, 28.000015 vs 28.0, at the recalibrated split); the
  exact tiling coordinates remain exact asserts.
* **New tests (both TDD red-first; red confirmed for the right reason — "Look" left edge 0.0 vs
  padded 8.0):** `ux09_rails_pad_content_and_share_edges` (rails 240/260 px × scales 1.0/2.0, wide
  tier: every AccessKit node inside the 8 px padded rect — no clipped/touching headings; "Look" +
  layer-count titles on the padded left edge; "Look menu" + "+ Add Layer" on the padded right edge;
  inspector "Layer"/"Mask scope" on the padded left edge; headless via AccessKit bounds — labels in
  `value()`, controls in `label()`) + `ux09_viewport_stays_dominant_at_1024x768` (compact tier:
  viewport width = 1024 − rail width, wider than the rail column, ≥ stacked pane height —
  regression guard).
* **Re-derived anchors (plan citations stale, cite by symbol):** theme.rs 4 px scale =
  `pub mod spacing` :185-198 (XS :187, SM :189 — plan said :184-198); mod.rs `render_middle`
  :966-1182, `render_layers` :1185, `render_inspector` :1234 (pre-commit), `rail_widths` :1257
  (plan said :973-1042); layer_stack.rs `render` :132-158 (plan said :146-159).
* **Recorded flags / honest gaps:** (1) row-internal widgets sit +16 px from the rail edge (existing
  row Frame has 8 px inner margin) — the row FRAME edge aligns to the padded content edge; existing
  row anatomy, not changed. (2) Anchor rows (Foreground/Background): the painted triangle leads the
  label, so the label is indented (icon + 8 px); the group's left edge is on the padded edge — the
  label itself is not asserted there. (3) Inspector 8 px section gaps land at explicit section
  markers (hairlines + existing SM add_space); within-section controls are 4 px. (4) 200% scale runs
  layout in logical points (egui lays out in points; scale affects physical pixels only) — same
  pattern as the ux07 ring matrix.
* **Gates:** implementer ran the full serial suite on their tree (base `2f6ebad`): fmt, clippy
  `-D warnings`, workspace serial exit 0 (no staging_ring transient this run), check-docs 34/0/0,
  rayloc clean. Panels suite 77/0 (all 10 ux07 + ux03/ux04/ux09 + T5/T6/T8 suites). The merged tree
  `ce6f8ca` is byte-identical to that gate tree; lead re-verified fmt + panels 77/0 + check-docs +
  rayloc at commit.

#### Task 10: Center-fit the stage; expose output-side Fit/Fill (UX-09, P1 half)

* **Finding:** UX-09 item 1 (P1)
* **Commit prefix:** `fix(ui):`
* **Dependencies:** Tasks 5, 6 *(viewport settled)*; after Task 8 (io_bar popover relabel)
* **Description:** `panels/viewport.rs:313-335` allocates only the fitted rect and paints
  `BG_VIEWPORT` inside it only.
  1. Paint the **whole available stage** with the neutral viewport token; center the fitted output
     rect horizontally and vertically; keep a hairline around the actual output.
  2. Expose **Output fit: Fit (whole frame) / Fill (center-crop)** beside Guides/Compare in the
     viewport toolbar, with a labelled overflow menu in narrow tiers. The preference is output-side
     (`app/controller.rs:1336-1340`) — label it as such; never present it as preview-only zoom.
     Fill crops, never stretches (research: Android Media3 Fit-by-default ruling in the review).
  3. Relabel the Camera & Output popover's Aspect Fit control as output-side in `io_bar.rs:245-258`.
  4. Amend `ui-ux.md` §4.4 (`:201-205`) in the same commit.
  Rejected by the review, do not implement: stretch-to-fill, crop-by-default, blurred background
  artwork, letterbox decoration.
* **Acceptance criteria:**
  - [x] Tests: opposing UI letterbox areas balanced within 1 physical px; output-side Fit preserves
        the whole source and the stage shows the whole output; Fill is explicit center-crop; gizmo
        projection stays aligned after centering (hit-test coords updated).
* **Verification:** `cargo test -p greencam-ui --all-features viewport`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/{viewport.rs,io_bar.rs,mod.rs}`,
  `docs/modules/m5-desktop-ui/ui-ux.md`
* **Estimated scope:** M (4 files incl. doc amendment)

**Task 10 results (2026-12-20, merged `d50730f`, worktree base `4c3fbf5`):**

* **Files:** `viewport.rs` +513/−24 (incl. tests), `io_bar.rs` +151, `mod.rs` +72, `tests.rs` +2,
  `ui-ux.md` net-zero (+718/−24). **Deviation:** `panels/tests.rs` is not in the plan's file list —
  +2 lines, a mechanical compile fix (its ViewportCtx construction site gained the two planned
  fields `output_fit: false, narrow: false`); lead-approved extension, nothing else touched.
* **Stage centering:** the whole available area is painted with `bg.viewport`; the fitted output rect
  is centered on both axes with a hairline around the actual output. The interaction response stays
  on the CENTERED rect (stable `well_key` id) — the audit's critical advisory honored: letterbox
  clicks never map into [0,1] UVs, so T5's well-relative gizmos stay aligned.
* **Output fit exposure:** the toolbar shows output-side **Output fit: Fit (whole frame) / Fill
  (center-crop)** beside Guides/Compare, collapsing into a LABELLED overflow menu in narrow tiers;
  the io_bar popover's aspect control is relabelled output-side — with the FIRST-EVER popover
  interaction test (it had none before). No new intents, no new StrKeys: `SetAspectFill` + the
  frozen `OutputFitLabel`/`OutputFitContain`/`OutputFitCover` reused. `controller.rs`/`persistence.rs`
  untouched (the preference already exists — the task only labels it as output-side).
* **ui-ux.md §4.4 amended same-commit, NET-ZERO:** `:203-204` replaced in place; file still 252
  lines, single hunk at `:200-208` (lead-verified); `:230` untouched (Task 13's site); metadata date
  untouched; no citation re-anchor triggered.
* **Tests (5 new):** `ux10_well_is_centered_in_the_painted_stage` (viewport.rs:1155 — letterbox
  balance ≤1 physical px over stages 1280×720 + 700×900 × SCALES; well aspect == source; well ⊆
  stage); `ux10_gizmo_projection_stays_aligned_after_centering` (:1218 — a stage-center click hits
  the full-frame layer; a letterbox click emits NO selection); `ux10_toolbar_exposes_output_fit_controls`
  (:1331 — inline label+radios wide; Fill click → `SetAspectFill(true)`; narrow → labelled menu
  button, radios not inline, menu opens with both); `ux10_popover_aspect_fit_is_labelled_output_side`
  (io_bar.rs:1152 — `OutputFitLabel` section + frozen radio labels, bare "Fit"/"Fill" gone, Fill
  click → `SetAspectFill(true)`); `ux10_shell_centers_the_well_in_the_painted_stage` (mod.rs:2175 —
  real shell, SIZES×SCALES, via the `viewport_stage_rect` seam). ux10 filter: 8 passed (5 new +
  T11's 3 untouched and passing).
* **Re-derived anchors:** `ViewportCtx.output_fit` :96 / `.narrow` :99; `ViewportOutput{video_well,
  stage}` :125; `output_fit_controls` :348; `output_fit_menu` :362; `video_well` :406; `well_key`
  :546; io_bar popover relabel :309-329; `ShellPass.viewport_stage_rect` :515; `render_viewport`
  :1456 (seam set :1486); `SetAspectFill` doc :37-39; ui-ux.md §4.4 :199-212.
* **TDD note (honest):** centering was red-first (2 failing tests before implementation); the
  toolbar + popover acceptance tests were written after their implementation and pass against it.
* **Recorded flags:** (1) `cargo bench` NOT run — no hot-path crate touched (UI panel layout only).
  (2) Fill center-crop MATH is GPU-side (`compute_aspect_uv_scale_offset` targets.rs, already
  tested) — the UI emits the intent; nothing reimplemented. (3) **egui 0.35 headless quirk:** a
  single-frame pointer teleport (move+press+release) does NOT register clicks on radios inside
  popups; tests use a hover frame then a click frame — a faithful simulation of a real pointer
  (which hovers before clicking). Real-app pointer streams are unaffected; carry this into Task
  12/13 popover/menu tests. (4) The `panels/tests.rs` extension was lead-approved.
* **Non-regression:** T5 (gizmo alignment + all viewport tests), T8 (ux04), T9 (ux09), T11 (ux10
  toast/Escape/focus) all green in the full workspace run.
* **Gates:** implementer ran the full serial suite on the committed tree: fmt (after `cargo fmt
  --all`); clippy `-D warnings` 0; workspace serial exit 0 (greencam-ui lib 253 passed, no flakes);
  check-docs 34/0/0; rayloc clean (hook re-ran at commit). The merged tree `d50730f` is
  byte-identical to that gate tree; lead re-verified fmt + ux10 8/0 + viewport 22/0 + check-docs +
  rayloc at commit.

#### Task 11: Zero-height banner child; toast overlay; GPU banner auto-dismiss (UX-10, consolidates C1/I3/S3/E1/E2)

* **Finding:** UX-10 (P2)
* **Commit prefix:** `fix(ui):`
* **Dependencies:** Tasks 7, 9 *(mod.rs settled)*
* **Description:** The shell always creates and measures a remediation/banner child
  (`panels/mod.rs:687-764`); toasts render inside that flow (`panels/host_banner.rs:68-99`,
  `:295-350`).
  1. Return **exactly zero height** when there is no persistent remediation or GPU banner.
  2. Keep persistent remediation inline; move transient notices/advisories (undo toasts, browser
     advisory) to a **dismissible bottom-right overlay** that does not resize the viewport; support
     Escape and focus restoration.
  3. Add the missing **10-second auto-dismiss** for the recovered-GPU banner (previous S3;
     `ui-ux.md:177` already specifies it).
  4. Amend `ui-ux.md:176-177` (empty-state/toast behavior — one of the review's four mandatory
     amendment sites) in the same commit.
* **Acceptance criteria:**
  - [x] Tests: no empty band when no banner (banner child rect height == 0); toast appearance and
        dismissal leave the viewport rect unchanged (Review Focus #2); GPU banner auto-dismisses at
        10 s (timer test, no wall-clock sleep); Escape dismisses with focus restored.
* **Verification:** `cargo test -p greencam-ui --all-features host_banner`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/{mod.rs,host_banner.rs}`,
  `crates/greencam-ui/src/app/controller.rs` (dismiss timer),
  `docs/modules/m5-desktop-ui/ui-ux.md`
* **Estimated scope:** M (4 files incl. doc amendment)

**Task 11 results (2026-12-20, merged `7ed30ea`, worktree base `8ab02d0`):**

* **Files:** `controller.rs` +63, `host_banner.rs` +30, `panels/mod.rs` +390 region, `ui-ux.md`
  net-zero (+419/−68) — exactly the plan's 4 files; no lead-gated files touched; no new StrKey.
* **Toast overlay:** transient toasts (browser advisory, undo, one-shot notices incl. the settings
  notice) moved OUT of the banner child into a dismissible bottom-right overlay: `egui::Area`, Id
  `"greencam.toast_overlay"`, Anchor RIGHT_BOTTOM offset `(-(diag_height+16), -16)`,
  `Order::Foreground`, rendered last in `StudioShell::run`. The Area is out of flow, so appearance/
  dismissal cannot resize the viewport. `host_banner()` now renders only the inline part
  (remediation rows + GPU banner); new `host_banner::toast_overlay()` renders the toast stack.
* **GPU auto-dismiss:** the controller arms `gpu_recovered_deadline_ms = now_ms + 10_000` on the
  Recovering→Recovered transition (`poll_status`) and hides the phase on expiry; cleared on a new
  `GpuDeviceLost`. The deadline runs on the INJECTED monotonic `now_ms` — no wall-clock timer, no
  sleep; the test drives fake clock values (0/1_000/10_999/11_000).
* **Escape + focus:** Escape clears the advisory immediately and pushes the frozen
  `PanelIntent::DismissBrowserAdvisory` (persists `browser_advisory_seen` like the painted Cross
  button); undo/notice/settings deadlines lapse in `dismiss_popovers()`. Focus: the overlay captures
  `ctx.memory().focused()` on first appearance (shell field `toast_focus_capture`, Task 4 modals
  pattern) and `request_focus()` restores it on the same pass the overlay goes away.
* **ui-ux.md:176-177 amended in place, NET-ZERO:** file stays 252 lines, single hunk at `:173-180`
  (lead-verified), `:230` untouched (T13's site), metadata date stays 2026-12-20; no citation
  re-anchor triggered.
* **Honest finding — the "empty band" did NOT reproduce on HEAD:** egui 0.35 measures an empty
  banner child at 0 height, so `ux10_banner_child_is_zero_height_when_no_banner` passed pre-fix and
  is kept as a regression guard (Ready/nothing armed: `viewport_pane_rect.min.y == IO_BAR_HEIGHT`
  48; DeviceBusy still pushes the middle band inline). The REAL defect was toasts-in-flow resizing
  the viewport (`min.y` 48→94 on advisory) — fixed and regression-tested. No residual for the T15
  runtime matrix from item (1).
* **Tests (all new, TDD; RED confirmed before fixes):**
  `gpu_recovered_banner_auto_dismisses_at_ten_seconds` (fake `now_ms`; RED was left=Recovered at
  11_000); `ux10_banner_child_is_zero_height_when_no_banner`;
  `ux10_transient_toasts_never_resize_the_viewport` (Review Focus #2: advisory/undo/notice frames
  leave `pass.viewport_pane_rect == baseline`; advisory text present in the AccessKit tree; RED was
  `min.y` 94 vs 48); `ux10_escape_dismisses_toast_overlay_and_restores_focus` (Escape clears
  advisory, `focused() == trigger id` same frame, dispatch persists `browser_advisory_seen`).
  host_banner suite 3/3 (T5 icons + T9 geometry intact); panels suite 80/0 (ux07/ux09 green).
* **Recorded flags / honest gaps:** (1) toast deadlines are wall-clock `Instant` (existing pattern,
  4 s/8 s) — deterministic in tests (armed ahead, asserted in-pass; lead verified the two
  `Instant::now()` hits in the ux10 tests are test setup, not sleeps); the acceptance-critical GPU
  path is the injected fake clock. (2) The Area's first frame is egui's sizing pass — position
  stabilizes next frame (egui requests repaint); toast content renders on the appearance frame
  (AccessKit assertion passes there). (3) No bench numbers: UI layout/state, not the hot path — the
  overlay renders only when a toast is active.
* **Re-derived anchors (post-commit):** mod.rs `toast_focus_capture` :644; banner child + hoisted
  toast texts :825-924 (`banner_height` block :893-924); toast overlay block :974-999 (Area :986);
  Escape branch :1589-1601; `dismiss_popovers` :1672-1685; tests :3652/:3693/:3765, helpers
  :3821/:3826/:3832. host_banner.rs `host_banner()` :76 (inline only), `toast_overlay()` :105, test
  :473. controller.rs `GPU_RECOVERED_BANNER_MS` :67, `gpu_recovered_deadline_ms` :227-231, init
  :312, transitions :1479-1500 (arm :1490-1491), expiry :1505-1516, test :3257.
* **Gates:** implementer ran the full serial suite on their tree: fmt; clippy `-D warnings` (one
  needless_borrow in a test, fixed); workspace serial exit 0, 44 suites (staging_ring transient did
  not recur); check-docs 34/0/0; rayloc clean (hook re-ran at commit). The merged tree `7ed30ea` is
  byte-identical to that gate tree; lead re-verified fmt + panels 80/0 + host_banner 3/3 +
  check-docs + rayloc at commit.

### Phase 4: P2 Simplification & Accessibility (Wave D)

#### Task 12: "Fit window to preview" auto-fit action (UX-09, P2 half)

* **Finding:** UX-09 items 2–3 (P2 convenience)
* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 7, 10 *(persisted rail widths + center-fit fallback)* — parallel with Task 13
* **Description:**
  1. Add **Fit window to preview** to the viewport toolbar/overflow menu (frozen key). On click,
     compute the nearest target inner size to the current window from: actual output aspect ratio,
     current visible rail widths (`panels/mod.rs:846-848`), OS/UI scale, and stable chrome heights
     (I/O bar, viewport toolbar, diagnostics, persistent banners). Wide/standard layouts include
     left rail → viewport → right rail; compact/narrow use their currently visible rails and never
     switch tiers unexpectedly. Clamp to the current monitor's usable work area.
  2. Never change camera/output resolution, aspect mode, layers, or Look dirty state.
  3. Window-manager fallback: request once via `window.rs` (winit); apply the **actual resulting
     size**, never retry in a loop; show a non-blocking explanation if exact fit is impossible.
     Center-fit (Task 10) remains the fallback. Geometry computation lives in `app/controller.rs`
     (headless-testable), the request in `frontend/egui/window.rs`.
* **Acceptance criteria:**
  - [x] Unit tests: target-size math across UI scales, custom rail widths, and all layout tiers;
        work-area clamping; dirty state and output config untouched by the action.
  - [x] Single-shot request semantics: a clamped/denied result produces no retry loop and leaves a
        usable centered stage (Review Focus #4). `#[ignore]` hardware check on the real WM or
        reported as an unrun gap.
* **Verification:** `cargo test -p greencam-ui --no-default-features` (geometry) ·
  `cargo test -p greencam-ui --all-features` (action wiring)
* **Files touched:** `crates/greencam-ui/src/app/controller.rs`,
  `crates/greencam-ui/src/frontend/egui/{window.rs,panels/viewport.rs}`
* **Estimated scope:** M (3 files)

**Task 12 results (2026-12-20, merged `b8faacc`, worktree base `999c1f0`):**

* **Files:** `controller.rs` +393, `panels/mod.rs` +194, `panels/viewport.rs` +216, `window.rs`
  +105, `examples/real_window_fit.rs` +178, `keys.rs` +6, `i18n.rs` +5 (+1095/−2). **Three
  lead-approved extensions, all recorded in the commit message:** (1) mod.rs wiring — panels emit
  only frozen `UiCommand`/`PanelIntent` and no window-fit variant exists; `AppEffect` is
  spec-frozen; (2) `StrKey::WindowFitLimited` — additive frozen key (T5's A11yLookMenu/A11yResize
  precedent), `all_keys()` entry included (the T5 QA must-fix pattern); (3)
  `examples/real_window_fit.rs` — see the cfg-gate resolution below. keys.rs/i18n.rs verified
  purely additive (zero deletions, lead-checked).
* **cfg-gate resolution (structural, lead decision):** the in-crate `#[ignore]` real-WM test is
  IMPOSSIBLE — winit 0.30 panics creating an EventLoop off the main thread unless the M0-gated
  `with_any_thread` hatch is used, libtest always spawns threads, and the M0 gate
  `cfg_scan_only_greencam_io` forbids the hatch outside greencam-io (absolute; never weakened).
  Resolution: a crate EXAMPLE (`crates/greencam-ui/examples/real_window_fit.rs`) — `main()` runs
  on the OS main thread, zero `target_os` cfg lines (lead-verified in diff; M0 gate 5/5 green),
  compiles only under `--features frontend-egui`, zero new dependencies, minimal self-contained
  (inline aspect projection; the geometry stays unit-tested in-crate). Permanently runnable:
  `cargo run -p greencam-ui --features frontend-egui --example real_window_fit`.
* **Geometry (controller.rs):** `WindowFitInput`/`WindowFitTarget` + `AppController::plan_window_fit`
  — pure `&self` Euclidean projection of the stage onto the aspect-constraint line, chrome as
  translation, clamp to the work area, `clamped`/`imprecise` flags, degenerate window keeps size.
  NEVER mutates prefs/Look/dirty/output config — acceptance tests assert `prefs + is_dirty`
  unchanged across the action. Per-tier chrome: Wide/Standard include both rails; Compact right
  rail only; Narrow the 28 px gutter; tier is never switched.
* **Wiring (mod.rs, approved hunks):** `PanelIntent::FitWindowToPreview` appended LAST (no
  reordering); `WindowFitRequest{chrome_w_pts, chrome_h_pts, output_aspect_px}`; `StudioShell`
  gains `last_layout`/`last_banner_height`/`pending_window_fit`/`fit_explained_until`;
  `take_window_fit()` (per the `take_reprobe` precedent) + `arm_window_fit_explained()` (4 s,
  Task 11's toast slot). The dispatch arm computes tier chrome from the shell's measurements +
  the EXISTING private `rail_widths` (no visibility change). Placement: wide tiers inline
  (`fit_window_button`), narrow tier inside the existing labelled Output-fit overflow menu
  (Task 10's seam) — lead-approved; a separate menu button would be redundant.
* **Single-shot semantics:** one `set_inner_size` request, consumed on the next `Resized`; no
  retry loop; clamped/denied result → non-blocking explanation toast (frozen key copy) +
  center-fit (Task 10) remains the usable fallback. Silent WM denial (no `Resized` ever) is
  undetectable by winit 0.30 by design — the example prints its 5 s deadline message and exits.
* **Copy decision (lead condition):** the em-dash in "Window fit limited — the preview stays
  centered." PASSED the runtime charmap gate `ux03_frozen_copy_has_no_fallback_glyphs` — kept
  verbatim (the fallback colon variant was not needed); decision recorded here per the condition.
* **Tests (9 new, `ux12` filter 9/0):** target-size math across UI scales/custom rail widths/all
  tiers, work-area clamping, never-dirty/never-config-change invariants, single-shot semantics
  (clamped → no retry; centered stage usable), toast explanation. egui 0.35 hover-frame-then-click
  pattern applied (Task 10's finding).
* **Real-WM evidence (honest gaps):** the example ran on Xvfb `:1` with the dev-only hatch —
  Xvfb DECLINED the oversized target → one-shot outcome reported once, exit 0, no retry loop; the
  decline path is proven. Xvfb `:1` reports NO primary monitor (clamp bound None) and has no WM
  manager, so the fit-lands case and the clamp path with a real monitor bound are UNRUN — T15
  runtime-matrix item: run the example on a real WM session and record the output in the PR
  report. No GUI click automation exists on this host.
* **Merge note (lead, honest):** the first merge commit `403220e` caught 6 of 7 files —
  `examples/` was untracked and `git add -u` skipped it; the lead amended (`b8faacc`, before any
  push) and verified the stat +1095/−2 matches the implementer's branch exactly; the example
  compiled during the merged-tree test run (cargo builds examples under `--all-features`).
* **Gates:** implementer ran the full serial suite: fmt; clippy `-D warnings` 0; workspace serial
  (greencam-ui lib 262/0, M0 cfg gate 5/5); check-docs 34/0/0; rayloc clean (hook re-ran at
  commit). Lead re-verified on the amended tree: fmt; `ux12` 9/0; check-docs; rayloc clean at
  both commits.

#### Task 13: Simplify the start screen's future-AI controls (UX-11)

* **Finding:** UX-11 (P2; requires the `ui-ux.md:230` amendment — mandatory site)
* **Commit prefix:** `fix(ui):`
* **Dependencies:** Tasks 5, 9 *(inspector settled)* — parallel with Task 12
* **Description:** `panels/inspector.rs:658-725` shows the full AI Model/Mask Quality inspector
  while inference is M6-only; the RVM radio label clips at narrow rails; `Choose Weights Folder…`
  shows even with MODNet selected. For M5: one collapsed disclosure labelled **"AI matting arrives
  in M6"** (frozen key) with its controls disabled until then; keep camera, Start, and layer starter
  actions as the primary onboarding path. If the full controls remain visible, wrap radio choices
  vertically in narrow rails and show the weights picker only when RVM is selected. Amend
  `ui-ux.md:230` (global view) in the same commit — a deliberate simplification, not new controls.
* **Acceptance criteria:**
  - [x] Tests: collapsed disclosure renders disabled controls; weights picker appears only for RVM;
        radio labels do not clip at 240/260 px rails or 2.0 scale; `ui-ux.md` amended.
* **Verification:** `cargo test -p greencam-ui --all-features inspector`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/inspector.rs`,
  `docs/modules/m5-desktop-ui/ui-ux.md`
* **Estimated scope:** S–M (2 files incl. doc amendment)

**Task 13 results (2026-12-20, merged `06c9f9a`, worktree base `8ab02d0`):**

* **Files:** `inspector.rs` +422/−55 region, `ui-ux.md` net-zero (+369/−55) — exactly the plan's
  2 files (lead-verified); no new StrKeys, no persistence surface.
* **Divergent-base merge (first of the wave):** the branch was dispatched while origin was at
  `8ab02d0` (parallelism with T11) and landed after T10/T11/T12 — a genuine 3-way merge. Lead
  verified the merged tree: exactly 2 modified files; T10/T11/T12 content intact
  (`viewport_stage_rect` ×3, toast overlay/focus ×8, `plan_window_fit` ×12 in the working tree);
  ui-ux.md 252 lines with :230 = the new Global View bullet and :250 = the AccessKit bullet (T14's
  site stable). Full serial suite re-run on the merged tree: **exit 0, 44 suites, 698 passed /
  0 failed**.
* **Frozen key verified FIRST (no copy question):** `StrKey::AiMattingM6Notice` = "AI matting
  arrives in M6" exists verbatim (keys.rs:484, i18n.rs:299, verbatim test i18n.rs:1107).
* **Implementation:** `ui.collapsing(AiMattingM6Notice)` wraps the AI Model + Mask Quality sections
  (collapsed by default, egui memory — same idiom as the existing Advanced/Details disclosures);
  inside, `ui.add_enabled_ui(false, …)` disables everything until M6 — behaviorally tested: clicks
  emit no actions and prefs never change. Radios stacked vertically (no `ui.horizontal`); the weights
  picker gated on `is_rvm`; the M6 badge now `Label::wrap_mode(Wrap)` (host_banner idiom — it also
  overflowed narrow rails); "Reset All to Defaults" stays directly visible (not an AI control). All
  copy via existing StrKeys — string_table_lint green.
* **RED (TDD):** a temporary probe dumped the pre-fix AccessKit tree at a 240 px root — the RVM
  radio node spanned x0 201.5 → x1 374.0 (**134 px overflow**, the review's clipping), badge x1
  252.25, "Choose Weights Folder…" present with the default MODNet pref, nothing disabled, no
  disclosure node. The 3 ux11 tests failed red on "no disclosure node labelled 'AI matting arrives
  in M6'" and passed green after the fix. Probe removed before commit.
* **Tests (3 new, headless AccessKit, ux09 idiom):**
  `ux11_inspector_ai_controls_live_behind_collapsed_m6_disclosure` (collapsed: header only + Reset
  visible, zero AI nodes; expanded: all 4 radios disabled; clicking a disabled radio emits no
  action, pref unchanged); `ux11_inspector_weights_picker_renders_only_for_rvm` (absent with
  MODNet, present + disabled with RVM); `ux11_inspector_ai_controls_never_clip_at_min_rails` (rails
  240/260 × scales 1.0/2.0 — every node inside the padded rail edges). inspector suite 10/10.
* **Panels count resolution (lead, no regression):** the implementer's "panels 80/80" was against
  THEIR `8ab02d0` base (T9's 77 + 3). The merged tree carries T12's panel tests too: 87 + 3 = **90/0**;
  ux10 8/0, ux12 9/0, host_banner 3/0 (T5 icons), ux09 green — nothing lost in the merge.
* **ui-ux.md:230 amended same-commit, NET-ZERO:** single hunk at :227-233, file stays 252 lines,
  all 17 downstream citations ≥ :148 valid, :176-177 (Task 11's site) untouched, metadata date
  unchanged; **:250 verified stable on the merged tree** (T14's mandatory site). The review's
  ":229" citation is stale-by-one (:229 is the MatteEdge bullet) — the plan's :230 is correct,
  verified BY CONTENT.
* **Non-regression:** Task 9's hairlines (:139/:251/:261) intact, ux09 tests green unmodified;
  Task 5's painted icons untouched.
* **Recorded honest gaps:** (1) headless-only — the disclosure's painted look (chevron, disabled
  greying) is unverified visually (same gap class as Tasks 6/8 → T15 runtime matrix); (2) the
  pre-existing "CPU clamp badge when active" phrase at :230 kept verbatim — no code renders that
  badge; status quo preserved, adjudicating it is outside Task 13; (3) disclosure open/closed is
  egui-memory only (default collapsed), not persisted — consistent with Advanced/Details; (4) no
  bench numbers — layout-only, no hot path; (5) scale 2.0 runs layout in logical points per Task 9's
  recorded note — the 2.0 leg asserts the same logical geometry as ux07/ux09.
* **Re-derived anchors (post-commit):** `global_view()` starts :675 (was :669-737 pre-commit; the
  plan's :658-725 was stale after Task 9's +19); AI Model radios :679-696 → collapsed wrap;
  `ChooseRvmFolder` :697-702 → RVM-gated; M6 badge :704 → wrap mode; Mask Quality :706-727;
  Reset :729-736 (pre-commit numbering).
* **Gates:** implementer ran the full serial suite on their tree (680/0); lead ran fmt + the six
  suite filters + check-docs 34/0/0 on the merged tree, then the FULL serial suite on the merged
  tree (exit 0, 44 suites, 698/0 — evidence captured with the exit code, not a truncated tail);
  rayloc clean at both commits (hook re-ran; 2 files, 369 lines).

#### Task 14: Carryovers — A1 live-region announcements, I5 slider numeric editing

* **Finding:** code-only carryovers A1 + I5 (P2)
* **Commit prefix:** `fix(ui):`
* **Dependencies:** Tasks 11, 13 *(shell + inspector settled)*
* **Description:**
  1. **A1:** `last_announcement` is produced in the layer panel but no shell consumer was found.
     Specify a portable AccessKit live-region mechanism in `ui-ux.md:250` (one of the review's four
     mandatory amendment sites) or revise the design to match what egui/AccessKit 0.35 actually
     supports; wire the shell consumer; announcements fire on transitions only (no per-second retry
     countdown spam). Verify with a real screen reader — `#[ignore]` manual test with the exact
     steps in the comment; source-only review is not evidence.
  2. **I5:** plugin sliders (`panels/inspector.rs:316-359`) gain the tabular numeric edit box with
     `←`/`→` ±1 step, `PageUp`/`PageDown` ±10 steps, `Home`/`End` min/max, per `ui-ux.md:223`.
* **Acceptance criteria:**
  - [x] Tests: announcement emitted once per transition (assert count over simulated state churn);
        slider keyboard edits clamp on commit with the inline hint; `ui-ux.md:250` amended.
* **Verification:** `cargo test -p greencam-ui --all-features` · screen-reader check run or reported
  as an unrun gap
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/{inspector.rs,mod.rs}`,
  `crates/greencam-ui/src/app/controller.rs`, `docs/modules/m5-desktop-ui/ui-ux.md`
* **Estimated scope:** M (4 files incl. doc amendment)

**Task 14 results (2026-12-20, merged `8dc4725`, worktree base `9af0a93`):**

* **Files:** `inspector.rs` +475/−16 region, `panels/mod.rs` +247, `ui-ux.md` net-zero
  (+708/−16) — NARROWER than the plan's list: `controller.rs` untouched (`InspectorState` lives
  in inspector.rs; the single caller chain was wired in-file) and `window.rs` untouched (seam
  deviation below made the pre-approved extension unnecessary).
* **A1 seam deviation (lead-accepted, rationale in the commit message):** the status node is
  emitted from `StudioShell::run` via `ctx.accesskit_node_builder` — NOT the window.rs TreeUpdate
  post-process. Research had proposed the post-process seam; window.rs is headless-untestable
  (winit main-thread panic + the M0 cfg gate) and post-process-only text would reset the node to
  empty each frame → announcement noise. The design's mechanism facts all held: persistent node,
  stable Id `egui::Id::new("greencam-shell-status")`, `Role::Status`, `Live::Polite`, emitted EVERY
  frame; **label AND value both set** (the research's label-vs-value asymmetry honored — Linux/
  Windows fire on label, macOS on value); `StudioShell.status_text` retains the last text between
  frames so the node never resets; `last_announcement` is take-and-clear (per the `take_reprobe`
  precedent; producers layer_stack.rs:299-300/:862-869 unmodified). "Transitions only" is
  structural: countdown never touches the node. `layer_stack.rs` needed no edit (confirmed).
* **Polite interpretation:** reorder is informational → Polite; Assertive arrives with the
  follow-up SinkState-transition producers (recorded residual, below).
* **I5:** egui's built-in Slider + value box KEPT (ponytail). Post-hoc keys gated on
  `resp.has_focus()`: ←/→ ±1 step (SKIPPED when `resp.changed()` — the native track arrows already
  moved it, avoiding doubling), PageUp/PageDown ±10, Home/End min/max, Shift 0.1× (an additive
  affordance beyond the acceptance list — recorded). Clamped no-op nudges emit nothing (no undo
  noise). Typed clamp rides egui's default `SliderClamping::Always`; a `custom_parser` (Cell<u8>
  flag) records WHICH bound was exceeded → 2 s inline hint via the FROZEN `ClampHintMax`/
  `ClampHintMin` keys (pre-existing — keys.rs/i18n.rs untouched, lead-verified) with
  `theme::STATE_WARN_TEXT`. Buffer sync on nudge: `ui.data_mut(remove::<String>(resp.id))` —
  `resp.id` IS the DragValue id while the box holds focus (Slider id-union), so a stale typed
  buffer cannot revert the nudge on commit. `InspectorState` gains `clamp_hint_until`;
  `render_spec`/`layer_section` gain the state param (single caller chain). One
  `#[allow(clippy::too_many_arguments)]` — justified by comment (signature growth documented).
* **Tests:** `ux14_status_node_announces_reorder_once_and_churn_is_silent` (mod.rs — announcement
  count over simulated churn: reorder fires once, churn fires zero);
  `ux14_slider_typed_commit_clamps_with_hint` (type "99" → clamps 1.0 + hint; committing an
  already-clamped value emits nothing); `ux14_slider_key_nudges_clamps_with_hint` (0.50→0.51→
  0.61→1.0 chained via `ctrl.apply` + view-model rebuild; hints at max AND min; no emits on
  clamped nudges). `ux14_screen_reader_announcement_manual_check` — `#[ignore]` with the exact
  Orca steps in the comment: **UNRUN GAP** — no screen reader on this host; the plan's rule
  "source-only review is not evidence" stands, reported honestly.
* **ui-ux.md:250 amended same-commit, NET-ZERO:** single hunk at :247-253, file stays 252 lines,
  :250 re-verified BY CONTENT; the research draft's mechanism phrase ("platform-output step") was
  corrected to the implemented seam (mod.rs `StudioShell::run` + `accesskit_node_builder`) — the
  doc describes what shipped. Metadata date unchanged (already 2026-12-20).
* **Non-regression:** ux09 ×2, ux10 ×8, ux11 ×3, ux12 ×9, T5 `every_icon_paints_geometry`,
  host_banner 3/3, string_table_lint ×2 all green on the implementer's full serial run.
* **Recorded residual (NOT Task 14 scope — follow-up):** the CTA matrix (ui-ux.md:151-162) promises
  Polite/Assertive announcements on EVERY SinkState transition; none are implemented anywhere.
  The status-node mechanism now exists, so extra producers are cheap, but each needs tests —
  recorded for the PR body + a follow-up task, never quietly dropped.
* **Gates:** implementer ran the full serial suite with explicit exit codes: fmt EXIT 0; clippy
  `-D warnings` EXIT 0 (3 fixes: the justified allow, a collapsible match, a needless lifetime);
  workspace serial EXIT 0 (radv OOM guard honored, staging_ring flake not hit); check-docs EXIT 0
  (34/0/0); rayloc clean (hook re-ran). The merged tree `8dc4725` is BYTE-IDENTICAL to that gate
  tree (lead-verified `git diff e7baaf3` empty); lead re-verified fmt + ux14 3+1i + ux11 3/0 +
  ux12 9/0 + inspector 12/0 + panels 93/0 (= 90 + T14's 3: status-node in mod.rs, 2 slider tests
  in inspector.rs) + check-docs + rayloc at commit.

### Phase 5: Closure (lead)

#### Task 15: Runtime matrix validation, full gates, bench numbers, PR #33 update

* **Finding:** the review's "Recommended order and minimum runtime matrix" section
* **Commit prefix:** `test(ui):` (verification only; no feature code expected)
* **Dependencies:** Tasks 2–14
* **Description:**
  1. Run the **minimum runtime matrix** (below) against the real binary at the captured sizes and
     tiers; record pass/fail per finding in this plan and in the PR. The two tall captures' exact
     dimensions were not supplied — reproduce with any tall window ≥ 1024×1200, or ask the user for
     the capture sizes.
  2. Re-measure: `cargo bench -p greencam-ui --bench ui_delta` and
     `cargo bench -p greencam-gpu --bench composite_5layers_1080p` (+ `composite_10layers_1080p`),
     median **and** p95, against the PR #33 baseline: UI CPU delta `0.894`/`0.916` ms,
     `composite_5layers_1080p` `0.350`/`0.350` ms, `composite_10layers_1080p` `0.400`/`0.450` ms,
     system gate p95 ≤ `11.5` ms. No hot-path merge without these numbers (`AGENTS.md`).
  3. Run every gate in Global Constraints; update the PR #33 body with a remediation section
     (findings → commits, matrix results, bench numbers, unrun gaps).
* **Acceptance criteria:**
  - [x] Every UX finding's Acceptance block verified on the runtime matrix (hardware items run on
        real hardware or reported as explicit unrun gaps).
  - [x] Bench numbers recorded before/after; no regression past the system gate.
  - [x] All gates exit 0; PR #33 body updated.
* **Verification:** the full gate list in Global Constraints + both benches
* **Files touched:** `docs/modules/m5-desktop-ui/ui-ux-remediation-plan.md` (recorded results),
  PR #33 body
* **Estimated scope:** S (verification + docs)

**Task 15 results (2026-12-20/21, closure at code tip `1979d27`; verification-only — no
`test(ui):` commit was needed because every hardware/ignored test already existed; the record
lands in this docs commit):**

* **Runtime matrix — headless:** all 13 findings' acceptance blocks have passing regression tests
  at the tip (workspace serial, EXIT 0, **701 passed / 0 failed, 44 suites**; fmt, clippy
  `-D warnings`, check-docs 34/0/0, rayloc clean all green on the same tree). Tall captures use
  the plan's ≥1024×1200 substitute (exact captured dims never recorded — recorded as an honest
  gap; the user may supply exact dims for a faithful rerun).
* **Runtime matrix — hardware run on this host:** `cargo test -p greencam-ui --test
  vcam_cta_full_cycle -- --ignored --test-threads=1` → **1 passed / 0 failed** on the real
  /dev/video10 at the tip (Start → Starting → live tally → Stop).
* **Unrun gaps (explicit, in the PR body):** Orca screen-reader announcements (no screen reader on
  this host — `#[ignore]` test carries exact steps; source-only review is not evidence);
  preview-vs-vcam output match (needs real sink + custom sticker + human eyes); real-WM fit-lands
  + work-area clamp (the example proved the decline path on Xvfb :1 — no WM manager, no primary
  monitor); `sudo modprobe` (password; module already loaded, /dev/video10 present); GUI
  click-through automation (none on this host); visual paint sign-off (T6 gutter painting, T8 logo
  slot, T13 disclosure look, 932×618@2.0 bar overflow, drawer floors at narrow @2.0).
* **Bench re-measure (tip, criterion 100 samples, median + p95, same adapter — log-verified
  "AMD Radeon AI PRO R9700 (RADV GFX1201) (Vulkan)"):** `ui_delta` frame_boundary CI [75.561,
  75.625, 75.697] µs (custom line 0.078/0.090 ms); slider-drag CI [30.854, 30.921, 30.993] µs
  (custom 0.017/0.258 ms, **0 re-syncs** across 60 Hz drag frames of an active filter layer);
  `composite_5layers_1080p` CI [195.17, 196.19, 197.28] µs (custom 0.200/0.250 ms);
  `composite_10layers_1080p` CI [252.20, 253.93, 255.91] µs (custom 0.250/0.350 ms).
* **Baseline comparison — honest reading:** the wave touched NO greencam-gpu code, yet both
  composite benches read ~35% BELOW their recorded baselines (0.350/0.350 and 0.400/0.450 ms), and
  the recorded baseline is internally inconsistent (main 0.894 ms sat ~15× above its own
  sub-measures ~58.5/~27.3 µs, while today's main 0.078 ms matches its criterion CI 75.6 µs).
  Most defensible reading: the recorded baseline was captured under different host conditions
  (likely load). Apples-to-apples sub-measures: frame_boundary 58.5 → 75.6 µs (+29%), slider-drag
  27.3 → 30.9 µs (+13%) — consistent with the wave's per-frame painted icons/widget_info, orders
  of magnitude under budget. Per the prep rule ("this run becomes the new baseline"), today's
  numbers stand as the same-host baseline; **no regression past any gate** (system gate p95 ≤
  11.5 ms — composite p95s are components, far under; the runtime per-stage histogram read needs a
  real display → part of visual sign-off).
* **PR #33 body updated:** "## UX Remediation (screenshot-led findings)" section — findings →
  commits table (all 14 tasks), five deviation notes for sign-off (§6.4 `->` swap; `image` 0.25
  dev-dep; Task-12 example form; Task-11 non-reproducing empty band; Task-14 seam), matrix +
  bench results, seven honest gaps, six recorded residuals (SinkState producers; badge reflow at
  932×618@2.0; scale-1.25 gaps; splitter drag lag; ring-size substitution). Commit count updated
  to 74 (`main..HEAD`).
* **Deliverable:** docs commit (this record) + PR #33 body — no code changes; the plan's
  `test(ui):` prefix was not needed (verification only). PR remains OPEN for human review; merge
  is the user's call.

## Out of Scope (review triage — do not re-flag)

| Item | Disposition |
| :--- | :--- |
| C2/I1/I2/I4/I6 (M6 scope pill, insertion/shortcut tweaks, GIF/thumbnail polish, latent standalone `vec2` UI) | Deferred until a workflow needs them |
| C3 stable-ID collision suffixes | Deferred until after the UX-04 blank-state fix |
| T1/T2/X1 (contrast-table arithmetic, radius tiers, literal-lint cleanup) | Documentation/engineering chores, removed from the UX action list |
| Finding 32 (`final-review.md`, frozen `UiFrontend::run` seam) | Accepted deviation — never re-flag |
| Checkerboard transparency hints in live composite | Never a substitute for fixing the composite (UX-02) |

## Minimum Runtime Matrix (Task 15)

* Window sizes: `932×618`, `1230×618`, `1475×588`, both tall captures (dimensions unrecorded —
  use ≥ 1024×1200 or ask the user), `1024×768`.
* UI scales: 100 / 125 / 150 / 200 % at every size above.
* Layer counts: 1 and 32 layers; long Inspector; custom rail widths; compact splitter ratio
  persisted across restart.
* Real `v4l2loopback` start/stop (`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`):
  Start → Starting → Stop/live tally → Start/preview tally.
* Transparent (alpha 0) and semi-transparent (alpha 128) PNG stickers; preview vs virtual-camera
  output match; mismatched aspect ratios (output-side Fit bars vs UI letterbox vs PNG transparency
  remain visually distinct).
* Auto-fit with the WM honoring / clamping / denying the request.
* Dirty-`Default` quit with an empty name and with a forced save failure (draft + dialog survive).
* Keyboard and screen-reader checks on a real runtime (`#[ignore]` tests carry exact setup steps).

## Risks & Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| Capture build ID unknown — a finding may already be fixed at HEAD | Medium | Task 1 reproduces both P0 findings on HEAD first; tasks narrow to residual **Code** items |
| `panels/mod.rs` touched by Tasks 6, 7, 9, 11, 14 | High | Wave B/C chained sequentially; one agent holds the shell file per phase; rebase per task |
| UX-02 root cause spans gpu/plugin/ui asset paths | Medium | Investigation-first task gated by Task 1 reproduction; do not assume the built-in test covers custom files |
| Glyph replacement changes layout metrics (icon vs glyph widths) | Medium | Task 5 lands before spacing tasks (9); hit-target tests assert response rects, not glyph pixels |
| Auto-fit fights tiling WMs | Medium | Single-shot request, apply actual size, clamp to work area, center-fit fallback (Task 12; Review Focus #4) |
| New copy bypasses `StringTable` | High | Task 1 freezes all keys; `string_table_lint` runs on every task's commit |
| Bench regression from layout changes | Medium | Task 15 measures before/after median + p95; system gate p95 ≤ 11.5 ms blocks merge |

## Final Exit-Gate Checklist

* [ ] `cargo fmt --all -- --check` — exit 0
* [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings` — exit 0
* [ ] `cargo test -p greencam-ui --no-default-features` — exit 0 (decoupling proof)
* [ ] `cargo test --workspace -- --test-threads=1` — exit 0 (all-features suite)
* [ ] `cargo bench -p greencam-ui --bench ui_delta` + `cargo bench -p greencam-gpu` composite
      benches — median & p95 recorded vs baseline, no regression past the 11.5 ms system gate
* [ ] Runtime matrix (above) executed; hardware items run or reported as unrun gaps
* [ ] Every `ui-ux.md` amendment landed in its task's commit; `python3 scripts/check-docs.py
      --strict` — exit 0
* [ ] `rayloc scan --staged` — exit 0
* [ ] PR #33 body updated with the remediation section; findings → commit attribution recorded