---
type: ui-ux
summary: Visual UI/UX design proposal for M6 — studio wireframes, Inspector/AI Models rail, 4-tier Model Manager cards, guided RVM import, Green Backdrop & Virtual Background controls, Diagnostics AI readouts, and WCAG 2.1 AA rules
status: drafting
date: 2026-12-23
---

# UI/UX Design Spec: M6 — AI Matting, Model Manager & Backdrop Plugins (`greencam-ui`)

**Milestone:** M6 (+ M-C1 CPU-EP fallback) in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3.
**Upstream authority:** [`../../design/02-inference-plane.md`](../../design/02-inference-plane.md) (§3.1–§3.2, §6, §8), [`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) (§3–§4, §7–§8), [`../m5-desktop-ui/ui-ux.md`](../m5-desktop-ui/ui-ux.md) (§1–§5), [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§4, §10 AM-28, AM-30, AM-31, AM-33, AM-35, AM-36).
**Companion specs:** [`spec.md`](spec.md) (architecture & code contracts), [`plan.md`](plan.md) (dependency-ordered agent tasks).

This document is **toolkit-agnostic** and serves as the complete **visual UI/UX design proposal for M6**. It extends M5's **Dark Neutral Studio Instrument** visual system ([`../m5-desktop-ui/ui-ux.md`](../m5-desktop-ui/ui-ux.md) §1–§2) — reusing its WCAG 2.1 AA contrast-verified color tokens, `4 px` spacing grid, typography hierarchy, and responsive breakpoints (`≥ 1440` / `1280` / `1024` / `< 1024` tiling WMs) with zero decorative bloat and zero blocking modals.

---

## 1. M5 → M6 UX Delta & Design Principles

M5 shipped disabled placeholders for AI matting (`Person Cutout`, `Background Blur`, `BG`/`FG` mask scopes, and a collapsed `"AI matting arrives in M6"` disclosure inside `global_view`). M6 activates live person matting under five concrete UX rules:

1. **Always 1-click access to Model Manager without crowding the Top I/O Bar:** The Right Rail (`300 px`) gains a compact 2-tab header — **`[ Inspector | AI Models ]`** (with an amber dot `AI Models ▲` whenever a matting layer is active without an installed model). Users never have to "deselect a layer to find AI settings", and the `48 px` Top I/O Bar keeps its exact M5 control budget (`≤ 620 px`, zero overflow at `1024×768`).
2. **Zero-cost until used (`AM-28`, `AM-31`):** When 0 enabled layers require `matting`, AI stays visibly idle (`○ AI Idle · 0.0 ms`) and never nags the user to download weights.
3. **1-click green screen & virtual background:** Adding **`Green Backdrop`** or **`Virtual Background`** from the Plugin Picker immediately activates the matting channel in a single layer. Adding **`Person Cutout`** unlocks full multi-layer composability (e.g., placing `Image Sticker` or future interactive effects *behind* the person).
4. **Non-blocking onboarding on missing model:** Enabling any matting layer before a model is downloaded keeps live video flowing and surfaces an inline, non-modal **Model Setup Sub-Row** recommending the best tier for the detected hardware (`PP-HumanSegV2-Lite` on CPU-EP, `PP-MattingV2-STDC1` on iGPU/balanced, `BiRefNet-lite` on dGPU) with a 1-click **`Open AI Models`** CTA.
5. **Honest licensing & hardware guidance (`AM-36`):** The 3 MIT/Apache-2.0 tiers download in-app with streaming `sha256` verification; **RVM (GPL-3.0)** renders a guided manual-import card with zero in-app download button and verbatim GPL-3.0 wording. Selecting a dGPU model on CPU-EP shows an inline amber suitability warning rather than silently tanking frame rate.

### Draft Scope Continuity (from [`../m5-desktop-ui/ui-ux.md`](../m5-desktop-ui/ui-ux.md) §3)

| Setting | Scope | Persistence & Dirty Behavior |
| :--- | :--- | :--- |
| Selected AI model ID (`model_id`), RVM/custom `.onnx` path (`model.user_path`), installed models (`models/installed.toml`), Mask Quality (`Fast 256` / `Detailed 512`) | **Device & View Preferences** *(never dirty)* | Saved immediately off-cadence to `settings.toml` / `models/installed.toml`. Downloading, switching, or deleting a model never marks a Look `*` dirty and never triggers the quit confirmation modal. |
| `Green Backdrop` / `Virtual Background` / `Person Cutout` / `Background Blur` layers, their params (color, background image file, fit mode, strength, spill, dim), `Mask scope` (`All \| BG \| FG`), and `MatteEdge` (`feather_px`, `threshold`) | **Look Draft** *(explicit Save / Save As / Revert + ~50-step Undo/Redo)* | Updates live preview immediately with **0 ONNX reloads** (`AM-31`). |

---

## 2. Studio Shell Wireframes (`≥ 1280 px` & `1024×768`)

### 2.1 Active Matting Studio Shell (`≥ 1280 px` Logical Width)

```text
┌─────────────────────────────────────────────────────────────────────────────────────────────────┐
│ [1] TOP I/O BAR (48 px fixed — unchanged M5 control budget, zero overflow at 1024 px)           │
│ [■] Camera ▾  [⚙ Camera & Output ▾]   ║   Sink ▾   [■ Stop]   ● Virtual camera on — v4l2loopback│
├──────────────────────────┬─────────────────────────────────────────┬────────────────────────────┤
│ [2] LAYERS & LOOK RAIL   │ [3] LIVE VIEWPORT STAGE                 │ [4] RIGHT STUDIO RAIL      │
│ (280 px, 240–360)        │ ┌─────────────────────────────────────┐ │ (300 px, 260–400)          │
│ Look: Stream * [Save][⋯] │ │ [59.8 fps · 8.9 ms] [Guides][Comp \]│ │ ┌───────────┬────────────┐ │
│ 3 layers (3 on)          │ ├─────────────────────────────────────┤ │ │ Inspector │ AI Models ●│ │
│ ┌─ Add Layer ──────────┐ │ │                                     │ │ ├───────────┴────────────┤ │
│ │ Built-in:            │ │ │   ┌─────────────────────────────┐   │ │ │ Green Backdrop #1   v1.0 │ │
│ │ [+ Person Cutout]    │ │ │   │    [Green #00B140 backdrop] │   │ │ │ [Bundled]  [AI: matting] │ │
│ │ [+ Background Blur]  │ │ │   │          ┌───────┐          │   │ │ │                          │ │
│ │ Plugins:             │ │ │   │     ★    │Person │          │   │ │ │ LAYER                    │ │
│ │ [+ Green Backdrop]AI │ │ │   │ (sticker │cutout │          │   │ │ │ [✓] Enabled              │ │
│ │ [+ Virtual Bg]    AI │ │ │   │  behind) │       │          │   │ │ │ Opacity    [━━━━━━●] 100%│ │
│ │ [+ Tint Color]       │ │ │   └─────────────────────────────┘   │ │ │ Scope     [All | BG | FG]│ │
│ │ [+ Image Sticker]    │ │ │                                     │ │ │ ▸ Advanced               │ │
│ └──────────────────────┘ │ │   [Preview mirrored · Output norm]  │ │ │ ──────────────────────── │ │
│ ▲ Foreground             │ └─────────────────────────────────────┘ │ │ GREEN BACKDROP           │ │
│ ⠿ [✓] Person Cutout      │                                         │ │ Preset[Grn|Blu|Wht|Cust] │ │
│       AI:matting  0.2ms ⋯│                                         │ │ Color    [■] #00B140     │ │
│ ⠿ [✓] Image Sticker #1   │                                         │ │ Strength   [━━━━━━●] 1.00│ │
│       Overlay     0.2ms ⋯│                                         │ │ Spill      [━●────] 0.15 │ │
│ ⠿ [✓] Green Backdrop #1  │                                         │ │ Invert mask       [ Off ]│ │
│       AI:matting  0.3ms ⋯│                                         │ │ ──────────────────────── │ │
│ ▼ Background             │                                         │ │ CUTOUT EDGE (shared)     │ │
│ ──────────────────────── │                                         │ │ Feather    [━●────] 2 px │ │
│ Σ GPU 0.7 ms             │                                         │ │ Threshold  [━━━●──] 0.50 │ │
│ AI matting 4.2 ms (CUDA) │                                         │ │ Adjusts live · no reload │ │
├──────────────────────────┴─────────────────────────────────────────┴────────────────────────────┤
│ [5] DIAGNOSTICS BAR (28 px collapsed; 188 px expanded)                                          │
│ ● Performance OK — 8.9 of 11.5 ms │ AI: CUDA 4.2 ms │ UI Δ: 0.4 ms │ 1080p60 YUYV │ VRAM 4/256 ▴│
└─────────────────────────────────────────────────────────────────────────────────────────────────┘
```

### 2.2 Compact `1024×768` Layout Behavior

```text
┌──────────────────────────────────────────────────────────────────────┐
│ [1] TOP I/O BAR (48 px)                                              │
│ [■] Camera ▾ [⚙ ▾]  ║  Sink ▾ [▶ Start] ○ Preview only               │
├────────────────────────────────────────────┬─────────────────────────┤
│ [3] LIVE VIEWPORT STAGE (~724 px wide)     │ [2] LAYERS & LOOK (top) │
│ [59.6 fps · 8.9 ms]     [Guides] [Comp \]  │ Look: Stream * [Save]   │
│                                            │ [+ Green Backdrop] ...  │
│            Zero-copy GpuFrame              │ ⠿ [✓] Green Backdrop #1 │
│             (aspect-locked)                │ Σ GPU 0.3ms · AI 4.2ms  │
│                                            ├─────────────────────────┤
│                                            │ [4] RIGHT RAIL (bottom) │
│                                            │ [ Inspector | AI Models]│
│                                            │ (scrollable cards/ctrl) │
├────────────────────────────────────────────┴─────────────────────────┤
│ ● Performance OK — 8.9 of 11.5 ms │ AI: 4.2 ms │ UI Δ: 0.4 ms     [▴]│
└──────────────────────────────────────────────────────────────────────┘
```

* At `1024–1279 px`, the single right-hand studio column (`300 px`) splits vertically with a resizable splitter (Layers top + Inspector/AI Models bottom), keeping the viewport `~724 px` wide with zero clipping.
* Clicking any layer in the Layer Stack automatically focuses the **`Inspector`** tab; clicking **`AI Models`** (or any `Open AI Models` CTA) switches the right rail to the **Model Manager** view without losing the layer selection.

---

## 3. Panel-by-Panel Visual Proposals & States

### 3.1 Layers & Look Rail (`[2]`)

#### A. Unblocked Plugin Picker & Missing-Model Setup Notice

```text
┌─ Add Layer ─────────────────────┐
│ Built-in                        │
│ [+ Person Cutout]  [+ Bg Blur]  │
│ ─────────────────────────────── │
│ Plugins                         │
│ [+ Green Backdrop]  Bundled  AI ▸│
│ [+ Virtual Bg]      Bundled  AI ▸│
│ [+ Tint Color]      Bundled     ▸│
│ [+ Image Sticker]   Bundled     ▸│
└─────────────────────────────────┘
```

* Expanding `▸` (`Details`) on `Green Backdrop` or `Virtual Background` shows `Tier 1 (WGSL)` and `requires: matting` (existing M5 `plugin_picker_row` contract, zero custom UI code).
* **Inline Missing-Model Notice** (rendered at top of Inspector AND compact amber bar in Layer Rail footer **only** when `≥ 1` enabled layer requires `matting` AND no model is installed/imported):

```text
┌─ ▲ AI Model Required ─────────────────────────────────────┐
│ Matting needs a downloaded AI model (none are bundled).   │
│ Recommended for your GPU: PP-MattingV2-STDC1 (~36 MB).    │
│ [Open AI Models]                                          │
└───────────────────────────────────────────────────────────┘
```

#### B. Shared AI Capability Cost Footer (`AM-33`)

Two layers both requiring `matting` (e.g., `Green Backdrop` + `Person Cutout`) run matting **once** per tick. Each row's Line 1 badge shows its own GPU pass cost (`0.2 ms`, `0.3 ms`) while Line 2 carries a neutral `AI: matting` pill. The rail footer shows the shared AI cost once:

| AI State | Layer Rail Footer Readout |
| :--- | :--- |
| 0 layers require AI | `Σ GPU 0.4 ms · ○ AI idle (0.0 ms)` (`text.muted`) |
| GPU-EP active (`≤ 8 ms`) | `Σ GPU 0.7 ms · ● AI matting 4.2 ms (CUDA)` (`text.secondary`) |
| GPU-EP decoupled (`> 8 ms`) | `Σ GPU 0.7 ms · ▲ AI matting 9.4 ms (30 Hz)` (`state.warn.text`) |
| CPU-EP fallback (`M-C1`) | `Σ GPU 0.7 ms · ● AI matting 28 ms (CPU ~20 Hz)` (`state.info.text`) |
| Matting layer enabled, no model | `Σ GPU 0.3 ms · ▲ No AI model [Setup]` (`state.warn.text`) |

---

### 3.2 Dynamic Inspector Rail (`[4]` — `Inspector` Tab)

#### A. `Green Backdrop` Inspector (`plugins/green-backdrop.gcplug`)

100% manifest-driven (zero `plugin_id` hardcoding in `greencam-ui`), plus the shared `Cutout Edge` (`MatteEdge`) section shown for every `PersonCutout` or `requires = ["matting"]` layer:

```text
┌────────────────────────────────────────────────────────┐
│ [ Inspector ]  [ AI Models ● ]                         │
├────────────────────────────────────────────────────────┤
│ Green Backdrop #1   v1.0.0     [Bundled] [AI: matting] │
│                                                        │
│ LAYER                                                  │
│ [✓] Enabled                                            │
│ Layer opacity        [━━━━━━━━━━━━━●] 100%             │
│ Mask scope           [ All | BG | FG ]                 │
│ ▸ Advanced           (Scale 1.0× · Blend Replace)      │
│ ────────────────────────────────────────────────────── │
│ GREEN BACKDROP                                         │
│ Preset color         [ Chroma Green | Chroma Blue |    │
│                        Studio White | Custom ]         │
│ Color                [■] #00B140   (M5 HSV/HEX picker) │
│   (editing Color auto-selects Custom; clicking any of  │
│    the 3 presets snaps back to its calibrated color)   │
│ Strength             [━━━━━━━━━━━━━●] 1.00             │
│ Spill                [━━●──────────] 0.15              │
│ Invert mask          [ Off ]                           │
│ ────────────────────────────────────────────────────── │
│ CUTOUT EDGE          Shared across all matting layers  │
│ Feather radius       [━●───────────] 2 px   [Small]    │
│ Edge threshold       [━━━━━━●──────] 0.50              │
│ Adjusts cutout edge live without reloading AI.         │
│                                                        │
│ [Reset layer to defaults]                              │
└────────────────────────────────────────────────────────┘
```

#### B. `Virtual Background` Inspector (`plugins/virtual-background.gcplug`)

```text
┌────────────────────────────────────────────────────────┐
│ [ Inspector ]  [ AI Models ● ]                         │
├────────────────────────────────────────────────────────┤
│ Virtual Background #1 v1.0.0   [Bundled] [AI: matting] │
│                                                        │
│ LAYER                                                  │
│ [✓] Enabled                                            │
│ Layer opacity        [━━━━━━━━━━━━━●] 100%             │
│ Mask scope           [ All | BG | FG ]                 │
│ ▸ Advanced                                             │
│ ────────────────────────────────────────────────────── │
│ VIRTUAL BACKGROUND                                     │
│ Preset background    [ Studio Dark | Warm Bokeh ]      │
│                      ┌──────┐  ┌──────┐                │
│                      │ dark │  │ warm │  (thumbnails)  │
│                      └──────┘  └──────┘                │
│ Custom background    office-loft.jpg                   │
│                      [Choose File…]  [× Clear]         │
│   (if missing/over-budget: ▲ File unavailable — using  │
│    default, inline amber warning; never blocks video)  │
│ Fit mode             [ Fill | Fit ]                    │
│ Strength             [━━━━━━━━━━━━━●] 1.00             │
│ Background dim       [━━━●─────────] 0.20              │
│ ────────────────────────────────────────────────────── │
│ CUTOUT EDGE          Shared across all matting layers  │
│ Feather radius       [━●───────────] 2 px   [Small]    │
│ Edge threshold       [━━━━━━●──────] 0.50              │
│                                                        │
│ [Reset layer to defaults]                              │
└────────────────────────────────────────────────────────┘
```

* **`Mask scope` (`All | BG | FG`)** is now enabled on **every** `Filter` layer (including `Tint Color`). Choosing `BG` or `FG` automatically activates `matting` (and shows the `Cutout Edge` section below the plugin's params).

---

### 3.3 AI Models Tab — Model Manager Visual Design (`[4]` — `AI Models` Tab)

Replaces M5's collapsed `"AI matting arrives in M6"` disclosure. Fits cleanly inside `260–400 px` rail widths via vertical single-column cards (`bg.surface` `#1A1E26`, `1 px` `border.subtle` `#262C37`, `8 px` padding, `4 px` radius).

#### A. Header & Hardware / Mask Quality Bar

```text
┌────────────────────────────────────────────────────────┐
│ [ Inspector ]  [ AI Models ● ]                         │
├────────────────────────────────────────────────────────┤
│ AI ENGINE                                              │
│ Status:   ● Active (CUDA) · 4.2 ms                     │
│           [or ○ Idle · 0.0 ms — add a matting layer]   │
│           [or ▲ CPU fallback (XNNPACK) · ~24 Hz]       │
│                                                        │
│ Mask quality  [ Fast 256 | Detailed 512 ]              │
│   (on CPU-EP: [ Fast 256 | Detailed 512 (disabled) ]   │
│               ℹ M256 clamp (CPU-EP) )                  │
├────────────────────────────────────────────────────────┤
│ MATTING MODELS · Stored in user data (0 bundled)       │
```

#### B. 4-Tier Model Cards & Every Visual State

**1. Active Card (2 px left `accent.signal` `#16A366` bar + `bg.surface.active` tint):**
```text
┌────────────────────────────────────────────────────────┐
│▌ ● PP-MattingV2-STDC1        [Balanced]   [Apache-2.0] │
│▌   ~36 MB · iGPU / entry dGPU · 512×512                │
│▌   ● Active · sha256:9f4a21c8e01b         [Delete]     │
└────────────────────────────────────────────────────────┘
```

**2. Downloading State (strictly off render thread — 0 dropped frames):**
```text
┌────────────────────────────────────────────────────────┐
│ ↻ PP-HumanSegV2-Lite         [Low-Tier]   [Apache-2.0] │
│   ~5 MB · CPU-EP / low-tier laptops · 256×256          │
│   [████████████░░░░░░░░░░]  54% · 2.7 / 5.0 MB         │
│                                           [Cancel]     │
└────────────────────────────────────────────────────────┘
```

**3. Verifying & Inline Delete Confirmation & Error States:**
```text
┌─ Verifying ────────────────────────────────────────────┐
│ ↻ PP-MattingV2-STDC1         [Balanced]   [Apache-2.0] │
│   Verifying SHA-256 checksum…                          │
└────────────────────────────────────────────────────────┘

┌─ Inline Delete Confirm (Escape cancels) ───────────────┐
│ ✓ BiRefNet-lite          [Best Quality]          [MIT] │
│   Delete local weights (114 MB)?  [Confirm]  [Cancel]  │
└────────────────────────────────────────────────────────┘

┌─ Download / Verification Error ────────────────────────┐
│ ✕ BiRefNet-lite          [Best Quality]          [MIT] │
│   ✕ SHA-256 mismatch — download discarded.   [Retry]   │
└────────────────────────────────────────────────────────┘
```

**4. Hardware Suitability Warning (selecting dGPU model on CPU-EP):**
```text
┌────────────────────────────────────────────────────────┐
│ ○ BiRefNet-lite          [Best Quality]          [MIT] │
│   ~114 MB (FP16) · dGPU required · 512×512             │
│   ▲ dGPU required — expect slow updates on CPU;        │
│     PP-HumanSegV2-Lite recommended.                    │
│   [Download]                                           │
└────────────────────────────────────────────────────────┘
```

**5. Guided Manual Import Card — RVM (`GPL-3.0`, Zero In-App Download, `AM-36`):**
```text
┌─ Before Import ────────────────────────────────────────┐
│ ○ RVM (Robust Video Matting)   [Fast]        [GPL-3.0] │
│   PeterL1n/RobustVideoMatting · Manual .onnx import    │
│   Licensed under GPL-3.0 (free to use; redistributing  │
│   the weights or derivative works requires GPL-3.0     │
│   compliance and source disclosure). GreenCam does not │
│   bundle or download these weights.                    │
│   Recommended: rvm_mobilenetv3_fp16.onnx / fp32.onnx   │
│   [Go to download ↗]   [Import .onnx file…]            │
└────────────────────────────────────────────────────────┘

┌─ After Import (or .pth rejection error) ───────────────┐
│▌ ● RVM (Robust Video Matting)  [Fast]        [GPL-3.0] │
│▌   File: rvm_mobilenetv3_fp16.onnx                     │
│▌   sha256:a1b2c3d4e5f6 · Recurrent (EMA off)           │
│▌   ● Active                   [Change…]  [Clear]       │
└────────────────────────────────────────────────────────┘
  (if user picks .pth: ✕ PyTorch .pth checkpoints are not
   supported — import an .onnx export instead.)
```

**6. Advanced Custom `.onnx` Disclosure & Global Reset:**
```text
▸ Custom .onnx model (advanced)
  Path: <none>   [Browse .onnx…]  [Clear]

──────────────────────────────────────────────────────────
[Reset All Layers to Defaults]
```

### 3.4 Complete Model Card State Matrix

| State | Glyph & Token | Controls Shown | Thread / Preview Invariant |
| :--- | :--- | :--- | :--- |
| `NotInstalled` | `○` (`text.muted`) | **`Download`** (permissive tiers only) | 0 network / disk I/O until clicked |
| `Downloading` | `↻` (`state.info.text`) | Deterministic progress bar (`accent.signal`) + tabular `% · MB/MB` + **`Cancel`** | Background `ureq` thread; **0 dropped frames** |
| `Verifying` | `↻` (`state.info.text`) | `"Verifying SHA-256…"` (Cancel disabled during final atomic rename) | Atomic `.staging/` → `models/<id>.onnx` |
| `Installed` | `✓` (`text.secondary`) | **`Use model`** + **`Delete`** (inline confirm) | Switching loads session off-thread; last mask stays live |
| `Active` | `●` (`accent.signal.text`) + 2 px left bar | **`Delete`** (drains `ort::Session` cleanly before file removal) | Switching away never blanks live video |
| `Error` | `✕` (`state.error.text`) | Concise error detail + **`Retry`** | Failed `.staging/` file auto-deleted |

---

## 4. Diagnostics Bar & Drawer AI Readouts (`[5]`, `05` §4)

Preserves M5's exact `28 px` collapsed bar and `188 px` expanded drawer height (`Timing | Engine | Plugins` tabs at `< 1440 px`, 3 columns at `≥ 1440 px`).

### Collapsed 28 px Strip (GPU-EP vs CPU-EP Fallback)

* **GPU-EP active:** `● Performance OK — 8.9 of 11.5 ms │ AI: CUDA 4.2 ms │ UI Δ: 0.4 ms │ 1080p60 YUYV │ VRAM 4/256 [▴]`
* **GPU-EP over budget (clickable):** `✕ Over budget — 12.8 of 11.5 ms │ AI: CUDA 8.4 ms (30Hz) │ UI Δ: 0.4 ms [▴]`
* **CPU-EP fallback (`M-C1` — never compared to `16.67 ms`, `AM-28`):** `● GPU 5.2 ms · AI CPU ~24 Hz │ UI Δ: 0.4 ms │ 1080p30 MJPG │ VRAM 4/256 [▴]`

### Expanded Drawer — `Timing` & `Engine` Tabs

```text
┌─ [ Timing ]  [ Engine ]  [ Plugins ] ──────────────────────────────────────────────────────┐
│ TIMING (300-frame rolling window, ≤4 Hz)         │ ENGINE                                  │
│ Stage        Median    p95    Notes              │ Capture        1080p60 YUYV · BT.709    │
│ Capture       0.9ms  1.2ms                       │ Active EP      CUDA (TensorRT->CUDA->..) │
│ Unpack        0.1ms  0.1ms                       │ Capabilities   matting @ 60 Hz          │
│ Preprocess    0.2ms  0.3ms  2-slot RGB8 786 KiB  │ Active Model   PP-MattingV2-STDC1       │
│ Inference     4.1ms  5.2ms  matting [60 Hz]      │ Digest         sha256:9f4a21c8e01b      │
│ Postprocess   0.1ms  0.2ms  write_texture + EMA  │ Mask Pipeline  512² · lag 0 · EMA on    │
│ Control       0.0ms  0.0ms  Tier 1 (0 Wasm)      │ Mask Clamp     none (GPU-EP active)     │
│ Composite     1.8ms  2.2ms  GPU TIMESTAMP_QUERY  │ Last Warmup    420 ms (excluded)        │
│ Pack+Output   0.7ms  0.9ms                       │ PipelineCache  6 / 192 (0 misses/s)     │
│ ──────────────────────────────────────────────── │ VRAM           4.2 / 256 MiB            │
│ Total Active  7.9ms  8.9ms  (gate ≤ 11.5 ms OK)  │                                         │
│ UI CPU Δ      0.4ms  0.6ms  (outside sys gate)   │                                         │
└──────────────────────────────────────────────────┴─────────────────────────────────────────┘
```

* When 0 layers require AI, `Preprocess`, `Inference`, and `Postprocess` show `0.0 ms (idle)` and `Capabilities` shows `none (0.0 ms)`.
* Mid-run `PipelineError::ModelRunFailed(ep)` keeps the last good mask, transitions `Active EP` to `GPU provider: none (CPU fallback)`, and shows an inline amber status note in the AI Models header (`▲ CUDA failed — running on CPU fallback`).

---

## 5. Key User Journeys (End-to-End Verification Flows)

1. **First-Time Green Screen (3 clicks, zero modals):**
   * User launches GreenCam (0 layers → `0.0 ms` passthrough, AI idle).
   * Clicks **`+ Green Backdrop`** in the Layer Rail → layer appears enabled, inline amber notice appears (`Recommended: PP-MattingV2-STDC1`) with **`Open AI Models`**.
   * Clicks **`Open AI Models`** → clicks **`Download`** on `PP-MattingV2-STDC1` → progress bar fills while camera keeps running at 60 fps → `sha256` verifies → model auto-activates → background turns chroma green `#00B140` immediately!
   * User switches back to **`Inspector`** tab, tunes `Feather radius` (`2 px → 4 px`) and `Spill` (`0.15 → 0.25`) in real time with **0 ONNX reloads**.
2. **Custom Virtual Background (Photo or Animated GIF):**
   * User clicks **`+ Virtual Background`** → bundled `Studio Dark` backdrop renders behind them immediately.
   * Clicks **`Choose File…`** on `Custom background` → picks a portrait `.jpg` or animated `.gif` via native OS picker → background switches asynchronously (0 dropped frames) → toggles **`Fit mode`** between `Fill` (center-crop) and `Fit` (letterbox) and adjusts `Background dim`.
3. **Composable Multi-Layer Stack — Sticker Behind Person:**
   * Stack order (bottom → top): `Virtual Background` → `Image Sticker` → `Person Cutout`.
   * User drags `Image Sticker` directly on the live viewport behind their shoulders using M5's `ViewportGizmo`, then drags `Image Sticker` above `Person Cutout` to bring it in front — **0 shader recompiles, 1 shared matting pass**.
4. **RVM (GPL-3.0) Guided Manual Import:**
   * User opens **`AI Models`** tab → reads accurate GPL-3.0 notice on the RVM card → clicks **`[Go to download ↗]`** (opens `PeterL1n/RobustVideoMatting` Releases in system browser) → downloads `rvm_mobilenetv3_fp16.onnx` → clicks **`[Import .onnx file…]`** → selects file → GreenCam logs `sha256`, switches to RVM (`EMA off`, recurrent `r1..r4` active). Selecting a `.pth` file shows an inline rejection message.
5. **Low-Tier CPU-Only Laptop (`M-C1`):**
   * No GPU EP available → AI header shows `CPU fallback (XNNPACK)`, Mask Quality auto-clamps to `Fast 256` with `M256 clamp (CPU-EP)` badge, Missing-Model notice recommends `PP-HumanSegV2-Lite (~5 MB)`, Diagnostics reports `GPU 5.2 ms · AI CPU ~24 Hz` (never compared against `16.67 ms`).

---

## 6. Accessibility (WCAG 2.1 AA) & Localization Verification

* **Zero color-only state signaling:** Every model card state (`○`, `↻`, `✓`, `●`, `▲`, `✕`), tab attention dot (`AI Models ▲`), license badge, and EP mode carries explicit text + distinct glyph meeting M5's verified WCAG 2.1 AA tokens (`theme.rs`).
* **Keyboard completeness:**
  * `Cmd/Ctrl+4` focuses the Right Rail; `Tab` moves across the `[ Inspector | AI Models ]` tab bar and into every model card action (`Download`, `Cancel`, `Use model`, `Delete`, `Go to download`, `Import .onnx file…`), `Mask quality`, and `MatteEdge` sliders with `2 px` `#38BDF8` focus rings.
  * `Escape` cancels inline delete confirmations and restores focus to the `Delete` button.
* **AccessKit live announcements:**
  * Polite announcement on download completion (`"PP-MattingV2-STDC1 downloaded and ready"`), model activation, and EP fallback transition — **never** announcing per-percent download ticks (avoids screen-reader flooding).
  * Assertive announcement on verification failure (`sha256` mismatch, `.pth` rejected, `ModelLoadFailed`).
* **Keyed `StringTable` (`StrKey`):** Every new label, tab title, tier description, verbatim RVM GPL-3.0 notice, hardware hint, and error message lives in `crates/greencam-ui/src/app/keys.rs` + `i18n.rs` — zero inline user-facing string literals in `frontend/egui/panels/`, verified by `string_table_lint`.

---

## 7. Resolved UI Design Decisions

| Decision | Approved Ruling |
| :--- | :--- |
| Model Manager placement | Dedicated **`AI Models`** tab beside **`Inspector`** in the Right Rail (`[ Inspector \| AI Models ]`), auto-showing an amber badge (`AI Models ▲`) when a matting layer lacks a model. |
| First-model auto-activation | Auto-activate the user's **first** downloaded/imported model immediately when a matting layer is waiting so background replacement turns on without a second click. |
| `Green Backdrop` color presets | Default is **Chroma Green** (`#00B140`); offer **3 preset choices** (`Chroma Green` `#00B140`, `Chroma Blue` `#0047BB`, `Studio White` `#FFFFFF`) plus `Custom`, while keeping the M5 HSV/HEX `Color` picker active so picking any custom color auto-switches `Preset` to `Custom`. |
