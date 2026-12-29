---
type: spec
summary: Capture and sink adapters per OS, host states with remediation strings, ingest formats, spikes
status: approved
date: 2026-12-28
---

# Slice A — IO portability (`greencam-io`)

Spec sheet for the OS-facing seam. Normative source: [architecture design document](../greencam_architecture_design_document.md)
§9 (host boundary), §3 Stage 1 + Stage 5, §5 (budget), §8.2.1, §10 (AM-1 … AM-39), Appendix A; [AGENTS.md](../../AGENTS.md) (boundaries, gates).
Contract **AM-1 / AM-29 / AM-33** are FROZEN — this sheet instantiates them and does not re-open them. Every research fact carries its §-citation;
claims not groundable in those refs are marked `OPEN`.

## 1. Scope

| Item | Spec |
| :--- | :--- |
| Owner crate | `greencam-io` — the only OS-facing crate in the workspace (§9.1) |
| Exposes | `Capture`/`Output` implementations, `RawCaptureFormat`, `HostError`, `SinkState`, `PermissionState`, `SinkKind` |
| Consumes | `FrameFormat`, `FrameLayout`, `CapturedMeta`, `OutputFrame`, `YuvColorSpace` from `greencam-core`; optional `GpuFrame` from `greencam-gpu` **only** under Cargo feature `hal-interop` for M9/M10b DXGI/IOSurface spikes (AM-29, AM-34) |
| Edges | `io -> core` on the standard mapped-buffer path; optional `io -> gpu` behind `hal-interop` only (AM-29) |
| Never owns or submits | the `wgpu::Device` or `wgpu::Queue`: the Render Thread is the **Single GPU Submitter** (AM-29); Capture writes into a Render-owned `MAP_WRITE \| COPY_SRC` staging slice and Output drains an acquired slice from the 4-slot readback mailbox |
| Upstream is blind | `greencam-core` is OS-blind **and** GPU-blind: data and geometry only (AM-1) |
| Out of scope | inference (§3 Stage 2–4), plugin ABI, UI panels (§4), bridge sink bodies (§9.4) |

`FrameFormat` stays pipeline-only: `Rgba8Unorm`, `Bgra8Unorm`, `Yuyv`, `Nv12` (`crates/greencam-core/src/lib.rs`).
OS-native ingest formats are **`RawCaptureFormat`, defined inside `greencam-io`** — they never enter a pipeline signature (AM-1).

## 2. The seam (AM-1, AM-29, AM-33)

Traits are declared in `greencam-core` (no OS or `wgpu` type in any signature, §9.1, AM-29) and implemented per OS in `greencam-io`.

```rust
pub trait Capture: Send {
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError>;      // deterministic (res, fps, fmt) fallback ranking
    fn poll(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError>; // never blocks; fills Render-owned staging slot
    fn permission(&self) -> PermissionState;                                    // queryable BEFORE open (UI prompts deliberately)
}

pub trait Output: Send {
    fn kind(&self) -> SinkKind;          // Preview | VirtualCamera | Bridge — preview is a sink like any other
    fn state(&self) -> SinkState;        // AM-2/AM-9's one enum, §6 below
    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError>;
    fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError>; // Output Thread: no alloc, no block, drops if behind
}

pub struct CapturedMeta { pub seq: FrameSeq, pub pts_ns: u64, pub layout: FrameLayout, pub color: YuvColorSpace }
pub struct OutputFrame<'a> { pub seq: FrameSeq, pub pts_ns: u64, pub layout: FrameLayout, pub bytes: &'a [u8] }
```

| Seam rule | Spec |
| :--- | :--- |
| Latest-frame-wins | `poll` fills the latest frame into the Render-owned `MAP_WRITE \| COPY_SRC` staging slice; stale frames are dropped, never queued (§9.1, §9.8 CMIO stall, AM-29) |
| Capture negotiation (AM-33) | `Capture::open` applies a deterministic fallback ranking when the exact `(res, fps, format)` tuple is absent (prefer matching aspect/resolution raw YUV → MJPG → lower FPS/res), returning the actual negotiated `FrameLayout` + `YuvColorSpace` |
| `Output::submit` on the Output Thread (AM-29) | runs on the Output Thread over an **acquired** slot from the 4-slot readback mailbox (separating *published-in-mailbox* from *acquired-by-sink*, AM-29); no allocation, no `wgpu` calls, drops stale frames by design |
| No allocation window | 3-slot `MAP_WRITE \| COPY_SRC` ingest ring and 4-slot `MAP_READ \| COPY_DST` output ring are pre-sized by the Render Thread at startup/preset-change and reused (AM-29) |
| Clean shutdown (AM-33) | blocking OS capture/output waits (`VIDIOC_DQBUF`, `IMFSourceReader::ReadSample`) use `poll()`/`eventfd` or OS cancellation handles so camera switches and app exit never hang |
| OS objects | a type naming an OS object (`CMSampleBuffer`, `ID3D12Resource`, a V4L2 buffer index) appears **only** inside a `greencam-io` backend module (§9.1 rule 1) |
| HAL escape hatch | `Device::as_hal` / `Texture::as_hal` / `create_texture_from_hal`, only behind `hal-interop` in `greencam-io` + `greencam-gpu` interop (AM-10, AM-29); backend mismatch is `HostError::BackendMismatch`, surfacing in UI as `SinkState::NeedsSystemInstall` (AM-9) |
| Error shape | OS failures arrive as named `SinkState`/`HostError`, never raw `io::Error`; no panic crosses the seam (`catch_unwind` at every entry, §9.1 rule 4, AGENTS.md) |
| In-app preview | `SinkKind::Preview` — the only sink with no install/signing/registration/permission step, so it is always the degradation target (§9.1 rule 2) |

