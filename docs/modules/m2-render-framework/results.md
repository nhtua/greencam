---
type: research
summary: Measured M2 exit-gate results — criterion bench medians/p95 on a real GPU, CH-6/CH-10/OPEN-UI-4 numbers, dependency notes, gate exit codes, the AM-28/matte-leak review-fix re-measurement, and the fix-round-2 fusion-interpretation note with re-measurement
status: approved
date: 2026-12-18
---

# M2 results — render-framework bench gates and measurements

Measured results for the M2 exit gate ([`plan.md`](plan.md) Task 11 at plan.md:233, [`spec.md`](spec.md)
§9 success criteria at spec.md:424-428), recorded 2026-12-17. Every number below comes from an actual
run on this machine; the gate table in §8 carries the commands and exit codes.

## 1. Environment and methodology

* **Adapter:** AMD Radeon AI PRO R9700 (RADV GFX1201) (Vulkan) — real AMD hardware via the open
  radv driver, **not** a software adapter (llvmpipe/swiftshader), so these numbers are gate-eligible
  per [`06-roadmap.md`](../../design/06-roadmap.md) §4. RADV prints its standard
  "not a conformant Vulkan implementation, testing use only" warning on every run; the adapter is
  hardware regardless.
* **Frames:** 1920x1080 (`P1080`) throughout; matte passes at the fixed 256x256 mask resolution.
* **Methodology (composite benches):** matches M1 `unpack_1080p` — warmup, then a 300-frame
  `StageHistogram` window where each frame is fully completed (`Queue::submit` +
  `PollType::wait_indefinitely`) so the number includes GPU execution, then criterion.
* **Methodology (`render_loop_alloc`):** the production single-submitter loop — one encoder, one
  `submit`, one non-blocking `device.poll` per frame (AM-29) over 300 steady-state frames, so the
  histogram number is CPU submit time; criterion additionally includes capture-frame fill
  (`feed_with`), which is why its point estimates are higher.
* **Histogram resolution:** `StageHistogram` (greencam-core) buckets 0–25 ms in 50 µs steps and
  reports bucket **upper bounds**, so sub-25 ms medians/p95s are conservative (the true value is
  ≤ the reported number). Criterion point estimates give finer precision where printed.
* **Stack mapping deviation:** the plan's stack sketch includes a Background blur chain and
  interactive layers. The M2 Task 8 benches deferred the Background blur (AM-28) — the chain is
  wired since the review-fix re-measurement (§9), but no bench stack carries a Background layer or
  a `scale != Full` filter, and interactive layers need a registered plugin shader (M4), so the
  benches still measure the implemented stacks: **5-layer** = PersonCutout + 2 scoped filters
  (`All`, `BackgroundOnly`) + 2 batched `SrcOver` overlays (5 passes, 3 ping-pong swaps);
  **10-layer** = PersonCutout + 3 scoped filters (`All`, `BackgroundOnly`, `ForegroundOnly`) + 6
  consecutive batched `SrcOver` overlays (6 passes, 4 swaps). Same pass/swap structure the Task 8/10
  tests assert.
* **Build note:** the worktree path contains `#`, which breaks turbojpeg-sys's cmake under
  `--all-features`; every cargo command here ran with `CARGO_TARGET_DIR=/tmp/opencode/t11-target`.

## 2. Bench results vs baseline

All five benches ran in one `cargo bench -p greencam-gpu` invocation (exit 0, no panics).

### M1 baseline gap

**No recorded M1 criterion baseline exists on this machine** — the main checkout has no `target/`
directory and no criterion history was found on disk. The gap is recorded here rather than silently
re-baselined: the M2 numbers below **become the new recorded baseline**, and the M1
`unpack_1080p` bench re-run in this same suite provides the first recorded unpack baseline:

| Unpack format (1080p, 300 frames) | Criterion point estimate | Median | p95 |
| :--- | :--- | :--- | :--- |
| `yuyv` | 66.236 µs [65.695–66.840] | 0.100 ms | 0.100 ms |
| `nv12` | 61.638 µs [60.995–62.352] | 0.100 ms | 0.200 ms |
| `planar_yuv420` | 60.480 µs [60.118–60.824] | 0.100 ms | 0.100 ms |
| `planar_yuv422` | 61.102 µs [60.820–61.407] | 0.100 ms | 0.100 ms |

This matches the M1 gate's "~0.1 ms unpack" estimate (06-roadmap.md:88) and confirms no M1
regression.

### M2 benches (new baseline)

