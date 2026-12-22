---
type: spec
summary: Persist and restore the final physical window inner size across normal GreenCam exits
status: drafting
date: 2026-12-21
---

# Window-size persistence design

## Decision

Remember the exact final inner window size. On the next launch, GreenCam starts
with that size instead of the default 1600×1000 logical size. This includes a
size produced by the automatic viewport aspect lock.

## Behavior

* Extend the existing `settings.toml` preferences with an optional
  `window_size: [width, height]` in physical pixels. The schema remains version
  1; old files load with `None`.
* At startup, restore a present, nonzero saved size with winit `PhysicalSize`.
  A missing or invalid saved size keeps the existing default.
* On every normal exit, save the current `Window::inner_size()` through the
  existing atomic `SettingsStore`. Cover both a clean `CloseRequested` and the
  controller's `QuitNow` path; a dirty Look quit saves only after its confirmed
  Save & Quit or Discard & Quit answer.
* Do not save a zero-sized/minimized window. A size-save failure is reported
  without preventing the requested quit.

## Aspect-lock interaction

The existing resize-driven aspect lock remains unchanged. It may adjust the
restored window after startup, as accepted with the exact-final-size behavior;
this feature does not disable or bypass that lock.

## Scope and tests

Only `greencam-ui` settings, startup window creation, and normal quit handling
change. No new dependency, setting toggle, continuous resize writes, or
platform-specific window-manager code.

Tests cover old-settings compatibility, round-tripping a saved size, restoring
it at startup, and saving on both normal quit paths. Native Wayland/X11 window
behavior remains a manual verification item.
