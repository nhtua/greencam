---
type: spec
summary: M10 macOS preview-window specification — current-code findings, GPU combined-submit presentation, popup lifecycle, shell contracts, and verification plan
status: drafting
date: 2026-12-28
---

# M10 Specification — macOS Preview Window Output

**Approved design:** [`design.md`](design.md) · **Index and decisions:** [`README.md`](README.md) ·
**Tasks:** [`plan.md`](plan.md) · **Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 ·
**Seam contract:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) §9 ·
**Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Method and baseline

The approved design was reviewed against the current Rust implementation on 2026-12-28. The review found:

* macOS output enumeration currently exposes only `preview`; no CMIO sink or camera-extension implementation
  exists in the workspace.
* The engine submits and polls once per render frame in `greencam-gpu/src/recovery.rs`. Each
  `PreviewPresenter` currently creates and submits another encoder and polls again in
  `greencam-ui/src/surface/presenter.rs`. The UI contract in `greencam-ui/src/surface/mod.rs` allows at most
  two submits per frame.
* `Studio` has one main window/presenter and a `frame_ready: bool`; non-main window events are discarded and
  target/TDR synchronization currently covers only the main presenter.
* The macOS app menu is installed before the main window exists. Quit currently targets the key window via
  `performClose:`, and no explicit Cmd+W popup-close binding exists.
* The existing compositor `blit_aspect.wgsl` performs sRGB conversion and a vertical UV flip; it is not the
  popup's direct non-sRGB presentation shader.

This specification therefore treats combined submission, dual-window routing, and shell keyboard handling as
foundational work, not optional polish.

## 2. Architecture rules

* `SinkKind`, `SinkState`, `HostError`, `Capture`, and `Output` remain frozen. The popup is a UI presentation
  mode selected through the existing preview path, not a new output backend.
* `greencam-core`, `greencam-gpu`, `greencam-ai`, `greencam-plugin`, and `greencam-ui` remain OS-blind.
  Platform predicates and AppKit work remain in `greencam-io`; `cfg_scan_only_greencam_io` stays green.
* The standard `greencam-io` path remains wgpu-free. M10 does not add HAL interop or a CMIO/IOSurface path.
* Frames move GPU to GPU. No whole-frame CPU readback, video encode/decode, or per-frame GPU resource
  creation is allowed in the popup path.
* The engine retains its single submit/poll. The main UI and popup share one combined UI submit/poll, so a
  normal frame remains within the existing two-submit AM-29 budget.
* `docs/design/06-roadmap.md` remains the sole milestone/gate table. Task 1 amends it; no §5 budget or AM-25
  gate number changes in M10.

## 3. Findings register

| ID | Sev. | Area | Finding | Required response |
| :--- | :--- | :--- | :--- | :--- |
| SUB-1 | Blocker | UI/GPU | A second independent presenter would produce three submits/polls per frame | Refactor acquisition, encoding, submission, and presentation into a combined coordinator before adding the popup |
| CAD-1 | High | UI | `frame_ready: bool` coalesces capture wakeups | Define success as every rendered/coalesced arrival; never claim every camera frame |
| WIN-1 | High | UI | Studio discards non-main window events and synchronizes only the main presenter | Route events and target/TDR generation changes for both presenters |
| KEY-1 | High | io/UI | Menu installation precedes main-window creation; Quit and Cmd+W are not popup-safe | Bind Quit after main-window creation and implement explicit Cmd+W close handling in the shell |
| BLIT-1 | Medium | UI | Existing aspect blit changes color and flips V | Add a direct non-sRGB popup shader and test vertical/horizontal UV conventions |
| UX-1 | Medium | UI | Preview Start is currently a no-op and CTA/tally have no popup state | Add OS-blind popup state/effects and honest tally text without publishing an active sink |
| PERF-1 | Medium | UI/GPU | Popup cost and Window Capture behavior are unmeasured | Measure median/p95 UI delta and system gate; record actual consumer behavior |

## 4. Target layout

```text
crates/greencam-ui/src/
  app/preview_window.rs                 # pure activation, size, aspect, and orientation helpers
  app/controller.rs                     # preview_window_live and CTA state
  app/effect.rs                         # OpenPreviewWindow / ClosePreviewWindow
  surface/coordinator.rs                # combined acquire/encode/submit/present coordinator
  surface/presenter.rs                  # phase-separated presenter primitives
  surface/mod.rs                        # updated submit contract and coordinator exports
  frontend/egui/preview_window.rs       # popup window, presenter, blit backend, lifecycle
  frontend/egui/shaders/preview_blit.wgsl
  frontend/egui/window.rs               # multi-window Studio integration
  frontend/egui/panels/mod.rs           # Start/Stop/sink switching effects
  frontend/egui/panels/io_bar.rs        # honest popup tally
  app/keys.rs, app/i18n.rs              # title and tally strings
crates/greencam-io/src/
  shell.rs, macos/shell.rs              # main-window Quit target and Cmd+W shell contract
crates/greencam-ui/tests/
  preview_window.rs                     # OS-blind state/math/cadence tests
  combined_presenter.rs                 # mocked submit and surface-outcome tests
  preview_window_hardware.rs            # #[ignore] real-macOS QA, exact setup in comment
```

