---
type: plan
summary: Implementation plan for shared custom-image auto-scaling in Image Sticker and Virtual Background
status: approved
date: 2026-12-25
---

# Custom Image Auto-Scale Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Downscale user-selected PNG, JPEG, and GIF images for both Image Sticker and Virtual Background to fit within 1920×1080 before texture upload.

**Architecture:** Add an opt-in custom resize policy to the existing background asset decoder and texture manager. Keep bundled requests on the original policy, preserve the policy across device-loss re-decodes, and let the existing final VRAM checks and fallback path handle images that still do not fit.

**Tech Stack:** Rust 1.92, `greencam-gpu` (`image 0.25`, `gif 0.13`, wgpu 31), `greencam-ui` pipeline integration tests.

**Spec:** `docs/superpowers/specs/2026-12-24-custom-sticker-auto-scale-design.md`

## Global Constraints

- Custom PNG/JPEG/GIF only; fit inside `1920×1080`, preserve aspect ratio, and never upscale.
- The original selected file is never modified; bundled assets retain `Original` decoding.
- Keep the existing 64 MiB compressed-input cap and 16,384-pixel static-image dimension cap.
- Source decode scratch is bounded to 256 MiB; final per-plugin (32 MiB default) and process (256 MiB default) texture budgets remain authoritative.
- Scaling and decoding happen on the existing asset worker, never in the steady-state render loop; no new dependency or `unsafe` code.
- Corrupt files and post-scale budget failures retain the existing inline warning and bundled fallback.

## Review Focus

- Landscape, portrait, and already-small inputs: fit correctly without upscaling or zero dimensions — Task 1.
- A source that exceeds the final per-plugin budget but fits after scaling: decode and upload the scaled result — Task 1.
- Animated GIF disposal/compositing, alpha, delays, and frame limits: scale every composited frame without changing timing — Task 2.
- Device loss and disk re-decode: retain the custom scaling policy — Task 2.
- Image Sticker and Virtual Background share the custom path, while invalid files still fall back — Task 3.

## Task 1: Static Custom Image Scaling

**Files:**
- Modify: `crates/greencam-gpu/src/texture.rs`
- Test: `crates/greencam-gpu/src/texture.rs` unit tests

**Interfaces:**
- Consumes: existing `AssetSource`, `GpuLimits`, `DecodedAsset`, and `decode_asset`.
- Produces: `AssetResizePolicy::{Original, Fit1080p}`, private `fit_dimensions(width, height) -> (u32, u32)`, and `decode_asset_with_policy(source, limits, policy)`; existing `decode_asset` remains the `Original` wrapper.

- [x] **Step 1: Write failing dimension and static-decode tests.** Add tests for `(3840,2160) -> (1920,1080)`, `(2160,3840) -> (608,1080)`, `(100,50) -> (100,50)`, and a high-resolution PNG whose original RGBA size exceeds 32 MiB but whose `Fit1080p` result fits. Assert output dimensions, pixel length, and that `Original` still rejects the same source.
- [x] **Step 2: Run the tests and confirm they fail.** Run `cargo test -p greencam-gpu texture::tests`; expected failure is the missing policy/dimension behavior.
- [x] **Step 3: Implement the policy and static scaling.** Add the enum and dimension helper. For `Fit1080p`, use a 256 MiB source-decode ceiling, check source and destination RGBA sizes before allocation, resize the decoded RGBA image with the existing `image` crate, then premultiply and return the scaled `DecodedAsset`. Keep the existing compressed cap and final budget checks.
- [x] **Step 4: Run the tests.** Run `cargo test -p greencam-gpu texture::tests`; expected PASS.

## Task 2: GIF Scaling and Reload Policy

**Files:**
- Modify: `crates/greencam-gpu/src/texture.rs`
- Test: `crates/greencam-gpu/src/texture.rs` unit tests

**Interfaces:**
- Consumes: Task 1’s `AssetResizePolicy` and `decode_asset_with_policy`.
- Produces: `TextureManager::request_asset_with_policy(plugin_id, source, policy) -> TextureHandle`; `request_asset` delegates with `Original`. `DecodeRequest` and `AssetSlot` retain the policy for `enqueue_redecode`.

- [x] **Step 1: Write failing GIF and reload tests.** Add a two-frame high-resolution GIF test asserting scaled canvas dimensions, two layers, preserved delays, and scaled pixel length under a reduced final budget that the original GIF would exceed. Add a device-loss test proving a custom scaled PNG is still scaled after `on_device_lost` and `redecode_all_from_disk`.
- [x] **Step 2: Run the tests and confirm they fail.** Run `cargo test -p greencam-gpu texture::tests`; expected failure is the missing scaled GIF/request-policy behavior.
- [x] **Step 3: Implement GIF and request-policy propagation.** Composite GIF frames at source resolution as today, resize each composited frame to the computed output dimensions, then premultiply and accumulate only scaled slices against the existing final byte/frame limits. Store the policy in each slot and include it in initial and reload decode requests.
- [x] **Step 4: Run the tests.** Run `cargo test -p greencam-gpu texture::tests`; expected PASS.

## Task 3: Shared Pipeline Wiring and Plugin Coverage

**Files:**
- Modify: `crates/greencam-ui/src/app/pipeline.rs`
- Modify: `crates/greencam-ui/Cargo.toml` (test-only `image` dependency with `png` and `jpeg` features; already locked in the workspace)
- Create: `crates/greencam-ui/tests/custom_image_auto_scale.rs`

**Interfaces:**
- Consumes: Task 2’s `AssetResizePolicy::Fit1080p` and `TextureManager::request_asset_with_policy`.
- Produces: custom requests in `PipelineSession::request_custom` use `Fit1080p`; bundled requests in `request_bundled` remain unchanged.

- [x] **Step 1: Write failing integration tests.** Generate temporary high-resolution PNG/JPEG fixtures and configure both `image-sticker` and `virtual-background` custom file params. Assert the custom assets register without a fallback warning and that an invalid custom file still produces the existing warning/fallback. Cover both plugin kinds through the shared pipeline path.
- [x] **Step 2: Run the tests and confirm they fail.** Run `cargo test -p greencam-ui --test custom_image_auto_scale`; expected failure is the existing high-resolution decode fallback.
- [x] **Step 3: Wire custom requests to the new policy.** Change only `request_custom` to call `request_asset_with_policy(..., Fit1080p)`. Do not change overlay/filter evaluation or the render-loop asset resolution.
- [x] **Step 4: Run the integration tests.** Run `cargo test -p greencam-ui --test custom_image_auto_scale`; expected PASS.

## Task 4: Verification

- [x] Run `cargo fmt --all -- --check`.
- [x] Run `cargo clippy --locked --all-targets --all-features -- -D warnings`.
- [x] Run `cargo test --workspace`.
- [x] Run `python3 scripts/check-docs.py`.
- [x] Run `rayloc scan --staged` when changes are staged; report any unrun gate explicitly.

## Verification results

- `cargo fmt --all -- --check` — pass.
- `cargo clippy --locked --all-targets --all-features -- -D warnings` — pass.
- `cargo test --workspace` — pass, including the new shared-pipeline regression test.
- `cargo bench` — pass; this change is decode-time only and does not alter the steady-state render loop.
- `python3 scripts/check-docs.py` — 49 checked, 0 failed, 0 warnings.
- `rayloc scan --staged` — clean (no staged files); `rayloc scan --diff main` — clean across 51 files.
