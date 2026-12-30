---
type: ui-ux
summary: Control surfaces, per-layer cost UX, diagnostics, host-state UX, per-OS onboarding for the virtual camera
status: approved
date: 2026-12-28
---

# 05 — UI and virtual camera (`greencam-ui`)

Slice E. Owner: [`../greencam_architecture_design_document.md`](../greencam_architecture_design_document.md) §1, §4 (UI), §8.1 (egui/wgpu), §9.3 (outputs), §9.5 (host states), §10 (AM-1…AM-39). Contracts consumed: [`01-io-portability.md`](01-io-portability.md) §5–§6, [`03-control-plane.md`](03-control-plane.md) §2–§6, [`00-component-map.md`](00-component-map.md). Gates: [`../../AGENTS.md`](../../AGENTS.md).

## 1. Scope, owner crate, boundaries

| Item | Spec |
| :--- | :--- |
| Owner crate | `greencam-ui` — the desktop app binary that wires all crates (design §6) |
| Depends on | {`io`, `ai`, `plugin`, `gpu`, `core`}, one-way and acyclic (design §6, AM-29) |
| May | drive `winit` + `egui-winit` + `egui-wgpu` over the engine-owned `wgpu::Device`/`Surface` (AM-29); show the composited texture; toggle/reorder every composable layer and inspect per-layer cost badges; publish immutable `PipelineConfig` snapshots; drive sink/capture/plugin actions |
| May not | use `eframe` (AM-29: engine owns `Device`/`Surface` recovery); link an OS capture/sink framework or carry `#[cfg(target_os)]` (§9.6); load models directly (slice B); touch raw frame memory (AGENTS.md ABI rule) |
| Budget note | UI cost = **UI delta**, measured and reported separately. It is **not** part of the system gate (the §5 row, gated in `06-roadmap.md`, AM-11). Never quoted against 16.67 ms on CPU (§5) |

## 2. Rendering integration (AM-29, AM-33)

| Rule | Spec |
| :--- | :--- |
| Engine-owned device (AM-29) | Built directly on **`winit` + `egui-winit` + `egui-wgpu`** (not `eframe`), so `greencam-gpu` creates and owns `wgpu::Instance`, `Device`, `Queue`, and `Surface` as the **Single GPU Submitter** and cleanly rebuilds both `Surface` and `egui_wgpu::Renderer` on `GpuDeviceLost` |
| Preview path | Composited texture → `egui` `TextureId::User` → `PaintCallback`; `egui_wgpu::Renderer::render` draws into the caller-owned render pass (`update_buffers()` first, `forget_lifetime`, design §8.1). No copy, no IPC |
| Zero copies | The preview widget never reads back pixels, never converts pixel formats, never scales on CPU; self-view horizontal mirror is a UV flip in preview only (virtual camera mirror is an independent toggle, AM-33) |
| Handle churn & TDR recovery | On `GpuDeviceLost`, the engine drops `egui_wgpu::Renderer`, rebuilds `Device`/`Surface`/`Renderer`, quarantines active third-party plugin shaders (AM-29), and re-registers `TextureId::User` — the window stays live |
| Frame-rate policy (AM-19, AM-33) | **Preview targets capture arrival, capped at 60 fps, and sheds to 30 fps only while the system gate is exceeded; the pipeline never sheds** (AM-6, AM-19). Reconciles earlier 30 Hz/monitor-refresh contradictions across docs; shedding is reported in diagnostics |
| Combined popup presentation (AM-39, M10) | The main Studio UI and the macOS popup blit share one UI encoder, submit, and poll after the engine submit. A rendered frame uses at most one engine submit plus one UI submit; a second independent popup presenter is forbidden. |
| Popup cadence (AM-39, M10) | A presentable popup bypasses the main Studio governor, including unfocused/occluded idle policy. The main window is unchanged. Capture wakeups may coalesce; the contract is every rendered/coalesced arrival, not every camera frame. |
| Main-loop rule | No blocking I/O or file writes on the frame tick; settings saves run off-cadence |