## 3. Input side per OS

| | Linux | macOS | Windows |
| :--- | :--- | :--- | :--- |
| Backend | V4L2 mmap streaming (`nokhwa` input-native, or `v4l` directly) | AVFoundation via direct `objc2-av-foundation` bindings; no `nokhwa` on macOS (AM-37) | Media Foundation capture engine via direct `windows = "0.62"` bindings (`IMFSourceReader` async callback); no `nokhwa` on Windows (§9.2, AM-38) |
| `RawCaptureFormat` | `Yuyv`, `Nv12`, `Mjpg` | `Fmt420v` (`420v`), `Fmt420y` (`420f`); every other subtype, MJPG included, is requested as `420v` and converted by AVFoundation; capture class **raw NV12 at ingest** (AM-37) | `Nv12`, `Yuy2`, `Rgb32`, `Mjpg` (§9.2) |
| Permission gate | device node access (`video` group); camera portal for sandboxed apps | TCC: `NSCameraUsageDescription`, prompt fires on **open**, not on enumerate | Capability Access Manager: today one global "let desktop apps access the camera" toggle for Win32; **Insider builds 26340.x add per-app prompts for desktop apps** (§9.2 — Insider-only) |
| Hot-plug & stable ID (AM-33) | device disappears → node gone; match by stable `v4l2_capability.bus_info` (never integer `/dev/videoN` index) | Continuity Camera / sidecar disconnects; match by `AVCaptureDevice.uniqueID` | device-change notifications; match by `MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK` (§9.2) |
| Hot-plug reaction | `DeviceLost` → enumerate on a backoff timer, reopen matching stable hardware ID; never a hot loop (§9.5 rules) | same, plus extension-owned placeholder frame so picker never shows black-and-dead (§9.3, AM-24) | same; re-acquire only after device-change notification settles (§9.2) |

