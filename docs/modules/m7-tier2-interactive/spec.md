---
type: spec
summary: Complete M7 architecture and contract specification for Tier-2 wasmi interactive plugins, SilhouetteFrame matting field, zero-swap interactive GPU passes, Golden Aura and Soap Bubble Play proof plugins, and exit gates
status: drafting
date: 2026-12-25
---

# Spec: M7 — Tier-2 Interactive `.gcplug` (`wasmi`) & Matting-Driven Proof Plugins

**Companion docs:** [`README.md`](README.md) · [`ui-ux.md`](ui-ux.md) · [`plan.md`](plan.md) · **Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 · **Upstream contracts:** [`../../design/03-control-plane.md`](../../design/03-control-plane.md), [`../../design/04-render-plane.md`](../../design/04-render-plane.md), [`../../design/02-inference-plane.md`](../../design/02-inference-plane.md), [`../../../AGENTS.md`](../../../AGENTS.md).

---

## 1. Objective & Scope

### Objective

Land GreenCam's **Tier-2 interactive `.gcplug` runtime** (`wasmi`), enabling stateful, deterministic, sandboxed WebAssembly effects driven by live AI output with **zero pipeline rewrite** and **strict pay-for-what-you-use performance**:

1. **Fuel-metered, network/fs-blind `wasmi` sandbox (`greencam-plugin`):** Load and execute optional `wasm = "plugin.wasm"` modules using pure-Rust `wasmi` with zero host imports, deterministic per-frame fuel budgets (`150,000` untrusted / `500,000` trusted), linear memory ceilings (`4 MiB` untrusted / `8 MiB` trusted), per-`LayerInstance` isolated stores, LRU compiled-module caching (`64` modules), and fault isolation (`PluginState::Trapped` without affecting sibling layers).
2. **Zero-GPU-cost idle skipping (`AM-32`):** Validate `UpdateResult { magic, abi_version, active, uniform_len }` (`greencam-core::abi`); when `active == 0`, Render skips the plugin's GPU pass completely (**0.0 ms GPU bandwidth**). When a Tier-2 layer is disabled or uninstalled, its `wasmi::Store` is dropped immediately (**0 CPU, 0 RAM, 0 GPU, 0 AI**).
3. **Compact matting silhouette field (`greencam-core` + `greencam-ai`):** Derive a `64 × 36` normalized occupancy grid + geometric summary (`SilhouetteFrame`, `2,360 B`) directly from M6's existing CPU alpha matte on the Inference Thread (`< 50 µs`, zero extra GPU readback, zero new AI models, zero raw camera pixels exposed to plugins).
4. **Zero-swap blended interactive GPU passes (`greencam-gpu`):** Support hardware `Additive` and premultiplied `SrcOver` in-place rendering onto `targets[*current].srgb_view` (`LoadOp::Load`, **0 ping-pong swaps**) with read-only `camera_base` and `mask_tex` bindings (zero wgpu read-write attachment hazards), plus `Replace` ping-pong passes for full-frame interactive filters, all with full `naga` loop lint and TDR quarantine parity.
5. **Two bundled matting-driven proof plugins (`plugins/`):**
   * **`golden-aura.gcplug`** — stateful golden energy aura emitting outward from the person's matting silhouette, charging with person movement and auto-skipping GPU (`active == 0`) when no silhouette is present or `intensity == 0`.
   * **`soap-bubble-play.gcplug`** — stateful 2D physics simulation of up to 24 iridescent floating soap bubbles that collide with the person's matting silhouette (`64 × 36` grid) and either **bounce away** along the local silhouette normal or **pop** into an expanding sparkle ring according to a randomized `pop_chance` probability.
6. **Studio UI & Diagnostics wiring (`greencam-ui` + `docs/plugin-developer-guide.md`):** Surface `Tier 2 Wasm` / `Idle (0 ms GPU)` / `Trapped` indicators, `[Reset & Re-enable]` recovery, `Control (Wasm)` stage histogram (`median` + `p95` vs `0.5 ms`), M5b hot-install / hot-upgrade / 1-frame-drain hot-uninstall parity for Tier-2 plugins, and Tier-2 developer documentation.

### Explicitly Out of Scope for M7 (Do NOT Implement)

* **`hands.mediapipe.v1` ONNX models, palm detector / hand landmark ROI tracking, and `energy-orb.gcplug`:** Deferred to a later AI capability milestone per product direction. `WasmTrackingInput` (`536 B`) is reserved and zero-filled in `WasmUpdateInputHeader` so adding `hands` later requires **zero ABI breakage**.
* **Face/pose AI models (`face`, `pose`)** and new AI Models modal tabs.
* **Texture assets (`[[assets]]` / `@group(1)`) on `kind = "interactive"` plugins:** Deferred (`ponytail`); M7 interactive shaders use `@group(0)` only and reject non-empty `assets[]` / `@group(1)` bindings cleanly at load time.
* **Cryptographic `.gcplug` signing / trust roots** (`post-1.0`, `03` OPEN-7; all v2.0/v2.1 packages remain `trusted = false`).
* **Multi-pass (`> 1` shader per plugin) interactive effects** (M7 enforces `1` shader per `kind = "interactive"` plugin; `UNTRUSTED_SHADER_LIMIT = 2` remains the host ceiling).

---

## 2. Tech Stack, Dependency Audit & Crate Boundaries

### Strict Crate Dependency Graph (FROZEN, `00-component-map.md` §3, `AM-29`)

```text
greencam-ui ──► greencam-core, greencam-io, greencam-ai, greencam-gpu, greencam-plugin
greencam-ai     ──► greencam-core ONLY (zero wgpu, zero wasmi, zero #[cfg(target_os)])
greencam-gpu    ──► greencam-core ONLY (zero wasmi, zero ort, zero #[cfg(target_os)])
greencam-plugin ──► greencam-core ONLY (zero wgpu runtime dep, zero ort, zero #[cfg(target_os)])
greencam-core   ──► std ONLY (zero external runtime crates)
```

* Workspace MSRV stays **Rust 1.92** (`Cargo.toml`).
* **Host vs Guest `unsafe` boundary:** The host workspace (`greencam-core`, `greencam-ai`, `greencam-plugin`, `greencam-ui`) enforces `unsafe_code = "forbid"` — zero `unsafe` is added anywhere in the host workspace (`greencam-plugin` uses safe `wasmi::Memory::read`/`write` + explicit LE byte serialization). Standalone guest crates in `plugins/wasm-src/` (separate `wasm32-unknown-unknown` `cdylib` workspace, outside root `Cargo.toml` members) confine minimal documented `// SAFETY:` blocks strictly to `#[no_mangle] pub extern "C"` entry points and single-threaded `UnsafeCell` wrappers for static I/O/state buffers (never `static mut` references).

### New Dependencies PR Note (`crates/greencam-plugin/Cargo.toml`, `AGENTS.md` Boundaries)

| Crate | Scope | License | MSRV & Build Cost | Why the workspace cannot do it |
| :--- | :--- | :--- | :--- | :--- |
| `wasmi` | `[dependencies]` (`default-features = false`, `features = ["std"]` or minimal default verified in Task 1) | `MIT OR Apache-2.0` | Pin latest release with MSRV `≤ 1.92` in Task 1; ~3–5 s clean compile; pure Rust, zero C/C++ or JIT. Audit full tree via `cargo tree -p greencam-plugin` for **zero GPL/AGPL crates**. | Executing untrusted third-party WebAssembly bytecode with deterministic fuel metering and bounded linear memory (`AM-32`) requires a standards-compliant Wasm validator and interpreter. |
| `wat` | `[dev-dependencies]` | `Apache-2.0 WITH LLVM-exception OR MIT` | MSRV `≤ 1.92`; ~1 s dev-only compile; never linked into release binaries. | Compiles inline WebAssembly Text fixtures into `.wasm` bytes inside unit/exit tests (fuel trap, bad magic, OOB, forbidden imports, memory OOM) without committing opaque binary blobs. |
| `criterion` | `[dev-dependencies]` (`"0.7"`, already locked by `greencam-gpu`/`greencam-ai`/`greencam-ui`) | `Apache-2.0 OR MIT` | Already in `Cargo.lock` (zero new transitive crates). | Drives `benches/plugin_update_8_wasmi.rs` (`03` OPEN-3 gate). |

