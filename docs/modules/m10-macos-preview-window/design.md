---
type: spec
summary: M10 macOS preview-window output using GPU-resident presentation and a combined UI submit, with CMIO deferred
status: drafting
date: 2026-12-28
---

# M10 — macOS Preview Window Output Design

**Upstream authorities:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) §8, §9, §10 ·
[`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3, §5 ·
[`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) §1–§2, §5, §9 ·
[`../m8-for-macos/preview-window-output-design.md`](../m8-for-macos/preview-window-output-design.md) ·
[`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Intent and milestone sequence

M10 now provides a usable output action for unsigned and ad-hoc-signed macOS development builds without
requiring a paid Apple Developer Program certificate. Clicking **Start** opens one plain, resizable OS
window titled **GreenCam Virtual Camera Preview**. The window presents the clean, post-compositor video
signal for macOS Window Capture or Screen Sharing. **Stop**, the window Close button, or the equivalent
close action closes only the popup and returns the Studio CTA to **Start**.

The popup is **not a system virtual camera** and must never publish a fake `ActiveSink`, claim CMIO
readiness, or alter Linux/Windows behavior. The future signed/notarized CMIO Camera Extension and
IOSurface spike are moved to a later **M10b** milestone. Their contracts and spike 9.7-1 remain intact.

## 2. Goals and non-goals

### Goals

* Keep video GPU-resident from the compositor to the popup presentation surface.
* Use a **combined-submit coordinator** so the main Studio UI and popup share one UI submit/poll.
* Preserve the existing engine submit/poll and the AM-29 budget of at most two submits per frame.
* Present every frame produced by `tick_render()` while the popup is presentable, without applying the
  main Studio cadence governor to the popup.
* Show only the clean composited `preview_slot`: no Studio controls, gizmos, guides, selection borders,
  or Compare raw-camera override.
* Preserve output-mirror semantics and centered Fit scaling with opaque black letterbox/pillarbox bars.

### Non-goals

* No CMIO camera extension, system camera registration, signing, notarization, or admin approval in M10.
* No video player, CPU decoding, video encoding, or whole-frame CPU readback.
* No new `SinkKind`, `SinkState`, or `HostError` variant.
* No `#[cfg(target_os)]` outside `greencam-io` and no platform framework dependency in `greencam-ui`.
* No claim of unlimited FPS or end-to-end zero-copy window capture.

## 3. Constraints from the current implementation

* The engine already performs one submit and one poll in `greencam-gpu`; each `PreviewPresenter` currently
  performs another submit and poll. Adding an independent popup presenter would therefore produce three
  submits per frame and conflict with the current AM-29 UI contract.
* `Studio` currently stores `frame_ready: bool`; multiple capture wakeups can coalesce before one render
  tick. The popup contract is therefore **every rendered/coalesced arrival**, not every camera frame.
* The main window is created after the app menu is installed. The current macOS menu has no popup-safe
  Quit target and no implemented Cmd+W contract; both need explicit shell handling and macOS QA.
* The existing compositor blit shader performs color conversion and a vertical UV flip. The popup needs a
  separate direct, non-sRGB blit contract with its vertical convention tested explicitly.
* Whole-frame CPU copies are banned. A CPU readback ring feeding a video player is not an acceptable
  fallback for this milestone.

## 4. Approaches considered

| Approach | Verdict |
| :--- | :--- |
| **Direct GPU blit + combined-submit coordinator** | **Chosen.** Keeps frames on the GPU and preserves the engine + combined-UI submit model. Requires presenter refactoring and dual-window lifecycle/TDR work. |
| Separate popup presenter with its own submit/poll | **Rejected.** Reuses more code initially but produces three submits per frame and requires an AM-29 amendment plus measurements. |
| Encoded video stream consumed by a player | **Rejected.** Requires CPU readback and encode/decode, worsening performance and violating the CPU-copy boundary. |
| Local IOSurface/CVPixelBuffer stream consumed by a player | **Deferred spike only.** Potentially GPU-resident, but requires new HAL/AppKit interop and is not the M10 baseline. |

## 5. Rendering and submit architecture

### 5.1 Combined-submit coordinator

Refactor presentation in `greencam-ui` so surface acquisition, encoding, submission, and presentation are
separate phases. A coordinator owns the main presenter, the optional popup presenter, and their backends.

On a render tick:

1. Run `tick_render()` using the existing engine submit/poll path.
2. Determine whether the main Studio UI is due to paint and whether the popup surface is presentable.
   Acquire only the required surface textures; do not submit inside either presenter.
3. Encode the main `egui` pass, when due, and the popup fullscreen-triangle blit into **one UI
   `CommandEncoder`**.
4. Submit that UI encoder once and poll once. Then present each acquired `SurfaceTexture`, handling
   acquisition and presentation outcomes independently.
5. If there is no paint or presentable popup, skip the UI submit. If only the popup is due, use the same
   single UI submit without a main UI pass.

The coordinator must not create per-frame bind groups, pipelines, buffers, or frame-data copies. Surface
views and command encoders follow the existing presenter rules. Device-lost recovery must reconfigure
both presenters and rebuild both backends before any cross-generation encode.

### 5.2 Popup blit

* Use a new UI-owned fullscreen-triangle shader that samples the selected `preview_slot` directly with a
  non-sRGB surface format. Do not reuse `blit_aspect.wgsl` unchanged.
* Use centered Fit UV transformation and opaque black outside the source rectangle.
* Use `output_flip = mirror_preview && !mirror_output`, matching the existing pack-path orientation rule.
  The requirement is orientation parity, not a byte-for-byte pixel claim.
* Compare changes only the main Studio view; it never substitutes `CameraBase` for the popup's composited
  `preview_slot`.

### 5.3 Cadence

The popup bypasses `PreviewCadenceGovernor` while it is unminimized and presentable. This is an explicit
amendment to the existing preview-cadence policy and must be measured. Presentation remains subject to
capture/render cadence, surface availability, vsync, occlusion, and minimization; it is not unlimited FPS.
The main Studio governor remains unchanged.

## 6. Window, state, and shell contracts

* At most one popup exists. Opening an already-live popup focuses it instead of creating another.
* Use a normal resizable OS window with Close, Minimize, and Maximize enabled and no `egui` widgets.
* Approved defaults: initial logical size follows the active output preset and is clamped to
  80% of the primary monitor while preserving aspect; size resets on each Start; no settings-schema change;
  Escape does not close the popup.
* Add OS-blind `preview_window_live` state and open/close effects. CTA Stop closes the popup without
  sending a fake output stop. The tally says **Preview window on**, never **Virtual camera on**.
* Extend `greencam-io::shell` so the Quit action targets the main Studio window after that window exists.
  Implement and test Cmd+W close behavior explicitly rather than assuming AppKit handles it.
* Closing the main Studio window or completing the quit flow drops the popup before `event_loop.exit()`.
* Route resize, close, focus/occlusion, target rebind, and device-loss events for both windows. The popup
  survives resolution changes and TDR without cross-device commands.

## 7. Crate touch map

| Crate | M10 scope |
| :--- | :--- |
| `greencam-core` | No contract or enum changes. |
| `greencam-gpu` | No video-stage changes; consume existing preview-slot views. |
| `greencam-io` | Only the desktop-shell facade changes for main-window Quit/Cmd+W behavior; OS-specific code remains here. |
| `greencam-ui` | Combined-submit coordinator, popup window/backend/shader, OS-blind state/effects, multi-window routing, strings, and tests. |
| `greencam-ai` / `greencam-plugin` | No changes. |

## 8. Verification and measurement

* Unit-test the activation matrix, CTA/tally state machine, orientation truth table, Fit calculations,
  initial-size clamping, coalesced-arrival cadence, and clean-feed slot selection on every OS.
* Test combined submission with mocked presenters: at most one engine submit plus one UI submit/poll per
  frame; independent surface failures never submit a stale or cross-device command.
* On real macOS hardware, verify Window Capture/Share Window in the supported consumer matrix, focus and
  occlusion, minimization, resize/maximize, mirror/Compare, resolution changes, TDR, Close/Cmd+W, and
  Cmd+Q with an unsaved Look. Record actual consumer behavior and Screen Recording permission needs.
* Measure UI delta and the existing system gate with **median and p95**. Do not introduce estimated blit
  timings as gate numbers. Verify no popup CPU readback and no per-frame allocation growth.
* Run the repository formatting, lint, test, benchmark, documentation, and secret-scan gates; report any
  gate that cannot run locally.

## 9. Future CMIO boundary

M10b retains the CMIO Camera Extension, Swift/ObjC extension target, IOSurface/`CMSampleBuffer` handoff,
spike 9.7-1, multi-client queue testing, and the existing CMIO gates. M10 does not weaken or remove those
contracts. The preview-window mode yields when a real virtual-camera sink is enumerated.

## 10. Approval record

Approved by the user on 2026-12-28: **M10 preview before CMIO**, **GPU-resident presentation**, **no video
player/CPU decoding**, and a **combined-submit coordinator**. The cadence amendment and the window defaults
in §5.3 and §6 are approved as written. The document remains `drafting` until the repository's documentation
workflow approves it.
