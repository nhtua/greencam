---
type: plan
summary: Parallel subagent implementation plan for dedicated greencam-companion crate (WebRTC WHIP camera server, Studio Dark companion webapp, future Remote Control seam, portrait pipeline, and desktop UI)
status: drafting
date: 2027-01-01
---

# `greencam-companion` (Wi-Fi Phone Camera & Remote Control) — Parallel Subagent Plan

> **For agentic workers:** Execute wave-by-wave using `se-swarm` (`workspace: "share"` for parallel waves, `workspace: "inherit"` for sequential integration waves). Within any parallel wave, every worker owns strictly disjoint **Exclusive Write** files—never modify files outside your assigned slice.

**Spec:** [`../specs/2027-01-01-wifi-phone-camera-design.md`](../specs/2027-01-01-wifi-phone-camera-design.md)
**Webapp UI/UX Design:** [`../specs/2027-01-01-wifi-webapp-ui-ux.md`](../specs/2027-01-01-wifi-webapp-ui-ux.md)
**Tech Stack:** Rust 1.92 (`greencam-core`, `greencam-gpu`, new `greencam-companion`, `greencam-ui`), `rcgen`, `if-addrs`, `tokio-rustls` (reusing locked `tokio` + `rustls` with explicit `aws-lc-rs` provider), `httparse`, `str0m` (`aws-lc-rs`), `vp8-decoder`, optional `qrcode`, embedded static `assets/index.html`.

---

## Global Constraints & Swarm Execution Rules

- **Dedicated crate architecture:** All local HTTPS, TLS, WebRTC WHIP, VP8 decode, embedded mobile webapp, and future **Remote Control** code lives in **`crates/greencam-companion`** (depends only on `greencam-core`; zero `wgpu`, `egui`, or `greencam-io` dependencies). `greencam-io` stays strictly for OS hardware capture and virtual-camera sinks.
- **License boundary:** Apache-2.0 workspace; only permissive dependencies (`MIT`, `Apache-2.0`, `(MIT OR Apache-2.0) AND BSD-3-Clause` for `vp8-decoder`, retaining BSD-3-Clause notice in distributions). Zero GPL/AGPL crates.
- **OS & UI boundaries:** Zero `#[cfg(target_os)]`, `#[cfg(unix)]`, `#[cfg(windows)]`, or `[target.*]` outside `greencam-io` (enforced by `cfg_scan_only_greencam_io` in `crates/greencam-core/tests/cfg_and_abi_gates.rs`); zero `egui`/`winit` imports in `greencam-ui::app`; zero inline user-facing string literals in `egui` panels (all display copy via `StrKey` / `StringTable`).
- **Hot-path discipline:** Zero allocations in `Capture::poll`; background decode writes into a pre-allocated one-slot newest-frame mailbox (`PlanarYuv420`). Target the 30 Hz compressed capture gate (total active frame time p95 ≤ 22 ms).
- **Zero-discovery `se-swarm` hygiene:**
  - Wave 1 lands `OutputOrientation`, creates `crates/greencam-companion` (joining root `Cargo.toml` `[workspace] members` and updating `AGENTS.md` + design doc §6), locks `Cargo.lock`, and registers all `StrKey` entries sequentially so parallel workers in Waves 2 and 3 never touch shared manifest, lock, or barrel files.
  - Each worker reads only its listed `Write` + `Read-only Refs`, runs only its slice `Verify` command, and posts a 1-line `PASS` summary.
  - Coordinator lands each parallel `share` wave into the main workspace, kills completed wave workers, and passes the wave checkpoint before spawning the next wave.

---

## Wave & Dependency Graph

```text
Wave 1 (Foundation — Sequential, workspace manifest & shared contracts)
  Task 1: Core + GPU Portrait Orientation (`greencam-core`, `greencam-gpu`)
  Task 2: Create `crates/greencam-companion` Skeleton + `Cargo.toml`/`Cargo.lock` + UI `StrKey`s + `greencam-io` private-file helper
         │
         ▼  [Checkpoint 1: Workspace compiles cleanly with new crate & contracts; cfg_scan_only_greencam_io passes]
Wave 2 (Parallel Fan-Out — 4 Disjoint `share` Workers inside `crates/greencam-companion/`)
  ├── Task 3 (Slice 2A): TLS Cert Persistence + LAN IPv4 Discovery (`cert.rs`, `net.rs`)
  ├── Task 4 (Slice 2B): Pure-Rust VP8 Decoder + Benchmark (`decode.rs`, `benches/vp8_decode.rs`)
  ├── Task 5 (Slice 2C): Studio Dark Mobile Companion Webapp (`assets/index.html`)
  └── Task 6 (Slice 2D): `str0m` WebRTC ICE/DTLS/SRTP + VP8 RTP (`webrtc.rs`)
         │
         ▼  [Checkpoint 2: Land Wave 2, companion unit tests pass, VP8 720p/1080p bench verified]
Wave 3 (Parallel Fan-Out — 3 Disjoint `share` Workers)
  ├── Task 7 (Slice 3A): HTTPS Server + Remote Control Stub + `CompanionCapture` (`greencam-companion/src/{server,remote,capture,lib}.rs`)
  ├── Task 8 (Slice 3B): 3-Step Wi-Fi Setup Modal + QR Painter (`greencam-ui/src/frontend/egui/panels/wifi_modal.rs`)
  └── Task 9 (Slice 3C): Viewport Waiting State + Portrait Preview Window (`greencam-ui/src/frontend/egui/panels/viewport.rs`, `app/preview_window.rs`)
         │
         ▼  [Checkpoint 3: Land Wave 3, companion + ui component tests pass]
Wave 4 (Sequential Integration — `inherit` Worker)
  Task 10: Wire `greencam-companion` into `greencam-ui` (`port.rs`, `pipeline.rs`, `panels/mod.rs`, `window.rs`, `tests/wifi_phone_camera_flow.rs`)
         │
         ▼  [Checkpoint 4: End-to-end integration tests & @reviewer diff audit pass]
Wave 5 (Verification & Hardware QA — Coordinator + Reviewer)
  Task 11: Full Workspace Gates, Perf Measurement, Security Audit, Manual iOS/Android E2E
```

