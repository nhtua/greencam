---
type: ui-ux
summary: Studio Dark UI/UX specification for M7 Tier-2 interactive wasmi layers, Golden Aura & Soap Bubble Play controls, trapped-plugin recovery, and Control (Wasm) diagnostics
status: approved
date: 2026-12-25
---

# UI/UX Design: M7 — Tier-2 Interactive Plugins (`wasmi`) & Matting Effects

**Companion docs:** [`README.md`](README.md) · [`spec.md`](spec.md) · [`plan.md`](plan.md) · **Design system:** [`../m5-desktop-ui/ui-ux.md`](../m5-desktop-ui/ui-ux.md) · [`../m6-ai-inference/ui-ux.md`](../m6-ai-inference/ui-ux.md) · [`../m5b-plugin-manager/ui-ux.md`](../m5b-plugin-manager/ui-ux.md).

This specification is **UI-framework-blind**: every state lives in `greencam-ui::app::view_model`, every user-visible string lives in `StrKey` / `StringTable`, and `frontend/egui` projects those states onto M5's Dark Neutral Studio theme (`#141517` base, `#1C1E22` surfaces, `#3B82F6` focus accent, `#F59E0B` warning, `#EF4444` fault).

---

## 1. UX Goals & Scope Boundaries

1. **Zero new model onboarding friction:** Both M7 proof plugins (`Golden Aura`, `Soap Bubble Play`) reuse M6's existing `matting` capability (`requires = ["matting"]`). No new AI Models modal tab or model download flow is added in M7; if no matting model is installed, enabling either plugin triggers M6's existing inline missing-model banner with `[Open AI Models]`.
2. **Make pay-for-what-you-use visible:** Users immediately see when a Tier-2 interactive layer is **Active**, **Idle (`0 ms GPU`)** (when `UpdateResult.active == 0` skips the GPU pass), or **Trapped** (when fuel exhaustion, Wasm trap, or ABI/uniform violation isolated the plugin without breaking other layers).
3. **One-click recovery from plugin traps:** A trapped Tier-2 plugin never crashes or blanks the camera. Both the Inspector (when the trapped layer is selected) and Diagnostics (`Plugins` tab) provide an explicit **`[Reset & Re-enable]`** action that discards the faulted `wasmi::Store`, instantiates a fresh store, and returns the plugin to `Enabled`.
4. **Zero-refactor composable depth:** Users can drag `Golden Aura` or `Soap Bubble Play` above or below `Person Cutout` in the `Layers & Look` rail so golden aura emits behind the user or soap bubbles float in front of / behind the user.

---

## 2. Layer Stack Rail (`Layers & Look`)

Tier-2 interactive layers reuse M5's compact two-line row anatomy (drag handle, eye toggle, 40×40 icon or monogram chip, truncated display name on line 1, status/cost metadata on line 2).

| Layer runtime state | Line 2 metadata badge | Accent / tone | Behavior |
| :--- | :--- | :--- | :--- |
| Enabled & `active == 1` | `Wasm · <gpu_ms> ms · Matting` | Neutral muted (`#9CA3AF`), `Matting` chip shared with M6 | Renders live; GPU pass timed normally |
| Enabled & `active == 0` | `Wasm · Idle (0 ms GPU)` | Cool muted (`#6B7280`) | `wasmi` armed, GPU pass skipped (`AM-32`) |
| Disabled (`layer.enabled == false`) | `Disabled · 0 ms` | Dimmed row (`50%` opacity) | `wasmi` store dropped, `matting` refcount decremented (`0 ms` total) |
| Plugin state `Trapped` | `Trapped — Click to reset` | Danger pill (`#EF4444` text on `#3F1518` fill) | Layer skipped safely; remaining layers continue rendering |
| GPU TDR `Quarantined` | `Quarantined (GPU reset)` | Warning pill (`#F59E0B`) | Uses existing M5 `[Re-enable Shader]` flow (`unquarantine_shader`) |

### Plugin Manager & Layer Discovery (`modals.rs`)

* Clicking `+ Add Layer` in `Layers & Look` opens the Plugin Manager modal (`modals.rs`), which already renders `StrKey::PluginTier2Wasm` (`Tier 2 Wasm`) badges on Tier-2 interactive listings (`build_installed_listings` / `build_listing` must propagate `diag.tier` rather than hardcoding `Tier1Declarative`).
* Bundled M7 entries appear as:
  * **Golden Aura** — *"Radiant golden energy emitting from your silhouette."*
  * **Soap Bubble Play** — *"Floating soap bubbles that bounce or pop when you touch them."*

---

## 3. Dynamic Inspector & Proof-Plugin Controls

No custom hard-coded inspector widgets are needed for either proof plugin — every parameter control renders automatically from `manifest.toml` `[[params]]` through M5's existing Dynamic Inspector (`WidgetSpec`).

* **Fixed Blend Mode on Interactive layers (`inspector.rs` `Advanced` section):** Because an interactive shader's GPU pipeline blend state, render target format (`Rgba8UnormSrgb` vs `Rgba8Unorm`), and `@group(0)` binding layout are fixed by `manifest.shaders[0].blend` at load time, the Inspector displays **Blend Mode** as a read-only label (`"Blend: Additive (fixed by shader)"` / `"Blend: SrcOver (fixed by shader)"`) instead of mutable radio buttons for `LayerKind::Interactive`.

### 3.1 `Golden Aura` (`plugins/golden-aura.gcplug`)