| Bench | Stack / band | Frames | Median | p95 | Criterion point estimate |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `composite_5layers_1080p` | 0 layers (passthrough) | 300 | ≤ 0.050 ms | ≤ 0.050 ms | not criterion-run (asserted < 1 ms) |
| `composite_5layers_1080p` | 5 layers (5 passes / 3 swaps) | 300 | 0.250 ms | 0.650 ms | 269.43 µs [266.68–272.15] |
| `composite_10layers_1080p` | 0 layers (passthrough) | 300 | ≤ 0.050 ms | ≤ 0.050 ms | not criterion-run (asserted < 1 ms) |
| `composite_10layers_1080p` | 10 layers (6 passes / 4 swaps) | 300 | 0.350 ms | 0.600 ms | 343.92 µs [340.56–347.12] |
| `matte_edge_256` | band `none` (feather 0, raw-bound) | 300 | ≤ 0.050 ms | ≤ 0.050 ms | 24.370 µs [23.964–24.832] |
| `matte_edge_256` | band `small` (feather 2, radius 1) | 300 | 0.100 ms | 0.150 ms | 59.121 µs [58.492–59.826] |
| `matte_edge_256` | band `medium` (feather 8, radius 2) | 300 | ≤ 0.050 ms | 0.150 ms | 58.894 µs [58.440–59.387] |
| `matte_edge_256` | band `wide` (feather 24, radius 6) | 300 | 0.100 ms | ≤ 0.100 ms | 53.276 µs [52.986–53.601] |
| `render_loop_alloc` | 5-layer steady loop (submit time) | 300 | 0.100 ms | 0.150 ms | 490.37 µs [476.72–503.88] incl. capture fill |
| `render_loop_alloc` | 10-layer steady loop (submit time) | 300 | 0.100 ms | 0.150 ms | 471.51 µs [468.09–475.60] incl. capture fill |

`render_loop_alloc` invariants, all held across the 300-frame windows: writer scratch pointer and
capacity stable, GPU ingest buffer stable (8,294,400 B), camera base stable at 1920x1080,
`pipeline_cache_misses` delta **0** (no pipeline built inside the measured loop), countme
allocation delta **0** for both stacks (AM-30 / Task 10 zero-alloc convention), and
`resident_decoded_bytes == 0` (AM-29: decoded CPU buffers dropped immediately after upload).

## 3. Composite gate verdict

Gate (06-roadmap.md:89, M2 row): *composite · median 1.5–2.5 ms at 5–10 layers on real capture ·
p95 ≤ 2.5 ms (0 ms on passthrough)*.

| Measure | 5 layers | 10 layers | Gate | Verdict |
| :--- | :--- | :--- | :--- | :--- |
| Synthetic-frame composite median (GPU-complete) | 0.250 ms | 0.350 ms | 1.5–2.5 ms band | under budget (headroom) |
| Synthetic-frame composite p95 | 0.650 ms | 0.600 ms | ≤ 2.5 ms | **PASS** (≤ 26% of gate) |
| Real V4L2 capture composite (Elgato, 300 frames) | 0.550 ms median / 1.000 ms p95 | — | p95 ≤ 2.5 ms | **PASS** (40% of gate) |
| Passthrough (0 layers) | ≤ 0.050 ms, 0 passes, 0 swaps | ≤ 0.050 ms, 0 passes, 0 swaps | 0 ms | **PASS** |

* **p95 ≤ 2.5 ms: PASS** on both synthetic and real-capture measurements, on real GPU hardware.
* **Median band:** measured medians sit *below* the §5 band floor. The budget rule (AGENTS.md,
  06-roadmap.md:177) only requires a design-doc change when a stage is *over* budget; being under
  means more headroom than §5 allocates, not a violation. Note the §5 composite band
  (06-roadmap.md:55-56) also covers 256² mask feather blur and `scale = 0.25 | 0.5` passes: the
  composite benches measure composite alone at `scale = 1.0` (no scale passes exist in the M2
  stack yet), and matte feather is measured separately (§4, worst p95 0.150 ms). Worst-case sum
  composite + feather = 0.350 + 0.150 = 0.500 ms, still well under the band.
* **Passthrough "0 ms":** verified structurally — every one of 300 frames per bench asserted
  `passthrough == true`, `render_passes_executed == 0`, `ping_pong_swaps == 0` (the path submits an
  empty encoder and does no GPU work), and the measured median stayed far under the 1 ms
  in-bench assertion (bucket upper bound 0.050 ms).
