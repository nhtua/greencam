---
name: "GreenCam OSS — Quiet Broadcast Desk"
description: "Canonical macOS 26 Tahoe design system for GreenCam OSS (Apple Mac App Store). Pairs warm-alabaster Liquid Glass chrome, tactile 2.5D layered controls, and generous whitespace around a recessed pure-black 16:9 live camera stage with Fresh Pine Green accents."
---

# GreenCam OSS — Design System (`Quiet Broadcast Desk`)

**Visual reference sheet:** [`docs/2027-redesign/references/00-design-system.png`](docs/2027-redesign/references/00-design-system.png) (`1440×1220` — Light & Dark palettes, WCAG ratios, typography ladder, concentric geometry, and live 2.5D component specimens).

## 1. Visual Philosophy & Core Thesis

GreenCam OSS is a native macOS 26 Tahoe real-time virtual camera, AI background matting, and composable layer-stack studio targeting the Apple Mac App Store.

- **Stage-First Contrast ("Black Well Pop-Out"):** The live 16:9 camera preview sits inside a recessed, solid pure-black (`#000000`) concentric-rounded container (`14 px` radius, `16 px` outer breathing margin). Surrounding chrome stays airy and calm (warm alabaster Liquid Glass in Light Mode; neutral warm slate glass in Dark Mode) so the live video frame visually pops out and skin tones, chroma keys, and AI cutout edges stay color-accurate.
- **2027 Tactile 2.5D Craft (No Flat Bootstrap Boxes):** Instead of dated flat white rectangles with 1 px grey borders, controls use subtle **2.5D physical depth** inspired by macOS 26 Tahoe, Screen Studio, Things 3, and Raycast:
  - Soft multi-layer elevation shadows (`contact` + `ambient`) that lift interactive cards and buttons gently off the warm desk.
  - Whisper-thin translucent rims (`rgba(24, 26, 27, 0.08)` Light / `rgba(255, 255, 255, 0.08)` Dark) paired with a crisp **top specular inner catchlight** (`inset 0 1px 0 rgba(255, 255, 255, 0.85)` Light / `rgba(255, 255, 255, 0.14)` Dark).
  - Subtle vertical micro-sheen on buttons (`#FFFFFF → #F6F5F1` secondary; `#21926A → #166E4F` primary Fresh Pine) with a tactile depressed press state (`translateY(0.5px)` + softened shadow).
  - Gently **sunken warm-stone tracks** (`#E9E7E0` Light / `#121316` Dark with soft inner top shadow) for segmented controls, tabs, sliders, and text inputs, paired with elevated floating 2.5D active thumbs.
- **Generous Breathing Room:** Every card carries `14–16 px` internal padding; every button and capsule carries `12–16 px` horizontal × `7–9 px` vertical padding (`min-height: 32 px` standard, `28 px` compact). Text and icons never crowd borders.
- **Restrained Organic Brand Accent:** Zero neon, zero cyberpunk glow, zero purple presets. **Fresh Pine Green** (`#1B7F5C` Light / `#269B6A` Dark) is reserved strictly for primary CTAs (`Start`, `Save`, `+ Add Layer`), active toggle switches, selected layer/model rings, and live camera tally dots.

## 2. Brand Identity & App Icon

- **Official App Name:** `GreenCam OSS`
- **Source Mark:** [`crates/greencam-ui/assets/icon-512x512.png`](crates/greencam-ui/assets/icon-512x512.png) (layered emerald/teal rounded frames + dark-slate webcam lens with bright emerald iris ring, dual signal arcs, and white four-point sparkle).
- **Quiet Broadcast Desk Surface Treatment:** Exterior dark-navy corners (`#0D152A`) are stripped to alpha transparency (`assets/greencam-logo.png` in Stitch) so the mark sits directly on warm alabaster (`#F5F4F0`) Light Mode chrome and deep slate (`#161719`) Dark Mode chrome with zero dark square backdrop.
- **Toolbar Placement:** `28 × 28 pt` leading identity mark after native macOS traffic lights (`● ● ●`), non-interactive identity chrome.
- **macOS App Icon (Icon Composer):** Layered `.icon` bundle with macOS 26 Tahoe Light, Dark, and Tinted/Clear variants.

## 3. Colors (WCAG 2.1 AA Verified)

Every text-on-surface pair clears **WCAG 2.1 AA ≥ 4.5:1**; every non-text UI border and keyboard focus ring clears **≥ 3.0:1**. When macOS `Reduce Transparency` is enabled (`NSWorkspace.accessibilityDisplayShouldReduceTransparency`), translucent `chrome-glass` surfaces switch instantaneously to `chrome-opaque`.