---

## Wave 1 — Shared Contracts & New Crate Bootstrap (Sequential)

### Task 1: Core & GPU Portrait Orientation (`OutputOrientation`)

**Description:** Extend `greencam-core` and `greencam-gpu` so GreenCam's pipeline natively supports true portrait dimensions (`360×640`, `720×1280`, `1080×1920`) alongside landscape (`640×360`, `1280×720`, `1920×1080`), rebuilding `TargetPool` cleanly when orientation changes.

**Exclusive Write:**
- `crates/greencam-core/src/layer.rs` (`OutputOrientation`, `OutputPreset::dimensions_for`, `PipelineConfig::output_orientation` + `output_dimensions`)
- `crates/greencam-core/src/lib.rs` (re-export `OutputOrientation`)
- `crates/greencam-gpu/src/targets.rs` (`TargetPool::new_with_orientation`)
- `crates/greencam-gpu/src/compositor/mod.rs` + `crates/greencam-gpu/src/compositor/frame_loop.rs` + `crates/greencam-gpu/src/recovery.rs` (`PipelineStructureKey` includes `output_orientation`; `recovery.rs:948` bumps `target_generation` & invalidates `output_ring` on orientation change; `recovery.rs:1006` passes `config.output_dimensions()` to `ModelInputPipeline::encode_downscale`; compositor uses `config.output_dimensions()`)
- `crates/greencam-ui/src/app/controller.rs` (update exhaustive `PipelineConfig` literal in `build_config` at `controller.rs:1945` with `output_orientation: self.output_orientation`, defaulting to `Landscape`, plus `set_output_orientation(OutputOrientation)` setter)

**Read-only Refs:**
- `crates/greencam-core/src/frame.rs:53-82` (`LetterboxUv::fit` already supports portrait)

**Acceptance criteria:**
- [ ] `OutputPreset::{P360,P720,P1080}.dimensions_for(Portrait)` returns `(360, 640)`, `(720, 1280)`, `(1080, 1920)`.
- [ ] `TargetPool` allocates exact half/quarter scratch textures for portrait (`width/2`, `width/4` exact integers); `PipelineStructureKey` detects `Landscape ↔ Portrait` changes at the same `OutputPreset`, bumping `target_generation`, invalidating `output_ring`, and passing portrait `output_dimensions()` to AI `ModelInputPipeline::encode_downscale`.
- [ ] Full workspace compiles cleanly (`controller.rs:1945` updated).

**Verify:**
- `cargo test -p greencam-core -p greencam-gpu && cargo check --workspace --all-targets`

**Dependencies:** None. **Estimated scope:** Medium (7 files).

---

### Task 2: Create `crates/greencam-companion` Crate Skeleton, Workspace Manifests & `StrKey` Registry

**Description:** Create the dedicated `crates/greencam-companion` crate joining root `Cargo.toml` `[workspace] members` (and update `AGENTS.md` / design doc §6 workspace layout in the same commit per repo rules), lock all approved permissive dependencies in `Cargo.lock`, define the frozen `CompanionConfig`, `CompanionSessionState`, `CompanionSessionHandle`, `RemoteCommand`, and `DecodedI420Frame` contracts, add the 1-function OS-specific `restrict_private_file_permissions` helper in `greencam-io::host` (keeping `greencam-companion` 100% `#[cfg]`-free), and add all frozen `StrKey` + English `i18n.rs` entries in `greencam-ui`.

