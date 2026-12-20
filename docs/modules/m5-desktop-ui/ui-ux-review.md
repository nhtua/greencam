---
type: process
summary: Independent UX/UI design-alignment review of the M5 desktop-UI implementation against ui-ux.md; findings and recommended fixes await lead approval.
status: drafting
date: 2026-12-20
---

# M5 Desktop UI — UX/UI design-alignment review vs `ui-ux.md`

Independent review of the shipped `greencam-ui` egui implementation against the design document [`ui-ux.md`](ui-ux.md), produced by an external UX/UI reviewer on 2026-12-20. Findings and recommended fixes are recorded here and **await approval before any change is made**. Citation convention: `.md` files are in this directory; `.rs` files are in the `greencam-ui` crate unless a path says otherwise (e.g. `greencam-io/...`).

## Summary verdict

**Broadly aligned, not clean.** The implementation faithfully realizes the design across layout tiers, tokens, typography, shortcuts, the quit modal, tally states, and diagnostics. But there is **1 Critical divergence** (dead-end disabled CTA in remediation-only states), **5 Important** gaps (GPU banner auto-dismiss, live-region announcements, rail overflow at the 32-layer cap, hit-target sizing, `NeedsSystemInstall` CTA), and **15 Minor** divergences, plus 2 undocumented extras. The design doc itself carries internal tensions (CTA matrix, literal rule, ambiguous "N unsaved changes") that should be revised in the same pass — several findings are correctly attributed `REVISE-DESIGN` or `BOTH`.

Tally across the 23 findings: **1 Critical / 5 Important / 15 Minor / 2 EXTRA**. Verdicts: **9 FIX-IMPL, 11 BOTH, 1 REVISE-DESIGN, 2 NEITHER**.

## Findings by area

### States (host-state remediation UX)

**S1 · Critical · FIX-IMPL — Dead-end disabled CTA on `PermissionDenied` / `GpuDeviceLost`**
Doc `ui-ux.md:148-149` ("Always enabled — never a dead-end disabled button"), `:157` (`PermissionDenied` → `▶ Start`, "retries after grant"), `:161` (`GpuDeviceLost` → CTA "Unchanged (reflects sink)").
Code: `controller.rs:95-97` (`Cta::None` for both states), `:595-602`; rendered as a **disabled empty button** at `io_bar.rs:342-345`. Dead end confirmed: when output isn't live, `SelectSink` no-ops behind the `output_live` guard (`mod.rs:1399`), and `retry.rs:52-53` states PermissionDenied "retries only on an explicit Start" — but no Start exists to click. Violates both the never-disabled rule and the two matrix rows.

**S2 · Important · BOTH — `NeedsSystemInstall` CTA shows "Stop retrying", not `▶ Start`**
Doc `:156` requires `▶ Start` (triggers re-check) while in this state. Code: retry arms `FixedRetry` (`retry.rs:48-50`), so `cta()` returns `StopRetrying` for as long as the 2 s auto-probe runs (`controller.rs:595-602`); `▶ Start` only appears after the user stops retrying. Sub-point (Minor): `:160` wants `ProducerNotConnected` split by platform (`✕ Stop retrying` macOS / `▶ Start` Windows); the impl is platform-blind. The impl's behavior is defensible UX (it surfaces the live auto-probe), but the doc matrix is explicit — reconcile one way.

**S3 · Important · FIX-IMPL — GPU banner never auto-dismisses after 10 s**
Doc `:161` and `:176` both mandate auto-dismiss of the Phase-2 "GPU Recovered" banner after `10 s`. Code: `gpu_phase` reaches `Hidden` **only** via `re_enable_all`/`re_enable_shader` (`controller.rs:1738,1748`); no timer exists anywhere in the UI. Two-phase + ≥2-trap escalation are aligned (`host_banner.rs:230-289`, `controller.rs:639-648`).

### Layout

