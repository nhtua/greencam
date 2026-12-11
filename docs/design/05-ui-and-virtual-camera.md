---
type: ui-ux
summary: Control surfaces, diagnostics, host-state UX, per-OS onboarding for the virtual camera
status: await-reviewing
date: 2026-12-11
---

# 05 — UI and virtual camera (`greencam-ui`)

Slice E. Owner: [`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) §4 (UI), §8.1 (egui/wgpu), §9.3 (outputs), §9.5 (host states). Contracts consumed: [`01-io-portability.md`](01-io-portability.md) §5–§6, [`03-control-plane.md`](03-control-plane.md) §2–§6, [`00-component-map.md`](00-component-map.md). Gates: [`../../AGENTS.md`](../../AGENTS.md).

## 1. Scope, owner crate, boundaries

| Item | Spec |
| :--- | :--- |
| Owner crate | `greencam-ui` — the desktop app binary that wires all crates (design §6) |
| Depends on | {`io`, `ai`, `plugin`, `gpu`} → `core`, one-way and acyclic (design §6, AM-5) |
| May | draw via the render plane's shared `wgpu::Device`; show the composited texture; publish immutable `PipelineConfig` snapshots; read diagnostics counters; drive sink/capture/plugin actions |
| May not | own a `wgpu::Device`/`Queue` (AM-1, §8.1); link an OS capture/sink framework or carry `#[cfg(target_os)]` (§9.6, AM-1); execute plugin code (host owns wasmtime, 03 §7); load models (slice B); touch raw frame memory (AGENTS.md ABI rule) |
| Budget note | UI cost = **UI-thread delta**, measured and reported separately. It is **not** part of the system gate (the §5 row, gated in `06-roadmap.md`, AM-11). Never quoted against 16.67 ms on CPU (§5) |

## 2. Rendering integration

| Rule | Spec |
| :--- | :--- |
| Shared device | The render plane owns `wgpu::Device` + `Queue`. The UI never calls `Device::new`; it receives the device + a texture-handle contract from `greencam-gpu` (AM-1) |
| Preview path | Composited texture → `egui` `TextureId::User` → `PaintCallback`; `egui_wgpu::Renderer::render` draws into the **caller-owned** render pass; `update_buffers()` is called first, pass is `forget_lifetime`'d. No copy, no IPC (design §8.1, §4 "no IPC serialization") |
| Zero copies | The preview widget never reads back pixels, never converts pixel formats, never scales on CPU; scaling is the compositor's shader work |
| Handle churn | `TextureId::User` ids are registered once per handle; on `GpuDeviceLost` the UI drops its user ids and re-registers when `gpu` publishes new handles — the window stays up (§9.5, §8.2.6) |
| Frame-rate policy | **Preview targets the pipeline cadence — capture arrival (AM-19) — capped at 60 fps, and sheds to 30 fps only while the system gate is exceeded; the pipeline never sheds** (AM-6, AM-19). Preview uses latest-frame-wins (drop, never queue). Preview cadence never throttles the pipeline. Shedding is reported in diagnostics; the gate is §5's `total active p95` system-gate row, whose number is recorded in `06-roadmap.md` (AM-11) |
| Thread rule | UI thread is **control-only**. No per-frame UI allocation; no UI work inside the render loop; **no blocking call from the render thread to the UI thread**, in either direction, ever |

## 3. Control surface

Every control writes the same way: mutate a UI-thread draft, then **commit → publish one immutable `PipelineConfig` snapshot**. The render thread reads snapshots (latest wins); it is never polled by, or awaited by, the UI.

| Control | Source of truth | Write path |
| :--- | :--- | :--- |
| Model picker (MODNet default, RVM user-loaded) | inference plane (slice B); GPL weights stay out-of-tree (AGENTS.md) | snapshot field `model_id`; RVM path picked via OS file picker, never bundled |
| Preset picker — frame size | `P360 P720 P1080` (AM-22: `P1440`/`P2160` are post-1.0); owns capture request + output format | snapshot `preset.size`; capture restarts on the io thread, UI keeps painting |
| Preset picker — model input | `M256 M512`; on the CPU path the preset is **clamped to `M256` by configuration** (design §8.2.10, AM-6) and the clamp is shown in diagnostics | snapshot `preset.model_input`; ratio lives in config, not code (§8.2.10). `PlanRejected` is a plan-build counter, **not** a preset mechanism (AM-6) |
| Sink picker | `SinkKind::Preview` / v4l2loopback / CMIO extension / MF virtual camera / NDI bridge (feature flag, `SinkKind::Bridge`, §9.4) | snapshot `sink`; Start/Stop is an io-thread action; **Preview is always selectable and is the degrade target on every OS** (01 §5) |
| Capture picker | device + resolution + FPS, from `Capture` enumeration (slice A) | snapshot `capture`; device-change → `DeviceLost` at the seam (§9.5) |
| Plugin list + enable/disable | control plane (`PluginState`: `Enabled`, `Disabled`, `Trapped`, `Rejected(reason)`, AM-4) | snapshot `plugins: {id: bool}`; `Trapped`/`Rejected` render as state text + counters, never as a modal |
| Parameter widgets from manifest schema | `manifest.toml` `params[]` (03 §2–§4): `slider`→slider, `toggle`→checkbox, `choice`→dropdown, `color`→colour picker, `vec2`→2D pad | snapshot `param_values[id][index]`; host writes the pre-sized `ParamBlock` slot (03 §4); out-of-range write is dropped by the host, widget snaps back to last valid |
| `MatteEdge` ranges | render plane (`04` owns semantics): `feather_px 0..=32`, `threshold 0.0..=1.0` (03 §4) | same path, as two widgets; ranges read from the descriptor, not hardcoded in the UI |
| Reset to defaults | per-plugin defaults come from the manifest `default` field; global defaults from the settings file (§7) | snapshot rebuilt from defaults, published as one snapshot; counters are not reset |
| Untrusted-shader gate | manifest `trusted` (derived, 03 §6) | list shows `untrusted WGSL` badge; enabling it is allowed only through the loop-lint path; a refusal surfaces inline as `PipelineError::ShaderRejected` with the plugin at `PluginState::Rejected(shader_lint)` — the trust rule is AM-4, and `denied_by` carries only `policy` \| `tcc` \| `consent` \| `portal` (AM-2, AM-9) |
| Layer stack (reorder, visibility, opacity, blend) | design §4; the `DrawCommand`/`CommandBatch` records are **FROZEN by AM-4** in map §2 (03 §5) | snapshot `layers[]`; reorder is validated by the host adapter before submit (03 §5) — **OPEN-UI-3, resolved by AM-4** |

## 4. Diagnostics panel

| Readout | Spec | Sampling method |
| :--- | :--- | :--- |
| Per-stage time | capture → preprocess → inference → wasm → composite → output, **median and p95** each (AGENTS.md) | render thread writes fixed-size `u32` durations (ns) into a pre-sized SPSC ring; UI thread folds the last 300-frame window into pre-bucketed histograms at the 30 Hz preview tick; median/p95 by bucket scan; strings formatted on the UI thread at ≤4 Hz |
| System gate line | the `total active p95` gate — one bar, green/amber/red + the number, read from the §5 system-gate row (the gate row lives in `06-roadmap.md`, AM-11) | computed from the summed stage window; green = at or under the gate, red = over it, amber = the approach band whose margin is measured and recorded at M5 in `06-roadmap.md` (no invented percentage) |
| Capture mode + decode mode | chosen capture path and decode path, **MJPEG decode visible** (AM-2) | published by io in the status snapshot; UI prints it, never infers it |
| Provider chain in use | registered EP preference chain + the EP that won, per model | inference plane publishes the chain at load; `"GPU provider: none"` is a first-class state → CPU target 50 ms/frame, preview 20 Hz, gate line relabelled "CPU target" (§5) |
| Plugin epoch-kill counters | per plugin: epoch-deadline kills, fuel exhausts, dropped commands (03 §5–§6) | control plane counters are `u64`s read at the preview tick; kill counter > 0 marks the row `Trapped` |
| `PlanRejected` counter | plan-build rejections with the reason — fan-out, merge, cycle, layer ceiling (AM-5/AM-6, `04` §4) | render thread `u64` + last reason in a pre-sized slot; read at the preview tick. It is a counter, **not** a preset mechanism |
| `PipelineCacheMiss` | plan-cache misses per second + cache occupancy against `max_pipelines` (eviction policy OPEN, churn measured M3/M5) | render thread counters in the pre-sized diagnostics ring |
| Texture-handle invalidations | handle generations invalidated per plugin and the UI re-registrations they caused — the device-lost republish path (AM-6) | gpu counters; the §2 "Handle churn" row is the UI-side mirror |
| `AssetBudgetExceeded` | load-time asset-budget rejections with the plugin id (proposals in `04` §5, AM-6) | control-plane counter + last rejected plugin id; the row shows `Rejected(asset_budget)` |
| CPU preset clamp | preset clamped to `M256` on the CPU path, and the clamp reason (design §8.2.10, AM-6) | configuration publishes the clamp; the preset picker shows the clamp badge next to the picker |
| Texture budget usage | live texture handles / issued ceiling, plus decoded-asset bytes against the `03` §6 ceiling — 64 assets / 32 MiB decoded total trusted, 16 assets untrusted; the `04` §5 numbers are per-plugin VRAM texture bytes, a different ceiling) | gpu texture manager counts; ceiling value **OPEN-UI-4** (render plane) |
| Pipeline-cache hits/evictions | WGSL pipeline cache + Wasm module cache (64 modules LRU, 03 §6) hit/evict counters | counters only; no per-frame logging |
| Sampling rule | **no per-frame string formatting, no allocation, no file write in the render loop** (AGENTS.md) | the ring and histograms are allocated once at startup and reused |