**Exclusive Write:**
- `Cargo.toml` (add `"crates/greencam-companion"` to `[workspace] members`)
- `crates/greencam-companion/Cargo.toml` (deps: `greencam-core`, `rcgen`, `if-addrs`, `tokio`, `tokio-rustls`, `rustls`, `httparse`, `str0m = { ..., default-features = false, features = ["aws-lc-rs"] }`, `vp8-decoder`, `getrandom`; no `directories` dep since `data_dir` is injected; `[lints] workspace = true` with `unsafe_code = "forbid"`)
- `crates/greencam-companion/src/lib.rs` (frozen types + `mod capture; mod cert; mod decode; mod net; mod remote; mod server; mod webrtc;` stubs)
- `crates/greencam-io/src/host.rs` (add `pub fn restrict_private_file_permissions(path: &Path)` setting `0600` on Unix, no-op on Windows, plus its Unix unit test inside `greencam-io` so `cfg_scan_only_greencam_io` stays green)
- `crates/greencam-ui/Cargo.toml` (add `greencam-companion = { path = "../greencam-companion" }` and `qrcode = { version = "0.14", default-features = false, optional = true }` enabled under `frontend-egui = [..., "dep:qrcode"]`)
- `crates/greencam-ui/src/lib.rs` + `crates/greencam-ui/src/frontend/egui/panels/io_bar.rs` (hoist `pub const LOGO_ICON_PNG: &[u8] = include_bytes!("../assets/icon-128x128.png");` to `greencam-ui/src/lib.rs` so both `app/pipeline.rs` under `--no-default-features` and `io_bar.rs` share it cleanly)
- `crates/greencam-ui/src/frontend/egui/panels/mod.rs` + stub `crates/greencam-ui/src/frontend/egui/panels/wifi_modal.rs` (declare `pub mod wifi_modal;` now so Wave 3 Task 8 compiles and runs its tests!)
- `crates/greencam-ui/src/app/keys.rs` + `crates/greencam-ui/src/app/i18n.rs` (all `Wifi*`, `PlaceholderWaitingForCamera`, and `WifiPortraitVcamFallback` keys)
- `Cargo.lock`, `AGENTS.md` (add `greencam-companion` to workspace layout line), `docs/greencam_architecture_design_document.md` (§6 workspace layout)

**Read-only Refs:**
- `crates/greencam-core/tests/cfg_and_abi_gates.rs:1-60` (`cfg_scan_only_greencam_io` rules)
- `crates/greencam-io/src/frame_slot.rs` (reference one-slot newest-frame mailbox pattern)

**Interfaces:**
- Produces frozen shared types in `greencam-companion`:
  - `pub const WIFI_CAMERA_DEVICE_ID: &str = "wifi-camera";`
  - `pub const WIFI_CAMERA_LABEL: &str = "Streaming over Wi-Fi";`
  - `pub const DEFAULT_COMPANION_PORT: u16 = 8443;` (probing `8443..=8453` before ephemeral fallback)
  - `pub struct CompanionConfig { pub logo_png: &'static [u8], pub data_dir: PathBuf, pub preferred_port: u16, pub restrict_key_perms: Option<fn(&Path)> }`
  - `pub enum CompanionSessionState { AwaitingPairing { url: String, pin: String, selected_ip: String, available_ips: Vec<String> }, PairedWaitingForStream, Streaming { width: u32, height: u32, orientation: OutputOrientation }, Error(String) }`
  - `pub enum RemoteCommand { /* reserved for Phase 2 Remote Control: SelectLook, ToggleLayer, ToggleOutput */ }`
  - `StrKey` entries: `PlaceholderWaitingForCamera` (`"Waiting for camera to start"`), `WifiModalTitle`, `WifiStep1Title`, `WifiStep1Body`, `WifiStep2Title`, `WifiStep2Explain`, `WifiStep2IosSteps`, `WifiStep2AndroidSteps`, `WifiStep3Title`, `WifiStep3Waiting`, `WifiStep3Paired`, `WifiCopyUrl`, `WifiCopied`, `WifiNetworkInterface`, `WifiShowQrButton`, `WifiCancelButton`, `WifiRegeneratePin`, `WifiPortraitVcamFallback`.

**Acceptance criteria:**
- [ ] All newly added crates are verified `MIT` / `Apache-2.0` / `(MIT OR Apache-2.0) AND BSD-3-Clause` (no GPL/AGPL) and compile on Rust 1.92.
- [ ] `greencam-companion` compiles with `#![forbid(unsafe_code)]` and zero `#[cfg(target_os)]`/`#[cfg(unix)]`/`[target.*]`.
- [ ] `cargo test -p greencam-core --test cfg_and_abi_gates` passes (`cfg_scan_only_greencam_io` green).
- [ ] `cargo test -p greencam-ui --no-default-features` and `cargo test -p greencam-ui --test host_state_and_boundary_gates` pass.

**Verify:**
- `cargo check --workspace --all-features && cargo test -p greencam-core --test cfg_and_abi_gates && cargo test -p greencam-ui --no-default-features && cargo test -p greencam-ui --test host_state_and_boundary_gates`

**Dependencies:** Task 1. **Estimated scope:** Medium (workspace bootstrap).

### Checkpoint 1 (After Wave 1)
- [ ] `cargo test -p greencam-core -p greencam-gpu` passes.
- [ ] `cfg_scan_only_greencam_io` passes with `crates/greencam-companion` in the workspace.
- [ ] `Cargo.lock` is stable; no Wave 2 or Wave 3 worker needs to edit `Cargo.toml` or `Cargo.lock`.

---

## Wave 2 — Parallel Leaf Modules inside `crates/greencam-companion/` (4 Disjoint `share` Workers)

> All four tasks below have **100% disjoint Write sets** and run concurrently via `se-swarm` (`workspace: "share"`).

### Task 3 (Slice 2A): Persisted Self-Signed Certificate & LAN IPv4 Discovery

**Description:** Implement self-signed X.509 certificate generation with SANs for detected LAN IPv4 addresses, persisting `cert.pem` + `key.pem` in GreenCam's OS app data directory (`APP_DIRS_ID`), invoking the injected `restrict_key_perms` hook for `0600` key permissions on Unix, and rotating automatically only when LAN IPs change or the certificate nears expiry. Implement non-loopback LAN IPv4 discovery via `if-addrs` + UDP default-route probe.