---

## 3. End-to-End Architecture, Threading & Zero-Allocation Dataflow

```mermaid
flowchart LR
    subgraph Inference["Inference Thread (greencam-ai)"]
        M["MattingRunner (existing M6 model)"] -->|"u8 alpha (0 alloc)"| SE["SilhouetteExtractor (64x36 grid + bbox/centroid/motion)"]
        M -->|"TripleProducer<MatteChannelFrame>"| MB_M["ai_bus.matting"]
        SE -->|"TripleProducer<SilhouetteFrame>"| MB_S["ai_bus.silhouette"]
    end

    subgraph Render["Render / UI Thread (Single GPU Submitter, AM-29)"]
        MB_S -->|"try_read_with (lock-free, 0 alloc)"| PH["PluginHost::prepare_frame_with_ai"]
        PH -->|"Tier-1: std140 pack (0 ms Wasm)"| PL["[PreparedLayer; 32] (stack-local)"]
        PH -->|"Tier-2: wasmi gc_update() + fuel + UpdateResult::validate()"| PL
        PH -->|"drain_traps -> registry.record_trap"| REG["PluginRegistry"]
        PL -->|"active == 0 -> skip GPU (0 ms)"| RE["RenderEngine::render_frame"]
        PL -->|"active != 0 -> uniform_bytes"| RE
        MB_M -->|"Queue::write_texture"| RE
        RE -->|"Additive / SrcOver: in-place srgb_view (0 swaps)"| OUT["Preview + Virtual Camera"]
        RE -->|"Replace: ping-pong swap"| OUT
    end
```

### Threading & Allocation Invariants

1. **Off-hot-path lifecycle (`sync_tier2_instances`):** `wasmi::Module` compilation (with `64`-entry LRU cache backed by one process-shared `OnceLock<wasmi::Engine>` configured with `consume_fuel(true)`) happens at plugin load (`PluginRegistry`). Per-instance `wasmi::Store` creation (always created from `compiled.module.engine()` so cross-engine panics are impossible) and `gc_init()` happen strictly inside `PluginHost::sync_tier2_instances(&registry, &config)` called on `publish_config`, hot-install, hot-upgrade, hot-uninstall, or `[Reset & Re-enable]` — **never** inside `prepare_frame_with_ai`.
2. **Zero allocation on frame loop:** `PluginHost` pre-allocates:
   * `uniform_pool: Box<[u8]>` (`max_layers * MAX_UNIFORM_BYTES`, existing)
   * `wasm_input_scratch: Box<[u8]>` (`WASM_INPUT_HEADER_BYTES + MAX_UNIFORM_BYTES = 2,928 + 65,536 = 68,464 B`, allocated once in `PluginHost::new`)
   * Fixed-capacity `wasm_instances` table (bounded by `max_layers = 32`, indexed by `instance_id`)
   * Pre-allocated `pending_traps: Vec<WasmTrapRecord>` (capacity `max_layers`, storing `instance_id`, `WasmTrapReason` static enum, `is_uniform_overrun: bool` — zero allocations even on fault!)
   * `latest_silhouette: SilhouetteFrame` cached inside `PipelineSession` and updated lock-free from `ai_bus.silhouette` via `try_read_with`.
3. **Single header serialization per frame:** `PluginHost::prepare_frame_with_ai` serializes `WasmUpdateInputHeader` (`scratch[0..2928]`) **once per frame** before the layer loop (only when at least one enabled Tier-2 instance exists), then overwrites only `instance_seed` (`scratch[24..32]`) and packed params (`scratch[2928..]`) per Tier-2 layer.
4. **Pay-for-what-you-use:**
   * If `config.layers` has 0 enabled `LayerKind::Interactive` layers: `wasm_instance_count() == 0`, `0 ms` Wasm CPU, `0 B` Wasm linear memory.
   * If an interactive layer requires `matting` and is disabled: `effective_requires_capability(CapabilityId::Matting)` drops to `false` (unless another enabled layer needs matting), parking `InferenceEngine` at `0.0 ms`.
   * If an enabled interactive layer returns `UpdateResult { active: 0, uniform_len: 0 }`: `PreparedLayer::active = false` and `LayerCompositor::execute_layers` increments `skipped_inactive_passes` with **0 GPU passes and 0 uniform uploads**.

---

## 4. Commands

```sh
# Build & test individual crates
cargo test -p greencam-core
cargo test -p greencam-ai
cargo test -p greencam-plugin
cargo test -p greencam-gpu
cargo test -p greencam-ui --no-default-features
cargo test -p greencam-ui

# Named M7 exit tests & benchmarks
cargo test -p greencam-plugin --test fixture_tier2_proof_plugins
cargo test -p greencam-plugin --test wasmi_fuel_exhaustion
cargo test -p greencam-gpu --test render_loop_alloc
cargo bench -p greencam-plugin --bench plugin_update_8_wasmi

# Guest crate native unit tests (no wasm32 target required)
cargo test --manifest-path plugins/wasm-src/Cargo.toml

# Rebuild bundled Tier-2 proof plugin .wasm artifacts (requires rustup target add wasm32-unknown-unknown)
./scripts/build-wasm-plugins.sh

# Full local verification gates (AGENTS.md)
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --workspace
python3 scripts/check-docs.py --strict
rayloc scan --staged
```

---

## 5. Project Structure