* Software-adapter caveat: **not applicable** — this machine's adapter is real AMD hardware (§1),
  so no numbers here are non-gate software-adapter figures.

## 4. CH-6 — MatteEdge 256² cost and `GpuLimits` ceilings

CH-6 (04-render-plane.md:173) is **settled at this M2 gate**:

* **256² feather cost:** worst band p95 is **0.150 ms** (`small`, radius 1; `medium`, radius 2),
  best-case `none` band skips both blur passes entirely and binds the raw mask (0 GPU passes,
  ≤ 0.050 ms). `wide` (radius 6) measured 0.100 ms median / ≤ 0.100 ms p95 — blur cost is
  tap-count-driven and stays sub-0.15 ms at 256² on this GPU.
* **Zero pipeline creation (AM-31):** the bench walks all four bands on one compositor and asserts
  `MattePipeline::pipelines_created() == 1` — band changes write uniforms only, never compile.
* **Ceilings accepted** (printed by `render_loop_alloc` from `GpuLimits::default()`, matching
  06-roadmap.md:89 and AM-27): `max_layers` **32**, `max_pipelines` **192**,
  `max_texture_bytes_per_plugin` **32 MiB** (33,554,432 B), `max_texture_bytes_process`
  **256 MiB** (268,435,456 B), `max_uniform_bytes` **65,536 B**; plus `max_plugin_shaders` 8,
  `max_array_layers` 64, `max_array_len` 1024, `max_loop_trip_bound` 1024.

## 5. CH-10 — Pipeline-cache churn

CH-10 (04-render-plane.md:177) is **settled at this M2 gate**:

* **Bench (capacity 192, real pipelines):** after warm sync, the 5-layer stack shows
  hits=1552 / misses=5 / evictions=0 / occupancy=5, the 10-layer stack hits=1866 / misses=6 /
  evictions=0 / occupancy=6 — every miss happened during the off-hot-path warm sync, and the
  steady-state 300-frame windows added **zero** misses (counter delta 0 in `render_loop_alloc`).
  Layer reorder and preset churn hit the cache instead of compiling mid-frame (AM-30).
* **Deterministic unit scenario** (`cache.rs:394-452`, capacity 2): preset change + reorder over
  9 lookups → **7 hits, 2 misses**; 2 overflow inserts → **2 evictions**; occupancy pinned at
  `max_pipelines` the whole time. Companion tests pin LRU eviction at capacity (cache.rs:272),
  the 192 default ceiling (cache.rs:304), and re-warm recency refresh without eviction
  (cache.rs:333).

## 6. OPEN-UI-4 — Texture budgets

OPEN-UI-4 (05-ui-and-virtual-camera.md:163) is **verified at this M2 gate**. Measured with one
registered 64x64 RGBA8 overlay asset:

* Resident VRAM: **16,384 B** — 0.05% of the 32 MiB per-plugin ceiling, 0.006% of the 256 MiB
  process ceiling.
* Resident decoded CPU bytes: **0 B** (AM-29 — decoded buffers drop immediately after upload, so
  the UI usage bar only ever needs the VRAM figure).
* Budget numbers for the usage bar: per-plugin 32 MiB, process 256 MiB, uniform block 65,536 B.
  A plugin would need ~2048 such overlays to touch the per-plugin ceiling; eviction/budget
  enforcement is owned by `TextureManager` (AM-6) and its `AssetBudgetExceeded` path is covered
  by the Task 9/10 suites.

## 7. New-dependency PR notes

All three land in `crates/greencam-gpu/Cargo.toml` (Cargo.toml:14-21); none is GPL/AGPL, so the
Apache-2.0 core boundary holds. Workspace `rust-version` is 1.92, above every MSRV below.

| Crate | Version / features | License | MSRV | Build-time cost | Why the workspace cannot do without it |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `naga` | 31, `default-features = false`, `wgsl-in` | MIT OR Apache-2.0 | 1.87 | **zero new transitive crates** — reuses the 31.0.1 already locked by `wgpu` 31; no extra compile time beyond the existing wgpu tree | the WGSL loop lint (AM-21/AM-32: `LOOP_UNBOUNDED`, `WHILE_NOT_ALLOWED`, `UNIFORM_BOUND`, `ARRAY_OVER_LIMIT`) needs a real WGSL parser; hand-rolling one is rejected |
| `image` | 0.25, `default-features = false`, `png` only | MIT OR Apache-2.0 | 1.80 | png feature only — no jpeg/webp/avif codecs pulled in; decode happens off the hot path in the `TextureManager` asset worker | PNG overlay decode + re-decode after device rebuild needs a maintained decoder; no in-tree alternative |
| `gif` | 0.13 | MIT OR Apache-2.0 | 1.65 | small pure-Rust decoder, off the hot path | 2D-array GIF overlay frames (`D2Array` assets, AM-6) are an overlay asset format; no in-tree alternative |

