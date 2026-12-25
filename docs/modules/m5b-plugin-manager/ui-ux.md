---
type: ui-ux
summary: Lean UX and visual UI/UX design spec for M5b — 3-tab Plugin Manager popup modal (Marketplace, GitHub, Installed), detailed plugin list cards, Verified/Unverified badges, pre-download risk gate with standalone auto-install and multi-plugin checkbox selection, and WCAG 2.1 AA rules
status: approved
date: 2026-12-25
---

# UI/UX Design Spec: M5b — Plugin Manager Modal (`greencam-ui`)

**Milestone:** M5b in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 (scheduled after M6, label preserved).
**Upstream authority:** [`../../design/03-control-plane.md`](../../design/03-control-plane.md) (§2, §6, §7, §12), [`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) (§3, §7, §8, §10), [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§4, §10 AM-4, AM-21, AM-29, AM-35), [`../m5-desktop-ui/ui-ux.md`](../m5-desktop-ui/ui-ux.md) (§1–§5).
**Companion specs:** [`spec.md`](spec.md) (software architecture & Rust contracts), [`plan.md`](plan.md) (dependency-ordered agent tasks), [`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) (standalone & multi-plugin repository spec and first developer guide).

This document applies **Lean UX** (outcomes over outputs, explicit assumptions, testable hypotheses, lowest-fidelity MVP validation) on top of GreenCam's **Dark Neutral Studio Instrument** visual system ([`../m5-desktop-ui/ui-ux.md`](../m5-desktop-ui/ui-ux.md) §1–§2) and mirrors the modal shell already proven by M6's `AI Model Manager` (`modals.rs`).

---

## 1. Lean UX Foundation — Assumptions, Hypotheses & Experiment Plan

### 1.1 Declared Assumptions (Prioritized by Risk × Uncertainty)

| ID | Category | Assumption | Risk | Uncertainty | M5b Learning Action |
| :--- | :--- | :--- | :--- | :--- | :--- |
| A1 | User / Safety | Users installing a third-party plugin via GitHub URL will read a concise pre-download warning (cannot verify, inspect repo yourself, assume risk) rather than blindly clicking through or abandoning safe installs. | High | Medium | Require an explicit risk acknowledgment + 1-click `[Open repository ↗]` link before any network request fires; test comprehension with 5 users. |
| A2 | User / Workflow | Users want to paste a plain public GitHub repository URL (`https://github.com/owner/repo`) — whether a standalone single-plugin repo or a multi-plugin pack — and install from `main`/`master` (picking specific plugins when a pack contains multiple) without needing authors to configure GitHub Releases first. | High | Medium | Support standalone auto-install (1 plugin) and checkbox selection (2–32 plugins) from public `main`/`master` archives in M5b; log discovery/branch errors to verify real-world repo layouts. |
| A3 | User / Discoverability | Placing **`Manage Plugins`** in the Layer Rail's Plugin Picker card (mirroring `Manage Models` in the AI Models tab) lets users find installation and uninstallation in ≤ 5 s without adding buttons to the `48 px` Top I/O Bar. | Medium | Medium | Verify time-to-find in 5-user task testing without touching the Top I/O Bar `≤ 620 px` control budget. |
| A4 | User / Trust & Scanning | Showing a rich detailed list item (icon, name, publisher/developer, version, released date, description, tier/AI badges) helps users distinguish bundled vs community plugins and recognize what each plugin does before adding or uninstalling it. | Medium | Low | Validate scannability across bundled + community entries at `1024×768` and `1440p` (`100%–200%` DPI). |
| A5 | Product / Scope | Placing **`Marketplace`** first (as **Coming Soon**), **`GitHub`** repo URL installer second, and **`Installed`** third establishes the permanent modal structure and trust distinction (`Verified` Marketplace vs `Unverified` GitHub) while letting M5b ship and validate the end-to-end install/uninstall flow immediately. | Low | Low | **Ethical boundary:** show `Coming Soon` plainly with zero fake items; validate install/uninstall UX through the `GitHub` and `Installed` tabs before wiring the Marketplace API. |

### 1.2 Testable Hypothesis Statements

* **H1 (Safe Informed Install):** We believe **≥ 80% of first-time plugin installers will inspect or accurately restate the unverified-plugin risk and complete a public GitHub install in < 45 seconds** if **desktop streamers/creators** use **the `GitHub` tab's single URL field + pre-download risk gate + automatic validated install** instead of manually unzipping `.gcplug` folders into OS data directories.
  * *Invalidation signal:* > 40% abandon at the warning gate or fail installation because repositories use non-`main`/`master` default branches or invalid `manifest.toml` layouts.
* **H2 (Zero-Disruption Management):** We believe **users will confidently install and hot-uninstall plugins during an active camera session with zero manual restarts and 0 dropped frames** if **active studio users** manage plugins from **the `Installed` detailed list with inline two-step uninstall confirmation**.
  * *Invalidation signal:* Any user expects a restart after install, experiences a preview stall during download/uninstall, or accidentally deletes a plugin without noticing the inline confirmation.
* **H3 (Zero-Rewrite Marketplace Integration):** We believe **connecting the Marketplace API later will require zero modal layout redesign** if **Marketplace and Installed share one `PluginListItem` card contract** from M5b day one.

### 1.3 Lowest-Fidelity MVP & Validation Cadence