```text
crates/
├── greencam-core/src/
│   ├── abi.rs                     # + SilhouetteSummary, SilhouetteFrame, WasmTrackingInput, WasmUpdateInputHeader (+ asserts & LE helpers)
│   └── lib.rs                     # re-export new ABI structs & grid constants
├── greencam-ai/src/
│   ├── silhouette.rs              # NEW: SilhouetteExtractor (zero-alloc 64x36 un-padded grid + bbox/centroid/motion)
│   ├── channel.rs                 # + AiChannelProducers::silhouette, AiChannelBus::silhouette
│   ├── scheduler.rs               # MattingRunner populates silhouette channel after mask publish
│   └── lib.rs                     # pub mod silhouette;
├── greencam-plugin/
│   ├── Cargo.toml                 # + wasmi (runtime), + wat & criterion (dev), [[bench]] plugin_update_8_wasmi
│   ├── benches/
│   │   └── plugin_update_8_wasmi.rs  # NEW: 8 active Tier-2 wasmi plugins criterion bench (OPEN-3)
│   ├── src/
│   │   ├── state.rs               # + RejectionReason::WasmInvalid(String), PluginDiagnostics::last_trap_reason
│   │   ├── manifest.rs            # Enable kind="interactive" + wasm path, fuel/memory ceilings (incl. lower bounds), Additive/SrcOver/Replace
│   │   ├── uniform.rs             # + pack_tier2_params (32 B Tier1UniformHeader + std140 params, decoupled from output uniform cap)
│   │   ├── lint.rs                # + validate_tier2_interactive_wgsl (4-binding in-place blend + 5-binding replace; rejects @group(1))
│   │   ├── wasm_runtime.rs        # NEW: shared OnceLock<Engine>, WasmModuleCache (LRU 64), validator, WasmPluginInstance (fuel + StoreLimits)
│   │   ├── host.rs                # + LoadedPlugin::wasm_module, sync_tier2_instances, prepare_frame_with_ai (&PluginRegistry), drain_traps, reset_trapped
│   │   ├── manager/mod.rs         # Propagate PluginTier::Tier2Wasm in build_listing
│   │   └── lib.rs                 # pub mod wasm_runtime;
│   └── tests/
│       ├── abi_size_assertions.rs          # + assertions for Silhouette/Tracking/WasmUpdateInputHeader
│       ├── proof_plugins_load.rs           # Update bundled plugin expectations for 6 bundled plugins
│       ├── fixture_declarative_proof_plugins.rs  # Update bundled discovery assertion for 6 bundled plugins
│       ├── matting_plugins_green_and_virtual_bg.rs # Update bundled discovery assertion for 6 bundled plugins
│       ├── fixture_tier2_proof_plugins.rs  # NEW: M7 exit test (golden-aura + soap-bubble-play + active==0 + countme 0 alloc)
│       └── wasmi_fuel_exhaustion.rs        # NEW: M7 exit test (fuel trap, bad magic/version, >65536 B, OOM, forbidden import)
├── greencam-gpu/src/
│   ├── compositor/
│   │   ├── mod.rs                 # + InteractivePluginShaderDesc, register_interactive_plugin_shader, per-PluginEntry interactive_blend_bg
│   │   └── frame_loop.rs          # encode_interactive branches on entry.blend: in-place Additive/SrcOver (0 swaps) & Replace ping-pong
│   └── recovery.rs                # + RenderEngine::register_interactive_plugin_shader (need_sync = true) + TDR unquarantine parity
├── greencam-ui/src/
│   ├── app/
│   │   ├── keys.rs & i18n.rs      # + StrKey entries for Tier-2 Wasm / Idle / Trapped / Reset / Control timing / Fixed blend label
│   │   ├── command.rs & effect.rs # + UiCommand::ResetTrappedPlugin(String), AppEffect::ResetTrappedPlugin(String)
│   │   ├── port.rs                # + PipelinePort::reset_trapped_plugin, poll_plugin_diagnostics, control_ns on RenderTickOutcome/telemetry
│   │   ├── diagnostics.rs         # Feed control_ns into StageId::Control aggregator
│   │   ├── view_model.rs          # + LayerRowView interactive status + DiagnosticsView plugin rows
│   │   ├── controller.rs          # + Interactive layer_defaults (manifest blend), ResetTrappedPlugin, preset round-trip via layer_defaults
│   │   └── pipeline.rs            # Wire ai_bus.silhouette -> PluginHost, interactive shader reg, drop_plugin_instances on hot-upgrade & uninstall, control_ns
│   ├── surface/
│   │   └── runtime.rs             # Forward all new PipelinePort methods in PortHandle<P> + dispatch AppEffect::ResetTrappedPlugin
│   └── frontend/egui/
│       ├── window.rs              # Handle AppEffect::ResetTrappedPlugin + plumb control_ns in FrameDiag/FrameTotals
│       └── panels/
│           ├── layer_stack.rs     # Display Wasm / Idle (0 ms GPU) / Trapped pills
│           ├── inspector.rs       # Trapped banner + [Reset & Re-enable]; read-only Blend Mode label for Interactive layers
│           └── diagnostics.rs     # Pass vm & out into plugins_tab; show Control (Wasm) timing + [Reset & Re-enable]
plugins/
├── wasm-src/                      # Standalone Cargo workspace (NOT in root Cargo.toml members)
│   ├── Cargo.toml & Cargo.lock    # Locked 3-crate workspace (zero external deps)
│   ├── greencam-wasm-abi/         # Shared no_std #[repr(C)] ABI structs + Tier1UniformHeader mirror
│   ├── golden-aura/               # Guest crate -> plugins/golden-aura.gcplug/plugin.wasm
│   └── soap-bubble-play/          # Guest crate -> plugins/soap-bubble-play.gcplug/plugin.wasm
├── golden-aura.gcplug/
│   ├── manifest.toml
│   ├── plugin.wasm                # Reproducibly built via scripts/build-wasm-plugins.sh
│   └── shaders/golden_aura.wgsl
└── soap-bubble-play.gcplug/
    ├── manifest.toml
    ├── plugin.wasm                # Reproducibly built via scripts/build-wasm-plugins.sh
    └── shaders/soap_bubbles.wgsl
scripts/
└── build-wasm-plugins.sh          # Reproducible wasm32-unknown-unknown --locked release build script
docs/
└── plugin-developer-guide.md      # + Tier-2 Interactive (wasmi) Plugin Authoring section
```

---

## 6. Detailed Module & Contract Specifications

### 6.1 `greencam-core` — Frozen Tier-2 Wire ABI (`crates/greencam-core/src/abi.rs`)

All Tier-2 linear-memory boundary types are `#[repr(C)]`, little-endian, fixed-size, contain zero pointers or Rust `Option`/`Vec`/`String`, and carry compile-time `size_of`, `align_of`, and `offset_of!` assertions. All normalized UVs follow **y-down (`v = 0.0` at top, `v = 1.0` at bottom)** in output-preset space (matching `mask_tex` and `MattePipeline`).

```rust
pub const SILHOUETTE_GRID_W: usize = 64;
pub const SILHOUETTE_GRID_H: usize = 36;
pub const SILHOUETTE_GRID_LEN: usize = SILHOUETTE_GRID_W * SILHOUETTE_GRID_H; // 2,304 B
pub const WASM_INPUT_HEADER_BYTES: usize = 2_928;
pub const WASM_OUTPUT_HEADER_BYTES: usize = 16; // UpdateResult (12 B) + 4 B pad

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct SilhouetteSummary {
    pub valid: u32,            // 0..4   (1 = live matting silhouette present, 0 = none)
    pub coverage: f32,         // 4..8   fraction of active silhouette cells [0.0..=1.0]
    pub bbox_uv: [f32; 4],     // 8..24  [min_u, min_v, max_u, max_v] in normalized y-down output UV
    pub centroid_uv: [f32; 2], // 24..32 alpha-weighted center of mass [u, v]
    pub motion_energy: f32,    // 32..36 mean frame-to-frame L1 silhouette delta [0.0..=1.0]
    pub grid_width: u32,       // 36..40 always 64
    pub grid_height: u32,      // 40..44 always 36
    pub _pad: u32,             // 44..48 explicit alignment padding
    pub pts_ns: u64,           // 48..56 capture timestamp of matting frame
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct SilhouetteFrame {
    pub summary: SilhouetteSummary,      // 0..56
    pub grid: [u8; SILHOUETTE_GRID_LEN], // 56..2360 (row-major 64x36, row 0 = top, soft alpha 0..=255)
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct WasmTrackingInput {
    pub hand_mask: u32,                  // 0..4   bit 0 = hands[0], bit 1 = hands[1] (0 in M7)
    pub gestures: u32,                   // 4..8   GestureFlags bitmask (0 in M7)
    pub pts_ns: u64,                     // 8..16  capture pts_ns (0 in M7)
    pub hands: [HandLandmarks; 2],       // 16..536 (2 * 260 B; zeroed in M7)
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct WasmUpdateInputHeader {
    pub frame: FrameContext,             // 0..24
    pub instance_seed: u64,              // 24..32  stable LayerInstance::instance_id for PRNG seeding
    pub silhouette: SilhouetteFrame,     // 32..2392
    pub tracking: WasmTrackingInput,     // 2392..2928
}

const _: () = assert!(core::mem::size_of::<SilhouetteSummary>() == 56);
const _: () = assert!(core::mem::align_of::<SilhouetteSummary>() == 8);
const _: () = assert!(core::mem::size_of::<SilhouetteFrame>() == 2_360);
const _: () = assert!(core::mem::align_of::<SilhouetteFrame>() == 8);
const _: () = assert!(core::mem::size_of::<WasmTrackingInput>() == 536);
const _: () = assert!(core::mem::align_of::<WasmTrackingInput>() == 8);
const _: () = assert!(core::mem::size_of::<WasmUpdateInputHeader>() == WASM_INPUT_HEADER_BYTES);
const _: () = assert!(core::mem::align_of::<WasmUpdateInputHeader>() == 8);
```

