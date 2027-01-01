---
type: spec
summary: Design specification for dedicated greencam-companion crate — local self-signed HTTPS + WebRTC WHIP server, QR/PIN pairing modal, Studio Dark mobile webapp (Stream + Remote Control tiles), and viewport waiting state
status: drafting
date: 2027-01-01
---

# Spec: Wi-Fi Phone Camera Streaming & Companion Webapp

**Upstream authorities:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) §5, §6, §9, §10 · [`../../design/01-io-portability.md`](../../design/01-io-portability.md) · [`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) · [`../../../AGENTS.md`](../../../AGENTS.md).

---

## 1. Objective

Enable any smartphone (iOS or Android) to stream live video into GreenCam on Linux, macOS, or Windows over local Wi-Fi with **zero mobile app installation** and **zero cloud servers**, while laying the companion-webapp foundation for future phone-based Remote Control.

### User Flow & Acceptance Criteria

1. **Source Selection:** GreenCam's Camera selector lists a cross-OS virtual source **`Streaming over Wi-Fi`** (`device_id = "wifi-camera"`).
2. **Setup Modal Opens Automatically:** Selecting `Streaming over Wi-Fi` starts GreenCam's local HTTPS + WebRTC server and opens the **Wi-Fi Camera Setup Modal** with three clear steps:
   - **Step 1 — Scan QR Code:** Displays a scannable QR code encoding `https://<lan-ip>:<port>/?pin=<PIN>` (auto-paired PIN embedded in URL), plus the copyable URL, manual PIN, and a LAN network-interface selector when multiple local IPv4 addresses exist.
   - **Step 2 — Accept Self-Signed Certificate:** Explains in plain language why the phone browser shows a certificate warning (browsers require HTTPS for camera access; GreenCam generates a local self-signed certificate so video never leaves your Wi-Fi — there is no external security risk) with exact tap steps for iOS Safari (*Show Details → visit this website*) and Android Chrome (*Advanced → Proceed*).
   - **Step 3 — Paired & Auto-Hide:** Shows live connection status (`Waiting for phone…` → `Paired`). Once the phone loads the webapp and validates the PIN, the modal automatically closes.
3. **Desktop Viewport Waiting State:** While `Streaming over Wi-Fi` is selected and before the first decoded video frame arrives (both during pairing and after the modal hides while the phone is on the landing page), the GreenCam preview viewport renders **`Waiting for camera to start`** (plus a compact button to reopen the QR setup modal if needed).
4. **Mobile Webapp Landing Page (UX/UI Design):**
   - Matches GreenCam's Studio Dark broadcast identity (`#0B0D10` obsidian stage, `#12151A` chrome, `#1A1E26` elevated surfaces, `#16A366` / `#4ADE80` signal-green tally accents, crisp 1 px hairlines, zero external CDN dependencies so it loads instantaneously offline on LAN).
   - Displays the **GreenCam logo**, brand wordmark, and a live **`● Paired`** status badge at the top.
   - Presents **two large tactile action tiles** with custom inline SVG icons and staggered entrance reveal:
     - **Tile 1 — `Stream to GreenCam app`** (primary tile with camera/broadcast icon and signal-green tally rim).
     - **Tile 2 — `Remote Control`** (secondary tile with studio control-deck icon; tapping opens a clean **`Coming soon`** view with a back button).
5. **Mobile Streaming View (Tile 1) & Orientation Lock:**
   - Tapping Tile 1 requests browser camera permission (`navigator.mediaDevices.getUserMedia({ video: ..., audio: false })`) and displays a live viewfinder preview so the user can frame their shot in either landscape (`16:9`) or portrait (`9:16`).
   - Before streaming begins, the webapp displays a confirmation modal/overlay: **"Do you want to lock this view? You cannot change orientation once streaming starts."** (showing the detected ratio: `16:9 Landscape` or `9:16 Portrait`).
   - On confirmation:
     - Acquires `navigator.wakeLock.request('screen')` when supported (iOS 16.4+ / Android Chrome, feature-detected and re-acquired on `visibilitychange`) to prevent screen sleep/auto-lock, and enters fullscreen (`requestFullscreen()` on Android Chrome / iPadOS; edge-to-edge `100dvh` with `viewport-fit=cover` on iPhone Safari, where `Element.requestFullscreen()` is unsupported).
     - Sends the locked orientation (`16:9` or `9:16`) and selected resolution (`720p30` default, toggleable to `1080p30`; no 60 fps over Wi-Fi) with the same-origin WebRTC WHIP offer (`POST /api/whip` → VP8 over UDP DTLS-SRTP; waits for ICE gathering completion with a 1.5–2 s fallback timeout; SDP Answer omits `urn:3gpp:video-orientation` CVO so the phone rotates pixels before VP8 encoding).
     - GreenCam updates the pipeline output layout to match the locked ratio (true `16:9`: `1280×720` / `1920×1080`, or true portrait `9:16`: `720×1280` / `1080×1920`), reconfiguring `IngestPipeline`, `TargetPool`, and `ModelInputPipeline` cleanly without restarting the live WebRTC session. If a virtual camera sink rejects portrait dimensions (e.g. Windows `VCAM_MAX_HEIGHT = 1080` or Linux `v4l2loopback` `S_FMT`), GreenCam explicitly stops the virtual-camera sink (no retry loop) and degrades cleanly to Preview with a dedicated portrait-fallback status banner.
   - Provides minimal auto-fading HUD controls during streaming: live tally (`● LIVE`), locked ratio badge (`16:9` / `9:16`), front/rear camera flip, **Dim Screen** OLED power-save overlay (keeps Safari/Chrome active and wake-locked while minimizing screen heat/battery), resolution toggle (`720p30` / `1080p30`), and Stop/Back.
   - On arrival of the first decoded frame, GreenCam's viewport seamlessly switches from `Waiting for camera to start` to live video flowing through the full compositor, AI matting (`LetterboxUv::fit` handles both `16:9` and `9:16`), plugins, and output sinks.
   - **Audio extensibility:** Phase 1 requests `audio: false` (avoiding unused mic prompts and iOS Safari `playAndRecord` Bluetooth degradation). The `str0m` session layout remains ready to accept an Opus audio track when a future Record-to-File sink is added.

---

## 2. Tech Stack & License Compliance

All new dependencies are permissively licensed (compatible with GreenCam's `Apache-2.0` core; zero GPL/AGPL) and honor workspace MSRV `1.92`:

| Component | Crate / Technology | License | Why |
| :--- | :--- | :--- | :--- |
| Dedicated companion crate | `crates/greencam-companion` (new workspace member) | Apache-2.0 | Separates local HTTPS server, self-signed TLS, WebRTC WHIP ingest (`impl Capture`), embedded mobile webapp (`assets/index.html`), and future **Remote Control** endpoints from `greencam-io` (which remains strictly OS hardware capture & virtual-camera sinks). Depends only on `greencam-core`; zero `#[cfg(target_os)]`. |
| LAN IPv4 discovery | `if-addrs` + `std::net::UdpSocket` | MIT OR Apache-2.0 | Cross-platform active LAN IPv4 enumeration without platform `#[cfg]` predicates outside `greencam-io`. |
| Self-signed TLS cert | `rcgen` | MIT OR Apache-2.0 | Generates X.509 cert with SAN entries for detected LAN IPv4 addresses; persisted per-machine in GreenCam's OS app data dir (`0600` key perms via `greencam-io` OS helper on Unix), bound to a deterministic preferred port (`8443`, probing `8443..=8453` before ephemeral fallback), and regenerated only if LAN IP changes or cert expires. |
| Local HTTPS server | `tokio` + `rustls` (already in `Cargo.lock`) + `tokio-rustls` + `httparse` | MIT OR Apache-2.0 | Uses explicit `rustls::crypto::aws_lc_rs::default_provider()` (avoiding dual `aws-lc-rs`/`ring` provider panics) and bounded `httparse` HTTP/1.1 framing (64 KiB body cap) to serve `assets/index.html`, `/logo.png` (shared bytes from `greencam-ui`), and same-origin `/api/pair`, `/api/whip`, `/api/stop`, `/api/remote` endpoints with in-memory `Authorization: Bearer <token>` auth. |
| WebRTC transport | `str0m` (`default-features = false, features = ["aws-lc-rs"]`) | MIT OR Apache-2.0 | Pure-Rust sans-I/O WebRTC (ICE, DTLS, SRTP, VP8 RTP depacketization) pinned to `aws-lc-rs` (already locked; zero OpenSSL), configured VP8-only (`clear_codecs().enable_vp8(true)`) with CVO stripped. Runs on a dedicated background thread. |
| Video decoding | `vp8-decoder` (pure Rust, RFC 6386, SSE2/NEON SIMD; `libvpx` BSD-3-Clause fallback only if 1080p30 benchmark exceeds budget) | `(MIT OR Apache-2.0) AND BSD-3-Clause` | Patent-free VP8 compatible with Apache-2.0 (BSD-3-Clause notice retained in release distributions), zero C/C++ system toolchain across Linux/macOS/Windows, and decodes directly to `PlanarYuv420` (I420) for `greencam-gpu`'s existing `UnpackInputFormat::PlanarYuv420` WGSL compute shader. |
| QR code generation | `qrcode` (`default-features = false`, optional under `frontend-egui`) | MIT OR Apache-2.0 | Produces raw boolean module matrix painted directly with `egui::Painter::rect_filled` (crisp at all DPI scales, zero extra image crates; keeps `--no-default-features` clean). |
| Mobile webapp | Embedded static `crates/greencam-companion/assets/index.html` (HTML5 + CSS3 + vanilla ES2022 JS + inline SVGs + shared `/logo.png`) | Apache-2.0 | Zero build toolchain, zero external CDN requests, instant LAN load, embedded via `include_str!`. |

---

## 3. Commands

```sh
# Format check
cargo fmt --all -- --check

# Workspace lint (deny warnings)
cargo clippy --locked --all-targets --all-features -- -D warnings

# Targeted parallel tests for changed files/crates
python3 scripts/test-launcher.py

# UI framework-independence gate
cargo test -p greencam-ui --no-default-features

# Docs metadata + links + tables gate
python3 scripts/check-docs.py --strict

# Secret scan before commit
rayloc scan --staged
```

---

## 4. Project Structure

```text
Cargo.toml                               # Add `crates/greencam-companion` to `[workspace] members` when code lands

crates/greencam-core/
└── src/
    └── layer.rs                         # Add `OutputOrientation` (`Landscape` / `Portrait`) + `dimensions_for(orientation)`

crates/greencam-companion/               # NEW dedicated crate: WebRTC camera server + Companion webapp + Remote Control
├── Cargo.toml                           # Depends ONLY on `greencam-core` + permissive net/TLS/WebRTC/VP8 deps
├── assets/
│   └── index.html                       # Self-contained Studio Dark mobile webapp (landing + camera + lock + coming-soon)
├── benches/
│   └── vp8_decode.rs                    # Criterion benchmark for 720p30 and 1080p30 VP8 -> PlanarYuv420 decode
└── src/
    ├── lib.rs                           # Public API: `WIFI_CAMERA_DEVICE_ID`, `CompanionConfig`, `CompanionState`, `open_companion_capture`
    ├── capture.rs                       # `CompanionCapture` implementing `greencam_core::Capture` + one-slot newest-frame mailbox
    ├── cert.rs                          # Self-signed X.509 generation, SAN IP management, PEM persistence in OS data dir
    ├── net.rs                           # Active LAN IPv4 enumeration (`if-addrs`) & preferred interface heuristic
    ├── server.rs                        # Local HTTPS server (static webapp, `/logo.png`, `/api/pair`, `/api/whip`, `/api/stop`, `/api/remote`)
    ├── webrtc.rs                        # `str0m` UDP ICE/DTLS/SRTP session + VP8 RTP depacketizer
    ├── decode.rs                        # VP8 -> `PlanarYuv420` (I420) decode via `vp8-decoder`
    └── remote.rs                        # Remote Control API contract & Phase 1 `Coming soon` (`501`) handler; Phase 2 command channel

crates/greencam-io/
└── src/
    └── host.rs                          # Optional 1-fn OS helper `restrict_private_file_permissions(&Path)` (`0600` on Unix) — OS hardware capture/output untouched

crates/greencam-ui/
├── Cargo.toml                           # Depend on `greencam-companion` + `qrcode` (default-features = false)
└── src/
    ├── app/
    │   ├── keys.rs                      # Frozen `StrKey` entries for Wi-Fi modal steps, waiting text, errors
    │   ├── i18n.rs                      # English copy for all new `StrKey` entries
    │   ├── port.rs                      # Expose `CompanionSessionState` + LAN IP selection on `PipelinePort`
    │   └── pipeline.rs                  # Dispatch `WIFI_CAMERA_DEVICE_ID` to `greencam-companion` (passing `LOGO_ICON_PNG`) & poll status
    └── frontend/egui/
        ├── panels/
        │   ├── mod.rs                   # Orientation-aware `output_preset_layout(height, orientation)`
        │   ├── viewport.rs              # Add `ViewportSource::WaitingForPhone` ("Waiting for camera to start")
        │   └── wifi_modal.rs            # Dedicated 3-step `wifi_setup_modal` (QR + cert guide + live paired status)
        └── window.rs                    # Auto-open modal on selecting `wifi-camera`, auto-hide on paired, apply locked `16:9`/`9:16` ratio
```

Dependency boundaries remain strictly one-way and acyclic: `greencam-ui` → {`io`, `companion`, `ai`, `plugin`, `gpu`} → `greencam-core`. `greencam-companion` depends **only** on `greencam-core` (zero `wgpu`, `egui`, `greencam-io`, or OS framework deps). No `#[cfg(target_os)]` / `#[cfg(unix)]` / `[target.*]` appears outside `greencam-io` (passing `cfg_scan_only_greencam_io`).

---

## 5. Code Style & Seam Contracts

All hot-path and UI boundaries follow existing GreenCam conventions: zero allocations in `Capture::poll`, zero inline display strings in `egui` panels (every label comes from `StrKey`), and `LatestFrameSlot` decoupling between the background decoder thread and the render loop.

```rust
// crates/greencam-companion/src/lib.rs
pub const WIFI_CAMERA_DEVICE_ID: &str = "wifi-camera";
pub const WIFI_CAMERA_LABEL: &str = "Streaming over Wi-Fi";

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompanionSessionState {
    /// HTTPS server listening; waiting for phone to scan QR and POST `/api/pair`.
    AwaitingPairing {
        url: String,
        pin: String,
        selected_ip: String,
        available_ips: Vec<String>,
    },
    /// Phone loaded webapp and passed PIN verification; modal auto-hides.
    PairedWaitingForStream,
    /// Active WebRTC stream producing decoded frames at the locked orientation.
    Streaming {
        width: u32,
        height: u32,
        orientation: greencam_core::OutputOrientation,
    },
    /// Bind or fatal server error mapped to a user-readable message.
    Error(String),
}
```

- **Future Remote Control seam (`crates/greencam-companion/src/remote.rs`):** Phase 1 defines `RemoteCommand` (stubbed behind `/api/remote` returning `501 Not Implemented` / `{ "status": "coming_soon" }`) so Phase 2 can add Look switching, Layer visibility toggles, and Virtual Camera Start/Stop without touching `greencam-io` or changing the pairing/TLS architecture.
- **`Capture::poll` & dynamic geometry contract:**
  - Before the first decoded frame arrives, `Capture::poll` returns `Ok(None)` without blocking.
  - `IngestPipeline` for `WIFI_CAMERA_DEVICE_ID` pre-sizes its 3-slot staging ring to `max(layout.byte_len(), 1920 * 1080 * 3 / 2)` (3,110,400 B) so toggling `720p30 ↔ 1080p30` or starting in portrait (`720×1280` / `1080×1920`) never overflows `slot_bytes` or triggers `HostError::DeviceLost`.
  - When a decoded frame's `(width, height)` differs from `IngestPipeline`'s current dimensions, the capture worker pauses writes and emits `CaptureStatus::GeometryChanged { layout }` to `PipelineSession::tick_render`, which calls `engine.reconfigure_capture(width, height, max_frame_bytes)` and returns `CaptureThreadCmd::NewWriter(writer)`—preserving the live HTTPS/WebRTC session without `DimensionMismatch` / TDR loops.
- **Orientation & virtual-camera fallback contract:** Orientation (`16:9` Landscape or `9:16` Portrait) is locked before streaming starts; switching between `720p30` and `1080p30` preserves the locked aspect ratio (`1280×720` ↔ `1920×1080`, or `720×1280` ↔ `1080×1920`). When `9:16` is locked, GreenCam updates `PipelineConfig.output_orientation` (rebuilding `TargetPool`, `output_ring`, and AI `ModelInputPipeline` `LetterboxUv` via `PipelineStructureKey`) and reconfigures active output sinks. If a virtual-camera sink rejects portrait dimensions (e.g., Windows `VCAM_MAX_HEIGHT = 1080` returning `BackendMismatch` or Linux `v4l2loopback` returning `DeviceLost`), `greencam-ui` explicitly stops the virtual-camera sink without arming retries and shows a dedicated portrait Preview-fallback banner.
- **Clean shutdown:** Switching away from `Streaming over Wi-Fi` or closing GreenCam drops `CompanionCapture`, which signals a cancellation token to close the HTTPS TCP listener, UDP socket, and decoder thread immediately (no lingering open ports).

---

## 6. Testing Strategy

| Test Level | Target | What Is Verified |
| :--- | :--- | :--- |
| **Unit (`greencam-companion`)** | `cert`, `net`, `server`, `remote` | Self-signed cert contains requested IPv4 SANs and reloads from disk; invalid/missing PIN returns `401`; valid PIN transitions state to `PairedWaitingForStream` and sets session token; rate-limiting rejects brute-force PIN guesses; `/api/remote` returns `501` (`coming_soon`); server shuts down cleanly on drop. |
| **Unit (`greencam-companion`)** | `decode`, `capture`, `webrtc` | VP8 test bitstream decodes to expected `PlanarYuv420` dimensions and byte length (both `16:9` and `9:16`); `Capture::poll` returns `Ok(None)` before first frame and copies latest frame with zero allocation once ready; oversized frame does not overflow `dst`. |
| **Unit (`greencam-core` + `greencam-ui`)** | `layer.rs`, `panels/mod.rs`, `wifi_modal.rs`, `viewport.rs`, `keys.rs` | `OutputPreset::dimensions_for(Portrait)` returns `(360, 640)` / `(720, 1280)` / `(1080, 1920)`; selecting `wifi-camera` opens setup modal; QR matrix encodes exact `https://<ip>:<port>/?pin=<PIN>`; transitioning to `PairedWaitingForStream` auto-hides modal; `ViewportSource::WaitingForPhone` renders `"Waiting for camera to start"`; `host_state_and_boundary_gates` (`string_table_lint`) and `ui_boundary_scan` pass with zero inline string literals and zero OS cfgs. |
| **Manual / Hardware E2E (`#[ignore]`)** | Real iPhone (iOS Safari) + Real Android (Chrome) on 5 GHz LAN | Scan QR → accept self-signed cert (persists across restart) → landing page shows GreenCam logo + Paired + 2 tiles → Tile 2 shows Coming soon → Tile 1 prompts camera permission, shows orientation-lock confirmation (`16:9` / `9:16`), acquires Wake Lock, streams VP8 live video into GreenCam preview & virtual camera; measure median & p95 decode/frame time at `720p30` and `1080p30` against the 30 Hz gate (≤ 22 ms). |

---

## 7. Boundaries

- **Always do:**
  - Keep all video/audio traffic strictly on local LAN (zero external STUN/TURN, zero external CDN scripts/fonts).
  - Require PIN validation before accepting WebRTC offers (`POST /api/whip`).
  - Keep `Capture::poll` non-blocking, latest-frame-wins, and allocation-free.
  - Serve webapp and signaling from the **exact same HTTPS origin and port**.
  - Route every UI string through `StrKey` / `StringTable` and pass `ui_boundary_scan` + `check-docs.py --strict`.
  - Measure and report median + p95 frame-time numbers before merging any hot-path capture code.
- **Ask first:**
  - Adding any crate outside the list in §2 (`rcgen`, `tokio-rustls`, `httparse`, `str0m`, `vp8-decoder`, `if-addrs`, `qrcode`) or bumping MSRV past `1.92`.
  - Persisting TLS private keys outside GreenCam's standard OS data directory.
  - Changing §5 latency gates or adding a new `HostError` / `SinkState` variant (frozen per AM-9).
- **Never do:**
  - Introduce any GPL/AGPL dependency (e.g., GPL FFmpeg builds).
  - Leave the HTTPS/UDP listener running when `Streaming over Wi-Fi` is not the active camera source.
  - Add `#[cfg(target_os)]` outside `greencam-io` or egui imports inside `greencam-ui::app`.
  - Skip tests, silence clippy warnings, or commit secrets/private keys.

---

## 8. Success Criteria

1. Selecting **`Streaming over Wi-Fi`** in GreenCam opens the 3-step Setup Modal with a working QR code (auto-paired PIN), self-signed certificate guidance, and live pairing state.
2. Scanning the QR code on iOS Safari or Android Chrome and accepting the self-signed warning loads the Studio Dark GreenCam webapp showing the logo, **`Paired`** status, **`Stream to GreenCam app`** tile, and **`Remote Control`** tile (`Coming soon`), while automatically dismissing the desktop setup modal.
3. GreenCam's viewport displays **`Waiting for camera to start`** until the user taps **`Stream to GreenCam app`** and approves browser camera access.
4. Once approved and orientation-locked (`16:9` or `9:16`), the phone enters fullscreen (or edge-to-edge `100dvh` + Wake Lock on iPhone), streams VP8 video (`720p30` default, `1080p30` toggle) over LAN WebRTC into GreenCam's orientation-matched compositor and output sinks, and stays within the **30 Hz compressed capture gate (p95 ≤ 22 ms active frame time)** with zero per-frame allocations in `Capture::poll`.
5. All workspace verification gates (`cargo fmt`, `cargo clippy`, `scripts/test-launcher.py`, `scripts/check-docs.py --strict`, `rayloc scan --staged`) pass.

---

## 9. Resolved Design Decisions

1. **Dedicated Crate (`greencam-companion`):** Local HTTPS server, WebRTC WHIP ingest, embedded mobile webapp (`assets/index.html`), and future Remote Control live in a dedicated `crates/greencam-companion` workspace crate (joining `[workspace] members` when Wave 1 code lands) rather than `greencam-io`, keeping `greencam-io` strictly for OS hardware capture & virtual-camera sinks.
2. **Audio:** `audio: false` in Phase 1 (video-only `getUserMedia`, keeping `str0m` structured to accept an Opus audio track when a future Record-to-File sink lands).
3. **Resolution & Portrait Support:** Default `720p30` with a `1080p30` toggle (no 60 fps over Wi-Fi). Orientation (`16:9` or `9:16`) is confirmed and locked on the phone before streaming starts, and GreenCam's pipeline updates to true portrait (`720×1280` / `1080×1920`) when `9:16` is locked.
4. **Certificate & Port Persistence:** Self-signed TLS certificate and private key are persisted in GreenCam's OS app data directory (`0600` key perms on Unix via `greencam-io` helper) and bound to a deterministic preferred port (`8443`, probing `8443..=8453`) so the HTTPS origin stays stable across GreenCam restarts (avoiding re-prompts reliably on Android Chrome and within Safari's exception lifetime on iOS), rotating only when LAN IPs change or the certificate expires.
5. **Codec & License:** VP8 via pure-Rust `vp8-decoder` (`(MIT OR Apache-2.0) AND BSD-3-Clause`; BSD-3-Clause notice preserved in distributions) for strict Apache-2.0 compatibility and zero C toolchain friction, with `libvpx` (`BSD-3-Clause`) reserved only if measured 1080p30 decode exceeds the 30 Hz budget.