**Exclusive Write:**
- `crates/greencam-companion/src/cert.rs`
- `crates/greencam-companion/src/net.rs`

**Read-only Refs:**
- `crates/greencam-core/src/lib.rs:19-25` (`APP_DIRS_ID`)
- `crates/greencam-companion/src/lib.rs` (Wave 1 contracts)

**Interfaces:**
- Produces:
  - `net::discover_lan_ipv4s() -> Vec<Ipv4Addr>` (excludes `127.0.0.0/8` and `169.254.0.0/16`; ranks active default-route LAN IPv4 first; zero `#[cfg]` predicates).
  - `cert::load_or_generate_cert(data_dir: &Path, san_ips: &[Ipv4Addr], restrict_key_perms: Option<fn(&Path)>) -> Result<CertifiedKeyMaterial, String>`.

**Acceptance criteria:**
- [ ] Generated X.509 cert contains all supplied `Ipv4Addr` entries as IP SANs and builds a `rustls::ServerConfig` using explicit `rustls::crypto::aws_lc_rs::default_provider()` (avoiding dual-provider panic).
- [ ] Calling `load_or_generate_cert` twice with the same IP set reloads the identical persisted PEM from disk without regenerating.
- [ ] Adding or changing a LAN IP triggers automatic regeneration and atomic replacement on disk, calling `restrict_key_perms` on `key.pem` (verified via mock callback in `cert.rs`; Unix `0600` mode check lives in `greencam-io::host` tests so `greencam-companion` carries zero `#[cfg(unix)]`).
- [ ] `discover_lan_ipv4s` never panics when offline.

**Verify:**
- `cargo test -p greencam-companion cert net`

**Dependencies:** Task 2. **Estimated scope:** Small (2 files).

---

### Task 4 (Slice 2B): Pure-Rust VP8 Decoder & Latency Benchmark

**Description:** Implement `Vp8FrameDecoder` wrapping `vp8-decoder` to decode incoming VP8 video frames into reusable pre-allocated `PlanarYuv420` (I420) buffers supporting both landscape (`16:9`) and portrait (`9:16`) resolutions, plus a criterion benchmark measuring median and p95 decode time at `720p30` and `1080p30`.

**Exclusive Write:**
- `crates/greencam-companion/src/decode.rs`
- `crates/greencam-companion/benches/vp8_decode.rs`

**Read-only Refs:**
- `crates/greencam-core/src/frame.rs:145-185` (`FrameFormat::PlanarYuv420` tight plane packing: `w*h + 2*ceil(w/2)*ceil(h/2)`)
- `crates/greencam-companion/src/lib.rs`

**Interfaces:**
- Produces:
  - `pub struct Vp8FrameDecoder`
  - `pub fn decode_into(&mut self, vp8_packet: &[u8], out: &mut Vec<u8>) -> Result<(u32, u32), DecodeError>` (packs tightly into `FrameFormat::PlanarYuv420` layout with zero per-frame reallocation once buffer capacity is warmed; enforces max `1920×1920` ceiling).

**Acceptance criteria:**
- [ ] Decodes valid VP8 keyframe and interframe test fixtures (both landscape and portrait) into exact `PlanarYuv420` byte length matching `FrameLayout::byte_len()`.
- [ ] Corrupt/truncated VP8 payloads return `Err(DecodeError)` without panicking.
- [ ] Subsequent frames at the same resolution perform zero heap reallocations on `out`.
- [ ] Criterion benchmark runs and reports `720p` and `1080p` decode time (median and p95) for Checkpoint 2 budget review.

**Verify:**
- `cargo test -p greencam-companion decode && cargo bench -p greencam-companion --bench vp8_decode -- --quick`

**Dependencies:** Task 2. **Estimated scope:** Small (2 files).

---

### Task 5 (Slice 2C): Studio Dark Mobile Companion Webapp (`frontend-design`)

**Description:** Place and finalize the self-contained, offline-ready Studio Dark mobile companion webapp at `crates/greencam-companion/assets/index.html` per [`../specs/2027-01-01-wifi-webapp-ui-ux.md`](../specs/2027-01-01-wifi-webapp-ui-ux.md) (shared `/logo.png` + inline SVG fallback, pulsing `Paired` tally, `Stream to GreenCam app` & `Remote Control` feature tiles, Coming soon view, `getUserMedia` `audio: false` framing + orientation-lock confirmation sheet, Wake Lock, fullscreen/iPhone `100dvh`, VP8 WHIP offer, and auto-fading HUD + OLED Dim cover).

**Exclusive Write:**
- `crates/greencam-companion/assets/index.html`

**Read-only Refs:**
- `docs/superpowers/specs/2027-01-01-wifi-webapp-ui-ux.md`
- `crates/greencam-ui/src/frontend/egui/theme.rs:17-55`

**Interfaces:**
- Consumes same-origin endpoints on `greencam-companion`:
  - `GET /logo.png`
  - `POST /api/pair` (`{ "pin": "123456" }` → `200 { "paired": true, "host": "...", "token": "<bearer>" }` — webapp stores token in JS memory and sends `Authorization: Bearer <token>` on all subsequent calls, avoiding iOS Safari self-signed cookie quirks and CSRF; strips `?pin=` from URL bar via `history.replaceState(null, '', '/')`)
  - `POST /api/whip` (`Authorization: Bearer <token>`, `Content-Type: application/sdp`, `X-GreenCam-Orientation: landscape|portrait`, `X-GreenCam-Resolution: 720p|1080p` → `201 Created` SDP Answer; waits for `iceGatheringState === 'complete'` with 1.5–2 s fallback timeout before POST)
  - `POST /api/stop` (`Authorization: Bearer <token>`)
  - `POST /api/remote` (`Authorization: Bearer <token>`, Phase 1 `501` / `coming_soon`)