```yaml
colors:
  video-stage-well: "#000000"
  video-stage-hud: "rgba(22, 24, 27, 0.84)"
  video-stage-guide-line: "rgba(237, 241, 247, 0.35)"
  pine-green: "#1B7F5C"
  pine-green-top: "#21926A"
  pine-green-bottom: "#166E4F"
  pine-green-dark: "#1F7D56"
  pine-green-dark-top: "#248D62"
  pine-green-dark-bottom: "#1C724E"
  amber-warning-light: "#B45309"
  amber-warning-dark: "#B45309"
  light:
    primary: "#1B7F5C"
    on-primary: "#FFFFFF"
    primary-text: "#146C4C"
    primary-container: "#E3F1EA"
    on-primary-container: "#0E4A34"
    secondary: "#525754"
    on-secondary: "#FFFFFF"
    secondary-container: "#ECEAE4"
    on-secondary-container: "#181A1B"
    error: "#C62828"
    on-error: "#FFFFFF"
    error-text: "#B91C1C"
    error-container: "#FDECEC"
    on-error-container: "#7F1D1D"
    warn: "#B45309"
    on-warn: "#FFFFFF"
    warn-text: "#9A4607"
    info-text: "#1D5FA7"
    focus-ring: "#0066CC"
    background: "#F3F2ED"
    on-background: "#181A1B"
    chrome-glass: "rgba(247, 246, 242, 0.82)"
    chrome-opaque: "#F7F6F2"
    surface: "#FFFFFF"
    surface-top: "#FFFFFF"
    surface-bottom: "#F6F5F1"
    surface-well: "#E9E7E0"
    surface-dim: "#E5E3DC"
    surface-bright: "#FFFFFF"
    surface-container-lowest: "#FFFFFF"
    surface-container-low: "#F3F2EE"
    surface-container: "#ECEAE4"
    surface-container-high: "#E4E2DA"
    surface-container-highest: "#D8D6CE"
    on-surface: "#181A1B"
    on-surface-variant: "#525754"
    text-muted: "#666B68"
    outline: "#767B78"
    outline-variant: "rgba(24, 26, 27, 0.09)"
  dark:
    primary: "#1F7D56"
    on-primary: "#FFFFFF"
    primary-text: "#52D196"
    primary-container: "#1B3128"
    on-primary-container: "#BBE8D0"
    secondary: "#A3A6AC"
    on-secondary: "#1B1C1F"
    secondary-container: "#222429"
    on-secondary-container: "#E6E6E3"
    error: "#DC2626"
    on-error: "#FFFFFF"
    error-text: "#F87171"
    error-container: "#38181A"
    on-error-container: "#FFDAD6"
    warn: "#B45309"
    on-warn: "#FFFFFF"
    warn-text: "#F5B841"
    info-text: "#6CB2FA"
    focus-ring: "#38BDF8"
    background: "#1B1C1F"
    on-background: "#E6E6E3"
    chrome-glass: "rgba(30, 32, 36, 0.86)"
    chrome-opaque: "#1E2024"
    surface: "#222429"
    surface-top: "#27292F"
    surface-bottom: "#23252A"
    surface-well: "#16171A"
    surface-dim: "#16171A"
    surface-bright: "#2A2D33"
    surface-container-lowest: "#16171A"
    surface-container-low: "#1E2024"
    surface-container: "#222429"
    surface-container-high: "#27292F"
    surface-container-highest: "#2E3138"
    on-surface: "#E6E6E3"
    on-surface-variant: "#A3A6AC"
    text-muted: "#9498A0"
    outline: "#727782"
    outline-variant: "rgba(255, 255, 255, 0.055)"
```

### 2.5D Surface & Elevation Recipe