M5b leaves the `Marketplace` tab as a minimal **Coming Soon** placeholder and focuses on the smallest working slice that validates end-to-end `.gcplug` installation and hot-uninstallation:

1. **Pre-code check (5 min):** Walk 3–5 target users through the ASCII wireframes in §3 to confirm tab clarity, URL hint, and risk-warning wording before implementing `modals.rs`.
2. **Post-implementation usability check (5 users, 15 min each):** Task 1: *"Install a public GitHub plugin from this URL"*; Task 2: *"Add it to your layer stack"*; Task 3: *"Uninstall it while the camera preview is live."* Record completion time, warning comprehension, and error points.
3. **Next increment:** Connect the `Marketplace` tab to the Marketplace API through `MarketplaceProvider` using the same `PluginListItem` card renderer.

### 1.4 Lean UX Diagnostic Self-Audit (This Design Doc)

Per `lean-ux` scoring (8 diagnostic rows, ~1.25 pts each):

| Diagnostic Row | Status | Notes / Action |
| :--- | :--- | :--- |
| Assumptions explicitly declared | Yes | §1.1 risk × uncertainty matrix (A1–A5) |
| Testable hypotheses with pre-committed criteria | Yes | §1.2 H1–H3 with explicit validation & invalidation signals |
| Lowest-fidelity experiment before heavy build | Yes | Leaves `Marketplace` as Coming Soon; ships minimal GitHub URL + Installed MVP |
| Whole-team participation | Partial (0.5) | Solo/agent-authored design; requires human review of §3 wireframes & §7 decisions before Task 1 |
| Continuous weekly research cadence | No (0) | OSS project without weekly panel; mitigated by §1.3 5-user pre-code & post-M5b usability checks |
| Tracking outcomes, not just outputs | Yes | Measured via install completion, warning comprehension, and 0 dropped frames |
| Dual-track Agile integration | Yes | Discovery spec (`ui-ux.md`) precedes delivery wave (`plan.md`); invalidated flows adjust before Marketplace |
| Recently invalidated hypothesis logged | No (0) | First Lean UX cycle on M5b — track first pivot in §7 after usability test |

**Current Lean UX process score:** **6.9 / 10** (strong assumptions, hypotheses, MVP scoping, and outcome focus; missing items are human co-review of wireframes before coding and recording the first live usability check after M5b lands).

---

## 2. Entry Points, Modal Chrome & Draft-Scope Rules

### 2.1 Entry Points (Paralleling `AI Model Manager`)