**Acceptance criteria:**
- [ ] Zero external CDN URLs; `node --check` passes on embedded `<script>`.
- [ ] Auto-pairs via `?pin=`, strips `?pin=` via `history.replaceState`, uses `ideal` constraints only, detects orientation from actual `video.videoWidth > video.videoHeight` / `track.getSettings()`, feature-detects `'wakeLock' in navigator` (iOS 16.4+), uses `track.applyConstraints()` for `720p ↔ 1080p` and `sender.replaceTrack()` for `Flip`, renders GreenCam logo + `Paired` pill + 2 large feature tiles, opens `Coming soon` view on Tile 2, and runs the full orientation-lock (`16:9` / `9:16`) + OLED Dim flow on Tile 1.

**Verify:**
- Validate JS syntax with `node --check` and assert zero external `http://`/`https://` CDN references (excluding XML `xmlns`).

**Dependencies:** Task 2. **Estimated scope:** Small (1 file).

---

### Task 6 (Slice 2D): Pure-Rust `str0m` WebRTC Engine & VP8 RTP Depacketizer

**Description:** Implement the sans-I/O `str0m` WebRTC receiver loop over a local UDP socket bound to the selected LAN IP, accepting a WHIP SDP Offer (VP8 video-only, `a=recvonly`, no STUN/TURN), running ICE/DTLS/SRTP, reassembling VP8 RTP packets into complete frames, requesting keyframes (PLI) on start/loss, and delivering frames to a consumer callback.

**Exclusive Write:**
- `crates/greencam-companion/src/webrtc.rs`

**Read-only Refs:**
- `crates/greencam-companion/src/lib.rs`

**Interfaces:**
- Produces:
  - `pub struct WebRtcSession`
  - `pub fn start_whip_session(bind_ip: Ipv4Addr, offer_sdp: &str, cancel: Arc<AtomicBool>, on_vp8_frame: impl FnMut(&[u8], u64) + Send + 'static) -> Result<(String /* answer_sdp */, WebRtcSession), String>`

**Acceptance criteria:**
- [ ] Configures `str0m` with `RtcConfig::new().clear_codecs().enable_vp8(true)` so iOS Safari and Android Chrome negotiate VP8 (never H.264).
- [ ] Strips/omits `urn:3gpp:video-orientation` (CVO) from the SDP Answer so mobile browsers rotate portrait video pixels before VP8 encoding (preventing sideways video).
- [ ] Includes the concrete `bind_ip:udp_port` local ICE host candidate synchronously in the `201 Created` SDP Answer (zero STUN/TURN servers, compatible with single-POST WHIP without Trickle ICE `PATCH`).
- [ ] Rejects offers without a compatible VP8 video m-line cleanly.
- [ ] Reassembles multi-packet VP8 RTP frames into contiguous VP8 payloads with monotonic `pts_ns`.
- [ ] Dropping `WebRtcSession` cancels its thread and closes the UDP socket within ≤ 200 ms.

**Verify:**
- `cargo test -p greencam-companion webrtc`

**Dependencies:** Task 2. **Estimated scope:** Small (1 file).

### Checkpoint 2 (After Wave 2)
- [ ] Coordinator lands Slices 2A, 2B, 2C, 2D into the main workspace and kills finished Wave 2 `share` workers.
- [ ] `cargo test -p greencam-companion` passes.
- [ ] Review Task 4 VP8 benchmark numbers: confirm 720p30 and 1080p30 decode fit comfortably inside the 22 ms 30 Hz gate (flag `libvpx` BSD-3-Clause swap only if 1080p30 exceeds budget).

---

## Wave 3 — Companion Server Assembly & Desktop UI Components (3 Disjoint `share` Workers)

> All three tasks below have **100% disjoint Write sets** and run concurrently via `se-swarm` (`workspace: "share"`).

### Task 7 (Slice 3A): Local HTTPS Server, Remote Control Stub & `CompanionCapture`

**Description:** Assemble the local same-origin `tokio-rustls` HTTPS server (`GET /`, `GET /logo.png`, `POST /api/pair`, `POST /api/whip`, `POST /api/stop`, `GET /api/status`, `POST /api/remote`), implement the Phase 1 Remote Control stub (`remote.rs`), and wire `cert`, `net`, `webrtc`, `decode`, and a pre-allocated one-slot frame mailbox into `CompanionCapture` (`impl greencam_core::Capture`).

**Exclusive Write:**
- `crates/greencam-companion/src/server.rs`
- `crates/greencam-companion/src/remote.rs`
- `crates/greencam-companion/src/capture.rs`
- `crates/greencam-companion/src/lib.rs`

**Read-only Refs:**
- `crates/greencam-core/src/seam.rs:173-180` (`Capture` trait)
- `crates/greencam-companion/src/{cert,net,decode,webrtc}.rs` (landed in Wave 2)