| Elevation Role | Light Mode Recipe | Dark Mode Recipe (Soft Smoked Glass) |
| :--- | :--- | :--- |
| **Tactile Primary Button (2.5D)** | Fill `linear-gradient(180deg, #21926A, #166E4F)`, top catchlight `inset 0 1px 0 rgba(255,255,255,0.30)`, border `1px solid rgba(11,66,46,0.42)`, shadow `0 1px 2px rgba(14,74,52,0.24), 0 4px 10px rgba(27,127,92,0.18)` | Fill `linear-gradient(180deg, #248D62, #1C724E)`, top catchlight `inset 0 1px 0 rgba(255,255,255,0.14)`, border `1px solid rgba(255,255,255,0.08)`, shadow `0 1px 3px rgba(0,0,0,0.22)` |
| **Tactile Secondary Button / Pill (2.5D)** | Fill `linear-gradient(180deg, #FFFFFF, #F4F3EE)`, top catchlight `inset 0 1px 0 #FFFFFF`, border `1px solid rgba(24,26,27,0.15)`, shadow `0 1px 2px rgba(24,26,27,0.09), 0 3px 8px rgba(24,26,27,0.06)` | Fill `linear-gradient(180deg, #27292F, #23252A)`, top catchlight `inset 0 1px 0 rgba(255,255,255,0.06)`, border `1px solid rgba(255,255,255,0.065)`, shadow `0 1px 2px rgba(0,0,0,0.18)` |
| **Elevated Card (Layer / Model / Inspector Group)** | Fill `#FFFFFF`, top catchlight `inset 0 1px 0 rgba(255,255,255,0.90)`, border `1px solid rgba(24,26,27,0.10)`, shadow `0 1px 3px rgba(24,26,27,0.06), 0 6px 16px rgba(24,26,27,0.05)` | Soft smoked glass fill `#222429` (subtle ~4% lift off `#1B1C1F` desk), whisper rim `1px solid rgba(255,255,255,0.055)`, soft catchlight `inset 0 1px 0 rgba(255,255,255,0.045)`, feather shadow `0 1px 3px rgba(0,0,0,0.16), 0 4px 12px rgba(0,0,0,0.10)` (never heavy floating slabs) |
| **Sunken Well (Segmented Track / Input / Slider Track / Log Box)** | Fill `#E9E7E0`, inner shadow `inset 0 1px 2px rgba(24,26,27,0.10)`, bottom catchlight `0 1px 0 rgba(255,255,255,0.75)` | Fill `#16171A`, gentle inner shadow `inset 0 1px 2px rgba(0,0,0,0.28)`, bottom rim `0 1px 0 rgba(255,255,255,0.04)` |
| **Floating Sheet / Popover** | Frosted `rgba(252,251,248,0.92)` + `blur(28px)`, border `1px solid rgba(24,26,27,0.10)`, shadow `0 16px 40px rgba(24,26,27,0.16), 0 2px 8px rgba(24,26,27,0.06)` | Frosted `rgba(30,32,37,0.92)` + `blur(28px)`, border `1px solid rgba(255,255,255,0.075)`, shadow `0 14px 32px rgba(0,0,0,0.38), 0 2px 8px rgba(0,0,0,0.22)` |

## 4. Typography

Native macOS **SF Pro** (`Inter` in Stitch HTML) for controls, labels, and headings; **SF Mono** (`Source Code Pro` in Stitch HTML) with `tabular-nums` for FPS, millisecond timing, VRAM, slider values, and logs. Minimum legibility floor is `12 px`.

```yaml
typography:
  sheet-title:
    fontFamily: "Inter"
    nativeFont: "SF Pro Display"
    fontSize: 16px
    fontWeight: 600
    lineHeight: 22px
    letterSpacing: -0.25px
  panel-heading:
    fontFamily: "Inter"
    nativeFont: "SF Pro Text"
    fontSize: 14px
    fontWeight: 600
    lineHeight: 19px
    letterSpacing: -0.15px
  card-title:
    fontFamily: "Inter"
    nativeFont: "SF Pro Text"
    fontSize: 13px
    fontWeight: 600
    lineHeight: 18px
    letterSpacing: -0.05px
  body:
    fontFamily: "Inter"
    nativeFont: "SF Pro Text"
    fontSize: 13px
    fontWeight: 400
    lineHeight: 18px
    letterSpacing: 0px
  control-label:
    fontFamily: "Inter"
    nativeFont: "SF Pro Text"
    fontSize: 13px
    fontWeight: 500
    lineHeight: 16px
    letterSpacing: 0px
  caption:
    fontFamily: "Inter"
    nativeFont: "SF Pro Text"
    fontSize: 12px
    fontWeight: 500
    lineHeight: 16px
    letterSpacing: 0px
  mono-metric:
    fontFamily: "Source Code Pro"
    nativeFont: "SF Mono"
    fontSize: 12px
    fontWeight: 500
    lineHeight: 16px
    letterSpacing: 0px
    fontVariantNumeric: "tabular-nums"
```

## 5. Layout, Concentric Geometry & Padding Floors

Spacing adheres to a strict **4 px base grid**, and corner radii step down concentrically per macOS 26 Tahoe HIG:

```yaml
spacing:
  xs: 4px
  sm: 8px
  md: 12px
  lg: 16px
  xl: 24px

rounded:
  xs: 6px
  sm: 8px
  DEFAULT: 10px
  md: 12px
  lg: 14px
  xl: 18px
  full: 9999px
```

### Padding & Geometry Contract (Zero Cramped Controls)