**L1 · Important · BOTH — Rails/inspector don't scroll at ≥1024 px; 32-layer cap clips rows**
Doc `:115` mandates vertical scrolling only for the `<1024 px` tier and is silent above it — a doc gap. Code: the only `ScrollArea` is the narrow-tier drawer (`mod.rs:958`); `render_layers`/`render_inspector` wrap content in a bare `max_rect` child (`mod.rs:984-985,1021-1022`) and `layer_stack.rs` has no scroll handling. 32 rows × ~45 px ≈ 1,400 px exceeds the ~824–1,032 px available at 900/1080p heights → layers become unreachable. Impl should scroll (or the doc must define overflow); the `MAX_LAYERS=32` cap is a first-class feature (`controller.rs:326-328`).

**L2 · Minor · FIX-IMPL — Compact tier split is fixed 50/50, not resizable**
Doc `:114` requires a "resizable splitter" between Layers & Look (top) and Inspector (bottom). Code: fixed halves at `mod.rs:887`.

**L3 · Minor · FIX-IMPL — `rail_rect()` hardcodes 280/300 while real widths are persisted**
Focus-region rects use hardcoded defaults (`mod.rs:1138-1139`) but actual rails use persisted widths clamped 240–360 / 260–400 (`mod.rs:847-848`; defaults `[280,300]` per `persistence.rs:164,238-239`, which match doc `:112`). F6 focus rings land in the wrong place once widths are customized.

### Components

**C1 · Minor · FIX-IMPL — Browser advisory is an inline band, not a dismissible bottom-right toast**
Doc `:175` requires a "subtle dismissible bottom-right toast", separate from the remediation strip. Code: rendered inline in the remediation band (`mod.rs:718-728` → `host_banner.rs:295-321`). Content, once-per-install gating, and `settings.toml` persistence are aligned (`persistence.rs:145`).

**C2 · Minor · FIX-IMPL — Layer row is missing the Line-2 scope pill**
Doc `:190` defines Line 2 as "Scope pill (`All` / `BG` / `FG`) + conditional status pill". Code: `layer_stack.rs` contains zero scope references; only status pills render (`:881`). The string keys already exist (`i18n.rs:142-144` `ScopeAll/ScopeBg/ScopeFg`), and the Inspector's segmented scope control is fully aligned (`inspector.rs:172-196`, doc `:218`, incl. BG/FG M6 tooltip).

**C3 · Minor · BOTH — Camera dropdown: no name-collision ID suffix; mock label mismatch**
Doc `:140` wants friendly names "with stable ID suffix only on name collision" plus `Mock Camera (Synthetic)`. Code: no collision handling in enumeration (`greencam-io/src/host.rs:100-123`) or UI; mock is labeled "GreenCam Mock Camera" (`host.rs:110`). Two devices with identical friendly names are indistinguishable. Either fix impl (suffix on collision) and doc/impl (pick one mock name).

### Interactions

**I1 · Minor · BOTH — Add Layer always appends to top; doc wants insert-above-selection**
Doc `:186`: "inserts it directly above the currently selected layer (or at top if none selected)". Code: `instantiate_layer` unconditionally `push`es (`controller.rs:357-359`), no selection-aware insert (`mod.rs:1531-1541`). Stable never-reused `#N` ids are aligned (`controller.rs:329-333`, `layer_stack.rs:836`); top-append matches the no-selection case only. Both behaviors are defensible — reconcile.

**I2 · Minor · BOTH — `F2` (rename) and `Cmd/Ctrl+D` (duplicate) shortcuts don't exist**
Doc `:186` ("optional user-editable label (`F2`)") and `:189` (`Duplicate Cmd/Ctrl+D`, `Rename F2`). Code: no `Key::F2`/`Key::D` anywhere; rename/duplicate are reachable only via the ⋯ menu / right-click context menu (`layer_stack.rs:1030,1056-1062,91,914,949`). Menu labels carry no shortcut annotations (`i18n.rs:116-122`), so nothing is misleading — but the doc's own canonical shortcut list `:121` also omits these keys, an internal inconsistency.

**I3 · Minor · FIX-IMPL — Escape doesn't dismiss toasts and doesn't restore trigger focus**
Doc `:121`: Escape closes "any popover, toast, or quit dialog and restore trigger focus". Code: Escape closes popovers + compare only (`mod.rs:1230-1233,1303-1309`); toasts expire-only (4 s/8 s, `mod.rs:730-743`); no focus-restore path. Quit-dialog `Escape` = Cancel **is** aligned (`modals.rs`).

