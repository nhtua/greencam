---
type: research
summary: Measured M8 and M9 Windows 11 results — host baseline, DX12/Vulkan GPU benches, ORT 1.32.0 WebGPU timings, Media Foundation capture probe, M9 virtual camera deliverables, and remaining pre-merge gaps
status: drafting
date: 2026-12-27
---

# M8 + M9 Results — Windows 11

Tasks: [`plan.md`](plan.md) · Findings and contract: [`spec.md`](spec.md) ·
Index: [`README.md`](README.md) · Seam contract:
[`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md)
§9.7 · IO slice: [`../../design/01-io-portability.md`](../../design/01-io-portability.md) §5.

## 1. Host baseline

| Item | Value |
| :--- | :--- |
| OS | Windows 11 x86_64 (NT `10.0.26300.0`) |
| GPU | AMD Radeon AI PRO R9700 (`0x7551`, driver `32.0.32031.5009`) |
| Camera | Elgato Facecam (`VID_0FD9&PID_0078`) |
| Rust | `rustc 1.101.0` |
| C++ / SDK | MSVC `14.44.35207`, Windows 11 SDK |
| Python | `3.12.10` |
| .NET SDK | `8.0.428` |
| Smart App Control | `2` (Evaluation) |

## 2. GPU verification (Task 3, `GPU-1`)

All `greencam-gpu` tests passed on both DX12 and Vulkan. `TIMESTAMP_QUERY` is supported on this
adapter/driver.

Vulkan 1080p benchmarks (median / p95):

| Benchmark | Median (ms) | p95 (ms) | Status vs §5 budget |
| :--- | ---: | ---: | :--- |
| `composite_5layers_1080p` | 0.400 | 0.550 | PASS |
| `composite_10layers_1080p` | 0.550 | 0.950 | PASS |
| `pack_nv12_1080p` | 0.200 | 0.300 | PASS (pack only) |
| `pack_yuyv_1080p` | 0.200 | 0.950 | PASS (pack only) |
| `readback_ring_1080p` | 0.650 | 3.000 | **OVER** (p95 `3.000 ms` vs `1.0 ms` output gate) |

## 3. AI / ONNX Runtime (Task 4, `AI-1`)

* `Microsoft.ML.OnnxRuntime.DirectML` freezes at `1.24.4` and is incompatible with `ort 2.0.0-rc.15`
  (`api-29`).
* Verified stack: **`onnxruntime-win-x64-1.32.0.zip`** + **`Microsoft.ML.OnnxRuntime.EP.WebGpu`
  `0.6.0`**. Exact URLs, SHA-256 digests, and companion DLL notes are recorded in
  [`spec.md`](spec.md) §8.1.
* `scripts/simplify-onnx-model.py --ben3-side 512` passed on Python `3.12.10` (`2215` → `709`
  nodes).

| Model | WebGPU median / p95 (ms) | Relative to CPU |
| :--- | ---: | :--- |
| `PP-HumanSegV2-Lite` | 3.84 / 6.71 | ~1× (CPU: 3.61 / 6.63 ms) |
| `PP-MattingV2-STDC1` | 17.14 / 44.03 | ~10× faster than CPU |
| `BEN3-512` | 74.76 / 97.16 | ~46× faster than CPU |

## 4. Camera capture probe (Task 12)

* Elgato Facecam (`VID_0FD9&PID_0078`) enumerates with permission state `Granted`.
* Negotiates `1920×1080` NV12 with measured stride = width = **`1920`** (recorded in
  [`../../design/01-io-portability.md`](../../design/01-io-portability.md) §5).
* Delivers frames cleanly with immediate `IMFSample` release and drop `flush_done=true`.
* **Observed stall:** frame delivery stalled at **0.2–0.7 Hz** across all 5 tested modes, even in a
  minimal synchronous `IMFSourceReader` probe. This points to a USB/hardware issue or a build
  `26300` Frame Server quirk rather than a GreenCam async-callback bug.
* Full 300-frame `capture_mf_1080p` and system-gate runs (`host_capture_system_gate_p95`,
  `host_capture_total_active_p95`, `preview_demo_windows`) are **deferred** pending a camera/port
  check confirming a 30/60 Hz stream.

## 5. M9 virtual camera & packaging deliverables (Tasks 17–20, 22–23)

* `vcam_shm.rs`: zero-`unsafe` `#[repr(C)]` seqlock ring header, QPC heartbeat, and slot math.
* `greencam_media_source.dll` (`crates/greencam-io/windows-vcam/`): builds with zero warnings.
* `MfVirtualCameraOutput`: `MFCreateVirtualCamera` output sink with lazy IPC attach and
  self-capture filter.
* WiX v5 `.msi` packaging (`packaging/windows/GreenCam.wxs`, `scripts/package-windows-msi.ps1`).
* Windows CI and Release workflows landed (`.github/workflows/ci.yml`,
  `.github/workflows/release.yml`).
* Architecture status note (spike 9.7-2): the 2D CPU `MFCreate2DMediaBuffer` seqlock ring baseline
  shipped in Wave D; `hal-interop` DXGI remains an optional follow-up.

## 6. Remaining gaps before PR merge

* Run `rayloc scan --staged` from WSL/Linux/macOS (rayloc does not run on Windows; see
  [`../../../AGENTS.md`](../../../AGENTS.md)).
* Install the `.msi` elevated to verify live Frame Server loading, the per-consumer matrix
  (Windows Camera app, Edge/Chrome, OBS, Teams, Zoom), and `mf_virtual_camera_1080p60`.
* Re-test `capture_mf_1080p` and the system-gate benchmarks once a sustained 30/60 Hz webcam stream
  is confirmed on this host.
* Decide whether to open a follow-up for `readback_ring_1080p` p95 (`3.000 ms` vs `1.0 ms` output
  gate) on Windows AMD.