## 3. Control surface — Composable Layer Stack & Plugin Manager (AM-28, AM-30, AM-32, AM-33, AM-35)

Every control updates the **live working draft** and immediately publishes an immutable `PipelineConfig` snapshot to Render so the user sees changes in real time (with zero shader recompilation on reorder). Disk persistence is **explicit** (**Save / Save-as-Preset / Revert**, §7) so users can freely experiment without overwriting saved setups.

| Control | Source of truth | Write path |
| :--- | :--- | :--- |
| **Composable Layer Stack (add, remove, reorder, enable/disable, scope, cost badge)** | `PipelineConfig.layers: Vec<LayerInstance>` keyed by unique **`instance_id: u64`** referencing `plugin_id` (AM-30, AM-35 — allows multiple independent instances of the same plugin at different pipeline positions). **Every layer** — `PersonCutout` (matting), background blur/replace, built-in filters, PNG/GIF overlays, and optional interactive Tier-2 plugins (e.g. Energy Orb) — supports drag-and-drop reorder, Add/Remove, Enable/Disable toggle, opacity/blend, `scope` (`All` / `BackgroundOnly` / `ForegroundOnly`), and a live **per-layer / per-capability cost badge (ms)** (AM-33). Disabling or removing a layer immediately drops its GPU pass and decrements its AI `requires[]` refcount (**0 ms cost**) | live working snapshot `layers[]` published immediately; dirty (`*`) badge lights up until **Save**, **Save as Preset**, or **Revert** (AM-35) |
| **Preset bar (Save / Save as / Revert)** | named user presets stored in config dir (§7) | **Save** writes active preset atomically; **Save as** creates a named preset; **Revert** restores last saved `Vec<LayerInstance>` immediately |
| **Plugin Manager (`M5b`, AM-35)** | `greencam-plugin` background installer + `installed.toml` (`03` §12) | paste pinned GitHub/GitLab release URL → background download + `sha256` + pre-install permission preview (`requires[]`, `wasm`, *"Unverified community plugin"*) → Confirm Install (atomic `.staging/` validation) or **Uninstall** (safe hot-uninstall removing active `LayerInstance`s first) |
| **Model Manager & picker (`M6`, AM-36)** | inference plane (`02` §3.1–§3.2); no bundled weights; sleeps at 0 ms when no enabled layer requires `matting` (AM-31) | 3 permissive direct-download tiers (`BiRefNet-lite` MIT dGPU, `PP-MattingV2-STDC1` Apache-2.0 balanced, `PP-HumanSegV2-Lite` Apache-2.0 low-tier; exact URLs + `sha256` locked at M6) with tier hint, size, license badge, active-EP warning, progress/cancel, uninstall. Selecting **RVM (GPL-3.0)** shows a guided manual-import card only (no in-app download): project summary, attribution, accurate GPL-3.0 notice, recommended `.onnx` filename, **`[Go to download]`** (browser), and **`[Import .onnx file]`** (native picker → `model.user_path`, not `.pth`) |
| Preset picker — frame size + aspect fit | `P360 P720 P1080` (AM-22) + aspect-ratio policy (`Fit` / `Fill`, AM-33) + preview/output mirror toggles | snapshot `preset.size` + `aspect_mode`; capture restarts on io thread, UI keeps painting |
| Preset picker — model input | `M256 M512`; clamped to `M256` on CPU-EP fallback by configuration (AM-6) | snapshot `preset.model_input`; clamp badge shown in diagnostics |
| Sink picker | `SinkKind::Preview` / v4l2loopback / CMIO extension / MF virtual camera / NDI bridge (`SinkKind::Bridge`, §9.4) | snapshot `sink`; Start/Stop is an io-thread action; **Preview is always selectable and the degrade target** |
| Capture picker | device (matched by stable hardware ID, AM-33) + resolution + FPS from `Capture` enumeration | snapshot `capture`; unplug → `DeviceLost` at seam (§9.5) |
| Installed plugin list + tier badge | control plane (`PluginState`: `Enabled`, `Disabled`, `Trapped`, `Rejected(reason)`, AM-4) + Tier badge (`WGSL` Tier 1 vs `Interactive / wasmi` Tier 2 + `requires[]` capabilities, AM-32) | add instance to `layers[]` or uninstall via Plugin Manager; `Trapped`/`Rejected` render as inline state text + counters, never a modal |
| Parameter widgets from manifest schema | `manifest.toml` `params[]` (03 §2–§4): `slider`, `toggle`, `choice`, `color`, `vec2` | scoped per **`instance_id`** (`layers[instance_id].params[index]`, AM-35); out-of-range write dropped, widget snaps back |
| `MatteEdge` ranges | render plane (`04` §8): `feather_px 0..=32`, `threshold 0.0..=1.0` (runs at 256² mask resolution; **never** reloads ONNX model, AM-28/AM-31) | same path, two widgets; ranges read from descriptor |
| Reset to defaults | manifest `default` fields + global defaults (§7) | working draft rebuilt from defaults (marks `*` dirty until saved); counters preserved |
| Untrusted-shader gate & TDR quarantine | manifest `trusted` + load-time `naga` loop lint (AM-21) + post-TDR quarantine (AM-29) | `untrusted WGSL` badge; quarantined plugins show `Trapped (TDR)` and require explicit re-enable |

