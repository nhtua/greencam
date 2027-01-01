---
type: ui-ux
summary: Complete UI/UX design for the GreenCam Mobile Companion Webapp — Studio Dark tokens, shared logo architecture, wireframes, custom SVG icons, interactive states, orientation-lock sheet, and accessibility contract
status: drafting
date: 2027-01-01
---

# UI/UX Design: GreenCam Mobile Companion Webapp

**Parent spec:** [`2027-01-01-wifi-phone-camera-design.md`](2027-01-01-wifi-phone-camera-design.md) ·
**Implementation plan:** [`../plans/2027-01-01-wifi-phone-camera.md`](../plans/2027-01-01-wifi-phone-camera.md) ·
**Target asset path (Wave 2):** `crates/greencam-companion/assets/index.html` ·
**Desktop palette authority:** [`../../../crates/greencam-ui/src/frontend/egui/theme.rs`](../../../crates/greencam-ui/src/frontend/egui/theme.rs)

---

## 1. Visual Direction & Shared Brand Identity

The companion webapp uses a **Broadcast Studio Hardware Console** aesthetic anchored to GreenCam desktop's Studio Dark design system (`theme.rs`) and its real application icon (`crates/greencam-ui/assets/icon-128x128.png`):

- **Recognizable Shared Logo (Single Source of Truth):**
  - The webapp requests `GET /logo.png`, served by `greencam-companion`'s local HTTPS server directly from `greencam-ui`'s existing embedded `icon-128x128.png` bytes passed in `CompanionConfig` at server start (zero duplicated PNG files and zero reverse crate dependency).
  - The brand mark sits inside a `44×44 px` rounded-square housing (`11 px` radius, `#12151A` backing, `1 px` `rgba(74, 222, 128, 0.25)` rim) next to the **`GreenCam`** wordmark and monospace `STUDIO COMPANION` sub-label.
  - When previewed standalone without the local server (`file://` or `?demo=1`), an inline SVG fallback reproduces the exact layered emerald/cyan-teal rounded frames, wireless arcs, sparkle mark, and dark circular webcam lens.
- **Atmospheric Studio Backdrop:**
  - Deep obsidian base (`#0B0D10`) with a subtle radial emerald-to-teal top wash (`rgba(22, 163, 102, 0.16)` → `rgba(20, 184, 166, 0.05)`) and a faint `24×24 px` precision dot-grid (`rgba(237, 241, 247, 0.045)`). Zero purple gradients, zero heavy drop shadows.
- **Zero External Assets:** All CSS, JS, and feature icons are self-contained inside `index.html` (plus same-origin `/logo.png`) so the app renders instantaneously on offline local Wi-Fi.

### Color Tokens (WCAG 2.1 AA Verified)

| Token | Hex | Source & Purpose |
| :--- | :--- | :--- |
| `--bg-stage` | `#0B0D10` | `theme::BG_VIEWPORT` — full-bleed dark canvas |
| `--bg-chrome` | `#12151A` | `theme::BG_CHROME` — modal sheets, glassmorphic HUD dock, badge wells |
| `--bg-surface` | `#1A1E26` | `theme::BG_SURFACE` — elevated tactile feature tiles and controls |
| `--bg-surface-hover` | `#232934` | `theme::BG_SURFACE_HOVER` — hover / active pointer state |
| `--border-subtle` | `#262C37` | `theme::BORDER_SUBTLE` — 1 px structural dividers |
| `--border-strong` | `#667286` | `theme::BORDER_STRONG` — interactive control borders |
| `--text-primary` | `#EDF1F7` | `theme::TEXT_PRIMARY` — headings, tile titles, HUD readouts (16.1:1 on chrome) |
| `--text-secondary` | `#9CA7B8` | `theme::TEXT_SECONDARY` — descriptions and helper copy (7.5:1 on chrome) |
| `--text-muted` | `#8691A3` | `theme::TEXT_MUTED` — mono metadata chips, footer labels (5.7:1 on chrome) |
| `--signal` / `--signal-bright` | `#16A366` / `#4ADE80` | `theme::ACCENT_SIGNAL` — primary CTA, `Paired` tally, Tile 1 accent rim |
| `--signal-teal` | `#14B8A6` | Derived from `icon-128x128.png` — top rim gradient & wireless signal icon accent |
| `--signal-on` | `#051A10` | `theme::ACCENT_SIGNAL_ON` — high-contrast text on `#16A366` buttons (5.57:1) |
| `--warn-text` | `#FBBF24` | `theme::STATE_WARN_TEXT` — `Coming soon` badge and pairing-in-progress pill |
| `--error` / `--error-text` | `#DC2626` / `#F87171` | `theme::STATE_ERROR` — `● LIVE` tally dot, Stop button, inline error alerts |
| `--focus-ring` | `#38BDF8` | `theme::FOCUS_RING` — 2 px keyboard focus outline |

