---
type: spec
summary: Interim macOS preview-window output mode — clicking Start in preview mode pops out a plain, resizable, zero-copy OS viewport window ("GreenCam Virtual Camera Preview") for Window Capture while postponing M10 CMIO Virtual Camera
status: drafting
date: 2026-12-28
---

# macOS Preview Window Output Design

**Upstream authorities:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) §9, §10 (AM-29, AM-33) ·
[`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) §1–§2, §5, §9 ·
[`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 (M8, M10) ·
[`spec.md`](spec.md) §2, §5.4, §6 ·
[`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Problem and Intent

System-wide virtual camera output on macOS requires a CoreMediaIO (CMIO) Camera Extension signed with a paid Apple Developer Program certificate (`Developer ID Application`, `com.apple.developer.system-extension.install`, Hardened Runtime, and notarization; roadmap **M10**). Until GreenCam acquires that certificate, unsigned macOS builds enumerate only the `"preview"` sink ([`crates/greencam-io/src/host.rs`](../../../crates/greencam-io/src/host.rs), [`spec.md`](spec.md) §5.4).

Today on macOS, clicking **`[Start]`** in the Top I/O Bar falls back to `OutputCmd::Start { sink_id: "preview" }` ([`crates/greencam-ui/src/frontend/egui/panels/mod.rs`](../../../crates/greencam-ui/src/frontend/egui/panels/mod.rs)), which intentionally never attaches a readback ring and never publishes `PipelinePort::active_sink()` ([`crates/greencam-ui/src/app/pipeline.rs`](../../../crates/greencam-ui/src/app/pipeline.rs)). As a result, macOS users have no usable output action on **`[Start]`**.

**Goal:** Provide a **macOS-only Preview Window Output** mode. Clicking **`[Start]`** opens a plain, viewport-only OS window titled **`GreenCam Virtual Camera Preview`** that renders the **clean composited video signal** (after all enabled plugins, filters, and AI layers, with zero Studio controls, gizmos, image borders, or guides) directly on the GPU at **unthrottled capture/render FPS**. Users can capture or share that window in Zoom, Google Meet, Microsoft Teams, OBS, and Discord using macOS Window Capture / Screen Sharing.

**Non-goal (M10 preservation):** Do **not** remove, deprecate, or weaken the planned M10 CMIO Camera Extension, frozen `SinkKind` / `SinkState` / `HostError` enums, or M10 roadmap gates. M10 is postponed, not replaced.

## 2. User-Facing Behavior and Window Contract

| Aspect | Contract |
| :--- | :--- |
| Platform scope | **macOS only** (`HostPlatform::MacOs` when no `SinkKind::VirtualCamera` sink is enumerated). Linux and Windows `[Start]` behavior is unchanged and never opens a pop-out preview window. |
| Activation | Clicking **`[Start]`** in the Top I/O Bar on macOS preview mode opens the pop-out preview window and transitions the CTA to **`[Stop]`**. |
| Deactivation | Clicking **`[Stop]`** in the Top I/O Bar **or** clicking the pop-out window's OS Close (`×`) button (or pressing `Cmd+W` while the pop-out is focused) closes the pop-out window and returns the CTA to **`[Start]`**. Closing the pop-out window never quits GreenCam. |
| Window title | Exact string: **`GreenCam Virtual Camera Preview`** (distinct from the Studio window `GreenCam` / `GreenCam*` so OS window pickers in Zoom, Meet, OBS, and Discord identify it unambiguously). |
| Clean video signal | Displays **only** the clean post-compositor video feed after all enabled plugins, filters, overlays, and AI layers are applied — **never** Studio UI overlays (no gizmo selection boxes, no image borders or corner resize handles, no framing `Guides` lines, no plugin controls, no toolbar/cadence pill, and no `Compare` raw-camera passthrough). |
| Unthrottled FPS | **Never throttles FPS** while open: every composited frame produced on capture arrival is presented directly to the pop-out window — no 60→30 fps gate-pressure shedding, no 1 Hz unfocused idle, and no 1 Hz occlusion throttle (matching real virtual-camera non-shedding semantics, AM-6 / AM-19). |
| Window chrome | Standard OS title bar with **Close**, **Minimize**, and **Maximize** (macOS green Zoom / Fullscreen) buttons enabled; freely resizable (`with_resizable(true)`). No side rails, no top I/O bar, no toolbar, no diagnostics drawer, and no `egui` widgets. |
| Aspect ratio and resize | Does **not** apply the main Studio window's continuous height-lock ([`../m5-desktop-ui/viewport-window-lock-design.md`](../m5-desktop-ui/viewport-window-lock-design.md)). The user may freely resize or maximize the window; the camera frame renders centered with **Fit** scaling (opaque black letterbox/pillarbox bars when window aspect differs from output aspect; never stretched or cropped). |
| Initial size | Logical size matching the active `OutputPreset` aspect ratio (16:9: `1280×720` for `P720`/`P1080`, `640×360` for `P360`), clamped to 80% of the primary monitor's logical size while preserving aspect, so the window opens cleanly with zero letterbox bars by default. |
| Output parity (Mirror & Compare) | Obeys **`mirror_output`** (the virtual-camera mirror setting), independent of `mirror_preview`. Holding **Compare** in Studio affects only the main Studio viewport — the pop-out window always shows the composited output (`self.preview_slot`), never raw `CameraBase`. |
| Status tally pill | While open, shows an active indicator with an honest label via a new frozen `StrKey` (e.g., `● Preview window on`, `ACCENT_SIGNAL_TEXT`) — never falsely claiming a system virtual camera is installed. Returns to `○ Preview only` when stopped. |
| Single instance & app exit | At most one pop-out window exists at a time. Closing the main Studio window (or completing the unsaved-Look quit modal) closes the pop-out window cleanly before exiting the event loop. |
| Keyboard safety | `Escape` does **not** close the pop-out window (prevents accidental stream drop during a call). `Cmd+Q` from **either** window triggers the main Studio quit flow (including the unsaved-Look confirmation modal). |

## 3. Approaches Considered

### 3.1 Sink and CTA Modeling

| Option | Summary | Verdict |
| :--- | :--- | :--- |
| **A1 — Preview-window mode on `SinkKind::Preview` (Recommended)** | Keep `SinkKind` (`Preview`, `VirtualCamera`, `Bridge`) frozen ([`crates/greencam-core/src/seam.rs`](../../../crates/greencam-core/src/seam.rs)). `enumerate_output_sinks()` stays `["preview"]` on macOS until M10 lands. When `CtaStart` resolves to `PREVIEW_SINK_ID` and the OS-blind predicate `uses_preview_window_output(platform, has_vcam_sink)` is `true`, emit `AppEffect::OpenPreviewWindow` instead of a no-op `OutputCmd::Start`. Track `preview_window_live: bool` in `AppController`. | **Chosen** — zero ABI change, zero `greencam-core` churn, honest UX, seamless M10 coexistence. |
| A2 — Add `SinkKind::PreviewWindow` | Extend `SinkKind` with a 4th variant. | **Rejected** — `SinkKind` is frozen (§9.1, §9.4); breaks exhaustive matches across crates for an interim workaround. |
| A3 — Fake `VirtualCamera` sink in `greencam-io::macos` | Implement `Output` backed by an AppKit window inside `greencam-io`. | **Rejected** — `greencam-io` is strictly `wgpu`-free ([`spec.md`](spec.md) §2.1); routing pixels through `Output::submit(OutputFrame)` forces a banned 1080p CPU readback copy ([`../../../AGENTS.md`](../../../AGENTS.md)) and breaks AM-29 single-submitter GPU ownership. |

### 3.2 Rendering Path

| Option | Summary | Verdict |
| :--- | :--- | :--- |
| **B1 — Shared `wgpu::Device`/`Queue` + `PreviewPresenter` + fullscreen-triangle WGSL blit (Recommended)** | Create a second `winit::Window` and `wgpu::Surface<'static>` on the existing `wgpu::Instance`/`Device`/`Queue` (AM-29). Reuse `PreviewPresenter` ([`crates/greencam-ui/src/surface/presenter.rs`](../../../crates/greencam-ui/src/surface/presenter.rs)) with a minimal `PreviewBlitBackend: UiRendererBackend` (no `egui`) that samples `engine.preview_view(self.preview_slot)` through a 3-vertex fullscreen-triangle WGSL blit pass. | **Chosen** — zero CPU copies, zero `egui` tessellation overhead, zero readback ring attach, reuses existing 7-variant surface handling and non-sRGB `Bgra8Unorm` selection. |
| B2 — Second `egui::Context` + `EguiWgpu31Renderer` | Spin up a full second `egui` stack for the pop-out window. | **Rejected** — duplicates font atlas, staging ring, AccessKit tree, and per-frame tessellation for a window containing zero widgets. |
| B3 — `egui` multi-viewport (`show_viewport_*`) | Delegate secondary windows to `eframe` / `egui_winit` viewport management. | **Not applicable** — `greencam-ui` prohibits `eframe` (AM-29) and drives `winit` directly. |

### 3.3 Frame Cadence Under Focus Loss and Occlusion

| Option | Summary | Verdict |
| :--- | :--- | :--- |
| **C1 — Unthrottled pop-out presentation before main-window governor (Recommended)** | Present every composited frame directly to the pop-out window right after `tick_render()` + generation sync on every capture arrival, **before** the main Studio window's `PreviewCadenceGovernor` check. **Never throttle FPS** on the pop-out window (no 60→30 fps shed, no 1 Hz focus-loss idle, no 1 Hz occlusion throttle). | **Chosen** — macOS Window Capture (`ScreenCaptureKit`) in Zoom/Meet/OBS runs while the call app is foregrounded, and as a virtual-camera stand-in the output feed must never shed FPS (AM-6 / AM-19). |
| C2 — Share main `PreviewCadenceGovernor` | Gate both windows on the same attention state. | **Rejected** — drops shared camera output to 1 fps the moment the user switches to Zoom, Meet, or OBS. |

## 4. Technical Architecture and Crate Boundaries

### 4.1 Crate Touch Map (Zero Seam Violations)

| Crate | Change | Seam Check |
| :--- | :--- | :--- |
| `greencam-core` | **None** (`SinkKind`, `SinkState`, `HostError`, `HostPlatform` untouched) | Frozen ABI preserved |
| `greencam-gpu` | **None** (consumes existing `engine.preview_view(slot)` views and `PreviewSlot` epochs) | Zero render-loop change |
| `greencam-ai` / `greencam-plugin` | **None** | Untouched |
| `greencam-io` | Small update to `shell.rs` + `macos/shell.rs` so `Quit GreenCam (Cmd+Q)` targets the main Studio window instead of `nil` (key window) (§4.5) | Only crate with `#[cfg(target_os)]` |
| `greencam-ui` | OS-blind preview-window state, `AppEffect::{OpenPreviewWindow, ClosePreviewWindow}`, `PreviewBlitBackend`, multi-window `WindowId` routing in `Studio`, new `StrKey` entries | Zero `#[cfg(target_os)]`; `cfg_scan_only_greencam_io` stays green |

### 4.2 Activation Policy and Controller State (`greencam-ui/src/app/`)

* **OS-blind predicate:** Introduce a pure helper in `greencam-ui` (unit-tested on every OS, zero `cfg`):
  ```rust
  pub const fn uses_preview_window_output(platform: HostPlatform, has_vcam_sink: bool) -> bool {
      matches!(platform, HostPlatform::MacOs) && !has_vcam_sink
  }
  ```
* **Controller state (`AppController` in [`crates/greencam-ui/src/app/controller.rs`](../../../crates/greencam-ui/src/app/controller.rs)):**
  * Add `preview_window_live: bool` (updated by the shell when the pop-out window opens or closes).
  * `AppController::cta()` checks `self.preview_window_live` alongside `self.active_sink.is_some()` → returns `Cta::Stop` while the pop-out is live, `Cta::Start` once closed.
* **Effects (`AppEffect` in [`crates/greencam-ui/src/app/effect.rs`](../../../crates/greencam-ui/src/app/effect.rs)):**
  * Add `AppEffect::OpenPreviewWindow` and `AppEffect::ClosePreviewWindow`.
  * In `PanelIntent::CtaStart` ([`crates/greencam-ui/src/frontend/egui/panels/mod.rs`](../../../crates/greencam-ui/src/frontend/egui/panels/mod.rs)): when `has_vcam_sink` is `false` and `uses_preview_window_output(platform, false)` is `true`, emit `AppEffect::OpenPreviewWindow` (do **not** send `OutputCmd::Start` for `"preview"` and do **not** arm `activation_pending`).
  * In `PanelIntent::CtaStop`: if `preview_window_live` is `true`, emit `AppEffect::ClosePreviewWindow`; otherwise keep existing `AppEffect::SendOutputCmd(OutputCmd::Stop)`.
  * In `PanelIntent::SelectSink`: if switching to a non-preview `VirtualCamera` sink (future M10) while `preview_window_live` is `true`, emit `AppEffect::ClosePreviewWindow` alongside starting the selected sink.
* **String table (`keys.rs`, `i18n.rs`):**
  * Add `StrKey::PreviewWindowTitle` → `"GreenCam Virtual Camera Preview"`.
  * Add `StrKey::TallyPreviewWindowOn` → `"Preview window on"`.
  * Update `tally_for` ([`crates/greencam-ui/src/frontend/egui/panels/io_bar.rs`](../../../crates/greencam-ui/src/frontend/egui/panels/io_bar.rs)): when `SinkState::Ready` and `preview_window_live` is `true`, return `(StrKey::GlyphDot, strings.get(StrKey::TallyPreviewWindowOn), theme::ACCENT_SIGNAL_TEXT)`.

### 4.3 Zero-Copy GPU Rendering (`PreviewBlitBackend` + `PreviewPresenter`)

* Retain `instance: wgpu::Instance` in `Studio` ([`crates/greencam-ui/src/frontend/egui/window.rs`](../../../crates/greencam-ui/src/frontend/egui/window.rs)) so secondary surfaces can be created on demand on the exact same instance, adapter, device, and queue (AM-29).
* On `AppEffect::OpenPreviewWindow`:
  1. If `self.preview_window` is already `Some`, call `window.focus_window()` (idempotent) and return.
  2. Create `Arc<Window>` via `event_loop.create_window(attrs)` with:
     * `with_title(strings.get(StrKey::PreviewWindowTitle))` (`"GreenCam Virtual Camera Preview"`),
     * `with_resizable(true)`,
     * `with_enabled_buttons(WindowButtons::CLOSE | WindowButtons::MINIMIZE | WindowButtons::MAXIMIZE)`,
     * `with_window_icon(load_window_icon())`,
     * `with_inner_size(initial_preview_window_size(output_dims, primary_monitor_logical))`.
  3. Create `wgpu::Surface<'static>` via `self.instance.create_surface(Arc::clone(&window))`, query `surface.get_capabilities(&adapter)`, attach to a new `PreviewPresenter` (with its own `SurfaceFactory` closure for `Lost` recovery), and configure to the window's physical size.
  4. Construct `PreviewBlitBackend` on `(&device, &queue, presenter.surface_format())` and bind all three `PreviewSlot` views (`CameraBase`, `TargetA`, `TargetB`) from `self.port`.
  5. Mark `preview_window_live = true` in `AppController` and request a Studio repaint so the CTA and tally update immediately.
* **`PreviewBlitBackend` design:**
  * Implements `UiRendererBackend` so `PreviewPresenter::present(&mut pw.backend)` runs unchanged.
  * Holds a single `wgpu::RenderPipeline`, linear `wgpu::Sampler`, 16-byte `AspectUniforms { scale: [f32; 2], offset: [f32; 2] }` uniform buffer (updated via `queue.write_buffer` only when dims/mirror change — zero per-frame allocation), and a 3-slot array of pre-built `wgpu::BindGroup`s (rebuilt only on startup, `TargetRebind`, or TDR).
  * Shader: fullscreen triangle (`@builtin(vertex_index)` 0..3, matching [`crates/greencam-gpu/src/shaders/blit_aspect.wgsl`](../../../crates/greencam-gpu/src/shaders/blit_aspect.wgsl)), centered `Fit` UV transform with opaque black `(0, 0, 0, 1)` outside `[0, 1]^2`, direct non-sRGB passthrough (`textureSample`) because `TargetA`/`TargetB` are already sRGB-encoded and `PreviewPresenter` selects a non-sRGB swapchain format (`Bgra8Unorm` on Metal).
* **Clean program feed guarantee (by construction):**
  * All Studio editing chrome — layer gizmos, selection bounding boxes, image borders, corner resize handles, framing `Guides` lines, cadence pill, and `Compare` hold — is painted strictly in `egui` inside [`crates/greencam-ui/src/frontend/egui/panels/viewport.rs`](../../../crates/greencam-ui/src/frontend/egui/panels/viewport.rs) on top of the Studio viewport well, never into the compositor targets.
  * `engine.preview_view(self.preview_slot)` (`PreviewSlot::TargetA`/`TargetB`, or `CameraBase` on zero-layer passthrough) holds strictly the final composited video frame after all enabled plugins, filters, overlays, and AI layers — the exact texture consumed by the virtual-camera pack pass. Because `PreviewBlitBackend` uses no `egui` and samples `self.preview_slot` directly, the pop-out signal is guaranteed clean.
* **Mirroring formula (virtual-camera parity):**
  * The compositor mirrors `TargetA`/`TargetB` whenever `mirror_preview || mirror_output` ([`crates/greencam-gpu/src/compositor/frame_loop.rs`](../../../crates/greencam-gpu/src/compositor/frame_loop.rs), [`crates/greencam-gpu/src/recovery.rs`](../../../crates/greencam-gpu/src/recovery.rs)).
  * Therefore, `PreviewBlitBackend` always samples `self.preview_slot` (never `CameraBase` during `Compare` hold) and sets horizontal UV flip to:
    ```rust
    let output_flip = mirror_preview && !mirror_output;
    ```
  * This produces byte-for-byte orientation parity with the real virtual-camera pack pass across all four `(mirror_preview, mirror_output)` combinations.

### 4.4 Frame-Tick Order and Cadence Independence

In `Studio::run_tick(event_loop, arrival)` ([`crates/greencam-ui/src/frontend/egui/window.rs`](../../../crates/greencam-ui/src/frontend/egui/window.rs)):

1. **Step 1:** `flush_frame_boundary()` (unchanged).
2. **Step 2 + 3:** On `arrival`, run `tick_render()` and generation sync (`TargetRebind` / `DeviceRebuild` updates **both** main `self.backend` and `self.preview_window`).
3. **Step 3b (NEW — Unthrottled pop-out present, BEFORE main-window cadence gate):**
   * If `arrival` and `self.preview_window` is `Some(pw)` and `pw.is_presentable()` (non-zero surface size, `pw.window.is_minimized() != Some(true)`):
     * **Bypass `PreviewCadenceGovernor` completely — zero FPS throttling** (no 60→30 fps gate-pressure shedding, no 1 Hz unfocused idle, no 1 Hz `WindowEvent::Occluded` throttle). Every rendered capture frame is presented immediately to the pop-out surface.
     * Update `pw.backend` active slot (`self.preview_slot`), `output_flip`, and `AspectUniforms` for `(self.capture_dims, pw.presenter.surface_size())`.
     * Call `pw.presenter.present(&mut pw.backend)`. Only a physically unpresentable surface (minimized / `(0, 0)` size or a non-payload `CurrentSurfaceTexture` error from wgpu) skips a present.
4. **Step 4:** Main Studio window `arrival_presents(arrival, &mut self.governor, now)` (unchanged — main Studio still idles cleanly to 1 Hz when unfocused/occluded, saving UI tessellation and GPU bandwidth while the user is in Zoom/Meet/OBS).
5. **Steps 5–7:** Main Studio UI pass, effects (`OpenPreviewWindow` / `ClosePreviewWindow`), and main Studio present (unchanged).

Capture wakeups arrive via `AppEvent::FrameReady` from the capture thread, so `ControlFlow::WaitUntil` wakes on every captured frame even when the main Studio governor is at 1 Hz.

### 4.5 Multi-Window Event Routing and macOS `Cmd+Q` Safety

* **`Studio::window_event` dispatch:** Route by `window_id`:
  * `window_id == self.window.id()` → existing main Studio handling. On exit (`exit_with_remembered_size`), drop `self.preview_window = None` before calling `event_loop.exit()`.
  * `self.preview_window` matches `window_id`:
    * `WindowEvent::CloseRequested` → close pop-out (`self.close_preview_window()`), clear `preview_window_live`, request Studio repaint. Never quits the app.
    * `WindowEvent::Resized(size)` → `pw.presenter.reconfigure_for_size((size.width, size.height))`; if `self.first_frame` and size is non-zero, immediately present the last composited `self.preview_slot` so interactive resize/maximize stays glitch-free.
    * `WindowEvent::RedrawRequested` → re-present last composited `self.preview_slot` if `self.first_frame`.
    * `WindowEvent::ScaleFactorChanged` → no-op (winit macOS emits `Resized` immediately after, matching [`spec.md`](spec.md) §9 UI-4).
    * `WindowEvent::Focused` / `Occluded` → ignored for cadence (never drops pop-out to 1 Hz; see §3.3 and §4.4).
    * Keyboard/pointer input → ignored (viewport-only window; `Cmd+W` is handled natively by AppKit/winit as `CloseRequested` on the key window).
* **macOS `Cmd+Q` fix in `greencam-io::shell` ([`crates/greencam-io/src/shell.rs`](../../../crates/greencam-io/src/shell.rs), [`crates/greencam-io/src/macos/shell.rs`](../../../crates/greencam-io/src/macos/shell.rs)):**
  * Currently `Quit GreenCam (Cmd+Q)` binds `performClose:` with a `nil` target, sending `CloseRequested` to whichever window is key. With two windows, pressing `Cmd+Q` while `GreenCam Virtual Camera Preview` is focused would close only the pop-out instead of quitting GreenCam.
  * Extend the OS-blind `greencam-io::shell` facade so `install_app_menu` (or a companion `bind_quit_target(window: &winit::window::Window)`) sets the Quit menu item's target to the **main Studio `NSWindow`** (obtained from `winit::window::Window::window_handle()` → `RawWindowHandle::AppKit` inside `greencam-io/src/macos/shell.rs`, wrapped in `catch_unwind` with `// SAFETY:`). Elsewhere it remains a no-op.
  * Result: `Cmd+Q` from **either** window always triggers `CloseRequested` on the main Studio window (preserving the unsaved-Look modal), while `Cmd+W` or red `×` on the pop-out closes only the pop-out.

### 4.6 TDR (`GpuDeviceLost`) and Resolution-Change Synchronization

* **`PresenterSync::TargetRebind`** (e.g., changing `OutputPreset` `P720 ↔ P1080` while the pop-out is live): `Studio::rebind_preview_slots()` rebinds `PreviewSlot::{CameraBase, TargetA, TargetB}` on both main `self.backend` and `self.preview_window.backend`. The pop-out window stays open and seamlessly displays the new resolution.
* **`finish_tdr_recovery(device_gen, target_gen)`:** Reconfigures `pw.presenter.reconfigure_for_tdr(...)` on the new `(device, queue)`, rebuilds `pw.backend` pipeline/sampler/uniform buffer on the new `device`, and rebinds all three `PreviewSlot` views. The pop-out window survives GPU device loss without closing.

## 5. Coexistence with Postponed M10 CMIO Virtual Camera

| Era | `enumerate_output_sinks()` on macOS | Default `[Start]` Behavior | Pop-Out Preview Window |
| :--- | :--- | :--- | :--- |
| **Pre-M10 (now, unsigned builds)** | `["preview"]` | Opens **`GreenCam Virtual Camera Preview`** pop-out window; CTA → `[Stop]`; tally → `● Preview window on`. | Active virtual-camera stand-in. |
| **Post-M10 (signed + notarized with CMIO Extension)** | `["preview", "cmio"]` | Existing `CtaStart` logic selects the first `SinkKind::VirtualCamera` (`"cmio"`) and starts the system-wide CMIO virtual camera; CTA → `[Stop]`; tally → `● Virtual camera on — cmio`. | Automatically yields to CMIO when `has_vcam_sink == true`. |

No M10 code path, host-state string (`NeedsSystemInstall`, `ProducerNotConnected`), or `SinkKind` contract is removed or altered.

## 6. Performance, Constraints, and Platform Caveats

* **Render-loop budget:** Zero changes to `greencam-gpu` video stages, zero readback-ring attachment, zero 1080p CPU copies, zero per-frame heap/GPU allocations in `PreviewBlitBackend`. The pop-out pass is one fullscreen-triangle blit (~0.05–0.15 ms GPU on Apple Silicon Metal), reported on the UI-delta line outside the §5 system gate (`05-ui-and-virtual-camera.md` §1, §9).
* **macOS Window Capture caveat (OS behavior):** On macOS, `ScreenCaptureKit` / Window Capture continues capturing live frames when a window sits **behind** other windows on the same Space, **provided it is not minimized to the Dock**. Minimizing the pop-out window to the Dock pauses macOS WindowServer updates for that window (standard macOS behavior). User-facing help/README notes should advise leaving the pop-out unminimized (behind the call app is fine) while sharing.
* **Seam gate:** Zero `#[cfg(target_os)]` outside `greencam-io`; `cfg_scan_only_greencam_io` must remain green.

## 7. Verification Plan

### 7.1 Headless Unit Tests (Every OS)

* `uses_preview_window_output` matrix: `true` for `(MacOs, false)`, `false` for `(MacOs, true)`, `(Linux, _)`, `(Windows, _)`.
* `AppController` CTA & tally state machine: `Start → (OpenPreviewWindow) → Stop → (ClosePreviewWindow) → Start`; tally reports `TallyPreviewWindowOn` while open and `TallyPreviewOnly` when closed; never publishes a fake `ActiveSink`.
* `output_flip` orientation truth table across all four `(mirror_preview, mirror_output)` states and `compare_hold ∈ {false, true}` (verifying `Compare` never swaps the pop-out to `CameraBase`).
* `AspectUniforms` Fit calculation: 16:9 frame inside 16:9 (no bars), 16:10 (letterbox), and 4:3/vertical (pillarbox) windows, with and without `output_flip`.
* `initial_preview_window_size` clamping: preserves 16:9 aspect and stays ≤ 80% of logical monitor bounds (including small 1280×800 / 1440×900 MacBook displays).
* Pop-out unthrottled cadence: presents every capture arrival even while main `PreviewCadenceGovernor` is `Unfocused` / `Occluded` (1 Hz) **or** `Hz30` (gate-shed); skips only when minimized/zero-sized.
* Clean-feed isolation: `PreviewBlitBackend` samples only `self.preview_slot` (never Studio `egui` overlay state, `Guides`, gizmo selection rects, or `Compare` `CameraBase` override).
* `StringTable` integrity: `PreviewWindowTitle == "GreenCam Virtual Camera Preview"` and `TallyPreviewWindowOn` present in `StrKey` table.
* `greencam-io::shell`: `app_menu_spec_has_safe_quit` and non-macOS no-op test remain green.

### 7.2 Real-Hardware Manual QA (macOS)

* Launch `GreenCam.app` on macOS with a real camera and AI background/plugin active.
* Click **`[Start]`** → verify plain window opens with title **`GreenCam Virtual Camera Preview`**, Minimize + Maximize + Close buttons, and zero Studio UI chrome; Studio CTA switches to **`[Stop]`** and tally switches to `● Preview window on`.
* Resize freely and click Maximize (green button) → verify smooth centered Fit letterboxing without stretching or black flashes.
* Enable an image overlay / sticker plugin, select its layer in Studio (so gizmo borders and resize handles are visible in Studio), enable `Guides`, and hold `Compare` → verify **`GreenCam Virtual Camera Preview`** shows **only** the clean composited output (plugin effect applied, zero borders/handles/guides, and unaffected by `Compare`).
* Switch focus to OBS and Chrome (Google Meet) / Zoom, select **`GreenCam Virtual Camera Preview`** via Window Capture / Share Window, cover it behind the browser window, and verify full unthrottled capture FPS continues even while Studio is unfocused or under gate pressure.
* Toggle `Mirror preview`, `Mirror output`, and hold `Compare` → verify pop-out follows `Mirror output` only and ignores `Compare`.
* Switch output resolution (`720p ↔ 1080p`) while pop-out is open → verify pop-out updates live without closing.
* Click red `×` on pop-out (and test `Cmd+W`) → verify pop-out closes, Studio stays open, CTA returns to **`[Start]`**.
* Re-open pop-out, make a dirty Look edit, focus pop-out, press **`Cmd+Q`** → verify main Studio unsaved-Look modal appears instead of silently closing only the pop-out.
* Measure and record `ui_delta` median and p95 before and after opening the pop-out window.

## 8. Decisions

### 8.1 Confirmed Decisions (User, 2026-12-28)

| # | Decision | Specification |
| :--- | :--- | :--- |
| C1 | **macOS only** | Preview window output is strictly macOS-only (`HostPlatform::MacOs && !has_vcam_sink`). Linux and Windows never open a pop-out preview window. |
| C2 | **Clean composited video signal** | Pop-out displays the clean post-plugin/filter/AI compositor target (`self.preview_slot`) with zero Studio overlays (no gizmo borders, resize handles, plugin controls, framing guides, or `Compare` override). |
| C3 | **Never throttle FPS** | Pop-out bypasses `PreviewCadenceGovernor` completely: no 60→30 fps gate shedding, no 1 Hz unfocused idle, and no 1 Hz occlusion throttle. Every rendered capture frame is presented while the window is unminimized. |
| C4 | **Window identity & chrome** | Plain viewport-only OS window titled **`GreenCam Virtual Camera Preview`** with Minimize, Maximize, and Close buttons; M10 CMIO Virtual Camera is postponed, not removed. |

### 8.2 Remaining Open Defaults (for review before planning/coding)

| # | Decision | Recommended Default | Alternative |
| :--- | :--- | :--- | :--- |
| D2 | **Initial window size** | Active `OutputPreset` logical size (`1280×720` for 720p/1080p, `640×360` for 360p), clamped to 80% of monitor logical size preserving 16:9. | Fixed default (e.g., `960×540` logical points) regardless of output preset. |
| D3 | **Pop-out size persistence** | Reset to D2 default on each `[Start]` (minimal state, no `settings.toml` schema change). | Persist pop-out `[width, height]` in `settings.toml` like the main window. |
| D4 | **Window level & `Escape`** | Normal OS window (not always-on-top, so users can place it behind Zoom/Meet while sharing); `Escape` ignored. | Add an optional "Always on top" toggle or let `Escape` close the pop-out. |
| D5 | **Status tally label** | `"Preview window on"` (honest distinction from a real OS virtual camera). | `"Virtual Camera Preview"` (mirrors the pop-out window title). |
