---
type: plan
summary: Implement exact final window-size persistence using the existing settings store
status: drafting
date: 2026-12-22
---

# Remember Window Size Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Restore the exact final physical inner window size on the next launch and save it on every normal GreenCam exit.

**Architecture:** Add one optional physical-size field to the existing `DeviceViewPrefs` TOML envelope. Reuse `AppController` and `SettingsStore` for an atomic quit-time save; use the saved value during the existing hidden-window startup. Leave the viewport aspect lock unchanged.

**Tech Stack:** Rust, winit 0.30.13, egui, existing atomic TOML `SettingsStore`.

**Spec:** `docs/modules/m5-desktop-ui/window-size-persistence-design.md`

## Global Constraints

- Physical pixels for the saved size; missing or zero dimensions fall back to the existing 1600×1000 logical default.
- Keep `settings.toml` schema version 1; old files load `window_size` as `None`.
- Save atomically through `SettingsStore`; no new dependency, file, toggle, or continuous resize writes.
- Cover clean `CloseRequested` and controller `QuitNow`; dirty quit saves only after a confirmed Save & Quit or Discard & Quit.
- Do not save a zero-sized/minimized window; report a save failure without blocking quit.
- The aspect lock may adjust the restored size after startup, as approved.
- Native Wayland/X11 behavior requires manual verification; do not claim it from headless tests.

## Review Focus

- Legacy settings without `window_size` load `None`: `legacy_window_size_loads_none` (Task 1).
- A saved size round-trips without changing other prefs: `window_size_round_trip` and `remember_window_size_preserves_prefs` (Task 1).
- A zero-sized/minimized close leaves the previous saved size untouched: `remember_window_size_ignores_zero` (Task 1).
- Missing, zero, or invalid saved dimensions use the default; valid dimensions restore physically: `saved_initial_size` tests (Task 2).
- Dirty quit cancellation does not exit or save; confirmed `QuitNow` saves through the shared exit helper: existing quit-modal tests plus Task 2 wiring.
- A settings write failure is reported and the requested quit still proceeds: Task 2 error path; native verification remains manual.

## Task 1: Persist the saved size

**Files:**
- Modify: `crates/greencam-ui/src/app/persistence.rs`
- Modify: `crates/greencam-ui/src/app/controller.rs`
- Test: `crates/greencam-ui/src/app/persistence.rs` and `crates/greencam-ui/src/app/controller.rs` unit tests

**Interfaces:**
- Consumes: existing `DeviceViewPrefs`, `SettingsStore::save_settings`, and `AppController::prefs`.
- Produces: `DeviceViewPrefs::window_size: Option<[u32; 2]>` and `AppController::remember_window_size(&mut self, size: [u32; 2]) -> Result<(), SettingsError>`.

- [x] **Step 1: Write failing tests** for `window_size_round_trip`, `legacy_window_size_loads_none`, `remember_window_size_preserves_prefs`, and `remember_window_size_ignores_zero`.
- [x] **Step 2: Run** `cargo test -p greencam-ui window_size`; expected to fail because the field and method do not exist.
- [x] **Step 3: Implement** the optional field, its default and serde-default deserialization, and `remember_window_size`. Clone current prefs, set only `window_size`, save first, then update the in-memory prefs on success; zero dimensions are a no-op. Do not dirty the Look, push Undo, or advance `vm_revision`.
- [x] **Step 4: Run** `cargo test -p greencam-ui window_size`; expected PASS.
- [x] **Step 5: Commit** the settings and controller changes with the design document.

## Task 2: Restore at startup and save on quit

**Files:**
- Modify: `crates/greencam-ui/src/frontend/egui/window.rs`
- Test: `crates/greencam-ui/src/frontend/egui/window.rs` unit tests

**Interfaces:**
- Consumes: `DeviceViewPrefs::window_size`, `Window::inner_size`, and `AppController::remember_window_size` from Task 1.
- Produces: saved-size startup selection and one shared normal-exit helper used by both quit paths.

- [x] **Step 1: Write failing tests** for a pure `saved_initial_size(&DeviceViewPrefs) -> Option<(u32, u32)>` helper: valid saved dimensions return them; missing or zero dimensions return `None`.
- [x] **Step 2: Run** `cargo test -p greencam-ui saved_initial_size`; expected to fail because the helper does not exist.
- [x] **Step 3: Implement** `saved_initial_size` and use it in `Studio::startup`: `Some((width, height))` becomes `PhysicalSize::new(width, height)`; `None` keeps `LogicalSize::new(1600.0, 1000.0)`. Add `Studio::exit_with_remembered_size`, which reads `Window::inner_size()`, calls the controller save method, reports any error, and exits. The shared exit helper skips minimized or zero-sized windows and still exits after a save failure; replace both the clean `CloseRequested` exit and `AppEffect::QuitNow` exit with it, leaving dirty-close modal handling unchanged.
- [x] **Step 4: Run** `cargo test -p greencam-ui window_size`, `saved_initial_size`, `exit_save`, and `quit_confirmation`; expected PASS. Run the full local gates before the final commit.
- [x] **Step 5: Commit** the window wiring and this plan. Native Wayland/X11 verification remains a manual follow-up.