### Typography & Spacing Scale

- **Spacing:** Strict 4 px grid (`4`, `8`, `12`, `16`, `20`, `24`, `32 px`) matching `theme::spacing`.
- **Display / Body:** `"SF Pro Display", "Segoe UI Variable Display", "Avenir Next", -apple-system, BlinkMacSystemFont, sans-serif` (tight `-0.025em` tracking on headings).
- **Technical Mono:** `"SF Mono", "JetBrains Mono", "Cascadia Mono", ui-monospace, monospace` with `font-variant-numeric: tabular-nums` for status pills, PIN entry, `16:9 · 720p30` badges, and elapsed `MM:SS` timer.

---

## 2. Screen Wireframes & Interaction Design

### Screen A — Landing Page (Auto-Paired via QR Code)

```text
┌─────────────────────────────────────────┐
│ [Logo] GreenCam             (● Paired)  │
│        STUDIO COMPANION                 │
├─────────────────────────────────────────┤
│                                         │
│ Ready on your desk                      │
│ Choose how you want to use this phone.  │
│                                         │
│ ┏━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓ │
│ ┃ [Cam+WiFi Icon]             [READY] ┃ │
│ ┃                                     ┃ │
│ ┃ Stream to GreenCam app              ┃ │
│ ┃ Use this phone's rear or front      ┃ │
│ ┃ camera as a low-latency Wi-Fi cam.  ┃ │
│ ┃ ─────────────────────────────────── ┃ │
│ ┃ [720p / 1080p] [30 FPS] [16:9·9:16] →│ │
│ ┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┛ │
│                                         │
│ ┌─────────────────────────────────────┐ │
│ │ [Faders Icon]         [COMING SOON] │ │
│ │                                     │ │
│ │ Remote Control                      │ │
│ │ Switch Looks, toggle overlay layers │ │
│ │ and control your virtual camera.    │ │
│ │ ─────────────────────────────────── │ │
│ │ [Looks] [Layers] [Studio Deck]    → │ │
│ └─────────────────────────────────────┘ │
│                                         │
├─────────────────────────────────────────┤
│ Local Wi-Fi · Direct LAN  VP8·DTLS-SRTP │
└─────────────────────────────────────────┘
```

- **Responsive grid:** 1-column stack below `600 px` (thumb-friendly portrait phones); 2-column side-by-side grid at `≥ 600 px` (landscape phones, tablets, desktop preview).
- **Tile 1 (`Stream to GreenCam app`):** Dominant primary tile (`min-height: 184 px`) with a `2 px` top emerald-to-teal accent bar, subtle emerald surface tint, custom `30×30` studio camera + wireless arc SVG icon inside a `56×56` rounded icon badge, and signal-green circular arrow CTA.
- **Tile 2 (`Remote Control`):** Secondary tile with custom `30×30` 3-channel mixer fader SVG icon (top knob highlighted in `#4ADE80`) and an explicit amber `COMING SOON` badge (icon + text, never color alone).
- **Motion:** Subtle staggered `fadeSlideIn` (`10 px` upward settle, `50–190 ms` delays) and tactile press feedback (`scale(0.985)`). Disabled automatically under `prefers-reduced-motion: reduce`.

### Screen B — Remote Control (`Coming soon`)

- Triggered by tapping **Tile 2**.
- Displays `← Back` button, `COMING SOON` pill, **`Remote Control`** title, a 3-pad studio deck preview illustration (*Switch Looks*, *Toggle Layers*, *Start / Stop*), and two actions: **`Stream Camera Instead`** (primary) and **`Back to Home`** (secondary).

### Screen C — Camera Framing & Orientation-Lock Sheet

