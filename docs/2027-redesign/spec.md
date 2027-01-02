---
type: spec
summary: Implementation specification and technical decisions (TD-1 to TD-8) for implementing the 2027 Quiet Broadcast Desk UI redesign on egui 0.35 + wgpu 31 + greencam-io across macOS, Windows, and Linux
status: drafting
date: 2027-01-01
---

# Spec: 2027 UI Redesign (`Quiet Broadcast Desk` on `egui 0.35`)

**Upstream authorities:** [`../../DESIGN.md`](../../DESIGN.md) (tokens & 2.5D visual contract) ·
[`references/00-design-system.png`](references/00-design-system.png) (visual design system sheet) ·
[`ui-ux-2027-redesign.md`](ui-ux-2027-redesign.md) (UX flows & visual references) ·
[`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) §3, §5, §8, §9, §10 ·
[`../modules/m5-desktop-ui/spec.md`](../modules/m5-desktop-ui/spec.md) ·
[`../modules/m8-for-macos/spec.md`](../modules/m8-for-macos/spec.md) ·
[`../modules/m10-macos-preview-window/design.md`](../modules/m10-macos-preview-window/design.md) ·
[`../../AGENTS.md`](../../AGENTS.md).
**Companion plan:** [`plan.md`](plan.md) (16 atomic tasks across 5 parallel waves).

---

## 1. Objective, Scope & Hard Invariants

### Objective

Implement the approved **Quiet Broadcast Desk** shared cross-platform UI redesign across **macOS**, **Windows 11**, and **Linux** by upgrading the existing `egui 0.35` frontend and `greencam-io` desktop-shell facade while keeping **100% of existing features** intact.

### Hard Invariants (Must Not Regress)

1. **Performance & GPU budget (`AM-11`, `AM-29`, `AGENTS.md`):**
   * Total active frame time `p95 ≤ 11.5 ms`; `UI CPU delta` stays within the M5 baseline (measured before and after with `cargo bench`).
   * **≤ 2 GPU submits per frame** (1 engine submit + at most 1 combined UI/M10-popup submit).
   * Zero per-frame heap allocations in the render/compositor hot path; zero whole-frame CPU frame copies; zero per-frame `wgpu` pipeline/bind-group/texture creation; rebuild `egui::Visuals` only when `(polarity, reduce_transparency, reduce_motion)` changes.
2. **Crate & OS boundaries (`9.7-4`, `ui_boundary_scan`):**
   * `crates/greencam-ui/src/{app,surface}/` imports **zero** `egui`, `egui_winit`, `winit`, or `rfd` types (`cargo test -p greencam-ui --no-default-features` must pass).
   * **Zero** `#[cfg(target_os)]` anywhere outside `crates/greencam-io/` (`cfg_scan_only_greencam_io` must pass).
   * `unsafe_code = "forbid"` remains enforced on `greencam-ui`; `unsafe` OS calls stay confined inside `crates/greencam-io/src/{macos,windows,linux}/` with `// SAFETY:` comments and `catch_unwind` across FFI boundaries.
3. **Dependencies & licensing (`AGENTS.md`):**
   * Zero GPL/AGPL dependencies; workspace stays Apache-2.0 with MSRV `1.92` and single locked `wgpu 31.0.1`.
   * **Zero new Rust crates required:** all platform bindings (`objc2 0.6`, `objc2-app-kit 0.3`, `windows 0.62`, `winit 0.30`, `egui 0.35`) are already locked in `Cargo.lock`.
4. **Pure presentation & i18n (`string_table_lint`):**
   * Panels in `crates/greencam-ui/src/frontend/egui/panels/*.rs` (flat files — `collect_panel_files` scans `panels/` non-recursively) emit only `UiCommand` / `PanelIntent` / panel action enums, perform zero `std::fs` or pipeline calls, and contain zero inline user-facing string literals (all copy via `StrKey` / `StringTable`).

### Out of Scope

* Rewriting `greencam-ui` in `iced`, `gpui`, `Slint`, `Tauri`, or `SwiftUI` (see [`ui-ux-2027-redesign.md`](ui-ux-2027-redesign.md) §9).
* Store-specific distribution packaging, edition gating, or the M10b Swift/ObjC `CMIOExtension` binary target (handled separately from this shared cross-platform UI redesign).
* Adding new video/AI/plugin capabilities beyond existing feature parity.

---

## 2. Technical Decisions (TD-1 – TD-8)

### TD-1: Keep `egui 0.35` + `EguiWgpu31Renderer` on Locked `wgpu 31.0.1`

* **Decision:** Retain `egui 0.35`, `egui-winit 0.35`, `winit 0.30`, and the in-house safe-Rust [`EguiWgpu31Renderer`](../../crates/greencam-ui/src/frontend/egui/renderer.rs) rather than adopting a second GUI framework.
* **Rationale:** Every alternative (`iced`, `gpui`, `Tauri v2`, `Slint`) either breaks shared `wgpu 31.0.1` zero-copy `PreviewSlot` ownership, violates `AM-29` (`≤ 2` submits/frame), adds 3-OS unsafe HAL texture bridging, conflicts with Apache-2.0 licensing, or requires an 18k-LOC frontend rewrite.

### TD-2: Dual-Polarity `ThemePalette` + `AppearanceMode` Preference

* **Decision:** Add a dual-polarity `ThemePalette` struct in [`theme.rs`](../../crates/greencam-ui/src/frontend/egui/theme.rs) instantiated as `ThemePalette::light()` (Quiet Broadcast Desk Daylight) and `ThemePalette::dark()` (Soft Smoked Glass Dark), paired with `ResolvedTheme { palette: ThemePalette, accessibility: SystemAccessibility }`.
* **Wave 0 Freeze & Transitional Aliases:** Freeze the `ThemePalette` and `ResolvedTheme` struct definitions, `palette_for(ctx)` accessor stub, and layout radius/padding constants in Wave 0 (Task 1) while keeping legacy `pub const` token aliases and `theme::apply(&ctx)` intact until Wave C Task 14 finishes migrating all callers.
* **Zero Per-Frame Visual Rebuild:** Cache the last applied `(SystemAppearance, SystemAccessibility)` key and `ResolvedTheme` in `ctx.data_mut(|d| d.insert_temp(...))`; rebuild `egui::Visuals` only when the key changes so `ui_delta` pays zero steady-state styling overhead.
* **Persistence (`persistence.rs`):** Add `#[serde(default)] pub appearance: AppearanceMode` (`System` default, `Light`, `Dark`) to **both** `DeviceViewPrefs` and its internal `Deserialize` `Wire` struct in [`persistence.rs`](../../crates/greencam-ui/src/app/persistence.rs). `SCHEMA_VERSION` remains `1` so existing `settings.toml` files load with zero migration and zero `SchemaDrift` notices.
* **WCAG 2.1 AA Contract:** Both `ThemePalette::light()` and `ThemePalette::dark()` must pass unit-tested relative-luminance contrast assertions (`≥ 4.5:1` for every text pair, `≥ 3.0:1` for UI borders and focus rings), locking exact computed ratios against regression.

### TD-3: Zero-Extra-Pass 2.5D Tactile Widget Kit (`frontend/egui/widgets/`)

* **Decision:** Build a dedicated widget module under `crates/greencam-ui/src/frontend/egui/widgets/` so panels never style bare stock `egui` widgets inconsistently:
  * `tactile_button` (Primary Fresh Pine, Secondary Alabaster/Satin, Warning Amber, Icon-only `≥ 28×28`, Capsule-with-icon)
  * `pill_toggle` (animated pill switch, `38×22 pt` track, `18 pt` circular 2.5D knob)
  * `segmented_tabs` (sunken warm-stone / smoked-slate track + elevated floating 2.5D active thumb for `Inspector | AI Models`, `All | BG | FG`, `Fill | Fit`, `360p | 720p | 1080p`, `GIFs | Stickers | Downloaded`, `Marketplace | GitHub | Installed`)
  * `tactile_slider` (sunken `6 pt` track, Fresh Pine fill, `18 pt` elevated circular 2.5D thumb, sunken tabular-mono value pill, full `I5` keyboard editing + double-click reset + `Shift` `0.1×` fine drag + 2 s clamp hint)
  * `elevated_card` (`12 pt` concentric radius, `14–16 pt` padding, translucent outer rim, top inner catchlight, soft `epaint::Shadow`)
  * `sunken_well` (inset-rimmed container for log boxes, search fields, status pills, footer badges)
  * `sheet_frame` (`14 pt` concentric frosted modal sheet container over scrim)
  * `pill_dropdown` (rounded 2.5D selector button with chevron + full-name hover tooltip)
* **2.5D Gradient Rendering (Zero New WGSL Pipelines):** Because `EguiWgpu31Renderer::encode` skips `Primitive::Callback`, vertical micro-sheen fills (`surface_top → surface_bottom`, `pine_top → pine_bottom`) are rendered via a pure-Rust rounded-rect vertex-colored `epaint::Mesh` helper (`paint_rounded_vertical_gradient`) emitted through `Shape::mesh(Mesh)`:
  * Fast-path flat fills (`top == bottom`) directly to `painter.rect_filled(...)` to avoid unnecessary tessellation.
  * Interpolate premultiplied `Color32` along normalized `y` (`(v.y - rect.top()) / rect.height()`) and emit a **1-physical-px `Color32::TRANSPARENT` outer anti-aliasing feather skirt** matching `epaint`'s native rounded-rect smoothing so corners remain crisp at `1.0×` scale.
  * Reuses the existing `EguiWgpu31Renderer` vertex pipeline with zero extra shaders, zero extra render passes, and zero per-frame GPU resource creation.
* **Accessibility Fallbacks:**
  * When `reduce_transparency` is `true`, all `chrome_glass` fills substitute `chrome_opaque` and modal sheets use solid `BG_SURFACE`.
  * When `reduce_motion` is `true`, pill-toggle slide animations, layer drag-reorder springs, drawer transitions, and update-banner bounce snap instantaneously in 1 frame.

### TD-4: Bundled Multi-Weight Typography (Eliminating Faux-Bold Overpaint)

* **Decision:** Bundle static OFL-1.1 **Inter** (`Regular`, `Medium`, `SemiBold`) and **Source Code Pro** (`Medium`) in `crates/greencam-ui/assets/fonts/` (~300–400 KB total), **prepended** onto `egui::FontDefinitions::default()` so `epaint_default_fonts` symbol/emoji fallback remains intact for `panels/tests.rs` `has_glyph` checks (`•`, `—`, `…`, `×`, `·`, `Δ`, `Σ`, `↗`).
* **Why Bundled Static Fonts Over Runtime OS Font Files:** Loading raw macOS variable `/System/Library/Fonts/SFNS.ttf` (~15+ MB) without variable-axis instancing renders all weights identically at 400 and slows startup font hashing. Bundled static OFL weights deliver identical crisp `Regular`/`Medium`/`SemiBold` hierarchy across macOS, Windows, and Linux with zero OS path probing.
* **Init-Once Font Registration:** Register named `egui::FontFamily` stacks (`Proportional`, `Name("medium")`, `Name("semibold")`, `Monospace`) via `ctx.set_fonts(...)` **once** during context initialization — never inside per-frame theme updates (`ctx.set_fonts` hashes full TTF byte slices).
* **Legibility Floor:** Raise `caption_font()` from `11.5 px` to `12.0 px` per [`../../DESIGN.md`](../../DESIGN.md) §4. Remove the `+0.6 px` faux-bold galley overpaint in `host_banner.rs`.

### TD-5: Native OS Window Chrome, Vibrancy & Appearance Facade (`greencam-io::shell`)

* **Decision:** Extend [`crates/greencam-io/src/shell.rs`](../../crates/greencam-io/src/shell.rs) with OS-blind types and safe, `catch_unwind`-guarded dispatch (wired completely in Wave 0 with no-op platform stubs so Wave A OS tasks never edit `shell.rs`) — keeping **zero** `#[cfg(target_os)]` in `greencam-ui`:
  * `SystemAppearance { Light, Dark }`
  * `SystemAccessibility { pub reduce_transparency: bool, pub reduce_motion: bool }`
  * `WindowChromeMetrics { pub titlebar_leading_inset_pts: f32, pub supports_vibrancy: bool }`
  * `ShellCommand` enum (for native macOS Menu Bar actions: `Settings`, `SaveLook`, `SaveLookAs`, `RevertLook`, `AddLayer`, `ToggleOutput`, `ToggleDiagnostics`, `ToggleGuides`, `FitWindow`, `OpenModelManager`, `OpenPluginManager`, `OpenHelp`)
  * `TrayQuickState` (live tally, camera enabled, active look name, saved look names)
  * `TrayEvent` (drop `Copy` derive so it supports `SelectLook(String)` and `ToggleOutput`; update `linux/tray.rs` closures to clone)
  * `TrayHandle::update_state(&self, state: &TrayQuickState)` (method on `TrayHandle`, matching existing `set_camera_enabled(&self, bool)`)
  * Facade functions:
    * `configure_window_attributes(attrs: WindowAttributes, reduce_transparency: bool) -> WindowAttributes` (called before `event_loop.create_window(attrs)` at **both** `Studio::startup` and `Studio::recreate_main_window` — never on `PreviewWindow` or `TrayToast`)
    * `apply_window_chrome(window: &Window, appearance: SystemAppearance, reduce_transparency: bool) -> WindowChromeMetrics`
    * `query_system_appearance() -> SystemAppearance`
    * `query_system_accessibility() -> SystemAccessibility`
    * `install_studio_menus(app_name: &str, on_cmd: impl Fn(ShellCommand) + Send + Sync + 'static)`
* **Platform Implementations:**
  * **macOS (`macos/shell.rs`, `macos/tray.rs`):** Enable `NSVisualEffectView`, `NSAppearance`, `NSWorkspace`, `NSColor` on already-locked `objc2-app-kit 0.3.2`.
    * `configure_window_attributes` applies `WindowAttributesExtMacOS::with_titlebar_transparent(true)`, `.with_fullsize_content_view(true)`, `.with_title_hidden(true)`, and `.with_transparent(!reduce_transparency)`.
    * `apply_window_chrome` syncs `window.set_transparent(!reduce_transparency)` and inserts `NSVisualEffectView` (`UnderWindowBackground` / `HUDWindow` blending behind window) into `contentView.superview()` (`NSThemeFrame`) with `NSWindowOrderingMode::Below` relative to `contentView` — **never** replacing `contentView` (which `winit 0.30` unconditionally casts to `WinitView`) and **never** adding as a child of `WinitView` (which occludes `CAMetalLayer`). Returns `titlebar_leading_inset_pts = 78.0`, `supports_vibrancy = !reduce_transparency`.
    * Query `NSApp.effectiveAppearance` and `NSWorkspace.sharedWorkspace().accessibilityDisplayShouldReduceTransparency()` / `accessibilityDisplayShouldReduceMotion()`.
    * Expand the AppKit menu bar (`GreenCam OSS`, `File`, `Edit`, `View`, `Layer`, `Output`, `Window`, `Help`), keeping `Quit` as the sole `sel!(performClose:)` item in submenu 0 so `bind_quit_target` continues targeting the main Studio window safely.
    * Upgrade `macos/tray.rs` using `NSMenu` on `NSStatusItem` (status header, Start/Stop Output toggle, Quick Look radio items — consistent with Windows/Linux tray menus without needing `NSPopover`/`NSViewController`).
  * **Windows 11 (`windows/shell.rs`, `windows/tray.rs`):** Enable `Win32_Graphics_Dwm` on already-locked `windows 0.62`. Apply `DWMWA_USE_IMMERSIVE_DARK_MODE` (`20`) and `DWMWA_SYSTEMBACKDROP_TYPE` (`38`, `DWMSBT_MAINWINDOW` when `!reduce_transparency`, `DWMSBT_NONE` otherwise) to style the native titlebar/frame, query `AppsUseLightTheme` / `EnableTransparency` + `SPI_GETCLIENTAREAANIMATION`, and return `titlebar_leading_inset_pts = 0.0`, `supports_vibrancy = false` (because `wgpu-hal 31.0.1` DXGI swapchains over `SurfaceTarget::WndHandle` force `CompositeAlphaMode::Opaque`, so the client area renders with `chrome_opaque`). Extend `windows/tray.rs` with Quick Look / Toggle Output menu items.
  * **Linux (`linux/shell.rs`, `linux/tray.rs`):** Probe `org.freedesktop.portal.Settings` (`color-scheme`, `enable-animations`) best-effort with instant fallback to `Light` / animations enabled; return `titlebar_leading_inset_pts = 0.0`, `supports_vibrancy = false`. Extend `linux/tray.rs` (`ksni`) with Quick Look / Toggle Output items.
* **Surface Transparency & Viewport Margin (`surface/presenter.rs`, `frontend/egui/window.rs`, `panels/viewport.rs`):**
  * Parameterize `PreviewPresenter::attach_surface`, `select_and_configure`, and `build_surface_config` with `prefer_translucent: bool`.
  * Because `EguiWgpu31Renderer` outputs **premultiplied** alpha (`One`, `OneMinusSrcAlpha`), select **only** `CompositeAlphaMode::PreMultiplied` when `prefer_translucent` is `true` and `capabilities.alpha_modes` includes it (never `PostMultiplied`, which would double-premultiply); fall back cleanly to `CompositeAlphaMode::Opaque`. Keep `PreviewWindow` and `TrayToast` strictly `prefer_translucent = false` (`Opaque`).
  * When translucent compositing is active, clear the main Studio swapchain to `wgpu::Color::TRANSPARENT`, paint `chrome_glass` over rails/toolbar, and explicitly paint `palette.bg_window` across `viewport.rs`'s `outer_rect` behind `container_rect` (and pass `palette.bg_window` to `paint_rounded_corner_cutouts`) so the `16 pt` stage margin and 4 rounded corners stay solid and seamless.

### TD-6: Transparent-Corner Brand Logo Asset

* **Decision:** Update `crates/greencam-ui/assets/icon-128x128.png` (and add `icon-512x512-transparent.png`) by stripping the exterior dark-navy `#0D152A` corner backdrop to alpha transparency while preserving 100% of the dark-slate circular webcam housing, emerald iris, signal arcs, and sparkle star.
* **Toolbar Rendering:** `io_bar.rs` renders the `28×28 pt` logo directly on the `54 pt` unified toolbar with `Sense::hover()` (non-interactive) and zero dark background box.

### TD-7: Layout Geometry & Window-Lock Recalibration

* **Decision:** Update layout dimension constants cleanly across `io_bar.rs`, `diagnostics.rs`, `viewport.rs`, and `panels/mod.rs` (deduplicating `panels/mod.rs:695`'s local `IO_BAR_HEIGHT` to import `io_bar::IO_BAR_HEIGHT` in Wave 0):
  * `IO_BAR_HEIGHT`: `48.0` → `54.0` pt
  * `diagnostics::BAR_HEIGHT`: `28.0` → `32.0` pt (updating `panels/tests.rs:975` in Task 11)
  * `VIEWPORT_CORNER_RADIUS`: `10.0` → `14.0` pt (`VIEWPORT_CONTAINER_MARGIN` remains `16.0` pt)
  * Wide rail defaults: `left = 260.0` pt, `right = 292.0` pt (Standard: `248.0` / `280.0`; Compact: `300.0` single right rail)
  * Recalibrate `LAYERS_CHROME_H`, `LAYER_ROW_H`, `LAYERS_EMPTY_H` in `panels/mod.rs` using headless measurement tests after Task 8 lands so UX-07 content-aware compact splitting and viewport window-lock geometry (`plan_window_fit`) remain exact.

### TD-8: Frozen Contract Extensions (Wave 0)

Minimal additive extensions frozen in **Wave 0 (Task 1)** so all downstream parallel tasks compile cleanly without touching shared contract files:

* **`DeviceViewPrefs` (`app/persistence.rs`):** `pub appearance: AppearanceMode` (`System` | `Light` | `Dark`) on both `DeviceViewPrefs` and its internal `Wire` deserialization struct, re-exported from `app/mod.rs`.
* **`ThemePalette` & `ResolvedTheme` (`frontend/egui/theme.rs`):** Struct shapes, `palette_for(ctx)` stub, and radius/padding constants frozen in Wave 0 alongside legacy `pub const` aliases so Wave A Tasks 2 and 3 compile in parallel.
* **`StrKey` (`app/keys.rs` & `app/i18n.rs`):**
  * `AppearanceLabel`, `AppearanceSystem`, `AppearanceLight`, `AppearanceDark`
  * `ToolbarModels`, `ToolbarPlugins`, `ToolbarMoreTools`, `ToolbarSave`
  * `DiagPerformanceOkShort`
* **`PanelIntent` (`frontend/egui/panels/mod.rs`):**
  * `SetAppearanceMode(AppearanceMode)`
  * `DragWindow` / `TitlebarDoubleClick` (emitted only from empty toolbar dead-space in `io_bar.rs`, never from interactive pills)
* **`AppEffect` (`app/effect.rs`):**
  * `DragWindow` / `ToggleWindowZoom` (dispatched in `window.rs` during the pointer-press tick so macOS `NSApp.currentEvent` stays valid for `window.drag_window()`).
* **Flat `modals.rs` Split (`frontend/egui/panels/`):** Split the 6,591-line `panels/modals.rs` in Wave 0 into flat sibling modules `panels/modals_plugins_giphy.rs`, `panels/modals_models_setup.rs`, and thin `panels/modals.rs` hub retaining `quit_modal`, `system_setup_modal`, and `CachedPluginIcon` (imported by `layer_stack.rs:26`), preserving non-recursive `string_table_lint` coverage.

---

## 3. Target Module Layout (Disjoint Ownership Map)

```text
crates/greencam-io/src/
  shell.rs                    ← Wave 0 Task 1 ONLY (contracts + full #[cfg] dispatch)
  macos/{shell.rs, tray.rs}   ← Wave 0 stubs → Wave A Task 4 (macOS chrome, vibrancy, menus, NSMenu tray)
  windows/{shell.rs, tray.rs} ← Wave 0 stubs → Wave A Task 5 (Windows 11 DWM Dark/Mica titlebar, a11y, tray)
  linux/{mod.rs, shell.rs, tray.rs} ← Wave 0 stubs → Wave A Task 6 (Linux portal appearance + tray Looks)

crates/greencam-ui/
  assets/
    icon-128x128.png          ← Wave 0 Task 1 (transparent corners)
    fonts/*.ttf               ← Wave 0 Task 1 (static OFL Inter R/M/SB + Source Code Pro M)
  src/app/
    {mod,keys,i18n,effect,persistence}.rs ← Wave 0 Task 1 (contract freeze)
  src/frontend/egui/
    theme.rs                  ← Wave 0 contract stub → Wave A Task 2 (dual ThemePalette + fonts + WCAG tests)
    widgets/                  ← Wave 0 stub → Wave A Task 3 (2.5D tactile widget kit + unit tests)
      mod.rs, gradient.rs, button.rs, toggle.rs, tabs.rs, slider.rs, card.rs, sheet.rs
    panels/
      io_bar.rs               ← Wave B Task 7
      host_banner.rs          ← Wave B Task 7
      layer_stack.rs          ← Wave B Task 8
      viewport.rs             ← Wave B Task 9
      inspector.rs            ← Wave B Task 10
      diagnostics.rs          ← Wave B Task 11 (+ panels/tests.rs:975 BAR_HEIGHT update)
      modals_plugins_giphy.rs ← Wave 0 flat split → Wave C Task 12 (Plugin Manager + GIPHY)
      modals_models_setup.rs  ← Wave 0 flat split → Wave C Task 13 (Model Manager + System Setup + Quit)
      modals.rs               ← Wave 0 thin hub (`CachedPluginIcon` + re-exports) → Wave C Task 13 (Quit sheet)
      mod.rs                  ← Wave 0 IO_BAR_HEIGHT dedup & PanelIntent → Wave C Task 14 (StudioShell)
    window.rs                 ← Wave C Task 14 (configure_window_attributes, vibrancy, ThemeChanged, menus, drag)
  src/surface/
    presenter.rs              ← Wave C Task 14 (prefer_translucent -> PreMultiplied / Opaque)
  tests/
    redesign_2027_gates.rs    ← Wave D Task 15 (Light/Dark, Reduce Transparency/Motion, responsive matrix)
```

---

## 4. Verification & Exit Gate Criteria

Implementation is complete only when all local gates pass and results are recorded:

1. `cargo fmt --all -- --check`
2. `cargo clippy --locked --all-targets --all-features -- -D warnings`
3. `cargo test -p greencam-ui --no-default-features` (proves `app/` & `surface/` remain framework-blind)
4. `cargo test -p greencam-core --test cfg_and_abi_gates` (proves zero `target_os` outside `greencam-io`)
5. `cargo test -p greencam-ui --test ui_boundary_scan`
6. `cargo test -p greencam-ui --test host_state_and_boundary_gates` (proves `string_table_lint` covers flat `panels/*.rs`)
7. `python3 scripts/test-launcher.py`
8. `cargo bench -p greencam-ui --bench ui_delta` (median and p95 reported before and after; zero regression past `p95 ≤ 11.5 ms` system budget)
9. `python3 scripts/check-docs.py --strict`
10. `rayloc scan --staged`