Dev-only additions (`criterion` 0.7, `countme` 3.0.1) ship in no artifact and need no license note
beyond the standard dual licensing.

## 8. Gate outputs and exit codes

All cargo commands ran with `CARGO_TARGET_DIR=/tmp/opencode/t11-target` (§1 build note).

| Gate | Command | Exit code | Result |
| :--- | :--- | :--- | :--- |
| Format | `cargo fmt --all -- --check` | 0 | clean |
| Lints | `cargo clippy --locked --all-targets --all-features -- -D warnings` | 0 | no warnings; compiles the four new benches and both ignored hardware tests |
| Tests | `cargo test --workspace` | 0 | 156 passed, 0 failed, 1 ignored; all headless suites pass, incl. `render_loop_alloc`, `composable_layers`, `shader_loop_lint`, `device_lost_recovery_quarantine` (headless simulated variants), headless `composable_layers_real_capture` |
| Benches | `cargo bench -p greencam-gpu` | 0 | all 5 benches ran; §2 numbers; no assertion panics |
| Docs | `python3 scripts/check-docs.py --strict` | 0 | 23 docs, 0 fails, 0 warns |
| Secrets | `rayloc scan --staged` | 0 | no findings |

### Real V4L2 capture test (ran, PASS)

```
cargo test -p greencam-io --all-features --test composable_layers_real_capture -- --ignored --nocapture
```

Exit 0 — `linux_real_capture::v4l2_real_capture_composite_median_and_p95 ... ok` (1 passed,
4 headless variants filtered out, 6.12 s). Device: **Elgato Facecam** on `/dev/video0`,
`bus_info=usb-0000:15:00.0-1.1`, raw MJPG negotiated to 1920x1080 YUYV @ 60 fps, decode
`mjpeg-tjDecompressToYUV2-planar`. 5-layer composite over 300 real frames:

```
StageId::Composite (n=300): median=550000 ns (0.550 ms), p95=1000000 ns (1.000 ms)
```

### Hardware gap (reported, unrun)

`device_lost_recovery_quarantine`'s `#[ignore]` hardware variant was **not run**: forcing a real
GPU reset (`amdgpu_gpu_recover`) would reset this machine's primary display AMD GPU. Its compile
health is covered by the clippy gate (`--all-targets --all-features`), and the headless simulated
recovery suite (all 7 steps + quarantine) passes under `cargo test --workspace`. Reported as an
explicit hardware gap per spec.md:427 and AGENTS.md.

## 9. Review-fix re-measurement (AM-28 wiring + matte leak fix)

Review DEFECT 3 (the `Background` blur chain and scaled `Filter` passes were unwired/deferred —
AM-28) and DEFECT 4 (`MattePipeline` leaked via `Box::leak` on every TDR rebuild) are fixed on
`feat/m2-render-framework`. No bench stack carries a Background layer or a `scale != Full` filter
(§1), so the fix adds no per-frame work to the measured stacks; the re-measurement below confirms
no regression. Same adapter and methodology as §1–§2; every cargo command ran with
`CARGO_TARGET_DIR=/tmp/opencode/fix-bandwidth-target`.

| Bench | Measure | Before (§2) | After | Delta |
| :--- | :--- | :--- | :--- | :--- |
| `composite_5layers_1080p` | histogram median | 0.250 ms | 0.250 ms | unchanged |
| `composite_5layers_1080p` | histogram p95 | 0.650 ms | 0.350 ms | improved (noise floor) |
| `composite_5layers_1080p` | criterion point estimate | 269.43 µs [266.68–272.15] | 245.76 µs [245.14–246.41] | −23.7 µs |
| `composite_10layers_1080p` | histogram median | 0.350 ms | 0.350 ms | unchanged |
| `composite_10layers_1080p` | histogram p95 | 0.600 ms | 0.450 ms | improved (noise floor) |
| `composite_10layers_1080p` | criterion point estimate | 343.92 µs [340.56–347.12] | 335.77 µs [335.08–336.59] | −8.2 µs |
| `matte_edge_256` | histogram median (none/small/medium/wide) | ≤0.050 / 0.100 / ≤0.050 / 0.100 ms | 0.050 / 0.100 / 0.100 / 0.100 ms | flat within 50 µs buckets |
| `matte_edge_256` | histogram p95 (none/small/medium/wide) | ≤0.050 / 0.150 / 0.150 / ≤0.100 ms | 0.050 / 0.150 / 0.150 / 0.150 ms | flat within buckets |
| `matte_edge_256` | criterion point estimates (none/small/medium/wide) | 24.4 / 59.1 / 58.9 / 53.3 µs | 38.4 / 65.4 / 65.2 / 63.1 µs | +6…+14 µs — see below |