| Component | Inner Padding | Corner Radius | Minimum Size |
| :--- | :--- | :--- | :--- |
| Outer macOS Window | — | `18 px` | `1024 × 768 pt` (Narrow down to `800 pt`) |
| Recessed `#000000` Video Stage & Modal Sheets | `16–20 px` (sheets) / `16 px` outer margin (stage) | `14 px` | Flexible center column |
| Inspector Section Cards (e.g. `Cutout Edge`), Layer Cards, AI Model Cards | `14–16 px` (`12 px` compact layer rows) | `12 px` | Full rail width |
| Standard Buttons & Pill Selectors (2.5D) | `14 px` horizontal × `8 px` vertical | `9999 px` (capsule) or `10 px` | `height ≥ 32 px` (`28 px` compact toolbar) |
| Segmented Control Track / Active Thumb | `3 px` track inset; `10 px × 6 px` per segment | `10 px` track / `8 px` thumb | `height ≥ 32 px` |
| Icon-Only Controls & Gizmo Hit Targets | Centered vector glyph | `8 px` or `9999 px` | `≥ 28 × 28 pt` hit rect |

### Modern Quiet Broadcast Desk Toolbar Repositioning

Rather than mirroring the legacy egui flat toolbar row, GreenCam OSS groups top-bar actions into three calm, scannable zones inside a unified `54 px` macOS Tahoe titlebar:
1. **Left — Identity:** Native macOS traffic lights (`● ● ●`) + `28×28` transparent GreenCam OSS logo + `GreenCam OSS` wordmark.
2. **Center — Signal Flow Capsule:** Grouped 2.5D pill bar pairing **Camera Selector** (`FaceTime HD Camera`) → **Output Sink Selector** (`GreenCam Virtual Camera`) + compact circular **`⚙` Camera & Output** settings button right beside them.
3. **Right — Studio Tools & Live Control:** Compact rounded **`Models`** & **`Plugins`** quick pills + `⋯` overflow menu (Help / Doctor in Direct builds) → subtle divider → soft **Status Tally Pill** (`● Virtual camera on` / `○ Preview only`) → elevated 2.5D Fresh Pine **`▶ Start`** (or neutral **`■ Stop`** / amber **`✕ Stop retrying`**) capsule CTA.

## 6. Motion, Accessibility & Mac App Store Rules

```yaml
motion:
  state-change:
    duration: 100ms
    delay: 0ms
    timingFunction: ease-out
  surface-enter:
    duration: 180ms
    delay: 0ms
    timingFunction: cubic-bezier(0.2, 0, 0, 1)
  button-press:
    duration: 60ms
    transform: "translateY(0.5px)"
  layer-reorder-spring:
    decayRate: 18.0
    snapEpsilonPx: 0.5
```

- **Reduced Motion:** Disables springs, bounces, and fades instantaneously.
- **Reduced Transparency:** Replaces Liquid Glass `chrome-glass` with solid `chrome-opaque`.
- **Mac App Store Edition Rules (Guidelines 2.4.5, 2.5.2, 5.1.1):** App Sandbox + `CMIOExtension` via `OSSystemExtensionManager` + System Settings sheet; AI model weights stored as local data assets with size/license disclosure; RVM (`GPL-3.0`) manual import only; third-party GitHub plugin downloads, Doctor/Homebrew installer, and GitHub update banners edition-gated for Direct/Linux/Windows builds.

## 7. Components

Component sticker sheets live in `components/` inside Stitch and must maintain generous padding (`≥ 14 px` card inset, `≥ 12 px × 8 px` button padding) and 2.5D tactile styling:

- **Button** → `@components/button.html` — 2.5D tactile `button-primary` (Fresh Pine capsule), `button-secondary` (alabaster 2.5D), `button-warning` (amber retry), `button-icon` (≥ 28×28), `button-with-icon`, Dark Mode pair
- **Card** → `@components/card.html` — elevated `card-layer` (thumbnail + toggle + `ms` pill), `card-cutout-edge` (spacious 16px-padded slider card), `card-ai-model` (tier + license + single pill CTA), `card-remediation` (soft non-modal notice)
- **Slider** → `@components/slider.html` — sunken track + Pine fill + elevated 2.5D circular thumb + sunken mono value pill (`Feather radius`, `Threshold`, `Layer opacity`)
- **Tabs** → `@components/tabs.html` — sunken segmented track (`Inspector | AI Models`, `All | BG | FG`, `GIFs | Stickers | Downloaded`) with floating 2.5D active thumb
- **Toggle** → `@components/toggle.html` — macOS 26 Tahoe tactile pill toggle switch (`On` Pine / `Off` sunken stone) with soft circular 2.5D knob
