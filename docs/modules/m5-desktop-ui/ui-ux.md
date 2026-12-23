---
type: ui-ux
summary: Visual design system, studio layout, interaction patterns, host-state UX, and WCAG 2.1 AA accessibility specification for M5 (greencam-ui)
status: approved
date: 2026-12-22
---

# UI/UX Design Spec: M5 — GreenCam Desktop Studio (`greencam-ui`)

**Milestone:** M5 in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3.
**Upstream authority:** [`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) (§1–§12), [`../../design/01-io-portability.md`](../../design/01-io-portability.md) (§5–§6, #7), [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§4, §9.5, §10 AM-28…AM-35), [`../../decisions/2026-12-18-virtual-camera-setup-helper.md`](../../decisions/2026-12-18-virtual-camera-setup-helper.md).
**Companion specs:** [`spec.md`](spec.md) (decoupled `app` / `surface` / `frontend` architecture & contracts), [`plan.md`](plan.md) (dependency-ordered agent tasks).

This document is **toolkit-agnostic**. It specifies GreenCam's visual tokens, spatial layout, interaction contracts, empty/error states, and WCAG 2.1 AA accessibility rules so both the initial `egui` frontend (`frontend/egui/`) and any future UI backend produce the same precision studio experience.

---

## 1. Design Direction, Visual Identity & Verified Tokens

### Aesthetic Stance: Precision Broadcast Studio Instrument

GreenCam runs alongside OBS, Zoom, and browser call tabs on low-tier laptops and creator workstations. Users judge live skin tones, lighting, color filters, and sticker placement inside the viewport while monitoring frame-time budgets.

* **Direction:** **Dark Neutral Studio Instrument** — crisp physical-pixel-snapped 1 px hairlines, zero decorative gradients, zero heavy drop shadows, tabular monospace readouts, and an uncolored charcoal canvas so live camera grading is never skewed by UI chrome.
* **Differentiating craft:** Live **per-layer cost badges (`ms`)** inside the Layer Stack, **real multi-step Undo/Redo (`Ctrl/Cmd+Z`)** backed by immutable snapshots, **Hold `\` to compare** passthrough, and a clean separation between **Device/View preferences** (instant, never dirty) and **Look drafts** (`layers[]`, `matte_edge`, `mirror_output` with explicit Save / Save As / Revert).
* **Terminology rule (eliminating "preset" collision):**
  * **Resolution** — output video size (`P360` / `P720` / `P1080`, `OutputPreset`).
  * **Mask quality** — AI model input size (`Fast 256` / `Detailed 512`, `ModelInputPreset`).
  * **Look** — saved layer-stack configuration (replaces "preset" in user-facing UI labels; internal config files remain under `presets/*.toml` for `05` §7 compatibility).
* **Explicitly rejected patterns:**
  * Purple/indigo gradients, neon glow borders, or glassmorphism blur layers (hurt contrast and waste fill-rate on iGPUs).
  * Oversized `16px+` rounded cards and uniform padding grids that starve viewport height at `1024×768`.
  * Color-only status indicators or overloading red between active virtual camera and error states.
  * Blocking modals for recoverable hardware, permission, plugin, or Look-switching actions (the **only** modal in M5 is the unsaved-Look quit confirmation).

### Semantic Color Tokens (WCAG 2.1 AA Contrast Verified)

All frontend themes consume semantic tokens — never raw hex literals in panel code. `theme.rs` unit tests verify exact WCAG relative-luminance ratios for every foreground/background pair below.

| Token | Hex (sRGB) | Role | Verified WCAG Ratio |
| :--- | :--- | :--- | :--- |
| `bg.viewport` | `#0B0D10` | Letterbox well behind live zero-copy video texture | Neutral base |
| `bg.chrome` | `#12151A` | Top I/O bar, side rails, bottom diagnostics drawer | Primary panel surface |
| `bg.surface` | `#1A1E26` | Layer rows, inspector control wells, inputs | 1-step elevation |
| `bg.surface.hover` | `#232934` | Hover state for interactive rows and buttons | Clear pointer feedback |
| `bg.surface.active` | `#2A3240` | Selected layer row, pressed toggle, active tab | Paired with 2 px left accent bar |
| `border.subtle` | `#262C37` | Hairline 1 px panel dividers and row rules (snapped to physical px) | Structural separator |
| `border.strong` | `#667286` | Input frames, combobox borders, secondary button strokes | `3.43:1` on `bg.surface` (SC 1.4.11 AA) |
| `text.primary` | `#EDF1F7` | Primary labels, active layer titles, values | `15.1:1` on `bg.chrome` (AAA) |
| `text.secondary` | `#9CA7B8` | Field captions, unit labels, metadata, selected-row secondary text | `7.2:1` on `bg.chrome` (AAA) |
| `text.muted` | `#8691A3` | Placeholder text, inactive badges, helper captions | `5.74:1` on `bg.chrome`, `5.24:1` on `bg.surface`, `4.58:1` on `bg.surface.hover` (AA) |
| `accent.signal` | `#16A366` | Brand GreenCam accent, active switch, **Start** CTA, **● Virtual camera on** pill, OK gate bar | Primary positive/active fill |
| `accent.signal.text` | `#4ADE80` | Signal-green text/glyph on dark surfaces (`Ready`, `OK`) | `10.6:1` on `bg.chrome` (AAA) |
| `accent.signal.on` | `#051A10` | Foreground text on `accent.signal` filled controls | `5.57:1` on `#16A366` (AA) |
| `state.warn` | `#D97706` | Dirty `*` pill, shedding `30 fps`, degraded ladder, `NeedsSystemInstall`, Stop-retrying CTA | Paired with `▲` glyph |
| `state.warn.on` | `#051A10` | Foreground text on `state.warn` filled controls | `5.67:1` on `#D97706` (AA) |
| `state.warn.text` | `#FBBF24` | Warning text/glyph on dark surfaces | `10.9:1` on `bg.chrome` (AAA) |
| `state.error` | `#DC2626` | **Errors only:** Over-budget gate, `Trapped (TDR)`, `Rejected`, destructive confirm | Never used for healthy Live state |
| `state.error.on` | `#FFFFFF` | Foreground text on `state.error` filled controls | `4.83:1` on `#DC2626` (AA) |
| `state.error.text` | `#F87171` | Error text/glyph on dark surfaces | `6.61:1` on `bg.chrome` (AA+) |
| `state.info.text` | `#60A5FA` | Info badges (`Bundled`, `M256` clamp, retry countdown) | `7.6:1` on `bg.chrome` (AAA) |
| `focus.ring` | `#38BDF8` | 2 px keyboard focus outline (offset 1 px) | `8.54:1` on `bg.chrome` (AAA) |

### Typography, Spacing, UI Zoom & Corner-Radius Scales

* **Typography hierarchy:**
  * `type.title` — `14 px` semi-bold (panel headings, modal title; never skipped heading levels).
  * `type.body` — `13 px` regular (control labels, layer names, remediation copy).
  * `type.caption` — `11.5 px` medium (section dividers, parameter hints, hotkey hints).
  * `type.mono` — `12 px` monospace with tabular alignment (every `ms` cost badge, FPS readout, resolution/stride, slider numeric input, copyable shell command).
* **User UI Scale (WCAG SC 1.4.4 text resize):** User-selectable `100% / 125% / 150% / 200%` (`Ctrl/Cmd+=`, `Ctrl/Cmd+-`, `Ctrl/Cmd+0` reset) multiplied on top of OS `winit` `scale_factor` and persisted immediately in Device/View preferences. Side rails auto-collapse as effective logical width tightens.
* **Spacing scale (`4 px` base):** `4` (`xs`), `8` (`sm`), `12` (`md`), `16` (`lg`), `24` (`xl`).
* **Corner radii:** `2 px` (micro badges, cost pills, scope tags), `4 px` (buttons, inputs, sliders, layer rows), `6 px` (popovers, quit modal).
* **Hit targets:** Every primary interactive control is ≥ `28 px` tall (`32 px` on Top I/O Bar); icon-only buttons are ≥ `28×28 px` with visible tooltips and AccessKit names.

---

## 2. Spatial Architecture & Responsive Layout (`1024×768` & Tiling WMs)

### Standard Studio Shell (`≥ 1280 px` Logical Width)

```text
┌──────────────────────────────────────────────────────────────────────────────────────────┐
│ [1] TOP I/O BAR (48 px fixed — ≤620 px total controls, zero overflow at 1024 px)         │
│ Camera ▾  [⚙ Camera & Output ▾]   ║   Sink ▾   [▶ Start]   ● Virtual camera on           │
├──────────────────────────────────────────────────────────────────────────────────────────┤
│ [INLINE I/O REMEDIATION SUB-ROW — auto-height, hidden when SinkState::Ready; never modal]│
│ Output: ▲ Needs System Install · `sudo modprobe v4l2loopback ...` [Copy] [Check again]   │
├────────────────────────┬───────────────────────────────────────────┬─────────────────────┤
│ [2] LAYERS & LOOK RAIL │ [3] LIVE VIEWPORT STAGE                   │ [4] INSPECTOR RAIL  │
│ (280 px, 240–360, coll)│ ┌───────────────────────────────────────┐ │ (300 px, 260–400)   │
│ Look: Studio * [Save]  │ │ [59.8 fps · 6.2 ms] [Guides] [Compare]│ │                     │
│ 3 layers (2 on)  [⋯]   │ ├───────────────────────────────────────┤ │ Layer: tint-color #1│
│ ▲ Foreground           │ │                                       │ │ [✓] Enabled         │
│ ⠿ [✓] Image Sticker    │ │         Zero-copy GpuFrame            │ │ Layer opacity  100% │
│       Overlay  0.2ms ⋯ │ │         native texture size           │ │ Scope [All|BG|FG]   │
│ ⠿ [✓] Tint Color       │ │         (Fit / Fill)                  │ │ ▸ Advanced          │
│       All      0.4ms ⋯ │ │                                       │ │ ─────────────────── │
│ ▼ Background           │ │  [Preview mirrored · Output normal]   │ │ Tint Color          │
│ Σ layers 0.6 ms        │ └───────────────────────────────────────┘ │ Color  [■] #FFD9A6  │
│                        │                                           │ Strength [━━●─] 0.50│
├────────────────────────┴───────────────────────────────────────────┴─────────────────────┤
│ [5] DIAGNOSTICS BAR / DRAWER (28 px collapsed strip; 188 px expanded; tabbed <1440 px)   │
│ ● Performance OK — 7.1 of 11.5 ms budget │ UI Δ: 0.4 ms │ 1080p60 YUYV │ VRAM 1/256 [▴]  │
└──────────────────────────────────────────────────────────────────────────────────────────┘
```

### Responsive Breakpoints & Graceful Overflow (incl. Tiling WMs)

| Effective Logical Width | Layout Behavior |
| :--- | :--- |
| `≥ 1440 px` (wide desktop) | Left rail (`280 px`, persisted user width) + Center Viewport + Right rail (`300 px`, persisted width). Expanded Diagnostics drawer uses 3 columns (`Timing \| Engine \| Plugins`). |
| `1280 – 1439 px` (standard) | Left rail (`280 px`) + Center Viewport (`≥ 700 px`) + Right rail (`300 px`). Expanded Diagnostics drawer uses **3 tabs** (`Timing \| Engine \| Plugins`) so all rows fit cleanly inside `188 px` height without clipping. |
| `1024 – 1279 px` (compact, e.g., `1024×768`) | **Single right-hand studio column (`300 px`)** split vertically with a resizable splitter: **Layers & Look (top)** + **Dynamic Inspector (bottom)**; left rail is merged/collapsed by default. Center Viewport grows from `520×292` to **`~724×407` (`> 2×` preview area)**. Expanded Diagnostics uses tabs. |
| `< 1024 px` (tiling WMs like sway/i3/Hyprland that ignore min-size hints, or high UI zoom) | Side rails auto-collapse to a `28 px` vertical drawer toggle button, Top I/O Bar hides non-essential text badges in priority order (status text → sink secondary tag → camera driver suffix), and panel interiors scroll vertically — never clipping or panicking. |

### Region Navigation & Keyboard Shortcuts (`Modifiers::COMMAND` = `Ctrl` on Linux/Win, `Cmd` on macOS)

* **Standard region cycling:** `F6` / `Shift+F6` cycles focus cleanly across the 5 studio regions (Top I/O Bar → Layers & Look → Viewport Toolbar → Dynamic Inspector → Diagnostics) without colliding with macOS `Option+digit` character composition or browser/terminal `Alt+digit` accelerators.
* **Direct region jump:** `Cmd/Ctrl+1` (I/O Bar), `Cmd/Ctrl+2` (Layers & Look), `Cmd/Ctrl+3` (Viewport Toolbar), `Cmd/Ctrl+4` (Inspector), `Cmd/Ctrl+5` (Diagnostics toggle & focus). *(Amends `05` §8's earlier `"Alt+1..6"` 6-panel sketch because Preset/Look now lives in the Layer rail header and `Alt+digit` conflicts on macOS/Linux.)*
* **Draft & global actions:** `Cmd/Ctrl+Z` (Undo), `Cmd/Ctrl+Shift+Z` / `Ctrl+Y` (Redo), `Cmd/Ctrl+S` (Save Look), `Cmd/Ctrl+Shift+S` (Save Look As), `Cmd/Ctrl+Shift+R` (Revert Look, undoable), `Hold \` (Hold-to-compare passthrough), `Cmd/Ctrl+=` / `Cmd/Ctrl+-` / `Cmd/Ctrl+0` (UI Scale), `Escape` (close any popover, toast, or quit dialog and restore trigger focus).

---

## 3. Draft Scope: Device/View Preferences vs Look Draft

| Category | Fields | Persistence & Dirty Behavior |
| :--- | :--- | :--- |
| **Device & View Preferences** *(never dirty!)* | Selected camera stable ID, capture mode/FPS (`MJPG` vs raw `YUYV`/`NV12`), Output Resolution (`P360/P720/P1080`), Aspect (`Fit/Fill`), `mirror_preview`, selected Output Sink, AI Model (4-tier Model Manager / custom `user_path`) & Mask Quality (`M256/M512`), Diagnostics open/collapsed, rail widths, UI Scale (`100–200%`), browser-cache advisory dismissed flag | Applied immediately and saved off-cadence to `settings.toml`. Flipping `mirror_preview` or resizing a rail **never** lights up `*` dirty or triggers the quit confirmation modal, and **Revert** never restarts camera capture! |
| **Look Draft** *(explicit Save / Save As / Revert + Undo ring)* | `layers: Vec<LayerInstance>`, `matte_edge: MatteEdge`, `mirror_output: bool` | Edits update the live preview immediately and push to a **~50-step Undo/Redo ring** of immutable `Arc<PipelineConfig>` snapshots (1 slider drag = 1 coalesced undo step). Dirty `*` appears in the Look header, **window title**, and AccessKit title (`"Studio, unsaved changes"`). Saved only on explicit **Save** / **Save As** to `presets/<slug>.toml`. **`"Default"` Look is read-only** (`Save` redirects to `Save As`). |

---

## 4. Panel-by-Panel Control & Interaction Specification

### 4.1 Top I/O Bar (`[1]`, 48 px fixed)

Opens at the leading edge with a reserved 32×32 px logo slot — identity chrome, not a control group: a neutral placeholder until the real asset lands, not a button (no action to bind), and the Camera dropdown is allocated strictly after it so it can never fill the slot — then strictly 4 compact groups (~580–620 px; with the slot ≈620–660 px total, guaranteeing zero overflow at `1024 px`):

1. **Camera Dropdown:** Lists enumerated capture devices by friendly name (with stable ID suffix only on name collision) plus `Mock Camera (Synthetic)`. **GreenCam's own `v4l2loopback` output node is filtered out** so users can never create an infinite self-capture feedback loop. A missing selection (nothing chosen, or a stale id with no match) renders the frozen **`Select camera`** placeholder — the combo is never blank; the selected name truncates inside the 150 px combo with the full name in a hover tooltip.
2. **`[⚙ Camera & Output ▾]` Popover Button:** Houses secondary stream controls cleanly out of the main bar:
   * **Capture Mode & FPS (`05` §3):** Negotiated/requested format & rate (e.g., `1080p60 Raw YUYV` vs `1080p30 MJPG` — letting users understand and switch which capture-class gate applies).
   * **Output Resolution:** Segmented `360p \| 720p \| 1080p`.
   * **Aspect Fit:** Segmented `Fit \| Fill`.
   * **Mirroring:** `Mirror Preview (self-view only)` toggle + `Mirror Output (virtual camera)` toggle (single canonical home — no duplicate Mirror button in the bar).
   * **UI Scale:** `100% \| 125% \| 150% \| 200%`.
3. **Output Sink Dropdown:** Always lists `Preview (In-App)` first (`SinkKind::Preview`), followed by platform virtual cameras (`v4l2loopback`, `PipeWire` when built, future CMIO / MF). Unready sinks remain selectable so the user sees why they are unavailable (`05` §5). A missing selection renders the frozen **`Select output`** placeholder — never blank; the selected name truncates inside the 150 px combo with the full name in a hover tooltip.
4. **Unified Primary CTA (`action.vcam.start` = `"Start"`) + Status Tally:**
   * Always enabled — never a dead-end disabled button when `Preview` is active (clicking **Start** while `Preview` is selected automatically switches to the first virtual camera sink and starts it, surfacing the Remediation Sub-Row if system setup is required). No state renders a blank disabled button: the remediation-only states below render **no CTA button at all** — the Remediation Sub-Row / GPU banner carries the labelled action instead.
   * **Transient activation** (not a `SinkState`): between the **Start** click and the sink confirming live, the CTA shows `↻ Starting…` (`bg.surface` fill / `border.strong` stroke, non-interactive) and the tally stays `○ Preview only`. It resolves on the next status poll — to `■ Stop` + the live tally once `PipelinePort::active_sink()` reports the sink live, or to the failed state's row below. The healthy green `Start` presentation is never kept over a failed activation.
   * Complete **7-State CTA, Severity, Glyph & AccessKit Live-Region Matrix**:

| `SinkState` | CTA Label & Style | Status Tally / Strip Badge | AccessKit Live Announcement |
| :--- | :--- | :--- | :--- |
| `Ready` *(Preview only)* | `▶ Start` (`accent.signal` fill / `#051A10` text) | `○ Preview only` (`text.secondary`) | Polite on transition: `"Virtual camera stopped, preview active"` |
| `Ready` *(VirtualCamera live)* | `■ Stop` (`bg.surface` / `border.strong` stroke) | `● Virtual camera on — <sink>` (`accent.signal.text`; the frozen formatter names the live sink id) | Polite on transition: `"Virtual camera is live"` |
| `NeedsSystemInstall` | `× Stop retrying` (`state.warn` fill; the fixed 2 s re-probe ladder is armed; the Remediation Sub-Row carries **Check again**) | `▲ Needs System Install` (`state.warn.text`) | Assertive on transition: verbatim remediation |
| `PermissionDenied` | — none (no button; the Remediation Sub-Row carries the verbatim remediation + Copy action; **Start** retries once access is granted) | `⊘ Permission Denied (<denied_by>)` (`state.error.text`) | Assertive on transition: verbatim remediation |
| `DeviceBusy` | `× Stop retrying` (`state.warn` fill / `#051A10`) | `▲ Camera Busy` (`state.warn.text`) | Polite on transition (never on countdown ticks!) |
| `DeviceLost` | `× Stop retrying` (`state.warn` fill / `#051A10`) | `▲ Disconnected` (`state.warn.text`) | Polite on transition (never on countdown ticks!) |
| `ProducerNotConnected` | `× Stop retrying` (fixed 2 s re-probe cadence, every platform) | `↻ Connecting` (`state.info.text`) | Polite on transition (never on countdown ticks!) |
| `GpuDeviceLost` | — none while recovering (the two-phase GPU banner carries the action); resumes reflecting the sink after recovery | Phase 1: `↻ Recovering GPU…` → Phase 2: `⚠ GPU Recovered` (auto-dismiss 10 s) | Assertive on Phase 1 & Phase 2 transitions |

### 4.2 Inline I/O Remediation Sub-Row (`05` §5, `01` §6)

Renders directly beneath the Top I/O Bar as part of the I/O region whenever capture or the selected virtual camera is not `Ready` (or during `GpuDeviceLost` recovery). Never modal, never blocks the live preview.

* **Subject chip (`Camera:` or `Output:`):** Disambiguates `DeviceBusy` and `DeviceLost` (`05` §5 verbatim strings say *"The camera…"* without naming input vs output).
* **Verbatim remediation text:** Loaded strictly by key from `StringTable` (`01` §6 / `05` §5 byte-for-byte).
* **Command chip + Copy button (when remediation contains a command):** Copies **only** the command text to the OS clipboard (`✓ Copied` 2 s feedback) with caption *"GreenCam never runs privileged commands automatically."*
* **Linux `NeedsSystemInstall` re-detection & troubleshooting (`2026-12-18-virtual-camera-setup-helper.md`):**
  * Automatically re-probes `v4l2loopback` on window focus regain and every `2 s` while visible, plus an explicit **`Check again`** button.
  * Expandable **`Command failed? ▸`** disclosure explaining: *"Module not found -> install `v4l2loopback-dkms` + kernel headers"*, *"Required key not available -> Secure Boot MOK signing required"*, *"Temporary until reboot — add `/etc/modules-load.d/v4l2loopback.conf` & `/etc/modprobe.d/v4l2loopback.conf`"* with the verified Arch/Manjaro recipe from the decision record (noting `card_label="GreenCam"`).
  * Reserved secondary button slot **`Set Up Virtual Camera…`** (rendered when `vcam_setup_helper_available() == true`, hidden in M5 until packaging ships the polkit helper).
  * *Upstream alignment note:* `05` §5 L81 omits `card_label`, `05` §6 L103 names `"GreenCam"`, and `2026-12-18-virtual-camera-setup-helper.md` L45 uses `card_label="VirtualCam"`. M5 keeps `05` §5's verbatim string byte-for-byte in `StringTable` and recommends a small follow-up amendment unifying `card_label="GreenCam"` across `01` §6, `05` §5, and the decision record.
* **One-time Browser-Cache Advisory Toast (separate from `NeedsSystemInstall` strip):** The first time a virtual camera reaches `SinkState::Ready`, shows a subtle dismissible bottom-right toast (persisted as seen in `settings.toml`): *"Virtual camera is live. Browsers cache the camera list — restart your browser if GreenCam does not appear."* Every transient toast (advisory, undo, one-shot notices) renders in the bottom-right overlay **out of the banner flow** — appearance and dismissal never resize the viewport, and Escape dismisses the overlay with focus restored (UX-10 / Task 11).
* **Two-phase `GpuDeviceLost` banner:** Shows `"Recovering GPU…"` (with verbatim `05` §5 string) while rebuilding, then transitions to `"GPU Recovered — third-party shaders paused"` with a **`Re-enable all`** button and auto-dismisses after `10 s` (deadline on the injected monotonic clock; UX-10 / Task 11). Any shader trapped `≥ 2` times displays `"Re-enable (may crash again)"`.

### 4.3 Layers & Look Rail (`[2]`, `AM-30`, `AM-33`, `AM-35`)

* **Look Header (top of rail):**
  * Look selector dropdown (`Default`, user Looks, with `*` dirty indicator) + popover actions: **Save** (`Cmd/Ctrl+S`; triggers Save As on read-only `Default`), **Save As…** (`Cmd/Ctrl+Shift+S`), **Revert** (`Cmd/Ctrl+Shift+R`, undoable), **Rename**, **Delete** (inline confirm + undo toast).
  * Switching Look or triggering Reset while dirty pushes the previous Look onto the Undo ring and displays a non-blocking inline toast: `"Loaded 'Studio' — Undo"`.
* **Stack Controls & Plugin Picker:** Header shows **`3 layers (2 on)`** above an **always-open Plugin Picker** card (stays visible after adding layers; at cap `32/32`, plugin add buttons disable with `"Maximum 32 layers reached"`):
  * **Built-in:** `Person Cutout` and `Background Blur` shown **disabled in M5** with clear caption `"Requires AI Matting — available in M6"` (never presenting broken no-op controls!).
  * **Installed Plugins:** Displays humanized plugin name (e.g., `Tint Color`, `Image Sticker` — humanizing slug when manifest lacks a display title), **`Bundled`** badge for first-party shipped plugins vs **`Unverified`** (with tooltip) for community unsigned plugins, and a collapsible `Details ▸` toggle revealing `Tier 1 (WGSL)` / `requires[]` metadata. Rejected plugins appear in a muted footer section with inline `RejectionReason`.
  * Adding a layer inserts it **directly above the currently selected layer** (or at top if none selected) with a **stable never-reused instance number** (`#1`, `#2`, never shifting existing labels on add/delete) and optional user-editable label (`F2`).
* **Layer Order Convention:** **Top of list = Foreground (drawn last, highest index in `PipelineConfig.layers`); Bottom of list = Background (drawn first, index `0`)**, labeled with subtle `▲ Foreground` / `▼ Background` anchors.
* **Compact 2-Line Layer Row Anatomy (fits `228 px` usable width cleanly):**
  * **Line 1:** Drag handle (`⠿`) + Enable switch (`[✓]`) + Truncated layer name (with full tooltip) + right-aligned **Live Cost Badge** (monospace: `0.4 ms` for GPU timestamps, dashed pill `~0.4 ms` for CPU fallback, hidden when disabled) + **`⋯` Menu Button** (and right-click context menu: `Duplicate Cmd/Ctrl+D`, `Rename F2`, `Move Up/Down`, `Move to Top/Bottom`, `Measure Δ` [A/B toggles ~30 frames to measure exact real ms delta on fallback GPUs!], `Remove Delete`).
  * **Line 2:** Scope pill (`All` / `BG` / `FG`) + conditional status pill (`⚠ Trapped (TDR)` + inline `Re-enable`, `⊘ Missing plugin`, or `↺ Defaults reset`), plus a subtle **2 px share-of-total cost bar** along the bottom edge of the row.
  * **Footer:** `Σ layers 0.6 ms` total active layer share.
* **Keyboard & Drag Accessibility:**
  * **Roving tabindex:** Entire Layer Stack list is **1 Tab stop** (never `32 × 4` tab stops!). `↑`/`↓` select rows, `Space` toggles enabled, `Enter` moves focus into Inspector, `Delete` removes (undoable via `Cmd/Ctrl+Z`).
  * **Keyboard reorder:** Both WAI-ARIA `Shift+Space` grab → `↑`/`↓` move → `Space` drop / `Esc` cancel AND quick `Alt+↑`/`Alt+↓`, announcing `"Moved Tint Color to position 2 of 3"`. Pointer drag auto-scrolls near rail top/bottom edges with a 2 px `accent.signal` insertion bar.
* **Empty State (0 enabled layers — Zero-Pass Passthrough):**
  * Shows *"Showing your camera unchanged (0.0 ms effects)"* at the top of the always-open Plugin Picker card; the caption hides once at least one layer is enabled while the picker stays open.

### 4.4 Live Viewport Stage (`[3]`)

* **Dedicated 28 px Viewport Toolbar (above the video well, in layout — NEVER overlapping top-right video/stickers!):**
  * Left: Live cadence pill (`59.8 fps · 6.2 ms`, amber `▲ 30 fps (shed)` during gate shedding, muted `1 fps (idle)` when unfocused).
  * Right: `Guides` toggle (rule-of-thirds + 90% title-safe vector lines) and **`Compare (\)`** hold-to-compare passthrough button. *(Output fit `Fit (whole frame)` / `Fill (center-crop)` lives in `⚙ Camera & Output`; no window-fit button now that window-lock runs continuously. No dead `Landmarks` toggle in M5 — lands in M7; no duplicate Mirror button.)*
* **Video Well (`#0B0D10`):** The whole available stage is painted with the neutral viewport token; window height is derived from width + visible chrome + output aspect so the stage matches the output aspect and the well fills it. The aspect-locked output rect stays centered around the native-resolution zero-copy `GpuFrame` texture (`TextureId::User`), with opposing letterbox areas balanced within 1 physical px, a 1 px hairline around the actual output, and AccessKit role/name (`"Live camera preview, 1920×1080, mirrored"`). If a re-lock is refused or clamped (imprecise), the centered letterbox remains the honest fallback.
* **Direct On-Preview Layout Manipulation (Generic `ViewportGizmo`):** Any enabled layer exposing paired `position` + `size` `vec2` params (e.g., `image-sticker` — never hardcoded by `plugin_id`) projects an interactive vector selection box directly onto the live video frame (zero extra GPU passes):
  * **Click-to-select:** Clicking any visible overlay selects that `LayerInstance` (foreground-first hit-test) and focuses its Inspector. Clicking empty background keeps or clears gizmo focus cleanly.
  * **Drag-move & 4-corner resize:** Dragging the box body moves `position`; dragging any of the four `8×8 px` corner handles (`#38BDF8` stroke with high-contrast inner square) resizes `size` while anchoring the opposite corner. **Aspect ratio is locked by default** (`Shift` unlocks temporarily; Inspector also has an Aspect Lock toggle). Pointer drags automatically mirror the horizontal delta when `mirror_preview != mirror_output` so moving right on screen always moves the sticker right visually!
  * **Keyboard & Undo fidelity:** While a viewport gizmo is focused, `Arrow` keys nudge `position` by `±1%` (`Shift+Arrow` `±5%`). A full pointer drag coalesces into **1 Undo step** on release (`Cmd/Ctrl+Z`).
* **Divergent Mirror Pill:** Whenever `mirror_preview != mirror_output`, displays a subtle non-overlapping bottom-bar caption under the video frame: `"Preview mirrored · Output normal"` (or vice versa) so users always know what viewers see.
* **Connecting / No-Camera Placeholder:** Clean neutral test card (`"Connecting camera…"` or `"No camera connected — open Camera selector"`), never a white flash or stale frame.

### 4.5 Dynamic Inspector Rail (`[4]`, `05` §3)

Context-sensitive to the selected `LayerInstance` (or Global AI/Model settings when no layer is selected):

* **Header:** Humanized layer name + stable `#N` badge (never raw internal `instance_id`) + plugin version + `Bundled` / `Unverified` pill.
* **Section 1 — `Layer` (Common controls):**
  * `Enabled` switch + `Layer opacity` slider (`0–100%`).
  * `Mask scope` segmented control (`All \| BG \| FG`; `BG`/`FG` disabled in M5 with tooltip `"Requires Person Cutout (M6)"`).
  * Collapsible **`Advanced ▸`** disclosure: `Render scale` (`1.0× \| 0.5× \| 0.25×`) and `Blend mode` (`SrcOver \| Additive \| Replace` — hidden when locked by a Tier-1 filter manifest!).
* **Section 2 — `<Plugin Display Name>` (Manifest `params[]`, scoped to `instance_id`):**
  * **Universal parameter micro-interactions:** Double-click label or slider to reset to manifest default; subtle `4 px` dot + reset icon beside modified params; hold `Shift` for `0.1×` fine adjustment; slider step = `(max - min) / 100` (integer step `1` for integer ranges); typed out-of-range values clamp on commit with a brief inline hint (`"Clamped to max 1.00"`), backed by engine-side drop defense (`05` §3).
  * `slider`: Track + thumb + tabular numeric edit box (`←`/`→` ±1 step, `PageUp`/`PageDown` ±10 steps, `Home`/`End` min/max).
  * `toggle`: Accessible switch with explicit `On` / `Off` label (disambiguated from Layer Enabled, e.g., `Sticker visible`).
  * `choice`: Segmented control when `options.len() <= 4` (with asset thumbnails for `Overlay` asset choices like `badge`/`frame`/`pulse`, plus a GIF play/pause toggle when an animated GIF is active!), combobox with type-ahead when `> 4`.
  * `color`: Swatch + Hex/RGBA sRGB input + expandable HSV/RGB picker (operates in **sRGB `[0.0..=1.0]`** matching `tint.wgsl`'s `srgb_to_linear` shader contract; hides alpha slider when a filter manifest ignores alpha or labels it explicitly).
  * `file` (**Generic Plugin Asset Picker**): Shows the selected filename (or `"Using built-in asset"` placeholder when empty), a **`Choose File…`** button triggering the native OS file dialog filtered by the manifest's `extensions[]` (e.g., `PNG / JPEG / GIF`), and a **`Clear`** button (`×`) to revert to the bundled default. If a saved external file is missing or exceeds the 32 MiB asset budget on load, displays an inline amber warning (`"File unavailable — using default"`) without blocking playback.
  * `vec2` / **Unified Placement Controls (synchronized with On-Preview Gizmo):** When a manifest declares paired `position` + `size` `vec2` params, the Inspector pairs them with **compact keyboard-editable `X / Y / W / H` numeric fields**, an **Aspect Lock** toggle (default on), and a synchronized 16:9 mini-preview box (labeled *"Output coordinates — top-left anchor; drag directly on live preview or edit here"*). Standalone `vec2` params render a compact 2D crosshair pad + typed `X / Y`.
* **`MatteEdge` Section:** Rendered **only** when `PersonCutout` is selected (M6+; labeled *"Shared cutout edge across all layers"*): `Feather radius` (`0..=32 px` + band label) and `Threshold` (`0.00..=1.00`), caption *"Adjusts cutout edge softness in real time."*
* **Global View (no layer selected):** M5 simplification (UX-11 — inference is M6-only): ONE collapsed disclosure labelled **"AI matting arrives in M6"** (frozen key) keeps camera, **Start**, and layer-starter actions the primary onboarding path; expanded, it shows the AI controls **disabled until M6** — AI Model (`BiRefNet-lite` MIT / `PP-MattingV2-STDC1` Apache-2.0 / `PP-HumanSegV2-Lite` Apache-2.0 via M6 Model Manager direct download; `RVM` GPL-3.0 guided manual import card with project summary, attribution, accurate GPL-3.0 notice, recommended `.onnx` filename, `[Go to download]`, and `[Import .onnx file]`; plus custom `.onnx` picker; informational badge `"AI inference activates in M6 — 0.0 ms active"`), Mask Quality (`Fast 256 \| Detailed 512`, `CPU clamp` badge when active), and **Reset All to Defaults** (undoable via `Cmd/Ctrl+Z`).


### 4.6 Diagnostics Bar & Collapsible Drawer (`[5]`, `05` §4, `OPEN-UI-10`)

* **Compact 28 px Status Strip (always visible, explicit truncation priority: capture summary → VRAM → UI Δ → Gate pill always kept):**
  * **Performance Gate Pill (clickable when `Over`!):** e.g. `● Performance OK — 7.1 of 11.5 ms budget` (Raw YUV) or `▲ Near budget — 19.8 of 22.0 ms (MJPG 30Hz)` or `✕ Over budget — 12.4 of 11.5 ms`. Clicking `Over` selects the heaviest enabled layer and shows `"Heaviest: Tint Color (4.1 ms) [Disable]"`.
  * **UI Delta (strictly separate cell, never summed into pipeline total, `05` §9):** `UI Δ: 0.4 ms`.
  * **Capture / Decode Summary:** `1080p60 YUYV · BT.709` or `1080p30 MJPG → Planar YUV`.
  * **VRAM Mini-Bar:** `VRAM 1.2 / 256 MiB`.
  * **Expand Chevron (`Cmd/Ctrl+5`).**
* **Expanded Drawer (`188 px`, updated at ≤ 4 Hz; 3 tabs `Timing \| Engine \| Plugins` at `< 1440 px`, 3 columns at `≥ 1440 px`):**
  1. **Timing:** 300-frame rolling median & p95 table (`Capture`, `Unpack`, `Preprocess`, `Inference`, `Control`, `Composite`, `Pack`, `Output`, separated `Total Active`, separated `UI CPU Delta`, plus `Unattributed GPU` when timestamps active) + timestamp-source pill (`GPU TIMESTAMP_QUERY` vs `CPU estimate (OPEN-UI-10)`).
  2. **Engine:** Capture path, negotiated `bytesperline`, `v4l2loopback` `max_buffers`, `pw-v4l2` diagnostic note (PipeWire only), EP chain & winning EP (`none — M5`), active AI capabilities (`none (0 ms)`), CPU preset clamp badge, `PipelineCache` occupancy (`used / 192`) + misses/s, VRAM bytes / `256 MiB` + `AssetBudgetExceeded`, preview `drops` & `30 fps sheds`.
  3. **Plugins:** All discovered plugins (`plugin_id`, `Tier`, `State`, `Bundled/Unverified`, `trapped_count`, `uniform_overruns`, `active==0 skips`).

---

## 5. Accessibility (WCAG 2.1 AA), State Matrix & Localization Verification

* **Keyboard completeness:** Every control is keyboard-operable (`F6`/`Shift+F6` regions, roving tabindex in Layer Stack, arrows/`PageUp`/`PageDown`/`Shift` on sliders, typed `X/Y/W/H`, `Escape` dismissal, `Modifiers::COMMAND` cross-OS bindings).
* **AccessKit semantics:** Viewport (`"Live camera preview <W>×<H>"`), custom widgets (sticker pad, cost pill, tally), and dirty window/Look title emit structured `widget_info`; announcements ride one persistent shell-owned status node (stable Id, re-emitted every frame with its last text retained) — AccessKit live = Polite/Assertive per the §4.1 matrix, with label+value both set to the transition text (egui 0.35 has no announce API; Linux/Windows announce on label change, macOS on value change — both are set); per-second retry countdown spam is suppressed by never touching the node.
* **Quit confirmation modal:** Only modal in M5; opens on close iff Look draft is dirty (`"Unsaved changes to '<Look>'"` — no undo-depth count, D2 resolved → **Save & Quit** (disabled until the trimmed Save As name is valid) \| **Discard & Quit** (secondary style, never the initial focus) \| **Cancel**; focus trapped; initial focus on the name field when a name is required (read-only Default Look), else Cancel; `Enter` submits only from a valid name field; `Escape` = Cancel; focus returns to the trigger on close; a failed save keeps the dialog open with the draft intact).
* **Keyed Localization (`05` §8):** Zero inline user-facing string literals in `frontend/egui/panels/*.rs` — every string comes from `app::i18n::StringTable`, enforced by `string_table_lint` (explicitly allowlisting non-displayed `egui::Id::new` / `id_salt` keys).
