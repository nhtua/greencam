---
type: ui-ux
summary: GreenCam OSS 2027 macOS Tahoe (Quiet Broadcast Desk) UI/UX redesign specification, Apple Mac App Store compliance blueprint, and full interaction reconstruction guide
status: drafting
date: 2027-01-01
---

# GreenCam OSS — 2027 macOS UI/UX Redesign Specification

**Upstream authorities:** [`../DESIGN.md`](../../DESIGN.md) (core tokens, palette, typography, geometry) ·
[`greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) §3, §5, §8, §9, §10 ·
[`modules/m5-desktop-ui/ui-ux.md`](../modules/m5-desktop-ui/ui-ux.md) ·
[`modules/m5b-plugin-manager/ui-ux.md`](../modules/m5b-plugin-manager/ui-ux.md) ·
[`modules/m6-ai-inference/ui-ux.md`](../modules/m6-ai-inference/ui-ux.md) ·
[`modules/m7-tier2-interactive/ui-ux.md`](../modules/m7-tier2-interactive/ui-ux.md) ·
[`modules/m10-macos-preview-window/design.md`](../modules/m10-macos-preview-window/design.md) ·
[`README.md`](../README.md).

This document is the complete UI/UX blueprint for **GreenCam OSS** (official Mac App Store product name) under the **Quiet Broadcast Desk** design direction for **macOS 26 Tahoe**. It preserves every existing GreenCam feature without omission while adapting layout, materials, iconography, native shell integration, and system workflows to pass Apple Mac App Store review and remain straightforward to reconstruct in [`crates/greencam-ui`](../../crates/greencam-ui/src/frontend/egui/panels/mod.rs).

---

## 1. Visual Direction, Brand Assets & Stitch Reference Index

### 1.1 Approved Direction: Quiet Broadcast Desk

- **Core visual contrast:** Translucent warm-alabaster Liquid Glass chrome (`#F3F2ED` base, elevated `#FFFFFF` cards) in Light Mode — and soft smoked-charcoal chrome (`#1B1C1F` base, low-contrast `#222429` cards) in Dark Mode — framing a **recessed pure-black (`#000000`) concentric-rounded 16:9 live camera stage** (`14 pt` radius, `16 pt` breathing margin). The solid black well makes the live camera feed stand out visually against the desk while keeping skin tones, chroma keys, and AI matting boundaries color-neutral.
- **2027 Tactile 2.5D Craft (Light Soft Tactile + Dark Smoked Glass):** Light Mode avoids flat Bootstrap boxes using crisp translucent rims (`rgba(24,26,27,0.12)`), top specular catchlights (`inset 0 1px 0`), subtle vertical micro-sheen on buttons (`#FFFFFF → #F4F3EE` secondary, `#21926A → #166E4F` Fresh Pine primary), diffused contact + ambient shadows, sunken warm-stone tracks (`#E9E7E0`) with elevated floating 2.5D thumbs, and generous inner padding (`14–16 px` cards, `16 px × 8 px` buttons). Dark Mode intentionally dials back luminance contrast and shadow weight (`#1B1C1F` desk → `#222429` soft cards, `rgba(255,255,255,0.055)` whisper rims, `rgba(255,255,255,0.045)` top sheen, feather-light `0 2px 8px rgba(0,0,0,0.18)` shadows) so cards blend softly like smoked glass rather than looking like heavy detached floating slabs around the camera viewport.
- **No neon / no cyber styling:** All glowing gradients, neon highlights, and purple accents are banned. **Fresh Pine Green** (`#1B7F5C` Light / `#269B6A` Dark) is used strictly for primary actions (`Start`, `Save`), active switches, selected layer/model borders, and live tally indicators.
- **Official logo treatment:** Uses the real layered green/teal webcam-lens mark from [`crates/greencam-ui/assets/icon-512x512.png`](../../crates/greencam-ui/assets/icon-512x512.png) with its legacy dark-navy exterior corners (`#0D152A`) stripped to alpha transparency so it renders flush against both Light (`#F5F4F0`) and Dark (`#161719`) toolbars without a dark square box. The dark-slate circular webcam housing and emerald iris inside the mark remain unchanged.

### 1.2 Stitch Project & Canvas Inventory

Local `1440×900` PNG exports rendered from Stitch live under [`references/`](references/01-main-studio-light.png) (rendered from the Stitch HTML screens, not native Stitch PNG export). Live editable screens live in Stitch project **`GreenCam OSS — macOS 2027 Redesign`** ([Open in Stitch](https://stitch.google.com/projects/6197764362874013028), Project ID `6197764362874013028`):

| Canvas Node ID | Title | Frame Size | Scope Covered |
| :--- | :--- | :--- | :--- |
| `node_3878407552399691947` | [00 — GreenCam OSS Design System (`DESIGN.md`)](references/00-design-system.png) | `1440×1220` | Canonical Light/Dark tokens, WCAG ratios, typography, spacing, concentric radii, and live 2.5D component specimens |
| `node_3919076289990829255` | [01 — Main Studio (Light Mode · Inspector)](references/01-main-studio-light.png) | `1440×900` | Quiet Broadcast Desk Light Mode, unified toolbar with transparent logo, recessed `#000000` stage, 3-layer stack, `#4 Virtual Background` Inspector + Cutout Edge, collapsed Diagnostics bar |
| `node_6702752348010337959` | [02 — Main Studio (Dark Mode · AI Models & Diagnostics)](references/02-main-studio-dark-diagnostics.png) | `1440×900` | Adaptive Dark Mode, `Camera Busy` inline remediation sub-row + amber `Stop retrying` CTA + retry countdown, `AI Models` 5-tier rail (`RVM` active), expanded 3-column Diagnostics drawer + opt-in Logs bar |
| `node_17116112961359905476` | [03 — Sheets: Plugin Manager & GIPHY Search](references/03-sheets-plugin-giphy.png) | `1440×900` | 3-tab Plugin Manager sheet (`Marketplace \| GitHub \| Installed (6)`, tier pills, MAS note) + GIPHY Search sheet (`GIFs \| Stickers \| Downloaded`, 5-column grid, multi-delete bar, attribution) |
| `node_842825129414418744` | [04 — Sheets: AI Model Manager & Mac App Store Onboarding](references/04-sheets-models-onboarding.png) | `1440×900` | AI Model Manager sheet (`BEN3` download progress + log well + `RVM GPL-3.0` zero-download manual import), `CMIOExtension` System Settings onboarding sheet, Unsaved-Look Quit sheet |
| `node_4010738241137935589` | [05 — macOS Ecosystem: Popovers, Menu Bar Extra, Preview Window & Compact Tier](references/05-macos-ecosystem.png) | `1440×900` | `Camera & Output` popover, macOS Menu Bar Extra Liquid Glass popover, M10 Detached Clean GPU Preview Window, Compact `1024×768` single-rail vertical splitter layout |

---

## 2. Apple Mac App Store & macOS 26 Tahoe HIG Compliance

Every visual and behavioral choice in this redesign aligns with Apple's **macOS 26 Tahoe Human Interface Guidelines** and **App Store Review Guidelines** (`2.4.5`, `2.5.2`, `5.1.1`):

### 2.1 macOS 26 Tahoe HIG (Liquid Glass & Concentric Geometry)

| HIG Principle | GreenCam OSS Implementation |
| :--- | :--- |
| **Control vs. Content Layer Separation** | Liquid Glass translucency (`backdrop-filter: blur(24px)`) applies **only** to the floating top toolbar, sidebars, inspector rail, popovers, sheets, and Menu Bar Extra. The recessed `#000000` live video stage, text inputs, and monospace log wells are strictly opaque. |
| **Concentric Corner Radii** | Outer macOS window `18 pt` → recessed `#000000` stage container (`16 pt` outer margin) & modal sheets `14 pt` → elevated layer/model/inspector cards `12 pt` → sunken tracks & inputs `10 pt` → active thumbs & chips `8 pt` → status pills & 2.5D CTA capsules `9999 pt`. |
| **Adaptive Light & Dark Appearances** | Follows `NSApp.effectiveAppearance` automatically (with manual `System / Light / Dark` override available in Settings). Both polarities pass WCAG 2.1 AA (`≥ 4.5:1` text, `≥ 3.0:1` borders and focus rings). |
| **Reduce Transparency & Reduce Motion** | When macOS `Reduce Transparency` is enabled, `chrome-glass` switches instantaneously to opaque `chrome-opaque` (`#F8F7F4` Light / `#1C1D20` Dark). When `Reduce Motion` is enabled, layer reorder springs, drawer animations, and bounce indicators snap straight to end state. |
| **Native Typography & Iconography** | `SF Pro` for UI copy (`≥ 12 pt` floor), `SF Mono` with `tabular-nums` for every numeric metric (`ms`, `fps`, VRAM, slider boxes), monochrome vector icons only (SF Symbols or `egui` vector primitives — zero pictographic font glyphs). |
| **macOS App Icon (`Icon Composer`)** | Layered `.icon` asset generated from the transparent GreenCam emblem supporting Light, Dark, and Tinted/Clear Tahoe appearances. |

### 2.2 Mac App Store Technical & Policy Compliance

1. **App Sandbox & `CMIOExtension` (Guideline 2.4.5):**
   - Both the host container app (`com.greencam.studio`) and the Core Media I/O Camera System Extension run under `com.apple.security.app-sandbox`.
   - Host ↔ extension communication uses XPC via `CMIOExtensionMachServiceName` (`$(TeamIdentifierPrefix)$(PRODUCT_BUNDLE_IDENTIFIER)`).
   - Activation runs exclusively via `OSSystemExtensionManager.shared.submitRequest(_:)` paired with the guided **Enable GreenCam Virtual Camera** onboarding sheet (Screen 4). Never prompt for `sudo`, `/Library/CoreMediaIO/Plug-Ins/DAL`, or Homebrew installs inside a Mac App Store build.
   - Until `CMIOExtension` (M10b) is activated or on unsigned dev builds, the M10 **Preview Window** (`GreenCam Virtual Camera Preview`) provides a clean GPU-resident window for Window Capture / Screen Sharing and reports `Preview window on` — never `Virtual camera on`.
2. **Downloaded Code vs. Data Assets (Guideline 2.5.2):**
   - **AI Matting Models (ONNX):** Pure neural-network weight files stored inside the app's sandbox container (`~/Library/Containers/com.greencam.studio/Data/Library/Application Support/GreenCam OSS/models/`). Each model card discloses exact file size, input dimensions, and license (`Apache-2.0`, `MIT + Meta DINOv3` with clickable license link).
   - **RVM (`GPL-3.0`) Manual Import (AM-36):** Zero in-app download button. Users obtain weights externally and select the local `.onnx` file through macOS's native `NSOpenPanel` (security-scoped bookmark).
   - **Plugins:** Mac App Store builds ship curated bundled WGSL/Wasm plugins inside the signed app bundle so no unreviewed executable code is downloaded at runtime.
3. **Privacy & Disclosures (Guideline 5.1.1):**
   - Declares `NSCameraUsageDescription` clearly explaining local camera capture for real-time compositing and virtual camera output.
   - Onboarding and AI Model Manager sheets explicitly state: *"100% local on-device processing. GreenCam never uploads camera video."*
   - GIPHY Search (`Search GIF`) is user-initiated only, sends only the typed search query to GIPHY, and displays the required `Powered by GIPHY` attribution in the sheet footer.

### 2.3 Edition-Gating Matrix (Mac App Store vs. Direct / Linux / Windows)

All existing codebase features remain intact; platform-prohibited capabilities are cleanly edition-gated at compile/runtime (`cfg(feature = "mac_app_store")`) rather than deleted:

| Feature | Mac App Store Edition | Direct macOS / Linux / Windows Builds |
| :--- | :--- | :--- |
| Core Studio (Layers, Looks, Viewport, Inspector, Diagnostics, GIPHY, Models) | Full parity | Full parity |
| Virtual Camera Activation | `OSSystemExtensionManager` + **Enable GreenCam Virtual Camera** sheet (opens System Settings) | `CMIOExtension` / M10 Preview Window (macOS), `v4l2loopback` / PipeWire (Linux), `MFCreateVirtualCamera` (Windows) |
| Plugin Manager — `Installed` & `Marketplace` tabs | Curated bundled plugins + Add Layer + Search | Full bundled + user-installed plugins |
| Plugin Manager — `GitHub` third-party installer tab | Hidden (Guideline 2.5.2; subtle footer note explains MAS sandbox curation) | Active (URL input, risk-ack checkbox, `.staging/` multi-plugin picker, `[Check Updates]`, hot-uninstall) |
| `Doctor` / System Dependencies Setup Modal (`sudo` / Homebrew / `winget` / `pip`) | Hidden (all required runtimes — ONNX Runtime CoreML EP — bundled inside `.app`) | Active via `Menu → Doctor` and dependency-error CTAs |
| GitHub Release Update Banner (`AvailableUpdate`) | Hidden (updates delivered exclusively via Mac App Store) | Active inline banner below toolbar with dismissible tag |

### 2.4 Native macOS Menu Bar Structure

Replaces minimal `winit` menus (extending [`crates/greencam-io/src/macos/shell.rs`](../../crates/greencam-io/src/macos/shell.rs)) with standard macOS menus:

- **GreenCam OSS:** About GreenCam OSS · Check for Updates… *(Direct build only)* · Settings… (`⌘,`) · Hide GreenCam OSS (`⌘H`) · Hide Others (`⌥⌘H`) · Show All · Quit GreenCam OSS (`⌘Q` — triggers Unsaved-Look Quit sheet when dirty)
- **File:** New Look · Save Look (`⌘S`) · Save Look As… (`⇧⌘S`) · Revert Look (`⇧⌘R`) · Import Custom `.onnx` Model… · Close Window (`⌘W` — closes active popup or hides Studio to Menu Bar Extra)
- **Edit:** Undo (`⌘Z`) · Redo (`⇧⌘Z`) · Cut (`⌘X`) · Copy (`⌘C`) · Paste (`⌘V`) · Select All (`⌘A`)
- **View:** Toggle Layers Rail (`⌥⌘1`) · Toggle Inspector Rail (`⌥⌘2`) · Toggle Diagnostics Drawer (`⌘5`) · Toggle Guides (`⌘G`) · Hold to Compare (`\`) · Zoom In (`⌘+`) · Zoom Out (`⌘-`) · Actual Size (`⌘0`) · Enter Full Screen (`⌃⌘F`)
- **Layer:** Add Layer… (`⇧⌘L`) · Toggle Selected Layer (`Space`) · Duplicate Layer (`⌘D`) · Move Layer Up (`⌥↑`) · Move Layer Down (`⌥↓`) · Delete Layer (`⌫`)
- **Output:** Start / Stop Output (`⇧⌘B`) · Open Preview Window · Camera & Output Settings… · Manage AI Models… · Manage Plugins…
- **Window:** Minimize (`⌘M`) · Zoom · Fit Window to Video Aspect · Bring All to Front
- **Help:** GreenCam OSS Help · Report an Issue… · Open Logs Folder

---

## 3. Token & Theme Reconstruction Map

All exact color values, WCAG 2.1 AA contrast ratios, font sizes, spacing constants, and radii are owned by [`../DESIGN.md`](../../DESIGN.md). To reconstruct this theme inside [`crates/greencam-ui/src/frontend/egui/theme.rs`](../../crates/greencam-ui/src/frontend/egui/theme.rs):

| Current `theme.rs` Token | Quiet Broadcast Desk Light (`Default`) | Quiet Broadcast Desk Dark (`Adaptive`) | Notes |
| :--- | :--- | :--- | :--- |
| `BG_VIEWPORT` | `#000000` | `#000000` | Pure black recessed stage well in BOTH polarities |
| `BG_WINDOW` *(new)* | `#F3F2ED` | `#1B1C1F` | Outer window canvas and stage breathing margin (lifted smoked charcoal in Dark so `#000000` stage pops gently) |
| `BG_CHROME` | `#F7F6F2` (`0.82` alpha on Tahoe glass) | `#1E2024` (`0.86` alpha on Tahoe glass) | Unified toolbar, side rails, bottom diagnostics strip |
| `BG_SURFACE` | `#FFFFFF` (`#FFFFFF → #F4F3EE` on 2.5D buttons) | `#222429` (`#27292F → #23252A` on satin buttons) | Soft elevated cards & buttons (subtle ~4% Dark lift — no heavy floating slabs) |
| `BG_SURFACE_SUBTLE` *(new)* | `#E9E7E0` (sunken well) | `#16171A` (soft sunken well) | Sunken segmented tracks, inputs, slider tracks, monospace log wells |
| `BG_SURFACE_HOVER` | `#E5E3DC` | `#2A2D33` | Hover state on interactive rows and buttons |
| `BG_SURFACE_ACTIVE` | `#E3F1EA` | `#1B3128` | Selected layer row, active AI model card fill |
| `BORDER_SUBTLE` | `#DCDAD3` | `rgba(255, 255, 255, 0.055)` (`#2C2E34`) | Physical-pixel-snapped whisper hairline dividers |
| `BORDER_STRONG` | `#767B78` | `#727782` | Input frames, dropdown borders, secondary strokes (`≥ 3.0:1`) |
| `TEXT_PRIMARY` | `#181A1B` | `#E6E6E3` | Primary headings, labels, layer names (`≥ 12.9:1`) |
| `TEXT_SECONDARY` | `#525754` | `#A3A6AC` | Captions, metadata, unit labels (`≥ 6.4:1`) |
| `TEXT_MUTED` | `#666B68` | `#9498A0` | Placeholders, inactive badges (`≥ 4.9:1`) |
| `ACCENT_SIGNAL` | `#1B7F5C` | `#1F7D56` | Primary CTA fill, active switch, selected card border |
| `ACCENT_SIGNAL_ON` | `#FFFFFF` | `#FFFFFF` | Text/icon on `ACCENT_SIGNAL` (`≥ 4.9:1`) |
| `ACCENT_SIGNAL_TEXT` | `#146C4C` | `#52D196` | Live tally text, OK gate, Bundled badge (`≥ 5.8:1`) |
| `STATE_WARN` / `TEXT` / `ON` | `#B45309` / `#9A4607` / `#FFFFFF` | `#B45309` / `#F5B841` / `#FFFFFF` | Dirty `*`, `Stop retrying`, shed/warn states |
| `STATE_ERROR` / `TEXT` / `ON` | `#C62828` / `#B91C1C` / `#FFFFFF` | `#DC2626` / `#F87171` / `#FFFFFF` | Over-budget gate, denied, trapped plugins, destructive delete |
| `STATE_INFO_TEXT` | `#1D5FA7` | `#6CB2FA` | Retry countdown, cadence pill, `M256` clamp, downloads |
| `FOCUS_RING` | `#0066CC` | `#38BDF8` | `2 px` keyboard focus outline & active viewport gizmo box |
| `GUIDE_LINE` | `rgba(237, 241, 247, 0.35)` | `rgba(237, 241, 247, 0.35)` | Rule-of-thirds + 90% title-safe lines over live video |

**Implementation requirements in `theme.rs`:**
- Replace single `studio_dark_visuals()` with a `ThemePalette` struct instantiated as `ThemePalette::light()` and `ThemePalette::dark()`, resolved from `ctx.theme()` (synced to macOS `NSAppearance`) plus a `reduce_transparency: bool` flag.
- Render 2.5D tactile buttons and cards cleanly in `egui` without GPU overhead by pairing a `1 px` top specular hairline inside the rounded rect, a translucent outer rim stroke, and a lightweight `egui::Shadow` (contact + soft ambient) on elevated cards and 2.5D buttons, while recessed tracks (`BG_SURFACE_SUBTLE`) use a darker top inner stroke (`rgba(0,0,0,0.08)` Light / `rgba(0,0,0,0.45)` Dark) for tactile sunken depth.
- Enforce generous padding constants in `theme.rs`: `CARD_PADDING = 16.0` (Inspector section cards like `Cutout Edge`, AI Model cards, sheets), `ROW_PADDING = 12.0` (compact layer rows), and `BUTTON_PADDING = vec2(14.0, 8.0)` (`min_height = 32.0`, compact toolbar `28.0`) so text never sits close to borders.
- Extend `wcag_text_pairs_meet_aa` and `wcag_ui_border_pairs_meet_aa` unit tests to assert **both** `ThemePalette::light()` and `ThemePalette::dark()`.
- Preserve `MIN_HIT_TARGET = 28.0`, `physical_hairline(1.0, scale_factor)`, and painted vector `Icon` rendering (no pictographic font glyphs).
- Bump `caption_font()` floor from `11.5 px` to `12.0 px` to match macOS Tahoe readability requirements.

---

## 4. Workspace Layout, Responsive Breakpoints & Window Sizing

Layout geometry in [`crates/greencam-ui/src/frontend/egui/panels/mod.rs`](../../crates/greencam-ui/src/frontend/egui/panels/mod.rs) keys on **effective logical width** (`physical_px / (os_scale * ui_scale)`):

| Tier | Effective Width | Left Rail | Center Stage | Right Rail | Diagnostics Drawer |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Wide** | `≥ 1440 pt` | `260 pt` Layers & Looks | Flexible `#000000` rounded stage (`16 pt` margin) | `292 pt` `Inspector \| AI Models` | 3-column (`Timing \| Engine \| Plugins`) + Logs strip |
| **Standard** | `1280 – 1439 pt` | `248 pt` Layers & Looks | Flexible `#000000` rounded stage (`16 pt` margin) | `280 pt` `Inspector \| AI Models` | Tabbed (`Timing \| Engine \| Plugins`) + Logs strip |
| **Compact** | `1024 – 1279 pt` | Merged into Right column | Maximized `#000000` rounded stage (~68% width) | Single `300 pt` column: `Layers` top / `28 pt` draggable splitter / `Inspector` bottom | Tabbed + Logs strip |
| **Narrow** | `< 1024 pt` | Auto-collapsed to `28 pt` edge drawer toggle | Full width minus `28 pt` toggle gutter | Inside frosted overlay drawer (`≥ 120 pt` min height per stacked pane) | Tabbed + Logs strip (scrolls internally, never clips) |

- **Compact Splitter Behavior:** Default vertical split uses the calibrated content-aware height model (`LAYERS_CHROME_H + n * LAYER_ROW_H`), clamped to `[0.20, 0.80]`, so a 1-layer stack never leaves excessive empty space above the Inspector. Dragging the `28 pt` splitter updates live and persists the ratio to `DeviceViewPrefs` on drag stop.
- **Window Fit & Size Persistence:** Opening GreenCam OSS restores the last saved logical window size clamped to the active monitor bounds. Triggering **Fit Window to Video Aspect** runs the one-shot `WindowFitRequest` (`chrome_w_pts`, `chrome_h_pts`, `output_aspect_px`) without switching responsive tiers or triggering resize loops.
- **Non-Reflowing Overlays:** Transient toasts (Browser Cache Advisory, Look Load/Revert Undo toast, Add-Layer failure notice) render in a floating bottom-right overlay anchored above the Diagnostics strip (`toast_overlay`), never inside the top banner flow, so their appearance/dismissal never resizes the live video stage.

---

## 5. Component-by-Component Reconstruction Guide

### 5.1 Unified Top Toolbar (`io_bar.rs`)

- **Height:** `54 pt` (`IO_BAR_HEIGHT` upgraded from `48 px` to accommodate macOS 26 Tahoe unified titlebar spacing and 2.5D rounded capsule controls).
- **Three-zone Quiet Broadcast Desk repositioning** (replaces the legacy flat single-row egui combobox chain with calm, scannable zones):
  1. **Left — Identity:** Native macOS traffic lights (`78 pt` safe inset when titlebar is merged) + `28×28 pt` transparent GreenCam OSS logo (`Sense::hover()` only — non-interactive) + `GreenCam OSS` wordmark (hides wordmark automatically below `1180 pt`).
  2. **Center — Signal Flow Capsule:** Grouped 2.5D pill bar pairing **Camera Selector** (`FaceTime HD Camera`, filters out GreenCam's own loopback node, includes `GreenCam Mock Camera`) → subtle chevron → **Output Sink Selector** (`GreenCam Virtual Camera` / `Preview Window` / `Preview (In-App)`, keeping unready sinks selectable) + compact circular 2.5D **`⚙` Camera & Output** popover trigger (`320 pt` frosted popover):
     - *Capture Mode & FPS:* radio list (`Raw YUYV · 60 fps`, `MJPG · 30 fps`) + mono `Negotiated: 1920×1080 · Raw YUYV` row (hidden whenever backend reports `None` codec — never invented).
     - *Output Resolution:* sunken segmented `360p | 720p | 1080p` with floating 2.5D active thumb.
     - *Output Fit:* sunken segmented `Fit | Fill` (labelled explicitly as output-side framing; Fill center-crops, never stretches).
     - *Mirroring:* macOS pill switches `Mirror Preview (self-view only)` and `Mirror Output (virtual camera)` — the single canonical home for mirror controls.
     - *UI Scale:* sunken segmented `100% | 125% | 150% | 200%`.
  3. **Right — Studio Tools & Live Control:** Compact 2.5D rounded **`Models`** & **`Plugins`** quick pills + subtle `⋯` overflow pill (`Help`, and `Doctor…` in Direct/Linux/Windows builds) → soft divider → **7-State Status Tally Pill** (`○ Preview only`, `● Virtual camera on — <sink>`, `● Preview window on`, `⊘ Permission Denied (<denied_by>)`, `▲ Setup Required`, `▲ Camera Busy`, `▲ Disconnected`, `↻ Connecting…`, `⚠ GPU Recovered`) + tabular mono **Retry Countdown** (`retrying in 8s`, never AccessKit-announced per tick) → elevated 2.5D **Primary CTA Capsule** (driven by `AppController::cta()`):
     - `Start` → Fresh Pine 2.5D gradient capsule (`#21926A → #166E4F`, play icon, top catchlight)
     - `Stop` → Alabaster/slate 2.5D capsule (stop-square icon)
     - `Stop retrying` → Amber 2.5D capsule (`STATE_WARN`, cross icon)
     - `Starting…` → Neutral non-interactive capsule with dotted spinner icon
     - `None` → Omitted entirely (when `PermissionDenied` or `GpuDeviceLost` owns the action in the inline remediation row)

### 5.2 Inline Remediation Sub-Row & GPU Recovery Banner (`host_banner.rs`)

- Appears directly below the `54 pt` toolbar only when `camera_state` or `sink_state` is non-`Ready`, or `GpuBannerPhase != Hidden`, or an update is available (Direct builds only).
- **Anatomy:** Subject badge (`Camera:` or `Output:`) → verbatim remediation text → platform action:
  - *macOS App Store (`CMIOExtension` / TCC):* `[Open System Settings…]` + `[Check Status]`.
  - *Linux (`NeedsSystemInstall`):* monospace command chip + `[Copy]` (2-second `✓ Copied` feedback) + `[Check again]` + collapsible `Command failed?` troubleshooting.
  - *Windows / Direct (`vcam_helper_available`):* `[Set Up Virtual Camera…]`.
- Never modal; never covers or freezes the live camera stage.

### 5.3 Layers & Looks Rail (`layer_stack.rs`)

- **Look Header:** `Look` label + dropdown showing active Look (`with-matting *` with amber `*` dirty marker when unsaved) + `⋯` menu (`Save`, `Save As…`, `Revert` disabled when clean, `Rename` disabled on `Default`, `Delete` disabled on `Default`).
  - Inline editors for `Save As…` / `Rename` (single-line input + `[Save]` + `[Cancel]`; `Enter` commits, `Esc` cancels) and inline 2-step `Delete` confirm (`[Delete]` / `[Cancel]`).
- **Stack Header:** `N layers (M on)` left + `[+ Add Layer]` button right (opens Plugin Manager on `Installed` tab).
- **Empty / All-Disabled State:** Calm plain-English caption (`0 layers active — camera passes through unchanged`) when 0 layers are enabled.
- **Layer List (`▲ Foreground` top → `▼ Background` bottom):**
  - Compact 2-line cards (`8 pt` radius, `1 px` `BORDER_SUBTLE`; selected card uses `1.5 px` `ACCENT_SIGNAL` border + `BG_SURFACE_ACTIVE` fill):
    - Left: `28×28` hit-target drag grip (`DragGrip` 6-dot vector, `16 pt` visual column).
    - Icon slot: square two-line-tall plugin icon (4 px radius, decoded & cached once) or white rounded monogram chip (`TC`, `GB`, `VB`).
    - Line 1: Enable switch/checkbox + `#N Display Name` (or inline rename `TextEdit`) + `⋯` context menu (`Rename`, `Duplicate`, `Move Up`, `Move Down`, `Measure Δ`, `Delete`).
    - Line 2: Status pill if trapped (`Trapped (TDR)` + `[Re-enable]`) or missing plugin badge + right-aligned tabular mono GPU cost (`0.4 ms`).
    - Bottom edge: `2 px` proportional share-of-total cost bar colored in `ACCENT_SIGNAL` (or `STATE_WARN` if layer dominates an over-budget frame).
- **Rail Footer:** `Σ layers X.X ms` + AI capability status (`CoreML · 3.3 ms`, `AI idle`, `CPU fallback (M256)`, `Decoupled 30 Hz`, or amber missing-model warning with `[Setup]` button switching to `AI Models` tab).

### 5.4 Recessed Pure-Black Live Viewport Stage (`viewport.rs`)

- **Container:** `16 pt` outer breathing margin on `BG_WINDOW`; `14 pt` rounded container filled with solid `#000000` (`BG_VIEWPORT`), clipped via smooth corner cutouts + `1 px` `BORDER_SUBTLE` stroke.
- **Viewport Toolbar (`28 pt` dark bar docked inside container top):**
  - Left: Tabular mono cadence & format pill (`59.8 fps · 6.2 ms · 16:9 · 1080p` in `STATE_INFO_TEXT`; amber `▲ 30 fps (shed)` during gate shedding; muted `1 fps (idle)` when unfocused).
  - Right: `Guides` toggle button (draws `GUIDE_LINE` rule-of-thirds + 90% title-safe rectangle directly over the fitted well) + `Compare (\)` hold-to-compare button.
- **Video Well:** Aspect-locked 16:9 zero-copy `TextureId::User` quad centered inside the pure-black stage (opposing letterbox bars balanced to `≤ 1` physical pixel). Placeholders when no stream is live: `"Connecting camera…"` or `"No camera connected — open Camera selector"` centered in `TEXT_MUTED` (never a white flash or stale frame).
- **Divergent Mirror Caption:** Reserves `22 pt` strictly *below* the fitted video rectangle (never overlapping video pixels) whenever `mirror_preview != mirror_output`: `"Preview mirrored · Output normal"` or `"Preview normal · Output mirrored"`.
- **Interactive Gizmo Overlay:** Renders generic `ViewportGizmo` bounding boxes (`2 px` `FOCUS_RING` selected, `1 px` `BORDER_STRONG` unselected) with four `8×8 pt` high-contrast corner handles carrying `28×28 pt` invisible hit/tooltip zones.

### 5.5 Dual-Tab Right Rail (`inspector.rs`)

Top segmented control switches between **`Inspector`** and **`AI Models`** (displays an amber triangle badge on `AI Models` whenever `vm.ai_models_attention` is true).

- **`Inspector` Tab (Selected Layer):**
  - Missing-model warning banner card at top if a matting layer is active with no model loaded (`[Open AI Models]`).
  - Header: `#N Layer Name` + manifest version (`1.0.0`) + `Bundled` pill (when `manifest.trusted`).
  - Trapped-plugin recovery card (`STATE_ERROR` border, last trap reason, trap count, `[Reset & Re-enable]`) when `row.is_trapped`.
  - **Section 1 — `Layer`:** `Enabled` switch, `Layer opacity` slider (`0.000–1.000` mono box), `Mask scope` segmented `All | BG | FG`, collapsed `▸ Advanced` (`Render scale: 1× | 0.5× | 0.25×`, `Blend mode: SrcOver | Additive | Replace` — or read-only `"Fixed by shader"` for Tier-2 interactive shaders).
  - **Section 2 — Manifest Params (zero `plugin_id` hardcoding):**
    - `Slider`: track + mono value box, `Shift` = `0.1×` fine step, double-click resets to manifest default, pine dot marks modified value, 2-second inline amber clamp hint (`Clamped to max/min`) on out-of-range typed/key commits.
    - `Toggle`: checkbox/switch + explicit `On` / `Off` muted label.
    - `Choice`: inline radios (`≤ 2` options), indented radio list (`3–4`), searchable `ComboBox` (`> 4`).
    - `Color`: sRGB swatch picker (opaque for `LayerKind::Filter`, alpha-enabled otherwise).
    - `Vec2Rect`: synchronized `X / Y / W / H` drag values + `Aspect lock` checkbox + synchronized 16:9 mini-preview box.
    - `FilePicker`: `[Search GIF]` (shown automatically when manifest extensions include `gif`) + `[Choose File…]` + `[Clear]` + truncated filename with full-path tooltip + inline asset warning if oversized/missing.
  - **Section 3 — `Cutout Edge` (shown for `PersonCutout` or any matting-dependent layer):** Caption `"Shared cutout edge across all layers"`, sliders `Feather radius` (`0–32 px`), `Threshold` (`0.00–1.00`), `Smooth` (`0.00–1.00`), caption `"Adjusts cutout edge live without reloading AI."`
- **`Inspector` Tab (No Layer Selected):** Clean global view with `[Reset All to Defaults]`.
- **`AI Models` Tab:**
  - Top model-error callout (with `[Install System Dependencies…]` button on Direct/Linux/Windows builds when dependency-related).
  - `AI Engine` live status (`CoreML · 3.3 ms`, `Idle`, `Loading…` spinner, `CPU fallback`, `No GPU provider`).
  - `Mask Quality` radios (`Fast 256` / `Detailed 512`; disables `512` with blue `M256 clamped` badge on CPU EP; displays native model override note if model requires fixed dimensions).
  - `Matting Models` header + `[Open Model Manager…]` button.
  - 5 stacked tier cards sorted **Best Quality → Balanced → Fast → Low-Tier → Custom `.onnx`**, each carrying **strictly one CTA** (`Activate` | `Disable` | `Setup`):
    1. `Best Quality` — `BEN3 - MIT + DINOv3`
    2. `Balanced` — `RVM (Robust Video Matting) - GPL-3.0`
    3. `Fast` — `PP-MattingV2-STDC1 - Apache-2.0`
    4. `Low-Tier` — `PP-HumanSegV2-Lite - Apache-2.0`
    5. `Custom .onnx` — filename + native dims when active (or `Path: <none>`)
  - Bottom `[Reset All to Defaults]`.

### 5.6 Diagnostics Strip, Drawer & Log View (`diagnostics.rs`)

- **Collapsed Strip (`32 pt`):** Left: `? Help`, capture summary (`1080p60 YUYV`), VRAM (`210 / 4096 MiB`), `UI Δ: 0.2 ms` (truncation priority drops capture summary → VRAM → `UI Δ`, always preserving the gate pill). Right: clickable performance gate pill (`● Performance OK — 6.2 of 11.5 ms budget`, amber near-budget, crimson over-budget) + `28×28` expand/collapse chevron.
  - Clicking an **Over-Budget** pill reveals an inline sub-row (`Heaviest: Virtual Background (4.1 ms) [Disable]`) and selects that layer in the Inspector.
- **Expanded Drawer (`248 pt`, or `464 pt` with Log View enabled):**
  - **Wide (`≥ 1440 pt`):** 3 side-by-side columns (`Timing` | `Engine` | `Plugins`).
  - **Below `1440 pt`:** Tab bar (`Timing | Engine | Plugins`).
  - *Timing:* 300-frame rolling `median / p95` tabular rows for `Capture`, `Unpack`, `Preprocess`, `Inference`, `Control (Wasm)` (amber if `p95 > 0.5 ms`), `Postprocess`, `Composite`, `Pack`, `Output`, divider, `Total Active`, `UI CPU Delta`, `Unattributed GPU`, and `GPU TIMESTAMP_QUERY` / `CPU Estimate` pill.
  - *Engine:* `Active Model`, `Model input`, `Digest (sha256:…)`, `Resolution`, `Mirror preview`, `Mirror output`, `Active EP`, `Capabilities (matting lag N)`, `PipelineCache`, `Preview drops`, `30 fps sheds`, `Last Warmup`.
  - *Plugins:* `[Manage Plugins]` (+ `[Install System Dependencies…]` on non-MAS builds) and status list showing tier (`Tier 1 WGSL` / `Tier 2 Wasm`), trust (`Bundled` / `Unverified`), state (`Active` / `Trapped`), traps, and overruns.
  - *Pinned Bottom Log View:* Explicit `Disable | Enable` segmented toggle (default **Disabled** = zero CPU/memory collection). When enabled: severity filter pills (`Error`, `Info`, `Debug`), channel filter pills (`AI`, `GPU`, `I/O`, `Plugins`, `UI`, `ORT`, `Guest`), `[Copy]` (2 s `Copied` confirmation), `[Clear]`, and read-only selectable `160 pt` monospace log well.

### 5.7 Native macOS Modal Sheets (`modals.rs`)

All modals adopt native `12 pt` rounded Liquid Glass sheet framing over a darkened scrim (`rgba(0,0,0,0.45)` Light / `rgba(0,0,0,0.65)` Dark), trap focus cleanly, and restore focus to their triggering control on close:

1. **Plugin Manager (`560–680 pt` wide):** 3 tabs (`Marketplace`, `GitHub` *[Direct/Linux/Windows only]*, `Installed (N)`), persistent background-job status strip when switching away from `GitHub`, search bar + `[Check Updates]`, `40×40` icon/monogram list items (`32×32` on compact widths), `[+ Add Layer]` primary CTA, inline 2-step uninstall confirm, user plugins path footer + `[Close]`.
2. **GIPHY GIF & Sticker Search (`560–640 pt` wide):** Segmented `GIFs | Stickers | Downloaded` tabs, search bar + `[Search]`, 5-column responsive thumbnail grid, downloading spinner state, `[Load More]` + near-bottom infinite scroll, `Downloaded` tab `[Delete]` mode with corner checkmarks + `[Delete Selected]` / `[Cancel]`, `Powered by GIPHY` attribution + `[Close]`.
3. **AI Model Manager (`520–640 pt` wide):** Tier tabs (`Best Quality | Balanced | Fast | Low-Tier | Custom .onnx`), 2-column metadata grid (License, Input, Size, Optimization, Status), license link + dGPU/CPU suitability warning, export resolution (`384 / 512 / 1024`) & precision (`FP16 / FP32`) options for custom checkpoints, animated progress bar, selectable monospace Activity Log + `[Copy]`, `[Download & Optimize]` / `[Use]` / `[Disable]` / 2-step `[Delete]` (and for RVM GPL-3.0: strictly `[Open Releases ↗]` + `[Import .onnx…]` + `[Convert]`, zero download button).
4. **Enable GreenCam Virtual Camera (`CMIOExtension`) Sheet (`520 pt` wide, macOS App Store):** App icon + 2-step System Settings approval instructions, local-processing privacy note, `[Open System Settings…]`, `[Check Status]`, and `[Use Preview Window Instead]` fallback link.
5. **Unsaved-Look Quit Sheet (`400 pt` wide):** Prompt `"Unsaved changes to '<Look>'"`, inline Save As name field when `<Look> == Default` (read-only), `[Save & Quit]` (disabled until name is valid), de-promoted `[Discard & Quit]`, `[Cancel]` (initial focus when no name input is needed).

### 5.8 macOS Ecosystem Surfaces

- **Menu Bar Extra Popover (`320 pt` wide, [`crates/greencam-io/src/macos/tray.rs`](../../crates/greencam-io/src/macos/tray.rs)):** Monochrome template menu-bar icon (adds subtle dot indicator when live). Clicking opens a Liquid Glass popover with: app header + live tally pill + master `[Start]` / `[Stop]` button, `Active Look` quick radio list, quick Camera & Output selectors, `Open GreenCam OSS` (`⌘O`), and `Quit GreenCam OSS` (`⌘Q`).
- **M10 Detached Clean GPU Preview Window ([`crates/greencam-ui/src/frontend/egui/preview_window.rs`](../../crates/greencam-ui/src/frontend/egui/preview_window.rs)):** Standard resizable macOS window titled **`GreenCam Virtual Camera Preview`**, initial size matching active output preset clamped to 80% of primary monitor, solid `#000000` interior blitting the clean post-compositor `preview_slot` directly on GPU (zero Studio controls, gizmos, guides, or Compare override).

---

## 6. Dynamic Flows & State Machines (Beyond Static Assets)

Static screens in Stitch capture key states; the dynamic behaviors below define how GreenCam OSS moves, transitions, and recovers in production.

### 6.1 Primary Output CTA & 7-State Status Machine

```mermaid
stateDiagram-v2
    [*] --> PreviewOnly : "Ready (no vcam/popup live)"
    PreviewOnly --> Starting : "Click Start / Shift+Cmd+B"
    Starting --> VirtualCameraOn : "CMIO / Sink Ready"
    Starting --> PreviewWindowOn : "M10 Preview Window Opened"
    Starting --> Retrying : "DeviceBusy or DeviceLost"
    Starting --> NeedsSetup : "NeedsSystemInstall"
    Starting --> Denied : "PermissionDenied"
    VirtualCameraOn --> PreviewOnly : "Click Stop"
    PreviewWindowOn --> PreviewOnly : "Click Stop or Close Popup (Cmd+W)"
    Retrying --> VirtualCameraOn : "Auto-retry succeeds"
    Retrying --> PreviewOnly : "Click Stop retrying"
    NeedsSetup --> PreviewOnly : "Extension approved + Check Status"
    Denied --> PreviewOnly : "TCC granted + Check Status"
    VirtualCameraOn --> GpuRecovering : "GpuDeviceLost (TDR)"
    PreviewOnly --> GpuRecovering : "GpuDeviceLost (TDR)"
    GpuRecovering --> GpuRecovered : "Device rebuilt + shaders quarantined"
    GpuRecovered --> PreviewOnly : "Click Re-enable all"
```

- **State-to-Control Truth Table:**
  - `PreviewOnly`: CTA = `▶ Start` (Fresh Pine), Tally = `○ Preview only`.
  - `Starting`: CTA = `↻ Starting…` (disabled neutral), Tally = `↻ Connecting…`.
  - `VirtualCameraOn`: CTA = `■ Stop` (neutral), Tally = `● Virtual camera on — <sink>` (Fresh Pine).
  - `PreviewWindowOn`: CTA = `■ Stop` (neutral), Tally = `● Preview window on` (Fresh Pine).
  - `Retrying` (`DeviceBusy` / `DeviceLost`): CTA = `✕ Stop retrying` (Amber), countdown `retrying in Ns` (Blue mono), Tally = `▲ Camera Busy` / `▲ Disconnected` (Amber), inline remediation row visible.
  - `NeedsSetup`: CTA = `▶ Start` or hidden if no fallback, Tally = `▲ Setup Required`, inline remediation row opens **Enable GreenCam Virtual Camera** sheet (MAS) or command chip (Linux).
  - `Denied`: CTA = hidden (`Cta::None`), Tally = `⊘ Permission Denied (tcc/consent/portal/policy)`, inline remediation row provides `[Open System Settings…]`.

### 6.2 Two-Phase GPU Device Lost (`TDR`) Recovery

1. **Phase 1 (`Recovering`):** Pipeline emits `SinkState::GpuDeviceLost`. Top banner shows `↻ Recovering GPU…` with non-blocking copy; preview pauses cleanly without white flash; both main presenter and M10 popup presenter rebuild swapchains and pipelines on the new device generation (never submitting cross-generation commands).
2. **Phase 2 (`Recovered`):** Once the GPU rebuild finishes (`SinkState::Ready`), offending plugin shaders remain safely quarantined in passthrough and the banner transitions to amber `▲ GPU Recovered` with `[Re-enable all]`. If any shader has trapped `≥ 2` times in the session, the button copy escalates automatically to `[Re-enable (may crash again)]`.

### 6.3 Composable Layer Stack Drag-and-Drop & Keyboard Reorder

- **Pointer Drag Flow (`layer_stack.rs`):**
  1. Pressing and dragging a layer's `DragGrip` (`Sense::drag()`) records `drag_grab_offset_y` so the card stays anchored under the cursor with zero initial jump.
  2. The dragged card lifts onto `egui::Order::Foreground` with a `1.5 px` Fresh Pine stroke and soft elevation shadow (`0 4px 12px rgba(0,0,0,0.22)`).
  3. An inset pine-tinted drop-slot placeholder (`ACCENT_SIGNAL` 8% fill, 55% stroke) appears at the computed insertion index (`compute_drag_target`, calculated against undisplaced sibling heights so thresholds never oscillate).
  4. Displaced sibling cards slide smoothly toward their new resting `y` positions using frame-rate-independent exponential ease-out (`alpha = 1 - exp(-18.0 * dt)`, snapping cleanly within `0.5 pt`). When `Reduce Motion` is enabled, cards snap in 1 frame.
  5. Releasing commits a single `MoveLayer { instance_id, target }` command (one Undo entry) and fires an AccessKit announcement (`"Moved Tint Color to position 2 of 3"`).
- **WAI-ARIA Keyboard Reorder:** The entire layer list is **one Tab stop** (roving tabindex). While focused on a row: `↑`/`↓` moves selection; `Space` toggles enabled; `Shift+Space` grabs the row (`↑`/`↓` moves it live, `Space` drops, `Esc` cancels); `⌥↑`/`⌥↓` quick-moves by one slot; `Delete`/`Backspace` removes; `Enter` moves focus directly into the Inspector.

### 6.4 Live Viewport Gizmos, Mirror Truth Table & Hold-to-Compare (`\`)

- **Display Mirror Truth Table (`viewport.rs`):** The compositor mirrors before plugins whenever `mirror_preview || mirror_output`. The preview renderer applies a draw-time UV flip strictly according to:

| `mirror_preview` | `mirror_output` | `compare_hold` (`\`) | Preview Display Flip (`display_mirrored`) | M10 Preview Window / Virtual Cam Output Flip | Divergent Caption Shown |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `false` | `false` | `false` | `false` | `false` | None |
| `true` | `false` | `false` | `false` *(baked)* | `true` *(un-flips for viewers)* | `"Preview mirrored · Output normal"` |
| `false` | `true` | `false` | `true` *(un-flips self-view)* | `false` *(baked)* | `"Preview normal · Output mirrored"` |
| `true` | `true` | `false` | `false` *(both mirrored)* | `false` *(both mirrored)* | None |
| `true` | `any` | `true` | `true` *(raw `CameraBase`)* | Unchanged (never shows raw feed) | Unchanged |
| `false` | `any` | `true` | `false` *(raw `CameraBase`)* | Unchanged (never shows raw feed) | Unchanged |

- **Gizmo Interaction:** Clicking selects the topmost (`Foreground`-first) overlapping gizmo; clicking empty video space clears gizmo selection (`SelectLayer(None)`). Dragging the body moves in visually consistent preview coordinates (mirror-aware); dragging any of the 4 corner handles resizes with aspect ratio locked by default (holding `Shift` temporarily unlocks aspect ratio). Releasing the drag sends `dragging: false` to coalesce the entire move/resize into **one** Undo entry. While the viewport well has keyboard focus, Arrow keys nudge `±1%` (`Shift+Arrow` nudges `±5%`).
- **Hold-to-Compare (`\`):** Holding the `\` key (or holding pointer-down on the `Compare (\)` toolbar button) swaps only the main Studio viewport texture to raw `CameraBase` for instant before/after inspection. Releasing restores the composited output immediately. The live Virtual Camera and M10 Preview Window **never** leak raw `CameraBase` during Compare.

### 6.5 Look Lifecycle, Undo Coalescing & Unsaved-Look Quit Flow

- **Explicit Save/Revert Model:** Edits mutate an in-memory Look draft (marked with amber `*` beside the Look name) while publishing instantaneously to the live GPU pipeline. Nothing silently overwrites a saved Look on disk.
- **Read-Only `Default` Look:** Clicking `Save` (or `⌘S`) while `Default` is loaded automatically opens the inline `Save As…` name input instead of overwriting `Default`.
- **Undo / Redo Coalescing:** Continuous controls (opacity, manifest sliders, Cutout Edge sliders, gizmo drags) commit one Undo snapshot at interaction boundaries (`drag_stopped` or discrete key commit), preventing undo-stack flood. Loading or reverting a Look pushes a 4-second bottom-right Undo toast (`"Loaded 'Studio Call' — [Undo]"`).
- **Unsaved-Look Quit Flow:** Pressing `⌘Q` or closing the app while dirty opens the Unsaved-Look Quit sheet. If the draft becomes clean while the sheet is open (via shortcut), it self-dismisses cleanly. If `Save & Quit` fails (e.g., I/O error), the sheet stays open showing the error without discarding the draft. Initial focus lands on the name field (if `Default`) or `Cancel` (never `Discard & Quit`), and `Escape` or backdrop click cancels and restores focus to the triggering control.

### 6.6 AI Model Lifecycle & Hardware Suitability Flow

- **Download → Verify → Optimize Pipeline:** Clicking `Download & Optimize` streams progress across deterministic phases: `0–60%` HTTPS download (`downloaded / total MB`), `62%` SHA-256 integrity verification, `65–99%` `onnxsim` graph optimization (when required), `100%` `Ready` / `Active`. Closing the AI Model Manager modal **never** cancels an in-flight download; progress continues visibly on the corresponding card in the right-rail `AI Models` tab.
- **CPU Fallback & Decoupled 30 Hz:** If no GPU/CoreML execution provider is available, inference clamps automatically to `M256` (`Detailed 512` disabled with `M256 clamped` badge) and surfaces `CPU fallback` in both the right rail and Layers footer. If matting exceeds frame-rate cadence, inference decouples cleanly to 30 Hz while keeping camera passthrough at 60 fps and surfacing `Decoupled 30 Hz`.
- **RVM (`GPL-3.0`) Manual Import:** Displays attribution, license notice, recommended filenames, `[Open Releases ↗]` (opens browser), `[Import .onnx…]` (native `NSOpenPanel`), and `[Convert]`. Zero in-app download URL or download button exists anywhere in the UI.

### 6.7 Plugin Manager Background Job & Escape Precedence Flow

- **Persistent Background Jobs (Direct / Cross-Platform builds):** Installing a plugin from GitHub runs asynchronously: URL validation → pre-download risk acknowledgment checkbox → download into `.staging/` → manifest & WGSL/Wasm validation → multi-plugin checkbox selector (if repo contains multiple `.gcplug` bundles) → atomic install + hot-reload into `Installed (N)`.
- **Tab Switching Continuity:** Switching to `Installed` or `Marketplace` while a GitHub job runs displays a compact live status strip above the tab body and updates the `GitHub` tab badge (`Spinner` → green `Check` / crimson `Cross` unread dot until visited).
- **Escape Key Precedence Ladder:** Pressing `Escape` resolves inner states before closing the sheet: (1) cancel inline uninstall confirm → (2) dismiss risk-acknowledgment card → (3) discard `.staging/` multi-plugin selection → (4) close modal (leaving active background downloads running).

### 6.8 GIPHY Search Async Pagination & Local Delete Flow

- **Remote Search (`GIFs` / `Stickers`):** Typing a query + `Enter` or clicking `Search` fetches page 0 (`GIF_PAGE_SIZE`). Thumbnails decode asynchronously under a strict concurrency cap (`MAX_CONCURRENT_THUMBNAILS`) so frame time stays flat. Scrolling within `48 pt` of the bottom (or clicking `Load More`) expands buffered tiles and fetches the next remote page automatically. Clicking a tile downloads the full GIF into GreenCam's local cache, assigns it to the layer's `file` param, and closes the sheet.
- **Local Library (`Downloaded`):** Lists previously downloaded GIFs offline with zero network traffic. Clicking `[Delete]` enters multi-select delete mode (corner checkboxes on each tile + `[Delete Selected]` crimson pill + `[Cancel]`). Confirming removes selected files from disk and purges their decoded thumbnails immediately.

### 6.9 macOS Window Close, Menu Bar Extra & M10 Preview Window Lifecycle

- **Main Window Close (`⌘W` / Red Traffic Light):** When virtual camera output or background tray mode is active, closing the main window hides Studio to the **Menu Bar Extra** without interrupting the live virtual camera feed (and displays a brief status confirmation on first hide). Clicking `Open GreenCam OSS` from the Menu Bar Extra restores the window and resumes camera capture cleanly if paused.
- **M10 Preview Window Dual-Window Lifecycle:** Clicking `Start` in Preview Window mode opens at most one `GreenCam Virtual Camera Preview` window (re-clicking focuses the existing window). Main Studio UI and Preview Window encode into **one combined UI `CommandEncoder` submit/poll per tick**, preserving AM-29 (`≤ 2` GPU submits/frame). The popup bypasses the main Studio's idle cadence governor while unminimized so Screen Sharing / Window Capture receives every rendered frame. Pressing `⌘W` while the popup is focused closes only the popup and resets Studio CTA to `Start`; pressing `⌘Q` targets the main Studio's Unsaved-Look Quit guard and tears down the popup before exiting.

---

## 7. Keyboard Shortcuts, Focus Order & Accessibility (VoiceOver / AccessKit)

### 7.1 Global & Regional Shortcuts

| Shortcut | Scope | Action |
| :--- | :--- | :--- |
| `F6` / `⇧F6` | Global | Cycle focus across the 5 studio regions (`IoBar → Layers → Viewport → Inspector → Diagnostics`) |
| `⌘1` – `⌘5` | Global | Jump directly to region 1–5 (`⌘5` also toggles Diagnostics drawer open) |
| `⌘Z` / `⇧⌘Z` | Global | Undo / Redo Look draft edits |
| `⌘S` / `⇧⌘S` | Global | Save Look (redirects `Default` to Save As) / Save Look As… |
| `⇧⌘R` | Global | Revert Look draft to last saved state |
| `\` (hold) | Global | Hold-to-compare raw `CameraBase` in main viewport |
| `⌘+` / `⌘-` / `⌘0` | Global | Step UI Scale up / down / reset to `100%` (`1.0 / 1.25 / 1.5 / 2.0`) |
| `↑` / `↓` / `Space` / `Enter` / `⌫` | Layers list (focused) | Navigate roving selection / toggle enabled / focus Inspector / remove layer |
| `Shift+Space` → `↑/↓` → `Space`/`Esc` | Layers list (focused) | WAI-ARIA keyboard drag-and-drop reorder |
| `⌥↑` / `⌥↓` | Layers list (focused) | Quick-move selected layer up / down one position |
| `←/→/↑/↓` (`Shift` 5×) | Viewport well (focused) | Nudge selected gizmo `±1%` (`±5%` with `Shift`) |
| `←/→`, `PgUp/PgDn`, `Home/End`, Double-click, `Shift` | Inspector slider (focused) | `±1` step, `±10` steps, `min/max`, reset to manifest default, `0.1×` fine drag |
| `Esc` | Popovers / Sheets | Cancel active inline confirm or drag, then dismiss topmost modal and return focus |

### 7.2 VoiceOver & AccessKit Rules

- Every icon-only control carries a localized AccessKit label and visible hover tooltip from `StringTable`, with a `≥ 28×28 pt` hit rect across all UI scales (`100%`–`200%`).
- The live video well exposes `WidgetType::Image` with dynamic accessible name `"Live preview, 1920×1080, mirrored"`.
- Live-region announcements (`status_text`) retain their last value across frames so steady 60 fps ticks emit **zero** redundant VoiceOver chatter; retry countdown ticks are explicitly silent to screen readers.

---

## 8. Reconstruction & Performance Guardrails

When implementing this redesign in [`crates/greencam-ui`](../../crates/greencam-ui/src/frontend/egui/theme.rs):

1. **Zero hot-path regressions:** All render-loop performance contracts in `AGENTS.md` and [`greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) §5 remain binding (`total active frame time p95 ≤ 11.5 ms`, zero per-frame allocations, zero whole-frame CPU copies, `≤ 2` GPU submits per frame).
2. **Pure presentation panels:** Panels in `crates/greencam-ui/src/frontend/egui/panels/` remain stateless views emitting `UiCommand` / `PanelIntent` with zero `std::fs` or pipeline calls and zero inline user-facing string literals (all copy via `StrKey` / `StringTable`).
3. **Verification gates for code PRs implementing this redesign:**
   - `cargo fmt --all -- --check`
   - `cargo clippy --locked --all-targets --all-features -- -D warnings`
   - `python3 scripts/test-launcher.py` (including headless panel rendering tests across `1024×768` & `1440×900` × scales `1.0 / 1.5 / 2.0`, WCAG AA tests for both Light & Dark `ThemePalette`, and `ui_boundary_scan`)
   - `cargo bench` (before/after median and p95 frame-time measurements)
   - `python3 scripts/check-docs.py --strict`
   - `rayloc scan --staged`

---

## 9. Implementation Architecture Ruling (Approved)

Approved on `2027-01-01`: **Option 1 — Upgrade `egui 0.35` + Custom 2.5D Widget Kit + Native OS Chrome & Vibrancy in `greencam-io`.**

### 9.1 Framework Trade-Off Summary

| Candidate | Verdict | Primary Technical Reason |
| :--- | :--- | :--- |
| **Upgraded `egui 0.35` + 2.5D Widget Kit + `greencam-io` Native Chrome** | **Approved** | Preserves locked `wgpu 31.0.1` zero-copy `PreviewSlot` blit, M10 combined-submit (`≤ 2` submits/frame, `AM-29`), MSRV `1.92`, Apache-2.0 license, TDR atlas survival, AccessKit/VoiceOver, and all existing UI integration tests across macOS, Windows, and Linux. |
| `iced` (`0.14+`) | Rejected | Encapsulates its own `wgpu::Device` and lags `wgpu 31`; zero-copy video requires 3-OS unsafe HAL texture bridging and risks 3 submits/frame plus full ~18k LOC frontend rewrite. |
| Standalone `gpui` (Zed) | Rejected | Uses private Metal/DX11/Blade backends rather than `wgpu 31`; requires custom 3-OS GPU handle bridging, pre-1.0 API churn, and full frontend rewrite. |
| `Tauri v2` (WebView + `wgpu` cutout) | Rejected | Fragile 3-OS transparent child-window compositing (Windows WebView2 z-order/resize lag, Linux WebKitGTK NVIDIA DMABUF issues, broken interactive gizmo sync, +150 MB RAM). |
| `Slint` | Disqualified | Dual GPLv3 / commercial license conflicts with Apache-2.0 workspace boundary without a commercial license, plus full frontend rewrite. |
| Hybrid `SwiftUI` (macOS) + `egui` (Win/Linux) | Deferred fallback | Permanent 2× UI maintenance and Swift/Rust FFI + `IOSurface` bridge; only reconsidered if Apple App Review specifically mandates AppKit/SwiftUI chrome. |

### 9.2 Four-Phase Implementation Blueprint

1. **Phase 1 — Design System Foundation (`crates/greencam-ui/src/frontend/egui/`):**
   - Replace single `studio_dark_visuals()` in `theme.rs` with dual `ThemePalette::light()` / `ThemePalette::dark()` (WCAG 2.1 AA unit-tested for both polarities, `reduce_transparency` and `reduce_motion` hooks).
   - Add real `Regular` / `Medium` / `SemiBold` proportional fonts (OS system font loading via `greencam-io` with bundled OFL `Inter` + `Source Code Pro` fallback — eliminating faux-bold `+0.6 px` overpaint).
   - Build reusable 2.5D primitives in `frontend/egui/widgets/`: `tactile_button` (vertical micro-sheen mesh, top catchlight, rim, `epaint::Shadow`), `pill_toggle`, `segmented_tabs` (sunken track + floating 2.5D thumb), `tactile_slider` (2.5D circular thumb + sunken mono value pill), `elevated_card`, `sunken_well`, and `sheet_frame`.
2. **Phase 2 — Native OS Chrome & Vibrancy (`crates/greencam-io/`):**
   - **macOS:** Transparent full-size content view (`titlebar_transparent(true)`, `fullsize_content_view(true)`) placing native traffic lights inside the `54 pt` unified toolbar, `NSVisualEffectView` vibrancy respecting `Reduce Transparency`, expanded native macOS Menu Bar, and native Menu Bar Extra popover.
   - **Windows 11:** Mica / Acrylic window backdrop (`DwmSetWindowAttribute`) and OS appearance sync.
   - **Linux:** Clean Wayland/X11 translucent/opaque styling with physical-pixel hairline snapping.
   - Strictly zero `#[cfg(target_os)]` outside `crates/greencam-io/` (`9.7-4`).
3. **Phase 3 — Panel & Sheet Revamp (`crates/greencam-ui/src/frontend/egui/panels/`):**
   - Reposition `io_bar.rs` into the 3-zone `54 pt` Quiet Broadcast Desk toolbar (using transparent-corner GreenCam OSS logo asset), upgrade `layer_stack.rs`, `viewport.rs`, `inspector.rs`, `diagnostics.rs`, and `modals.rs` to the new 2.5D widget kit, and add `cfg(feature = "mac_app_store")` edition-gating + `CMIOExtension` onboarding sheet.
4. **Phase 4 — Verification & Frame-Budget Gates:**
   - Extend headless tests across `1024×768` & `1440×900` × scales `1.0 / 1.5 / 2.0`, verify both Light and Dark WCAG AA contrast suites, run `cargo bench` (`ui_delta` + total active frame `p95 ≤ 11.5 ms`), and verify live on macOS, Windows 11, and Linux.