**Interfaces:**
- Produces:
  - `pub struct OpenedCompanion { pub capture: Box<dyn Capture>, pub layout: FrameLayout, pub handle: Arc<CompanionSessionHandle> }`
  - `pub fn open_companion_capture(config: CompanionConfig, req: CaptureReq) -> Result<OpenedCompanion, HostError>`
  - `CompanionSessionHandle::{state() -> CompanionSessionState, select_ip(Ipv4Addr)}`

**Acceptance criteria:**
- [ ] Binds preferred deterministic port (`config.preferred_port`, probing `8443..=8453` before ephemeral fallback) with `rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))` and bounded `httparse` HTTP/1.1 framing (64 KiB body cap, rejecting malformed/oversized requests with `400`/`413`).
- [ ] `POST /api/pair` validates the 6-digit ephemeral PIN, rate-limits failed attempts **per client IP** (max 10 → `429`; supports `regenerate_pin()`), returns an in-memory bearer token (`{ "paired": true, "host": "...", "token": "..." }`), and transitions state to `PairedWaitingForStream`.
- [ ] `GET /logo.png` serves `config.logo_png` with `Content-Type: image/png` and `Cache-Control: public, max-age=3600`.
- [ ] `POST /api/whip` requires valid `Authorization: Bearer <token>` (`401` otherwise), parses `X-GreenCam-Orientation` (`landscape`/`portrait`), starts `WebRtcSession` + `Vp8FrameDecoder`, and returns `201 Created` SDP Answer.
- [ ] `POST /api/remote` returns `501 Not Implemented` (`{ "status": "coming_soon" }`) after bearer auth check.
- [ ] `Capture::poll(&mut self, dst: &mut [u8])` returns `Ok(None)` before the first frame arrives, never blocks, performs zero heap allocations per frame once warmed, and never overflows `dst`.
- [ ] Dropping `CompanionCapture` closes the HTTPS listener, UDP socket, and background threads cleanly.

**Verify:**
- `cargo test -p greencam-companion`

**Dependencies:** Tasks 3, 4, 5, 6. **Estimated scope:** Medium (4 files).

---

### Task 8 (Slice 3B): 3-Step Wi-Fi Setup Modal & Crisp QR Painter

**Description:** Build the pure-presentation 3-step `wifi_setup_modal` in `greencam-ui`, painting the QR code directly from `qrcode`'s boolean matrix onto a high-contrast quiet-zone card using `egui::Painter::rect_filled`, displaying the manual URL/PIN + Copy button + LAN interface selector, calm self-signed certificate guidance (iOS Safari + Android Chrome), and live Step 3 pairing status.

**Exclusive Write:**
- `crates/greencam-ui/src/frontend/egui/panels/wifi_modal.rs`

**Read-only Refs:**
- `crates/greencam-ui/src/frontend/egui/panels/modals.rs:1-120` (`BACKDROP`, Escape-on-frame-1 pattern, `StringTable` rules)
- `crates/greencam-ui/src/frontend/egui/theme.rs` (Studio Dark tokens, `mono_font()`, `paint_icon`)
- `crates/greencam-companion/src/lib.rs` (`CompanionSessionState`)

**Interfaces:**
- Produces:
  - `pub enum WifiModalAction { None, Cancel, SelectIp(String), CopyUrl(String) }`
  - `pub fn wifi_setup_modal(ui: &mut egui::Ui, strings: &StringTable, state: &CompanionSessionState) -> WifiModalAction`
  - `pub fn qr_matrix(url: &str) -> Option<(usize, Vec<bool>)>`

**Acceptance criteria:**
- [ ] QR matrix encodes the exact `https://<ip>:<port>/?pin=<PIN>` URL with ≥ 4-module white quiet zone on dark chrome.
- [ ] Displays all 3 numbered steps: Step 1 (QR + URL/PIN + Copy + LAN IP selector when `available_ips.len() > 1`), Step 2 (reassuring self-signed cert explanation + iOS Safari / Android Chrome tap steps), Step 3 (`Waiting for phone…` / `Paired`).
- [ ] Zero inline user-facing string literals (every string read via `StrKey`).
- [ ] Headless egui tests verify `AwaitingPairing`, `PairedWaitingForStream`, and `Error` rendering without panicking.

**Verify:**
- `cargo test -p greencam-ui wifi_modal && cargo test -p greencam-ui --test host_state_and_boundary_gates`

**Dependencies:** Task 2. **Estimated scope:** Small (1 file).

---

### Task 9 (Slice 3C): Viewport Waiting State & Portrait Preview Window Geometry

**Description:** Add `ViewportSource::WaitingForPhone` to the viewport panel rendering `"Waiting for camera to start"` (plus a compact `"Show QR / Pair Phone"` button setting `ViewportOutput.reopen_wifi_setup = true`) and update `preview_window::initial_window_size_for` to respect `OutputOrientation`.

**Exclusive Write:**
- `crates/greencam-ui/src/frontend/egui/panels/viewport.rs`
- `crates/greencam-ui/src/app/preview_window.rs`

**Read-only Refs:**
- `crates/greencam-core/src/layer.rs` (`OutputOrientation`, `OutputPreset::dimensions_for`)
- `crates/greencam-ui/src/app/keys.rs` (`PlaceholderWaitingForCamera`, `WifiShowQrButton`)