| Param (`manifest.toml`) | Widget | Default | Range | UX intent |
| :--- | :--- | :--- | :--- | :--- |
| `color` (`color`) | HSV / HEX color picker | `#FFC738` (`[1.0, 0.78, 0.22, 1.0]`) | RGBA `0..1` | Warm golden default; customizable to blue/violet/emerald energy |
| `intensity` (`slider`) | Slider | `1.0` | `0.0..=2.0` | Setting to `0.0` triggers `active == 0` (`0 ms GPU`) |
| `radius` (`slider`) | Slider | `0.024` | `0.005..=0.06` | Normalized outer halo spread around the matting contour |
| `pulse_speed` (`slider`) | Slider | `1.4` | `0.0..=4.0` | Breathing / shimmer harmonic speed |
| `motion_boost` (`slider`) | Slider | `1.0` | `0.0..=2.0` | Extra glow charge when the person moves |

### 3.2 `Soap Bubble Play` (`plugins/soap-bubble-play.gcplug`)

| Param (`manifest.toml`) | Widget | Default | Range | UX intent |
| :--- | :--- | :--- | :--- | :--- |
| `bubble_count` (`slider`) | Slider (rounded to integer in Wasm) | `12.0` | `0.0..=24.0` | Setting to `0` lets existing bubbles clear and enters `active == 0` (`0 ms GPU`) |
| `bubble_size` (`slider`) | Slider | `0.052` | `0.02..=0.10` | Base bubble radius in normalized viewport height |
| `pop_chance` (`slider`) | Slider | `0.40` | `0.0..=1.0` | Probability (`0%` = always bounce, `100%` = always pop) on silhouette collision |
| `bounce_force` (`slider`) | Slider | `1.0` | `0.2..=2.0` | Outward rebound impulse when a bubble bounces off the person |
| `float_speed` (`slider`) | Slider | `0.18` | `0.05..=0.60` | Base upward drift speed |

### 3.3 Inline Trapped-Plugin Remediation Banner (Inspector Top)

When the selected layer belongs to a plugin in `PluginState::Trapped`, render a compact danger banner at the top of the Inspector above its parameters:

* **Title:** `Plugin paused after a runtime fault` (`StrKey::PluginTrappedBannerTitle`)
* **Detail:** Displays the last trap reason (e.g., `fuel limit exceeded`, `uniform_len exceeds 65,536 B`, `invalid UpdateResult header`) and total trap count (`Traps: N`).
* **Primary button:** **`[ Reset & Re-enable ]`** (`StrKey::PluginResetAndReenable`) — dispatches `UiCommand::ResetTrappedPlugin(plugin_id)`.

---

## 4. Diagnostics Drawer (`Timing` & `Plugins` Tabs)

### 4.1 `Timing` Tab — Control (Wasm) Stage Row

Add a dedicated `Control (Wasm)` row to the per-stage timing breakdown (aligned with `03-control-plane.md` §8 and `06-roadmap.md` §3):

* **When `wasm_instance_count == 0`:** displays `0.00 ms` (`0 active Wasm instances`).
* **When `wasm_instance_count > 0`:** displays `median / p95 ms` (e.g., `0.08 / 0.14 ms · budget ≤ 0.50 ms`), plus `N active Wasm instances`. Highlight in warning amber (`#F59E0B`) if `p95 > 0.50 ms`.

### 4.2 `Plugins` Tab — Tier-2 Health & Fault Counters

Extend the existing `Plugins` diagnostics table with clear Tier-2 visibility (reusing `PluginDiagnostics` from `greencam-plugin::state`):

| Column | Content |
| :--- | :--- |
| `Plugin` | Display name + `id` |
| `Tier` | `Tier 1 Declarative` or `Tier 2 Wasm` (`StrKey::PluginTier2Wasm`, already present) |
| `Trust` | `Unverified` (v2.0/v2.1 unsigned local/community packages) |
| `State` | `Enabled`, `Disabled`, `Trapped`, or `Rejected(<reason>)` |
| `Runtime` | `Idle (0 ms GPU)` / `Active` / `Traps: N · Overruns: M` |
| `Action` | `[Reset & Re-enable]` when `State == Trapped`; `[Re-enable Shader]` when GPU-quarantined |

### 4.3 Plugin Manager Modal (`M5b` Continuity)

No layout redesign required: `M5b` already displays `PluginTier::Tier2Wasm` (`Tier 2 Wasm`) and the pre-download unverified-plugin warning with `wasm` capability disclosure (`modals.rs:1781`, `modals.rs:3620`). Community Tier-2 `.gcplug` repositories installed from GitHub flow through `.staging/` validation (now validating `.wasm` size, zero imports, required exports, and `naga` loop lint) and hot-load directly without restarting GreenCam.

---

## 5. Accessibility & Localization (`WCAG 2.1 AA`, `StringTable`)

* **Keyboard navigation:** `[Reset & Re-enable]` in both Inspector and Diagnostics must be keyboard-focusable (`Tab`/`Enter`/`Space`) with descriptive `AccessKit` labels naming the plugin (`"Reset and re-enable Golden Aura"`).
* **No color-only status:** `Idle`, `Active`, `Trapped`, and `Quarantined` states always include text labels alongside color pills (contrast ratio `≥ 4.5:1` against `#1C1E22` / `#3F1518`).
* **Localization (`StrKey`):** Every new string (banner title, `[Reset & Re-enable]`, `Idle (0 ms GPU)`, `Control (Wasm)`, `Traps`, `Overruns`, `Wasm` tag) must be registered as a `StrKey` variant in `crates/greencam-ui/src/app/keys.rs` and `crates/greencam-ui/src/app/i18n.rs` — zero hard-coded English literals in `frontend/egui/`.
