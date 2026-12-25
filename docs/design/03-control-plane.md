---
type: spec
summary: Two-tier .gcplug host (declarative Tier 1 + opt-in wasmi interactive Tier 2), manifest, ABI, trust and shader-lint gates
status: approved
date: 2026-12-25
---

# 03 — Control plane (`greencam-plugin`)

**Status: design phase — markdown only, nothing implemented.** Wave 2, slice C.

* Citations `§n`, `§8.2.n`, `§8.3` → [`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md). `AGENTS.md: …` → [`../../AGENTS.md`](../../AGENTS.md). `map §n` → [`00-component-map.md`](00-component-map.md).
* **FROZEN** = AM-1 … AM-35 and the frozen rows of map §2–§3, followed verbatim; **OPEN** = not grounded in a section, listed in §11, not decided here.
* Links are relative to `docs/design/` and resolve in the integrated v2 tree.

## 1. Purpose, two-tier model, boundary types, budget share (AM-28, AM-32)

Owner crate: `greencam-plugin` (§3 Stage 3, map §1). Implements GreenCam's **pay-for-what-you-use, two-tier `.gcplug` plugin model**:

* **Tier 1 — Declarative `.gcplug` (v2.0.0 / M4, 0 Wasm cost):** `manifest.toml` + `shaders/*.wgsl` + `assets/`. Covers color grading, LUTs, blur, background replacement, and PNG/GIF stickers. No Wasm store is instantiated; uniforms flow straight from `PipelineConfig` + `dt`. M4 proves the framework with **1–2 minimal reference proof plugins** (AM-34).
* **Tier 2 — Interactive `.gcplug` (v2.0 ABI frozen now; runtime lands in v2.1 / M7):** Optional `plugin.wasm` executed via **`wasmi`** (pure-Rust WebAssembly interpreter, MIT/Apache-2.0, tiny RAM footprint, deterministic built-in fuel metering, zero JIT pages or macOS notarization friction). Supports stateful AI-interactive effects (e.g., *"palm hold → palm open → spawn & throw glowing Energy Orb"*). Instantiated **only** for enabled plugins declaring `wasm = "plugin.wasm"`; disabled or uninstalled plugins cost **0 CPU, 0 RAM, 0 GPU, 0 AI**. M7 proves the interactive framework with **1–2 minimal proof plugins** (AM-34).

| Rule (AM-4, AM-27, AM-32, FROZEN) | Statement |
| :--- | :--- |
| Never runs ML | Host owns demand-driven inference (`greencam-ai`); plugins declare `requires[]` and receive typed `TrackingFrame`s, never run models on CPU (§3 Stage 2, AM-31) |
| Never touches frame bytes | AGENTS.md: plugins never touch raw frame memory; `camera_base` and `mask` stay in VRAM (§3 Stage 2) |
| Never owns a `wgpu::Device` | Render Thread is the Single GPU Submitter (AM-29) |
| Edges | `greencam-plugin` → `greencam-core` only (AM-4/AM-5); `greencam-ui` → `greencam-plugin` for parameter UI schema |
| Budget share | §5 row "Control (All Active Tier-2 `wasmi` Plugins)" = **≤ 0.5 ms** median (0.0 ms when only Tier-1 plugins are enabled); shader passes charge to the §5 compositing row (0.0 ms when `active == 0`) |

| Boundary | Type | Direction | Grounding |
| :--- | :--- | :--- | :--- |
| Consumes | `FrameContext` (`dt_sec`, `time_sec`, `pts_ns`, `width`, `height`) | core → plugin | AM-32, AM-33 |
| Consumes | `TrackingFrame` (typed hand/face landmarks, host `GestureFlags`, capture `pts_ns`) | inference → host → plugin `update()` | AM-31, AM-32 |
| Exposes | `PluginManifest`, parameter schema for the Dynamic Inspector | plugin → ui | §3 Stage 3, §4 |
| Exposes | `UpdateResult { magic, abi_version, active, uniform_len }` + validated uniform bytes (≤ 65,536 B, AM-27) | plugin → render thread | AM-20, AM-27, AM-32 |
| Exposes | `PluginState` list (plugin health + fuel-trap counters for UI) | plugin → ui | §4, this doc §7 |

The control plane raises no sink state: `SinkKind`/`SinkState` (7-name enum, AM-2/AM-9) belong to `01`/`05`.

## 2. `PluginManifest`

Package format (FROZEN, §3 Stage 3): a **`.gcplug`** package (folder or zip) whose metadata file is **`manifest.toml`** — TOML. Layout: `manifest.toml`, optional `plugin.wasm` (Tier 2), `shaders/*.wgsl`, `assets/`. Key set `id`, `version`, `api_version`, `params[]`, `requires[]`, `shaders[]` is FROZEN (map §2, AM-4, AM-32).

| Field | Type | Validation rule | Versioned |
| :--- | :--- | :--- | :--- |
| `id` | string | `[a-z0-9_.-]{1,64}`, unique per loaded set, matches the package directory name | yes |
| `version` | string | plugin's own SemVer; free-form, display-only | yes |
| `api_version` | u32 | host ABI version the plugin was built against; accepted range `== HOST_API_VERSION`, else `Rejected(api_version)` | yes |
| `wasm` | optional path | absent = Tier 1 declarative (0 Wasm cost); present (`plugin.wasm` inside package) = Tier 2 interactive `wasmi` plugin (AM-32) | yes |
| `params` | array of param descriptors (§4) | 0..=64 entries; unique names; each has `kind`, `index`, `default`, `min`/`max` for numeric kinds | yes |
| `shaders` | array of `{ name, path, entry, scale?, scope?, blend? }` | path inside package; 0..=16 entries; optional `scale` (`0.25 \| 0.5 \| 1.0`, default `1.0`, AM-28); optional `scope` (`All \| BackgroundOnly \| ForegroundOnly`, default `All`, AM-30); every file passes loop lint (§7, AM-21) | yes |
| `requires` | array of capability names | e.g. `["matting"]`, `["hands"]` — drives demand-driven AI activation when the layer is enabled (AM-31); each must resolve in the capability registry | yes |
| `limits` | struct (§6) | each field ≤ host ceiling; absent = host default | yes |
| `trusted` | bool | derived from signature verification (post-1.0) or local trust flag in v2.0 (AM-4) | yes |
| `assets` | array of `{ name, kind }` | PNG/GIF/LUT paths inside package; 0..=64 entries; decoded on background asset worker (§3 Stage 4) | yes |

`manifest.toml` parse failure, unknown key, or out-of-range field = the package is **not listed** (no `PipelineError`: nothing entered the pipeline).

## 3. Lifecycle

| Step | What happens | Failure outcome (AM-3 names) |
| :--- | :--- | :--- |
| discover | scan plugin dirs, open `manifest.toml`, set `trusted` from local trust flag — v2.0 enforces **no** plugin signatures (AM-4) | package not listed; `PluginState::Rejected(reason)`; no `PipelineError` |
| validate — manifest | schema + `api_version` exact match + `requires` resolvable | `PipelineError::ProviderUnavailable` (or `Rejected(api_version)`); plugin not loaded |
| validate — ABI size asserts | compile-time `size_of` checks of `FrameContext` / `UpdateResult` at load (AGENTS.md) | `PipelineError::ProviderUnavailable`; plugin not loaded |
| validate — shader lint | `naga` parse + loop lint at load, never on the hot thread (§3 Stage 3, §7, AM-21) | unbounded `loop`/`while` → `PipelineError::ShaderRejected`; whole plugin refused |
| load (Tier 1 vs Tier 2) | **Tier 1 (no `wasm`):** compile WGSL + pre-size uniform slot (0 Wasm cost). **Tier 2 (`wasm` present, v2.1):** build `wasmi` `Store` with deterministic fuel + memory ceiling, instantiate, call `init()`, pre-size uniform buffer (≤ 65,536 B). Unified workspace MSRV 1.92 (AM-32) | setup or WGSL compile failure → `PipelineError::ProviderUnavailable` / `PipelineError::ShaderRejected` |
| `update()` per frame (enabled Tier 2 only) | `FrameContext` + params + `TrackingFrame` in → `UpdateResult { active, uniform_len }` + uniform bytes out (AM-32); if `active == 0`, Render skips GPU pass completely | fuel exhausted, trap, bad header, `uniform_len > 65,536` → `PipelineError::PluginTrapped` |
| disable / unload | disabling a layer drops it from the active `Vec<Layer>` and decrements `requires[]` refcounts (**0 ms GPU/AI/Wasm**); unload drops `wasmi` store, shader modules, uniform slots, texture handles | forced unload + `PluginTrapped` counter on fault |

`PipelineError` vocabulary (AM-3 + AM-6 + AM-18, canonical list in `00` §2): `ModelLoadFailed`, `ModelRunFailed(EpName)`, `ShaderRejected`, `PluginTrapped`, `ProviderUnavailable`, `AssetBudgetExceeded`.

## 4. Parameter plane

Layout rules (AGENTS.md plugin ABI rule; map §2 `FrameContext`/`UpdateResult` sketch):

| Rule | Detail |
| :--- | :--- |
| Fixed size | every ABI header (`FrameContext`, `UpdateResult`) has a compile-time `size_of` assert; uniform buffer ceiling = **65,536 B per plugin per frame** (AM-27) |
| `#[repr(C)]` only | plain layouts; no `#[repr(Rust)]`, no unions, no pointers, no `String`/`Vec`/`Box` across Wasm memory |
| Enums & bools | `#[repr(C, u32)]` / `i32` discriminants; `bool` is `u32` (0/1) on the wire; little-endian |
| No allocation | uniform staging buffers sized once at load and reused per frame (AGENTS.md render-loop rule) |

Parameter schema exposed to the UI (`plugin → ui`, §4 Dynamic Inspector):

| Kind | Wire type | UI widget | Constraint |
| :--- | :--- | :--- | :--- |
| `slider` | `f32` | slider | `min <= value <= max` from the manifest descriptor |
| `toggle` | `u32` (0/1) | checkbox | non-boolean wire value → clamped to 0/1 |
| `choice` | `i32` | dropdown | `0 <= index < options.len()` |
| `color` | `[f32; 4]` | colour picker | each channel `0.0..=1.0` |
| `vec2` | `[f32; 2]` | 2D pad | bounds from the manifest descriptor |
| compound (example only) | `MatteEdge { feather_px: 0..=32, threshold: 0.0..=1.0 }` | two widgets | semantics owned by render plane (`04`); referenced here as an example |

Per-frame parameter update path:
1. **Tier 1 (Declarative):** UI commits an immutable `PipelineConfig` snapshot; Render packs `dt`, resolution, and validated slider values straight into the plugin's pre-sized uniform buffer (`Queue::write_buffer`) — no Wasm call.
2. **Tier 2 (Interactive `wasmi`, v2.1):** Host writes `FrameContext` + current UI params + latest `TrackingFrame` (hands, host `GestureFlags`, capture `pts_ns`) into the plugin's pre-allocated Wasm linear-memory staging region, calls `update()` with a fresh deterministic fuel budget, and validates `UpdateResult { magic, abi_version, active, uniform_len }`:
   * If `active == 0`: **Render skips the plugin's GPU pass completely (0 GPU bandwidth)** while keeping the plugin armed (AM-32).
   * If `active != 0` and `uniform_len <= 65,536`: Render writes the validated uniform bytes into the plugin's uniform buffer and executes its WGSL pass.
   * Invalid header or `uniform_len > 65,536`: write is dropped, previous block reused, and `PluginTrapped` increments (AM-27).

## 5. Interactive effect reference pattern — Energy Orb (AM-31, AM-32, AM-34)

How an optional interactive proof plugin (e.g., `plugins/energy-orb.gcplug`, targeting v2.1 / M7) works on top of the frozen v2.0 contracts with zero pipeline rewrite:

1. **Manifest (`manifest.toml`):** Declares `requires = ["hands"]`, `wasm = "plugin.wasm"`, `shaders = [{ name = "orb", path = "shaders/orb.wgsl", blend = "Additive" }]`, and UI sliders (`color`, `orb_scale`, `throw_sensitivity`).
2. **Demand-driven activation:** While disabled or uninstalled, `hands` inference does not run and `wasmi` is not instantiated (**0 ms total cost**). When the user enables it in the Layer Stack, `hands` tracking activates automatically.
3. **Idle state (`active = 0`):** On each frame, `wasmi` reads `TrackingFrame` (`hands` + `GestureFlags` + `pts_ns`). Until the user performs `PalmHold → PalmOpen`, `update()` returns `UpdateResult { active: 0, uniform_len: 0 }` in ~20 µs, and Render **skips `orb.wgsl` completely (0 GPU bandwidth)**.
4. **Charging, holding & throwing (`active = 1`):** `plugin.wasm` tracks a rolling palm-position history using capture `pts_ns` to compute throw velocity (`Δpos / Δt`). On open-palm flick, it detaches the orb into ballistic physics (`pos += vel * dt`) and writes `{ orb_pos, orb_radius, orb_intensity, orb_vel }` (64 bytes of uniforms) for `orb.wgsl`. Once off-screen, it transitions back to `Idle` (`active = 0`).
5. **Composable depth layering (AM-30):** Because `PersonCutout` is a regular movable layer in `Vec<Layer>`, dragging `Energy Orb` above or below `PersonCutout` lets the orb fly in front of or behind the user with no `DrawCommand` or DAG machinery.

*(Legacy `DrawCommand`, `ParamBlock`, `ParamWrite`, and `CommandBatch` records from AM-4 remain retired from v2.0 per AM-20; dynamic multi-sprite particle emission, if ever needed beyond procedural WGSL uniforms, will use a simple fixed-capacity `QuadInstance` vertex buffer in a future minor release.)*

## 6. Trust model

| Element | Rule |
| :--- | :--- |
| Trusted flag | manifest `trusted` is derived, not asserted: `true` only when signature verifies (post-1.0); unsigned in v2.0 → `trusted = false` (AM-4) |
| Untrusted shader policy | all plugins pass the `naga` loop lint at load (AM-21); untrusted packages require static trip counts (`04` §6) — failure yields `PipelineError::ShaderRejected` + `PluginState::Rejected(shader_lint)`. `denied_by` is **never** used for shader policy (reserved for OS policy values, AM-2) |
| Trusted shader policy | loop lint still applies to all plugins (§7); trust flag buys wider resource ceilings below, never a lint exemption |
| TDR quarantine (AM-29) | if `GpuDeviceLost` fires while third-party plugins are active, all active third-party plugin shaders are immediately quarantined (`Disabled`/`Trapped`) until manually re-enabled, preventing infinite GPU TDR loops |

| Limit (manifest `limits`, host ceiling) | Trusted default | Untrusted ceiling | Notes |
| :--- | :--- | :--- | :--- |
| `wasmi` fuel per `update()` | 500 000 | 150 000 | deterministic fuel accounting inside `wasmi` (AM-32) |
| per-plugin linear memory | 8 MiB | 4 MiB | `wasmi` store memory ceiling (Tier 2 only; 0 B for Tier 1; 4 MiB accommodates Rust `wasm32` default 1 MiB stack + I/O buffers + state without custom `-zstack-size` flags) |
| uniform output per frame | 65 536 B | 65 536 B | `GpuLimits.max_uniform_bytes` (AM-27); device total 8 × 64 KiB |
| shader passes per plugin | 4 | 2 | charged to §5 compositing row; skipped when `active == 0` |
| module cache size | 64 modules, LRU | shared with trusted | compiled off the hot thread |
| assets per plugin | 64, 32 MiB decoded total | 16 | decoded on background asset worker (§3 Stage 4) |

A plugin may **not**: run ML (host owns inference, §3 Stage 2); do file or network I/O (zero host imports for fs/net); read frame pixels (AGENTS.md); spawn threads; allocate GPU resources.

## 7. Isolation guarantees

| Guarantee | Mechanism | Grounding |
| :--- | :--- | :--- |
| Safe sandbox | `wasmi` executes pure safe Rust bytecode with zero OS/fs/net imports (`catch_unwind` at any FFI boundary) | AGENTS.md, AM-32 |
| Time bounded | deterministic `wasmi` fuel per `update()` (optional separate watchdog thread if wall-clock deadline is also enabled — never on the executing thread, fixing AM-16) | AM-32 |
| Space bounded | per-plugin linear-memory ceiling + `max_uniform_bytes` 65,536 B/frame (AM-27) | §3 Stage 3, AM-27 |
| Plugin fault = plugin removed | fuel-exhausted, trapped, or bad-header plugin is disabled (`PluginState::Trapped`) and skipped; **remaining layers keep rendering** | §3 Stage 3, §7 |
| Loop-free shaders + TDR quarantine | `naga` loop lint at load (AM-21) + `GpuDeviceLost` rebuild + automatic third-party shader quarantine (AM-29) | §7, §8.2.6, AM-29 |

`PluginState` shown to the UI — **FROZEN by AM-4, exactly four names**: `Enabled`, `Disabled`, `Trapped`, `Rejected(reason)`. An `api_version` mismatch is `Rejected(api_version)` with no conversion.

## 8. Budget

| Row | Target (median) | p95 | Source |
| :--- | :--- | :--- | :--- |
| Tier-1 declarative `.gcplug` CPU cost | **0.0 ms** (uniform copy only) | 0.0 ms | AM-32 |
| Tier-2 `wasmi` `update()` — all active interactive plugins | ≤ **0.5 ms** at 8 active plugins | reported | §5 row; gate at `06-roadmap.md` M7 |
| Idle interactive plugin (`active == 0`) GPU cost | **0.0 ms** (GPU pass skipped) | 0.0 ms | AM-32 |
| Shader passes of active plugins | charged to compositing row (1.5–2.5 ms) | reported | §5 compositing row (AM-11) |
| CPU-EP fallback control share | ≤ **2 ms** (AM-4) | reported | `06-roadmap.md` M-C1 |

## 9. Filter, effect, sticker, interactive — one composable vocabulary (AM-30, AM-32)

| Row | Filter (Tier 1) | Sticker / Overlay (Tier 1) | Interactive Effect (Tier 2, e.g. Energy Orb) |
| :--- | :--- | :--- | :--- |
| kind | full-frame or masked (`All`/`BackgroundOnly`/`ForegroundOnly`) WGSL pass | batched alpha-blended PNG/GIF quad(s) | stateful `wasmi` logic + additive/blended WGSL pass |
| AI `requires[]` | `[]` or `["matting"]` | `[]` | e.g. `["hands"]` (demand-driven, 0 ms when disabled) |
| `plugin.wasm` | none (0 Wasm cost) | none (0 Wasm cost) | optional `plugin.wasm` (`wasmi`, deterministic fuel) |
| GPU cost when idle/disabled | 0 ms when disabled | 0 ms when disabled; batched when consecutive | **0 ms** when disabled **or** `active == 0` |
| lands in | §5 compositing row | §5 compositing row (batched) | §5 control (`wasmi`) + compositing (only when `active == 1`) |

## 10. Test plan

| Test | Kind | Pass condition |
| :--- | :--- | :--- |
| Tier-1 declarative `.gcplug` (1–2 minimal proof plugins: filter + overlay) | unit, headless (M4) | loads `manifest.toml` + WGSL + assets with **0 Wasm instances**; validates params + `scale` + `scope`; zero render-loop allocation growth |
| Tier-2 interactive `wasmi` proof plugin (mock Energy Orb) | unit, headless (M7) | `init()` + 300 `update()` calls fed synthetic `TrackingFrame` (`PalmHold → PalmOpen`): returns `active == 0` while idle (GPU pass skipped), `active == 1` + valid uniforms when triggered; zero per-frame allocation |
| ABI size asserts | compile-time (`const _: () = assert!(size_of…)`) | `FrameContext` and `UpdateResult` match exact frozen byte layout |
| fuel exhaustion | unit, spinning `wasmi` fixture (M7) | deterministic fuel runs out → `PluginTrapped`, plugin disabled, remaining layers keep rendering |
| uniform ceiling validation | unit | `uniform_len > 65,536` or bad magic/version → write dropped + `PluginTrapped`++, previous uniforms preserved (AM-27) |
| shader lint rejection | unit, unbounded `loop` / `while` fixtures | `PipelineError::ShaderRejected` at load, nothing compiled, hot loop untouched (AM-21) |
| manifest/ABI version gate | unit | `api_version != HOST_API_VERSION` → `PluginState::Rejected(api_version)` |
| GPU-dependent shader compile + render | `#[ignore]` | comment carries setup (`mesa-vulkan-drivers` or hardware GPU); `cargo test -p greencam-plugin -- --ignored` |

## 11. Open challenges — reconciled with design doc §10 (AM-1 … AM-35)

| ID | Challenge | Owner |
| :--- | :--- | :--- |
| OPEN-1 | uniforms vs draw commands (map C8) | **resolved by AM-20 + AM-32**: v2.0 uses `UpdateResult { active, uniform_len }` + uniforms only; `DrawCommand`/`CommandBatch` retired from v2.0 |
| OPEN-2 | plugin → gpu edge needed for `DrawCommand` types | **resolved by AM-4/AM-5**: `greencam-plugin → greencam-core` is its only crate edge |
| OPEN-3 | per-frame `wasmi` `update()` cost across 8 interactive plugins at 60 Hz | **open, owned by M7** measurement |
| OPEN-4 | shader lint is static; nested bounded loops can still cause a device reset | **resolved by AM-29**: `GpuDeviceLost` rebuild + automatic quarantine of active third-party shaders |
| OPEN-5 | CPU-fallback budget row (map C3) | **resolved by AM-4 + AM-28**: CPU-EP fallback keeps `wgpu` compositing active; control share ≤ 2 ms at M-C1 |
| OPEN-6 | `PluginState` variants & `denied_by` | **resolved by AM-2/AM-4**: `Enabled`, `Disabled`, `Trapped`, `Rejected(reason)`; `denied_by` reserved for OS policy |
| OPEN-7 | `.gcplug` signature format and trust root | **open, post-1.0** — AM-4: local trust flag only in v2.0 |
| OPEN-8 | per-plugin uniform block size & ring depth | **resolved by AM-27**: `max_uniform_bytes = 65,536 B` per plugin per frame; device limits verified at M2/M4 |
| OPEN-9 | `api_version` mismatch policy | **resolved by AM-4**: `Rejected(api_version)` with no conversion |
| OPEN-10 | `wasmtime` JIT footprint + broken same-thread epoch ticker (AM-16) | **resolved by AM-32**: replaced by opt-in `wasmi` (Tier 2 only) with deterministic fuel metering |
| OPEN-11 | Remote install/remove of `.gcplug` bundles from GitHub/GitLab without giving the plugin runtime network access | **resolved by AM-35**: dedicated background installer in M5b (`ureq` + `rustls` + `zip`, pinned release tags/assets, atomic `.staging/` validation, `installed.toml` lockfile, `trusted = false` for unsigned community installs); runtime sandbox stays 100% network-blind |

## 12. Plugin Manager — Remote Install & Hot-Uninstall (`M5b`, AM-35)

The Plugin Manager installs and removes `.gcplug` packages strictly on a **background worker thread** — the plugin execution sandbox (`wasmi` / WGSL) remains 100% network-blind (§6).

```rust
pub enum PluginSource {
    LocalPath(PathBuf),
    GitHost { host: AllowedHost, repo: String, resolved_ref: String, sha256: String },
    // Extensible without changing installed.toml format or plugin ABI
}
pub enum AllowedHost { GitHub, GitLab }
```

| Rule | Spec |
| :--- | :--- |
| Storage & lockfile | Installed plugins live in the OS user data dir (`$XDG_DATA_HOME/greencam/plugins/`, `~/Library/Application Support/greencam/plugins/`, `%LOCALAPPDATA%\greencam\plugins\`) alongside `installed.toml` recording `{ id, version, source, resolved_ref, sha256, signature }` |
| Network stack | `ureq` + `rustls` + `zip` (all MIT/Apache-2.0 — no OpenSSL, no `tokio`, never shells out to `git`) |
| Host allowlist & redirects | HTTPS only on `github.com`, `gitlab.com`, and their official release-asset CDN redirect hosts (`objects.githubusercontent.com`, `release-assets.githubusercontent.com`); requires a pinned release tag/asset (never a floating branch) |
| Archive safety | Hard size caps (**32 MiB compressed / 64 MiB uncompressed**); reject symlinks, absolute paths, and `..` traversal (zip-slip) before writing to disk |
| Atomic validate-before-install | Extract to `<plugins_dir>/.staging/<tmp>`, compute `sha256`, display manifest permission summary (`requires[]`, `wasm` present, `sha256`, *"Unverified community plugin"* badge) for explicit user confirmation, run full `manifest.toml` + `api_version` + `naga` loop-lint validation, then atomically rename into `<plugins_dir>/<plugin_id>/` and update `installed.toml`. Failure deletes `.staging/<tmp>` and surfaces `PluginState::Rejected(reason)` without touching the render loop |
| Trust invariant | `trusted` is derived **strictly** from cryptographic signature verification — never from a host allowlist. All GitHub/GitLab installs remain `trusted = false` (enforcing §6 untrusted ceilings, loop lint, and TDR quarantine) |
| Safe hot-uninstall | Remove every `LayerInstance` referencing `plugin_id` from active `PipelineConfig` → wait 1 frame boundary so Render drops GPU textures/pipelines and `greencam-ai` decrements `requires[]` refcounts → drop any `wasmi` store → remove `<plugins_dir>/<plugin_id>/` and update `installed.toml` (prevents open-file deletion failures on Windows) |