## 5. Host-state UX

`SinkState` is the 7-name UI enum (AM-2, AM-9): `Ready`, `PermissionDenied`, `NeedsSystemInstall`,
`DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `GpuDeviceLost` — the seam-facing `HostError` set
is a different vocabulary (AM-9). The UI's I/O bar is the only place these are shown; the pipeline treats them as recoverable, never as panics (§9.5). Remediation strings below are verbatim from [`01-io-portability.md`](01-io-portability.md) §6 and are **never retyped in code** — they are keys (§8).

| `SinkState` | OS | Seam meaning | Remediation string (verbatim) |
| :--- | :--- | :--- | :--- |
| `Ready` | Linux / macOS / Windows | `/dev/video10` streaming / source stream live / camera `Start`ed | "Virtual camera is live." |
| `PermissionDenied` | Linux | node perms / portal denied | "Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in." |
| `PermissionDenied` | macOS | TCC denied (camera) | "Camera access denied — approve GreenCam in System Settings › Privacy & Security › Camera (macOS 13+; macOS 12 and earlier: Security & Privacy › Privacy › Camera), then relaunch." |
| `PermissionDenied` | Windows | consent denied → `E_ACCESSDENIED`, also from `MFCreateVirtualCamera` | "Turn on Settings › Privacy & security › Camera › Let desktop apps access your camera." |
| `NeedsSystemInstall` | Linux | loopback module absent | "`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`" |
| `NeedsSystemInstall` | macOS | extension not approved | "Click **Allow** on the camera-extension prompt in System Settings › Privacy & Security (admin password required; the app must be Developer ID-signed, notarized and in `/Applications`), then switch GreenCam on under General › Login Items & Extensions › Camera Extensions, and restart GreenCam." |
| `NeedsSystemInstall` | Windows | media source not registered; OS below build 22000 | "Register the GreenCam media source (`regsvr32 greencam_media_source.dll`, writes HKLM) — the installer does this; or require Windows 11 build 22000 or newer." |
| `DeviceBusy` | Linux / macOS / Windows | `EBUSY` / device in another process / source already acquired | "The camera is in use by another app. Close it, then Retry." |
| `DeviceLost` | Linux / macOS / Windows | node vanished / Continuity Camera–sidecar disconnected / device-change, unplug | "The camera disappeared. Reconnect it — GreenCam is retrying on a timer, not in a loop." |
| `ProducerNotConnected` | macOS | sink stream not yet found; the app may start before the user approves the extension | "The camera extension is not ready yet. Allow it in System Settings › Privacy & Security and switch it on under General › Login Items & Extensions › Camera Extensions; GreenCam retries every 2 s." |
| `ProducerNotConnected` | Windows | camera not `Start`ed | "Click Start in the I/O bar to bring up the virtual camera." |
| `ProducerNotConnected` | Linux | never raised (n/a at the seam, §9.5) | none |
| `GpuDeviceLost` | all | `wgpu::DeviceLost`: rebuild pipelines, drop frames by design (§8.2.6) | "The graphics device was lost. GreenCam is rebuilding pipelines and dropping frames; preview stays live." |

| UX rule | Spec |
| :--- | :--- |
| `denied_by` detail | `PermissionDenied` prints its detail beside the string; the value is exactly one of the four frozen values (AM-2, AM-9): `policy` (Linux node perms), `portal` (desktop portal), `tcc` (macOS), `consent` (Windows) |
| Copy-command affordance | when a string contains a command, a **Copy** button copies only the command text (`sudo modprobe …`, `regsvr32 …`). The app never runs it, never spawns a shell, and says so in the row |
| Backoff timer | one shared retry timer per sink; **no hot-loop retry**. macOS `ProducerNotConnected` cadence = 2 s, shown as "retrying in Ns"; `DeviceBusy`/`DeviceLost` back off 2 s → 5 s → 15 s, capped (§9.5) |
| Degrade ladder | virtual camera → **`SinkKind::Preview`** → "no output" + remediation string. Preview is not a code special case (01 §5, §9.3); the picker keeps showing the chosen sink and why it is not live |
| Privilege | the app **never** asks the user to run as root/admin; `MFVirtualCameraAccess_CurrentUser` by default; the app never loads kernel modules (§9.5, §7) |
| Windows build check | at startup: build < 22000 → `NeedsSystemInstall`, MF sink greyed out in the picker with the Windows string, Preview selected (design §7, §9.3) |
| macOS cadence | the extension is out-of-process: `ProducerNotConnected` is a **normal** start state, preview-first, with the 2 s retry line visible (§9.5, §9.3) |

## 6. First-run flows

**Linux** — 1 preview starts on MockCapture/real camera. 2 loopback is a system prerequisite: absent → `NeedsSystemInstall` with the modprobe string + Copy. 3 after the module loads, sink picker lists `v4l2loopback (/dev/video10)`. 4 Start → `Ready`; pick "GreenCam" in OBS (V4L2 capture source); if a V4L2 app sees no camera, diagnostics shows the `pw-v4l2` note (01 §5).

**macOS** — 1 preview-first: the app is fully usable on `SinkKind::Preview` while the extension is unapproved (dev builds never require it). 2 Start → `ProducerNotConnected` + the 2 s retry line. 3 user approves: the **Allow** prompt inside System Settings › Privacy & Security (admin approval, codesign + notarize, app in `/Applications`), then the enable toggle under General › Login Items & Extensions › Camera Extensions (§9.3, §9.5). 4 `Ready`; consumers see the CMIO device (Zoom, Teams, OBS, Chrome, Safari, FaceTime). 5 denied camera → `PermissionDenied { denied_by: "tcc" }` (Privacy & Security › Camera).

**Windows** — 1 preview starts. 2 installer registers the media source machine-wide (HKLM); app itself runs as `CurrentUser` (01 §5). 3 state "media source registered" / "not registered" shown in the picker; unregistered → `NeedsSystemInstall`. 4 first `Start` raises the OS consent prompt; denied → `PermissionDenied { denied_by: "consent" }`. 5 `Ready`; friendly name shows with the pipeline-appended "Windows Virtual Camera" suffix (§9.3). 6 any failure path → preview fallback, pipeline keeps running.

## 7. Settings and persistence

| Item | Spec |
| :--- | :--- |
| Persisted | `model_id`; user weight directory (RVM, out-of-tree per AGENTS.md); `preset.size`, `preset.model_input`; `sink` choice + sink-specific device; capture device + format; `plugins` enable set; per-plugin `param_values`; `MatteEdge` values; diagnostics panel visibility |
| Location | OS config dir (`$XDG_CONFIG_HOME/greencam/`, `~/Library/Preferences/`, `%APPDATA%\greencam\`), one TOML file. TensorRT/EP caches and user weights live in the OS cache/data dirs — **outside the repo** (AM-3) |
| Not persisted | per-stage timings, histograms, provider-chain results, `SinkState` values, plugin kill counters, cache counters, retry-timer state — all transient (session-only) |
| Write rule | save on commit and on quit; write via a temp file + rename on the UI thread, off the frame cadence; a corrupt settings file falls back to defaults and says so in the UI |
| Plugin params | persisted by plugin `id` + param name; a plugin whose manifest schema no longer matches its saved params is loaded at manifest defaults and the row is marked "defaults reset" (03 §2) |
| Privacy | settings store paths only, never frame data; no captured frame is written by the UI (AGENTS.md: weights/frames are artifacts, not repo content) |

## 8. Accessibility and input

| Rule | Spec |
| :--- | :--- |
| Keyboard-first | every primary control (model, preset, sink, Start/Stop, plugin toggles, all parameter widgets, reset) is reachable by Tab + arrow keys with a visible focus ring; mnemonics for the 6 top panels; Escape closes every overlay |
| Pointer not required | sliders accept arrows (±step, PageUp/Down ×10), dropdowns accept typing, the 2D pad accepts typed x/y |
| Screen reader | focus labels describe widget, value, and range; state changes announce as text, not as a colour flash |
| Colour-blind safe | no colour-only signalling: every sink/plugin/gate state carries a text label + glyph; gate bar shows the number beside the colour |
| DPI | scales via the winit scale factor (HiDPI, Wayland fractional scaling); widget metrics multiply by the scale factor; preview keeps native texture size — the texture is not re-rendered at 2× (scale-factor handling on Wayland: **OPEN-UI-5**) |
| Localisation | all user strings come from a keyed table: `state.<name>.<os>`, `remediation.<name>.<os>`, `action.<name>`, `param.<plugin>.<name>`. No inline literals in the UI code; remediation strings ship per-locale, keyed by the same keys as §5 (01 §6) |
| Layout | panels are resizable and collapsible; the I/O bar and diagnostics bar survive at 1024×768 with no clipped control |

## 9. UI budget

| Item | Target | Method |
| :--- | :--- | :--- |
| UI-thread delta | **measured at M5** — this doc invents no threshold; the only system gate is the §5 `total active p95` row, whose gate number is recorded in `06-roadmap.md` (AM-11) | render-thread median/p95 with the UI loop running at the preview cadence (targets 60 fps, sheds to 30 only while the gate is exceeded), minus the same measurement with the UI loop suspended; plus UI-thread busy time per second from a monotonic clock inside the egui update, sampled without allocation; `cargo bench` (`benches/`, criterion) + per-stage histograms; median **and** p95 (AGENTS.md) |
| Gate relationship | UI delta is reported on its own line; it is **not** part of the system-gate total (the row in `06-roadmap.md`, AM-11) and never added to it; CPU-path frame gates are rows in `06-roadmap.md`, and the CPU-fallback **control share** is ≤ 2 ms (AM-4) | as reported in the PR: before/after numbers, both medians and p95s (AGENTS.md) |
| Preview drop policy | preview **targets 60 fps and sheds to 30 fps only while the system gate is exceeded; the pipeline never sheds** (AM-6); latest-frame-wins, drops counted in the diagnostics ring, never queued; preview cadence has no back-pressure on the pipeline (§2) | drop counter **and** shed counter in the diagnostics panel |
| No-allocation rule | UI thread: no `Vec::new()`, no per-frame texture/buffer/bind-group/pipeline creation, no `format!`, no clone of frame data, no string building per frame — widgets own pre-sized state; text and labels are formatted at ≤4 Hz (AGENTS.md) | clippy + a UI-thread allocation counter asserted in tests (§10) |
| Idle | with the window unfocused, preview cadence drops to 1 Hz; the pipeline is unaffected | cadence is a UI-thread constant |

## 10. Test plan

| Test | Spec |
| :--- | :--- |
| State → remediation string | table-driven: every (`SinkState`, `denied_by`, OS) pair maps to exactly the §5 string, byte-for-byte, from the key table; a missing key fails the test — the strings are data, not literals (01 §6) |
| `PipelineConfig` immutability | a published snapshot is `Arc`-shared and never mutated; a snapshot read on the render thread is identical to the one published; mutating a draft after commit does not change the published snapshot; two commits publish two distinct snapshots (AM) |
| UI state machine | driven by `MockCapture` (slice A, headless backend): start → preview → sink start → each of the 7 states → degrade ladder lands on `SinkKind::Preview` → recovery returns to `Ready`; retry cadence asserted as ≥2 s gaps (no hot loop) |
| Snapshot publication | every control commit publishes exactly one snapshot; a drag on a slider coalesces to ≤1 publish per frame boundary |
| String table integrity | keys in §5, §8 and §6 exist and are the only string source; a lint test rejects inline literals in the panel modules |
| Allocation budget | UI-thread allocation counter is flat over 1 000 preview ticks at 30 Hz (uses the same counter as the no-allocation rule, §9) |
| Accessibility | focus order covers all §3 controls; state labels non-colour-only; scale factor 1/1.5/2 layout snapshots |
| Hardware/GPU (`#[ignore]`, real hardware only) | `#[ignore] v4l2loopback sink` — setup in comment: `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`; `#[ignore] PipeWire sink` (name in diagnostics, 01 §5); `#[ignore] macOS CMIO extension` — Allow at the Privacy & Security prompt, enable under General › Login Items & Extensions › Camera Extensions; `#[ignore] Windows MF virtual camera` — register the media source, build ≥ 22000; `#[ignore] GPU device-lost recovery` — run with device-lost injection, window must stay live (unit tests use mock frames, AGENTS.md) |

