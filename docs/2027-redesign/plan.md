---
type: plan
summary: Dependency-ordered parallel implementation plan (16 atomic tasks across 5 waves) with disjoint file ownership, checkpoints, and exit gates for the 2027 Quiet Broadcast Desk UI redesign
status: drafting
date: 2027-01-01
---

# Implementation Plan: 2027 UI Redesign (`Quiet Broadcast Desk`)

**Specs:** [`spec.md`](spec.md) · [`ui-ux-2027-redesign.md`](ui-ux-2027-redesign.md) · [`../../DESIGN.md`](../../DESIGN.md) · **Process rules:** [`../../AGENTS.md`](../../AGENTS.md).

## 1. Overview

This plan decomposes the Option 1 (`egui 0.35` + 2.5D tactile widget kit + `greencam-io` native OS chrome/vibrancy) shared cross-platform UI redesign into **16 atomic S/M tasks** across **5 waves** (**Wave 0 → Wave A → Wave B → Wave C → Wave D**). **Wave 0 (Task 1)** freezes every shared type, preference field, `ThemePalette` contract, `StrKey`, `PanelIntent`, `AppEffect`, `greencam-io::shell` dispatch + platform stubs, flat `modals_*.rs` split, font/logo asset, and widget module stub on day one so **up to 5 parallel agents** can execute simultaneously in Waves A and B on **strictly disjoint files** with zero merge conflicts. Each task follows TDD (red → green → refactor under `ponytail`) and maps to one buildable, formatted Conventional Commit.

---

## 2. Dependency Graph & Parallel Execution Map

