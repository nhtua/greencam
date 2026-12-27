<div align="center">
  <img src="crates/greencam-ui/assets/GreenCam-logo.jpeg" alt="GreenCam logo" width="220" />

  <h1>GreenCam v2</h1>

  <p>
    <a href="https://github.com/nhtua/greencam/stargazers"><img src="https://img.shields.io/github/stars/nhtua/greencam?style=flat-square&amp;logo=github" alt="GitHub stars" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/github/license/nhtua/greencam?style=flat-square" alt="License" /></a>
    <a href="Cargo.toml"><img src="https://img.shields.io/badge/rust-1.92%2B-orange?style=flat-square&amp;logo=rust" alt="Rust 1.92+" /></a>
    <a href="https://github.com/nhtua/greencam"><img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-informational?style=flat-square" alt="Platforms" /></a>
    <a href="https://greencam.netlify.app"><img src="https://img.shields.io/badge/v1%20demo-greencam.netlify.app-00C7B7?style=flat-square&amp;logo=netlify&amp;logoColor=white" alt="Live v1 demo" /></a>
    <a href="https://github.com/nhtua/greencam/commits"><img src="https://img.shields.io/github/last-commit/nhtua/greencam?style=flat-square" alt="Last commit" /></a>
  </p>
</div>

**Stop fighting browser tabs, ugly green-screen fringes, or single-app webcam locks.** GreenCam turns
any ordinary webcam into a live, GPU-composited studio feed — swap your room for a sharp virtual
background, key out a green backdrop, stack animated stickers and color filters, and publish the
finished video as a **real virtual webcam** that works seamlessly across **OBS, Zoom, Discord,
Google Meet, Chrome, and any app that opens a camera**.

Built from the ground up in Rust, GreenCam keeps your video frames in VRAM from capture to output,
runs real AI person matting only when a layer actually needs it (**0 ms AI cost when idle**), and
never lets a plugin stall your frame loop. Configure it once in the studio app, click **Start**,
and pick **GreenCam** as your camera everywhere you stream or call.

## Why rewrite

The v1 app ran BodyPix in TensorFlow.js through HTML canvases. The frame loop did `drawImage` →
hidden canvas → `segmentPerson` → `toMask` → `drawMask` — a CPU readback and re-upload on every
frame — and published the result by asking OBS to screenshot a browser tab. In testing, v1 only
reached 10–15 FPS. In v2, we promise to keep camera output between 30 FPS and 60 FPS. v1 is frozen
in [`boneyard/`](boneyard/) and keeps publishing at <https://greencam.netlify.app>.

## How v2 is built

* **Frames stay in VRAM.** One frame type through the pipeline, GPU→GPU, with zero allocations in
  the render loop. CPU contact happens only at camera ingest and in the mapped readback ring.
* **4-tier AI matting + Model Manager.** Demand-driven matting behind a trait with direct
  downloads for permissive models (**BiRefNet-lite**, **PP-MattingV2-STDC1**,
  **PP-HumanSegV2-Lite**), guided manual `.onnx` import for **RVM** (GPL-3.0, never bundled or
  downloaded in-app), and custom `.onnx` support. Sleeps at **0 ms** when no enabled layer needs
  matting. Includes automatic `onnxsim` conversion and subprocess-isolated GPU cache precompilation.
* **Inference via `ort`** (ONNX Runtime, `load-dynamic`) with an execution-provider chain —
  TensorRT / CUDA / MIGraphX / ROCm / CoreML / DirectML / OpenVINO / XNNPACK / WebGPU → CPU — so
  the fastest available backend runs automatically and unsupported operators fall back cleanly.
* **Compositing in `wgpu`** (Metal / Vulkan / D3D12): a free-order layer DAG over two ping-pong
  `Rgba8Unorm` textures — virtual backgrounds, green backdrops, filters, stickers, and matte-edge
  feathering.
* **Plugins are two planes, not one.** Wasm (`wasmtime`, fuel + epoch limits) is the brain: state,
  animation curves, physics, UI parameters, *what* to draw. WGSL shader passes are the muscle:
  pixel math and blending in VRAM. Plugins receive parameters and emit draw commands; they never
  touch raw frame memory.
* **Outputs fan out** behind one trait, so the in-app preview and the virtual camera coexist:
  v4l2loopback on Linux, CMIO Camera Extension on macOS, MF virtual camera on Windows.
* **One codebase, three OSes.** The OS-facing seam is a single pair of traits: V4L2, AVFoundation and
  Media Foundation on the input side, v4l2loopback / CMIO camera extension / `MFCreateVirtualCamera`
  on the output side, with the frame handoff done natively per OS (mapped buffer ring, IOSurface,
  DXGI surface). PipeWire is a Linux backend behind that seam — it is a Linux-only project and is not
  the abstraction. `#[cfg(target_os)]` is allowed only in `greencam-io`. Design doc §9 is the contract.