## 11. Open challenges — reconciled with design doc §10 (AM-1 … AM-12)

| ID | Challenge | Status |
| :--- | :--- | :--- |
| OPEN-UI-1 | UI-thread delta target number | **resolved**: no threshold is invented in this doc — the UI-thread delta is **measured at M5**, and the only gate in the stack is the §5 `total active p95` system-gate row, whose number is recorded in `06-roadmap.md` (§9, AM-11) |
| OPEN-UI-2 | `PipelineConfig` field-level schema (types, coalescing window, snapshot cadence) | **open, owned by M5** — map §2 freezes the rule (immutable snapshots), not the shape |
| OPEN-UI-3 | Layer stack contract: `RenderPlan`/`DrawCommand` variant set | **resolved by AM-4**: the `#[repr(C)]` records are FROZEN in `greencam-core`, `CommandBatch { param_writes: [ParamWrite; 8], commands: [DrawCommand; 16] }` (map §2) |
| OPEN-UI-4 | Texture budget ceiling numbers for the usage bar | **open, owned by M3** — render plane owns them; AM-5 keeps them proposed load-time ceilings verified at the M3 gate |
| OPEN-UI-5 | egui fractional-scaling behaviour on Wayland (fractional scale + X11/XWayland) | **open, owned by M5** (measure) |
| OPEN-UI-6 | the §9.1 four-state sink sketch: policy denial surfaces as `PermissionDenied` | **resolved by AM-2/AM-9**: `SinkState` is exactly the seven §9.5 names and `denied_by` is frozen to `policy` \| `tcc` \| `consent` \| `portal` — `policy` is a frozen value, not provisional |
| OPEN-UI-7 | MJPEG decode visibility: the exact decode-mode label set | **resolved by AM-2**: the chosen decode mode is printed in diagnostics and CPU decode is charged to the CPU-fallback row; the label set belongs to `01` |
| OPEN-UI-8 | NDI/Syphon (`SinkKind::Bridge`) picker UX behind the feature flag | **open** — AM-7 keeps NDI proprietary and bridge-only behind a feature flag |
| OPEN-UI-9 | Preset naming authority (`P360…P1080`, `M256/M512` — AM-22 cuts `P1440`/`P2160`) | **open, owned by `02`** (slice B owns the table); AM-6 fixes only the CPU-path clamp to `M256` (§8.2.10) |
| OPEN-UI-10 | Diagnostics histogram depth/window (300 frames assumed here) | **open, owned by M5** |

## 12. v2.0 out of scope

Text rendering in the compositor (no text layers in v2.0). Plugin signing and the trust root (local trust only; the `trusted` flag gates untrusted WGSL, 03 §6). DirectShow consumer fallback — unspecified until spike 9.7-2 reports frame-server acceptance (§9.3). Landmark/face-model pipelines (matting only). NDI by default (`SinkKind::Bridge` stays a feature flag, §9.4). Syphon (macOS `Bridge` only). Web/webview UI. Layer stack beyond the §3 rows. GPU-provider CPU target above 50 ms/frame. **Post-1.0 (AM-20/AM-22): `P1440`/`P2160`, the command channel (`DrawCommand`, `ParamBlock`, `ParamWrite`, `CommandBatch`) and landmark-anchored overlays — v2.0 sticker geometry arrives through `PipelineConfig` (AM-20), so the sticker tool's UI is a manifest/params editor, not a command emitter.**
