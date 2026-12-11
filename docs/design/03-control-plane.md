---
type: spec
summary: Wasm plugin host, manifest, parameter and draw-command ABI, trust and shader-lint gates
status: await-reviewing
date: 2026-12-11
---

# 03 — Control plane (`greencam-plugin`)

**Status: design phase — markdown only, nothing implemented.** Wave 2, slice C.

* Citations `§n`, `§8.2.n`, `§8.3` → [`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md). `AGENTS.md: …` → [`../../AGENTS.md`](../../AGENTS.md). `map §n` → [`00-component-map.md`](00-component-map.md).
* **FROZEN** = AM-1 … AM-24 and the frozen rows of map §2–§3, followed verbatim; **OPEN** = not grounded in a section, listed in §11, not decided here.
* Links are relative to `docs/design/` and resolve in the integrated v2 tree.

## 1. Purpose, owner crate, boundary types, budget share

Owner crate: `greencam-plugin` (§3 Stage 3, map §1). Control plane = Wasm plugin logic under fuel/epoch limits; parameters in, draw commands out.

| Rule (AM-1 … AM-12, FROZEN) | Statement |
| :--- | :--- |
| Never runs ML | Host owns inference; plugins never run models on CPU (§3 Stage 2, map §2 `VisionModel`) |
| Never touches frame bytes | AGENTS.md: plugins never touch raw frame memory; landmarks/masks stay in VRAM (§3 Stage 2) |
| Never owns a `wgpu::Device` | The render thread owns the device (map §2 threading row, §2 threading table) |
| Edges | `greencam-plugin` → `greencam-core` and nothing else (AM-4/AM-5): the `DrawCommand`, `ParamBlock`, `ParamWrite` and `CommandBatch` records it emits are **defined in `greencam-core`** as plain `#[repr(C)]`, so no `greencam-gpu` edge is needed; `greencam-ui` → `greencam-plugin` for parameter UI data |
| Budget share | §5 row "Wasm `update()` (All Active Plugins)" = **0.5 ms**; shader passes are charged to the §5 compositing row (1.5–2.5 ms), **not** to the control row |

| Boundary | Type | Direction | Grounding |
| :--- | :--- | :--- | :--- |
| Consumes | `FrameLayout` (geometry only, never pixels) | core → plugin | map §2 FROZEN |
| Consumes | capability subscription + landmark buffer (1D outputs) | host → plugin `update()` args | §3 Stage 3, §3 Stage 2 |
| Consumes | `DrawCommand`, `ParamBlock`, `ParamWrite`, `CommandBatch` (plain `#[repr(C)]` records) | core → plugin (AM-4) | AM-4 |
| Exposes | `PluginManifest`, `ParamBlock`, parameter schema for the inspector | plugin → ui | §3 Stage 3, §4 Dynamic Inspector |
| Exposes | `CommandBatch { param_writes: [ParamWrite; 8], commands: [DrawCommand; 16] }` per plugin per frame; the **render thread** consumes it and writes the uniforms | plugin → host adapter → render thread | §3 Stage 3, map §2 (AM-4) |
| Exposes | `PluginState` list (plugin health for the UI) | plugin → ui | §4 I/O Bar, this doc §7 |

The control plane raises no sink state: `SinkKind`/`SinkState` (7-name enum, AM-2/AM-9) belong to `01`/`05`.

## 2. `PluginManifest`

Package format (FROZEN, §3 Stage 3): a **`.gcplug`** package (folder or zip) whose metadata file is **`manifest.toml`** — TOML. Layout: `manifest.toml`, `plugin.wasm`, `shaders/*.wgsl`, `assets/`. Key set `id`, `version`, `params[]`, `requires[]`, `shaders[]` is FROZEN (map §2); AM-4 adds `api_version` (an `api_version` mismatch is `Rejected(api_version)`, no conversion), the per-plugin resource ceilings, and the trust rule (v2.0 enforces no plugin signatures).

| Field | Type | Validation rule | Versioned |
| :--- | :--- | :--- | :--- |
| `id` | string | `[a-z0-9_.-]{1,64}`, unique per loaded set, matches the package directory name | yes |
| `version` | string | plugin's own SemVer; free-form, display-only | yes |
| `api_version` | u32 | host ABI version the plugin was built against; accepted range `== HOST_API_VERSION`, else refuse load | yes |
| `params` | array of param descriptors (§4) | 1..=64 entries; unique names; each has `kind`, `index`, `default`, `min`/`max` for numeric kinds | yes |
| `shaders` | array of `{ name, path, entry }` | path must stay inside the package; 0..=16 entries; every file passes the loop lint (§7, §8.2.6) | yes |
| `requires` | array of capability names | each must resolve in the capability registry (slice B) before the plugin loads | yes |
| `limits` | struct (§6) | each field ≤ host ceiling; absent = host default | yes |
| `trusted` | bool | `true` only if the package signature verifies against the trust root (OPEN-7) | yes |
| `assets` | array of `{ name, kind }` | PNG/GIF/LUT paths inside the package; 0..=64 entries; decoded off the hot thread (§3 Stage 4) | yes |

`manifest.toml` parse failure, unknown key, or out-of-range field = the package is **not listed** (no `PipelineError`: nothing entered the pipeline).

## 3. Lifecycle

| Step | What happens | Failure outcome (AM-3 names) |
| :--- | :--- | :--- |
| discover | scan plugin dirs, open `manifest.toml`, set `trusted` from the local trust flag — v2.0 enforces **no** plugin signatures: installing is the user's act (AM-4) | package not listed; `PluginState::Rejected(reason)`; no `PipelineError` |
| validate — manifest | schema + `api_version` range + `requires` resolvable | `PipelineError::ProviderUnavailable` (provider cannot be made available); plugin not loaded |
| validate — ABI size asserts | compile-time `size_of` checks of every `#[repr(C)]` ABI struct at load (AGENTS.md) | `PipelineError::ProviderUnavailable`; plugin not loaded |
| validate — shader lint | `naga` parse + loop lint at load, never on the hot thread (§3 Stage 3, §7, §8.2.6) | unbounded `loop`/`while` → `PipelineError::ShaderRejected`; whole plugin refused |
| load | build wasmtime `Store` with fuel + epoch + memory ceiling; instantiate; compile WGSL; pre-size uniform buffers and command slots (§4, §5). AM-7: the plugin host is the **wasmtime 36.0.24** pin (MSRV 1.86, Apache-2.0 WITH LLVM-exception) — latest stable 51.0.1 needs Rust 1.97, so the pin is load-bearing for the 1.88 crate gate; the pin is recorded at M4 and the ladder re-checked at M0 | engine/fuel setup or WGSL compile failure → `PipelineError::ProviderUnavailable` / `PipelineError::ShaderRejected` |
| `update()` per frame | params + landmarks in, **uniform bytes out** in v2.0 (AM-20; draw commands are the post-1.0 appendix) (§4, §5) | fuel exhausted, epoch deadline, panic, malformed output → `PipelineError::PluginTrapped` |
| unload | drop store, release shader modules, uniform slots, texture handles | none named; a store that will not drop → `PluginTrapped` counter, forced unload |

`PipelineError` vocabulary (AM-3 + AM-6, closed by AM-18 with **exactly one** added variant): `ModelLoadFailed`, `ModelRunFailed(EpName)` (AM-18, raised by `greencam-ai`), `ShaderRejected`, `PluginTrapped`, `ProviderUnavailable`, `AssetBudgetExceeded`. The canonical list is `00` §2, which this doc follows. `ModelLoadFailed` is never raised by `greencam-plugin` — it is the inference plane's load failure (slice B). Policy denial is not a `PipelineError`: it is `PermissionDenied` with a `denied_by` detail whose value is exactly one of `policy` | `tcc` | `consent` | `portal` (AM-2, §9.5 named-state rule).

## 4. Parameter plane

`ParamBlock` layout rules (AGENTS.md plugin ABI rule; map §2 `UniformHeader` sketch):

| Rule | Detail |
| :--- | :--- |
| Fixed size | every `ParamBlock`/uniform struct has a compile-time `size_of` assert executed at load; size is part of the ABI |
| `#[repr(C)]` only | plain layouts; no `#[repr(Rust)]`, no unions, no `repr(align)` tricks |
| No pointers | no `*const`, no `&[T]`, no `String`, no `Vec`, no `Box` in any crossed struct |
| Enums | `#[repr(C, i32)]`-style discriminants only; nothing wider than `i32`; `bool` is `u32` on the wire |
| Byte order | little-endian, native for the target set (map §3 targets); no packing padding beyond `repr(C)` rules |
| Version field | first field is `abi_version: u16` (+ `magic: u32`, `kind`, `byte_len: u32` per the map §2 header, 12 bytes) |
| No allocation | block sizes fixed at load; per-frame writes reuse them (AGENTS.md: nothing allocates in the render loop) |

Parameter schema exposed to the UI (`plugin → ui`, §4 Dynamic Inspector; kinds from §3 Stage 3 "sliders, color pickers, toggles" + §4 "dropdowns"):

| Kind | Wire type | UI widget | Constraint |
| :--- | :--- | :--- | :--- |
| `slider` | `f32` | slider | `min <= value <= max` from the manifest descriptor |
| `toggle` | `u32` (0/1) | checkbox | non-boolean wire value → clamped to 0/1 |
| `choice` | `i32` | dropdown | `0 <= index < options.len()` |
| `color` | `[f32; 4]` | colour picker | each channel `0.0..=1.0` |
| `vec2` | `[f32; 2]` | 2D pad | bounds from the manifest descriptor |
| compound (example only) | `MatteEdge { feather_px: 0..=32, threshold: 0.0..=1.0 }` | two widgets | semantics owned by the render-plane spec (`04`); referenced here as an example, not defined |

Per-frame parameter update path (no allocation in the render loop):

1. UI mutates a parameter value on the UI thread; the host writes it into the plugin's **pre-sized `ParamBlock` slot** (double-buffered, index parity per frame).
2. At the frame boundary the host copies the block into the plugin's pre-allocated Wasm staging buffer (fixed offset per plugin, sized at load) — copy, never a fresh allocation.
3. `update(dt, ui_params, ai_landmarks)` returns uniform bytes; the host validates `magic`/`abi_version`/`byte_len` **against `GpuLimits.max_uniform_bytes` = 65,536 B per plugin per frame (AM-27: an over-run drops the write and counts `PluginTrapped`++, the same shape as the post-1.0 command validation)** and writes them into the render plane's **pre-sized uniform buffer ring** (`Queue::write_buffer`, §8.2.1).
4. Unknown param index, out-of-range value, or bad header → the parameter write is dropped, the previous block is reused, and the `PluginTrapped` counter increments.
5. Landmark input is the 1D capability output only (§3 Stage 2); no mask pixels cross the boundary.

## 5. Command plane

`DrawCommand` (AM-4 vocabulary, FROZEN field list; the record is **defined in `greencam-core`** as plain `#[repr(C)]` — map §2 marks it FROZEN by AM-4, so the joint OPEN-1 negotiation is closed; `greencam-gpu` only RESOLVES the opaque `u32` handles. The per-frame plugin return is `CommandBatch { param_writes: [ParamWrite; 8], commands: [DrawCommand; 16] }`, capacity checked against device limits at load, zero allocation per frame):

| Field | Wire type | Allowed values | Resolved by |
| :--- | :--- | :--- | :--- |
| `layer_id` | `u32` | `0..=31`; must be a layer the plugin owns in the current `RenderPlan` | host adapter (control plane) |
| `texture` | opaque `u32` handle | `0` = invalid; nonzero handle issued by the gpu texture manager at load/asset-register time only | `greencam-gpu` texture manager, at submission |
| `blend_op` | `#[repr(C)] i32` enum | `SrcOver`, `Replace`, `Multiply`, `Screen`, `Add` (variant set OPEN with slice D) | host adapter validates the discriminant |
| `rect` | `[f32; 4]` (x, y, w, h) | normalized frame space: `0.0..=1.0`, `w > 0`, `h > 0`, `x + w <= 1.0`, `y + h <= 1.0` | host adapter validates; gpu rasterizes |
| `param_index` | `u16` | `0..=63`, must exist in the plugin's manifest `params[]` | host adapter |

Command validation before submission (FROZEN rule): the host adapter validates every command in the batch. Unknown/zero texture handle, out-of-range `rect`, out-of-range `param_index`, unowned `layer_id`, out-of-range `blend_op`, batch larger than `limits.max_draw_commands` → **the command is dropped and the plugin's `PluginTrapped` counter increments**; valid commands in the same batch still submit, and the frame keeps rendering. Validation is O(n) over a batch with a fixed cap, on the control thread, so the render thread never validates.

## 6. Trust model

| Element | Rule |
| :--- | :--- |
| Trusted flag | manifest `trusted` is derived, not asserted: it is `true` only when the `.gcplug` signature verifies against the trust root (format OPEN-7); unsigned → `trusted = false` |
| Untrusted shader policy | untrusted plugins: shaders must pass the loop lint (§8.2.6) and every loop must carry a static trip count; a shader needing an unprovable bound is refused with `PipelineError::ShaderRejected` and the plugin becomes `PluginState::Rejected(shader_lint)` — the local trust flag that gates untrusted WGSL is AM-4. `denied_by` is **not** used for shader policy: AM-2 reserves it for the four OS-policy values |
| Trusted shader policy | loop lint still applies to all plugins (§7); the trust flag buys the **wider** resource ceilings below, never a lint exemption |
| Policy denial shape | OS policy denial arrives as `PermissionDenied` with a `denied_by` detail that is exactly one of `policy` \| `tcc` \| `consent` \| `portal` (AM-2); the UI shows it with remediation. A package/trust refusal is a plugin state (`Disabled` / `Rejected(reason)`), never a fifth `denied_by` value and never a sink state |

| Limit (manifest `limits`, host ceiling) | Trusted default | Untrusted ceiling | Notes |
| :--- | :--- | :--- | :--- |
| fuel per `update()` | 500 000 | 150 000 | fuel accounting on the engine (§3 Stage 3) |
| epoch deadline | 1.0 ms wall per `update()` | 0.5 ms | epoch ticker enforces; overrun = kill (§8) |
| per-plugin linear memory | 8 MiB | 2 MiB | store memory ceiling at store build (§3 Stage 3) |
| draw commands per frame | 16 | 8 | validated in §5; AM-4 fixes `CommandBatch.commands` at **16** per plugin, so the device total is 128 = 8 plugins × 16 |
| shader passes per plugin | 4 | 2 | charged to the §5 compositing row |
| module cache size | 64 modules, LRU | shared with trusted | compiled modules are reused across frames; compiled off the hot thread (§3 Stage 3) |
| assets per plugin | 64, 32 MiB decoded total | 16 | decode on the asset worker thread (§3 Stage 4) |

A plugin may **not**: run ML (host owns inference, §3 Stage 2); do file or network I/O in `update()` (the host imports no filesystem/socket/network functions — only time and the parameter/landmark buffers); read frame pixels (§3 Stage 2, AGENTS.md: plugins never touch raw frame memory); spawn threads (single-threaded store, no Wasm threads feature, no `std::thread` in the plugin layer); allocate GPU resources (handles are issued at load by the gpu texture manager).

## 7. Isolation guarantees

| Guarantee | Mechanism | Grounding |
| :--- | :--- | :--- |
| No panic crosses the FFI | `catch_unwind` at every `extern "C"` entry; the boundary returns a named error, never a panic | AGENTS.md, §8.2.7 |
| Time bounded | fuel consumed per `update()` + epoch deadline enforced by the host ticker | §3 Stage 3 |
| Space bounded | per-plugin linear-memory ceiling; the v2.0 uniform-output ceiling `max_uniform_bytes` 65,536 B per plugin per frame (AM-27, §5); command/uniform batch caps move with the post-1.0 machinery (AM-20) | §3 Stage 3 |
| Plugin crash = plugin removed | trapped, fuel-exhausted, epoch-overrun, or panicking plugin is dropped from the layer stack; **the frame keeps rendering** with the remaining layers, no restart, no device reset from the control plane | §3 Stage 3, §7 |
| Loop-free shaders | lint at load rejects unbounded `loop`/`while` → `ShaderRejected` | §7, §8.2.6 |
| Recovery is render-side | device-lost recovery is the render plane's (`set_device_lost_callback`), not the plugin's | §7, slice D |

`PluginState` shown to the UI — **FROZEN by AM-4, exactly four names**: `Enabled`, `Disabled`, `Trapped`, `Rejected(reason)`. An `api_version` mismatch is `Rejected(api_version)` with no conversion (OPEN-9 is closed by that rule). `Disabled` covers a user toggle and a policy/trust refusal; `Trapped` carries the trap counter as the `reason`. Transitions are host-side only; the UI reads the list, it never drives the lifecycle.

## 8. Budget

| Row | Target (median) | p95 | Source |
| :--- | :--- | :--- | :--- |
| Wasm `update()` — all active plugins | ≤ **0.5 ms** at 8 active plugins | reported, not re-baselined | §5 row; gate defined at `06-roadmap.md` M4 |
| One plugin's `update()` | ≤ 0.0625 ms (0.5 ms / 8) | reported | derived from the §5 row, reporting only |
| Shader passes of plugins | charged to the compositing row (1.5–2.5 ms) | reported | §5 compositing row (AM-11: the gate lives in `06-roadmap.md`) |
| Command validation + uniform write | inside the control row's 0.5 ms | reported | this doc §5 |
| CPU-fallback **control share** | ≤ **2 ms** (AM-4) | reported | AM-4; the CPU frame target and its stage gates are gate rows in `06-roadmap.md` — this doc states no threshold and never quotes 16.67 ms for CPU |

Measurement method (AGENTS.md): `cargo bench` (criterion, `crates/greencam-plugin/benches/`) for the `update()` row, plus per-stage frame-time histograms capture → inference → **control** → compositing → output, reporting **median and p95**; a zero per-frame allocation counter on the mock loop (`06-roadmap.md` M0/M4). Baselines are recorded; a stage over its §5 budget is a design-doc change with a written number, never a quiet re-baseline.

Overrun path: epoch deadline fires → ticker kills the store → plugin removed → `PluginTrapped` counter increments → diagnostics line names `PluginTrapped(plugin_id, epoch_deadline)` plus the last measured `update()` median/p95. The frame is not lost, the pipeline does not restart, and the budget is not re-baselined (AGENTS.md).

## 9. Filter, effect, sticker — one vocabulary

| Row | Filter | Effect | Sticker |
| :--- | :--- | :--- | :--- |
| kind | chained colour/geometry pass | time-driven multi-pass transform | alpha-blended asset quad(s) |
| params | manifest `params[]` (e.g. compound `MatteEdge`, §4 example owned by slice D) | manifest `params[]` + `dt` from `update()` | manifest `params[]`: anchor id, rect, scale, opacity |
| shader passes | 1 declared in `shaders[]` | 1..`limits.max_shader_passes` declared in `shaders[]` | 0 (built-in quad blit) or 1 declared pass |
| commands | 1 `DrawCommand` (`SrcOver`/`Replace`) | N commands, ≤ `max_draw_commands` (post-1.0 machinery, AM-20) | 1..N commands with asset handle + `rect` + `SrcOver`; **in v2.0 sticker/overlay geometry arrives through `PipelineConfig`, not through this row (AM-20)** |
| lands in | §5 compositing row | §5 compositing row | §5 compositing row |

No per-kind mechanism: v2.0 is `params in → uniform bytes out` (AM-20); `DrawCommand` emission is the post-1.0 appendix (§4, §5); asset handles come from the gpu texture manager (PNG uploaded once, GIF as a 2D array with a delay table, §3 Stage 4, §8.1), and the host picks the active slice — plugins never decode.

## 10. Test plan

| Test | Kind | Pass condition |
| :--- | :--- | :--- |
| mock wasm plugin (fixture blur) | unit, headless | `init()` + 300 `update()` calls on mock frames produce valid uniform bytes and ≥ 1 validated command; zero per-frame allocation growth |
| ABI size asserts | compile-time (`const _: () = assert!(size_of…)` at load) + a compile-fail fixture | size assert fires and load is refused with `ProviderUnavailable` |
| fuel exhaustion | unit, spinning fixture plugin | fuel runs out → `PluginTrapped`, plugin removed, mock loop keeps rendering the remaining layers |
| epoch deadline | unit, sleeping/busy-wait fixture | ticker kills the store within 1 frame; diagnostics names `epoch_deadline` |
| shader lint rejection | unit, fixtures with unbounded `loop` and `while true` | `PipelineError::ShaderRejected` at load, nothing compiled, hot thread untouched |
| command validation | unit | zero handle, out-of-range `rect`, out-of-range `param_index`, oversized batch → commands dropped + `PluginTrapped` counter, valid commands in the same batch survive |
| manifest/ABI version gate | unit | `api_version` outside the accepted range → plugin not loaded |
| untrusted shader policy | unit | untrusted package (local trust flag off, AM-4) + unprovable loop bound → `PipelineError::ShaderRejected` + `PluginState::Rejected(shader_lint)` |
| GPU-dependent shader compile + render | `#[ignore]` | comment carries the setup command: `sudo apt install mesa-vulkan-drivers` (llvmpipe) or a hardware Vulkan/Metal adapter; run `cargo test -p greencam-plugin -- --ignored` |

Mock frames come from `MockCapture` (map §3), so every row above the last runs on any OS without hardware (AGENTS.md, map §3).

## 11. Open challenges — reconciled with design doc §10 (AM-1 … AM-12)

| ID | Challenge | Owner |
| :--- | :--- | :--- |
| OPEN-1 | uniforms vs draw commands: §3 Stage 3 says `update() -> UniformBytes`, the design stack index (`docs/design/README.md`) describes plugins as emitting draw commands (map C8) | this slice + `04` (joint) — **resolved by AM-4**: `CommandBatch { param_writes: [ParamWrite; 8], commands: [DrawCommand; 16] }`, records in `greencam-core`, render thread writes the uniforms |
| OPEN-2 | plugin → gpu edge needed for `DrawCommand` types | map §3 (lead) — **resolved by AM-4/AM-5**: the records are defined in `greencam-core`, so `greencam-plugin → greencam-core` is its only crate edge; map §3 records the prohibition |
| OPEN-3 | per-frame Wasm → uniform serialization cost at 60 Hz across 8 plugins is unmeasured (§8.3); the 0.5 ms row is unvalidated | **open, owned by M4** measurement |
| OPEN-4 | shader lint is static; a hostile shader can still cost a device reset and recovery drops frames (§8.3, §8.2.6) | **open, owned by M3** (`04` device-lost recovery) |
| OPEN-5 | the CPU-fallback path had no §5 budget row (map C3) | design doc §5 — the **CPU-fallback budget** rows: **resolved** — §5 carries the 2/35/2/5/2 allocation and the 50 ms/frame target, AM-4 sets the CPU control share ≤ 2 ms, and the CPU frame gates are rows in `06-roadmap.md` |
| OPEN-6 | `PluginState` variant names and the `denied_by` detail field are this slice's proposal | `05-ui-and-virtual-camera.md` — **resolved by AM-4** (and AM-2 for `denied_by`): `PluginState` = `Enabled`, `Disabled`, `Trapped`, `Rejected(reason)`; `denied_by` = `policy` \| `tcc` \| `consent` \| `portal` |
| OPEN-7 | `.gcplug` signature format and trust root (key, packaging, revocation) are undefined | **open, post-1.0** — AM-4: v2.0 enforces no plugin signatures; installing is the user's act, the local trust flag gates untrusted WGSL |
| OPEN-8 | per-plugin uniform block size and ring depth depend on the device's limits; no measured number yet | **open, owned by M4** measurement with `04` (the `GpuLimits` ceilings are pending M3) |
| OPEN-9 | `ParamBlock` migration policy when `api_version` bumps (reject, convert, or dual-read) | this slice — **resolved by AM-4**: an `api_version` mismatch is `Rejected(api_version)` with no conversion |