## 4. Diagnostics panel (AM-28, AM-33)

| Readout | Spec | Sampling method |
| :--- | :--- | :--- |
| Per-stage time | capture → unpack → inference (per active capability) → control (`wasmi`) → composite → pack → output, **median and p95** each (AGENTS.md) | Render writes fixed-size `u32` durations (ns) into pre-sized ring; UI folds last 300-frame window into pre-bucketed histograms and formats strings at ≤4 Hz |
| **Per-layer & per-capability cost badges (AM-33)** | live ms cost shown beside each enabled layer (GPU pass via `TIMESTAMP_QUERY` when supported + active AI capability ms, e.g., `hands: 3.1 ms`, `orb.wgsl: 0.4 ms` or `idle: 0.0 ms`) | enables low-tier hardware users to immediately spot and disable heavy optional plugins |
| System gate line | `total active p95` gate per capture class (AM-25; numbers in `06-roadmap.md`, AM-11) — green/amber/red + number | computed from summed stage window |
| Capture mode + decode mode | chosen capture path, color range/matrix (AM-33), and decode path (**MJPEG planar YUV decode visible**, AM-2/AM-29) | published by io in status snapshot |
| Provider chain & active AI capabilities | registered EP preference chain (`TensorRT → CUDA → CoreML → DirectML → OpenVINO → XNNPACK → CPU`, AM-28; `WebGPU` EP proposed in `02` §11 `#15`), winning EP, and active capabilities (`matting`, `hands`, or `none (0 ms)`) | `"GPU provider: none"` keeps `wgpu` GPU compositing active while decoupling ONNX inference to ~20 Hz (AM-28); gate line notes CPU-EP inference mode |
| Plugin fuel-trap & pass-skip counters | per plugin: `wasmi` fuel exhausts, uniform over-runs, `active == 0` skip rate (03 §6–§7) | `u64` counters read at preview tick |
| `PipelineCacheMiss` | plan-cache misses/s + occupancy against `max_pipelines` | counters in diagnostics ring |
| `AssetBudgetExceeded` | load-time asset-budget rejections with plugin id (AM-6) | counter + `Rejected(asset_budget)` |
| CPU preset clamp | preset clamped to `M256` on CPU-EP fallback (AM-6) | clamp badge next to preset picker |
| Texture budget usage | live VRAM texture bytes / `04` §5 ceiling + decoded asset count | gpu texture manager counters |
| Sampling rule | **no per-frame string formatting or file write in the video render loop** (AGENTS.md) | histogram rings allocated once at startup; UI labels formatted at ≤4 Hz |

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
| Preview-window state (AM-39, M10) | With no real virtual-camera sink, Start opens one popup and the transient CTA/tally state is `preview_window_live`; the tally says **Preview window on**. It never publishes an `ActiveSink` or claims **Virtual camera on**. Stop, Close, or Cmd+W closes only the popup. |