**Ingest rule (all three OS, §8.2.1 / §3 Stage 1 / AM-24 / AM-29):** Capture writes raw/YUV bytes directly into a Render-owned `MAP_WRITE | COPY_SRC` staging slot (eliminating `Queue::write_buffer`'s internal `StagingBelt` copy); Render unmaps the slot and unpacks to `Rgba8Unorm` in a WGSL compute pass. **No direct YUV compute texture write**: while wgpu 31 grants `NV12` `COPY_DST` (AM-24), `NV12` has no compute storage bindings and requires per-plane `TextureAspect`, and `YUYV` is not a `wgpu` texture format at all — **an estimate of** ~0.1 ms either way (§8.2.1), measured at M1.

`nokhwa`'s default `decoding` feature is gated explicitly: it pulls mozjpeg, which needs `nasm`, and Xcode's bundled nasm is too
old (Homebrew nasm on macOS) — §3 Stage 1, §8.2.9. macOS does not use `nokhwa` (AM-37): AVFoundation decodes MJPG before
GreenCam sees the frame, and that decode cost is unmeasured. Windows does not use `nokhwa` or `turbojpeg`/`nasm`/`cmake` either (AM-38):
MJPG modes decode via Media Foundation's built-in MJPEG Decoder MFT (native NV12/YUY2 preferred first), keeping
`wire_format = Some(RawCaptureFormat::Mjpg)` so AM-25 enforces the 30 Hz gate. **USB bandwidth decides the capture mode** (AM-14): raw NV12/YUYV 1080p60 is
≈ 248.8 MB/s, above the USB2 high-speed **isochronous** ceiling of 24.6 MB/s (3 × 1024 B × 8000 microframes), so **on a USB2 webcam the only 1080p60 mode is MJPG**. MJPEG decode is a **CPU** cost
and is **priced** in design §5's **MJPG 1080p60** row (AM-14). Decode via `libjpeg-turbo` **`tjDecompressToYUV2` directly to planar YUV** (3.1–4.15 MB/frame, half the memory bandwidth of 8.3 MB RGBA and skipping CPU YUV→RGB, AM-29), never a pure-Rust baseline decoder on the hot path; chosen decode mode prints in diagnostics (AM-2).

## 4. `RawCaptureFormat` → unpack-shader mapping

| `RawCaptureFormat` | OS | bytes/px | Shader pass | Note |
| :--- | :--- | :--- | :--- | :--- |
| `Yuyv` | Linux, Windows (`Yuy2`) | 2.0 | `unpack_yuyv` | 2 px per thread; YUY2 is the same byte layout, so it shares the pass. V4L2/MSMF deliver **limited-range (Y: `16–235`, Cb/Cr: `16–240`)**; matrix uniform BT.709 for ≥720p sources, BT.601 for legacy SD (AM-17, corrected by AM-33) |
| `Nv12` | Linux, Windows | 1.5 | `unpack_nv12` | bi-planar: luma plane + half-height interleaved UV (`FrameLayout::byte_len`, core lib.rs). Same limited-range (`16–235` / `16–240`) + matrix-uniform rule as `Yuyv` (AM-17, AM-33) |
| `Fmt420v` | macOS | 1.5 | `unpack_nv12` + `range = Video` | native `420v`, and every subtype requested as `420v` (`yuvs`, `2vuy`, `dmb1` MJPG; AVFoundation converts); same plane layout as NV12, limited-range (`16–235` / `16–240`) luma/chroma coefficients; BT.709 for ≥720p, BT.601 below (AM-37) |
| `Fmt420y` | macOS | 1.5 | `unpack_nv12` + `range = Full` | native `420f`; full-range (`0–255`) coefficients; the flag is a uniform, not a second shader (AM-37) |
| `Fmt24` | macOS | 3.0 | `swizzle_rgb` | **not implemented** (AM-37): AVFoundation always offers `420v`/`420f`. Kept as a name only; was 8-bit packed triple, `24RGB`/`24BGR` (AM-2) |
| `Rgb32` | Windows | 4.0 | `swizzle_rgba` | 8BPP; byte order to `Rgba8Unorm` in the shader |
| `Mjpg` | Linux; Windows (MF built-in MJPEG Decoder MFT, AM-38); macOS (AVFoundation decodes, frames arrive as `Fmt420v`, AM-37) | variable (~0.15–1.0) | Linux: `tjDecompressToYUV2` (CPU) → `unpack_yuv`; Windows: MF MJPEG MFT → `unpack_nv12`/`unpack_yuyv` (AM-38) | Linux decodes directly into planar YUV420/422 inside the mapped staging slot (3.1–4.15 MB, **full-range `0–255` JFIF default**, AM-29, AM-33); Windows prefers native NV12/YUY2 first, decodes MJPG only via MF's built-in MFT (no `turbojpeg`/`nasm`/`cmake`), and keeps `wire_format = Some(RawCaptureFormat::Mjpg)` so AM-25 enforces the 30 Hz gate (AM-38) — charged to design §5 **MJPG 1080p60** row, measured at M1 (AM-14) |
| `Rgba8` (mock/test) | mock backend | 4.0 | none (identity) | `MockCapture` feeds this so §2 traits are testable with no shader on any OS |

Range/matrix rule (AM-17, AM-33): **limited-range (Y: `16–235`, Cb/Cr: `16–240`)** is the default for
raw YUV capture rows; **full-range (`0–255`)** applies to `Fmt420y` and MJPEG JFIF; matrix is BT.709
for ≥720p, BT.601 for legacy V4L2 SD. Range and matrix ride as **uniforms in one shader**, and the
pack passes carry the **same range/matrix uniform** as the unpack side so preview and virtual-camera
pixels agree. Output `pack_nv12` / `pack_yuyv` compute passes cut readback bandwidth by an estimated
50–62% (§3 Stage 5), measured at M3 (AM-5, AM-34).

## 5. Output side per OS

| | Linux | macOS | Windows |
| :--- | :--- | :--- | :--- |
| Virtual camera | **v4l2loopback** `/dev/videoN`, V4L2 **mmap** streaming (never `write()`) | **CMIO Camera Extension** (system extension, out of process; Swift/ObjC target — Rust cannot own it) | **Media Foundation virtual camera**, `MFCreateVirtualCamera` (§9.3) |
| Frame entry point | `V4L2_BUF_TYPE_VIDEO_OUTPUT` ring: `QUERYCAP` → `S_FMT` → `S_PARM` → `REQBUFS` → `QUERYBUF`+`mmap` → `QBUF` → `STREAMON`, then DQBUF/QBUF per frame | extension's **sink stream**: find the device by `kCMIODevicePropertyDeviceUID`, `CMIOStreamCopyBufferQueue`, `CMSimpleQueueEnqueue` of `CMSampleBuffer`s; the extension re-sends on its **source stream** | `MFVirtualCameraType_SoftwareCameraSource`, `sourceId` = CLSID of a **COM-registered media source**, `MFVirtualCameraLifetime::{Session,System}`, `MFVirtualCameraAccess::{CurrentUser,AllUsers}` (AllUsers = admin), then `Start`/`Stop`/`Remove`; min build **22000**, `mfsensorgroup.dll` (§9.3) |
| Install / registration | system prerequisite, the app never loads modules (§3 Stage 5) | codesign + notarize, app in `/Applications`, `com.apple.developer.system-extension.install` entitlement, System Extension + App Groups, admin approval; extension runs as `_cmiodalassistants` | media-source DLL registered machine-wide (`regsvr32` → HKLM, admin) because the frame server loads it from other processes; the pipeline appends "Windows Virtual Camera" to the `friendlyName`; non-admin `categories` must be a subset of `KSCATEGORY_VIDEO_CAMERA`/`VIDEO`/`CAPTURE`/`SENSOR_CAMERA`; same parameters re-open the same camera, `Remove` deletes it (§9.3) |
| Consumer reach | OBS + everything opening `/dev/videoX`; browsers also via PipeWire's `pw-v4l2` (name `pw-v4l2` in diagnostics when a V4L2 app sees no camera, §8.2.2) | every AVFoundation/CMIO client: Zoom, Teams, OBS, Chrome, Safari, FaceTime | Media Foundation **and** DirectShow consumers (frame server), Windows Camera app, browser ImageCapture (§9.3) |
| Zero-copy handoff | mapped readback ring (`wgpu::Buffer`) → WGSL-packed YUYV/NV12 → `mmap` pages; DMA-BUF stays a spike (§8.2.3, §9.3) | **IOSurface**: `CVMetalTextureCacheCreateTextureFromImage` turns the wgpu Metal texture into a `CVImageBuffer`; CoreMediaIO carries the IOSurface across the process boundary — three shipping projects report no pixel copy. **C7 checked on BOTH paths** (wgpu HAL `as_hal` + `objc2-core-video`/`apple-cf-rs` IOSurface); **spike 9.7-1 is the gate** (§9.3, §9.7) | **DXGI surface**: `MFCreateDXGISurfaceBuffer(IID_ID3D12Resource, tex, subresource, bottom_up)` → `IMFMediaBuffer` (`IMFDXGIBuffer`/`IMF2DBuffer2`); frame-server acceptance for a software camera source is a **spike, not an assumption** — **spike 9.7-2** (§9.3) |
| CPU fallback path | same mapped ring; WGSL `pack_yuyv` → DQBUF/QBUF | `CVPixelBufferCreateWithIOSurface` filled by the readback ring | `MFCreate2DMediaBuffer` NV12 filled by the readback ring (§9.3) |
| Readback ring | 4-slot `MAP_READ \| COPY_DST` mailbox ring (separating *published* from *acquired*, AM-29); Render copies GPU scratch → ring slot, drives `Device::poll`, Output reads acquired slot — no PCIe stall, never deadlocks on stalled consumer | same ring | same ring |

### Per-sink format and stride (table owned by `01`, AM-6, AM-33)

| Sink | Wire format | Stride source | Measured |
| :--- | :--- | :--- | :--- |
| `v4l2loopback` (`sink-v4l2loopback`) | `YUYV` primary — **NV12 is kernel-header conditional** (AM-24): negotiate YUYV at spike 9.7-3, keep NV12 behind a build-time check | driver-negotiated `fmt.fmt.pix.bytesperline` from `VIDIOC_S_FMT` (never assume `min_row_bytes`, AM-33) | M3 |
| CMIO sink stream (`sink-cmio`) | `NV12` carried by IOSurface (`CVMetalTextureCacheCreateTextureFromImage`) + monotonic `CMSampleTimingInfo` from `pts_ns` (AM-33) | the IOSurface bytes-per-row, reported by the extension and mirrored into `FrameLayout` | M10b |
| MF virtual camera (`sink-mf`) | `NV12` via `MFCreateDXGISurfaceBuffer` (`bottom_up`) + `IMFSample::SetSampleTime` from `pts_ns` (AM-33) | the surface pitch from `IMF2DBuffer2`, mirrored into `FrameLayout` (Elgato Facecam 1920×1080 NV12 capture stride = width = `1920` measured on build 26300; sink `IMF2DBuffer2` stride pending elevated `.msi` verification) | M9 (spike 9.7-2) |
| Preview (`SinkKind::Preview`) | `Rgba8Unorm`, zero-copy into `egui-wgpu` — no pack pass, no readback | row padding of the ping-pong target texture | M2 / M5 |
| NDI bridge (`bridge-ndi`, feature flag) | SDK-side encoding of the packed frame | SDK-side, recorded per bridge | M11 |

Gate note: every stride in this table is a number **measured at M3 (Linux) / M9 and M10b (Windows/macOS CMIO)** on real hardware (AM-6, AM-34); the
measured values are recorded in the corresponding gate row of `06-roadmap.md`, not here (AM-11). Until that gate the
table is **OPEN**. The M3 gate line also records the consumer-side queue depth (v4l2loopback `max_buffers`: **default 2**, cap 32, a module parameter — it is the consumer half of the latency floor) and the end-to-end capture→sink latency of design doc §5's latency block (AM-15).

Fallback ladder on every OS: **virtual camera → preview → "no output" with a remediation string** (§9.3).
Preview is never a special case in code (`SinkKind::Preview`, §2). On macOS M10, when no real
virtual-camera sink is enumerated, Start opens a GPU-resident popup presentation of that preview for
Window Capture or Screen Sharing. It does not register a camera, publish an `ActiveSink`, or use a
CPU readback path; the CMIO producer and spike 9.7-1 remain owned by M10b.

## 6. Host states — `SinkState` × OS (AM-2, AM-9: one UI enum, 7 names, plus the `denied_by` detail)

AM-9 fixes the two vocabularies: `SinkState` (UI-facing, 7) = `Ready`, `PermissionDenied`,
`NeedsSystemInstall`, `DeviceBusy`, `DeviceLost`, `ProducerNotConnected`, `GpuDeviceLost`;
`HostError` (seam-facing, 7) = `PermissionDenied`, `NeedsSystemInstall`, `DeviceBusy`, `DeviceLost`,
`ProducerNotConnected`, `BackendMismatch`, `GpuDeviceLost`. `HostError::BackendMismatch` (a
build/config feature-selection failure, §8.2.6) surfaces below as `SinkState::NeedsSystemInstall`
with a remediation naming the correct build — never as its own UI state.

| `SinkState` | Linux | macOS | Windows | Remediation string the UI shows |
| :--- | :--- | :--- | :--- | :--- |
| `Ready` | `/dev/video10` streaming | source stream live | camera `Start`ed | "Virtual camera is live." |
| `PermissionDenied` (carries `denied_by`: `policy` \| `tcc` \| `consent` \| `portal`) | node perms / portal denied | TCC denied (camera) | consent denied → `E_ACCESSDENIED`, also from `MFCreateVirtualCamera` | Linux: "Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in." macOS: "Camera access denied — approve GreenCam in System Settings › Privacy & Security › Camera (macOS 13+; macOS 12 and earlier: Security & Privacy › Privacy › Camera), then relaunch." Windows: "Turn on Settings › Privacy & security › Camera › Let desktop apps access your camera." (§9.5, AM-2, AM-9) |
| `NeedsSystemInstall` | loopback module absent | extension not approved | media source not registered; OS below build 22000 | Linux: "`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`". macOS: "Click **Allow** on the camera-extension prompt in System Settings › Privacy & Security (an admin password is required), then switch GreenCam on under General › Login Items & Extensions › Camera Extensions, and restart GreenCam." Windows: "Register the GreenCam media source (`regsvr32 greencam_media_source.dll`, writes HKLM) — the installer does this; or require Windows 11 build 22000 or newer." (§9.5, §9.3) |
| `DeviceBusy` | `EBUSY` | device in another process | source already acquired | "The camera is in use by another app. Close it, then Retry." (§9.5) |
| `DeviceLost` | node vanished | Continuity Camera / sidecar disconnected | device-change / unplug | "The camera disappeared. Reconnect it — GreenCam is retrying on a timer, not in a loop." (§9.5) |
| `ProducerNotConnected` | — (n/a) | sink stream not yet found (retry ~2 s cadence; the app may start before the user approves the extension) | camera not `Start`ed | macOS: "The camera extension is not ready yet. Allow it in System Settings › Privacy & Security and switch it on under General › Login Items & Extensions › Camera Extensions; GreenCam retries every 2 s." Windows: "Click Start in the I/O bar to bring up the virtual camera." (§9.5) |
| `GpuDeviceLost` | `wgpu::DeviceLost` — all OS: rebuild pipelines, drop frames by design (§8.2.6) | same | same | "The graphics device was lost. GreenCam is rebuilding pipelines and dropping frames; preview stays live." (§9.5) |

| Rule | Spec |
| :--- | :--- |
| Mapping | every OS error maps into this 7-name set **at the seam**; nothing upstream sees an OS code (§9.5) |
| One enum only | the §9.1 four-state sketch is superseded by the seven §9.5 names (AM-2, AM-9): policy denial surfaces as `PermissionDenied` with a `denied_by` detail, and §11 records the row as resolved |
| Backoff | retry on a timer (macOS cadence ~2 s); **no hot-loop retry** (§9.5) |
| Degrade | virtual camera → preview → no output, with the remediation string in the I/O bar (§4, §9.3) |
| Privilege | never ask the user to run the app as root/admin; `MFVirtualCameraAccess_CurrentUser` by default; the app never loads kernel modules (§9.5, §3 Stage 5) |

## 7. Backend layout and features

```text
crates/greencam-io/src/
  lib.rs          # traits are re-exported from core; HostError, SinkState, RawCaptureFormat
  linux.rs        # v4l2 mmap capture + v4l2loopback sink + readback ring
  shell.rs        # desktop-shell facade (feature `desktop-shell`): OS-blind functions, cfg dispatch (AM-37)
  macos/          # mod.rs, capture.rs (AVFoundation), permission.rs, setup_helper.rs, shell.rs (AM-37);
                  # CMIO sink-stream producer (IOSurface / CVPixelBuffer) lands at M10b
  windows/        # mod.rs, capture.rs (MF IMFSourceReader), permission.rs, setup_helper.rs, shell.rs (AM-38);
                  # mf_output.rs (MFCreateVirtualCamera) + windows-vcam/ COM media source DLL at M9
  mock.rs         # MockCapture + Preview sink: the headless backend, all OS
```

| Feature | Pulls | Selected by | License (advisor research pass, Dec 2026) |
| :--- | :--- | :--- | :--- |
| `backend-linux` | v4l2 ioctls via `libc`/`nix`, `nokhwa` input-native | Linux target (`greencam-io` manifest only) | `libc` MIT OR Apache-2.0; `nix` MIT; `nokhwa` **Apache-2.0 from 0.5.1** (0.5.0 and every 0.4.x are **MPL-2.0** — crates.io version list; latest 0.10.11, AM-24 closes the "verify at M1" gap, pin `≥ 0.5.1`) |
| `backend-macos` | `objc2`, `objc2-foundation`, `objc2-av-foundation`, `objc2-core-media`, `objc2-core-video`, `dispatch2`, `block2`; no `nokhwa` (AM-37). M10b adds `objc2-core-media-io` (or `apple-cf-rs`) for the CMIO sink | macOS target | `objc2-*`, `dispatch2` Zlib OR Apache-2.0 OR MIT; `block2` MIT (versions pinned after MSRV 1.92 + license check) |
| `desktop-shell` | `winit = "0.30"`; macOS: `objc2-app-kit` | `desktop` feature, forwarded by `greencam-ui` (AM-37) | `winit` Apache-2.0; `objc2-app-kit` Zlib OR Apache-2.0 OR MIT |
| `backend-windows` | `windows = "0.62"` Media Foundation capture (`IMFSourceReader`, ConsentStore probe) + `Win32::Media::MediaFoundation::{MFCreateVirtualCamera, IMFVirtualCamera, IMFCameraSyncObject, MFCreateDXGISurfaceBuffer}` + COM impls of `IMFMediaSource`/`IMFActivate` (`sink-mf-vcam`); no `nokhwa`, no `turbojpeg`/`nasm`/`cmake` (AM-38) | Windows target | `windows` MIT OR Apache-2.0 (MSRV 1.74) |
| `backend-mock` | none | default for tests and headless CI-less runs | none — no third party pulled |
| `bridge-ndi`, `bridge-syphon` | `grafton-ndi`, Syphon | off by default; `SinkKind::Bridge` only (§9.4) | `grafton-ndi` Apache-2.0 AND MIT; `syphon-rs` MIT (bundled Syphon.framework BSD-3-Clause). The **NDI SDK/runtime is proprietary** (Vizrt NDI AB): its terms **permit** bundling the NDI binaries/redist inside your own installer, keeping the DLLs in the application folder, with obligations — a link to ndi.video wherever NDI is used, and the notice "NDI® is a registered trademark of Vizrt NDI AB"; NDI **Tools** may not be redistributed. GreenCam's install model is **our policy, not the license**: the runtime is user-installed and never bundled (§9.4) |

| Rule | Spec |
| :--- | :--- |
| cfg scope | `#[cfg(target_os)]` and every other platform predicate (`unix`, `windows`, `target_family`) appear in `greencam-io` and **nowhere else** in the workspace, except reviewed allowlist entries (§9.6, AM-37) |
| Gate | `cfg_scan_only_greencam_io` fails on `cfg(target_os`, `cfg(unix`, `cfg(windows`, `cfg(not(unix`, `cfg(not(windows`, `target_family`, or a `[target.'cfg(` Cargo table outside `crates/greencam-io/`, unless the hit is on its `(path, reason)` allowlist (AM-37, `m8-for-macos/spec.md` §10) |
| Link hygiene | per-OS deps are target-gated features of `greencam-io`: a Linux build never links `windows`, a Windows build never links `objc2-*` (§9.6, AGENTS.md) |
| Targets | `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-pc-windows-msvc`; unified workspace MSRV 1.92 (AM-32) |
| `unsafe` | confined to `greencam-io` platform modules, `greencam-gpu` HAL interop, plugin FFI (AM-10); every block carries a `// SAFETY:` line; COM objects `#[repr(C)]` with compile-time size assertions and `catch_unwind` at every `extern "C"`/COM entry (§9.6) |

## 8. Budget for this slice (§5, AGENTS.md)

| Path | capture + ingest | output (pack + readback) | gate |
| :--- | :--- | :--- | :--- |
| GPU-EP machine, 1080p60, raw NV12/YUYV (USB3-class) | ≤ 1.5 ms | ≤ 1.0 ms | §5: report **median AND p95** per stage, never one run; §5 total 7.5–11.5 ms of 16.67 ms |
| GPU-EP machine, 1080p60 **captured** as MJPG (the USB2 mainstream) | ≤ 5.0 ms decode + full-frame upload — **proposed, measured at M1** (AM-14) | ≤ 1.0 ms | the same rows sum to 12.5–16.5 ms, so this is a **30 Hz output path** (AM-25): gate p95 ≤ 22 ms of a 33.3 ms period, median **and** p95, decode mode printed (AM-2). Quoting 60 fps for this row is a doc defect |
| CPU fallback, 256×256 model input | ≤ 2 ms | ≤ 2 ms | **50 ms total (≥ 20 FPS)**; §5: MODNet@256px ≈ 20 FPS, RVM@0.4 ≈ 25–29 FPS, BodyPix ≈ 10 FPS (i7-13620H, 640×480) |

| Rule | Spec |
| :--- | :--- |
| Never quoted for CPU | 16.67 ms — that is the 1080p60 GPU-EP frame budget only; a CPU-only 1080p60 fallback is not reachable (§5) |
| Instrumentation | per-stage histograms capture → ingest → … → output, `cargo bench` (criterion) against the recorded baseline (AGENTS.md) |
| Over budget | a stage over budget is a design-doc change with a written number — the budget is never quietly re-baselined (AGENTS.md) |
| Hot path | nothing allocates in the render loop; frames move GPU→GPU; whole-frame CPU copies are banned (AGENTS.md) |

## 9. Spikes owned by this slice (§9.7)

| Spike | OS | Acceptance numbers (quoted from §9.7) |
| :--- | :--- | :--- |
| 9.7-1 | macOS | wgpu Metal texture → IOSurface → `CMSampleBuffer` → sink stream → frames visible in **Zoom and OBS**; **1080p60 sustained**, per-frame **p95**, proof of **no pixel copy** (instruments: no per-frame `CVPixelBufferLockBaseAddress`) |
| 9.7-2 | Windows | `MFCreateVirtualCamera` + registered COM media source, `CurrentUser` access, **1080p60** in the Camera app, OBS, Edge; **end-to-end capture→camera latency**, and whether the frame server accepts a `MFCreateDXGISurfaceBuffer` (GPU) buffer **or forces the 2D CPU path** |
| 9.7-3 | Linux | v4l2loopback mmap write, **YUYV 1080p60**, consumed by **OBS *and* Chrome** (the `exclusive_caps=1` check) |

Each spike ends as a written conclusion appended to §9 of the design doc; the zero-copy row in §5 stays `OPEN` until its spike reports. Spike 9.7-1 is owned by **M10b**; the M10 preview window does not settle it.

## 10. Test plan

| Test | Kind | Spec |
| :--- | :--- | :--- |
| `MockCapture` feeds synthetic `Rgba8` frames through `Capture` | unit, all OS | `poll` never blocks; latest-frame-wins proven by feeding N frames with no `poll` and asserting 1 frame returns (§2) |
| `MockOutput` (`SinkKind::Preview`) + `submit` accounting | unit, all OS | zero allocations in `submit`; over-slow sink drops, never blocks (§2) |
| `RawCaptureFormat` → shader mapping vectors | unit, all OS | each §4 row against mock frames: byte_len vs `FrameLayout` (core lib.rs), stride rejection, NV12 odd-height pad |
| `SinkState` mapping table | unit, all OS | each §6 row reachable from a mock backend; `HostError` never carries a raw `io::Error` |
| `v4l2loopback_write_yuyv_1080p60` | `#[ignore]` | setup: `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1` (comment in the test, §9.6, §9.7-3) |
| `cmio_sink_stream_1080p60` | `#[ignore]` | setup: signed+notarized app in `/Applications`, extension Allowed at the Privacy & Security prompt, enabled under General › Login Items & Extensions › Camera Extensions, camera TCC grant (§9.3) |
| `mf_virtual_camera_1080p60` | `#[ignore]` | setup: `regsvr32 greencam_media_source.dll` (HKLM, admin), build ≥ 22000, camera consent on (§9.3) |
| Hot-plug / `DeviceLost` | `#[ignore]` | unplug mid-run on each OS; asserts backoff-timer retry and degrade to preview (§6 rules) |

CI here is exactly one workflow — `docs-status`, the document-status writer — and it runs no code
gate: an unrun per-OS gate is a **reported gap**, never a pass (§9.6, AGENTS.md).

## 11. Open challenges — reconciled with design doc §10 (AM-1 … AM-39)

| # | Challenge | Ground | Status |
| :--- | :--- | :--- | :--- |
| 1 | CMIO multi-client buffer-queue stalls when a third client attaches at a different cadence — the design must drop, not queue | §9.8, §3 latest-frame-wins | open, owned by M10b |
| 2 | Frame-server acceptance of a `MFCreateDXGISurfaceBuffer` (GPU) buffer for a software camera source is unproven | §9.3, spike 9.7-2 | open, owned by M9 |
| 3 | wgpu has no stable external-memory **export** API (import-only via `as_hal`/`create_texture_from_hal`; wgpu-native #621) — every OS handoff is hand-built interop | §9.8 | open, owned by M11 |
| 4 | DMA-BUF export has no sound wgpu path; stays a spike behind a feature flag | §8.2.3, §3 Stage 5 | open, owned by M11 |
| 5 | Apple `24` pixel format: 24RGB vs 24BGR is not stated in §9.2, so the swizzle row in §4 is unverified | §9.2 | **resolved by AM-2**: both `kCVPixelFormatType_24RGB` and `24BGR` are accepted ingest formats, byte order recorded per device |
| 6 | MJPEG decode is CPU work (mozjpeg + nasm on macOS) with no §8 budget line; needs a stated ingest exception | §8.2.9, §3 Stage 1 | **resolved by AM-2 (visibility) + AM-14 (charging)**: MJPG 1080p60 decode + upload is a design §5 **GPU-EP row** (proposed ≤ 5.0 ms, measured at M1) — AM-2's "CPU row only" clause superseded; decode mode prints in diagnostics |
| 13 | `Yuyv`/`Nv12` carried no YUV range/matrix rule (only the macOS 420v/420y rows did): washed-out preview, clipped highlights, preview≠sink pixels | §4, design doc §3 Stage 1 | **resolved by AM-17**: limited-range default, BT.709 ≥720p / BT.601 legacy SD, range+matrix as uniforms in one shader, identical matrix in `pack_nv12`/`pack_yuyv` |
| 14 | v4l2loopback NV12 support is kernel-header-conditional (`#ifdef`), not guaranteed | §5, §9.3 | **resolved by AM-24**: YUYV primary (unconditional), NV12 behind a build-time check; spike 9.7-3 negotiates YUYV |
| 15 | End-to-end latency (glass-to-glass) was unbudgeted; §5 rows are busy-time only, and pipeline depth (ring, sink queue) inflates user-visible latency to several frame periods | design doc §5, §9.3 | **resolved by AM-15 + AM-34**: §5 latency block (median ≤ 3, p95 ≤ 4 frame periods at the design's own depth, frame-stamp echo; the 2-period figure is an M3 stretch measurement at ring depth 2 with `max_buffers = 2`), recorded at the M3 gate line, re-run M9/M10 |
| 7 | Win32 per-app camera prompts land only in Windows 11 Insider builds (26340.x): first-run UX is a moving target | §9.2, §9.8 | open, owned by M5 |
| 8 | HKLM COM registration needs an admin installer step while `Access_CurrentUser` is our default — installer/shipping split is unresolved | §9.3, §9.8 | open, owned by M9 |
| 9 | PipeWire secondary sink (`pw-v4l2` shim, `MEDIA_CLASS=Video/Source`) ownership is not assigned to a slice | §3 Stage 5, §8.2.2 | **resolved by AM-2**: a second Linux `Output` backend inside `greencam-io` `backend-linux` (`SinkKind::VirtualCamera`, named `pipewire`), not a new plane |
| 10 | §9.1's four-state sink sketch vs the §9.5 seven named host states — needs a doc-owner ruling (§6) | §9.1, §9.5 | **resolved by AM-2/AM-9**: `SinkState` is exactly the seven §9.5 names + `denied_by` (`policy` \| `tcc` \| `consent` \| `portal`); policy denial is a detail, not an extra state; `HostError` is the seam-facing seven with `BackendMismatch` and no `Ready` |
| 11 | DirectShow source filter as the Windows fallback is named but unspecified | §3 Stage 5 | open, owned by M9 — AM-2 keeps DirectShow unspecified until spike 9.7-2 reports numbers |
| 12 | Preview-only dev builds on macOS leave the CMIO path untested in the common dev loop | §8.2.8, §9.3 | open, owned by M10b; M10 supplies the preview-window development path |