* **Input buffer layout at `gc_input_ptr()`:**
  * Bytes `0..2928`: `WasmUpdateInputHeader`
  * Bytes `2928..2960`: `Tier1UniformHeader` (`32 B`: `dt_sec` at `2928`, `time_sec` at `2932`, `width` at `2936`, `height` at `2940`, `opacity` at `2944`, `scope` at `2948`, `matte_threshold` at `2952`, `asset_slice` at `2956`)
  * Bytes `2960..(2928 + params_len)`: validated/clamped manifest `[[params]]` in `index` order following `ParamLayout` `std140` offsets (so param at `ParamSlot::offset` lives at `2928 + slot.offset`).
  * `params_len` passed to `gc_update(params_len: u32)` equals `ParamLayout::total_bytes` (`>= 32`, multiple of `16`).
* Add safe little-endian serialization helpers (`WasmUpdateInputHeader::write_le_bytes(&self, dst: &mut [u8])`, `UpdateResult::from_le_bytes(src: &[u8]) -> UpdateResult`) in `greencam-core::abi` so host crates stay 100% `unsafe_code = "forbid"`.
* Keep `FrameContext`, `UpdateResult`, `HOST_API_VERSION = 1`, `UPDATE_RESULT_MAGIC = 0x5255_4347`, and `MAX_UNIFORM_BYTES = 65_536` **100% unchanged**.

---

### 6.2 `greencam-ai` — Zero-Alloc Compact Silhouette Extractor & Channel

#### A. `SilhouetteExtractor` (`crates/greencam-ai/src/silhouette.rs`)

```rust
pub struct SilhouetteExtractor {
    prev_grid: [u8; SILHOUETTE_GRID_LEN],
    has_prev: bool,
}
```

* `extract_into(&mut self, mask_bytes: &[u8], width: u32, height: u32, format: MaskFormat, uv_rect: LetterboxUv, pts_ns: u64, out: &mut SilhouetteFrame)`:
  1. For each cell `(gx, gy)` in `0..64 × 0..36` (row `gy = 0` = top of output frame):
     * Map cell center `(u, v) = ((gx + 0.5) / 64.0, (gy + 0.5) / 36.0)` through `uv_rect` into mask-space `(mu, mv) = (uv_rect.u0 + u * uv_rect.du, uv_rect.v0 + v * uv_rect.dv)`.
     * Sample a 2×2 box average around `(mu * width, mv * height)` clamped to `0..width / 0..height`. For `MaskFormat::AlphaR8`, read `mask_bytes[idx]`; for `MaskFormat::FgrAlphaRgba8`, read `mask_bytes[idx * 4 + 3]`.
     * Write quantized `u8` (`0..=255`) into `out.grid[gy * 64 + gx]`.
  2. Single pass over `out.grid` computes:
     * `coverage`: count of cells `>= 128` divided by `2,304.0`.
     * `bbox_uv`: min/max normalized `(u, v)` over cells `>= 128` (`[0.0; 4]` when none).
     * `centroid_uv`: alpha-weighted mean `(u, v)` (`[0.5, 0.5]` when total alpha is `0`).
     * `motion_energy`: if `has_prev`, `sum(|grid[i] - prev_grid[i]|) / (2304.0 * 255.0)`; else `0.0`.
  3. Copy `out.grid` into `self.prev_grid` and set `self.has_prev = true`.
  4. `reset(&mut self)` zeroes `prev_grid` and sets `has_prev = false` (called from `MattingRunner::reset_state()`).
* **Coordinate alignment guarantee:** `ModelInputPipeline` downscales `TexA` (post-`encode_blit`, already aspect-corrected per `AspectMode::Fit`/`Fill` and mirrored per `mirror_source`), so `SilhouetteFrame::grid` aligns 1-to-1 with `mask_tex` and `targets[*current]`.
* **Performance & allocation:** Pure fixed-array arithmetic, **0 heap allocations**, executes in `< 50 µs` on CPU on the Inference Thread.

#### B. `AiChannelBus` & `MattingRunner` (`channel.rs`, `scheduler.rs`)

* Add `pub silhouette: TripleProducer<SilhouetteFrame>` to `AiChannelProducers` and `pub silhouette: TripleConsumer<SilhouetteFrame>` to `AiChannelBus`.
* `MattingRunner` owns a `SilhouetteExtractor`, calls `extract_into` into `out.silhouette.write_with(...)` right after publishing `out.matting`, and calls `out.silhouette.publish()`.
* When `Matting` has 0 active subscribers, `MattingRunner` does not run (`0.0 ms` total).

---

### 6.3 `greencam-plugin` — Tier-2 `wasmi` Runtime, Manifest & Lint Gates

#### A. Manifest, Params & Trust Ceilings (`manifest.rs`, `state.rs`, `uniform.rs`)

| Constant | Untrusted Ceiling (v2.0/v2.1 default) | Trusted Ceiling (`post-1.0`) | Lower Bound | Source |
| :--- | :--- | :--- | :--- | :--- |
| `UNTRUSTED_WASMI_FUEL` / `TRUSTED_WASMI_FUEL` | `150_000` | `500_000` | `>= 1` | `03-control-plane.md` §6 |
| `UNTRUSTED_LINEAR_MEMORY_BYTES` / `TRUSTED_LINEAR_MEMORY_BYTES` | `4 * 1024 * 1024` (`4 MiB`) | `8 * 1024 * 1024` (`8 MiB`) | `>= 65_536` (1 Wasm page) | `03-control-plane.md` §6 |
| `MAX_WASM_BYTES` | `4 * 1024 * 1024` (`4 MiB`) | `8 * 1024 * 1024` (`8 MiB`) | `>= 8` (Wasm magic+version) | M7 binary size ceiling |
| `MAX_UNIFORM_BYTES` | `65_536 B` | `65_536 B` | `>= 16` and multiple of `16` when declared | `AM-27` (FROZEN) |
| `WASM_MODULE_CACHE_CAP` | `64` compiled modules (LRU) | shared | — | `03-control-plane.md` §6 |

* **Manifest validation updates (`manifest.rs`):**
  * Replace the M4 `Tier2Unavailable` short-circuit: when `manifest.wasm` is `Some(rel_path)`, validate path containment (`resolve_package_path`), require lowercase `.wasm` extension, and validate `limits.wasmi_fuel` (`1..=UNTRUSTED_WASMI_FUEL`), `limits.linear_memory_bytes` (`65_536..=UNTRUSTED_LINEAR_MEMORY_BYTES`), and `limits.max_uniform_bytes` (if `Some(n)`, `16..=65_536` and `n % 16 == 0`).
  * `resolve_kind(manifest)`:
    * `Some(LayerKind::Interactive)` requires `manifest.wasm.is_some()`, `manifest.shaders.len() == 1`, and `manifest.assets.is_empty()` (M7 `@group(0)`-only scope).
    * `None` with `manifest.wasm.is_some()` infers `LayerKind::Interactive` (same rules).
    * `Some(LayerKind::Filter)` or `Some(LayerKind::Overlay)` with `manifest.wasm.is_some()` rejects with `ManifestInvalid("wasm requires kind = \"interactive\"")`.
  * `validate_shaders`: for `LayerKind::Interactive`, allow `blend` in `{Additive, SrcOver, Replace}` (default `BlendMode::SrcOver` when omitted).
  * `state.rs`: add `RejectionReason::WasmInvalid(String)` (`Display`: `"wasm_invalid: {msg}"`) while preserving `RejectionReason::Tier2Unavailable`. Keep `PluginState` at **exactly four variants** (`AM-4`). Add `pub last_trap_reason: Option<String>` to `PluginDiagnostics` (default `None`).
  * `uniform.rs`: add `pack_tier2_params(manifest, layout, ctx, layer, matte_threshold, dst) -> Result<usize, PipelineError>` writing `Tier1UniformHeader` (`32 B`) + validated/clamped `std140` manifest params into `dst`, checking `layout.total_bytes <= MAX_UNIFORM_BYTES` (decoupled from `manifest.limits.max_uniform_bytes`, which caps the Wasm *output* shader uniform block).

#### B. Tier-2 Interactive WGSL Lint (`lint.rs`)

