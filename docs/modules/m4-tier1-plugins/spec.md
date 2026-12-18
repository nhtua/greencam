---
type: spec
summary: Implementation specification for M4 (Tier-1 declarative .gcplug plugin framework, greencam-gpu filter/JPEG extensions, and tint-color + image-sticker proof plugins)
status: approved
date: 2026-12-18
---

# Spec: M4 — Tier-1 Declarative `.gcplug` Plugin Framework (`greencam-plugin` + proof plugins)

**Milestone:** M4 in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3.
**Owner crates:** `greencam-plugin` (`crates/greencam-plugin/`, new workspace member — Tier-1 declarative `.gcplug` host), minimal scoped extensions to `greencam-gpu` (`crates/greencam-gpu/src/{texture.rs,compositor/,recovery.rs}` for JPEG asset decoding, Tier-1 filter shader binding/dispatch, and `OPEN-8` limit verification), first-party proof packages under `plugins/` (`tint-color.gcplug`, `image-sticker.gcplug`), and Linux visual QA / system-gate harness in `crates/greencam-io/` (`[dev-dependencies]` only).
**Upstream authority:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§3 Stage 3–4, §5, §6, §7, §10 AM-4, AM-6, AM-20, AM-21, AM-27…AM-35), [`../../design/00-component-map.md`](../../design/00-component-map.md) (§1–§3), [`../../design/03-control-plane.md`](../../design/03-control-plane.md) (§1–§11), [`../../design/04-render-plane.md`](../../design/04-render-plane.md) (§1–§6, §9–§11), [`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) (§3–§4), [`../../../AGENTS.md`](../../../AGENTS.md).

This specification is **implementation-ready** for downstream coding agents. It assumes **M0**,
**M1**, **M2** (`RenderEngine`, `LayerCompositor`, `TextureManager`, `lint`), and **M3**
(`OutputReadbackRing`, `v4l2loopback` / `PipeWire` / `PreviewSink` visual QA) are complete,
introduces no new architectural rulings, and changes no frozen contract or budget threshold (`AM-11`).

---

## 1. Objective & Scope

### Objective

Land GreenCam's **Tier-1 declarative `.gcplug` plugin framework** (`greencam-plugin`) with **0.0 ms Wasm overhead** (`AM-32`), proving external package discovery, strict `manifest.toml` + `api_version` + `requires[]` + `scale`/`scope` validation, load-time `naga` WGSL loop linting (`AM-21`), zero-allocation uniform packing, `OPEN-8` uniform-slot verification against `GpuLimits` (`65,536 B`), and end-to-end composability & visual QA through M3 output using **exactly 2 minimal proof plugins** (`AM-34`):

1. **`tint-color`** (`plugins/tint-color.gcplug`) — declarative WGSL color-tint filter supporting `scope` (`All` / `BackgroundOnly` / `ForegroundOnly`), `scale` (`0.25` / `0.5` / `1.0`), `color`, and `strength`.
2. **`image-sticker`** (`plugins/image-sticker.gcplug`) — declarative image sticker overlay supporting **JPEG, PNG, and animated GIF** assets, batched through `greencam-gpu`'s `overlay_batch.wgsl` with `choice`, `vec2` position/size, `slider` opacity, and `toggle` visibility.

### In scope (M4 deliverables)

1. **New workspace crate `greencam-plugin` (Tier 1, `AM-4`, `AM-32`):**
   * Joins root `[workspace] members` (`Cargo.toml`), inherits `unsafe_code = "forbid"`, zero `#[cfg(target_os)]`, links **`greencam-core` as its sole workspace runtime dependency**.
   * Package directory discovery (`manifest.toml` + `shaders/*.wgsl` + `assets/*`) with path-traversal/symlink containment and directory-name-to-`id` enforcement (`03` §2).
   * Strict `PluginManifest` parser (`#[serde(deny_unknown_fields)]`), `HOST_API_VERSION` exact-match gate (`PluginState::Rejected(RejectionReason::ApiVersion)`), capability resolution (`requires[]` → `CapabilityId`), trust-tier resource ceilings (`03` §6; `trusted = false` derived by host in v2.0), and manifest parameter schema (`slider`, `toggle`, `choice`, `color`, `vec2` — ready for M5 Dynamic Inspector).
   * Load-time WGSL lint gate (`naga 31` `wgsl-in`, `AM-21`: `WHILE_NOT_ALLOWED`, `LOOP_UNBOUNDED`, `UNIFORM_BOUND`, `ARRAY_OVER_LIMIT`, plus Tier-1 binding & entry-point validation) returning `PipelineError::ShaderRejected`.
   * Frozen `PluginState` (`Enabled`, `Disabled`, `Trapped`, `Rejected(RejectionReason)`) — exact 4 variants (`AM-4`, never reusing `DeniedBy`).
   * Deterministic WGSL `std140` parameter layout compiler (computed once at load) + zero-allocation per-frame `Tier1UniformHeader` + parameter packer (`<= MAX_UNIFORM_BYTES = 65,536 B`) + zero-allocation overlay evaluator (`OverlayEval`).
   * Explicit `wasm` field rejection in M4 (`PluginState::Rejected(RejectionReason::Tier2Unavailable)`) so zero Wasm engines/stores exist at M4 (**0.0 ms** Wasm cost).
2. **Minimal `greencam-gpu` extensions (preserving 100% M2/M3 compatibility):**
   * **JPEG asset decoding (`texture.rs`):** enable `"jpeg"` feature on existing `image = "0.25"` crate (see §2 dependency research); add `AssetSource::JpegFile(PathBuf)` and `AssetSource::EncodedJpegBytes(Arc<[u8]>)` routed through `image::Limits` (`MAX_ASSET_DIMENSION`, `max_texture_bytes_per_plugin`) and `TextureManager` disk re-decode on `GpuDeviceLost`.
   * **Tier-1 plugin filter shaders (`compositor/mod.rs`, `compositor/frame_loop.rs`, `recovery.rs`):** add `FilterPluginShaderDesc` + `register_filter_plugin_shader()` using the 5-binding group-0 filter layout (`@binding(0)` dynamic uniform ring `max_layers × MAX_UNIFORM_BYTES`, `@binding(1)` `src_tex`, `@binding(2)` `cam_tex`, `@binding(3)` `mask_tex`, `@binding(4)` `linear_sampler`), pre-built `[BindGroup; 2]` per ping-pong state off the hot path, updating `encode_filter` to accept `input: &LayerFrameInput<'_>` and dispatch external `LayerKind::Filter` layers with full `PassScale` (`Full`/`Half`/`Quarter`), `LayerScope`, uniform-overrun rejection (`AM-27`), and 7-step TDR quarantine (`AM-29`). Existing M2 `register_plugin_shader` (`Interactive`) and built-in `filter_builtin` paths stay unchanged.
   * **`OPEN-8` uniform-slot limit check (`recovery.rs` / `limits.rs`):** `verify_uniform_limits()` verifying live `wgpu::Limits` against `MAX_UNIFORM_BYTES` (`65,536 B`), `min_uniform_buffer_offset_alignment`, `max_layers * MAX_UNIFORM_BYTES`, and `max_plugin_shaders = 8` (`8 × 64 KiB` active binding ceiling).
3. **2 minimal proof plugins under `plugins/` (`AM-34`):**
   * `plugins/tint-color.gcplug/` (`manifest.toml` + `shaders/tint.wgsl`).
   * `plugins/image-sticker.gcplug/` (`manifest.toml` + tiny generated `assets/badge.png`, `assets/frame.jpg`, `assets/pulse.gif`).
4. **Named M4 exit tests & visual QA (`06-roadmap.md` §3):**
   * `crates/greencam-plugin/tests/fixture_declarative_proof_plugins.rs` (OS-blind headless E2E: discovery → load → `RenderEngine` + M3 `OutputReadbackRing` → pixel checks for tint/PNG/JPEG/GIF/composability/quarantine + `OPEN-8` check + 300-frame `countme` zero-alloc check).
   * `crates/greencam-plugin/tests/shader_lint_rejects_unbounded.rs` (all AM-21 lint IDs + binding/entry-point rejections).
   * `crates/greencam-plugin/tests/abi_size_assertions.rs` (compile-time ABI sizes + `UpdateResult` + `Tier1UniformHeader` + uniform ceiling tests).
   * `crates/greencam-io/examples/m4_plugin_qa.rs` + `crates/greencam-io/tests/system_gate_m4_plugins_p95.rs` (live OBS/Chrome visual QA with both proof plugins + M4 system-gate re-run).

### Explicitly out of scope for M4 (do NOT implement)

* No `wasmi` dependency, Wasm execution, `plugin.wasm` fixtures, or Energy Orb interactive plugin — deferred to **M7 (v2.1)** (`AM-32`, `AM-34`).
* No `greencam-ui` (`winit` / `egui`) panels or Dynamic Inspector widgets — deferred to **M5** (M4 only exposes the read-only `PluginManifest` / `ParamDescriptor` / `PluginState` API that M5 consumes).
* No remote GitHub/GitLab installer (`ureq` / `rustls` / `zip` / `installed.toml` / `.gcplug` zip extraction) — deferred to **M5b** (`AM-35`).
* No `greencam-ai` (`ort`, live matting/hands) — deferred to **M6** (scoped filters use M2's static mock mask in tests until M6).
* No cryptographic plugin signing or trust roots — deferred to **post-1.0** (`OPEN-7`, `AM-4`: local trust flag only; unsigned plugins remain `trusted = false`).
* No LUT (`.cube` / 3D texture) decoder implementation in M4 — `AssetKind::Lut` is reserved in the manifest schema so future LUT plugins fit without schema churn, while load-time decoder wiring lands only when a LUT plugin is introduced (`ponytail`).
* No extra plugins beyond `tint-color` and `image-sticker` (`AM-34`).

---

## 2. Tech Stack, Dependency Research & PR Hygiene

### Image sticker format research: JPEG vs PNG vs GIF

Per the M4 requirement to support **JPEG/PNG/GIF** only if dependencies stay minimal:

| Format | Already in `Cargo.lock`? | Required change | New transitive crates | License | MSRV | Native / C build deps | Verdict |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **PNG** | Yes (`image 0.25.10`, feature `"png"`) | None — already implemented in `greencam-gpu::texture` (M2) | **0** | MIT OR Apache-2.0 | 1.80 | None (pure Rust) | **Include** |
| **GIF** | Yes (`gif 0.13.3`) | None — already implemented with disposal compositing + 2D array slices in `greencam-gpu::texture` (M2) | **0** | MIT OR Apache-2.0 | 1.65 | None (pure Rust) | **Include** |
| **JPEG** | `image 0.25.10` already locked; `"jpeg"` feature disabled | Enable `"jpeg"` feature on `image = "0.25"` in `crates/greencam-gpu/Cargo.toml` | **3 tiny pure-Rust crates** (`zune-core`, `zune-jpeg`, `jpeg-encoder`) | `MIT OR Apache-2.0 OR Zlib` (`zune-*`); `(MIT OR Apache-2.0) AND IJG` (`jpeg-encoder`) | ≤ 1.88 (`jpeg-encoder` 0.7: 1.87) | **None** (pure Rust; no C compiler, no `nasm`, no `turbojpeg`) | **Include** |

**Decision:** Support **all three (JPEG, PNG, and animated GIF)**. Enabling `"jpeg"` on the already-locked `image 0.25.10` crate adds only 3 small pure-Rust permissively licensed crates (`zune-core`, `zune-jpeg`, `jpeg-encoder` — `MIT OR Apache-2.0 OR Zlib` and `(MIT OR Apache-2.0) AND IJG`, all compatible with the Apache-2.0 core), zero C/nasm build dependencies, and reuses `texture.rs`'s existing `image::Limits` (`MAX_ASSET_DIMENSION`, `max_texture_bytes_per_plugin`) and `GpuDeviceLost` disk re-decode pipeline with ~25 lines of Rust. (Using `turbojpeg` from `greencam-io` would violate `gpu → core` crate boundaries and pull C/nasm build chains into `greencam-gpu`, so `image`'s pure-Rust `"jpeg"` feature is strictly superior.)

### Full M4 dependency table

| Crate | Dependency | Version / Feature | License | MSRV | Purpose & Justification |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `greencam-plugin` | `greencam-core` | workspace path | Apache-2.0 | 1.92 | Sole workspace runtime edge (`00` §3, `AM-4`): `CapabilityId`, `FrameContext`, `UpdateResult`, `LayerInstance`, `LayerKind`, `LayerScope`, `BlendMode`, `PassScale`, `ParamValue`, `PipelineError`, `HOST_API_VERSION`, `MAX_UNIFORM_BYTES` |
| `greencam-plugin` | `serde` | `"1"`, `features = ["derive"]` | MIT OR Apache-2.0 | ≤ 1.92 | **Already locked (`1.0.230`, 0 new transitive crates):** `manifest.toml` deserialization with `#[serde(deny_unknown_fields)]` |
| `greencam-plugin` | `toml` | `"1"` | MIT OR Apache-2.0 | ≤ 1.92 | **Already locked (`1.2.3+spec-1.1.0`, 0 new transitive crates):** strict TOML v1.1 parsing for `.gcplug/manifest.toml` (`03` §2) |
| `greencam-plugin` | `naga` | `"31"`, `default-features = false`, `features = ["wgsl-in"]` | MIT OR Apache-2.0 | 1.87 | **Already locked (`31.0.1`, 0 new transitive crates, no `wgpu`):** load-time WGSL parse + validate + AM-21 loop lint & binding check inside `greencam-plugin` without adding a `plugin → gpu` edge |
| `greencam-gpu` | `image` | `"0.25"`, `default-features = false`, `features = ["png", "jpeg"]` | MIT OR Apache-2.0 (`zune-*`: MIT OR Apache-2.0 OR Zlib; `jpeg-encoder`: (MIT OR Apache-2.0) AND IJG) | ≤ 1.88 | Adds `"jpeg"` feature alongside existing `"png"` for JPEG image stickers (3 pure-Rust crates: `zune-core`, `zune-jpeg`, `jpeg-encoder`) |
| `greencam-plugin` *(dev)* | `greencam-gpu`, `countme` | workspace / `"3.0.1"`, `features = ["enable"]` | Apache-2.0 / MIT | ≤ 1.92 | Headless integration tests (`fixture_declarative_proof_plugins`) and zero-alloc `countme` gate; never enters runtime `[dependencies]` |
| `greencam-io` *(dev)* | `greencam-plugin` | workspace path | Apache-2.0 | 1.92 | Linux visual QA runner (`m4_plugin_qa`) and hardware `system_gate_m4_plugins_p95` test; keeps `#[cfg(target_os = "linux")]` confined to `greencam-io` |

**New-dependency PR note requirement (`AGENTS.md`):** The M4 PR description must record:
* `image` `"jpeg"` feature (`zune-core`, `zune-jpeg`, `jpeg-encoder`): license (`MIT OR Apache-2.0 OR Zlib` for `zune-*`, `(MIT OR Apache-2.0) AND IJG` for `jpeg-encoder` 0.7 — all permissive, no GPL/AGPL), MSRV (`≤ 1.88`), build-time cost (3 small pure-Rust crates, zero native build tools), and why hand-rolling a JPEG decoder in-tree is rejected.
* `serde` (`1.0.230`), `toml` (`1.2.3+spec-1.1.0`), `naga` (`31.0.1`) promoted to direct dependencies of `greencam-plugin`: all MIT OR Apache-2.0, MSRV ≤ 1.87, **0 new transitive crates** added to `Cargo.lock`.

**Boundary & `unsafe` hygiene (`00` §3, `AGENTS.md`):**
* `greencam-plugin` inherits `[workspace.lints]` (`unsafe_code = "forbid"`), has zero `#[cfg(target_os)]`, and its runtime `[dependencies]` never include `greencam-gpu`, `greencam-io`, `greencam-ai`, `wgpu`, `wasmi`, or any network/HTTP crate (`03` §6: runtime sandbox stays 100% network-blind).
* `greencam-gpu` stays `unsafe_code = "forbid"` with zero `#[cfg(target_os)]` and never depends on `greencam-plugin`.
* Even including `[dev-dependencies]`, the graph stays strictly acyclic: `greencam-io (dev) → greencam-plugin (dev) → greencam-gpu → greencam-core`.

---

## 3. Commands

All commands run from the workspace root:

```sh
# Format & lint gates
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings

# Headless unit + integration tests (all OS)
cargo test --workspace

# Named M4 exit tests (headless, all OS)
cargo test -p greencam-plugin --test abi_size_assertions
cargo test -p greencam-plugin --test shader_lint_rejects_unbounded
cargo test -p greencam-plugin --test fixture_declarative_proof_plugins

# Existing M0/M2 seam & allocation regression gates
cargo test -p greencam-core --test cfg_and_abi_gates
cargo test -p greencam-gpu --test render_loop_alloc
cargo test -p greencam-gpu --test composable_layers
cargo test -p greencam-gpu --test device_lost_recovery_quarantine

# M4 headless & hardware system gate re-run with both proof plugins active
cargo test -p greencam-io --all-features --test system_gate_m4_plugins_p95
# Setup: /dev/videoN webcam + sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
cargo test -p greencam-io --all-features --test system_gate_m4_plugins_p95 -- --ignored --nocapture

# Live OBS + Chrome visual QA with tint-color + image-sticker plugins
# Headless mock smoke test:
cargo run -p greencam-io --all-features --example m4_plugin_qa -- --mock --frames 30
# Hardware V4L2 -> M4 proof plugins -> v4l2loopback:
# Setup: sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
cargo run -p greencam-io --all-features --example m4_plugin_qa -- --output /dev/video10 --frames 1800

# Criterion benches (verify no composite regression vs M2/M3 baseline)
cargo bench -p greencam-gpu --bench composite_5layers_1080p
cargo bench -p greencam-gpu --bench render_loop_alloc

# Doc & secret gates
python3 scripts/check-docs.py --strict
rayloc scan --staged
```

---

## 4. Project Structure

```text
Cargo.toml                                                # Add "crates/greencam-plugin" to [workspace] members

crates/greencam-plugin/
├── Cargo.toml                                            # Runtime deps: greencam-core, serde, toml, naga (0 new lockfile crates); dev-deps: greencam-gpu, countme
├── src/
│   ├── lib.rs                                            # Public exports, HOST_API_VERSION re-export, crate-level docs
│   ├── state.rs                                          # Frozen 4-variant PluginState, RejectionReason, PluginTier, PluginDiagnostics
│   ├── manifest.rs                                       # PluginManifest, ParamDescriptor, ParamKind, ShaderEntry, AssetEntry, AssetKind, PluginLimits, strict TOML loader + path-containment validation
│   ├── lint.rs                                           # Load-time naga WGSL validator (AM-21 loop lint + Tier-1 binding & entry-point contract)
│   ├── uniform.rs                                        # Tier1UniformHeader (#[repr(C)], 32 B), WGSL std140 ParamLayout compiler, zero-alloc pack_tier1_uniforms(), OverlayEval
│   └── host.rs                                           # PluginPackage, PluginRegistry (discovery + validation + default LayerInstance builder), PluginHost (zero-alloc per-frame Tier-1 evaluator, 0 Wasm instances)
└── tests/
    ├── abi_size_assertions.rs                            # Named M4 exit test: compile-time ABI size/align checks + UpdateResult + uniform ceiling & clamping tests
    ├── shader_lint_rejects_unbounded.rs                  # Named M4 exit test: WHILE_NOT_ALLOWED, LOOP_UNBOUNDED, UNIFORM_BOUND, ARRAY_OVER_LIMIT, binding/entry rejections
    └── fixture_declarative_proof_plugins.rs              # Named M4 exit test: loads plugins/{tint-color,image-sticker}.gcplug, 0 Wasm, pixel-verifies tint/PNG/JPEG/GIF/composability/quarantine + OPEN-8 + 300-frame countme zero-alloc

crates/greencam-gpu/
├── Cargo.toml                                            # Enable "jpeg" feature on image = "0.25" (features = ["png", "jpeg"])
├── src/
│   ├── limits.rs                                         # Add UniformLimitReport + verify_uniform_limits(device_limits, gpu_limits) (OPEN-8)
│   ├── texture.rs                                        # Add AssetSource::{JpegFile, EncodedJpegBytes} + format-pinned decode_static_image (PNG + JPEG)
│   ├── compositor/
│   │   ├── mod.rs                                        # Add FilterPluginShaderDesc, register_filter_plugin_shader(), per-plugin [BindGroup; 2] rebuilt in sync_pipelines
│   │   └── frame_loop.rs                                 # Route external LayerKind::Filter plugin_ids through registered filter plugin entry (scale/scope/uniform-overrun safe, zero create_*)
│   └── recovery.rs                                       # Expose RenderEngine::register_filter_plugin_shader(), verify_uniform_limits(), and TDR quarantine/re-registration for filter plugins
└── tests/
    └── composable_layers.rs                              # Add unit/integration coverage for JPEG AssetSource + Tier-1 filter plugin shader + OPEN-8 check

crates/greencam-io/
├── Cargo.toml                                            # Add greencam-plugin to [dev-dependencies] ONLY
├── examples/
│   └── m4_plugin_qa.rs                                   # Live visual QA runner (real V4L2 or --mock) loading plugins/{tint-color,image-sticker}.gcplug -> M3 output
└── tests/
    └── system_gate_m4_plugins_p95.rs                     # Headless + #[ignore] hardware system gate re-run with both M4 proof plugins active

plugins/
├── tint-color.gcplug/
│   ├── manifest.toml                                     # Tier-1 filter manifest (color + strength params)
│   └── shaders/
│       └── tint.wgsl                                     # Linear-space scoped color-tint shader passing AM-21 lint
└── image-sticker.gcplug/
    ├── manifest.toml                                     # Tier-1 overlay manifest (asset choice + position/size vec2 + opacity + visible toggle)
    └── assets/
        ├── badge.png                                     # Tiny valid 32x32 RGBA PNG sticker with transparent border
        ├── frame.jpg                                     # Tiny valid 32x32 opaque JPEG sticker
        └── pulse.gif                                     # Tiny valid 32x32 2-frame animated GIF sticker (200 ms delay)
```

---

## 5. Detailed Module & Contract Specifications

### 5.1 `greencam-plugin/src/state.rs` — Frozen `PluginState` & Diagnostics (`03` §7, `AM-4`)

```rust
/// Frozen 4-variant plugin lifecycle state surfaced to the UI (`03` §7, AM-4).
/// `DeniedBy` is NEVER used here (reserved strictly for OS permission policies, AM-2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PluginState {
    Enabled,
    Disabled,
    Trapped,
    Rejected(RejectionReason),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RejectionReason {
    /// Exact `api_version != HOST_API_VERSION` mismatch (`03` §2, AM-4 — no conversion).
    ApiVersion { found: u32, expected: u32 },
    /// Load-time `naga` parse, validation, loop-lint, or binding violation (`AM-21`).
    ShaderLint(String),
    /// Unknown or unavailable capability in `requires[]`.
    CapabilityUnavailable(String),
    /// Exceeded trust-tier asset count, shader pass count, or byte ceiling (`03` §6, `AM-6`).
    AssetBudget(String),
    /// Malformed TOML, unknown key, invalid `id`, out-of-range default, duplicate `id`, or path traversal (`03` §2).
    ManifestInvalid(String),
    /// Package declares `wasm = "..."` (Tier 2 interactive `wasmi`), which lands in M7 (v2.1).
    Tier2Unavailable,
}
```

* `PluginTier`: `Tier1Declarative` | `Tier2Wasm` (M4 loads only `Tier1Declarative`).
* `PluginDiagnostics`: `{ plugin_id: String, state: PluginState, tier: PluginTier, trusted: bool, trapped_count: u64, uniform_overrun_count: u64 }` — read-only telemetry for M5 UI Diagnostics (`05` §4).
* `RejectionReason::Display` renders concise machine-stable prefixes (`api_version`, `shader_lint`, `capability_unavailable`, `asset_budget`, `manifest_invalid`, `tier2_unavailable`) so UI and tests match `03` §2/§6–§7 cleanly.

### 5.2 `greencam-plugin/src/manifest.rs` — `PluginManifest` & Strict Validation (`03` §2, §4, §6)

#### TOML schema (every deserialized struct carries `#[serde(deny_unknown_fields)]`)

```toml
# Example: plugins/tint-color.gcplug/manifest.toml
id = "tint-color"
version = "1.0.0"
api_version = 1
kind = "filter"        # optional: "filter" | "overlay" | "background" | "interactive" (inferred if omitted)
requires = []          # capability names: "matting" | "hands" | "face" | "pose"

[[shaders]]
name = "tint"
path = "shaders/tint.wgsl"
entry = "fs_main"      # fragment entry point (03 §2 key name)
vertex_entry = "vs_main" # optional, defaults to "vs_main"
scale = 1.0            # optional: 0.25 | 0.5 | 1.0 (default 1.0)
scope = "All"          # optional: "All" | "BackgroundOnly" | "ForegroundOnly" (default "All")
blend = "Replace"      # optional: "SrcOver" | "Additive" | "Replace" (default "Replace" for filter, "SrcOver" for overlay)

[[params]]
name = "color"
kind = "color"
index = 0
default = [1.0, 0.85, 0.65, 1.0]

[[params]]
name = "strength"
kind = "slider"
index = 1
default = 0.5
min = 0.0
max = 1.0
```

#### Exact validation rules

| Field | Rule | Failure outcome |
| :--- | :--- | :--- |
| Unknown key / TOML syntax error | Rejected by `#[serde(deny_unknown_fields)]` | Not listed in active catalog; `PluginState::Rejected(ManifestInvalid(_))`; **no `PipelineError`** (`03` §2) |
| `id` | `1..=64` ASCII bytes in `[a-z0-9_.-]`; cannot start/end with `.` or contain `..`; unique per loaded set; package directory basename must equal `id` or `"{id}.gcplug"` *(minor bundle-folder clarification of `03` §2 matching `03` §5's `plugins/energy-orb.gcplug` convention)* | `Rejected(ManifestInvalid(_))` |
| `version` | Non-empty SemVer display string (`1..=64` chars) | `Rejected(ManifestInvalid(_))` |
| `api_version` | Must equal `greencam_core::HOST_API_VERSION` (`1`) verbatim | `Rejected(ApiVersion { found, expected })` (`AM-4`, no conversion) |
| `trusted` | **Host-derived, never trusted from TOML (`03` §6, `AM-4`):** unsigned v2.0 packages always resolve to `trusted = false` (rejected if a TOML file tries to set `trusted = true` directly, because `#[serde(deny_unknown_fields)]` forbids author-asserted trust) | `manifest.trusted = false` in v2.0 |
| `wasm` | Optional relative path inside package; path-checked first; in M4 (Tier 1 only), any `Some(_)` yields `Rejected(Tier2Unavailable)` with **0 Wasm instances** | `Rejected(Tier2Unavailable)` |
| `kind` | Optional explicit `LayerKind` (`filter` / `overlay` / `background` / `interactive`). If omitted: `Interactive` if `wasm.is_some()`, else `Filter` if `!shaders.is_empty()`, else `Overlay` if `!assets.is_empty()`. Consistency rules: `Interactive` with `wasm = None` → `ManifestInvalid` (with `wasm = Some(_)` → `Tier2Unavailable`); `Filter` requires `shaders.len() == 1` in M4 (single-pass Tier-1 filter; multi-pass `Filter` and custom `Background` plugins are rejected cleanly as unsupported in M4 rather than silently dropping extra shaders); `Overlay` requires `assets.len() >= 1` and `shaders.is_empty()` | `Rejected(ManifestInvalid(_))` or `Rejected(Tier2Unavailable)` |
| `params[]` | `0..=64` entries; unique non-empty ASCII names (`[a-z0-9_-]{1,64}`); `index` values must be unique and contiguous `0..params.len()`; deserialized via `#[serde(tag = "kind", rename_all = "lowercase")]` with `#[serde(deny_unknown_fields)]` per variant (so `toggle` cannot accept `min`/`max`/`options` and TOML int/float types stay strict); for `Overlay` manifests declaring a `choice` param named `"asset"`, every string in `options` must match a declared `assets[].name` | `Rejected(ManifestInvalid(_))` |
| `shaders[]` | Schema `0..=16`; untrusted ceiling `<= 2` (trusted `<= 4`, `03` §6); M4 executes single-pass `shaders[0]` (`Filter` enforces `shaders.len() == 1`); `path` contained strictly inside package root; `scale` ∈ `{0.25, 0.5, 1.0}` → `PassScale`; `scope` ∈ `{All, BackgroundOnly, ForegroundOnly}` → `LayerScope`; `blend` ∈ `{SrcOver, Additive, Replace}` → `BlendMode` (M4 Tier-1 `Filter` shaders require `Replace`, matching `filter_builtin.wgsl` and `AM-33` `Rgba8Unorm` targets; other filter blend modes yield `Rejected(ManifestInvalid(_))`) | `Rejected(AssetBudget(_))` or `Rejected(ManifestInvalid(_))` |
| `assets[]` | Schema `0..=64`; untrusted ceiling `<= 16` (trusted `<= 64`, `03` §6); unique names; `kind` ∈ `{"png", "jpeg", "gif", "lut"}`; `path` contained strictly inside package root; file exists and compressed size `<= 32 MiB`; in M4, `kind = "lut"` returns `Rejected(ManifestInvalid("lut assets not yet supported in M4"))` | `Rejected(AssetBudget(_))` or `Rejected(ManifestInvalid(_))` |
| `requires[]` | Each string resolves against the frozen capability table: `"matting" -> CapabilityId::Matting`, `"hands" -> CapabilityId::Hands`, `"face" -> CapabilityId::Face`, `"pose" -> CapabilityId::Pose`; deduplicated | `Rejected(CapabilityUnavailable(_))` (`PipelineError::ProviderUnavailable` on explicit load) |
| `limits` | Optional `{ max_uniform_bytes?, max_shader_passes?, max_assets?, max_asset_bytes?, wasmi_fuel?, linear_memory_bytes? }`; each present field must be `<=` the host ceiling for `trusted` (`03` §6 table); absent = host default | `Rejected(AssetBudget(_))` |

#### Parameter descriptor constraints (`03` §4)

| `kind` | TOML fields | Wire type | WGSL align / size | Validation rule |
| :--- | :--- | :--- | :--- | :--- |
| `slider` | `default: f32`, `min: f32`, `max: f32` | `f32` | `4 B / 4 B` | All finite; `min <= default <= max` |
| `toggle` | `default: bool` | `u32` (`0` or `1`) | `4 B / 4 B` | Must not set `min`/`max`/`options` |
| `choice` | `default: i32`, `options: Vec<String>` | `i32` | `4 B / 4 B` | `1..=64` non-empty options; `0 <= default < options.len()` |
| `color` | `default: [f32; 4]` | `vec4<f32>` | `16 B / 16 B` | All finite and in `0.0..=1.0` |
| `vec2` | `default: [f32; 2]`, `min: [f32; 2]`, `max: [f32; 2]` | `vec2<f32>` | `8 B / 8 B` | All finite; `min[i] <= default[i] <= max[i]` |

#### Path containment helper (`resolve_package_path(pkg_root, rel_path)`)

* Applied to `manifest.toml` itself as well as every `shaders[].path`, `assets[].path`, and `wasm` path before any `std::fs::read`.
* Reject empty paths, absolute paths (`Path::is_absolute`), Windows drive/prefix components, `Component::ParentDir` (`..`), and embedded NUL bytes.
* Canonicalize `pkg_root` and the joined candidate path (`std::fs::canonicalize`), assert `canonical_file.starts_with(&canonical_root)`, and require `std::fs::metadata(&canonical_file)?.is_file()` so symlinks pointing outside the `.gcplug` package directory and special files (FIFOs, sockets, device nodes) are unconditionally rejected!

### 5.3 `greencam-plugin/src/lint.rs` — Load-Time WGSL Lint & Binding Gate (`03` §3, §6–§7, `AM-21`)

* Implements the exact two-stage validator (`naga = { version = "31", default-features = false, features = ["wgsl-in"] }`) matching `greencam-gpu::lint`:
  1. **Lexical pre-pass (`WHILE_NOT_ALLOWED`):** comment/string-aware scan rejecting bare `while` tokens before `naga` lowers `while` into `Statement::Loop`.
  2. **`naga` parse + validate + IR walk:**
     * `ARRAY_OVER_LIMIT`: constant array length `N > max_array_len` (`1024`).
     * `UNIFORM_BOUND`: runtime/override-sized arrays or loop bounds referencing uniforms/storage/function args.
     * `LOOP_UNBOUNDED`: any `Statement::Loop` (including nested loops) without constant-initialized `i32`/`u32` counter, constant-bounded top-of-body or `break if` guard with trip count `<= max_loop_trip_bound` (`1024`), and single literal `+ 1` step.
* **Signature decoupled from `ParamLayout`:** `validate_tier1_filter_wgsl(source: &str, vertex_entry: &str, fragment_entry: &str, max_uniform_bytes: usize, limits: &LintLimits) -> Result<LintedShader, PipelineError>` (where `host.rs` passes `layout.total_bytes.min(effective_max_uniform_bytes)`). Note that `greencam-gpu::lint::validate_plugin_wgsl` enforces AM-21 loop/array ceilings as render-plane defense-in-depth, while `greencam-plugin::lint` additionally enforces the Tier-1 5-binding filter contract below at `.gcplug` load.
* **Tier-1 Filter binding & entry-point contract (checked on the validated `naga::Module` at load time):**
  * Verifies `vertex_entry` (`ShaderStage::Vertex`) and `fragment_entry` (`ShaderStage::Fragment`) exist.
  * Rejects any `AddressSpace::Storage` global variable, any `StorageTexture`, or any resource binding outside `@group(0)` (`PipelineError::ShaderRejected`).
  * Verifies `@group(0) @binding(0)` is `AddressSpace::Uniform` whose byte span — computed via `module.types[ty].inner.size(module.to_ctx())` (handling both struct and non-struct uniform types) — is `<= MAX_UNIFORM_BYTES` (`65,536 B`) and `<= max_uniform_bytes`. *(This cross-checks total uniform byte span against the packed payload ceiling so the GPU never sees an undersized binding; individual field offsets/types are verified by unit/pixel tests.)*
  * Allows `@group(0) @binding(1..=3)` only as `texture_2d<f32>` (`src_tex`, `cam_tex`, `mask_tex`) and `@group(0) @binding(4)` only as a **non-comparison** sampler (`TypeInner::Sampler { comparison: false }`, rejecting `sampler_comparison` which fails against `SamplerBindingType::Filtering`); rejects any unexpected binding index or type.
* Every lint/contract violation returns `Err(PipelineError::ShaderRejected(_))` naming the exact lint ID and transitions the whole package to `PluginState::Rejected(RejectionReason::ShaderLint(_))`. Nothing is ever compiled on the render thread.

### 5.4 `greencam-plugin/src/uniform.rs` — Tier-1 Uniform Layout, Packing & Overlay Eval (`03` §4, `AM-27`, `AM-32`)

* **Canonical `Tier1UniformHeader` (`#[repr(C)]`, 32 bytes, compile-time assertions):**

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Tier1UniformHeader {
    pub dt_sec: f32,          // byte 0..4
    pub time_sec: f32,        // byte 4..8
    pub width: f32,           // byte 8..12
    pub height: f32,          // byte 12..16
    pub opacity: f32,         // byte 16..20  (clamped 0.0..=1.0)
    pub scope: u32,           // byte 20..24  (0 = All, 1 = BackgroundOnly, 2 = ForegroundOnly)
    pub matte_threshold: f32, // byte 24..28  (PipelineConfig.matte_edge.threshold)
    pub _pad: u32,            // byte 28..32  (0)
}
const _: () = assert!(core::mem::size_of::<Tier1UniformHeader>() == 32);
const _: () = assert!(core::mem::align_of::<Tier1UniformHeader>() == 4);
```

* **WGSL `std140` `ParamLayout` (computed once at manifest load):**
  * Starts at `offset = 32` (`size_of::<Tier1UniformHeader>()`).
  * Iterates `params` in `index` order (`0..params.len()`): aligns `offset` up to param alignment (`4`, `8`, or `16`), records `ParamSlot { index, name, offset, size, kind }`, advances `offset += size`.
  * Rounds `total_bytes` up to a multiple of `16` (WGSL uniform struct alignment when containing `vec4` or header multiples; minimum `32` bytes).
  * Enforces `total_bytes <= manifest.effective_max_uniform_bytes()` (which is `<= MAX_UNIFORM_BYTES = 65,536 B`, `AM-27`) at load time.
* **Zero-allocation per-frame uniform packer (`pack_tier1_uniforms`):**
  ```rust
  /// Packs `Tier1UniformHeader` + validated/clamped `layer.params` (matched by param
  /// name in `layer.params: Vec<(String, ParamValue)>`, written in manifest `index` order)
  /// into caller-owned `dst` with ZERO heap allocation. Missing or type-mismatched params
  /// fall back to manifest defaults; out-of-range or NaN values are clamped/reset to
  /// defaults (`03` §4, `05` §3).
  pub fn pack_tier1_uniforms(
      manifest: &PluginManifest,
      layout: &ParamLayout,
      ctx: &FrameContext,
      layer: &LayerInstance,
      matte_threshold: f32,
      dst: &mut [u8],
  ) -> Result<usize, PipelineError>
  ```
  * Checks `layout.total_bytes <= manifest.effective_max_uniform_bytes() && dst.len() >= layout.total_bytes`; otherwise returns `Err(PipelineError::PluginTrapped(_))`.
  * Zero-fills `dst[..layout.total_bytes]` before writing fields so padding bytes are deterministic.
  * Never allocates (`Vec`, `String`, `format!`) on the hot path.
* **Zero-allocation overlay evaluator (`eval_overlay_layer`):**
  ```rust
  #[derive(Clone, Copy, Debug, PartialEq)]
  pub struct OverlayEval {
      /// Index into `PluginManifest::assets`.
      pub asset_index: usize,
      /// Normalized `[x, y, w, h]` in target space, y-down (matches `overlay_batch.wgsl`).
      pub rect: [f32; 4],
      /// Normalized `[u0, v0, du, dv]` sub-rect in asset texture space (default `[0, 0, 1, 1]`).
      pub uv_rect: [f32; 4],
      /// Effective opacity (`layer.opacity * param_opacity`, clamped `0.0..=1.0`).
      pub opacity: f32,
      /// `false` if a `visible` toggle param is `false` or effective opacity <= 0.0 -> skip GPU pass.
      pub active: bool,
  }

  /// Evaluates standard Tier-1 overlay params (`asset`, `position`, `size`, `opacity`,
  /// `visible`) matched by name from `layer.params` with manifest-default fallback and
  /// range clamping — zero heap allocation.
  pub fn eval_overlay_layer(
      manifest: &PluginManifest,
      layer: &LayerInstance,
  ) -> Result<OverlayEval, PipelineError>
  ```
  * `asset` `Choice` resolution: looks up `choice_idx` (clamped/defaulted to `0..options.len()`), resolves `options[choice_idx]` by name against `manifest.assets` to obtain `asset_index` (guaranteed valid by load-time manifest validation; if no `asset` param is declared, defaults to `asset_index = 0` when `!manifest.assets.is_empty()`).

### 5.5 `greencam-plugin/src/host.rs` — `PluginRegistry` & `PluginHost` (`03` §3, `AM-32`, `AM-35`)

* **`PluginRegistry` (off-hot-path discovery, load, and UI metadata provider):**
  * `discover_from_dirs(dirs: &[&Path]) -> Self`: scans each directory (sorted lexicographically), loads every valid Tier-1 `.gcplug` package, and retains rejected entries with their `PluginState::Rejected(reason)` so UI Diagnostics can display every discovered package's status without crashing (`03` §2, `05` §3).
  * `load_package(pkg_dir: &Path) -> Result<LoadedPlugin, PipelineError>`: single-package loader returning explicit `PipelineError::ShaderRejected` / `ProviderUnavailable` / `AssetBudgetExceeded` for callers & unit tests.
  * `plugins(&self) -> &[PluginDiagnostics]`: complete status table for M5 UI.
  * `get(&self, plugin_id: &str) -> Option<&LoadedPlugin>`: returns manifest, validated shader source(s), resolved asset path(s), and pre-compiled `ParamLayout`.
  * `instantiate_layer(&self, plugin_id: &str, instance_id: u64) -> Option<LayerInstance>`: constructs a `LayerInstance` with manifest defaults (`kind`, `scope`, `blend`, `scale`, `requires`, default `params`).
  * `set_state(&mut self, plugin_id: &str, state: PluginState)`: allows host/UI to mark a plugin `Disabled`, `Enabled`, or `Trapped` (e.g., syncing with `greencam-gpu`'s `ShaderHealth::Quarantined` after `GpuDeviceLost`).
* **`PreparedLayer` (lifetime-free `Copy` descriptor avoiding mutable-borrow conflicts with `PluginHost`):**
  ```rust
  #[derive(Clone, Copy, Debug, Default, PartialEq)]
  pub struct PreparedLayer {
      pub instance_id: u64,
      pub active: bool,
      /// Slot index into `PluginHost`'s flat uniform pool (`None` for non-shader layers).
      pub uniform_slot: Option<usize>,
      /// Validated byte length (`<= MAX_UNIFORM_BYTES`) written at `uniform_slot`.
      pub uniform_len: usize,
      /// Evaluated overlay quad geometry/opacity for Tier-1 `Overlay` plugins.
      pub overlay: Option<OverlayEval>,
  }
  ```
* **`PluginHost` (per-frame Tier-1 runtime — 0 Wasm instances, 0 render-loop allocations):**
  * Pre-allocates a flat heap-owned uniform scratch pool **`Box<[u8]>`** of size `max_layers * MAX_UNIFORM_BYTES` (e.g., `32 × 65,536 = 2 MiB`, allocated **once** in `PluginHost::new(max_layers)` — never placed on the stack as `[u8; MAX_UNIFORM_BYTES]` temporaries and never allocated on the frame loop!).
  * `wasm_instance_count(&self) -> usize` — always returns `0` in M4 (`AM-32`).
  * `prepare_frame(&mut self, registry: &PluginRegistry, ctx: &FrameContext, config: &PipelineConfig, out: &mut [PreparedLayer]) -> usize`:
    * Walks `config.layers` (up to `out.len().min(max_layers)`) with **zero heap allocation**.
    * For disabled layers or plugins whose `PluginState != Enabled`, emits `active = false`.
    * For Tier-1 `Filter` plugin layers, packs uniforms into `&mut self.uniform_pool[pos * MAX_UNIFORM_BYTES .. (pos + 1) * MAX_UNIFORM_BYTES]` (`0.0 ms` Wasm) and records `uniform_slot = Some(pos)`, `uniform_len`.
    * For Tier-1 `Overlay` plugin layers, evaluates `OverlayEval` (`asset_index`, `rect`, `uv_rect`, `opacity`, `active`).
    * For built-in layers (`plugin_id.is_empty()`), passes through `active = layer.enabled` untouched.
  * `uniform_slice(&self, slot: usize, len: usize) -> &[u8]`: immutable borrow into the flat pool after `prepare_frame` returns so callers build `&[LayerFrameInput<'_>]` for `RenderEngine::render_frame` with zero borrow conflicts and zero copies.

### 5.6 `greencam-gpu` Extensions — JPEG Assets, Tier-1 Filter Dispatch & `OPEN-8`

#### A. JPEG support in `crates/greencam-gpu/src/texture.rs`

* Extend `AssetSource`:
  ```rust
  pub enum AssetSource {
      PngFile(PathBuf),
      JpegFile(PathBuf),
      GifFile(PathBuf),
      EncodedPngBytes(Arc<[u8]>),
      EncodedJpegBytes(Arc<[u8]>),
      EncodedGifBytes(Arc<[u8]>),
  }
  ```
* Route `PngFile`/`EncodedPngBytes` and `JpegFile`/`EncodedJpegBytes` through a shared `decode_static_image(bytes, format: image::ImageFormat, label: &'static str, limits)` helper:
  * Replaces M2's `.with_guessed_format()` on PNG with explicit format pinning (`ImageFormat::Png` vs `ImageFormat::Jpeg`) and passes `label` (`"png"` / `"jpeg"`) into `map_image_error` and the RGBA8 budget error message (fixing the previously hardcoded `"png:"` prefix).
  * Checks `ensure_compressed_input_within_cap(bytes.len())` first.
  * Constructs `image::ImageReader::with_format(Cursor::new(bytes), format)` with `image::Limits` (`max_image_width = MAX_ASSET_DIMENSION`, `max_image_height = MAX_ASSET_DIMENSION`, `max_alloc = decoded_byte_budget(limits)`).
  * Checks `width * height * 4 <= budget` before `to_rgba8()` (important for 3-channel RGB JPEGs expanding to 4-channel RGBA8!).
  * Runs `premultiply_in_place(&mut pixels)` (fast no-op for opaque JPEG `alpha == 255`), returning `DecodedAsset { width, height, layers: 1, pixels, delays_ms: Vec::new() }`.
  * Reuses `TextureManager` VRAM budgets (`32 MiB/plugin`, `256 MiB/process`), LRU eviction, `D2Array` overlay binding, and `GpuDeviceLost` disk re-decode identically to PNG.

#### B. Tier-1 Filter Plugin Shaders in `crates/greencam-gpu/src/compositor/` & `recovery.rs`

* Keep existing M2 `PluginShaderDesc` and `register_plugin_shader()` (group 0 binding 0 only, used by `LayerKind::Interactive` in M2 tests) 100% intact. Update `LayerFrameInput::uniform_bytes` doc comment (`compositor/mod.rs`) to reflect both `Interactive` and external Tier-1 `Filter` plugin layers.
* Add `FilterPluginShaderDesc<'a>` (M4 Tier-1 filter pipelines always use `BlendMode::Replace` / `blend: None` on plain `Rgba8Unorm` with `LoadOp::Clear(Color::BLACK)`, matching `filter_builtin.wgsl` and `AM-33` manual sRGB round-trip inside the shader):
  ```rust
  #[derive(Clone, Copy, Debug)]
  pub struct FilterPluginShaderDesc<'a> {
      pub plugin_id: &'a str,
      pub wgsl: &'a str,
      pub vertex_entry: &'a str,
      pub fragment_entry: &'a str,
  }
  ```
* **Shader-kind discrimination & duplicate-ID safety:**
  * Add `pub(crate) enum PluginShaderKind { Interactive, Filter }` to both `compositor::PluginEntry` and `recovery::PluginState`.
  * `PluginEntry` carries `kind: PluginShaderKind` and `filter_bind_groups: Option<[wgpu::BindGroup; 2]>` (initialized to `None` at registration because `self.camera_view` is `None` before the first `sync_pipelines`, and built in `sync_pipelines` whenever `camera_base`, `targets`, or `mask_view` change — **never in `frame_loop.rs`**).
  * Both `register_plugin_shader` and `register_filter_plugin_shader` reject duplicate `plugin_id`s (`CompositorError::ShaderRejected("duplicate plugin_id")`) before checking `self.plugins.len() >= self.limits.max_plugin_shaders` (`8`).
* `LayerCompositor::register_filter_plugin_shader(&mut self, desc: FilterPluginShaderDesc<'_>) -> Result<(), CompositorError>`:
  * Runs `crate::lint::validate_plugin_wgsl(desc.wgsl, &self.limits)` (render-plane defense-in-depth `AM-21` gate) and verifies both `vertex_entry` and `fragment_entry` exist.
  * Builds the shader module and pipeline (`Rgba8Unorm`, `blend: None`) over a shared `filter_plugin_bgl` (created once in `LayerCompositor::build`, off the hot path — do **not** reuse `uniform_entry()`, which hardcodes `FRAGMENT`-only visibility):
    * `@binding(0)`: uniform buffer, `has_dynamic_offset: true`, `min_binding_size: None`, visibility **`VERTEX | FRAGMENT`** (bound with slice size `NonZeroU64::new(MAX_UNIFORM_BYTES as u64)` = 65,536 B — do **not** reuse `built_in_bg()`, which hardcodes `self.ring_stride` = 256 B).
    * `@binding(1)`: `src_tex` (`texture_2d<f32>`, `FRAGMENT`).
    * `@binding(2)`: `cam_tex` (`texture_2d<f32>`, `FRAGMENT`).
    * `@binding(3)`: `mask_tex` (`texture_2d<f32>`, `FRAGMENT`).
    * `@binding(4)`: `linear_sampler` (`sampler`, `FRAGMENT`).
  * Allocates per-plugin dynamic uniform ring (`max_layers × MAX_UNIFORM_BYTES`, aligned to `MAX_UNIFORM_BYTES`, a multiple of every WebGPU `min_uniform_buffer_offset_alignment <= 65,536`).
  * In `sync_pipelines`: for `LayerKind::Filter` layers with non-empty `plugin_id`, skip `warm_filter` (pipeline was built at registration) while **still calling `warm_blur(config)` when `layer.scale != PassScale::Full`**; rebuild `filter_bind_groups = Some([bg_a, bg_b])` for every `PluginShaderKind::Filter` entry.
* `frame_loop.rs::encode_filter` (update call site and signature to receive **`input: &LayerFrameInput<'_>`**, already resolved and `active`-checked at `execute_layers`):
  * If `layer.plugin_id.is_empty()` (the existing M2/M3 built-in filter convention): execute the existing `filter_builtin.wgsl` path unchanged.
  * Otherwise (external `.gcplug` `Filter` layer): look up the entry in `self.plugins` matching `entry.plugin_id == layer.plugin_id && entry.kind == PluginShaderKind::Filter` (likewise `encode_interactive` matches `entry.kind == PluginShaderKind::Interactive`):
    * If unregistered, quarantined, or `filter_bind_groups.is_none()`: **skip cleanly** (never fall back silently to `filter_builtin.wgsl`!).
    * Validate `input.uniform_bytes.len() <= MAX_UNIFORM_BYTES`; on overrun increment `self.counters.uniform_overruns` and skip (`AM-27`).
    * Write `input.uniform_bytes` into `plugin.uniform_ring` at `pos * MAX_UNIFORM_BYTES`.
    * If `layer.scale == PassScale::Full`: draw fullscreen triangle (`0..3`) with `plugin.filter_bind_groups[*current]` into `targets[1 - *current]`, swap `*current`, increment `passes`/`swaps`.
    * If `layer.scale == PassScale::Half | PassScale::Quarter`: draw into `scratch_half.view_a` / `scratch_quarter.view_a`, then upsample via the pre-warmed `fs_blur` (`radius = 0`) pass into `targets[1 - *current]` and swap (identical to built-in scaled filters, `AM-28`).
* `recovery.rs` (`RenderEngine`):
  * Adds `register_filter_plugin_shader(&mut self, desc: FilterPluginShaderDesc<'_>) -> Result<(), CompositorError>`, storing `PluginShaderKind::Filter` in `self.plugins` and setting **`self.need_sync = true`** so `sync_pipelines` builds `[BindGroup; 2]` on the next frame even if `PipelineConfig` is unchanged.
  * Updates `recover_from_device_lost()` step 4 and `unquarantine_shader(plugin_id)` to dispatch `register_plugin_shader` vs `register_filter_plugin_shader` according to `plugin.kind`, setting **`self.need_sync = true`** whenever a `Filter` plugin is unquarantined (`AM-29`).

#### C. `OPEN-8` Uniform Slot Verification (`crates/greencam-gpu/src/limits.rs` & `recovery.rs`)

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UniformLimitReport {
    pub max_uniform_bytes: usize,              // 65,536 B (FROZEN, AM-27)
    pub max_plugin_shaders: usize,             // 8
    pub max_layers: usize,                     // 32
    pub device_max_uniform_binding_size: u64,
    pub device_min_uniform_offset_align: u32,
    pub device_max_buffer_size: u64,
    pub per_plugin_ring_bytes: u64,            // max_layers * max_uniform_bytes
    pub active_uniform_ceiling_bytes: usize,   // max_plugin_shaders * max_uniform_bytes (524,288 B)
}
```

* `verify_uniform_limits(device_limits: &wgpu::Limits, gpu_limits: &GpuLimits) -> Result<UniformLimitReport, PipelineError>`:
  * Asserts `device_limits.max_uniform_buffer_binding_size >= gpu_limits.max_uniform_bytes as u64` (`65,536 B`).
  * Guards `let align = device_limits.min_uniform_buffer_offset_alignment;` with `align > 0 && align.is_power_of_two()` before asserting `gpu_limits.max_uniform_bytes % (align as usize) == 0`.
  * Asserts `device_limits.max_buffer_size >= (gpu_limits.max_layers as u64) * (gpu_limits.max_uniform_bytes as u64)`.
  * Fails with `PipelineError::ProviderUnavailable` if a hardware adapter violates `GpuLimits`.
  * Verified in `fixture_declarative_proof_plugins` against a live `wgpu::Device`, settling **`OPEN-8`** (`06-roadmap.md` §3 & §6).

### 5.7 Two First-Party Proof Plugins (`plugins/`)

#### Proof Plugin 1: `plugins/tint-color.gcplug` (Tier-1 declarative WGSL Filter)

* **Directory:** `plugins/tint-color.gcplug/`
  * `manifest.toml`: `id = "tint-color"`, `version = "1.0.0"`, `api_version = 1`, `kind = "filter"`, `requires = []`, 1 shader (`shaders/tint.wgsl`, `entry = "fs_main"`, `scale = 1.0`, `scope = "All"`, `blend = "Replace"`), 2 params:
    * `index = 0`: `color` (`kind = "color"`, `default = [1.0, 0.85, 0.65, 1.0]`)
    * `index = 1`: `strength` (`kind = "slider"`, `default = 0.5`, `min = 0.0`, `max = 1.0`)
  * `shaders/tint.wgsl`:
    * Uniform struct `TintUniforms` = `Tier1UniformHeader` (32 B) + `tint_color: vec4<f32>` (offset 32..48) + `strength: f32` (offset 48..52) — total 64 B (`std140`).
    * Bindings: `@group(0) @binding(0)` `uniforms`, `@binding(1)` `src_tex`, `@binding(2)` `cam_tex`, `@binding(3)` `mask_tex`, `@binding(4)` `linear_sampler`.
    * Fullscreen triangle (`vs_main`), `uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y)` (matching `filter_builtin.wgsl` v-flip convention!).
    * Decodes `src` via IEC 61966-2-1 `srgb_to_linear`, computes `scope_weight` from `uniforms.scope` (`0 = 1.0`, `1 = 1.0 - person`, `2 = person` using `mask_tex` + `uniforms.matte_threshold`), computes `tinted = src_lin * uniforms.tint_color.rgb`, blends `out = mix(src_lin, tinted, clamp(uniforms.strength * uniforms.opacity * scope_weight, 0.0, 1.0))`, encodes via `linear_to_srgb`, preserves `src.a`.
    * Zero loops — passes `naga` + AM-21 loop lint cleanly.

#### Proof Plugin 2: `plugins/image-sticker.gcplug` (Tier-1 declarative Overlay — JPEG/PNG/GIF)

* **Directory:** `plugins/image-sticker.gcplug/`
  * `manifest.toml`: `id = "image-sticker"`, `version = "1.0.0"`, `api_version = 1`, `kind = "overlay"`, `requires = []`, `shaders = []`, 3 bundled assets:
    * `{ name = "badge", path = "assets/badge.png", kind = "png" }` — 32×32 RGBA PNG with transparent outer margin and opaque green center badge (< 1 KiB).
    * `{ name = "frame", path = "assets/frame.jpg", kind = "jpeg" }` — 32×32 opaque RGB JPEG sticker (< 2 KiB).
    * `{ name = "pulse", path = "assets/pulse.gif", kind = "gif" }` — 32×32 2-frame animated GIF (frame 0 bright cyan, frame 1 bright magenta, transparent corner, 200 ms delay per frame, < 1 KiB).
  * 5 params (exercises all 5 `03` §4 kinds across the two proof plugins):
    * `index = 0`: `asset` (`kind = "choice"`, `default = 0`, `options = ["badge", "frame", "pulse"]`)
    * `index = 1`: `position` (`kind = "vec2"`, `default = [0.75, 0.05]`, `min = [0.0, 0.0]`, `max = [1.0, 1.0]`)
    * `index = 2`: `size` (`kind = "vec2"`, `default = [0.20, 0.20]`, `min = [0.01, 0.01]`, `max = [1.0, 1.0]`)
    * `index = 3`: `opacity` (`kind = "slider"`, `default = 1.0`, `min = 0.0`, `max = 1.0`)
    * `index = 4`: `visible` (`kind = "toggle"`, `default = true`)
  * Rendering: host resolves the selected `asset_index` to its registered `TextureManager` slot + `overlay_batch` slot and calls `greencam_gpu::texture::select_gif_slice(elapsed_ms, asset.delays_ms)` for animated GIF frames (`0` for static PNG/JPEG). Multiple `image-sticker` `LayerInstance`s sharing the same asset and `BlendMode::SrcOver` batch into **one** `overlay_batch` pass with **0 ping-pong swaps** (`AM-28`); placing one below and one above `PersonCutout` renders behind and in front of the user (`AM-30`).

---

## 6. Code Style & Conventions

* Rust 2021 edition, workspace MSRV `1.92`, `cargo fmt`, zero `clippy -D warnings` findings.
* `greencam-plugin` and `greencam-gpu` both enforce `unsafe_code = "forbid"` and zero `#[cfg(target_os)]`.
* `crates/greencam-gpu/src/compositor/frame_loop.rs` must keep zero `create_*` constructors (enforced by M2's `render_loop_alloc` source scan).
* `PluginHost::prepare_frame`, `pack_tier1_uniforms`, and `eval_overlay_layer` perform **zero heap allocations** per frame (`countme` verified over 300 steady-state frames).
* Never embed secrets or large binary blobs in `plugins/`: all 3 fixture assets in `plugins/image-sticker.gcplug/assets/` are tiny synthetic 32×32 files (`< 4 KiB` combined).

---

## 7. Testing & Benchmark Strategy

| Test / Bench | Location | What it proves |
| :--- | :--- | :--- |
| `abi_size_assertions` *(named M4 exit test)* | `crates/greencam-plugin/tests/abi_size_assertions.rs` | Compile-time `size_of`/`align_of` checks for `FrameContext` (24 B), `UpdateResult` (12 B), `Tier1UniformHeader` (32 B), `MatteEdge` (8 B), `Landmark3D` (12 B), `HandLandmarks` (260 B), `GestureFlags` (4 B); `UpdateResult::validate` magic/version/`65,536 B` ceiling checks; `pack_tier1_uniforms` `std140` layout, NaN/out-of-range clamping, and ceiling rejection |
| `shader_lint_rejects_unbounded` *(named M4 exit test)* | `crates/greencam-plugin/tests/shader_lint_rejects_unbounded.rs` | Rejects `WHILE_NOT_ALLOWED`, `LOOP_UNBOUNDED` (infinite, missing step, step `+= 2`, trip > 1024, nested unbounded), `UNIFORM_BOUND` (uniform loop bound, runtime-sized array), `ARRAY_OVER_LIMIT`, storage buffer/texture bindings, oversized uniform struct, and missing entry points with `PipelineError::ShaderRejected`; accepts bounded loops and `tint.wgsl` |
| Manifest, discovery & state unit tests | `crates/greencam-plugin/src/{manifest,state,host}.rs` | Unknown TOML key not listed (`Rejected(ManifestInvalid)`), directory-name mismatch, `..` / symlink path traversal rejection, `api_version != 1 -> Rejected(ApiVersion)`, `wasm = "plugin.wasm" -> Rejected(Tier2Unavailable)` with 0 Wasm instances, unknown capability -> `Rejected(CapabilityUnavailable)`, untrusted shader (> 2) / asset (> 16) cap enforcement, duplicate `id` handling, exact 4-variant `PluginState` coverage |
| `greencam-gpu` JPEG & Tier-1 filter tests | `crates/greencam-gpu/src/texture.rs`, `tests/composable_layers.rs` | JPEG decode (valid opaque, corrupt rejection, budget overrun before `to_rgba8`, `GpuDeviceLost` disk re-decode), Tier-1 filter plugin shader with `src_tex`/`mask_tex` (`All`/`BackgroundOnly`/`ForegroundOnly`, `PassScale::Full`/`Half`/`Quarter`, uniform overrun counter, TDR quarantine), and `verify_uniform_limits()` (`OPEN-8`) |
| `fixture_declarative_proof_plugins` *(named M4 exit test)* | `crates/greencam-plugin/tests/fixture_declarative_proof_plugins.rs` | OS-blind headless E2E: discovers `plugins/tint-color.gcplug` & `plugins/image-sticker.gcplug`; asserts **0 Wasm instances** and `OPEN-8` limits; pixel-verifies tint color (`All`, `BackgroundOnly`, `Half` scale), PNG alpha sticker, JPEG sticker, animated GIF slice 0 vs slice 1, `PersonCutout` above/below composability, consecutive overlay batching (0 swaps), M3 YUYV `OutputReadbackRing` frame delivery, simulated `GpuDeviceLost` quarantine & `unquarantine_shader`, and **300-frame zero `countme` allocation growth** |
| `system_gate_m4_plugins_p95` & `m4_plugin_qa` | `crates/greencam-io/{tests/system_gate_m4_plugins_p95.rs,examples/m4_plugin_qa.rs}` | Headless 300-frame non-gate run + `#[ignore]` hardware Linux V4L2 → `tint-color` + `image-sticker` → M3 `v4l2loopback` system gate (`p95 ≤ 11.5 ms` raw YUV / `≤ 22.0 ms` MJPG 30 Hz, `AM-25`) + runnable CLI for live OBS & Chrome visual QA |
| Existing regression benches & gates | `crates/greencam-gpu/benches/{composite_5layers_1080p,render_loop_alloc}.rs` | Re-run median & p95 against M2/M3 baseline ("no numbers, no merge", `AGENTS.md`) + `cfg_scan_only_greencam_io` + `render_loop_alloc` `create_*` source scan |

---

## 8. Boundaries

* **Always do:**
  * Keep `greencam-plugin` runtime `[dependencies]` strictly limited to `greencam-core`, `serde`, `toml`, and `naga` (no `greencam-gpu`, `greencam-io`, `greencam-ai`, `wgpu`, `wasmi`, or network crates).
  * Derive `trusted = false` on the host for all unsigned v2.0 packages — never accept author-asserted trust from `manifest.toml` (`03` §6, `AM-4`).
  * Canonicalize and verify every shader/asset path stays inside the `.gcplug` package root before opening it.
  * Keep `frame_loop.rs` free of `create_*` calls and keep `PluginHost::prepare_frame` allocation-free.
  * Keep all Linux `#[cfg(target_os = "linux")]` QA code inside `crates/greencam-io/`.
* **Ask first:**
  * Adding any crate beyond `"jpeg"` feature on `image 0.25` (`zune-core`, `zune-jpeg`, `jpeg-encoder`) or promoting locked `serde`/`toml`/`naga` into `greencam-plugin`.
  * Adding a third proof plugin or changing any frozen `greencam-core` contract or `06-roadmap.md` threshold.
* **Never do:**
  * Add `wasmi`, `wasmtime`, `ureq`, `rustls`, or `zip` in M4 (deferred to M5b/M7).
  * Use `DeniedBy` for plugin/shader rejection (`AM-2`).
  * Fall back silently to `filter_builtin.wgsl` when a quarantined/unregistered external filter plugin is encountered in `encode_filter`.
  * Put `#[cfg(target_os)]` in `crates/greencam-plugin/` or `crates/greencam-gpu/`.
  * Commit model weights, large media files, or GPL/AGPL dependencies.

---

## 9. Success Criteria (M4 Exit Gate)

M4 is complete when every condition below is verified with command output:

1. `crates/greencam-plugin` joins `[workspace] members` with `unsafe_code = "forbid"`, zero `#[cfg(target_os)]` (`cfg_scan_only_greencam_io` passes), zero Wasm dependencies/instances, and `greencam-core` as its only workspace runtime dependency.
2. All three named M4 exit tests in `06-roadmap.md` §3 pass under `cargo test --workspace`:
   * `fixture_declarative_proof_plugins` (proving `tint-color` + `image-sticker` JPEG/PNG/GIF, 0 Wasm instances, composability, quarantine, M3 YUYV output, and 300-frame zero `countme` allocation growth),
   * `shader_lint_rejects_unbounded`,
   * `abi_size_assertions`.
3. `OPEN-8` is settled with verified `UniformLimitReport` output from live `wgpu::Limits` (`max_uniform_bytes = 65,536 B`, alignment divisor check, `8 × 64 KiB` active binding ceiling).
4. `render_loop_alloc` (both 300-frame `countme` and `frame_loop.rs` `create_*` source scan) and all existing M0–M3 tests pass with zero regressions; `composite_5layers_1080p` and `render_loop_alloc` benches report median & p95 vs M2/M3 baseline.
5. `m4_plugin_qa` and `system_gate_m4_plugins_p95` pass headlessly (`--mock`) and compile cleanly with `--all-targets --all-features`; when run on Linux hardware with webcam + `v4l2loopback`, report system gate median & p95 (`≤ 11.5 ms` raw YUV / `≤ 22.0 ms` MJPG 30 Hz) and OBS/Chrome visual QA confirmation (or explicitly report hardware unavailability as an unrun gap per `AGENTS.md`).
6. `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `python3 scripts/check-docs.py --strict`, and `rayloc scan --staged` all exit `0`.

---

## 10. Traceability to Upstream Rulings

| M4 Component | Upstream Refs |
| :--- | :--- |
| Two-tier `.gcplug` model (Tier 1 declarative, 0 Wasm cost at M4; Tier 2 deferred to M7) | `03` §1, §8–§9, `06` §2–§3, design doc §3 Stage 3, AM-32, AM-34 |
| `PluginManifest` frozen key set, `deny_unknown_fields`, directory-name match, `api_version` gate | `00` §2, `03` §2–§3, AM-4 |
| Exact 4-variant `PluginState` (`Enabled`, `Disabled`, `Trapped`, `Rejected(reason)`) & no `DeniedBy` | `00` §2, `03` §6–§7, `05` §3, AM-2, AM-4 |
| Parameter kinds (`slider`, `toggle`, `choice`, `color`, `vec2`) & `max_uniform_bytes = 65,536 B` (`OPEN-8`) | `03` §4, §11 OPEN-8, `04` §6, `05` §3, `06` §3 & §6, AM-20, AM-27 |
| Load-time `naga` WGSL loop lint (`WHILE_NOT_ALLOWED`, `LOOP_UNBOUNDED`, `UNIFORM_BOUND`, `ARRAY_OVER_LIMIT`) + TDR quarantine | `03` §3, §6–§7, `04` §2 & §6, AM-21, AM-29 |
| Composable `Vec<LayerInstance>`, `scale`, `scope`, batched overlays, zero-alloc hot path | `04` §3–§5, §9, `05` §3, AM-28, AM-30, AM-33, AM-35 |
| Strict 1–2 minimal proof plugins (`tint-color` + `image-sticker` JPEG/PNG/GIF) visually QA'd via M3 | `03` §1 & §10, `06` §3 & §6, AM-34 |

---

## 11. M4 Scoping Decisions

No blocking design ambiguities remain before M4 coding starts:

1. **JPEG + PNG + GIF all supported for `image-sticker`:** Research (§2) confirmed `image 0.25.10` (`png`) and `gif 0.13.3` are already locked in `greencam-gpu`; adding `"jpeg"` to `image` pulls in only 3 small pure-Rust permissively licensed crates (`zune-core`, `zune-jpeg`, `jpeg-encoder`) with zero C/nasm toolchain cost.
2. **`naga` lint lives in `greencam-plugin` AND stays in `greencam-gpu`:** Preserves the strict `plugin → core` and `gpu → core` acyclic crate boundaries (`00` §3, `AM-4`) with zero new lockfile crates (`naga 31.0.1` is already locked), validating `.gcplug` bundles before they reach the render plane while keeping `greencam-gpu::lint` as defense-in-depth.
3. **Dedicated `FilterPluginShaderDesc` alongside M2's `PluginShaderDesc`:** M2's existing `PluginShaderDesc` binds only `@binding(0)` uniform buffer for `LayerKind::Interactive` tests; adding `FilterPluginShaderDesc` with the 5-binding filter layout (`uniform`, `src_tex`, `cam_tex`, `mask_tex`, `linear_sampler`) and pre-built `[BindGroup; 2]` gives Tier-1 WGSL filters full ping-pong, mask-scope, and `PassScale` support without breaking any M2 test.
4. **OS-blind tests in `greencam-plugin`, Linux hardware QA in `greencam-io`:** Keeps `crates/greencam-plugin/` 100% free of `#[cfg(target_os)]` so `cfg_scan_only_greencam_io` passes without exceptions while delivering full OBS/Chrome visual QA and M4 system-gate measurement through M3's Linux output stack.
