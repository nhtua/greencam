---
type: plan
summary: Dependency-ordered implementation plan for the viewport window-lock — window height continuously derived from width + rails + chrome + output aspect
status: drafting
date: 2026-12-22
---

# Viewport Window-Lock Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The window's height is always derived from its width, the visible rails, the vertical chrome, and the output aspect, so the viewport stage matches the aspect at rest and the letterbox bands never appear.

**Architecture:** Task 12's `plan_window_fit` geometry is generalized into a new width-preserving derivation (`plan_window_lock`) in the controller; the shell re-derives through the existing `WindowFitRequest` channel on geometry changes (stats toggle, capture-aspect change); the winit loop applies ONE echo-guarded request per trigger on user-driven `Resized` events. Task 10's centered letterbox remains the imprecise fallback.

**Tech Stack:** Rust, egui 0.35, winit 0.30.13 (existing `request_inner_size` path only — no new winit APIs), no new dependencies.

**Spec:** [`viewport-window-lock-design.md`](viewport-window-lock-design.md) (approved 2026-12-21, commit `f28a85f`).

## Global Constraints

* Floor: **800 px** in egui points (UI scale applied: physical = `800 × os_scale × ui_scale`), enforced inside the derivation — never via WM min-size support.
* Every trigger applies **exactly ONE** `request_inner_size`, never retried; echo tolerance **±2 px** (Task 12 precedent).
* The imprecise path reuses the existing explain-once toast (`arm_window_fit_explained`) — **no new copy, no new StrKeys**.
* `ui-ux.md` §4.4 is amended **in the same commit** that changes the behavior (repo docs rule).
* Tests run serial (`cargo test --workspace -- --test-threads=1`); cargo targets under `/home/liam/.cache/greencam-<task>-target`, never `/tmp` (nearly-full tmpfs).
* No changes to `greencam-core`/`greencam-io`/`greencam-gpu`/`greencam-plugin`; the only measurement surface is the `ui_delta` bench (baseline median **75.6 µs**, CI [75.561, 75.625, 75.697] µs — no regression).
* Commits: Conventional (`feat(ui):`, `docs:`), one per task, buildable; teammates commit locally, the lead reviews, merges, pushes. Branch: `feat/m5-desktop-ui` (PR #33 grows); no force-push.
* Worktree per feature; Strata prioritized; one worker per provider.

## Review Focus

The spec implies these failure modes no task's happy path exercises; each is pinned by the named test in the owning task:

1. **Resize feedback loop** — our own height request echoes back as a `Resized` and re-triggers derivation, oscillating the window. → T3 `window_lock_action` echo tests + "an echoed `Resized` never issues a second request".
2. **Degenerate drag** (window dragged below its chrome) — height must clamp ≥ 1, report imprecise, never panic or request a zero size. → T1 degenerate test.
3. **Small monitor / high UI scale** where floor + aspect cannot both fit — floor wins on width, one honest explanation, letterbox fallback. → T1 floor-vs-work-area conflict test.
4. **Rapid stats toggling** — each toggle re-locks; a stale armed request must never apply an outdated chrome. → T2 double-toggle test (last geometry wins).
5. **WM refuses the resize** (Wayland/Hyprland may decline app-driven resizes) — explained once, never retried, centered letterbox remains. → T3 helper tests + T4 example verdict (hardware run is an honest gap on this host).

## File Structure

| File | Role in this feature |
| :--- | :--- |
| `crates/greencam-ui/src/app/controller.rs` | T1: `plan_window_lock` derivation + `MIN_WINDOW_WIDTH_PTS` (next to `plan_window_fit`, controller.rs:2487) |
| `crates/greencam-ui/src/frontend/egui/panels/mod.rs` | T2: extract `current_window_fit`, arm re-locks on stats toggle + aspect change (dispatch site mod.rs:2201, dims site mod.rs:849, button site mod.rs:2053) |
| `crates/greencam-ui/src/frontend/egui/window.rs` | T3: facade forwarding, `pending_lock_target` echo guard, `Resized` derivation, tick drain |
| `crates/greencam-ui/examples/real_window_lock.rs` | T4: real-WM lock round-trip probe (new example, modeled on `real_window_fit.rs`) |
| `docs/modules/m5-desktop-ui/ui-ux.md` | T3: §4.4 amendment at :204 (net-zero single-line rewrite — same commit as the behavior change) |
| `docs/modules/m5-desktop-ui/viewport-window-lock-design.md` | T4: builder-finding correction (rail drag does not exist in production UI) |

---

### Task 1: Controller — `plan_window_lock` derivation

**Files:**
- Modify: `crates/greencam-ui/src/app/controller.rs` (new method in the `impl AppController` block at :2472, next to `plan_window_fit`)
- Test: same file's `mod tests`

**Interfaces:**
- Consumes: existing `WindowFitInput` / `WindowFitTarget` (controller.rs:2439/2461) — reused verbatim, no new types.
- Produces: `pub const MIN_WINDOW_WIDTH_PTS: f32 = 800.0;` and
  `pub fn plan_window_lock(&self, input: &WindowFitInput) -> WindowFitTarget`
  (T3 calls it through `EguiFrontend::with_controller`).

- [ ] **Step 1: Write the failing tests** (all pure; existing test-harness pattern at controller.rs:4184+)

```rust
// 16:9, os_scale 1.0, ui_scale 1.0, chrome_w 580, chrome_h 104, inner 1400×900:
// stage_w = 820 → height = 820/1.777… + 104 ≈ 566. Width PRESERVED (1400).
// Stats-open delta (literal numbers — the app layer never imports the
// frontend's diagnostics constants): chrome_h 104 → 138 raises the target
// height by exactly 34.0 × scale.
// Floor: inner 700×400 → target width = round(800.0), height re-derived at 800.
// Work-area shrink: work 1000×600, huge inner → width shrinks so derived height
// ≤ 600 (lock kept, imprecise = false).
// Conflict: work 700×300 (smaller than floor+chrome) → width = 800 floor wins,
// height derived (may exceed work), imprecise = true.
// Degenerate: inner 300×200 with chrome_w 580 → current size back (max(1)),
// imprecise = true. No-ops: target within ±2 of inner reports same values.
```

- [ ] **Step 2: Run to verify they fail** — `cargo test -p greencam-ui plan_window_lock -- --test-threads=1` (expected: does not compile / not found).
- [ ] **Step 3: Implement** in `controller.rs`: `scale = input.os_scale * self.prefs().ui_scale`; physical chrome; `stage_w = inner_w − chrome_w`; degenerate guard; `height = stage_w / aspect + chrome_h`, `width = inner_w`; floor clamp (re-derive height at floor width — lock stays exact); work-area shrink of WIDTH (never of height) with floor-wins conflict rule; round to `u32`, `.max(1)`. Mirror `plan_window_fit`'s PURE doc comment (never mutates prefs/draft/dirty/undo).
- [ ] **Step 4: Run to verify pass** — same command; then `cargo clippy -p greencam-ui --locked --all-targets -- -D warnings`.
- [ ] **Step 5: Commit** — `feat(ui): window-lock width→height derivation in the controller (VL Task 1)`.

---

### Task 2: Shell — geometry accessor + re-lock triggers

**Files:**
- Modify: `crates/greencam-ui/src/frontend/egui/panels/mod.rs` (extraction from the `FitWindowToPreview` intent at :2053-2081; arm at `dispatch_diag_action` :2201 and the `capture_dims` update at :849; new `StudioShell` field + `take_window_lock`)
- Test: mod.rs `mod tests` (headless shell harness precedent :2284+)

**Interfaces:**
- Consumes: `WindowFitRequest` (mod.rs:613), `Self::rail_widths`, `last_layout`, `last_banner_height`, `capture_dims` — all existing.
- Produces (T3 consumes): `pub(crate) fn current_window_fit(&self, ctrl: &AppController) -> Option<WindowFitRequest>`; `pub fn take_window_lock(&mut self) -> Option<WindowFitRequest>`; private `pending_window_lock: Option<WindowFitRequest>`.

- [ ] **Step 1: Write the failing tests**

```rust
// After SetDrawerOpen { open: true } with last_layout set: take_window_lock()
// is Some and its chrome_h_pts = base + DRAWER_HEIGHT (vs BAR_HEIGHT closed) —
// the "add the stats pane height, then re-lock" rule.
// Double toggle (open, close): exactly ONE pending request, chrome_h back to
// BAR_HEIGHT (stale geometry never applies).
// capture_dims change through a shell run ((1280,720) → (1920,1080)): arms a
// pending lock; an unchanged dims run arms nothing.
// current_window_fit per tier: Wide/Standard → left+right; Compact → right;
// Narrow → NARROW_GUTTER_WIDTH (parity with the button's existing math).
// The FitWindowToPreview button still arms pending_window_fit (no regression).
```

- [ ] **Step 2: Run to verify they fail** — `cargo test -p greencam-ui -- --test-threads=1` filtered to the new test names.
- [ ] **Step 3: Implement**: extract the :2059-2080 block verbatim into `current_window_fit`; the button intent then just assigns `pending_window_fit` from `current_window_fit(ctrl)`. Arm `pending_window_lock` the same way in `SetDrawerOpen` AFTER `apply_device_prefs` (new drawer state is read) and in the :849 dims update guarded by comparing the incoming dims against the stored ones. **No arm for the compact-split persist** — that splitter is vertical and never changes horizontal chrome (recorded finding); **no rail-drag arm** — rail widths have no production drag widget (recorded finding).
- [ ] **Step 4: Run to verify pass** — filtered tests, then the full `panels` suite (93 tests precedent) for no regression.
- [ ] **Step 5: Commit** — `feat(ui): arm window re-locks on stats toggle and aspect change (VL Task 2)`.

---

### Task 3: winit wiring — echo-guarded `Resized` lock + tick drain

**Files:**
- Modify: `crates/greencam-ui/src/frontend/egui/window.rs` (`EguiFrontend` forwarding next to :479; `Studio.pending_lock_target` next to :834; `Resized` handler :1161-1180; tick drain next to :1529)
- Modify: `docs/modules/m5-desktop-ui/ui-ux.md` (:204, net-zero single-line rewrite — the behavior becomes active HERE, so the mandatory amendment lands in THIS commit)
- Test: window.rs `mod tests` (pure-helper tests only — no winit event loop headless)

**Interfaces:**
- Consumes: T1 `plan_window_lock`; T2 `EguiFrontend` shell methods; existing `pending_fit_target` echo pattern (:1173-1179) and `apply_window_fit` (:1198-1256).
- Produces: `enum LockAction { Keep, ConsumeEcho, Request(u32, u32) }`; `fn window_lock_action(current: (u32, u32), echo: Option<(u32, u32)>, target: Option<(u32, u32)>) -> LockAction`; `fn apply_window_lock(&mut self, req: &WindowFitRequest, event_loop: &ActiveEventLoop)`; `EguiFrontend::take_window_lock` + `EguiFrontend::window_lock_geometry` (forwarding, via `with_controller`).

- [ ] **Step 1: Write the failing helper tests**

```rust
// Echo within ±2 → ConsumeEcho (loop dead). Echo beyond ±2 → ConsumeEcho;
// caller explains once (arm_window_fit_explained) and issues NO new request.
// No echo, target differs by ≥3 → Request(w, h). Diff ≤ 2 → Keep.
// An echoed Resized never falls through to the user-driven derivation.
```

- [ ] **Step 2: Run to verify they fail** — filtered test run.
- [ ] **Step 3: Implement**:
  * `Resized`: when `pending_lock_target` is `Some` → take it, run `window_lock_action`; `ConsumeEcho` with off > 2 → `arm_window_fit_explained()`; **never derive on an echoed event**. Otherwise (user-driven): read `window_lock_geometry()` + `plan_window_lock` (same input assembly as `apply_window_fit`: inner size, `scale_factor`, primary-monitor bound) → request ONCE; immediate-apply platform verifies offset (explain if > 2), deferred path stores `pending_lock_target`.
  * Tick: drain `take_window_lock()` → `apply_window_lock` (identical request bookkeeping to `apply_window_fit`; factor the shared request-and-remember step instead of duplicating it — builder's choice, one place).
  * First-map `Resized` locks the initial 1600×1000 default — intended (window is always locked), documented in the handler comment.
- [ ] **Step 4: `ui-ux.md` :204 amendment (net-zero, same commit)** — rewrite the Video Well bullet in place: the window height is derived from width + chrome + output aspect so the stage matches the aspect and the well fills it; the centered letterbox (≤ 1 physical px balance) remains the honest fallback when a re-lock is refused or clamped (imprecise). Line count unchanged (17 downstream citations ≥ :148 stay valid); run `python3 scripts/check-docs.py`.
- [ ] **Step 5: Run to verify pass** — helper tests + `cargo test -p greencam-ui -- --test-threads=1` (window.rs compiles headless; no WM interaction in tests).
- [ ] **Step 6: Commit** — `feat(ui): echo-guarded resize lock in the winit loop + stage amendment (VL Task 3)`.

---

### Task 4: Docs, real-WM example, scroll-invariance proof, gates

**Files:**
- Create: `crates/greencam-ui/examples/real_window_lock.rs`
- Modify: `docs/modules/m5-desktop-ui/viewport-window-lock-design.md` (finding correction + date bump); `crates/greencam-ui/src/frontend/egui/panels/mod.rs` tests (scroll-invariance regression)

**Interfaces:**
- Consumes: T1–T3 shipped behavior; `real_window_fit.rs` as the example template.
- Produces: the example's run command documented for the user's Hyprland session; corrected design doc.

- [ ] **Step 1: Scroll-invariance regression test** — render the headless shell at 1024×768 with 0 layers vs 32 layers (reuse the UX-07 ring-matrix harness): the Layers pane rect, the viewport pane rect, and the window screen rect are IDENTICAL in both runs (window size is never content-driven; panes scroll via their existing `ScrollArea`s).
- [ ] **Step 2: Design-doc finding correction** — the approved design's "rail drags re-lock on release" premise is false in production: rail widths have **no drag widget** (prefs-only, persisted), and the compact splitter is vertical (never changes horizontal chrome) → no release trigger exists or is needed. Amend the Decisions/Calls lines, bump `date` in the same commit.
- [ ] **Step 3: `real_window_lock.rs` example** — modeled on `real_window_fit.rs`: inline the lock math (same constants approach), create the window, request the locked size for a chosen width on the first `Resized`, verify the WM applied it on the next `Resized` (or report the refusal + exit code), print the verdict. Doc comment carries the exact run command (`cargo run -p greencam-ui --features frontend-egui --example real_window_lock`, needs a display). This host has no WM → the run on the user's Hyprland session is a recorded honest gap.
- [ ] **Step 4: Full gate battery + bench** — `cargo fmt --all -- --check`; `cargo clippy --locked --all-targets --all-features -- -D warnings`; `cargo test --workspace -- --test-threads=1` (exit codes captured, not masked); `python3 scripts/check-docs.py`; `rayloc scan --staged`; `ui_delta` bench (criterion, warm target dir `/home/liam/.cache/greencam-vl-target`) vs the 75.6 µs baseline — no regression.
- [ ] **Step 5: Record + PR** — results block appended to THIS plan (checkboxes `[x]`), PR #33 body gains a "Viewport window-lock" section (behavior, commits, the Hyprland verification step for the user), docs commit `docs: record VL Task 4 results`, push.

---

## Execution waves

| Wave | Tasks | Assignment | Parallel-safe? |
| :--- | :--- | :--- | :--- |
| 1 | T1 ∥ T2 | Strata → T1, Macata → T2 | Yes — disjoint files (`controller.rs` vs `panels/mod.rs`), interfaces pinned above |
| 2 | T3 | Strata | After T1+T2 merge (consumes both) |
| 3 | T4 | Strata | After T3 |

Optional parallel spike (read-only, no worktree): **does winit 0.30 `request_inner_size` actually resize a window on Wayland/Hyprland?** — settles how the honest-gap wording reads before T4; assign to Macata while T1 runs.

## Out of Scope (do not re-flag)

* Rail-width persistence/clamps, tier breakpoints, UX-07 splitter behavior — untouched.
* Task 10 center-fit/letterbox and the `Fit (whole frame)` / `Fill (center-crop)` radios — untouched.
* Preview-aspect ≠ output-aspect letterboxing — existing case, unchanged.
* UI-scale changes mid-session re-locking — out of scope; bands may persist until the next resize (recorded residual).
* Maximizing — not a supported state; lock + work-area clamp subsume it.

## VL Task 4 results — 2026-12-22

- [x] **Step 1: Scroll-invariance regression** — `vl_t4_layer_count_does_not_change_shell_geometry`
  renders the headless root at 1024×768 with 0 and 32 layers and asserts identical Layers, viewport,
  and screen rects. The existing persisted `compact_split_ratio = 0.62` is pinned in both runs so
  UX-07's content-aware default splitter remains untouched; the initial unfixed run was RED, then
  the pinned regression passed.
- [x] **Step 2: Design correction** — `viewport-window-lock-design.md` now states that rail widths
  are prefs-only with no drag widget and the compact splitter is vertical; the false release re-lock
  premise was removed from Goals, Decisions, Calls, and the remaining-work list. Date bumped to
  2026-12-22 in the same commit.
- [x] **Step 3: Real-WM example** — added `crates/greencam-ui/examples/real_window_lock.rs`, with
  inline lock math, one request on the first `Resized`, next-event verdict/exit code, and the exact
  run command in its doc comment. It was compile-checked but NOT run: this host has no WM, so native
  Wayland/X11 verification remains a manual gap.
- [x] **Step 4: Gates + bench** — fmt, clippy, serial workspace tests, docs check, and staged rayloc
  scan all exited 0. `ui_delta/frame_boundary` (warm target) measured CI
  `[73.043, 73.153, 73.279] µs`, custom median/p95 `0.077/0.085 ms`, versus the recorded
  `[75.561, 75.625, 75.697] µs` baseline: no regression.
- [x] **Step 5: Record + PR** — this results block is appended locally and PR #33 gains the
  Viewport window-lock section. No push was performed.