Add `validate_tier2_interactive_wgsl(source, vertex_entry, fragment_entry, max_uniform_bytes, blend, limits) -> Result<LintedShader, PipelineError>`:

* Runs identical Stage A (`WHILE_NOT_ALLOWED`) and Stage B (`ARRAY_OVER_LIMIT`, `LOOP_UNBOUNDED`, `UNIFORM_BOUND`) checks.
* Stage C binding contract:
  * **Both modes:** `vertex_entry` and `fragment_entry` present; zero `AddressSpace::Storage` globals or storage textures (`STORAGE_FORBIDDEN`); zero comparison samplers (`COMPARISON_SAMPLER_FORBIDDEN`); zero bindings outside `@group(0)` (`BINDING_OUTSIDE_GROUP_0`); `@group(0) @binding(0)` is the single `AddressSpace::Uniform` global with span `<= max_uniform_bytes.min(MAX_UNIFORM_BYTES)` (`UNIFORM_SPAN_OVER_LIMIT`).
  * **When `blend` is `BlendMode::Additive | BlendMode::SrcOver` (In-Place Zero-Swap Mode):**
    * Allowed `@group(0)` bindings: `@binding(0)` uniform (required), `@binding(1)` `texture_2d<f32>` (`cam_tex`, optional), `@binding(2)` `texture_2d<f32>` (`mask_tex`, optional), `@binding(3)` filtering `sampler` (`linear_sampler`, optional). Any other binding (including a 5th binding / `src_tex`) rejects with `UNEXPECTED_BINDING`.
  * **When `blend` is `BlendMode::Replace` (Ping-Pong Swap Mode):**
    * Identical 5-binding `@group(0)` contract to Tier-1 filters (`uniforms`, `src_tex`, `cam_tex`, `mask_tex`, `linear_sampler`).
* **Uniform ceiling rule:** For Tier-2 interactive shaders, `max_uniform_bytes` passed to lint is `uniform::effective_max_uniform_bytes(&manifest)` (up to `65,536 B`, `AM-27`) — NOT `ParamLayout::total_bytes` — because Wasm computes dynamic shader uniforms independent of UI inspector param count.

#### C. Wasm Guest ABI & `wasmi` Runtime (`wasm_runtime.rs`)

Required Wasm guest exports (validated once at load time in `validate_and_compile_wasm`):

| Export name | Exact Wasm signature | Host validation & contract |
| :--- | :--- | :--- |
| `memory` | `Memory` | Initial pages `× 65,536 <= linear_memory_bytes`; maximum pages enforced by `wasmi::StoreLimits` |
| `gc_input_ptr` | `() -> u32` (`i32` in Wasm) | Byte offset of static input buffer in guest linear memory |
| `gc_input_cap` | `() -> u32` | Capacity of input buffer; must satisfy `cap >= WASM_INPUT_HEADER_BYTES + param_layout.total_bytes` |
| `gc_output_ptr` | `() -> u32` | Byte offset of static output buffer (`UpdateResult` + 4 B pad + uniform payload) |
| `gc_output_cap` | `() -> u32` | Capacity of output buffer; must satisfy `cap >= WASM_OUTPUT_HEADER_BYTES` (`16`) |
| `gc_init` | `() -> i32` | Called once when instantiating a `LayerInstance` with fresh fuel; `0` = ok, non-zero = trap |
| `gc_update` | `(params_len: u32) -> i32` | Called once per active frame with fresh fuel; `0` = ok, non-zero = trap |

* **Shared `wasmi::Engine`:** A process-wide `OnceLock<wasmi::Engine>` (`shared_wasm_engine()`, configured with `consume_fuel(true)`) backs both `WasmModuleCache` (LRU-64 keyed by SHA-256 of `.wasm` bytes) and static `PluginRegistry::load_package` (used by M5b `.staging/` validation and unit tests). Every `WasmPluginInstance` constructs its `Store` via `Store::new(compiled.module.engine(), ...)` so cross-engine panics are impossible.
* **Zero imports rule:** If `module.imports().next().is_some()`, reject immediately at load time with `RejectionReason::WasmInvalid("wasm host imports are forbidden")`.
* **Checked bounds & per-instance fuel/memory limits:**
  * `WasmStoreLimits` wraps `wasmi::StoreLimitsBuilder::new().memory_size(linear_memory_bytes).tables(4).instances(1).build()` and attaches via `store.limiter(|state| &mut state.limits)`.
  * Every guest pointer + length calculation uses `checked_add` (never unchecked integer addition).
  * Before `gc_init()` and before every `gc_update()`, call `store.set_fuel(fuel_budget)`.
* **Per-frame execution (`WasmPluginInstance::update`):**
  1. Caller passes pre-packed `&input_bytes[..total_in]` (`2,928 + params_len`, with `WasmUpdateInputHeader` serialized once per frame).
  2. Verify `total_in <= input_cap` and `input_ptr.checked_add(total_in) <= Some(mem_size)`; write via `memory.write(&mut store, input_ptr, input_bytes)`.
  3. Set fresh fuel; invoke `gc_update.call(&mut store, params_len as u32)`.
  4. If call returns `Err(_)` (fuel exhausted or trap) or `Ok(rc)` where `rc != 0` → return `Err(WasmTrapReason::FuelExhausted | WasmTrapReason::RuntimeTrap | WasmTrapReason::NonZeroReturn)`.
  5. Verify `output_ptr.checked_add(16) <= Some(mem_size)`; read 16 bytes at `output_ptr`; decode `UpdateResult::from_le_bytes(&hdr[0..12])` and call `result.validate()`.
  6. If `result.active == 0`: return `Ok(WasmUpdateOutput::Inactive)` (0 bytes copied to uniform pool, GPU pass skipped).
  7. If `result.active != 0`:
     * Reject `result.uniform_len == 0` with `WasmTrapReason::EmptyActiveUniforms`.
     * Compute `aligned_len = (result.uniform_len as usize).next_multiple_of(16)` (guarantees 4-byte `wgpu` copy alignment and 16-byte WGSL uniform alignment); verify `aligned_len <= effective_max_uniform_bytes` (else `WasmTrapReason::UniformOverrun`), `16usize.checked_add(result.uniform_len as usize) <= Some(output_cap)`, and `output_ptr.checked_add(16).and_then(|p| p.checked_add(result.uniform_len as usize)) <= Some(mem_size)`.
     * Zero-fill `uniform_dst[result.uniform_len as usize..aligned_len]`, read `result.uniform_len` bytes from `output_ptr + 16` into `uniform_dst[..result.uniform_len as usize]`, and return `Ok(WasmUpdateOutput::Active(aligned_len))`.

#### D. `PluginHost` & `PluginRegistry` Lifecycle (`host.rs`, `manager/mod.rs`)

* `LoadedPlugin` gains `pub wasm_module: Option<CompiledWasmModule>` (cheap `Clone` via `Arc<wasmi::Module>` + validated `fuel_budget` & `linear_memory_bytes`).
* **Tier & default-blend consistency (`host.rs`, `manager/mod.rs`):**
  * Derive `tier = if manifest.wasm.is_some() { PluginTier::Tier2Wasm } else { PluginTier::Tier1Declarative }` in `host.rs` (`insert_package`, `load_candidate`, `push_rejected` including `WasmInvalid`), `manager/mod.rs::build_listing`, and `pipeline.rs::build_installed_listings` (`diag.tier`).
  * Update `host.rs::resolved_kind` to infer `LayerKind::Interactive` when `manifest.kind.is_none() && manifest.wasm.is_some()`.
  * Update `host.rs::default_layer` so `LayerKind::Interactive` reads `scope`, `blend` (default `BlendMode::SrcOver`), and `scale` from `manifest.shaders[0]`.