**Acceptance criteria:**
- [ ] `ViewportSource::WaitingForPhone` paints `"Waiting for camera to start"` and a clickable `"Show QR / Pair Phone"` button setting `ViewportOutput.reopen_wifi_setup = true`.
- [ ] `initial_window_size_for(P720, Portrait, (1920, 1080))` preserves `9:16` aspect ratio clamped to 80% of monitor height.
- [ ] Existing `viewport.rs` and `preview_window.rs` tests pass.

**Verify:**
- `cargo test -p greencam-ui viewport preview_window && cargo test -p greencam-ui --test host_state_and_boundary_gates`

**Dependencies:** Tasks 1, 2. **Estimated scope:** Small (2 files).

### Checkpoint 3 (After Wave 3)
- [ ] Coordinator lands Slices 3A, 3B, 3C into the main workspace and kills finished Wave 3 `share` workers.
- [ ] `cargo test -p greencam-companion`, `cargo test -p greencam-ui wifi_modal viewport preview_window`, and `cargo test -p greencam-ui --test host_state_and_boundary_gates` pass.

---

## Wave 4 — Desktop Pipeline & Studio Shell Integration (Sequential `inherit` Worker)

### Task 10: Wire `greencam-companion` into `greencam-ui` Pipeline & Shell

**Description:** Connect `greencam-companion` into `greencam-ui`'s camera enumeration, `PipelinePort` / `PipelineSession`, `StudioShell`, and `window.rs`—passing `greencam-ui`'s embedded `LOGO_ICON_PNG` (`icon-128x128.png`) and `greencam_io::host::restrict_private_file_permissions` into `CompanionConfig`, opening/auto-hiding `wifi_setup_modal`, displaying `"Waiting for camera to start"` in the viewport, reconfiguring the pipeline to true portrait (`9:16`) when locked, and degrading gracefully to Preview if a virtual-camera sink rejects portrait.

**Exclusive Write:**
- `crates/greencam-ui/src/app/port.rs`
- `crates/greencam-ui/src/app/pipeline.rs`
- `crates/greencam-ui/src/surface/runtime.rs` (forward all new `PipelinePort` companion methods on `PortHandle<P>`)
- `crates/greencam-ui/src/frontend/egui/panels/mod.rs`
- `crates/greencam-ui/src/frontend/egui/preview_window.rs` (pass active `OutputOrientation` into `PreviewWindow::create` / `initial_window_size_for`)
- `crates/greencam-ui/src/frontend/egui/window.rs`
- `crates/greencam-ui/tests/wifi_phone_camera_flow.rs`

**Read-only Refs:**
- `crates/greencam-companion/src/lib.rs` (`WIFI_CAMERA_DEVICE_ID`, `CompanionConfig`, `CompanionSessionState`, `open_companion_capture`)
- `crates/greencam-ui/src/frontend/egui/panels/{wifi_modal,viewport,io_bar}.rs`

**Acceptance criteria:**
- [ ] Camera dropdown lists `Streaming over Wi-Fi` (`WIFI_CAMERA_DEVICE_ID`) on Linux, macOS, and Windows; `permission_block` (`pipeline.rs:216`) and `plan_startup_capture` (`pipeline.rs:262`) exempt `WIFI_CAMERA_DEVICE_ID` alongside `MOCK_DEVICE_ID` so local OS camera denials never block Wi-Fi camera selection.
- [ ] Selecting `Streaming over Wi-Fi` starts `greencam-companion` (passing `crate::LOGO_ICON_PNG` and `greencam_io::host::restrict_private_file_permissions`), resets `first_frame` so stale frames from a prior webcam never linger, opens `wifi_setup_modal`, and switches viewport to `ViewportSource::WaitingForPhone`.
- [ ] `IngestPipeline` for `WIFI_CAMERA_DEVICE_ID` pre-allocates staging slots for `max(layout.byte_len(), 1920 * 1080 * 3 / 2)`; when decoded frame dimensions change (`720p ↔ 1080p` or `16:9 → 9:16`), `spawn_capture` emits `CaptureStatus::GeometryChanged { layout }` and `PipelineSession::tick_render` runs `engine.reconfigure_capture` + replies `CaptureThreadCmd::NewWriter(writer)` without dropping the WebRTC session or triggering `DimensionMismatch`/TDR loops.
- [ ] Transition `AwaitingPairing → PairedWaitingForStream` auto-hides `wifi_setup_modal` while viewport continues displaying `"Waiting for camera to start"`.
- [ ] Transition to `Streaming { orientation: Portrait, .. }` calls `controller.set_output_orientation(Portrait)`, updates `RenderTickOutcome` dimensions and `apply_picked_layer_file` (`window.rs:3488`) to active composited dimensions, and reconfigures active output sink to `720×1280` / `1080×1920`. If a virtual-camera sink rejects portrait (e.g. Windows `VCAM_MAX_HEIGHT = 1080` `BackendMismatch` or Linux `v4l2loopback` `DeviceLost`), `greencam-ui` issues `OutputCmd::Stop` without arming `SinkRetryTimer` and displays `StrKey::WifiPortraitVcamFallback` instead of `regsvr32`/`NeedsSystemInstall`.
- [ ] Switching away from `Streaming over Wi-Fi` resets `output_orientation` to `Landscape`, closes the modal, and drops `CompanionCapture` cleanly.
- [ ] `tests/wifi_phone_camera_flow.rs`, `tests/ui_boundary_scan.rs`, `tests/host_state_and_boundary_gates.rs`, and `cargo test -p greencam-ui --no-default-features` all pass.