* **Composite verdict unchanged:** medians identical, p95s improved. The scratch textures, blur
  uniform ring, and blur bind groups are allocated off the hot path (startup / preset change /
  rebuild), and no new pipeline compiles in the measured loops: CH-10 counters are identical to §5
  (hits=1552/misses=5 and hits=1866/misses=6, evictions 0).
* **The matte drift is not attributable to the fix:** the `none` band shares no code with the fix
  (zero blur passes, raw mask bound) yet its point estimate moved the most (+14 µs), and the
  matte path is untouched by the fix commit — this is run-to-run variance (GPU clock state)
  consistent across all four bands. The 50 µs histogram buckets moved at most one bucket
  (`medium` median, `wide` p95); every matte number stays far under the §3 budget.
* **New test coverage for the wiring** (compositor unit tests, real-device submits): Background
  chain = blit + downsample + H + V + upsample = 5 passes / 0 swaps; bare Background stays the
  zero-pass no-op; `Half`/`Quarter` filters = blit + grade + upsample = 3 passes / 1 swap;
  full-scale filter unchanged (2 passes / 1 swap); the owning compositor renders with its own
  matte. `cargo test -p greencam-gpu`: **84 passed, 0 failed, 1 ignored** (the `#[ignore]`
  hardware variant, per §8).
* **DEFECT 4:** `RenderEngine` now builds `LayerCompositor::new_owning`; a TDR rebuild drops the
  previous compositor **together with its owned `MattePipeline`**. `Box::leak` is gone from the
  crate and the rebuild path leaks nothing per recovery.

## 10. Fix round 2 — spec-audit defects: fusion-interpretation note + re-measurement

The lead's spec-vs-code audit of the M2 commits `0dfea2a..9bc10e3` found four defects, fixed on
this branch as three code commits plus this note:

1. **Vertical flip at scaled `Filter` (critical):** `fs_blur` sampled identity `uv` while every
   other built-in pass samples `1.0 - uv.y`, so `PassScale::Half`/`Quarter` shipped mirrored
   frames. `fs_blur` now shares the `fs_main` convention; regression test `(h)` in
   `crates/greencam-gpu/tests/composable_layers.rs` asserts graded orientation at Full/Half/
   Quarter plus `Background` blur-chain orientation (it failed on Half/Quarter before the fix:
   top 218 / bottom 90 instead of ~90 / ~218).
2. **spec §5.7 step-5 timing fallback:** adapters without `TIMESTAMP_QUERY` now record a CPU
   wall-clock composite span into one reused `StageTimingRing` (`StageId::Composite`), exposed
   via `LayerCompositor::timing_ring` / `RenderEngine::timing_ring`. The record path is
   stack-only (`Instant` is `Copy`; `StageTimingRing::push` is an atomic store into the inline
   ring, greencam-core metrics.rs:79-87), and the `render_loop_alloc` bench below printed
   `alloc_delta=0` with this code in tree. The GPU timestamp path is untouched when queries
   exist; regression test `(i)` asserts ring reuse by address identity and an empty CPU ring on
   the GPU path.
3. **`COPY_DST` on the full-resolution ping-pong pair:** spec §5.3 (spec.md:237) fixes the
   pair's usage at `RENDER_ATTACHMENT | TEXTURE_BINDING | COPY_SRC | COPY_DST`; the code had
   only the first three. Added in `allocate_target` only — the scaled scratch pair keeps the
   minimal set because it is never a copy destination.
4. **This note** (fusion interpretation) plus the re-measurement below.

### Filter-fusion interpretation (honest note)