## 6. First-run flows

**Linux** — 1 preview starts on MockCapture/real camera. 2 loopback is a system prerequisite: absent → `NeedsSystemInstall` with the modprobe string + Copy. 3 after the module loads, sink picker lists `v4l2loopback (/dev/video10)`. 4 Start → `Ready`; pick "GreenCam" in OBS (V4L2 capture source); if a V4L2 app sees no camera, diagnostics shows the `pw-v4l2` note (01 §5).

**macOS** — 1 preview-first: the app is fully usable on `SinkKind::Preview` while the extension is unapproved (dev builds never require it). 2 With no real virtual-camera sink, M10 Start opens the clean GPU-resident popup for Window Capture or Screen Sharing; it is not a system camera and may require the consumer's Screen Recording permission. 3 The deferred CMIO flow (M10b) starts with `ProducerNotConnected` + the 2 s retry line. 4 User approves: the **Allow** prompt inside System Settings › Privacy & Security (admin approval, codesign + notarize, app in `/Applications`), then the enable toggle under General › Login Items & Extensions › Camera Extensions (§9.3, §9.5). 5 `Ready`; consumers see the CMIO device (Zoom, Teams, OBS, Chrome, Safari, FaceTime). 6 denied camera → `PermissionDenied { denied_by: "tcc" }` (Privacy & Security › Camera).

**Windows** — 1 preview starts. 2 installer registers the media source machine-wide (HKLM); app itself runs as `CurrentUser` (01 §5). 3 state "media source registered" / "not registered" shown in the picker; unregistered → `NeedsSystemInstall`. 4 first `Start` raises the OS consent prompt; denied → `PermissionDenied { denied_by: "consent" }`. 5 `Ready`; friendly name shows with the pipeline-appended "Windows Virtual Camera" suffix (§9.3). 6 any failure path → preview fallback, pipeline keeps running.

## 7. Settings, presets and persistence (AM-35)