* `PluginRegistry` adds `record_trap(&mut self, plugin_id: &str, reason: &str, is_uniform_overrun: bool)` (increments `trapped_count`, optionally `uniform_overrun_count`, sets `state = PluginState::Trapped`, records `last_trap_reason`) and `reset_trapped(&mut self, plugin_id: &str) -> bool` (transitions `Trapped → Enabled`, clears `last_trap_reason`).
* **`PluginHost` borrow-safe, zero-allocation frame API:**
  * Both `prepare_frame(&mut self, registry: &PluginRegistry, ctx, config, out)` and `prepare_frame_with_ai(&mut self, registry: &PluginRegistry, ctx, config, silhouette: Option<&SilhouetteFrame>, tracking: Option<&TrackingFrame>, out)` borrow **`&PluginRegistry` immutably** (100% backwards-compatible with all M4/M5/M6 callers!).
  * `sync_tier2_instances(&mut self, registry: &mut PluginRegistry, config: &PipelineConfig)` runs off the hot path (on config change, hot-install, hot-upgrade, hot-uninstall, `[Reset & Re-enable]`): drops instances for disabled/removed/unloaded layers and instantiates missing enabled Tier-2 layers (recording any `gc_init` trap immediately on `registry`).
  * `drop_plugin_instances(&mut self, plugin_id: &str)` drops all live `WasmPluginInstance`s for `plugin_id` (called on hot-upgrade, hot-uninstall 1-frame drain, and `[Reset & Re-enable]`).
  * `wasm_instance_count(&self) -> usize` returns live instantiated `WasmPluginInstance`s (`0` when only Tier-1 plugins or disabled Tier-2 layers exist).
  * If a Tier-2 instance traps inside `prepare_frame_with_ai`: marks the local instance `trapped = true`, pushes a zero-alloc `WasmTrapRecord { instance_id, reason: WasmTrapReason, is_uniform_overrun }` into pre-allocated `pending_traps` (capacity `max_layers`), emits `PreparedLayer { active: false, .. }`, and continues processing sibling layers. Caller invokes `host.apply_traps_to_registry(&mut registry, &config)` immediately after the frame borrow ends (only allocates/formats when `!pending_traps.is_empty()` — zero allocations on the steady-state path!).

---

### 6.4 `greencam-gpu` — Zero-Swap & Ping-Pong Interactive Shader Pipelines

#### A. Backwards-Compatible Registration API & Slot Budget (`compositor/mod.rs`, `recovery.rs`)

Keep M2's `PluginShaderDesc` + `register_plugin_shader` unchanged so all M2 tests pass verbatim. Add:

```rust
#[derive(Clone, Copy, Debug)]
pub struct InteractivePluginShaderDesc<'a> {
    pub plugin_id: &'a str,
    pub wgsl: &'a str,
    pub vertex_entry: &'a str,
    pub fragment_entry: &'a str,
    pub blend: BlendMode,
}
```

* Expose `LayerCompositor::register_interactive_plugin_shader(&mut self, desc: InteractivePluginShaderDesc<'_>) -> Result<(), CompositorError>` and `RenderEngine::register_interactive_plugin_shader(&mut self, desc: InteractivePluginShaderDesc<'_>) -> Result<(), CompositorError>`.
* **Sync & TDR parity (`recovery.rs`):**
  * `RenderEngine::register_interactive_plugin_shader` **MUST** set `self.need_sync = true` (matching `register_filter_plugin_shader`) so `sync_pipelines` builds the new plugin's bind groups before the first frame.
  * Store `blend: BlendMode` and interactive mode flag on `recovery::PluginState`; in `unquarantine_shader`, re-register through `register_interactive_plugin_shader` and set `self.need_sync = true` for `matches!(kind, PluginShaderKind::Filter | PluginShaderKind::Interactive)`.
* **Shader slot budget note:** `GpuLimits::default().max_plugin_shaders` stays at `8` (M2-accepted ceiling). The 5 bundled shader plugins (`tint-color`, `green-backdrop`, `virtual-background`, `golden-aura`, `soap-bubble-play`) use 5 of 8 slots, leaving 3 slots for community shader plugins (expanding or lazy-registering shader slots is tracked as a post-M7 capacity task).

#### B. Per-Plugin Bind Groups, Hardware Blend States & Coordinate Space

| `blend` | Target view | `LoadOp` | Swaps | `@group(0)` layout | Hardware `BlendState` |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `Additive` | `targets[*current].srgb_view` (`Rgba8UnormSrgb`) | `Load` | **0** | `interactive_blend_bgl`: `0: uniform (dyn)`, `1: cam_tex`, `2: mask_tex`, `3: linear_sampler` | `color: (One, One, Add)`, `alpha: (Zero, One, Add)` |
| `SrcOver` | `targets[*current].srgb_view` (`Rgba8UnormSrgb`) | `Load` | **0** | `interactive_blend_bgl`: `0: uniform (dyn)`, `1: cam_tex`, `2: mask_tex`, `3: linear_sampler` | Premultiplied `color: (One, OneMinusSrcAlpha, Add)`, `alpha: (One, OneMinusSrcAlpha, Add)` |
| `Replace` | `targets[1 - *current].view` (`Rgba8Unorm`) | `Clear(BLACK)` | **1** | `filter_plugin_bgl`: `0: uniform (dyn)`, `1: src_tex`, `2: cam_tex`, `3: mask_tex`, `4: linear_sampler` | `None` (replace) |