Per-frame budget at 1080p60: **16.67 ms total, ~7.5–11.5 ms active**, GPU-provider assumption.
The CPU fallback has its own stated target (256px input, ≥20 FPS) — 1080p60 is not reachable on CPU.

## Status

Milestones **M0, M1, M2, M3, M4, M5, and M6** (pending merge of PR #35) are complete per
[`docs/design/06-roadmap.md`](docs/design/06-roadmap.md). Next up: **M5b** (Plugin Manager),
**M7** (Tier-2 `wasmi` + `hands` ROI tracking), and cross-OS bring-up (**M8–M10**).

> **Platform testing status:** GreenCam v2 has currently been tested **only on Arch Linux**
> (V4L2/MJPG capture, `v4l2loopback` + PipeWire virtual cameras, and AMD MIGraphX inference).
> **Ubuntu**, **Windows**, and **macOS** are next and are not yet tested on hardware.

| Crate | What it owns | Milestones | Today |
| :--- | :--- | :--- | :--- |
| `greencam-core` | frame geometry, pixel formats, budgets, mailboxes, pipeline types | M0 | **complete** |
| `greencam-io` | camera capture + virtual-camera sinks (only crate linking platform frameworks) | M1, M3, M9, M10 | **Arch Linux complete** (V4L2/MJPG capture, `v4l2loopback` + PipeWire sinks, Linux setup helper; Ubuntu/Windows/macOS next) |
| `greencam-gpu` | wgpu ingest unpack, AI downscale ring, ping-pong compositor, matte-edge blur, texture manager, YUV pack + readback ring, TDR recovery | M1–M4, M6 | **complete** |
| `greencam-plugin` | `.gcplug` discovery, manifest validation, shader lint, uniform ABI, group-1 filter assets | M4, M6 | **complete** (Tier-1 declarative incl. `green-backdrop`, `virtual-background`, `tint-color`, `image-sticker`; Tier-2 `wasmi` in M7) |
| `greencam-ui` | desktop studio app (`winit` + `egui` on `wgpu`), layer stack, inspector, AI Models tab, Model Manager modal, Look persistence | M5, M6 | **complete** |
| `greencam-ai` | `ort` wrapper, EP chain, MIGraphX cache, 4-tier matting registry, Model Manager, `hands` ROI tracking | M6, M7 | **complete for matting** (M6; `hands` ROI tracking in M7) |

A crate directory appears only when its code lands.

## Working on it

Rust **1.92+** (recommended / CI: **1.100.0**). Targets: `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`,
`x86_64-apple-darwin`, `x86_64-pc-windows-msvc`. Gates:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --workspace
```

One platform note up front: macOS virtual cameras need a signed, notarized system extension, so
unsigned dev builds use the in-app preview.

### Getting started: OS dependencies

Don't hand-install OS packages one by one. Each OS has a bootstrap script that installs and
verifies the full developer dependency set. The Linux scripts install nasm, the build chain, the
v4l2loopback virtual camera, and optionally PipeWire; the macOS script installs its own list
(Command Line Tools check, Rust wasm target, ONNX Runtime, Python venv):

```sh
scripts/bootstrap/ArchLinux.sh              # Arch / Manjaro — implemented; add --persist, --with-pipewire
scripts/bootstrap/Ubuntu.sh                 # placeholder — to be filled in by an Ubuntu dev
scripts/bootstrap/MacOS.sh                  # macOS arm64 — implemented; ONNX Runtime, Rust wasm target, Python venv
```

The Arch script is the verified reference shape; its header cites the decision record
([`docs/decisions/2026-12-18-virtual-camera-setup-helper.md`](docs/decisions/2026-12-18-virtual-camera-setup-helper.md))
as the source of truth for the distro matrix — keep both in sync.

| Read next | |
| :--- | :--- |
| Architecture, decisions, and what research verified | [`docs/greencam_architecture_design_document.md`](docs/greencam_architecture_design_document.md) |
| The docs process: metadata block, status vocabulary, the doc gate | [`docs/README.md`](docs/README.md) |
| The v2 design stack: component map, five plane specs, roadmap | [`docs/design/README.md`](docs/design/README.md) |
| Plugin developer guide: repo layouts, `manifest.toml`, starters, publishing | [`docs/plugin-developer-guide.md`](docs/plugin-developer-guide.md) |
| Plugin framework SDK: pipeline flow, data channels, Tier-1/Tier-2 ABI, limits | [`docs/plugin-framework-sdk.md`](docs/plugin-framework-sdk.md) |
| Host-OS boundary: capture, virtual cameras, install and permission states (design doc §9) | same document, §9 |
| contributor and coding-agent workflow | [`AGENTS.md`](AGENTS.md) |
| Frozen v1 app (bug fixes only) | [`boneyard/README.md`](boneyard/README.md) |

## License

Apache-2.0, same as v1. GPL-3.0 model weights (RVM) are never bundled: they are user-loaded at
runtime. `boneyard/` and the published v1 site stay Apache-2.0 too.