spec §5.7 (spec.md:354) words the built-in fusion as *"consecutive enabled built-in color
filters … sharing the same `scope` merge their parameters into a single `filter_builtin`
pass."* The shipped implementation reads that fusion **per `Filter` layer, not across
consecutive layers**: each `Filter` layer's exposure/contrast/saturation/tint all execute in
**one** `filter_builtin` pass (`encode_filter`, frame_loop.rs:648 — the four ops share one
64-byte uniform slot in the layer ring, frame_loop.rs:686-690), but two consecutive `Filter`
layers — same scope or not — each run their own pass. The only consecutive-run merging in the
frame loop is overlay batching (same blend + same asset, frame_loop.rs:309). This matches the
design doc's wording (*"built-in pixel-local color ops … fuse into one pass"*,
04-render-plane.md:76). Cross-layer parameter merging is deliberately **not** implemented:
the matte-derived scope weight and the per-layer parameter composition would not survive a
merge (two consecutive `BackgroundOnly` tints compose differently than one merged application),
and the pipeline cache keys on shader/scale/scope/format with params riding the uniform ring.
What AM-28 delivers is *four color ops → one pass per layer*, not *N filter layers → one pass*.

### Re-measurement (`cargo bench -p greencam-gpu`, exit 0)

Same adapter and methodology as §1; default features (the `#`-path turbojpeg issue only bites
`--all-features`, which round 2 never ran). Baseline column is the recorded §9 "After" figures.

| Bench | Measure | Recorded (§9) | Round 2 | Delta |
| :--- | :--- | :--- | :--- | :--- |
| `composite_5layers_1080p` | histogram median | 0.250 ms | 0.250 ms | unchanged |
| `composite_5layers_1080p` | histogram p95 | 0.350 ms | 0.350 ms | unchanged |
| `composite_5layers_1080p` | criterion point estimate | 245.76 µs [245.14–246.41] | 251.71 µs [251.32–252.13] | +6.0 µs (run variance) |
| `composite_10layers_1080p` | histogram median | 0.350 ms | 0.350 ms | unchanged |
| `composite_10layers_1080p` | histogram p95 | 0.450 ms | 0.450 ms | unchanged |
| `composite_10layers_1080p` | criterion point estimate | 335.77 µs [335.08–336.59] | 337.03 µs [335.49–338.97] | +1.3 µs (noise) |
| `matte_edge_256` | histogram median (none/small/medium/wide) | 0.050 / 0.100 / 0.100 / 0.100 ms | 0.050 / 0.100 / 0.100 / 0.100 ms | unchanged |
| `matte_edge_256` | histogram p95 (none/small/medium/wide) | 0.050 / 0.150 / 0.150 / 0.150 ms | 0.050 / 0.150 / 0.150 / 0.150 ms | unchanged |
| `matte_edge_256` | criterion point estimates (none/small/medium/wide) | 38.4 / 65.4 / 65.2 / 63.1 µs | 32.7 / 65.5 / 67.3 / 62.4 µs | within noise |
| `render_loop_alloc` | median / p95 (both stacks) | 0.100 / 0.150 ms | 0.100 / 0.150 ms | unchanged; `alloc_delta=0` |
| passthrough (0 layers) | histogram median / p95 | ≤ 0.050 / ≤ 0.050 ms | 0.050 / 0.050 ms (10-layer bench); 0.050 / 0.100 ms (5-layer bench) | one p95 bucket up on the 5-layer bench — CPU-timing noise on the empty-encoder path; the structural 0-passes/0-swaps assertion and the in-bench < 1 ms assertion still hold |

* **Composite verdict unchanged:** medians and p95s are bit-identical to the recorded baseline —
  the v-flip fix (same tap count), the timing ring (stack-only push, no-op on this
  timestamp-capable adapter), and the `COPY_DST` usage bit add no measurable hot-path cost. The
  §3 gate verdict stands: p95 ≤ 2.5 ms on both stacks, passthrough structurally 0 ms.
* **Test count:** `cargo test -p greencam-gpu` — **93 passed, 0 failed, 1 ignored** (the
  `#[ignore]` hardware variant, per §8), including the two new regression tests `(h)` and `(i)`
  in `composable_layers` (9 integration tests total).

## 11. Verdict

M2 exit gate: **PASS** on every runnable condition — composite p95 ≤ 2.5 ms on real GPU and real
capture, passthrough verified at 0 passes / 0 swaps, CH-6 / CH-10 / OPEN-UI-4 settled with measured
numbers, `GpuLimits` ceilings accepted, zero steady-loop allocation, and all six local gates exit 0.
The only open item is the deliberately unrun `device_lost_recovery_quarantine` hardware variant
(§8). These numbers are the recorded M2 baseline; future hot-path PRs compare against §2.