```text
Wave 0 (Sequential Contract Freeze — Coordinator)
└── Task 1: Contracts (`AppearanceMode` + Wire, `ThemePalette`/`ResolvedTheme` stub + legacy aliases,
            `StrKey`/`i18n`, `PanelIntent`/`AppEffect`, `IO_BAR_HEIGHT` dedup), `greencam-io::shell`
            full dispatch + platform no-op stubs, flat `modals_*.rs` split, static OFL fonts,
            transparent logo, `widgets/` stubs
     │
     ├──► Wave A (Up to 5 Parallel Agents — Strictly Disjoint Files)
     │     ├── Task 2:  `greencam-ui`: Dual Light/Dark `ThemePalette`, init-once fonts, WCAG tests (`theme.rs`)
     │     ├── Task 3:  `greencam-ui`: 2.5D tactile widget kit (`frontend/egui/widgets/*.rs`)
     │     ├── Task 4:  `greencam-io`: macOS fullsize titlebar, vibrancy, menus, NSMenu tray (`macos/{shell,tray}.rs`)
     │     ├── Task 5:  `greencam-io`: Windows 11 DWM Dark/Mica titlebar, a11y, tray (`windows/{shell,tray}.rs`)
     │     └── Task 6:  `greencam-io`: Linux portal appearance/motion & tray Looks (`linux/{shell,tray}.rs`)
     │           │
     │           ├── (after Tasks 2, 3) ──► Wave B (Up to 5 Parallel Agents — Disjoint Panels)
     │           │     ├── Task 7:  `panels/{io_bar.rs, host_banner.rs}` (3-zone 54pt toolbar, drag intent, soft banner/toasts)
     │           │     ├── Task 8:  `panels/layer_stack.rs` (Look pills, elevated layer cards, pill switches, reduce-motion)
     │           │     ├── Task 9:  `panels/viewport.rs` (pure-black 14pt stage, opaque 16pt margin, floating HUD pills)
     │           │     ├── Task 10: `panels/inspector.rs` (sunken tabs, 16pt cards, Cutout Edge, 5-tier AI Models)
     │           │     └── Task 11: `panels/diagnostics.rs` (+ `panels/tests.rs:975` BAR_HEIGHT=32) (32pt bar, 3-col drawer, Logs)
     │           │           │
     │           │           ├── (after Tasks 2, 3, 7–11) ──► Wave C (Up to 3 Parallel Agents)
     │           │           │     ├── Task 12: `panels/modals_plugins_giphy.rs` (Plugin Manager + GIPHY)
     │           │           │     ├── Task 13: `panels/{modals_models_setup.rs, modals.rs}` (Model Manager + System Setup + Quit)
     │           │           │     └── (after Tasks 4, 5, 6, 7–11) Task 14: `panels/mod.rs` + `window.rs` + `surface/presenter.rs`
     │           │           │           (StudioShell recalibration, PreMultiplied vibrancy, ThemeChanged, menus, titlebar drag)
     │           │           │           │
     │           │           │           └── (after Tasks 12, 13, 14) ──► Wave D (2 Parallel Agents)
     │           │           │                 ├── Task 15: Dual-polarity, a11y, responsive & boundary integration tests
     │           │           │                 └── Task 16: `ui_delta` / frame-budget benchmarks & 3-OS QA sign-off
```

### Parallel File-Ownership Rules (Zero Merge Conflicts)

* **Flat `modals.rs` split in Wave 0 (never a subdirectory):** `crates/greencam-ui/src/frontend/egui/panels/modals.rs` is 6,591 lines, and `string_table_lint` (`collect_panel_files` in `host_state_and_boundary_gates.rs`) scans `panels/*.rs` non-recursively. **Task 1** splits it into flat files `panels/modals_plugins_giphy.rs`, `panels/modals_models_setup.rs`, and thin `panels/modals.rs` (holding `quit_modal`, `system_setup_modal`, `CachedPluginIcon`, and re-exports) so **Tasks 12 and 13 run in parallel with zero overlap** while keeping `string_table_lint` active on every modal file.
* **No Wave A collisions on `shell.rs` or `theme.rs`:** Task 1 writes all `#[cfg(target_os)]` dispatch in `greencam-io/src/shell.rs` + no-op platform stubs (`macos/{shell,tray}.rs`, `windows/{shell,tray}.rs`, `linux/{mod,shell,tray}.rs`), and freezes `ThemePalette` / `ResolvedTheme` / `palette_for(ctx)` + legacy `pub const` aliases in `theme.rs`.
* **No Wave B collisions on `panels/tests.rs`:** Each Wave B panel task writes new unit tests inside its own `#[cfg(test)] mod tests`. Only Task 11 touches `panels/tests.rs` (updating line 975 `assert_eq!(BAR_HEIGHT, 32.0)`).
* **Coordinator responsibility between waves:** Run each Checkpoint's verification commands after merging/integrating a wave before dispatching the next wave.

---

## 3. Ordered Task Breakdown

### Wave 0 — Foundation Contract Freeze (Sequential)

#### Task 1: Freeze redesign contracts, `shell.rs` dispatch/stubs, `theme.rs` stub, flat `modals_*.rs` split & static assets

* **Commit prefix:** `feat(ui,io):`
* **Dependencies:** None
* **Estimated scope:** M (contract/asset files + pure mechanical split + empty stubs)
* **Description:**
  1. Enable `NSVisualEffectView`, `NSAppearance`, `NSWorkspace`, `NSColor` on already-locked `objc2-app-kit` and `Win32_Graphics_Dwm` on already-locked `windows` in `crates/greencam-io/Cargo.toml` (0 new crates, 0 `Cargo.lock` changes).
  2. Add `AppearanceMode { System, Light, Dark }` with `#[serde(default)]` to **both** `DeviceViewPrefs` and its internal `Deserialize` `Wire` struct in `crates/greencam-ui/src/app/persistence.rs` (keeping `SCHEMA_VERSION = 1`), and re-export from `app/mod.rs`.
  3. Add frozen `StrKey` variants and English copy in `app/{keys.rs,i18n.rs}` per [`spec.md`](spec.md) §2 TD-8, plus `AppEffect::{DragWindow, ToggleWindowZoom}` in `app/effect.rs` and `PanelIntent::{SetAppearanceMode, DragWindow, TitlebarDoubleClick}` in `panels/mod.rs`. Deduplicate `panels/mod.rs:695` `IO_BAR_HEIGHT` to import `io_bar::IO_BAR_HEIGHT`.
  4. Freeze `ThemePalette`, `ResolvedTheme`, `palette_for(ctx)` stub, and layout radius/padding constants in `crates/greencam-ui/src/frontend/egui/theme.rs`, preserving all existing `pub const` token aliases and `theme::apply(&ctx)` so all panels/windows/benches compile unchanged across Waves A–B.
  5. Freeze OS-blind types and **complete `#[cfg(target_os)]` dispatch** in `crates/greencam-io/src/shell.rs` (`SystemAppearance`, `SystemAccessibility`, `WindowChromeMetrics`, `ShellCommand`, `TrayQuickState`, `configure_window_attributes`, `apply_window_chrome`, `query_system_appearance`, `query_system_accessibility`, `install_studio_menus`, `TrayHandle::update_state(&self, &TrayQuickState)`); drop `Copy` on `TrayEvent` (adding `SelectLook(String)` and `ToggleOutput`) and update `linux/tray.rs` closures to clone; add no-op platform stubs in `macos/{shell,tray}.rs`, `windows/{shell,tray}.rs`, `linux/{shell,tray}.rs` (+ `pub mod shell;` in `linux/mod.rs`).
  6. Update `crates/greencam-ui/assets/icon-128x128.png` to transparent exterior corners (preserving dark webcam housing/iris), bundle static OFL-1.1 `Inter` (`Regular`, `Medium`, `SemiBold`) + `Source Code Pro` (`Medium`) under `crates/greencam-ui/assets/fonts/` with `OFL.txt`, create empty `frontend/egui/widgets/mod.rs` stubs, and mechanically split `panels/modals.rs` into flat files `panels/modals_plugins_giphy.rs`, `panels/modals_models_setup.rs`, and thin `panels/modals.rs` hub (keeping `CachedPluginIcon` and re-exports).
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-ui --no-default-features` compiles and passes (`AppearanceMode` round-trips through `Wire` in `settings.toml`).
  * [ ] `cargo check --workspace --all-features` passes with zero warnings.
  * [ ] `ui_boundary_scan`, `cfg_scan_only_greencam_io`, and `string_table_lint` (`host_state_and_boundary_gates`) pass.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features`
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates`
  * [ ] `cargo test -p greencam-ui --test host_state_and_boundary_gates`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-io/Cargo.toml`, `crates/greencam-io/src/shell.rs`, `crates/greencam-io/src/{macos,windows,linux}/{shell,tray}.rs` *(stubs)*, `crates/greencam-io/src/linux/mod.rs`, `crates/greencam-ui/assets/icon-128x128.png`, `crates/greencam-ui/assets/fonts/*`, `crates/greencam-ui/src/app/{mod.rs,keys.rs,i18n.rs,effect.rs,persistence.rs}`, `crates/greencam-ui/src/frontend/egui/theme.rs` *(contract stub)*, `crates/greencam-ui/src/frontend/egui/panels/{mod.rs,modals.rs,modals_plugins_giphy.rs,modals_models_setup.rs}`, `crates/greencam-ui/src/frontend/egui/widgets/mod.rs` *(stubs)*

#### Checkpoint 0: Foundation Frozen (after Task 1)
* [ ] All existing tests remain green under both default and `--no-default-features`
* [ ] Zero `Cargo.lock`, `shell.rs`, or contract churn remains for Waves A–D

---

### Wave A — Core Visual Engine & Native OS Shells (5 Parallel Agents)

#### Task 2: Dual-Polarity `ThemePalette`, Init-Once Multi-Weight Fonts & Dual WCAG Tests

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Task 1 *(parallel with Tasks 3, 4, 5, 6)*
* **Estimated scope:** M (1 file)
* **Description:** Implement the full theme engine in `crates/greencam-ui/src/frontend/egui/theme.rs` per [`spec.md`](spec.md) §2 TD-2 & TD-4 and [`../../DESIGN.md`](../../DESIGN.md) §3–§4:
  * Populate `ThemePalette::light()` (Quiet Broadcast Desk Daylight) and `ThemePalette::dark()` (Soft Smoked Glass Dark) with `reduce_transparency` and `reduce_motion` resolution helpers (`palette_for(ctx)`).
  * Cache `(SystemAppearance, SystemAccessibility)` + `ResolvedTheme` in `ctx.data_mut` (`insert_temp`), rebuilding `egui::Visuals` only on state change (zero per-frame rebuild overhead in `ui_delta`).
  * Register bundled static OFL `Inter` (`Regular`, `Medium`, `SemiBold`) + `Source Code Pro` (`Medium`) **prepended** onto `FontDefinitions::default()` (preserving `epaint_default_fonts` glyph fallbacks), called **once** at init (`install_fonts(ctx)`), raise `caption_font()` from `11.5` to `12.0 px`, and expose `semibold_font()`, `medium_font()`, `body_font()`, `caption_font()`, `mono_font()`.
  * Keep legacy `pub const` aliases + `theme::apply(&ctx)` intact until Task 14 cleans them up.
  * Extend WCAG 2.1 AA unit tests to verify every text (`≥ 4.5:1`) and UI-border (`≥ 3.0:1`) pair in **both** Light and Dark palettes.
* **Acceptance criteria:**
  * [ ] Both `ThemePalette::light()` and `ThemePalette::dark()` pass all WCAG 2.1 AA contrast assertions.
  * [ ] `apply_theme(ctx, appearance, a11y)` switches visuals cleanly without mutating `pixels_per_point` and skips redundant rebuilds when unchanged.
  * [ ] `panels/tests.rs` `has_glyph` check passes on all non-ASCII `StringTable` glyphs across `1.0 / 1.25 / 1.5 / 2.0` scales.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::theme`
  * [ ] `cargo clippy -p greencam-ui --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/theme.rs`

#### Task 3: Build Reusable 2.5D Tactile Widget Kit (`frontend/egui/widgets/`)

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 4, 5, 6 — compiles directly against `ThemePalette` / `ResolvedTheme` / layout constants frozen in Task 1)*
* **Estimated scope:** M (8 small files in `widgets/`)
* **Description:** Implement the zero-extra-pass 2.5D widget primitives in `crates/greencam-ui/src/frontend/egui/widgets/` per [`spec.md`](spec.md) §2 TD-3:
  * `gradient.rs`: `paint_rounded_vertical_gradient(painter, rect, radius, top, bottom)` emitting a premultiplied vertex-colored `epaint::Mesh` with a **1-physical-px `Color32::TRANSPARENT` outer AA feather skirt** (fast-pathing `top == bottom` to `painter.rect_filled(...)`) + top inner specular catchlight arc + translucent outer rim + `epaint::Shadow` helper.
  * `button.rs`: `tactile_button` (`Primary`, `Secondary`, `Warning`, `IconOnly`, `PillWithIcon`), enforcing `≥ 28×28 pt` hit rect, `14×8 pt` label padding, and tactile depressed press offset.
  * `toggle.rs`: `pill_toggle` (`38×22 pt` capsule track, `18 pt` elevated 2.5D circular knob, smooth ease-out slide snapping instantaneously when `reduce_motion` is true).
  * `tabs.rs`: `segmented_tabs` (sunken track + floating 2.5D active thumb, full keyboard arrow/Tab navigation & AccessKit tab semantics).
  * `slider.rs`: `tactile_slider` (sunken `6 pt` track, Fresh Pine active fill, `18 pt` 2.5D circular thumb, sunken mono value pill, full `I5` keyboard editing `←/→/PgUp/PgDn/Home/End`, double-click manifest reset, `Shift` `0.1×` fine step, 2 s inline clamp hint, drag-boundary commit).
  * `card.rs` & `sheet.rs`: `elevated_card` (`12 pt` radius, `16 pt` padding), `sunken_well`, `sheet_frame` (`14 pt` frosted sheet over scrim), `pill_dropdown`.
* **Acceptance criteria:**
  * [ ] Unit tests verify zero panics, 1-px AA skirt vertex generation, `top == bottom` fast path, `≥ 28×28 pt` hit targets across scales `1.0 / 1.25 / 1.5 / 2.0`, `I5` slider keyboard/clamp semantics, and `reduce_motion` instant toggle snap.
  * [ ] Zero per-frame texture/pipeline creation; zero inline string literals.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::widgets`
  * [ ] `cargo clippy -p greencam-ui --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/widgets/{mod.rs,gradient.rs,button.rs,toggle.rs,tabs.rs,slider.rs,card.rs,sheet.rs}`

#### Task 4: macOS Native Chrome, Vibrancy, Expanded Menu Bar & `NSMenu` Tray

* **Commit prefix:** `feat(io):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 3, 5, 6 — `shell.rs` dispatch already wired in Task 1)*
* **Estimated scope:** M (2 files)
* **Description:** Implement the macOS side of [`spec.md`](spec.md) §2 TD-5 in `crates/greencam-io/src/macos/{shell.rs,tray.rs}`:
  * `configure_window_attributes`: apply `with_titlebar_transparent(true)`, `with_fullsize_content_view(true)`, `with_title_hidden(true)`, and `with_transparent(!reduce_transparency)`.
  * `apply_window_chrome`: sync `window.set_transparent(!reduce_transparency)` and insert `NSVisualEffectView` into `contentView.superview()` (`NSThemeFrame`) with `NSWindowOrderingMode::Below` relative to `contentView` (never replacing `contentView` or adding as a child of `WinitView`), returning `titlebar_leading_inset_pts = 78.0`, `supports_vibrancy = !reduce_transparency`.
  * Query `NSApp.effectiveAppearance` (`Light`/`Dark`) and `NSWorkspace` `accessibilityDisplayShouldReduceTransparency` / `accessibilityDisplayShouldReduceMotion`.
  * Expand the native macOS menu bar (`GreenCam OSS`, `File`, `Edit`, `View`, `Layer`, `Output`, `Window`, `Help`) keeping `Quit` as the sole `sel!(performClose:)` item in submenu 0 so `bind_quit_target` preserves popup-safe `Cmd+W` and `Cmd+Q`.
  * Upgrade `macos/tray.rs` (`NSMenu` on `NSStatusItem`) to show live status tally, Start/Stop Output toggle, and Quick Look radio items from `TrayQuickState`.
* **Acceptance criteria:**
  * [ ] All macOS unit tests pass (`off-main-thread` safety, `Cmd+W`/`Cmd+Q` selector guarantees, menu spec tests).
  * [ ] Every `unsafe` block carries a `// SAFETY:` comment and `catch_unwind` guards the facade boundary.
* **Verification:**
  * [ ] `cargo test -p greencam-io --all-features`
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates`
* **Files touched:** `crates/greencam-io/src/macos/shell.rs`, `crates/greencam-io/src/macos/tray.rs`

#### Task 5: Windows 11 DWM Dark/Mica Titlebar, Appearance/Accessibility Queries & Tray

* **Commit prefix:** `feat(io):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 3, 4, 6 — `shell.rs` dispatch already wired in Task 1)*
* **Estimated scope:** S (2 files)
* **Description:** Implement Windows 11 shell hooks in `crates/greencam-io/src/windows/{shell.rs,tray.rs}` per [`spec.md`](spec.md) §2 TD-5:
  * Apply `DwmSetWindowAttribute` for `DWMWA_USE_IMMERSIVE_DARK_MODE` (`20`) and `DWMWA_SYSTEMBACKDROP_TYPE` (`38`, `DWMSBT_MAINWINDOW` when `!reduce_transparency`, `DWMSBT_NONE` otherwise) to style the native titlebar/frame, gracefully no-oping on pre-Windows 11 builds, and return `titlebar_leading_inset_pts = 0.0`, `supports_vibrancy = false` (matching DXGI `WndHandle` opaque swapchain).
  * Query `HKCU\...\Personalize\AppsUseLightTheme`, `EnableTransparency`, and `SPI_GETCLIENTAREAANIMATION` for `SystemAppearance` & `SystemAccessibility`; add Quick Look / Toggle Output menu entries to `windows/tray.rs`.
* **Acceptance criteria:**
  * [ ] Pure parsing helpers and tray menu specs pass unit tests on all hosts; Windows DWM calls compile cleanly and carry `// SAFETY:` comments.
* **Verification:**
  * [ ] `cargo test -p greencam-io --all-features`
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates`
* **Files touched:** `crates/greencam-io/src/windows/shell.rs`, `crates/greencam-io/src/windows/tray.rs`

#### Task 6: Linux Portal Appearance/Motion Probe & Tray Quick-Look Parity

* **Commit prefix:** `feat(io):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 3, 4, 5 — `shell.rs` dispatch and `linux/mod.rs` already wired in Task 1)*
* **Estimated scope:** S (2 files)
* **Description:** Implement `crates/greencam-io/src/linux/shell.rs` and update `crates/greencam-io/src/linux/tray.rs` per [`spec.md`](spec.md) §2 TD-5:
  * Query `org.freedesktop.portal.Settings` (`color-scheme` and `enable-animations`) best-effort without blocking startup (fallback `Light`, animations enabled, `supports_vibrancy = false`, `titlebar_leading_inset_pts = 0.0`).
  * Extend `linux/tray.rs` (`ksni`) to surface Quick Look items and Toggle Output from `TrayQuickState`.
* **Acceptance criteria:**
  * [ ] Portal response parser and tray menu spec tests pass headless on Linux without a live D-Bus session.
* **Verification:**
  * [ ] `cargo test -p greencam-io --all-features`
  * [ ] `cargo clippy -p greencam-io --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-io/src/linux/shell.rs`, `crates/greencam-io/src/linux/tray.rs`

#### Checkpoint A: Core Visual Engine & OS Shells Ready (after Tasks 2–6)
* [ ] `ThemePalette` (Light/Dark WCAG AA), 2.5D widget kit, and all 3 OS shell modules compile and pass unit tests
* [ ] `cfg_scan_only_greencam_io` and `ui_boundary_scan` pass

---

### Wave B — Panel Revamp (5 Parallel Agents, Strictly Disjoint Panels)

#### Task 7: Revamp Unified 3-Zone `54 pt` Toolbar (`io_bar.rs`) & Soft Remediation/Toasts (`host_banner.rs`)

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 2, 3 *(parallel with Tasks 8, 9, 10, 11)*
* **Estimated scope:** M (2 files)
* **Description:**
  1. `io_bar.rs`: Implement the 3-zone `54 pt` Quiet Broadcast Desk unified toolbar matching `01-main-studio-light.png`:
     * Left: `titlebar_leading_inset_pts` spacer + `28×28` transparent GreenCam logo + wordmark (auto-hides `< 1180 pt`).
     * Center: grouped 2.5D `Camera → Output` signal capsule + circular `⚙` settings popover button (popover rebuilt with sunken segmented `360p | 720p | 1080p`, `Fit | Fill`, `100%–200%`, `Appearance: System | Light | Dark`, and `pill_toggle` Mirror switches).
     * Right: 2.5D `Models` & `Plugins` quick pills + `⋯` overflow pill (`Help`, `Doctor…`) + sunken 7-state Status Tally pill + retry countdown + 2.5D primary CTA capsule (`Start` / `Stop` / `Stop retrying` / `Starting…`).
     * Emit `PanelIntent::DragWindow` on primary pointer-down and `PanelIntent::TitlebarDoubleClick` on double-click strictly on empty toolbar dead-space — never on interactive pills.
  2. `host_banner.rs`: Restyle inline remediation sub-row (`Camera:` / `Output:`) and 2-phase `GpuDeviceLost` banner as soft rounded non-modal cards; remove faux-bold `+0.6 px` overpaint in `update_row` (using real `semibold_font()`); restyle bottom-right `toast_overlay` cards as elevated 2.5D cards.
* **Acceptance criteria:**
  * [ ] All existing `io_bar` and `host_banner` tests plus new `#[cfg(test)]` tests for dead-space drag vs pill clicks pass across Light & Dark × `1024×768`/`1440×900` × scales `1.0/1.5/2.0`.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::panels::io_bar`
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::panels::host_banner`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/io_bar.rs`, `crates/greencam-ui/src/frontend/egui/panels/host_banner.rs`

#### Task 8: Revamp Layers & Look Rail (`layer_stack.rs`)

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 2, 3 *(parallel with Tasks 7, 9, 10, 11)*
* **Estimated scope:** S (1 file)
* **Description:** Update `crates/greencam-ui/src/frontend/egui/panels/layer_stack.rs` to match `01-main-studio-light.png` and `02-main-studio-dark-diagnostics.png`:
  * Look header: rounded 2.5D Look selector pill (with amber unsaved dot when dirty), tactile `Save` pill, and circular `⋯` Look actions pill.
  * Stack row: `N layers (M on)` + 2.5D `+ Add Layer` pill.
  * Elevated `12 pt`-radius layer cards (`12 pt` padding, drag grip, icon/monogram chip, `pill_toggle` switch replacing checkbox, `#N Name`, `⋯` menu, tabular `ms` badge, smooth bottom share-of-total cost bar; selected card uses `ACCENT_SIGNAL` border + `BG_SURFACE_ACTIVE` fill).
  * Sunken footer pill showing `Σ layers X.X ms` and active AI EP.
  * Respect `reduce_motion` in `step_animated_y` (snap directly to `target` in 1 frame).
* **Acceptance criteria:**
  * [ ] Animated drag-and-drop, roving tabindex, WAI-ARIA `Shift+Space` reorder, inline rename, and `reduce_motion` instant snap all pass unit tests in `layer_stack.rs`.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::panels::layer_stack`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/layer_stack.rs`

#### Task 9: Revamp Recessed Pure-Black Live Viewport Stage (`viewport.rs`)

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 2, 3 *(parallel with Tasks 7, 8, 10, 11)*
* **Estimated scope:** S (1 file)
* **Description:** Update `crates/greencam-ui/src/frontend/egui/panels/viewport.rs` to match `01-main-studio-light.png`:
  * Explicitly paint `palette.bg_window` across `outer_rect` behind `container_rect` (so translucent main-window clears never bleed through the `16 pt` stage margin), pass `palette.bg_window` to `paint_rounded_corner_cutouts`, and bump `VIEWPORT_CORNER_RADIUS` to `14.0` with solid `#000000` interior and subtle hairline rim.
  * Replace the flat dark top strip with floating dark translucent pill capsules (`bg-video-stage-hud`) tucked cleanly inside the top of the black container: left `fps · ms · res` mono pill, right `Guides` pill + `Compare (\)` pill.
  * Preserve exact zero-copy `TextureId::User` blit, balanced letterbox centering, mirror truth table (`display_mirrored`), interactive gizmos (`8×8` handles with `28×28` hit targets), and non-overlapping bottom divergent-mirror caption.
* **Acceptance criteria:**
  * [ ] All 4 rounded corners, opaque `16 pt` margin, letterbox balance (`≤ 1` physical px), mirror truth table, and gizmo drag/nudge tests pass in both Light and Dark modes.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::panels::viewport`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/viewport.rs`

#### Task 10: Revamp Dual-Tab Right Rail (`inspector.rs`)

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 2, 3 *(parallel with Tasks 7, 8, 9, 11)*
* **Estimated scope:** M (1 file)
* **Description:** Update `crates/greencam-ui/src/frontend/egui/panels/inspector.rs` to match `01-main-studio-light.png` and `02-main-studio-dark-diagnostics.png`:
  * Replace tab row with `segmented_tabs` (`Inspector | AI Models`) + amber attention indicator.
  * Group Inspector controls into generously padded (`16 pt`) `elevated_card` sections: (1) Layer common card (`Enabled` `pill_toggle`, `tactile_slider` Layer opacity, sunken `All | BG | FG` segmented control, `▸ Advanced`), (2) Manifest params card (2.5D `Search GIF` & `Choose File…` pills, sunken Choice/Fit segments, `tactile_slider` params, Color, `Vec2Rect` + 16:9 mini-preview), and (3) `Cutout Edge` card (`Feather radius`, `Threshold`, `Smooth` with sunken mono pills — generous padding, zero text near borders).
  * Restyle `AI Models` tab with elevated 5-tier cards (`Best Quality` BEN3, `Balanced` RVM, `Fast` PP-MattingV2, `Low-Tier` PP-HumanSegV2, `Custom .onnx`) each carrying strictly ONE 2.5D pill CTA (`Activate` / `Disable` / `Setup`).
* **Acceptance criteria:**
  * [ ] All existing `inspector` tests (`ux11_*`, `ux14_slider_*`, boundary-only emission, zero `plugin_id` hardcoding) pass unchanged.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::panels::inspector`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/inspector.rs`

#### Task 11: Revamp Diagnostics Strip, 3-Column Drawer & Log View (`diagnostics.rs`)

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 2, 3 *(parallel with Tasks 7, 8, 9, 10)*
* **Estimated scope:** S (2 files)
* **Description:** Update `crates/greencam-ui/src/frontend/egui/panels/diagnostics.rs` (and `panels/tests.rs:975`) to match `01-main-studio-light.png` and `02-main-studio-dark-diagnostics.png`:
  * Upgrade collapsed strip to `BAR_HEIGHT = 32.0` (updating `assert_eq!(BAR_HEIGHT, 32.0)` in `panels/tests.rs:975`) with airy spacing, soft tinted `Performance OK · X.X / 11.5 ms` capsule pill, and circular 2.5D expand/collapse chevron (`≥ 28×28` hit rect).
  * Restyle expanded 3-column (`≥ 1440 pt`) / tabbed (`< 1440 pt`) drawer using elevated `Timing`, `Engine`, and `Plugins` section cards and sunken `Logs` bar (`Disable | Enable` segmented track + pill filter toggles + sunken monospace log well).
* **Acceptance criteria:**
  * [ ] Truncation priority, clickable `Over` gate pill + heaviest-layer `[Disable]`, 3-col vs tabbed breakpoint, `diagnostics_bar_dimensions_are_frozen`, and opt-in zero-collection Logs tests pass.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::panels::diagnostics`
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::panels::tests::diagnostics_`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/diagnostics.rs`, `crates/greencam-ui/src/frontend/egui/panels/tests.rs` *(line 975 only)*

#### Checkpoint B: All 5 Studio Panels Revamped (after Tasks 7–11)
* [ ] All panel unit tests pass in both Light and Dark modes across `1024×768` and `1440×900`

---

### Wave C — Native Sheets & Shell Integration (3 Parallel Agents)

#### Task 12: Restyle Plugin Manager & GIPHY Search Sheets (`modals_plugins_giphy.rs`)

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 2, 3, 7–11 *(parallel with Tasks 13, 14)*
* **Estimated scope:** M (1 flat file)
* **Description:** Restyle Plugin Manager and GIPHY Search sheets in `crates/greencam-ui/src/frontend/egui/panels/modals_plugins_giphy.rs` using `sheet_frame`, `segmented_tabs`, `elevated_card`, `sunken_well`, and `tactile_button` to match `03-sheets-plugin-giphy.png`:
  * Plugin Manager: sunken `Marketplace | GitHub | Installed (N)` tab track, sunken search field + 2.5D `[Check Updates]`, elevated plugin rows with `40×40` chips, tier/Bundled pills, and Fresh Pine 2.5D `[+ Add Layer]` capsules. Preserve Escape precedence ladder and background job status strip.
  * GIPHY Search: sunken `GIFs | Stickers | Downloaded` tabs, sunken search input + Fresh Pine `[Search]` capsule, 5-column rounded thumbnail grid, elevated `Downloaded` delete-mode bar, `Powered by GIPHY` footer.
* **Acceptance criteria:**
  * [ ] All existing Plugin Manager (Escape precedence, risk-ack, hot-uninstall, background badge) and GIPHY (pagination, local delete) tests pass.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --test plugin_manager_hot_uninstall_active_layer`
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::panels::modals`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/modals_plugins_giphy.rs`

#### Task 13: Restyle AI Model Manager, System Setup & Unsaved-Look Quit Sheets (`modals_models_setup.rs`, `modals.rs`)

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 2, 3, 7–11 *(parallel with Tasks 12, 14)*
* **Estimated scope:** M (2 flat files)
* **Description:** Restyle AI Model Manager, System Setup, and Unsaved-Look Quit sheets in `crates/greencam-ui/src/frontend/egui/panels/{modals_models_setup.rs, modals.rs}` to match `04-sheets-models-onboarding.png`:
  * AI Model Manager: sunken tier tabs (`Best Quality | Balanced | Fast | Low-Tier | Custom .onnx`), `16 pt`-padded model detail card, sunken Fresh Pine progress bar, sunken monospace Activity Log + 2.5D `[Copy]`, and strictly zero-download `RVM (GPL-3.0)` manual import flow.
  * System Setup sheet: `sheet_frame`, elevated step/status cards, sunken command chip + 2.5D `[Copy]` / `[Check again]`.
  * Quit sheet: `sheet_frame`, 2.5D `[Save & Quit]` / `[Discard & Quit]` / `[Cancel]` preserving W3C APG initial focus and `Default` Save As gating.
* **Acceptance criteria:**
  * [ ] All existing Model Manager, Quit modal (frame-1 Escape, focus return, failed-save retention), and System Setup tests pass.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --lib frontend::egui::panels::modals`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/modals_models_setup.rs`, `crates/greencam-ui/src/frontend/egui/panels/modals.rs`

#### Task 14: Wire `StudioShell`, `PreMultiplied` Vibrancy, `ThemeChanged`, Native Menus & Titlebar Drag

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 4, 5, 6, 7–11 *(parallel with Tasks 12, 13)*
* **Estimated scope:** M (3 files)
* **Description:** Integrate the revamped panels and OS shells in `crates/greencam-ui/src/frontend/egui/{panels/mod.rs, window.rs}` and `crates/greencam-ui/src/surface/presenter.rs`:
  * Update `StudioShell` layout constants (`BAR_HEIGHT = 32.0`, wide/standard/compact rail widths) and recalibrate `LAYERS_CHROME_H` / `LAYER_ROW_H` / `LAYERS_EMPTY_H` so compact splitting and `plan_window_fit` window-lock geometry stay exact. Remove temporary legacy `theme::BG_*` / `theme::apply` aliases once all callers are migrated.
  * Call `shell::configure_window_attributes(attrs, a11y.reduce_transparency)` at **both** main-window creation sites (`window.rs:1488` `Studio::startup` and `window.rs:2921` `Studio::recreate_main_window`), never on `PreviewWindow` (`window.rs:3042`) or `TrayToast` (`window.rs:1294`).
  * Parameterize `PreviewPresenter` (`presenter.rs`) with `prefer_translucent: bool`, selecting **only** `CompositeAlphaMode::PreMultiplied` when `prefer_translucent` is true (never `PostMultiplied`), falling back to `Opaque`. Clear the main Studio swapchain to `wgpu::Color::TRANSPARENT` when translucent compositing is active.
  * Call `theme::install_fonts(&ctx)` once at init; query `apply_window_chrome`, `query_system_appearance`, and `query_system_accessibility` on startup, `WindowEvent::ThemeChanged(_)`, and window focus regain.
  * Dispatch `SetAppearanceMode`, `DragWindow` / `ToggleWindowZoom` (synchronously on pointer-press tick so macOS `NSApp.currentEvent` stays valid), `ShellCommand` menu actions, and `TrayEvent::SelectLook` / `ToggleOutput` + `TrayHandle::update_state`.
* **Acceptance criteria:**
  * [ ] `tests/preview_window.rs`, `tests/combined_presenter.rs`, `tests/composable_layer_reorder_save_revert.rs`, and compact splitter/window-fit tests pass.
  * [ ] Zero `#[cfg(target_os)]` in `greencam-ui`; `ui_boundary_scan` passes.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --test combined_presenter`
  * [ ] `cargo test -p greencam-ui --test preview_window`
  * [ ] `cargo test -p greencam-ui --test composable_layer_reorder_save_revert`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/panels/mod.rs`, `crates/greencam-ui/src/frontend/egui/window.rs`, `crates/greencam-ui/src/surface/presenter.rs`

#### Checkpoint C: Full Application Integrated (after Tasks 12–14)
* [ ] Application builds and launches cleanly in Light Mode, Dark Mode, Reduce Transparency, and Reduce Motion
* [ ] All existing `crates/greencam-ui/tests/*` integration tests pass

---

### Wave D — Verification, Benchmarks & Cross-Platform QA (2 Parallel Agents)

#### Task 15: Comprehensive Redesign Gate & Matrix Integration Tests

* **Commit prefix:** `test(ui):`
* **Dependencies:** Tasks 12, 13, 14 *(parallel with Task 16)*
* **Estimated scope:** S (1 new test file)
* **Description:** Add `crates/greencam-ui/tests/redesign_2027_gates.rs` verifying:
  * Full headless render matrix across `(Light, Dark) × (Normal, ReduceTransparency, ReduceMotion) × (1024×768, 1280×800, 1440×900) × (1.0, 1.5, 2.0)` with zero panics, zero clipped bottom stats bar, opaque `16 pt` viewport margin, and balanced pure-black stage letterbox.
  * `AppearanceMode::System / Light / Dark` persistence round-trip (`Wire` compat) and live theme switch.
  * `PreMultiplied`-only translucent surface selection and `Opaque` fallback on mock `SurfaceCapabilities`.
* **Acceptance criteria:**
  * [ ] All matrix permutations pass deterministically headless under `cargo test -p greencam-ui --test redesign_2027_gates`.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --test redesign_2027_gates`
* **Files touched:** `crates/greencam-ui/tests/redesign_2027_gates.rs`

#### Task 16: Frame-Time Benchmarks, Allocation Audit & 3-OS Hardware QA Sign-Off

* **Commit prefix:** `chore(ui):`
* **Dependencies:** Tasks 12, 13, 14 *(parallel with Task 15)*
* **Estimated scope:** S (bench run + `docs/2027-redesign/results.md`)
* **Description:**
  1. Run `cargo bench -p greencam-ui --bench ui_delta` before and after the redesign; record median and p95 `UI CPU delta` plus total active frame time (`p95 ≤ 11.5 ms`) and verify `render_loop_alloc` stays at zero steady-state allocations.
  2. Run full verification gates (`cargo fmt`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `cargo test -p greencam-ui --no-default-features`, `python3 scripts/test-launcher.py`, `python3 scripts/check-docs.py --strict`, `rayloc scan --staged`).
  3. Record benchmark numbers and macOS / Windows 11 / Linux manual QA checklist outcomes in `docs/2027-redesign/results.md` (with proper `docs/README.md` metadata block).
* **Acceptance criteria:**
  * [ ] Measured before/after median and p95 numbers are recorded; no stage exceeds §5 budget (`p95 ≤ 11.5 ms`).
  * [ ] All local gates exit 0.
* **Verification:**
  * [ ] `cargo bench -p greencam-ui --bench ui_delta`
  * [ ] `cargo fmt --all -- --check && cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `python3 scripts/check-docs.py --strict`
* **Files touched:** `docs/2027-redesign/results.md`

#### Checkpoint D: Exit Gate (after Tasks 15–16)
* [ ] All 16 tasks green across macOS, Windows 11, and Linux
* [ ] Before/after benchmark numbers recorded and within `p95 ≤ 11.5 ms`
* [ ] Visual parity verified against `docs/2027-redesign/references/00..05*.png`

---

## 4. Risks & Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| Rounded-rect 2.5D gradient mesh tessellation adds UI CPU delta | Med | Fast-path `top == bottom` to `rect_filled`, keep corner segments low (6–8), cache `ResolvedTheme` in `ctx.data_mut`, and benchmark `ui_delta` before/after in Task 16. |
| Premultiplied alpha mismatch or opaque DXGI swapchain causes visual artifacts | High | Select **only** `CompositeAlphaMode::PreMultiplied` (never `PostMultiplied`); return `supports_vibrancy = false` on Windows `WndHandle` and Linux; paint `palette.bg_window` behind `viewport.rs`'s `16 pt` margin. |
| `winit 0.30` macOS `contentView` replacement causes UB or occludes Metal | High | Set `with_titlebar_transparent` / `with_fullsize_content_view` / `with_transparent` via `configure_window_attributes` pre-creation; insert `NSVisualEffectView` in `contentView.superview()` (`Below` `contentView`), never replacing `contentView`. |
| macOS `fullsize_content_view` drag region conflicts with toolbar pills or stale `currentEvent` | High | Only empty toolbar dead-space emits `PanelIntent::DragWindow`, dispatched synchronously on the pointer-press tick in `window.rs`; interactive pills sit inside standard `Sense::click()` bounds. |
| `modals.rs` merge conflict or `string_table_lint` bypass during Wave C | Med | Split `modals.rs` into flat `panels/modals_*.rs` sibling files (never a subdirectory) in Wave 0 Task 1 so `string_table_lint` scans every file and Tasks 12–13 stay disjoint. |
| Recalibrated rail heights break `viewport-window-lock` or `ux07` compact splitter tests | Med | Deduplicate `IO_BAR_HEIGHT` in Wave 0, update `panels/tests.rs:975` in Task 11, and recalibrate `LAYERS_CHROME_H` / `LAYER_ROW_H` / `LAYERS_EMPTY_H` in Task 14 against headless measurements. |