1. **Primary Entry — Left Rail (`Layers & Look` → Plugin Picker card):**
   * Adds a compact **`Manage Plugins`** button in the Plugin Picker card header (directly paralleling `Manage Models` in the Right Rail's `AI Models` tab).
   * Keeps the `48 px` Top I/O Bar completely unchanged (`≤ 620 px` control budget, zero overflow at `1024×768`).
2. **Secondary Entry — Diagnostics Drawer (`Plugins` tab):**
   * Adds a compact **`Manage Plugins`** button in the Diagnostics `Plugins` header so users inspecting a `Rejected` or `Trapped` plugin can open the modal directly on the **`Installed`** tab.

### 2.2 Modal Shell & Chrome (Matching `model_manager_modal` in `modals.rs`)

| Property | Specification |
| :--- | :--- |
| Surface container | `egui::Modal` (`Id::new("greencam.plugin_manager_modal")`), backdrop `Color32::from_black_alpha(168)`, frame `BG_SURFACE` (`#1A1E26`), `1 px` `BORDER_STRONG` (`#667286`, `3.43:1` on `BG_SURFACE`, SC 1.4.11 compliant), `theme::spacing::LG` (`16 px`) inner margin |
| Width & responsive clamp | Compute `let target_w = (viewport_w - 32.0).clamp(320.0, 680.0); ui.set_min_width(target_w.min(560.0)); ui.set_max_width(target_w);` so `1024×768` at `100%–200%` DPI (`512×384` logical at `200%`) never overflows off-screen. Below `520 px` logical width, shrink card icons from `40×40` to `32×32` and stack header metadata below the title. |
| Height & scrolling | Fixed header + tab bar + optional active-job strip + fixed footer (`Close`); middle tab body uses `egui::ScrollArea::vertical()` with `max_height = (viewport_h - 190.0).clamp(160.0, 400.0)` |
| Non-blocking background I/O | Closing the modal (`Close`, `Escape`, or backdrop click) **never** cancels an in-flight background download/validation. Reopening displays a live status badge on the `GitHub` tab (`GitHub ↻` in flight, `GitHub ✓` unread install, `GitHub ✕` unread error) **plus** a single-line persistent status strip above the tab body so background jobs are never hidden behind the default `Marketplace` tab. |
| Focus management (W3C APG) | Mirrors `quit_modal`'s `trigger_focus_id` capture/return pattern (`modals.rs` — **not** `model_manager_modal`, which lacks focus return): opening captures trigger focus and places initial focus on the active tab's primary control (`Install from GitHub URL` on `Marketplace`, `URL field` on `GitHub`, search / first list item on `Installed`); closing restores focus to the trigger widget. |
| Draft-scope rule (`m5-desktop-ui/ui-ux.md` §3) | Installing a plugin updates `<user_data_dir>/plugins/` and `installed.toml` immediately and **never** marks the current Look `*` dirty. Uninstalling a plugin that has active `LayerInstance`s in the live stack strips those instances from the working draft immediately (marking the Look `*` dirty only if layers were removed from it so the user can Save or Revert). |

---

## 3. Modal Wireframes — 3 Tabs & Detailed Plugin List

Tab order is fixed left-to-right: **`Marketplace`** (default first tab) → **`GitHub`** (public repo URL installer) → **`Installed`**.

### 3.1 Tab 1: `Marketplace` — First Tab (`Coming Soon` in M5b)

```text
┌────────────────────────────────────────────────────────────────────────────┐
│ Plugin Manager                                                         [×] │
│ Browse Verified plugins or install from GitHub.                            │
│                                                                            │
│  [ Marketplace ]   [ GitHub ]   [ Installed (4) ]                          │
│ ────────────────────────────────────────────────────────────────────────── │
│                                                                            │
│ ┌────────────────────────────────────────────────────────────────────────┐ │
│ │ GreenCam Marketplace — Coming Soon                                     │ │
│ │                                                                        │ │
│ │ Verified plugins will be available to browse and install here soon.    │ │
│ │                                                                        │ │
│ │ [ Install from GitHub URL ]   [ View Installed (4) ]                   │ │
│ └────────────────────────────────────────────────────────────────────────┘ │
│                                                                            │
│                                                                  [ Close ] │
└────────────────────────────────────────────────────────────────────────────┘
```

* Makes **zero** network requests in M5b.
* Once the Marketplace API is connected in a future update, this tab renders fetched items using the exact same `PluginListItem` row (§3.3) with a **`✓ Verified`** badge (`ACCENT_SIGNAL_TEXT`) and **`Install`** / **`Installed`** buttons.

---

### 3.2 Tab 2: `GitHub` — Public Repo URL Install & Pre-Download Risk Gate

#### State A: Default Idle View

```text
┌────────────────────────────────────────────────────────────────────────────┐
│ Plugin Manager                                                         [×] │
│ Browse Verified plugins or install from GitHub.                            │
│                                                                            │
│  [ Marketplace ]   [ GitHub ]   [ Installed (4) ]                          │
│ ────────────────────────────────────────────────────────────────────────── │
│ INSTALL FROM PUBLIC GITHUB REPOSITORY                                      │
│                                                                            │
│  ┌───────────────────────────────────────────────────────────┐             │
│  │ https://github.com/owner/repo                             │ [ Install ] │
│  └───────────────────────────────────────────────────────────┘             │
│  Public repositories only. Downloads from the repository's main or master  │
│  branch. Plugins installed from GitHub are marked Unverified.              │
│                                                                            │
│                                                                  [ Close ] │
└────────────────────────────────────────────────────────────────────────────┘
```

#### State B: Pre-Download Unverified Risk Warning (Triggered on `Install` — BEFORE Any Network Request)

```text
┌────────────────────────────────────────────────────────────────────────────┐
│ Plugin Manager                                                         [×] │
│  [ Marketplace ]   [ GitHub ]   [ Installed (4) ]                          │
│ ────────────────────────────────────────────────────────────────────────── │
│  ┌───────────────────────────────────────────────────────────┐             │
│  │ https://github.com/alice/greencam-neon-glow               │ [ Install ] │
│  └───────────────────────────────────────────────────────────┘  (disabled) │
│                                                                            │
│▌┌─ ▲ UNVERIFIED THIRD-PARTY PLUGIN ──────────────────────────────────────┐ │
│▌│ Target:  https://github.com/alice/greencam-neon-glow (main / master)   │ │
│▌│                                                                        │ │
│▌│ GreenCam has not reviewed or verified this plugin. It installs from    │ │
│▌│ the repository's live main or master branch, which can change at any   │ │
│▌│ time. Inspect the repository before downloading.                       │ │
│▌│                                                                        │ │
│▌│ [Open repository ↗]    Plugins have no filesystem or network access.   │ │
│▌│                                                                        │ │
│▌│ [✓] I understand this plugin is unverified and accept the risk.        │ │
│▌│                                                                        │ │
│▌│     [ Download & Install ]   [ Cancel ]                                │ │
│▌└────────────────────────────────────────────────────────────────────────┘ │
│                                                                  [ Close ] │
└────────────────────────────────────────────────────────────────────────────┘
```

* **Visual emphasis & contrast:** Card carries a `2 px` left `STATE_WARN` (`#D97706`) accent bar and `1 px` `BORDER_STRONG` frame.
* **No stale-acknowledgment loophole:** While `AwaitingRiskAck` is open, **`[ Install ]`** is disabled so **`[ Download & Install ]`** is the sole primary CTA. **Any edit to `url_input` immediately resets `risk_ack_checked = false`, clears `risk_ack_url`, and returns to `Idle`** so a user can never tick the checkbox for Repo A and swap the URL to Repo B.
* **No double-Enter bypass:** Pressing `Enter` in `url_input` opens State B and focuses the checkbox or `Cancel` — never auto-focusing or auto-submitting **`Download & Install`**.
* **`Download & Install`** stays disabled until the acknowledgment checkbox is ticked.
* **`Open repository ↗`** emits `UiCommand::OpenExternalUrl(...)` (reusing M6's browser-open side effect) using the exact normalized `https://github.com/<owner>/<repo>` URL shown above it.
* **Single-slot concurrency:** While an install job is in flight (`Downloading` / `Validating` / `Installing`), starting a second install is blocked (`url_input` and `Install` disabled) until the active job finishes or is cancelled.
* **Zero network bytes** are fetched until **`Download & Install`** is clicked.

#### State C: Background Download & Validation (0 Dropped Frames)

```text
│ ┌─ DOWNLOADING & VALIDATING ─────────────────────────────────────────────┐ │
│ │ [██████████████░░░░░░░░░░░░░░]  Downloading main.zip… 1.4 / 2.8 MB 50% │ │
│ │                                                                        │ │
│ │ Logs                                                                   │ │
│ │ ┌────────────────────────────────────────────────────────────────────┐ │ │
│ │ │ Downloading archive from github.com/alice/my-greencam-pack…        │ │ │
│ │ │ Following HTTPS redirect to codeload.github.com (refs/heads/main)… │ │ │
│ │ │ Extracting to .staging/ (zip-slip & 64 MiB cap checks)…            │ │ │
│ │ │ Running manifest.toml & naga WGSL loop lint…                       │ │ │
│ │ └────────────────────────────────────────────────────────────────────┘ │ │
│ │                                                             [ Cancel ] │ │
│ └────────────────────────────────────────────────────────────────────────┘ │
```

* **Standalone repository (1 plugin):** Once `.staging/` validation succeeds, the worker skips State C2 and **automatically completes** the atomic install straight to State D (zero extra click).
* **Multi-plugin repository (2–32 plugins):** Once `.staging/` validates all discovered packages (see [`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) §2.2), the modal transitions to **State C2** so the user can tick which plugins to install.

#### State C2: Multi-Plugin Repository Selection (Repos With 2–32 Plugins)

```text
│ ┌─ SELECT PLUGINS FROM REPOSITORY ───────────────────────────────────────┐ │
│ │ Found 3 plugins in alice/my-greencam-pack (main)                       │ │
│ │ [ Select All ]   [ Select None ]                     2 of 2 valid sel. │ │
│ │                                                                        │ │
│ │ ┌────────────────────────────────────────────────────────────────────┐ │ │
│ │ │ [✓] ┌────┐  Neon Glow                           v1.2.0 · 2026-12-20│ │ │
│ │ │     │ NG │  [AI: matting]  Edge-reactive neon rim glow.            │ │ │
│ │ │     └────┘  ● Already installed (v1.1.0 — will update)             │ │ │
│ │ ├────────────────────────────────────────────────────────────────────┤ │ │
│ │ │ [✓] ┌────┐  Stream Badges                       v1.0.0 · 2026-12-24│ │ │
│ │ │     │ SB │  Overlay pack with Live, BRB, and Mute badges.          │ │ │
│ │ │     └────┘                                                         │ │ │
│ │ ├────────────────────────────────────────────────────────────────────┤ │ │
│ │ │ [ ] ┌────┐  broken-blur (disabled)                                 │ │ │
│ │ │     │ BB │  ✕ ShaderRejected: unbounded loop in shaders/blur.wgsl  │ │ │
│ │ │     └────┘                                                         │ │ │
│ │ └────────────────────────────────────────────────────────────────────┘ │ │
│ │                                                                        │ │
│ │     [ Install Selected (2) ]   [ Cancel ]                              │ │
│ └────────────────────────────────────────────────────────────────────────┘ │
```

* **Default selection:** All valid, non-colliding plugins start **checked** so the common "install this pack" path is 1 click, while users can uncheck any plugin or click **`Select None`** to cherry-pick 1 item.
* **Per-plugin isolation:** Invalid packages (e.g., `ShaderRejected`, `Tier2Unavailable`) or bundled-ID collisions remain visible with a **disabled checkbox** and inline `STATE_ERROR_TEXT` reason so valid sibling plugins in the same pack can still be installed. If *every* plugin in the repo fails validation, the modal goes directly to `Failed` and deletes `.staging/` immediately.
* **Already-installed plugins:** Checked rows whose `id` already exists in `<user_plugins_dir>` show `"Already installed (vX — will update)"` (`STATE_INFO_TEXT`) so upgrades are explicit.
* **`[ Install Selected (N) ]`** stays disabled when `N == 0`. Clicking it atomically moves only the ticked plugins from `.staging/` into `<user_plugins_dir>/`, hot-loads them, and deletes `.staging/`.
* **`[ Cancel ]`** (or `Escape` while in State C2) discards `.staging/` immediately and returns to `Idle` with zero files written to `<user_plugins_dir>/`.

#### State D: Completed Install Summary Banner

Once installation finishes (auto-completed for a standalone repo, or after clicking **`Install Selected (N)`** for a multi-plugin repo), the selected `.gcplug` folders are live in `PluginRegistry` + `RenderEngine` and the modal renders a concise confirmation card:

```text
│ ┌─ ✓ INSTALLED & READY TO USE ───────────────────────────────────────────┐ │
│ │ ┌──────┐  Neon Glow                              v1.2.0 · 2026-12-20   │ │
│ │ │  NG  │  by alice  ·  [GitHub]  [▲ Unverified]                        │ │
│ │ │ 40px │  Adds an edge-reactive neon rim glow around your silhouette.  │ │
│ │ └──────┘  Branch: main · AI: matting · sha256:7c4e9b2a10f8             │ │
│ │                                                                        │ │
│ │  [ + Add Layer ]   [ View in Installed ]   [ Install Another ]         │ │
│ └────────────────────────────────────────────────────────────────────────┘ │
```

* **Multi-plugin completion (`N >= 2`):** Shows `"Installed 2 plugins from alice/my-greencam-pack"` with a compact per-plugin list (icon, name, version, `"Updated from vX to vY"` where applicable, and per-row **`+ Add Layer`**) plus **`[ View in Installed ]`** and **`[ Install Another ]`**.
* **Upgrades / reinstalls:** When the downloaded `manifest.id` replaces an already-installed user plugin, State D displays `"Updated from v1.1.0 to v1.2.0"` (with `2 px` left `ACCENT_SIGNAL` accent bar) and reloads active GPU shaders cleanly.
* **Bundled ID collision:** If a standalone repo's `manifest.id` collides with a bundled first-party plugin, the error box explicitly states that the bundled plugin was left unchanged and `.staging/` was discarded.
* Installed plugins are immediately available in both the **`Installed`** tab and the Layer Rail's Plugin Picker with zero app restart.
* If any archive-level check fails (bad URL, private/404 repo, missing `main`/`master` branch, zip-slip, > 32/64 MiB cap, > 512 entries, > 32 plugins, mixed root + nested `manifest.toml`, duplicate plugin IDs, or all packages invalid), `.staging/` is deleted immediately and an inline `STATE_ERROR` left-accented error box + logs appear with a **`Try Again`** / **`Dismiss`** action — zero files are copied into `plugins/`.

---

### 3.3 Tab 3: `Installed` — Detailed Plugin List & Safe Hot-Uninstall

```text
┌────────────────────────────────────────────────────────────────────────────┐
│ Plugin Manager                                                         [×] │
│  [ Marketplace ]   [ GitHub ]   [ Installed (5) ]                          │
│ ────────────────────────────────────────────────────────────────────────── │
│  Filter installed: [ Search by name, publisher, or id… ] [ Check Updates ] │
│                                                                            │
│  ┌──────────────────────────────────────────────────────────────────────┐  │
│  │ ┌──────┐  Neon Glow                             v1.2.0 · 2026-12-20  │  │
│  │ │ [ic] │  by alice · [GitHub] [▲ Unverified] [AI: matting]           │  │
│  │ │ 40px │  Adds an edge-reactive neon rim glow around your silhouette.│  │
│  │ └──────┘  ● Update available                                         │  │
│  │           ▸ Details  [Open Repo ↗] [+ Add Layer] [Update] [Uninstall]│  │
│  ├──────────────────────────────────────────────────────────────────────┤  │
│  │ ┌──────┐  Green Backdrop                        v1.0.0 · 2026-12-24  │  │
│  │ │ [ic] │  by GreenCam · [Bundled] [AI: matting]                      │  │
│  │ │ 40px │  Chroma-key green or custom solid color backdrop with spill │  │
│  │ └──────┘  suppression.                                               │  │
│  │           ▸ Details                   [+ Add Layer]   Bundled        │  │
│  ├──────────────────────────────────────────────────────────────────────┤  │
│  │ ┌──────┐  Virtual Background                    v1.0.0 · 2026-12-24  │  │
│  │ │ [ic] │  by GreenCam · [Bundled] [AI: matting]                      │  │
│  │ │ 40px │  Replace background with bundled images or custom PNG/GIF.  │  │
│  │ └──────┘  ▸ Details                   [+ Add Layer]   Bundled        │  │
│  └──────────────────────────────────────────────────────────────────────┘  │
│                                                                            │
│  User plugins dir: ~/.local/share/greencam/plugins/          [ Close ]     │
└────────────────────────────────────────────────────────────────────────────┘
```

#### Detailed Plugin List Item Anatomy (Shared Across `Marketplace` & `Installed`)

Every plugin row in `Installed` (and future `Marketplace` listings) renders the 6 core metadata fields plus trust/runtime badges:

| Field | Source & Fallback | Typography & Token |
| :--- | :--- | :--- |
| **Icon (`40×40 px`, `32×32` at `< 520 px`)** | Optional `manifest.icon` PNG/JPEG (`≤ 64 KiB`, decoded off-hot-path via `from_rgba_premultiplied` and cached in `egui::TextureHandle`, evicted on uninstall/upgrade) or fallback painted 2-letter monogram tile (`BG_SURFACE_ACTIVE`, `TEXT_PRIMARY` `11.37:1` — never `TEXT_MUTED` which fails AA on `BG_SURFACE_ACTIVE` at `4.05:1`; single-word/non-ASCII names fall back to first grapheme or painted plugin glyph; decode failures fall back silently to monogram) | Painted vector or cached RGBA texture; zero frame-tick disk I/O |
| **Name** | `manifest.name`, fallback `humanize(&manifest.id)` (truncated with ellipsis + full tooltip if long) | `ui.strong(...)` (`body_font()`), `TEXT_PRIMARY` |
| **Publisher / Developer** | `manifest.publisher`, fallback GitHub `<owner>` from `installed.toml` (or `"GreenCam"` for bundled, `"Unknown developer"` if absent; truncated with tooltip) | `caption_font()`, `TEXT_SECONDARY` |
| **Version** | `v<manifest.version>` | `mono_font()`, `TEXT_SECONDARY` (right-aligned header metadata) |
| **Released Date** | `manifest.released_at` (`YYYY-MM-DD`) shown in header **only when present** (never masquerade `installed_at` as a release date; `Installed YYYY-MM-DD` appears inside `▸ Details`) | `mono_font()`, `TEXT_MUTED` (on `BG_SURFACE`, `5.24:1` AA) |
| **Description** | `manifest.description` (clamped to **2 lines with ellipsis** in collapsed card; full text up to `280` chars inside `▸ Details`), fallback `StrKey::PluginNoDescription` | `body_font()`, `TEXT_SECONDARY` |
| **Status & Capability Badges** | Trust (`✓ Verified` `ACCENT_SIGNAL_TEXT` for Marketplace, `▲ Unverified` `STATE_WARN_TEXT` for GitHub, `Bundled` `STATE_INFO_TEXT` matching `theme.rs` & M5 spec — distinct from `Verified`), Source (`GitHub` `STATE_INFO_TEXT`), AI (`AI: matting` `STATE_INFO_TEXT`), State (`✕ Rejected` `STATE_ERROR_TEXT` / `▲ Trapped` `STATE_WARN_TEXT`) | `caption_font()`, glyph + text (never color-only) |
| **Action Row (`horizontal_wrapped`)** | Secondary links left (`▸ Details`, `[Open Repo ↗]` hidden when `homepage_url` is `None`); primary actions right (`[+ Add Layer]`, `[Uninstall]` or muted `Bundled`) | Wraps cleanly at `480–560 px` without clipping |
| **Expandable `▸ Details`** | Full untruncated description, `plugin_id`, tier (`Tier 1 WGSL` / `Tier 2 Wasm`), `sha256` prefix, resolved ref (`refs/heads/main`), `Installed YYYY-MM-DD`, install path or rejection reason | `mono_font()` / `caption_font()`, collapsed by default |

#### Checking for Updates (`Installed` Tab)

* **`[ Check Updates ]`** sits beside the search filter (`disabled` when 0 remote/GitHub plugins are installed; bundled plugins are skipped).
* Clicking it checks installed remote repositories **at most 2 concurrently** (deduplicating multiple plugins installed from the same multi-plugin pack into 1 upstream check, queuing the rest) against their upstream branch head commit SHA so GitHub never throttles the client. While running, the header shows `↻ Checking (1/N)… [Cancel]`.
* Per-row status on GitHub-installed plugins:
  * `↻ Checking…` (`STATE_INFO_TEXT`)
  * `✓ Up to date` (`TEXT_SECONDARY`)
  * `● Update available` (`ACCENT_SIGNAL_TEXT`) + **`[ Update ]`** button (switches to the `GitHub` tab pre-filled with the repository URL and opens the pre-download unverified risk warning before downloading; if the plugin came from a multi-plugin pack, `[ Update ]` carries its recorded `subpath` and updates only that plugin directly without re-opening the multi-plugin checkbox picker)
  * `▲ Check failed` (`STATE_WARN_TEXT`) — if GitHub returns HTTP `429`/`403` rate-limit, remaining queued checks stop and an inline amber rate-limit notice appears.

#### Empty & Search States on `Installed` Tab

* **Zero search matches:** Shows `"No installed plugins match '<query>'."` + **`[Clear filter]`** button.
* **Zero user-installed plugins (bundled only):** Shows bundled plugins normally plus a quiet footer caption (`"No community plugins installed yet — switch to GitHub to install one."`).

#### Inline Two-Step Hot-Uninstall Confirmation (on `Installed` Tab)

Clicking **`Uninstall`** on a user-installed plugin expands an inline confirmation bar inside that card (no nested modal; initial focus lands on **`Cancel`** per W3C APG least-destructive rule; **`Confirm Uninstall`** uses `STATE_ERROR` fill + `STATE_ERROR_ON` text at `4.83:1`; `Escape` cancels only the pending uninstall without closing the modal):

```text
│  ▲ Uninstall "Neon Glow"? 2 active layers in your stack will be removed.  │
│    [ Confirm Uninstall ]   [ Cancel ]                                     │
```

* Bundled plugins show a muted `Bundled` label instead of an `Uninstall` button (cannot be deleted from the read-only bundled folder).
* If the plugin has 0 active layers, the message omits the active-layer count (`Uninstall "Neon Glow" from your plugins folder?`).

---

## 4. Complete Modal State Matrix

| State (`PluginInstallPhase`) | Glyph & Token | Controls Shown | Thread / Render Invariant |
| :--- | :--- | :--- | :--- |
| `Idle` | — | URL input + **`Install`** (disabled when empty or invalid) | 0 network / disk I/O |
| `InvalidUrl(reason)` | `✕` (`STATE_ERROR_TEXT`) | Inline URL hint shown **on blur, paste, or `Enter`/click** (not every keystroke; dedicated copy for `/releases/tag/` URLs); **`Install`** disabled | Pure client-side validation |
| `AwaitingRiskAck { target }` | `▲` (`STATE_WARN_TEXT`) | Unverified warning card + **`Open repository ↗`** + ack checkbox + **`Download & Install`** + **`Cancel`**; `Install` disabled; any URL edit resets to `Idle` | **0 network calls** until user checks & confirms |
| `Downloading { bytes, total }` | `↻` (`STATE_INFO_TEXT`) | Deterministic/indeterminate progress bar (`% · MB/MB`) + streaming log + **`Cancel`** | Background `ureq` thread (`main` → `master` fallback); 32 MiB cap; **0 dropped frames** |
| `Validating` | `↻` (`STATE_INFO_TEXT`) | `"Extracting & verifying shaders…"` + log + **`Cancel`** | `.staging/` zip-slip + 64 MiB / 512 entries / 32 plugins caps + `naga` lint off render thread |
| `SelectingPlugins { job_id, repo, candidates }` | `✓` (`STATE_INFO_TEXT`) | Scrollable checkbox list of validated candidates (`Select All` / `Select None`, disabled rows for invalid/bundled-colliding siblings) + **`Install Selected (N)`** + **`Cancel`** | `.staging/<job_id>/` held off render thread until user confirms or cancels; 0 files written to `plugins/` yet |
| `Installing` | `↻` (`STATE_INFO_TEXT`) | `"Finishing install…"` (`Cancel` disabled with tooltip during final atomic rename) | Atomic rename `.staging/` → `plugins/` + `installed.toml` + hot-load |
| `Installed { items }` | `✓` (`ACCENT_SIGNAL_TEXT`) | Completed `PluginListItem` card (1 item for standalone, compact list for multi-select; shows `"Updated from vX to vY"` on upgrade) + **`+ Add Layer`** + **`View in Installed`** + **`Install Another`** (cleared on `Install Another` or editing URL) | Immediately available in Layer Rail; 0 restart |
| `Cancelled` | `○` (`TEXT_SECONDARY`) | Returns to `Idle` with brief inline caption `"Install cancelled."` + polite AccessKit announcement | `.staging/` cleaned up immediately |
| `Failed(error)` | `✕` (`STATE_ERROR_TEXT`) | Concise error detail (`2 px` `STATE_ERROR` left bar) + collapsible logs + **`Try Again`** + **`Dismiss`** | `.staging/` deleted; live pipeline untouched |

* **Tab-switch state retention:** Switching away from `GitHub` preserves an in-flight download, pending `SelectingPlugins` picker, unread `Installed` banner, or `Failed` box, while resetting `AwaitingRiskAck` (`risk_ack_checked = false`) so a stale warning is never left armed across tab switches.

---

## 5. Key End-to-End User Journeys

1. **Install a Public GitHub Plugin & Use Immediately (0 Restart, 0 Dropped Frames):**
   * User clicks **`Manage Plugins`** in the Layer Rail → modal opens on **`Marketplace`** (`Coming Soon`) → clicks **`GitHub`** tab (or **`Install from GitHub URL`**).
   * Pastes `https://github.com/alice/greencam-neon-glow` → clicks **`Install`**.
   * Inline amber **Unverified Third-Party Plugin** warning appears → user optionally clicks **`Open repository ↗`** to inspect code → ticks *"I have checked this repository and accept the risk"* → clicks **`Download & Install`**.
   * Camera preview stays smooth at 60 fps while `main` (or `master` fallback) downloads, extracts to `.staging/`, passes `manifest.toml` + `naga` WGSL loop lint, and **auto-completes** the atomic move into `<user_data_dir>/plugins/neon-glow.gcplug/`, updating `installed.toml` and hot-loading into `PluginRegistry` + `RenderEngine`.
   * Completed summary card appears with **`+ Add Layer`** and **`View in Installed`** — user adds the layer immediately with zero restart.
2. **Install Selected Plugins From a Multi-Plugin Repository (Plugin Pack):**
   * User pastes `https://github.com/alice/my-greencam-pack` → acknowledges the pre-download unverified warning → clicks **`Download & Install`**.
   * Background worker downloads & validates all plugins in `.staging/`, then displays the checkbox picker showing 3 plugins (2 valid pre-checked, 1 invalid disabled with reason).
   * User unchecks 1 valid plugin and clicks **`Install Selected (1)`** → only the ticked plugin moves atomically into `<user_data_dir>/plugins/` (recording `subpath = Some("plugins/neon-glow.gcplug")`), `.staging/` is cleaned immediately, and future `[ Update ]` clicks update only that plugin.
3. **Rejection of Unsafe / Incompatible Plugin (Safe Rollback):**
   * User pastes a GitHub repo containing an unbounded `while` loop in WGSL, a zip-slip `../evil` path, or a Tier-2 `plugin.wasm` package (v2.1).
   * Background validator rejects it inside `.staging/`, deletes `.staging/<job>`, and renders the exact structured error (`ShaderRejected` / `ZipSlip` / `Tier2Unavailable`) in the modal. Zero files touch `<user_data_dir>/plugins/` and zero frames drop.
4. **Safe Hot-Uninstall While Active in Layer Stack:**
   * User opens **`Installed`** tab → sees `Neon Glow` with 2 active instances in the stack → clicks **`Uninstall`** → sees inline warning *"2 active layers in your stack will be removed."* → clicks **`Confirm Uninstall`**.
   * Active instances strip cleanly from `PipelineConfig`, Render completes 1 frame boundary, GPU shader & overlay assets drop, `matting` AI refcount decrements (returning to `0.0 ms` idle if no other matting layer remains), folder deletes cleanly (Windows file-handle safe), and `installed.toml` updates atomically.

---

## 6. Accessibility (WCAG 2.1 AA) & Localization Rules

* **Zero color-only state signaling & painted icons:** Every warning (`▲`), error (`✕`), spinner (`↻`), verified/ready (`✓`), bundled/unverified pill, and tab active state pairs painted vectors (`theme::Icon`) + text labels passing M5's WCAG 2.1 AA contrast tests (`theme.rs`). Add `Icon::OpenExternal` (`↗`) and `Icon::ChevronRight` (`▸`) to `theme::Icon` so zero raw Unicode pictographs render as fallback boxes, and never place `TEXT_MUTED` or `BORDER_STRONG` on `BG_SURFACE_ACTIVE` (`TEXT_SECONDARY` / `TEXT_PRIMARY` only).
* **Keyboard completeness & focus trapping:**
  * Tab order inside modal: Tab bar (`Marketplace` / `GitHub` / `Installed` — supports `Left`/`Right` arrow keys per W3C APG Tabs) → active tab input/actions → Expandable `Details` → `Close`.
  * `Enter` inside a valid URL field triggers **`Install`** (opening the Risk Warning — never focusing/submitting `Download & Install`); `Enter` inside an invalid URL field surfaces the inline `InvalidUrl` message.
  * `Escape` cancels an inline uninstall confirmation, `AwaitingRiskAck`, or `SelectingPlugins` (deleting `.staging/`) first; pressing `Escape` again closes the modal and restores focus to the trigger button (`Manage Plugins`). Backdrop click closes the modal directly (preserving any in-flight background job or pending selection).
* **AccessKit live announcements:**
  * Polite announcement when multi-plugin candidates load (`"3 plugins found — select plugins to install"`), when install finishes (`"Plugin Neon Glow installed and ready"` or `"2 plugins installed and ready"`), when cancelled (`"Plugin install cancelled"`), when uninstall finishes (`"Plugin Neon Glow uninstalled"`), and when an update check finishes (`"2 plugin updates available"` or `"All installed plugins are up to date"`). Never announce per-percent download ticks.
  * Assertive announcement on validation or download failure (`ShaderRejected`, `ZipSlip`, network error).
* **Keyed `StringTable` (`StrKey`):** Every modal heading, tab title, URL placeholder, verbatim unverified risk warning, completion summary label, Marketplace coming-soon copy, uninstall confirmation, and error prefix lives in `crates/greencam-ui/src/app/keys.rs` + `i18n.rs` — zero inline user-facing string literals in `frontend/egui/panels/` (do **not** copy the legacy inline status literals in `modals.rs::model_status_badge`).

---

## 7. Resolved & Open UX Decisions

| Decision | Status | Ruling / Rationale |
| :--- | :--- | :--- |
| Modal vs Right Rail tab | **Resolved** | Popup `egui::Modal` (`Plugin Manager`) mirroring M6's `Model Manager` modal, opened from `Manage Plugins` in the Layer Rail (and Diagnostics `Plugins` tab). Keeps both side rails uncluttered for live compositing. |
| Default tab & tab order | **Resolved (human ruling)** | Tab order is **`Marketplace \| GitHub \| Installed`** with **`Marketplace`** as the default first tab when opened from the Layer Rail (and **`Installed`** when opened from a Diagnostics plugin row). |
| Verification badges | **Resolved (human ruling)** | Plugins from **`Marketplace`** display **`Verified`**; plugins from **`GitHub`** display **`Unverified`**; first-party plugins display **`Bundled`**. |
| Single pre-download risk gate + standalone auto-install / multi-plugin picker | **Resolved (human ruling)** | Once the user acknowledges the pre-download unverified-plugin warning and clicks **`Download & Install`**, the background worker downloads and validates in `.staging/` (zip-slip, caps, `manifest.toml`, `naga` WGSL loop lint). For a **standalone repo (1 plugin)**, it **auto-completes** the atomic move into `plugins/` with no extra pause; for a **multi-plugin repo (2–32 plugins)**, it presents a checkbox picker so the user ticks which plugins to install before moving only the selected folders. |
| Standalone & multi-plugin repository layouts | **Resolved (human ruling)** | Defined in [`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) §2: supports standalone repos (root `manifest.toml` or single `<id>.gcplug/`) and multi-plugin packs (`plugins/<id>.gcplug/` or flat `<id>.gcplug/`, up to 32 plugins) with zero extra repo index file. |
| `main` / `master` branch download (release versions later) | **Resolved (human ruling)** | M5b downloads from the public repository's `main` branch (falling back to `master` on 404). Exact pinned release tags/assets are deferred to a follow-up increment; `installed.toml` and `PluginSource` already carry `resolved_ref` so pinned releases drop in with zero schema change. |
| `Marketplace` scope & no GitHub Topics | **Resolved (human ruling)** | `Marketplace` shows a minimal **Coming Soon** state in M5b (zero business/monetary details, zero network requests) and plugs into `MarketplaceProvider` later. GitHub Topics browsing is intentionally excluded so users rely on the Marketplace for discovery and GitHub strictly for direct URL installs. |
| First usability experiment log | **Open (post-M5b)** | Run §1.3 5-user check after Task 10 and record any invalidated assumptions here before designing Marketplace v1. |