**I4 · Minor · BOTH — Choice widget: GIF play/pause + asset thumbnails deferred in code, not in doc**
Doc `:224` lists thumbnails and a GIF play/pause toggle as `choice` behavior. Code: segmented radios (≤4) / type-ahead combobox (>4) are aligned (`inspector.rs:401-436`), but thumbnails/GIF toggle are explicitly deferred — "residual for T12" (`inspector.rs:403-404`). The engine already animates GIFs (`pipeline.rs:1357-1359`), so this is UI-only. Doc should mark the deferral or impl should ship it.

**I5 · Minor · BOTH — Slider lacks the tabular numeric edit box and PageUp/Home/End keys**
Doc `:222`: "Track + thumb + tabular numeric edit box (`←`/`→` ±1 step, `PageUp`/`PageDown` ±10 steps, `Home`/`End` min/max)". Code: bare `Slider` only (`inspector.rs:316-359`); `DragValue` exists solely for X/Y/W/H (`:520-534`); no PageUp/Home/End handling. Double-click reset, modified dot, Shift 0.1×, step `(max−min)/100`, clamp hints are all aligned (`:325-358`, `i18n.rs:178-179`).

**I6 · Minor · BOTH — Standalone `vec2` crosshair pad not implemented**
Doc `:227`: standalone `vec2` params render "a compact 2D crosshair pad + typed X / Y". Code: `WidgetSpec` has only the paired `Vec2Rect` variant (`view_model.rs:85-128`); no crosshair code anywhere. Latent (no current M5 manifest emits a standalone `vec2`). Paired placement controls — X/Y/W/H fields, Aspect Lock, 16:9 mini-preview — are aligned (`inspector.rs:502-545`).

### Accessibility

**A1 · Important · BOTH — AccessKit live-region announcements not delivered**
Doc `:150-161` (matrix column: polite/assertive announcements on every state transition) and `:249` (state transitions emit live-region announcements, suppressing countdown spam). Code: `last_announcement` is set (`layer_stack.rs:102,293,803`) but never consumed by the shell; egui/AccessKit has no portable live-region API. Countdown suppression **is** aligned (no announcement on ticks). Partial credit: the viewport's `widget_info` name ("Live camera preview, W×H, mirrored") is implemented (`viewport.rs:356-379`), and dirty window/Look titles are aligned (`window.rs:104-108,731,1587-1591`). The doc mandates a mechanism egui can't deliver portably — see doc-quality §D4.

**A2 · Important · FIX-IMPL — Hit-target sizes not enforced**
Doc `:74`: primary controls ≥28 px tall (32 px on the I/O Bar), icon-only ≥28×28 with tooltips and AccessKit names. Code: the only enforced min-size is the narrow-tier drawer toggle (`mod.rs:946`, 28×28); I/O Bar CTAs are plain `egui::Button::new` (`io_bar.rs:343-363`); no global interaction-size override in `theme.rs`. Nothing guarantees the doc's numbers.

### Theming / typography

**T1 · Minor · REVISE-DESIGN — Five WCAG ratios in the doc table are arithmetically wrong**
Recomputed independently: `text.primary` **16.14** (doc `:49` says 15.1), `text.secondary` **7.52** (`:50` says 7.2), `accent.signal.text` **10.50** (`:53` says 10.6), `state.warn.text` **10.96** (`:57` says 10.9), `state.info.text` **7.20** (`:61` says 7.6). All other published ratios match exactly (5.74 / 5.24 / 4.58 / 5.57 / 5.67 / 4.83 / 6.61 / 3.43 / focus.ring 8.54). Every pair passes AA/AAA regardless — no functional impact; `theme.rs:352-392` already locks the correct values and admits the doc approximations. Fix the five numbers in the doc.

**T2 · Minor · BOTH — The 2 px corner-radius tier doesn't exist**
Doc `:73` prescribes 2 px (micro badges, cost pills, scope tags) / 4 px (controls, layer rows) / 6 px (popovers, modal). Code realizes 4 px (all widget classes, `theme.rs:274-292`) and 6 px (window/menu, `:257-258`); no `CornerRadius::same(2)` anywhere, and cost badges/scope tags render as plain colored labels with no frame. Either frame the pills at 2 px or drop the tier from the doc.