No changes are planned in `greencam-core`, `greencam-gpu` video stages, `greencam-ai`, or `greencam-plugin`.

## 5. Implementation contracts

### 5.1 Activation and state

* `uses_preview_window_output(platform, has_vcam_sink)` is true only for `HostPlatform::MacOs` with no real
  virtual-camera sink. Linux and Windows retain their current behavior.
* Start in that state emits `OpenPreviewWindow`; it does not send `OutputCmd::Start` for `preview` or arm a
  real-sink activation pending state.
* `preview_window_live` drives CTA Stop and the tally. Stop or popup Close emits `ClosePreviewWindow` and
  returns to Start. No `ActiveSink` is published.
* Selecting a future real virtual-camera sink closes the popup before starting that sink.

### 5.2 Combined-submit coordinator

The coordinator separates the current presenter's internal submit from its surface operations:

1. Acquire required main/popup surface textures without submitting.
2. Encode the due main `egui` pass and popup blit into one UI `CommandEncoder`.
3. Submit and poll that encoder once, then present each acquired texture independently.
4. Skip the UI submit when neither surface needs work. A popup-only tick still uses one UI submit.

The existing engine submit/poll remains unchanged. Surface failures are classified independently; a failed
main acquisition must not prevent a valid popup present, and vice versa. No stale view or cross-device
command may be submitted during recovery.

### 5.3 Popup blit and orientation

The popup backend pre-builds its pipeline, sampler, uniform buffer, and three slot bind groups. It samples
only `preview_slot`, never Studio overlay state. Fit scaling centers the source and emits opaque black bars.
The horizontal rule is `output_flip = mirror_preview && !mirror_output`; Compare does not change the popup
source. The shader's vertical UV convention is specified by tests rather than inherited accidentally from
`blit_aspect.wgsl`.

### 5.4 Cadence

On every render tick, a presentable popup is encoded and presented before the main Studio governor decision.
The main governor is unchanged. The popup bypasses 30 fps gate shedding and 1 Hz unfocused/occluded idle
only while unminimized and presentable. Capture wakeups may still coalesce, and surface/vsync limitations
remain; the contract is not unlimited FPS.

### 5.5 Window, shell, and recovery

* One normal resizable popup titled **GreenCam Virtual Camera Preview**, with Close/Minimize/Maximize and no
  `egui` widgets. Initial size follows the approved preset/80% clamp and resets on each Start.
* Close or Cmd+W closes only the popup. Escape is ignored. Closing the main window drops the popup before
  exit.
* The shell binds Quit to the main Studio window after startup; Cmd+Q from either window enters the existing
  main-window unsaved-Look flow. Non-macOS shell behavior remains a no-op.
* Resize, target rebind, and TDR recovery update both presenters and backends. The popup remains open across
  resolution changes and device recovery.

## 6. Verification plan

| Test | Kind | Required coverage |
| :--- | :--- | :--- |
| `preview_window` state/math tests | unit, every OS | activation matrix, CTA/tally transitions, mirror table, Fit bars, size clamp, coalesced cadence |
| `combined_presenter` mock tests | unit, every OS | one engine plus one UI submit/poll, popup-only/main-only ticks, independent surface failures |
| Dual-window recovery tests | unit/mock | resize, target rebind, TDR, close-on-exit, no cross-device commands |
| String and seam scans | unit/source scan | exact title/tally keys, no OS predicates outside `greencam-io` |
| `preview_window_hardware` | `#[ignore]`, macOS | real camera, Window Capture/Share Window, focus/occlusion, minimize, resize, mirror/Compare, TDR, Close/Cmd+W/Cmd+Q |
| UI delta and system gates | hardware/bench | median and p95 before/after popup, existing AM-25 gates, allocation check |

The ignored hardware test's comment must contain the exact Finder/app-bundle launch and Screen Recording
permission setup. Consumer support is recorded per application; no universal Zoom/Meet/Teams/OBS/Discord
claim is accepted without results.

## 7. Future CMIO boundary

M10b retains the signed/notarized CMIO Camera Extension, Swift/ObjC target, IOSurface/`CMSampleBuffer`
handoff, spike 9.7-1, multi-client queue testing, and existing CMIO gates. M10 neither implements nor weakens
that path. When a real virtual-camera sink is enumerated, the popup mode yields to it.
