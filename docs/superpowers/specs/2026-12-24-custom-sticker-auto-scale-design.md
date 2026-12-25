---
type: spec
summary: Auto-scale user-selected sticker and virtual-background images before texture upload
status: drafting
date: 2026-12-24
---

# Design: Custom Image Auto-Scale

## Intent

A user-picked high-resolution Image Sticker or Virtual Background image currently falls back to the bundled asset when source decoding exceeds the existing per-plugin budget. Scale both custom image types before the final texture budget check so they remain usable with the 1080p virtual-camera output goal.

## Goals and non-goals

- Scale custom PNG, JPEG, and animated GIF images for both Image Sticker and Virtual Background to fit inside `1920×1080`, preserving aspect ratio.
- Never upscale an image that already fits; leave the original file untouched.
- Keep bundled assets, the inspector, and the steady-state render loop unchanged.
- Preserve existing warnings and bundled fallback for corrupt files and files that still exceed resource limits after scaling.

## Constraints and approaches

The existing `greencam-gpu::texture` background decoder rejects source images before upload when compressed input, declared dimensions, or decoded bytes exceed its limits. Preprocessing and re-encoding in the UI would add disk/cache work; GPU-side sampling would not fix the source allocation failure. The selected approach is a custom-only decode policy in `greencam-gpu::texture`, using the existing `image`/`gif` stack and background worker.

Image Sticker and Virtual Background already share `PipelineSession::request_custom` and `resolve_overlay` (the latter also resolves filter assets), so one decoder change covers both plugins without plugin-specific logic.

## Design

Add a custom-asset decode path that bounds source decoding, premultiplies alpha before resizing each still image or composited GIF frame proportionally to fit the `1920×1080` bounding box without upscaling, and then applies the final per-plugin/process VRAM checks, upload, and fallback behavior. Source scratch memory must remain bounded; scaling does not raise or bypass the final texture budgets. No per-frame allocation or disk I/O is introduced.

## Verification

Regression tests cover landscape, portrait, small-image, alpha, and animated-GIF scaling, plus end-to-end custom-image tests for both Image Sticker and Virtual Background using high-resolution fixtures. The Rust formatting, lint, test, documentation, benchmark, and secret-scan gates are recorded in the implementation plan.