**Verify:**
- `cargo test -p greencam-ui --test wifi_phone_camera_flow --test ui_boundary_scan --test host_state_and_boundary_gates && cargo test -p greencam-ui --no-default-features`

**Dependencies:** Tasks 7, 8, 9. **Estimated scope:** Medium (7 files — split into 10a `port`/`pipeline`/`runtime` + 10b `panels`/`preview_window`/`window`/`test` if executing on a ≤200k-context worker).

### Checkpoint 4 (After Wave 4)
- [ ] All tests across `greencam-core`, `greencam-gpu`, `greencam-companion`, `greencam-io`, and `greencam-ui` pass.
- [ ] `@reviewer` audits unified diff against spec contracts, `cfg_scan_only_greencam_io`, security boundaries (PIN auth, rate limit, `0600` key perms, clean socket teardown), and zero-alloc `Capture::poll`.

---

## Wave 5 — Final Verification Gates & Hardware QA

### Task 11: Full Workspace Verification, Benchmarks & Real-Phone E2E

**Description:** Execute every repository gate required by `AGENTS.md` (including full workspace tests since `Cargo.toml`, `Cargo.lock`, and `greencam-core` changed), record median and p95 decode/frame timings, and validate live phone streaming on real iOS Safari and Android Chrome hardware.

**Verification Checklist:**
- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
- [ ] `python3 scripts/test-launcher.py --all`
- [ ] `cargo test -p greencam-core --test cfg_and_abi_gates`
- [ ] `cargo test -p greencam-ui --no-default-features`
- [ ] `cargo bench -p greencam-companion --bench vp8_decode` (record median & p95 for 720p30 and 1080p30; confirm 30 Hz ≤ 22 ms active frame budget)
- [ ] `python3 scripts/check-docs.py --strict`
- [ ] `rayloc scan --staged` (exit code `0`)
- [ ] Manual E2E on **iPhone (Safari)** + **Android (Chrome)** over 5 GHz Wi-Fi:
  - Select `Streaming over Wi-Fi` → QR modal opens → scan QR → accept self-signed cert → landing page shows shared GreenCam `/logo.png` + `Paired` + 2 tiles → desktop modal auto-hides → desktop viewport shows `"Waiting for camera to start"`.
  - Tap **Remote Control** → shows `Coming soon` + Back returns to landing.
  - Tap **Stream to GreenCam app** → approve camera permission → rotate portrait (`9:16`) and landscape (`16:9`) → confirm lock dialog → Wake Lock holds screen awake, Dim Screen works, `720p30`/`1080p30` toggle works, live video renders in GreenCam at true orientation.
  - Restart GreenCam on the same Wi-Fi IP → verify deterministic port (`8443`) + persisted self-signed cert avoids re-prompting the certificate warning on Android Chrome (and within Safari's exception lifetime on iOS; note Safari may re-prompt after force-close or device reboot without an installed profile).

**Dependencies:** Task 10. **Estimated scope:** Verification only.

---

## Risks and Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| `vp8-decoder` 1080p30 CPU decode exceeds ~8–10 ms on low-tier CPUs; iOS Safari software VP8 encode increases phone thermals at 1080p | High (breaches 22 ms 30 Hz gate at 1080p or heats iPhone) | Fail-fast criterion benchmark in Wave 2 (Task 4) before integration; default mobile HUD to `720p30` + OLED **Dim Screen** cover, and keep `decode.rs` isolated so `libvpx` (BSD-3-Clause) is a 1-file drop-in if needed. |
| Dynamic `720p ↔ 1080p` / `16:9 → 9:16` geometry changes cause `IngestPipeline` `DimensionMismatch` or staging overflow | High | Pre-allocate `1920×1080` I420 staging slots (3,110,400 B) and reconfigure `IngestPipeline` via `CaptureStatus::GeometryChanged` without dropping WebRTC (Task 10). |
| `cfg_scan_only_greencam_io` fails if `greencam-companion` uses platform `#[cfg]` | Medium | Keep `greencam-companion` 100% `#[cfg]`-free using `if-addrs` + injected `greencam_io::host::restrict_private_file_permissions` hook (Unix test lives in `greencam-io`); verified at Checkpoint 1. |
| Virtual-camera sinks (`v4l2loopback` / Windows `VCAM_MAX_HEIGHT = 1080`) reject `720×1280` portrait | Medium | Detect portrait sink rejection in Task 10, issue `OutputCmd::Stop` (no retry loop, no bogus `regsvr32` banner), and display `WifiPortraitVcamFallback` in Preview mode. |
| iOS Chrome rejects local self-signed certs even after Safari accepts them; iOS Safari resets self-signed exceptions after reboot | Medium | Step 2 copy instructs iPhone users to open QR links in Safari; fixed preferred port (`8443`) + persisted cert minimizes re-prompts within browser session lifetime. |
| Multi-NIC desktops (Docker, WSL, VPN) pick wrong LAN IP for QR code | Medium | `net::discover_lan_ipv4s()` ranks the default-route LAN interface first and Step 1 exposes an IP switcher dropdown. |
| Windows Firewall / Linux `ufw` drops inbound LAN HTTPS/UDP ports | Medium | Bind deterministic port (`8443..=8453`), surface bind/timeout diagnostics in modal, and document firewall allow rule in user manual if blocked. |