Everything else in theming/typography is **aligned**: all hex tokens match the doc table; typography 14/13/11.5/12-mono (`theme.rs:204-239`, doc `:67-70`); spacing 4/8/12/16/24 (`theme.rs:184-198`, doc `:72`); zero heavy shadows, 1 px hairlines, physical-pixel snapping (`theme.rs:170-182,259-261`).

### i18n / copy

**X1 · Minor · BOTH — `denied_by` inline literals slip past the zero-inline-literals rule**
Doc `:251` mandates zero inline user-facing literals in panels. Code: `denied_by_label` renders inline `"policy"`/`"tcc"`/`"consent"`/`"portal"` (`io_bar.rs:488-495`), displayed in the tally (`:437-445`), yet not in `StringTable` — and `string_table_lint` can't catch it because `"x".to_owned()` isn't a denied call (`tests/host_state_and_boundary_gates.rs:764-794` only flags literals inside denied calls). The intent is documented elsewhere ("Data, not copy" per 05 §5: `keys.rs:21-28`, `i18n.rs:282-299`). Either add per-`DeniedBy` StrKeys or amend doc `:251` to allowlist enum-token data strings.

### Responsiveness

**R1 · Minor · FIX-IMPL — Narrow-tier badge-hiding priority order missing**
Doc `:115`: below 1024 px the I/O Bar hides badges in priority order "status text → sink secondary tag → camera driver suffix". Code: `io_bar.rs` takes no tier parameter and has no hiding logic; those badge types aren't rendered at all, so the rule is partly moot. The rail-collapse-to-28 px drawer toggle **is** aligned (`mod.rs:923-955`, incl. the 28×28 target).

### Other (undocumented behavior — scope creep check)

**E1 · NEITHER — Settings-load-failure notice toast (8 s)** (`mod.rs:700-717`; `i18n.rs:381-402`): not in ui-ux.md. Good behavior (failure never vanishes); document it.
**E2 · NEITHER — Add-Layer-failed notice toast (4 s)** (`mod.rs:694-699,1533-1540`; `i18n.rs:370-372`): not in ui-ux.md; same rationale.

No other undocumented behaviors found: every extra behavior traced (undo toast, copy feedback, re-probe, pickers on worker threads) maps to a doc line.

## Design-document quality (critique of `ui-ux.md`)

1. **CTA matrix is self-contradictory (§D1).** `:148` says "Always enabled — never a dead-end disabled button", yet `:157`/`:161` define states whose CTA is remediation-only. The impl resolved the tension as `Cta::None` → disabled button (S1), which is exactly what `:148` forbids. The doc must state what the button *does* in remediation-only states (e.g., always `▶ Start` that re-attempts).
2. **"N unsaved changes" is undefined (`:250`, §D2).** The impl counts undo-ring depth (`modals.rs:113-118`, `i18n.rs:377-379`) — i.e., edit operations, not fields or files. The doc never says what a "change" is; the prompt can read as misleading ("You have 3 unsaved changes" after one slider drag).
3. **The literal rule contradicts the data/copy split (`:251` vs 05 §5, §D3).** Blanket "zero inline user-facing string literals" collides with the documented `DeniedBy` "Data, not copy" intent (X1). The doc needs an explicit allowlist for enum-token strings or a derived-string rule.
4. **Live-region mandate exceeds the toolkit (`:150-161`, `:249`, §D4).** egui/AccessKit has no portable live-region API; the doc mandates announcements without naming a mechanism. Either specify the mechanism (platform-specific AccessKit integration) or mark the column aspirational.
5. **The 10 s auto-dismiss has no state-machine home (`:161/:176`, §D5).** `spec.md:343` covers `SinkRetryTimer` but no banner timer; ui-ux.md states the behavior without owning its lifecycle. S3 shows why that matters.
6. **Overflow story stops at 1024 px (`:115`, §D6).** Scrolling is mandated only below 1024 px, yet the 32-layer cap makes clipping inevitable above it (L1). The doc should specify rail/drawer overflow for every tier.
7. **Radius and hit-target rules have no enforcement hooks (`:73/:74`, §D7).** The 2 px tier presumes framed pills no panel draws (T2); the hit-target numbers are never mapped to a style token or test (A2).
8. **Internal shortcut inconsistency (`:121` vs `:186/:189`, §D8).** The canonical shortcut list omits `F2`/`Cmd+D` that the panel spec references (I2).
9. **Mock device name is arbitrary (`:140`, §D9).** "Mock Camera (Synthetic)" vs impl "GreenCam Mock Camera" — the doc should pin the exact string since it's user-facing copy.