- Triggered by tapping **Tile 1** → immediately requests `navigator.mediaDevices.getUserMedia({ video: ..., audio: false })`.
- Once camera access is granted, the live viewfinder fills `100dvh` (`viewport-fit=cover`) and a bottom glassmorphic confirmation sheet appears:
  - **Live Ratio Banner:** Updates dynamically from the actual camera stream (`video.videoWidth > video.videoHeight` / `track.getSettings()`) as the user rotates the phone (`16:9 Landscape` or `9:16 Portrait`) alongside the active quality chip (`720p30`).
  - **Exact Confirmation Copy:** *"Do you want to lock this view? You cannot change orientation once streaming starts."* *(Note: on iOS Safari, where `screen.orientation.lock()` is unsupported, locking fixes GreenCam's pipeline aspect ratio and stream geometry rather than the OS UI rotation.)*
  - **Pre-Stream Controls:** `Flip Camera` (Rear default / Front mirrored) and `Quality: 720p30` (toggles `720p30` ↔ `1080p30` using `ideal` constraints only so iOS Safari never throws `OverconstrainedError`).
  - **Actions:** `Cancel` (stops camera & returns Home) and **`Lock & Start`** (primary signal-green CTA).

### Screen D — Full-Screen Live Streaming HUD & OLED Dim Cover

- On tapping **`Lock & Start`**:
  1. Locks orientation (`16:9` or `9:16`), requests fullscreen (`requestFullscreen()` on Android Chrome / iPadOS; edge-to-edge `100dvh` on iPhone Safari), feature-detects and acquires `navigator.wakeLock.request('screen')` (iOS 16.4+ / Android Chrome, re-acquired on `visibilitychange`), strips `?pin=` from URL history via `history.replaceState`, and negotiates VP8 WebRTC via `POST /api/whip` (using in-memory `Authorization: Bearer <token>` and waiting for ICE gathering completion with a 1.5 s fallback).
  2. **Top HUD rail:** Pulsing red `● LIVE` pill + tabular `MM:SS` timer (left) and locked `16:9 · 720p30` / `9:16 · 720p30` pill (right).
  3. **Bottom HUD dock** (translucent `#12151A` with `16 px` backdrop blur, `≥ 52 px` tall touch buttons): **Flip**, **720p / 1080p**, **Dim**, and **Stop**.
  4. **Auto-fade:** HUD fades out after `4 s` of inactivity; tapping the viewfinder toggles HUD visibility cleanly.
  5. **OLED Dim Cover:** Tapping **Dim** displays a pure `#000000` full-screen button with a dim `● STREAMING TO GREENCAM · Tap anywhere to wake screen` label—minimizing OLED power and heat while keeping the browser foregrounded and Wake Lock active.

### Screen E — PIN Fallback & Permission Error States

- **Manual PIN Card:** Shown only if opened without `?pin=` or if auto-pair fails (`401`/`429`), featuring a 6-digit `inputmode="numeric"` mono input and inline alert box.
- **Camera Error Card:** Shown if `getUserMedia` is denied or unavailable, with clear Safari/Chrome remediation text, **Try Again**, and **Back** buttons (never a blank black screen).

---

## 3. Custom SVG Iconography Specification

All feature and HUD icons are hand-crafted inline SVGs (`stroke-width: 2–2.2`, `stroke-linecap: round`, `stroke-linejoin: round`) so they remain razor-sharp at 3× mobile DPR with zero font-icon fallback boxes:

| Icon | Location | Motif |
| :--- | :--- | :--- |
| **GreenCam Fallback Emblem** | Header (standalone preview only) | Layered `#0B7A4A`/`#16A366`/`#14B8A6` rounded frames + wireless arcs + 4-point sparkle + dark webcam lens with `#22C55E` ring |
| **Camera Stream Icon** | Tile 1 (`30×30`) | Rounded cinema camera body + trapezoid lens hood + circular aperture + `#14B8A6` broadcast signal arc above |
| **Remote Control Icon** | Tile 2 (`30×30`) | 3 vertical studio fader tracks with tactile circular slider knobs (lead channel accented in `#4ADE80`) |
| **HUD Dock Icons** | Live Streaming Dock (`22×22`) | Opposing swap arrows (**Flip**), framed resolution badge (**720p/1080p**), crescent moon (**Dim**), solid rounded square (**Stop**) |

---

## 4. Accessibility & Responsive Checklist

- [x] WCAG 2.1 AA contrast (≥ 4.5:1 text, ≥ 3.0:1 UI borders) inherited from `theme.rs`.
- [x] Safe-area insets (`env(safe-area-inset-*)`) applied to header, footer, lock sheet, and HUD rails.
- [x] Minimum touch target size ≥ `44×44 px` on all primary buttons and dock actions (`52 px` dock buttons, `184 px` feature tiles).
- [x] Semantic landmarks (`<header>`, `<main>`, `<footer>`, `role="dialog"`, `role="toolbar"`, `role="status"`, `aria-live="polite"`) and `2 px` `#38BDF8` `:focus-visible` outlines.
- [x] Zero reliance on color alone to communicate `Paired`, `Coming soon`, `LIVE`, or error states.