| Item | Spec |
| :--- | :--- |
| Persisted | active preset name + named presets (each storing ordered **`layers: Vec<LayerInstance>`** with `instance_id`, `plugin_id`, `enabled`, `scope`, `opacity`, `blend`, and per-instance `param_values`); `model_id`; optional custom `model.user_path`; `preset.size`, `preset.model_input`, `aspect_mode`, mirror toggles; `sink` choice; capture device stable ID + format; `MatteEdge` values; diagnostics panel visibility |
| Location | Settings & presets: OS config dir (`$XDG_CONFIG_HOME/greencam/`, `~/Library/Preferences/`, `%APPDATA%\greencam\`). Installed plugins & `installed.toml` lockfile (`03` §12): OS user data dir (`$XDG_DATA_HOME/greencam/plugins/`, `~/Library/Application Support/greencam/plugins/`, `%LOCALAPPDATA%\greencam\plugins\`). Downloaded models & `models/installed.toml` (`02` §3.2) live beside `plugins/` in OS user data dir (`models/`). TensorRT/EP caches and custom weights live in OS cache/data dirs — **outside the repo** (AM-3, AM-36) |
| Not persisted | unsaved working-draft edits (until explicitly saved), per-stage timings, histograms, provider-chain results, `SinkState` values, plugin kill counters, cache counters, retry-timer state — all transient (session-only) |
| Write rule (AM-35) | **Explicit Save / Save-as-Preset / Revert** — live edits update the working snapshot for instant preview without overwriting disk; explicit Save writes via temp file + atomic rename off the frame cadence; quitting with unsaved (`*`) changes prompts **Save / Discard / Cancel**. A corrupt settings file falls back to defaults and says so in the UI |
| Plugin params | persisted per `LayerInstance` (`plugin_id` + param name); a plugin whose manifest schema no longer matches saved params loads at manifest defaults and marks the row "defaults reset"; an uninstalled plugin's saved layer renders as a disabled missing-plugin placeholder until reinstalled or removed |
| Privacy | settings store paths and plugin metadata only, never frame data; no captured frame is written by the UI |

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
| UI-thread delta | **measured at M5; M10 popup delta measured separately** — this doc invents no threshold; the only system gate is the §5 `total active p95` row, whose gate number is recorded in `06-roadmap.md` (AM-11) | render-thread median/p95 with the UI loop running at the preview cadence (targets 60 fps, sheds to 30 only while the gate is exceeded), minus the same measurement with the UI loop suspended; plus UI-thread busy time per second from a monotonic clock inside the egui update, sampled without allocation; `cargo bench` (`benches/`, criterion) + per-stage histograms; median **and** p95 (AGENTS.md). Report the M10 popup's combined-submit UI delta before/after without adding it to the system gate |
| Gate relationship | UI delta is reported on its own line; it is **not** part of the system-gate total (the row in `06-roadmap.md`, AM-11) and never added to it; CPU-path frame gates are rows in `06-roadmap.md`, and the CPU-fallback **control share** is ≤ 2 ms (AM-4) | as reported in the PR: before/after numbers, both medians and p95s (AGENTS.md) |
| Preview drop policy | main preview **targets 60 fps and sheds to 30 fps only while the system gate is exceeded; the pipeline never sheds** (AM-6); latest-frame-wins, drops counted in the diagnostics ring, never queued; preview cadence has no back-pressure on the pipeline (§2). The M10 popup alone bypasses this governor while presentable (AM-39) | drop counter **and** shed counter in the diagnostics panel |
| Allocation discipline (AM-33) | **Zero per-frame GPU resource creation and zero frame-buffer copies on the video render path** (AGENTS.md). Because `egui` is an immediate-mode GUI that internally allocates tessellation/layout buffers each frame, UI text/label formatting is throttled to ≤4 Hz and zero-allocation global assertions apply strictly to the video render hot path (`04` §9), not to `egui`'s UI pass | clippy + render-loop `countme` check (`04` §9) |
| Idle | with the main Studio window unfocused, its preview cadence drops to 1 Hz; the virtual-camera pipeline is unaffected. A presentable M10 popup is the explicit exception (AM-39) | cadence constant |

## 10. Test plan

| Test | Spec |
| :--- | :--- |
| State → remediation string | table-driven: every (`SinkState`, `denied_by`, OS) pair maps to exactly the §5 string, byte-for-byte, from the key table; a missing key fails the test — the strings are data, not literals (01 §6) |
| `PipelineConfig` immutability | a published snapshot is `Arc`-shared and never mutated; a snapshot read on the render thread is identical to the one published; mutating a draft after commit does not change the published snapshot; two commits publish two distinct snapshots (AM-6) |
| Composable layer stack, multi-instance & Save/Revert | adding two instances of the same plugin gives distinct `instance_id`s and independent params; dragging layers above/below `PersonCutout` updates live preview immediately and sets dirty (`*`) without touching disk; **Revert** restores saved order; **Save** persists atomically; per-layer cost badges render from mock data (AM-30, AM-33, AM-35) |
| Plugin Manager install & hot-uninstall (`M5b`) | mock HTTPS server fixture (GitHub/GitLab release asset + 302 CDN redirect): verifies allowlist, 32 MiB/64 MiB cap, zip-slip/symlink rejection, atomic `.staging/` lint validation, `installed.toml` `sha256` + `trusted = false`, and safe hot-uninstall (active `LayerInstance`s stripped before directory deletion, AM-35) |
| UI state machine | driven by `MockCapture` (slice A, headless backend): start → preview → sink start → each of the 7 states → degrade ladder lands on `SinkKind::Preview` → recovery returns to `Ready`; retry cadence asserted as ≥2 s gaps (no hot loop) |
| Snapshot publication | every control commit publishes exactly one snapshot; a drag on a slider coalesces to ≤1 publish per frame boundary |
| String table integrity | keys in §5, §8 and §6 exist and are the only string source; a lint test rejects inline literals in the panel modules |
| Accessibility | focus order covers all §3 controls; state labels non-colour-only; scale factor 1/1.5/2 layout snapshots |
| Hardware/GPU (`#[ignore]`, real hardware only) | `#[ignore] v4l2loopback sink` (`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`); `#[ignore] PipeWire sink`; `#[ignore] macOS CMIO extension`; `#[ignore] Windows MF virtual camera`; `#[ignore] GPU device-lost recovery` — rebuilds `Device`/`Surface`/`egui_wgpu::Renderer`, quarantines third-party shaders, window stays live (AM-29) |

## 11. Open challenges — reconciled with design doc §10 (AM-1 … AM-36)

| ID | Challenge | Status |
| :--- | :--- | :--- |
| OPEN-UI-1 | UI delta target number | **resolved**: measured at M5 on its own line, outside the system gate (AM-11) |
| OPEN-UI-2 | `PipelineConfig` field-level schema (types, coalescing window) | **open, owned by M5** — map §2 freezes immutability and `layers: Vec<LayerInstance>` (AM-35) |
| OPEN-UI-3 | Layer stack contract (`DrawCommand` vs free-order `Vec<Layer>`) | **resolved by AM-20 + AM-30**: free-order `Vec<Layer>` with movable `PersonCutout` and mask scope; `DrawCommand`/`CommandBatch` retired from v2.0 |
| OPEN-UI-4 | Texture budget ceiling numbers for the usage bar | **open, owned by M2** — verified at M2 gate |
| OPEN-UI-5 | egui fractional-scaling behaviour on Wayland | **open, owned by M5** (measure) |
| OPEN-UI-6 | §9.1 four-state sink sketch vs §9.5 seven states | **resolved by AM-2/AM-9**: 7 `SinkState` names + `denied_by` |
| OPEN-UI-7 | MJPEG decode visibility & charging | **resolved by AM-2 + AM-14 + AM-29**: planar YUV decode mode printed in diagnostics, charged to §5 MJPG row |
| OPEN-UI-8 | NDI/Syphon (`SinkKind::Bridge`) picker UX behind feature flag | **open** — bridge-only behind feature flag |
| OPEN-UI-9 | Preset naming authority (`P360…P1080`, `M256/M512`) | `P360 P720 P1080` frozen by AM-22; `M256`/`M512` owned by `02`/`04`; CPU-EP clamp to `M256` frozen by AM-6 |
| OPEN-UI-10 | Diagnostics histogram window & per-layer GPU timestamp fallback when adapter lacks `TIMESTAMP_QUERY` | **open, owned by M5** |

## 12. Scope boundaries

Text rendering in the compositor (out of scope for v2.0). Plugin signing and trust root (post-1.0; local trust flag + loop lint + post-TDR quarantine in v2.0). DirectShow consumer fallback (unspecified until spike 9.7-2). NDI/Syphon (`SinkKind::Bridge` feature flags). `P1440`/`P2160` presets and `DrawCommand`/`CommandBatch` (post-1.0). **Phased framework-first v2 rollout (AM-31, AM-32, AM-34, AM-35):** M0–M3 build and visually verify the Linux pipeline framework; M4 lands Tier-1 declarative `.gcplug` (1–2 proof plugins); M5 lands the desktop UI; M6 lands demand-driven AI matting, Model Manager, and bundled matting plugins (`green-backdrop`, `virtual-background`); M5b (label kept, scheduled after M6) lands the Plugin Manager; and M7 (v2.1) activates opt-in `wasmi` Tier-2 plugins + `hands` ROI tracking (1–2 interactive proof plugins such as Energy Orb).