* **Per-plugin `BindGroup` ownership (`PluginEntry`):** Store `interactive_blend_bg: Option<wgpu::BindGroup>` on **`PluginEntry`** (NOT compositor-wide, because binding 0 references each plugin's distinct `PluginEntry::uniform_ring`). Inside `LayerCompositor::sync_pipelines`, rebuild `entry.interactive_blend_bg` (for `Additive`/`SrcOver` interactive entries) or `entry.filter_bind_groups` (for `Replace` interactive entries) whenever `cam_view` or `mask_view` changes.
* **Baked blend dispatch (`encode_interactive`):** Always branch on registered **`entry.blend`** (never mutable `layer.blend`), skip cleanly if `input.uniform_bytes.is_empty()` or `input.uniform_bytes.len() % 4 != 0` or the required bind group is `None`, and keep `execute_layers`'s `!input.active` early-skip (`skipped_inactive_passes += 1`, 0 GPU passes).
* **Coordinate space rule:** Fullscreen triangle shaders must compute `let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);` (`v = 0` top). `mask_tex` and `targets[*current]` share output-preset space (aspect-corrected + mirrored), aligning 1-to-1 with `SilhouetteFrame::grid`. `@binding(1) cam_tex` points to raw un-blitted `camera_base`; `golden_aura.wgsl` and `soap_bubbles.wgsl` blend onto `targets[*current]` via `LoadOp::Load` and sample only `mask_tex` (not `cam_tex`), guaranteeing exact alignment under every `AspectMode` and mirror setting.

---

### 6.5 Bundled Matting-Driven Proof Plugins (`plugins/` & `plugins/wasm-src/`)

Both guest crates live in `plugins/wasm-src/` (standalone Cargo workspace with committed `plugins/wasm-src/Cargo.lock`, zero external deps, excluded from root `Cargo.toml`) and share `plugins/wasm-src/greencam-wasm-abi` (`no_std`, matching `greencam-core::abi` and `Tier1UniformHeader` byte offsets verbatim). `scripts/build-wasm-plugins.sh` builds both crates with `--locked --target wasm32-unknown-unknown --release` (`opt-level = "s"`, `lto = true`, `panic = "abort"`) and copies them to `plugins/<id>.gcplug/plugin.wasm` (`<= 64 KiB` each).

#### Proof Plugin 1: `plugins/golden-aura.gcplug`

* **Manifest:** `id = "golden-aura"`, `kind = "interactive"`, `requires = ["matting"]`, `wasm = "plugin.wasm"`, `shaders = [{ name = "aura", path = "shaders/golden_aura.wgsl", entry = "fs_main", blend = "Additive" }]`.
* **Stateful Wasm logic (`plugins/wasm-src/golden-aura/src/lib.rs`):**
  * Holds persistent state in a single-threaded `UnsafeCell` wrapper: `energy: f32`, `pulse_phase: f32`, `smooth_centroid: [f32; 2]`.
  * Reads `SilhouetteSummary` (`32..88`), `Tier1UniformHeader::opacity` (`2944..2948`), and manifest params (`2960..`: `color: vec4`, `intensity: f32`, `radius: f32`, `pulse_speed: f32`, `motion_boost: f32`).
  * Target energy: if `valid != 0 && coverage >= 0.005 && intensity > 0.001 && opacity > 0.001`, `target = clamp(intensity * (0.75 + motion_energy * 6.0 * motion_boost), 0.0, 2.5)`; else `target = 0.0`.
  * Smooths `energy` (`charge = 5.0/s`, `decay = 2.5/s`) and `smooth_centroid`; advances `pulse_phase += dt * pulse_speed`.
  * **Auto-idle skip (`active == 0`):** if `energy < 0.005`, writes `UpdateResult { active: 0, uniform_len: 0 }`.
  * Otherwise writes exact **48-byte** `std140` `AuraUniforms`:
    * `0..16`: `color: vec4<f32>`
    * `16..20`: `energy: f32`
    * `20..24`: `radius: f32`
    * `24..28`: `pulse_phase: f32`
    * `28..32`: `aspect: f32` (`width / max(height, 1.0)`)
    * `32..40`: `centroid: vec2<f32>`
    * `40..44`: `time_sec: f32`
    * `44..48`: `opacity: f32`
* **Shader (`shaders/golden_aura.wgsl`):**
  * Uses the 4-binding `Additive` in-place layout (`@binding(0) uniforms: AuraUniforms`, `@binding(2) mask_tex`, `@binding(3) linear_sampler`; computes `let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);`).
  * Constant-bounded 16-direction × 2-ring contour loop (`const DIRS: u32 = 16u;`, `for (var i = 0u; i < DIRS; i += 1u)`) computing outer silhouette halo `max(ring_max - center_mask, 0.0)` + subtle edge rim glow + rising shimmer wave, outputting linear RGB scaled by `energy * opacity` for hardware `Additive` blending (0 swaps).

#### Proof Plugin 2: `plugins/soap-bubble-play.gcplug`

* **Manifest:** `id = "soap-bubble-play"`, `kind = "interactive"`, `requires = ["matting"]`, `wasm = "plugin.wasm"`, `shaders = [{ name = "bubbles", path = "shaders/soap_bubbles.wgsl", entry = "fs_main", blend = "SrcOver" }]`.
* **Stateful Wasm logic (`plugins/wasm-src/soap-bubble-play/src/lib.rs`):**
  * Fixed-size `[Bubble; 24]` (`MAX_BUBBLES = 24`, zero heap allocation) in a single-threaded `UnsafeCell` wrapper.
  * Deterministic `xorshift64*` PRNG seeded from `instance_seed ^ pts_ns ^ 0x9E37_79B9_7F4A_7C15`.
  * **Interpreter efficiency (`≤ 0.5 ms` across 8 plugins):**
    * Precompute 8 perimeter offsets as `const PERIM_OFFSETS: [(f32, f32); 8]`.
    * Use a branchless parabolic `sin` approximation (zero `libm` calls).
    * **AABB pre-cull:** Before sampling the `64 × 36` grid for a bubble, test `[pos.x - rx, pos.y - r, pos.x + rx, pos.y + r]` against `silhouette.summary.bbox_uv`; bubbles outside the person's bounding box skip all 9 grid lookups!
  * Physics (`dt_sec` clamped `<= 0.05`, y-down coordinates `v = 0` top): upward buoyancy (`vel.y -= ...` toward `-float_speed`), sinusoidal horizontal sway, viscous damping, edge respawn when leaving `[-0.15, 1.15]`, spawning up to `round(bubble_count).clamp(0, 24)`.
  * **Matting silhouette collision:** When `silhouette.summary.valid != 0 && hit_cooldown <= 0.0` and bubble AABB overlaps `bbox_uv`, sample center + 8 perimeter points on `grid`. On hit (`any sample >= 128`):
    * Roll PRNG `r in [0.0, 1.0)`:
      * `r < pop_chance` → `state = Popping`, `timer = 0.28 s` (then `Dead`).
      * Else (**Bounce**) → finite-difference silhouette gradient normal `(gx, gy)` pointing away from occupied cells (fallback away from `centroid_uv`), set `vel = normal * (0.45 * bounce_force + motion_energy * 2.5)` + small tangential kick, push `pos += normal * radius * 0.6`, set `wobble = 1.0`, `hit_cooldown = 0.14 s`.
  * **Auto-idle skip (`active == 0`):** if zero bubbles are `Alive` or `Popping` (or `opacity <= 0.001`), writes `UpdateResult { active: 0, uniform_len: 0 }`.
  * Otherwise writes exact **800-byte** `std140` `BubbleUniforms`:
    * **Header (`32 B`, `0..32`):**
      * `0..4`: `active_count: u32` (`<= 24`)
      * `4..8`: `aspect: f32` (`width / max(height, 1.0)`)
      * `8..12`: `time_sec: f32`
      * `12..16`: `opacity: f32`
      * `16..32`: `_pad: vec4<f32>` (`[0.0; 4]`)
    * **Bubbles (`768 B`, `32..800`):** `bubbles: array<BubbleGpu, 24>` where each `BubbleGpu` (`32 B`) is:
      * `+0..16`: `pos_radius_wobble: vec4<f32>` (`x, y, radius, wobble`)
      * `+16..32`: `state_timer_hue_alpha: vec4<f32>` (`state as f32, pop_progress, hue_seed, alpha`)
* **Shader (`shaders/soap_bubbles.wgsl`):**
  * Uses the 4-binding `SrcOver` in-place layout (`@binding(0) uniforms: BubbleUniforms`; computes `let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);`).
  * Constant-bounded `for (var i = 0u; i < 24u; i += 1u)` loop rendering translucent thin-film rainbow iridescent soap bubbles + dual specular highlights (`Alive`) and expanding fading sparkle rings (`Popping`), outputting premultiplied linear `vec4<f32>` for hardware `SrcOver` blend (0 swaps).

---

### 6.6 `greencam-ui` — PipelineSession, Controller, Window & Studio Panels

1. **`AppController`, `PipelinePort`, `PortHandle`, `window.rs` (`app/`, `surface/runtime.rs`, `frontend/egui/window.rs`):**
   * Add `StrKey` / `i18n` entries for Tier-2 badges, trapped banner, `[Reset & Re-enable]`, `Control (Wasm)`, and read-only blend label.
   * Add `UiCommand::ResetTrappedPlugin(String)` → `AppEffect::ResetTrappedPlugin(String)` handled in BOTH `surface/runtime.rs::dispatch_effects` AND `frontend/egui/window.rs` (`match effect`).
   * Extend `PipelinePort` with default no-op methods `reset_trapped_plugin(&mut self, _plugin_id: &str)` and `poll_plugin_diagnostics(&self) -> Vec<PluginDiagnostics>` plus `control_ns: u32` on `RenderTickOutcome` (or `poll_control_timing_ns(&self) -> u32`), and **forward every new method in `PortHandle<P>` (`surface/runtime.rs`)** and record in `MockPipeline`.
   * Plumb `control_ns: u32` through `window.rs` (`FrameDiag` / `FrameTotals`) into `app/diagnostics.rs::record_frame_totals` feeding `StageId::Control` (already rendered by `panels/diagnostics.rs:377`).
   * Update `controller.rs::layer_defaults` so `LayerKind::Interactive` infers from `manifest.wasm.is_some()` and sets default `blend` from `manifest.shaders[0].blend.unwrap_or(BlendMode::SrcOver)`. Preset save/load round-trips cleanly through `layer_defaults` (no change to `LayerSnapshot` TOML schema).
2. **`PipelineSession` (`crates/greencam-ui/src/app/pipeline.rs`):**
   * Wire `ai_silhouette_rx: TripleConsumer<SilhouetteFrame>` + cached `latest_silhouette: SilhouetteFrame` updated lock-free at `tick_render` start (0 alloc).
   * Register Tier-2 interactive shaders via `engine.register_interactive_plugin_shader(...)` on startup AND M5b hot-install / hot-upgrade (`poll_plugin_manager_view`).
   * Call `self.host.drop_plugin_instances(&id)` on **BOTH** M5b hot-upgrade (`pipeline.rs:1509`) and 1-frame-drain hot-uninstall (`pipeline.rs:2052`), and call `self.host.sync_tier2_instances(&mut self.registry, &cfg)` on `publish_config`, hot-install, and `reset_trapped_plugin`.
   * Run `self.host.prepare_frame_with_ai(&self.registry, &ctx, &self.config, silhouette_opt, None, &mut prepared)`, time active Tier-2 execution into `control_ns`, then call `self.host.apply_traps_to_registry(&mut self.registry, &self.config)`.
   * Fix `build_installed_listings` (`pipeline.rs:2607`) to read `diag.tier` instead of hardcoding `PluginTier::Tier1Declarative`.
3. **`frontend/egui/panels/`:**
   * `layer_stack.rs`: render `Wasm · Idle (0 ms GPU)` and `Trapped — Click to reset` pills via `StrKey`.
   * `inspector.rs`: render trapped-plugin banner + `[Reset & Re-enable]`; render `Blend Mode` as read-only for `LayerKind::Interactive`.
   * `diagnostics.rs`: pass `vm: &UiViewModel` and `out: &mut Vec<UiCommand>` into `plugins_tab` so it renders `PluginDiagnostics` (`Tier 2 Wasm`, `Traps`, `Overruns`, `last_trap_reason`) and emits `UiCommand::ResetTrappedPlugin`.

---

### 6.7 Developer Guide Update (`docs/plugin-developer-guide.md`)

Add a concise **Tier-2 Interactive (`wasmi`) Plugins** section documenting `manifest.toml` Tier-2 fields, frozen Wasm Guest ABI exports (`memory`, `gc_input_ptr`, `gc_input_cap`, `gc_output_ptr`, `gc_output_cap`, `gc_init`, `gc_update`), `WasmUpdateInputHeader` (`2,928 B`) + `Tier1UniformHeader` (`32 B`) + `SilhouetteFrame` (`64 × 36`, y-down) layouts, 4-binding in-place blend vs 5-binding replace WGSL contracts (`1.0 - in.uv.y` Y-flip), `wasm32-unknown-unknown` build checklist, and links to `plugins/golden-aura.gcplug` and `plugins/soap-bubble-play.gcplug`.

---

## 7. Testing Strategy, Named Exit Tests & Benchmarks

| Test / Bench | Crate & Path | Pass Condition |
| :--- | :--- | :--- |
| ABI size/align/offset asserts | `greencam-core/src/abi.rs` + `greencam-plugin/tests/abi_size_assertions.rs` | Compile-time asserts verify exact byte sizes (`56`, `2360`, `536`, `2928`, `12`, `24`) and LE round-trips |
| `SilhouetteExtractor` unit tests | `greencam-ai/src/silhouette.rs` | Verifies `AlphaR8` & `FgrAlphaRgba8`, letterbox un-padding (`uv_rect`), `coverage`, `bbox_uv`, `centroid_uv`, `motion_energy` on moving circle, `reset()` clears motion spike, 0 allocations |
| `wasmi_fuel_exhaustion` *(M7 Exit Test)* | `greencam-plugin/tests/wasmi_fuel_exhaustion.rs` | Spinning infinite-loop Wasm exhausts `150,000` fuel → `PluginState::Trapped`, `trapped_count == 1`, sibling layer keeps rendering; bad magic, bad `abi_version`, `uniform_len > 65,536`, linear-memory OOM (`> 4 MiB`), and forbidden Wasm host import all rejected/trapped cleanly; `reset_trapped` recovers |
| `fixture_tier2_proof_plugins` *(M7 Exit Test)* | `greencam-plugin/tests/fixture_tier2_proof_plugins.rs` | Loads real `plugins/golden-aura.gcplug` & `plugins/soap-bubble-play.gcplug` on headless `LayerCompositor` using synthetic `SilhouetteFrame`s (no `greencam-ai` dev-dep): (1) disabled layer = `wasm_instance_count() == 0` & `0 ms` AI; (2) `golden-aura` skips GPU pass on empty silhouette (`render_passes_executed == 1`, base blit only, `skipped_inactive_passes == 1`) and emits non-zero golden pixels with `ping_pong_swaps == 0` when silhouette is present; (3) `soap-bubble-play` skips GPU pass when `bubble_count == 0`, bounces bubbles outward along silhouette normal (`pop_chance = 0.0`), pops bubbles (`pop_chance = 1.0`), and produces both bounces and pops across seeded trials (`pop_chance = 0.5`) with `ping_pong_swaps == 0`; (4) `countme` asserts **0 render-loop heap allocations** across 300 frames |
| Interactive GPU blend & TDR tests | `greencam-gpu/tests/composable_layers.rs` & `device_lost_recovery_quarantine.rs` | In-place `Additive` & `SrcOver` execute with `ping_pong_swaps == 0` and sample `mask_tex` without hazard; `need_sync = true` builds bind groups without unrelated config mutation; `active == false` executes 0 plugin passes (`render_passes_executed == 1`); TDR quarantines interactive shader and `unquarantine_shader` restores exact blend mode & rebuilds bind groups; `render_loop_alloc` stays green |
| UI & `PipelineSession` E2E | `greencam-ui/tests/tier2_interactive_session.rs` | Tests full `SilhouetteExtractor` → `PluginHost` → `RenderEngine` → `PipelineSession` loop, add/toggle/reorder/save/revert `LayerKind::Interactive`, trapped plugin reset via `PortHandle`, M5b hot-upgrade & 1-frame-drain hot-uninstall dropping `wasmi` stores, `ui_boundary_scan` (`--no-default-features`) |
| `plugin_update_8_wasmi` *(OPEN-3 Gate)* | `greencam-plugin/benches/plugin_update_8_wasmi.rs` | Criterion bench running 8 active Tier-2 `wasmi` plugins (`4 × golden-aura` + `4 × soap-bubble-play`) per frame; reports median & p95, **gate: median ≤ 0.5 ms AND p95 ≤ 0.5 ms** |

---

## 8. Boundaries & Success Criteria

### Boundaries

* **Always:** Run `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --workspace`, `python3 scripts/check-docs.py --strict`, and `rayloc scan --staged`; follow `ponytail` discipline; keep host workspace `unsafe_code = "forbid"`; report median **and** p95 on benchmarks.
* **Ask first:** Adding any runtime crate beyond `wasmi`; modifying frozen `06-roadmap.md` budget ceilings or `GpuLimits::max_plugin_shaders`; changing `HOST_API_VERSION`.
* **Never:** Expose raw camera frame pixels to Wasm; add fs/net/time/thread host imports to `wasmi`; allocate on the video render loop; introduce GPL/AGPL dependencies into `Cargo.lock`; commit ONNX model weights.

### Success Criteria

- [ ] Both `plugins/golden-aura.gcplug` and `plugins/soap-bubble-play.gcplug` load, lint, run, and visually composite on top of / behind `PersonCutout` using M6's existing matting plane.
- [ ] `fixture_tier2_proof_plugins` passes (including `active == 0` GPU skip, bounce + pop physics, disabled = `0` Wasm instances, and `countme` 0 render-loop allocations).
- [ ] `wasmi_fuel_exhaustion` passes (deterministic fuel trap, memory cap, zero-import sandbox, bad-header/overrun isolation, `[Reset & Re-enable]` recovery).
- [ ] `plugin_update_8_wasmi` measures **median ≤ 0.5 ms and p95 ≤ 0.5 ms** across 8 active Tier-2 `wasmi` plugins (settling `03` OPEN-3).
- [ ] All local `AGENTS.md` gates pass with zero warnings, zero GPL/AGPL crates, and zero `#[cfg(target_os)]` outside `greencam-io`.