## Strengths (verified aligned — do not re-review)

- **Tokens & type:** every hex matches the doc table; ratio-lock test (`theme.rs:352-392`); exact typography/spacing scales; UI scale steps 100/125/150/200% with keys + persistence (`mod.rs:462,1272-1274`, `window.rs:256,1741`).
- **Layout:** 4 tiers at exact breakpoints 1440/1280/1024 (`mod.rs:358-380`); fixed heights exact — I/O bar 48, viewport toolbar 28, diag bar 28, drawer 188; persisted rail defaults 280/300; drawer 3-columns ≥1440 / 3-tabs below (`diagnostics.rs:300-320`).
- **Shortcuts:** F6/Shift+F6 region cycling, Cmd+1..5 (5 toggles + diag focus), Cmd+Z/Shift+Z/Ctrl+Y, Cmd+S Default→Save As, Cmd+Shift+S/R, `\` hold-compare — all present (`mod.rs:1213-1276`).
- **Quit modal:** complete — N-prompt, Save & Quit / Discard & Quit / Cancel, focus trap, Escape = Cancel, backdrop = Cancel, clean-draft self-resolve, save-failure keeps modal open (`modals.rs` whole file).
- **Host-state UX:** 7-state tally glyphs/colors (`io_bar.rs:416-484`); retry countdown never announced; 2 s re-probe + focus-regain re-probe for NeedsSystemInstall (`window.rs:112,1131-1137`); dirty window title + AccessKit title; Preview-first sinks (`greencam-io/src/host.rs:248-256`); Start-while-Preview auto-switches to first vcam (`mod.rs:1463-1485`); loopback self-capture filter (`host.rs:115-123`); GPU two-phase banner + ≥2-trap "Re-enable (may crash again)" escalation; advisory once-per-install persisted; undo toast 4 s; `✓ Copied` 2 s feedback; rfd pickers on worker threads (`window.rs:1670-1684`); reserved `Set Up Virtual Camera…` slot exactly per `:173`.
- **Layer rail:** roving tabindex (1 tab stop), Shift+Space grab + Alt+arrows with "Moved X to position N of M" announcement, 2 px insertion bar, 2 px share-cost bar (`layer_stack.rs:917-939`), Bundled/Unverified + Details ▸, M6-disabled built-ins (never broken no-ops), empty-state starters, Measure Δ 30-frame A/B, 32-cap string, `▲ Foreground`/`▼ Background` anchors, full ⋯/right-click menus (all 7 items, `layer_stack.rs:1056-1118`), Delete/Enter handling (`:239-245`).
- **Inspector:** all six param micro-interactions except the deferred GIF piece; Aspect Lock; 16:9 mini-preview; alpha hidden for Tier-1 filters (`inspector.rs:454-458`); MatteEdge gated to PersonCutout; global view M6 badge + Reset All; Mask Quality 256/512 radios.
- **Viewport & diagnostics:** AccessKit well name via `widget_info`; placeholders; cadence pill/guides/compare; divergent-mirror caption; Heaviest-row + Disable; ≤4 Hz drawer fold; explicit truncation priority (`diagnostics.rs:159`); timestamp-source pill; `string_table_lint` with explicit id allowlists (`tests:764-794`).

## Recommended order of fixes

S1 (Critical) → S3, A2, L1, A1, S2 → the Minor cluster → doc revisions D1–D9 in one docs PR.

## Status

Recorded 2026-12-20. No implementation or design changes have been made from this review; every finding above **awaits lead approval** before action. Verdicts `FIX-IMPL` change the implementation; `REVISE-DESIGN` change [`ui-ux.md`](ui-ux.md); `BOTH` change each side per the finding's recommendation.