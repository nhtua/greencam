//! M5 Task 12 named exit suite: host-state machine + boundary gates
//! (M5 spec §8, `05` §10).
//!
//! Covers, headless on every OS:
//!
//! 1. The table-driven `7 × 3` `(SinkState, DeniedBy, HostPlatform)`
//!    byte-for-byte verbatim remediation matrix (`05` §5) +
//!    [`extract_copyable_command`].
//! 2. `PipelineConfig` `Arc` immutability + frame-boundary drag coalescing
//!    (OPEN-UI-2, AM-6): every control commit publishes exactly one
//!    immutable snapshot; a slider/gizmo drag coalesces to ≤ 1 publish per
//!    frame boundary; two commits publish two distinct snapshots; mutating a
//!    draft after commit never changes the published snapshot.
//! 3. The seven-state UI machine driven through the mock pipeline +
//!    [`MockCapture`](greencam_core::MockCapture)/[`MockOutput`] backends →
//!    degrade to `SinkKind::Preview` → recovery with ≥ 2 s retry gaps +
//!    `StopRetrying` + Linux `NeedsSystemInstall` re-probe
//!    ([`SinkRetryTimer`], `05` §5).
//! 4. `01` #7 pre-open `PermissionState::Unknown` / `Denied(Consent)` UX.
//! 5. The self-capture loopback filter check through the OS-blind public
//!    `greencam_io::host` facade (`is_self_capture_node` itself is private
//!    and unit-tested inside `greencam-io`; this gate asserts the public
//!    contract: mock first, no loopback node ever enumerable).
//! 6. `string_table_lint` over `src/frontend/egui/panels/*.rs` (spec §6.4):
//!    no user-facing string literals in denied egui calls; `Id::new`/`id_salt`
//!    identifier calls are allowlisted, and finding 47 removed every content
//!    exception — all displayed copy lives in the `StringTable`.
//!    Target-check strings use `concat!` per `greencam-core`'s
//!    `cfg_and_abi_gates.rs` so this file itself never trips the
//!    cfg-scan gate.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};

use greencam_core::{
    Capture, CaptureReq, DeniedBy, FrameFormat, HostError, HostPlatform, Output, ParamValue,
    PermissionState, SinkKind, SinkState,
};
use greencam_io::{
    create_output_sink, enumerate_capture_devices, enumerate_output_sinks, open_capture,
    probe_capture_permission, vcam_setup_helper_available, RawCaptureFormat, MOCK_DEVICE_ID,
    PREVIEW_SINK_ID,
};
use greencam_ui::app::command::UiCommand;
use greencam_ui::app::controller::{AppController, Cta, GpuBannerPhase, PermissionGate};
use greencam_ui::app::effect::AppEffect;
use greencam_ui::app::i18n::{extract_copyable_command, StringTable};
use greencam_ui::app::persistence::SettingsStore;
use greencam_ui::app::port::{ActiveSink, MockPipeline};
use greencam_ui::app::retry::SinkRetryTimer;
use greencam_ui::app::StrKey;
use greencam_ui::surface::PortHandle;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Unique temp config dir per test (same pattern as the crate-internal
/// persistence/controller tests; no `tempfile` dev-dep in this crate).
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "greencam-t12-hostgate-{}-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create tempdir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A controller over a [`PortHandle<MockPipeline>`] so a test can drive
/// statuses and inspect recorded calls after construction.
fn controller(
    tag: &str,
    platform: HostPlatform,
) -> (AppController, PortHandle<MockPipeline>, TempDir) {
    let tmp = TempDir::new(tag);
    let handle = PortHandle::new(MockPipeline::default());
    let controller = AppController::new(
        Box::new(handle.clone()),
        SettingsStore::with_root(tmp.path()),
        platform,
    );
    (controller, handle, tmp)
}

/// The seven frozen [`SinkState`]s (AM-2/AM-9, `cfg_and_abi_gates` order).
fn seven_states() -> [SinkState; 7] {
    [
        SinkState::Ready,
        SinkState::PermissionDenied {
            denied_by: DeniedBy::Policy,
            remediation: Cow::Borrowed("policy"),
        },
        SinkState::NeedsSystemInstall {
            remediation: Cow::Borrowed("install"),
        },
        SinkState::DeviceBusy,
        SinkState::DeviceLost,
        SinkState::ProducerNotConnected,
        SinkState::GpuDeviceLost,
    ]
}

// ---------------------------------------------------------------------------
// 1. Verbatim 7 × 3 remediation matrix + copyable commands (05 §5, 01 §6)
// ---------------------------------------------------------------------------

/// One row of the table-driven matrix: `(state, platform, verbatim string)`.
/// `None` = the pair has no verbatim copy (never silently empty). Every
/// expected string below is byte-for-byte from
/// `docs/design/05-ui-and-virtual-camera.md` §5.
fn verbatim_matrix() -> Vec<(&'static str, HostPlatform, Option<&'static str>)> {
    use HostPlatform::{Linux, MacOs, Windows};
    let mut rows = Vec::new();
    for platform in [Linux, MacOs, Windows] {
        rows.push(("Ready", platform, Some("Virtual camera is live.")));
        rows.push((
            "DeviceBusy",
            platform,
            Some("The camera is in use by another app. Close it, then Retry."),
        ));
        rows.push((
            "DeviceLost",
            platform,
            Some("The camera disappeared. Reconnect it — GreenCam is retrying on a timer, not in a loop."),
        ));
        rows.push((
            "GpuDeviceLost",
            platform,
            Some("The graphics device was lost. GreenCam is rebuilding pipelines and dropping frames; preview stays live."),
        ));
    }
    rows.push((
        "PermissionDenied",
        Linux,
        Some(
            "Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in.",
        ),
    ));
    rows.push((
        "PermissionDenied",
        MacOs,
        Some("Camera access denied — approve GreenCam in System Settings › Privacy & Security › Camera (macOS 13+; macOS 12 and earlier: Security & Privacy › Privacy › Camera), then relaunch."),
    ));
    rows.push((
        "PermissionDenied",
        Windows,
        Some(
            "Turn on Settings › Privacy & security › Camera › Let desktop apps access your camera.",
        ),
    ));
    rows.push((
        "NeedsSystemInstall",
        Linux,
        Some("`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`"),
    ));
    rows.push((
        "NeedsSystemInstall",
        MacOs,
        Some("Click **Allow** on the camera-extension prompt in System Settings › Privacy & Security (admin password required; the app must be Developer ID-signed, notarized and in `/Applications`), then switch GreenCam on under General › Login Items & Extensions › Camera Extensions, and restart GreenCam."),
    ));
    rows.push((
        "NeedsSystemInstall",
        Windows,
        Some("Register the GreenCam media source (`regsvr32 greencam_media_source.dll`, writes HKLM) — the installer does this; or require Windows 11 build 22000 or newer."),
    ));
    rows.push((
        "ProducerNotConnected",
        Linux,
        None, // never raised on Linux (01 §6, 05 §5)
    ));
    rows.push((
        "ProducerNotConnected",
        MacOs,
        Some("The camera extension is not ready yet. Allow it in System Settings › Privacy & Security and switch it on under General › Login Items & Extensions › Camera Extensions; GreenCam retries every 2 s."),
    ));
    rows.push((
        "ProducerNotConnected",
        Windows,
        Some("Click Start in the I/O bar to bring up the virtual camera."),
    ));
    rows
}

fn state_named(name: &str) -> SinkState {
    match name {
        "Ready" => SinkState::Ready,
        "PermissionDenied" => SinkState::PermissionDenied {
            denied_by: DeniedBy::Policy,
            remediation: Cow::Borrowed(""),
        },
        "NeedsSystemInstall" => SinkState::NeedsSystemInstall {
            remediation: Cow::Borrowed(""),
        },
        "DeviceBusy" => SinkState::DeviceBusy,
        "DeviceLost" => SinkState::DeviceLost,
        "ProducerNotConnected" => SinkState::ProducerNotConnected,
        "GpuDeviceLost" => SinkState::GpuDeviceLost,
        other => panic!("unknown state {other}"),
    }
}

#[test]
fn remediation_matrix_is_7x3_byte_for_byte_verbatim() {
    let table = StringTable::new();
    let rows = verbatim_matrix();
    assert_eq!(rows.len(), 21, "7 SinkStates × 3 platforms");
    for (state, platform, expected) in &rows {
        // Tuple lookup — with and without the DeniedBy detail (the detail is
        // printed beside the string, it never changes it).
        for denied_by in [None, Some(DeniedBy::Policy), Some(DeniedBy::Consent)] {
            assert_eq!(
                table.remediation(&state_named(state), denied_by, *platform),
                *expected,
                "{state} × {platform:?} × denied_by={denied_by:?}"
            );
        }
        // The controller path (panels call this) agrees with the table.
        let (controller, _handle, _tmp) = controller("matrix", *platform);
        assert_eq!(
            controller.remediation(&state_named(state)),
            *expected,
            "{state} × {platform:?}"
        );
    }
    // Unknown platforms have no verbatim copy for ANY state.
    for state in seven_states() {
        assert_eq!(
            table.remediation(&state, None, HostPlatform::Unknown),
            None,
            "no verbatim copy for {state:?} × Unknown"
        );
    }
}

#[test]
fn copyable_command_extracts_only_the_command_span() {
    let table = StringTable::new();
    // Command-bearing strings: the Copy button copies ONLY the command text.
    assert_eq!(
        extract_copyable_command(
            table
                .remediation(
                    &state_named("NeedsSystemInstall"),
                    None,
                    HostPlatform::Linux
                )
                .expect("Linux NSI copy"),
        ),
        Some("sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1".to_owned())
    );
    assert_eq!(
        extract_copyable_command(
            table
                .remediation(&state_named("PermissionDenied"), None, HostPlatform::Linux)
                .expect("Linux PD copy"),
        ),
        Some("sudo usermod -aG video $USER".to_owned())
    );
    assert_eq!(
        extract_copyable_command(
            table
                .remediation(
                    &state_named("NeedsSystemInstall"),
                    None,
                    HostPlatform::Windows
                )
                .expect("Windows NSI copy"),
        ),
        Some("regsvr32 greencam_media_source.dll".to_owned())
    );
    // `/Applications` is a location, not a command — no Copy affordance.
    assert_eq!(
        extract_copyable_command(
            table
                .remediation(
                    &state_named("NeedsSystemInstall"),
                    None,
                    HostPlatform::MacOs
                )
                .expect("macOS NSI copy"),
        ),
        None
    );
    // Command-free strings never offer Copy; the controller agrees.
    let (controller, _handle, _tmp) = controller("copy", HostPlatform::Linux);
    for (state, platform) in [
        ("Ready", HostPlatform::Linux),
        ("DeviceBusy", HostPlatform::Windows),
        ("DeviceLost", HostPlatform::MacOs),
        ("GpuDeviceLost", HostPlatform::Linux),
    ] {
        let remediation = table
            .remediation(&state_named(state), None, platform)
            .expect("verbatim copy");
        assert_eq!(extract_copyable_command(remediation), None, "{state}");
        assert_eq!(controller.copyable_command(remediation), None, "{state}");
    }
}

// ---------------------------------------------------------------------------
// 2. PipelineConfig Arc immutability + frame-boundary coalescing (OPEN-UI-2)
// ---------------------------------------------------------------------------

#[test]
fn published_snapshots_are_immutable_and_drag_coalesces_to_one_publish() {
    let (mut c, handle, _tmp) = controller("arc", HostPlatform::Linux);
    c.register_manifest(fixture_manifest("tint-color"));
    c.register_manifest(fixture_manifest("image-sticker"));

    // Construction publishes exactly one snapshot (never config-less), and
    // mid-frame edits publish NOTHING until the frame boundary.
    assert_eq!(handle.with(|m| m.published_configs.len()), 1);
    let layer = c.instantiate_layer("tint-color").expect("layer");
    c.apply(UiCommand::SelectLayer(Some(layer)));
    assert_eq!(
        handle.with(|m| m.published_configs.len()),
        1,
        "edits never publish mid-frame"
    );

    // The boundary publish IS the returned snapshot (ptr-identical), and a
    // second flush in the same frame coalesces to None (OPEN-UI-2).
    let cfg0 = c.flush_frame_boundary().expect("instantiate publishes");
    let published0 = handle.with(|m| m.published_configs[1].clone());
    assert!(
        std::sync::Arc::ptr_eq(&cfg0, &published0),
        "the returned snapshot IS the published one"
    );
    assert_eq!(handle.with(|m| m.published_configs.len()), 2);
    assert!(c.flush_frame_boundary().is_none(), "boundary coalesces");

    // Two commits publish two DISTINCT Arc snapshots; the first snapshot is
    // untouched by later draft mutations (AM-6: a published snapshot is
    // Arc-shared and never mutated — the render thread reads it identically).
    c.set_layer_opacity(layer, 0.25);
    let commit_a = c.flush_frame_boundary().expect("commit A");
    c.set_layer_opacity(layer, 0.75);
    let commit_b = c.flush_frame_boundary().expect("commit B");
    assert!(
        !std::sync::Arc::ptr_eq(&commit_a, &commit_b),
        "two commits → two distinct snapshots"
    );
    assert_eq!(commit_a.layers[0].opacity, 0.25);
    assert_eq!(commit_b.layers[0].opacity, 0.75);
    assert_eq!(commit_a.layers[0].opacity, 0.25, "commit A never changed");

    // A gizmo drag (sticker's paired position+size vec2 params) coalesces:
    // N intermediate updates + release → ≤ 1 publish at the boundary and ONE
    // undo step for the whole interaction.
    let sticker = c.instantiate_layer("image-sticker").expect("sticker");
    let depth = c.undo_depth();
    for pos in [[0.74f32, 0.06], [0.72, 0.08], [0.70, 0.10], [0.68, 0.12]] {
        c.apply(UiCommand::UpdateLayerRect {
            instance_id: sticker,
            pos_param: "position".to_owned(),
            pos,
            size_param: "size".to_owned(),
            size: [0.20, 0.20],
            dragging: true,
        });
    }
    c.apply(UiCommand::UpdateLayerRect {
        instance_id: sticker,
        pos_param: "position".to_owned(),
        pos: [0.66, 0.14],
        size_param: "size".to_owned(),
        size: [0.25, 0.25],
        dragging: false,
    });
    assert_eq!(c.undo_depth(), depth + 1, "one drag = one undo step");
    let publishes = handle.with(|m| m.published_configs.len());
    let rect_publish = c.flush_frame_boundary();
    assert!(rect_publish.is_some(), "the drag publishes once");
    assert!(handle.with(|m| m.published_configs.len()) <= publishes + 1);
    let position = rect_publish
        .expect("published")
        .layers
        .iter()
        .find(|layer| layer.instance_id == sticker)
        .and_then(|layer| {
            layer
                .params
                .iter()
                .find(|(name, _)| name == "position")
                .map(|(_, value)| value.clone())
        });
    assert_eq!(position, Some(ParamValue::Vec2([0.66, 0.14])));

    // A 60 Hz slider drag: 60 value updates inside ONE frame boundary
    // coalesce to ≤ 1 publish, carrying the final drag value. (Each param
    // commit is its own undo entry; the ring below must never exceed the
    // frozen ~50-step cap no matter how many edits arrive.)
    let before = handle.with(|m| m.published_configs.len());
    let last_value = 59f32 * 0.001;
    for step in 0..60u32 {
        c.apply(UiCommand::SetLayerParam {
            instance_id: layer,
            name: "strength".to_owned(),
            value: ParamValue::Slider(step as f32 * 0.001),
        });
    }
    assert_eq!(
        handle.with(|m| m.published_configs.len()),
        before,
        "no mid-frame publishes during the drag"
    );
    let drag = c.flush_frame_boundary().expect("one coalesced publish");
    assert_eq!(
        handle.with(|m| m.published_configs.len()),
        before + 1,
        "≤ 1 publish per frame boundary"
    );
    let strength = drag.layers[0]
        .params
        .iter()
        .find(|(name, _)| name == "strength")
        .map(|(_, value)| value.clone());
    assert_eq!(strength, Some(ParamValue::Slider(last_value)));
    assert!(c.flush_frame_boundary().is_none());
    assert_eq!(
        c.undo_depth(),
        greencam_ui::app::controller::UNDO_LIMIT,
        "60+ edits leave the ring at its cap, never past it"
    );
}

// ---------------------------------------------------------------------------
// 3. Seven-state UI machine → Preview degrade → recovery + retry cadence
// ---------------------------------------------------------------------------

#[test]
fn seven_state_machine_ctas_degrade_and_recover() {
    let (mut c, handle, _tmp) = controller("states", HostPlatform::Linux);

    // Initial: Ready → "Start".
    let _ = c.build_view_model(0);
    assert_eq!(c.cta(), Cta::Start);

    // One layer so the phase-2 banner has a paused shader to re-enable.
    c.register_manifest(fixture_manifest("tint-color"));
    c.instantiate_layer("tint-color");
    c.flush_frame_boundary();

    let mut now = 100u64;
    let feed =
        |c: &mut AppController, handle: &PortHandle<MockPipeline>, state: SinkState, now: u64| {
            handle.with(|m| m.status.sink_state = state);
            let _ = c.build_view_model(now);
        };

    // PermissionDenied: remediation-only — no CTA, no auto-retry.
    feed(&mut c, &handle, state_named("PermissionDenied"), now);
    assert_eq!(c.cta(), Cta::None);
    now += 100;

    // NeedsSystemInstall: fixed 2 s re-probe armed → "Stop retrying", 2 s.
    feed(&mut c, &handle, state_named("NeedsSystemInstall"), now);
    assert_eq!(c.cta(), Cta::StopRetrying);
    assert_eq!(c.retry_countdown(now), Some(2));
    now += 100;

    // DeviceBusy: capped backoff armed → "Stop retrying".
    feed(&mut c, &handle, state_named("DeviceBusy"), now);
    assert_eq!(c.cta(), Cta::StopRetrying);
    assert_eq!(c.retry_countdown(now), Some(2));
    now += 100;

    // DeviceLost: same backoff class (no re-arm, still armed).
    feed(&mut c, &handle, state_named("DeviceLost"), now);
    assert_eq!(c.cta(), Cta::StopRetrying);
    now += 100;

    // ProducerNotConnected: fixed 2 s cadence (macOS start state).
    feed(&mut c, &handle, state_named("ProducerNotConnected"), now);
    assert_eq!(c.cta(), Cta::StopRetrying);
    assert_eq!(c.retry_countdown(now), Some(2));
    now += 100;

    // GpuDeviceLost: remediation-only + phase-1 banner.
    feed(&mut c, &handle, state_named("GpuDeviceLost"), now);
    assert_eq!(c.cta(), Cta::None);
    assert_eq!(c.gpu_banner_phase(), GpuBannerPhase::Recovering);
    now += 100;

    // Recovery: back to Ready → "Start", phase-2 banner with paused shaders.
    feed(&mut c, &handle, SinkState::Ready, now);
    assert_eq!(c.cta(), Cta::Start);
    assert_eq!(c.gpu_banner_phase(), GpuBannerPhase::Recovered);
    assert_eq!(c.retry_countdown(now), None, "Ready resets the ladder");
    let effects = c.re_enable_all();
    match effects.as_slice() {
        [AppEffect::UnquarantineShader(id)] => assert_eq!(id, "tint-color"),
        other => panic!("unexpected effects: {other:?}"),
    }
    assert_eq!(c.gpu_banner_phase(), GpuBannerPhase::Hidden);

    // StopRetrying cancels until the state CHANGES.
    now += 100;
    feed(&mut c, &handle, state_named("DeviceBusy"), now);
    assert_eq!(c.cta(), Cta::StopRetrying);
    c.apply(UiCommand::StopRetrying);
    assert_eq!(c.cta(), Cta::Start);
    assert_eq!(c.retry_countdown(now), None);
    // Same state re-fed (status poll) stays stopped…
    now += 100;
    feed(&mut c, &handle, state_named("DeviceBusy"), now);
    assert_eq!(c.cta(), Cta::Start);
    // …but a state change re-arms.
    now += 100;
    feed(&mut c, &handle, SinkState::Ready, now);
    now += 100;
    feed(&mut c, &handle, state_named("DeviceBusy"), now);
    assert_eq!(c.cta(), Cta::StopRetrying);
}

// ---------------------------------------------------------------------------
// 3b. UX-01: liveness crosses the PRODUCTION wrapper (M5 UX remediation
//     Task 2). The production wiring boxes the pipeline as a [`PortHandle`]
//     (`window.rs` startup / `surface::build_runtime`), and every pre-existing
//     liveness test drove a bare mock straight into the controller — so the
//     wrapper swallowing `active_sink()` / `negotiated_wire_format()` (both
//     fell through to the trait defaults `None`) went unnoticed. These tests
//     drive the exact production shape: `PortHandle` wrapping the pipeline,
//     boxed as `Box<dyn PipelinePort>` into the controller.
// ---------------------------------------------------------------------------

/// UX-01 root cause: a live sink identity and the negotiated wire format must
/// survive [`PortHandle`] — the wrapper forwards every [`PipelinePort`]
/// method, so the controller sees the real liveness (finding 12) and the real
/// negotiated codec (finding 17), never the trait-default `None`.
#[test]
fn port_handle_forwards_active_sink_and_negotiated_codec() {
    let tmp = TempDir::new("porthandle-forward");
    let handle = PortHandle::new(MockPipeline {
        active_sink: Some(ActiveSink {
            id: "v4l2loopback".to_owned(),
            kind: SinkKind::VirtualCamera,
            generation: 1,
        }),
        negotiated_codec: Some(RawCaptureFormat::Mjpg),
        ..MockPipeline::default()
    });
    let mut c = AppController::new(
        Box::new(handle.clone()),
        SettingsStore::with_root(tmp.path()),
        HostPlatform::Linux,
    );
    let _ = c.build_view_model(0);
    assert!(
        c.active_sink().is_some(),
        "PortHandle must forward the pipeline's real sink identity (finding 12)"
    );
    assert_eq!(
        c.cta(),
        Cta::Stop,
        "a live sink never keeps the green Start CTA (UX-01)"
    );
    assert_eq!(
        c.negotiated_codec(),
        Some(RawCaptureFormat::Mjpg),
        "PortHandle must forward the negotiated wire format (finding 17)"
    );
}

/// UX-01 acceptance: the full Starting state machine through the controller
/// over the production wrapper — Preview → `Start`; activation →
/// `Starting…`; sink live → `Stop` + the live identity; the identity survives
/// repaints with no new frame; Stop → `Start` / preview tally.
#[test]
fn cta_starting_state_machine_liveness_through_port_handle() {
    let (mut c, handle, _tmp) = controller("cta-starting", HostPlatform::Linux);

    // Fresh session: Preview → green Start, nothing live.
    let _ = c.build_view_model(0);
    assert_eq!(c.cta(), Cta::Start);
    assert!(c.active_sink().is_none());

    // Activation requested → transient Starting… (frozen label).
    c.note_activation_requested();
    assert_eq!(c.cta(), Cta::Starting);
    assert_eq!(c.cta().label_key(), Some(StrKey::CtaStarting));

    // The transient state survives repaints with no new frame: repeated
    // view-model builds (status polls over an unchanged pipeline) never drop
    // it, and a second request is idempotent.
    let _ = c.build_view_model(100);
    let _ = c.build_view_model(200);
    c.note_activation_requested();
    assert_eq!(c.cta(), Cta::Starting);

    // Sink confirmed live → Stop + the live identity; the frozen tally
    // formatter names the sink ("Virtual camera on — <sink>").
    handle.with(|m| {
        m.active_sink = Some(ActiveSink {
            id: "v4l2loopback".to_owned(),
            kind: SinkKind::VirtualCamera,
            generation: 1,
        });
    });
    let _ = c.build_view_model(300);
    assert_eq!(c.cta(), Cta::Stop, "a live sink flips Starting to Stop");
    let sink = c.active_sink().expect("live sink identity");
    assert_eq!(sink.id, "v4l2loopback");
    assert_eq!(sink.kind, SinkKind::VirtualCamera);
    assert_eq!(sink.generation, 1);
    let strings = StringTable::new();
    assert_eq!(
        strings.tally_virtual_camera_on_sink(&sink.id),
        "Virtual camera on — v4l2loopback"
    );

    // Identity survives repaints with no new frame (the mock is unchanged;
    // every build re-polls the same live identity).
    let _ = c.build_view_model(400);
    let _ = c.build_view_model(500);
    assert_eq!(c.cta(), Cta::Stop);
    assert_eq!(c.active_sink().map(|s| s.id.as_str()), Some("v4l2loopback"));

    // Stop: the sink detaches → Start / preview tally again.
    handle.with(|m| {
        m.active_sink = None;
    });
    let _ = c.build_view_model(600);
    assert_eq!(c.cta(), Cta::Start);
    assert!(c.active_sink().is_none());
    assert_eq!(strings.get(StrKey::TallyPreviewOnly), "Preview only");
}

/// UX-01 acceptance (dead-end removal): every denied/install/retry state
/// exposes a labelled next action and NEVER the healthy green Start — the
/// remediation-only states render no CTA button at all (`label_key() ==
/// None`), and the retry class renders the labelled, warn-styled
/// `"Stop retrying"` with a live countdown. The labelled actions live in the
/// Remediation Sub-Row / GPU banner (verbatim remediation + Copy,
/// `Check again`, `Re-enable all`).
#[test]
fn failure_states_expose_labelled_actions_never_green_start() {
    let (mut c, handle, _tmp) = controller("cta-failure", HostPlatform::Linux);
    let mut now = 0u64;
    let feed =
        |c: &mut AppController, handle: &PortHandle<MockPipeline>, state: SinkState, now: u64| {
            handle.with(|m| m.status.sink_state = state);
            let _ = c.build_view_model(now);
        };

    // PermissionDenied: no CTA button (never a blank disabled one); the
    // remediation row carries the verbatim text + Copy action.
    let denied = SinkState::PermissionDenied {
        denied_by: DeniedBy::Policy,
        remediation: Cow::Borrowed("policy"),
    };
    feed(&mut c, &handle, denied.clone(), now);
    now += 100;
    assert_eq!(c.cta(), Cta::None);
    assert!(
        c.cta().label_key().is_none(),
        "no CTA label → no button rendered (UX-01 dead end)"
    );
    assert!(
        c.remediation(&denied).is_some(),
        "PermissionDenied carries verbatim remediation copy"
    );

    // GpuDeviceLost: no CTA button; the two-phase banner carries recovery.
    feed(&mut c, &handle, SinkState::GpuDeviceLost, now);
    now += 100;
    assert_eq!(c.cta(), Cta::None);
    assert!(c.cta().label_key().is_none());
    assert_eq!(
        c.gpu_banner_phase(),
        GpuBannerPhase::Recovering,
        "GpuDeviceLost carries the labelled recovery banner"
    );

    // Install/retry class: labelled "Stop retrying" + countdown — never Start.
    let retry_states = [
        SinkState::NeedsSystemInstall {
            remediation: Cow::Borrowed("install"),
        },
        SinkState::DeviceBusy,
        SinkState::DeviceLost,
        SinkState::ProducerNotConnected,
    ];
    for state in &retry_states {
        feed(&mut c, &handle, state.clone(), now);
        now += 100;
        assert_eq!(c.cta(), Cta::StopRetrying, "{state:?}");
        assert_eq!(c.cta().label_key(), Some(StrKey::CtaStopRetrying));
        assert!(
            c.retry_countdown(now).is_some(),
            "{state:?} shows the retry countdown"
        );
    }
    assert!(
        c.remediation(&SinkState::NeedsSystemInstall {
            remediation: Cow::Borrowed("install"),
        })
        .is_some(),
        "Linux NeedsSystemInstall carries verbatim remediation (Check again)"
    );
}

#[test]
fn retry_cadence_gaps_are_at_least_two_seconds_and_capped() {
    // DeviceBusy/DeviceLost: 2 s → 5 s → 15 s, capped; every gap ≥ 2 s.
    let mut timer = SinkRetryTimer::new();
    timer.on_sink_state(&SinkState::DeviceBusy, 0);
    let mut prev = 0u64;
    let expected = [2_000u64, 7_000, 22_000, 37_000, 52_000];
    for due in expected {
        assert!(
            !timer.retry_due(due - 1),
            "never due a millisecond early ({due})"
        );
        assert!(timer.retry_due(due), "retry fires at {due}");
        assert!(
            due - prev >= SinkRetryTimer::FIXED_CADENCE_MS,
            "gap before {due} is below the 2 s floor (no hot loop)"
        );
        prev = due;
    }
    assert_eq!(
        SinkRetryTimer::BACKOFF_STEPS_MS,
        [2_000, 5_000, 15_000],
        "the frozen ladder"
    );

    // Linux NeedsSystemInstall + macOS ProducerNotConnected: fixed 2 s
    // auto-reprobe cadence (re-probe on deadline, on focus regain, or on
    // "Check again" — the caller models those by feeding a fresh state).
    for state in [
        SinkState::NeedsSystemInstall {
            remediation: Cow::Borrowed(""),
        },
        SinkState::ProducerNotConnected,
    ] {
        let mut timer = SinkRetryTimer::new();
        timer.on_sink_state(&state, 500);
        assert_eq!(timer.next_retry_at_ms(), Some(2_500));
        assert!(timer.retry_due(2_500));
        assert_eq!(timer.next_retry_at_ms(), Some(4_500), "fixed, not backoff");
        assert!(timer.retry_due(4_500));
        assert_eq!(timer.next_retry_at_ms(), Some(6_500));
        // "Check again" after the user installs/re-approves: a state change
        // re-arms the probe immediately at the 2 s cadence.
        timer.on_sink_state(&SinkState::Ready, 7_000);
        timer.on_sink_state(&state, 7_000);
        assert_eq!(timer.next_retry_at_ms(), Some(9_000));
    }

    // PermissionDenied / GpuDeviceLost never auto-retry.
    for state in [
        SinkState::PermissionDenied {
            denied_by: DeniedBy::Consent,
            remediation: Cow::Borrowed(""),
        },
        SinkState::GpuDeviceLost,
    ] {
        let mut timer = SinkRetryTimer::new();
        timer.on_sink_state(&state, 0);
        assert!(!timer.is_active());
        assert!(!timer.retry_due(10_000_000));
    }
}

#[test]
fn degrade_ladder_lands_on_preview_and_mock_backends_round_trip_states() {
    // The degrade ladder's floor: "preview" is ALWAYS index 0, Preview kind,
    // Ready — on every OS, regardless of what virtual-camera sinks exist.
    let sinks = enumerate_output_sinks();
    let preview = sinks.first().expect("preview sink always listed");
    assert_eq!(preview.sink_id, PREVIEW_SINK_ID);
    assert_eq!(preview.kind, SinkKind::Preview);
    assert_eq!(preview.state, SinkState::Ready);
    for sink in &sinks[1..] {
        assert_eq!(sink.kind, SinkKind::VirtualCamera);
        assert_ne!(sink.sink_id, PREVIEW_SINK_ID);
    }

    // Seam failures map onto the 7-state vocabulary (the degrade step):
    // a vanished/unknown sink is DeviceLost, an unregistered module is
    // NeedsSystemInstall — both recoverable, never panics (05 §5).
    assert_eq!(
        SinkState::from(HostError::DeviceLost),
        SinkState::DeviceLost
    );
    assert_eq!(
        SinkState::from(HostError::NeedsSystemInstall {
            remediation: Cow::Borrowed("x")
        }),
        SinkState::NeedsSystemInstall {
            remediation: Cow::Borrowed("x")
        }
    );
    assert_eq!(
        create_output_sink("no-such-sink").err().unwrap(),
        HostError::DeviceLost
    );
    let preview_sink = create_output_sink(PREVIEW_SINK_ID).expect("preview sink");
    assert_eq!(preview_sink.state(), SinkState::Ready);

    // The mock backend round-trips every one of the 7 sink states
    // (deterministic slice-A driver for the UI state machine).
    for state in seven_states() {
        let mut output = greencam_core::MockOutput::new(SinkKind::VirtualCamera);
        output.set_state(state.clone());
        assert_eq!(output.state(), state);
    }
}

// ---------------------------------------------------------------------------
// 4. 01 #7 pre-open permission UX
// ---------------------------------------------------------------------------

#[test]
fn pre_open_permission_gate_follows_01_item_7() {
    let (mut c, _handle, _tmp) = controller("perm", HostPlatform::Windows);

    // Unknown until probed: a non-blocking advisory, NEVER a silent open.
    assert_eq!(c.permission_state(), PermissionState::Unknown);
    assert_eq!(c.permission_gate(), PermissionGate::PromptBeforeOpen);

    // The full gate mapping.
    c.set_permission_state(PermissionState::Granted);
    assert_eq!(c.permission_gate(), PermissionGate::Proceed);
    c.set_permission_state(PermissionState::NotRequired);
    assert_eq!(c.permission_gate(), PermissionGate::Proceed);
    c.set_permission_state(PermissionState::Denied(DeniedBy::Consent));
    assert_eq!(c.permission_gate(), PermissionGate::InAppConsent);
    for by in [DeniedBy::Policy, DeniedBy::Tcc, DeniedBy::Portal] {
        c.set_permission_state(PermissionState::Denied(by));
        assert_eq!(c.permission_gate(), PermissionGate::Blocked(by));
        // Blocked states surface verbatim remediation copy immediately.
        assert!(c
            .remediation(&SinkState::PermissionDenied {
                denied_by: by,
                remediation: Cow::Borrowed(""),
            })
            .is_some());
    }

    // The mock capture backend reports injected pre-open permission states
    // (the probe the runtime feeds the controller with).
    let capture = greencam_core::MockCapture::new()
        .with_permission(PermissionState::Denied(DeniedBy::Consent));
    assert_eq!(
        capture.permission(),
        PermissionState::Denied(DeniedBy::Consent)
    );

    // Whatever the host facade probes, the gate mapping stays consistent.
    let probed = probe_capture_permission();
    let expected = match probed {
        PermissionState::Granted | PermissionState::NotRequired => PermissionGate::Proceed,
        PermissionState::Unknown => PermissionGate::PromptBeforeOpen,
        PermissionState::Denied(DeniedBy::Consent) => PermissionGate::InAppConsent,
        PermissionState::Denied(by) => PermissionGate::Blocked(by),
    };
    c.set_permission_state(probed);
    assert_eq!(c.permission_gate(), expected);
}

// ---------------------------------------------------------------------------
// 5. Self-capture loopback filter (OS-blind public contract)
// ---------------------------------------------------------------------------

#[test]
fn enumerate_never_exposes_a_self_capture_loopback_node() {
    // `greencam_io::host`'s deep predicate (`is_self_capture_node`) is private
    // and unit-tested inside `greencam-io`; this gate asserts the public
    // contract the UI relies on: the mock device is always listed first and
    // no enumerated capture device can be a GreenCam/v4l2loopback output node
    // (self-capture feedback-loop prevention, spec §6.1B).
    let devices = enumerate_capture_devices();
    let mock = devices.first().expect("mock device always listed");
    assert_eq!(mock.device_id, MOCK_DEVICE_ID);
    assert!(mock.is_mock);
    for device in &devices {
        let hay = format!("{} {}", device.device_id, device.label).to_ascii_lowercase();
        assert!(
            !hay.contains("loopback"),
            "self-capture loopback node leaked into the capture list: {:?}",
            device.device_id
        );
        assert!(
            !hay.contains("virtual camera"),
            "GreenCam's own output node leaked into the capture list: {:?}",
            device.device_id
        );
    }

    // The mock capture opens on every OS with no permission step, and the
    // M5 vcam setup helper stays unavailable (plan Task 2 contract).
    let opened = open_capture(CaptureReq {
        device_id: Some(MOCK_DEVICE_ID.to_owned()),
        width: 160,
        height: 120,
        fps: 60,
        preferred_formats: vec![FrameFormat::Rgba8Unorm],
        prefer_mjpg: false,
    })
    .expect("mock capture opens on every OS");
    let mut capture = opened.capture;
    let layout = opened.layout;
    assert!(
        opened.wire_format.is_none(),
        "mock capture reports no wire codec — display must not invent one"
    );
    assert_eq!(layout.width, 160);
    assert_eq!(layout.height, 120);
    assert_eq!(capture.permission(), PermissionState::NotRequired);
    let mut buf = vec![0u8; layout.byte_len()];
    assert!(capture.poll(&mut buf).expect("mock poll").is_some());
    // Helper availability tracks platform polkit (`pkexec`) presence.
    let _helper_avail = vcam_setup_helper_available();
}

// ---------------------------------------------------------------------------
// 6. string_table_lint (spec §6.4)
// ---------------------------------------------------------------------------

/// Built dynamically (per `greencam-core/tests/cfg_and_abi_gates.rs`) so this
/// test file never contains the literal target-check needle itself.
const BANNED_TARGET_OS_NEEDLE: &str = concat!("cfg(", "target_os");

/// User-facing egui calls whose string arguments must come from the
/// `StringTable` (spec §6.4 denylist). Method form: the last path segment
/// after a `.` receiver.
const DENIED_METHOD_CALLS: [&str; 11] = [
    "label",
    "button",
    "small_button",
    "selectable_label",
    "checkbox",
    "radio_value",
    "heading",
    "strong",
    "small",
    "monospace",
    "on_hover_text",
];

/// Path-form denied calls (no receiver dot).
const DENIED_PATH_CALLS: [&str; 3] = ["RichText::new", "Window::new", "ComboBox::from_label"];

// Finding 47: the former X/Y/W/H label exception is REMOVED — the axis
// identifiers moved into the StringTable (`StrKey::AxisFieldX`..`AxisFieldH`),
// so the lint carries no content exception at all: every literal argument of
// a denied call is a violation, in every panel, on every call.

/// Explicitly allowlisted identifier/formatting calls (never displayed copy):
/// the self-test proves they pass the scanner and are absent from the
/// denylists (spec §6.4 allowlist).
const ALLOWLISTED_CALLS: [&str; 4] = [
    "Id::new",
    "id_salt",
    "ComboBox::from_id_salt",
    "ScrollArea::id_salt",
];

#[derive(Debug, Eq, PartialEq)]
struct PanelViolation {
    file: String,
    line_num: usize,
    line: String,
    detail: String,
}

/// Line-number lookup table over `contents`.
struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    fn new(contents: &str) -> Self {
        let mut starts = vec![0usize];
        for (idx, ch) in contents.char_indices() {
            if ch == '\n' {
                starts.push(idx + 1);
            }
        }
        Self { starts }
    }

    fn line_of(&self, byte: usize) -> usize {
        // Binary search: the greatest start <= byte.
        match self.starts.binary_search(&byte) {
            Ok(line) => line + 1,
            Err(0) => 1,
            Err(line) => line,
        }
    }

    fn line_text(&self, contents: &str, byte: usize) -> String {
        let line = self.line_of(byte);
        contents
            .lines()
            .nth(line - 1)
            .unwrap_or_default()
            .trim()
            .to_owned()
    }
}

/// Skips a string/char literal starting at `bytes[i]` (the quote), returning
/// the index just past it. Handles escapes; treats `'` lifetimes as plain
/// characters (a `'` not followed by a char-literal body is not a literal).
fn skip_literal(bytes: &[u8], mut i: usize) -> usize {
    let quote = bytes[i];
    i += 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b => {
                if b == quote {
                    return i + 1;
                }
                i += 1;
            }
        }
    }
    i
}

/// True when `bytes[i..]` starts a char literal (as opposed to a lifetime):
/// `'\n'`-style escapes, or a single non-identifier char followed by `'`.
fn starts_char_literal(bytes: &[u8], i: usize) -> bool {
    matches!(bytes.get(i), Some(b'\\'))
        || (bytes
            .get(i)
            .is_some_and(|c| !c.is_ascii_alphanumeric() && *c != b'_' && *c != b'\\')
            && bytes.get(i + 1) == Some(&b'\''))
}

/// Extracts top-level argument spans of the call whose `(` is at `open`.
/// Skips nested parens, string/char literals, and comments; splits on
/// depth-0 commas. Returns `(args, close_paren)`.
fn extract_call_args(bytes: &[u8], open: usize) -> (Vec<(usize, usize)>, usize) {
    let mut args = Vec::new();
    let mut depth = 1usize;
    let mut start = open + 1;
    let mut i = open + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => i = skip_literal(bytes, i),
            b'\'' if starts_char_literal(bytes, i + 1) => i = skip_literal(bytes, i),
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    if bytes[i] == b')' {
                        args.push((start, i));
                        return (args, i);
                    }
                    // Unbalanced close (mismatched bracket form) — stop.
                    args.push((start, i));
                    return (args, i);
                }
            }
            b',' if depth == 1 => {
                args.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    args.push((start, bytes.len()));
    (args, bytes.len())
}

fn is_denied_call(token: &str) -> Option<String> {
    // Path form: the last two `::`-joined segments match a denied path
    // (`Window::new`, or fully qualified `egui::Window::new`).
    let segments: Vec<&str> = token.split("::").collect();
    if segments.len() >= 2 {
        let last = segments.len() - 1;
        let tail = format!("{}::{}", segments[last - 1], segments[last]);
        if DENIED_PATH_CALLS.contains(&tail.as_str()) {
            return Some(token.to_owned());
        }
    }
    // Method form: `<receiver>.<name>` where <name> is denied. A bare
    // identifier (`colored_label`) never matches — segments are compared
    // whole, so `label` inside `colored_label` cannot trip this.
    if let Some((receiver, name)) = token.rsplit_once('.') {
        if !receiver.is_empty() && DENIED_METHOD_CALLS.contains(&name) {
            return Some(token.to_owned());
        }
    }
    None
}

/// Scans one panel source for user-facing string literals in denied egui
/// calls and for target-check cfg attributes. Factored out so the synthetic
/// self-test proves detection without touching the real tree (the
/// `ui_boundary_scan.rs` pattern).
fn scan_panels_str(file: &str, contents: &str) -> Vec<PanelViolation> {
    let bytes = contents.as_bytes();
    let lines = LineIndex::new(contents);
    let mut violations = Vec::new();

    // Target-check needle: panels live in the frontend crate but must still
    // carry no OS cfg of their own (greencam-io owns every target split).
    for (idx, line) in contents.lines().enumerate() {
        if line.contains(BANNED_TARGET_OS_NEEDLE) {
            violations.push(PanelViolation {
                file: file.to_owned(),
                line_num: idx + 1,
                line: line.trim().to_owned(),
                detail: "target-check cfg outside greencam-io".to_owned(),
            });
        }
    }

    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'"' => i = skip_literal(bytes, i),
            b'\'' if starts_char_literal(bytes, i + 1) => i = skip_literal(bytes, i),
            b'\'' => i += 1, // lifetime
            c if c.is_ascii_alphabetic() || c == b'_' => {
                // Whole path token: idents joined by `::`, dotted receiver.
                let start = i;
                let mut end = i;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                {
                    end += 1;
                }
                // Extend across `::` and `.` joins (receiver paths).
                loop {
                    if bytes.get(end) == Some(&b':') && bytes.get(end + 1) == Some(&b':') {
                        let mut next = end + 2;
                        while next < bytes.len()
                            && (bytes[next].is_ascii_alphanumeric() || bytes[next] == b'_')
                        {
                            next += 1;
                        }
                        if next == end + 2 {
                            break;
                        }
                        end = next;
                    } else if bytes.get(end) == Some(&b'.') {
                        let mut next = end + 1;
                        while next < bytes.len()
                            && (bytes[next].is_ascii_alphanumeric() || bytes[next] == b'_')
                        {
                            next += 1;
                        }
                        if next == end + 1 {
                            break;
                        }
                        end = next;
                    } else {
                        break;
                    }
                }
                i = end;
                if bytes.get(i) == Some(&b'(') {
                    let token = contents[start..i].to_owned();
                    if let Some(call) = is_denied_call(&token) {
                        let (args, _) = extract_call_args(bytes, i);
                        for (arg_start, arg_end) in args {
                            // The first meaningful token decides: a literal
                            // argument (possibly after comments) is denied;
                            // StringTable lookups, identifiers, and `format!`
                            // unit masks (spec §6.4 allowlist) pass.
                            let Some(first) = first_meaningful(bytes, arg_start, arg_end) else {
                                continue;
                            };
                            if bytes[first] != b'"' {
                                continue;
                            }
                            let literal_end = skip_literal(bytes, first);
                            // An empty-string placeholder (`""`, e.g. an
                            // icon-only checkbox label) renders no copy —
                            // not user-facing text.
                            if literal_end - first == 2 {
                                continue;
                            }
                            // Finding 47: no content exception — every
                            // remaining literal argument is a violation.
                            violations.push(PanelViolation {
                                file: file.to_owned(),
                                line_num: lines.line_of(first),
                                line: lines.line_text(contents, first),
                                detail: format!("{call} takes a user-facing string literal"),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    violations
}

/// Index of the first byte of `bytes[start..end]` that is neither
/// whitespace nor inside a comment, or `None` when the span holds neither.
/// Lets the arg check see through leading comments (a literal on line 3 of
/// a multi-line call is still a literal argument).
fn first_meaningful(bytes: &[u8], start: usize, end: usize) -> Option<usize> {
    let mut i = start;
    while i < end {
        match bytes[i] {
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < end && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let mut j = i + 2;
                while j + 1 < end && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                    j += 1;
                }
                i = (j + 2).min(end);
            }
            _ => return Some(i),
        }
    }
    None
}

fn collect_panel_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", dir.display()))
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("rs"))
        .collect();
    files.sort();
    files
}

/// The lint gate: every landed panel file is free of user-facing literals.
#[test]
fn string_table_lint_panels_carry_no_user_facing_literals() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/frontend/egui/panels");
    assert!(dir.is_dir(), "expected panels dir at {}", dir.display());
    let files = collect_panel_files(&dir);
    assert!(
        files.len() >= 8,
        "string_table_lint only saw {} panel files; expected the full Tasks 9+10 set",
        files.len()
    );

    let mut violations = Vec::new();
    for path in &files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        let contents = fs::read_to_string(path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        violations.extend(scan_panels_str(&name, &contents));
    }

    assert!(
        violations.is_empty(),
        "user-facing string literals in egui panel modules (spec §6.4: strings \
         are data in the StringTable, not literals). Move each to a StrKey: \
         {violations:#?}"
    );
}

/// Proves the scanner detects synthetic violations and passes every
/// allowlisted form (the `ui_boundary_scan.rs` self-test pattern).
#[test]
fn string_table_lint_self_test_detects_synthetic_violations() {
    let synthetic = "crates/greencam-ui/src/frontend/egui/panels/synthetic.rs";

    let clean = "\
pub fn ok(ui: &mut egui::Ui, strings: &StringTable) {
    ui.label(strings.get(StrKey::LookLabel));
    ui.checkbox(&mut enabled, strings.get(StrKey::ControlEnabled));
    ui.selectable_label(selected, name.as_str());
    ui.strong(format!(\"#{instance_id} {name}\"));
    ui.colored_label(color, format!(\"{glyph} {text}\"));
    ComboBox::from_id_salt(\"look_selector\").show_ui(ui, |ui| {});
    let id = egui::Id::new(\"row\");
    ui.horizontal(|ui| { ui.small_button(strings.get(StrKey::ActionCopy)); });
    ui.checkbox(&mut enabled, \"\");
}
";
    assert!(
        scan_panels_str(synthetic, clean).is_empty(),
        "false positives on allowlisted clean code"
    );

    let denied_literals = [
        "ui.label(\"Hello\");",
        "ui.button(\"Start\");",
        "ui.small_button(\"Copy\");",
        "ui.selectable_label(sel, \"Preview only\");",
        "ui.checkbox(on, \"Mirror Preview (self-view only)\");",
        "ui.radio_value(360, \"360p\");",
        "ui.heading(\"Look\");",
        "ui.strong(\"Save\");",
        "ui.small(\"ms\");",
        "ui.monospace(\"0.4 ms\");",
        "ui.on_hover_text(\"Requires Person Cutout (M6)\");",
        "RichText::new(\"Σ layers\").size(12.0);",
        "egui::Window::new(\"Quit\").show(ctx, |ui| {});",
        "egui::ComboBox::from_label(\"Camera\").show_ui(ctx, |ui| {});",
    ];
    for source in denied_literals {
        let violations = scan_panels_str(synthetic, source);
        assert_eq!(
            violations.len(),
            1,
            "expected detection of {source:?}, got {violations:#?}"
        );
        assert_eq!(violations[0].line_num, 1);
        assert!(violations[0].detail.contains("string literal"));
    }

    // Multi-line calls and literals hidden after comments are still caught.
    let multiline = "\
fn row(ui: &mut egui::Ui) {
    ui.label(
        // a comment with \"quoted text\"
        \"Moved to position\",
    );
}
";
    assert_eq!(scan_panels_str(synthetic, multiline).len(), 1);

    // The written-down allowlist never trips the denylists.
    for token in ALLOWLISTED_CALLS {
        assert!(
            is_denied_call(token).is_none(),
            "allowlisted call {token} must not be denied"
        );
    }

    // Finding 47: the X/Y/W/H exception is GONE — those identifiers moved
    // into the StringTable, so even the former exception content is now a
    // violation on every denied call, in any context.
    for not_allowed in [
        "ui.label(\"X\");", // former exception content, label call
        "ui.label(\"Y\");",
        "ui.label(\"W\");",
        "ui.label(\"H\");",
        "ui.button(\"X\");",    // not a label call
        "ui.strong(\"X\");",    // not a label call
        "ui.label(\"XY\");",    // not one of the four identifiers
        "ui.label(\"x\");",     // case matters: lowercase is not the identifier
        "ui.label(\"Width\");", // a word is copy, not a field identifier
    ] {
        assert_eq!(
            scan_panels_str(synthetic, not_allowed).len(),
            1,
            "no content exception may survive: {not_allowed:?}"
        );
    }

    // Finding 47: variable-bound arguments (identifier-first args) are
    // outside the scanner's reach — that is why every displayed copy must
    // come from the StringTable. The real-tree lint above proves the panels
    // comply; this pins the scanner's documented boundary.
    assert!(
        scan_panels_str(
            synthetic,
            "let label = strings.get(StrKey::AxisFieldX);\nui.label(label);"
        )
        .is_empty(),
        "identifier-bound args pass the scanner (StringTable discipline covers them)"
    );

    // Lookalikes must not match: `colored_label` (not denied), string
    // CONTENTS mentioning denied names, and `from_id_salt` allowlisting.
    let lookalikes = [
        "ui.colored_label(color, copy);",
        "let s = \"ui.label(\\\"x\\\")\";",
        "ComboBox::from_id_salt(\"x\");",
        "ScrollArea::id_salt(\"x\").show(ui, |ui| {});",
    ];
    for source in lookalikes {
        assert!(
            scan_panels_str(synthetic, source).is_empty(),
            "false positive on {source:?}"
        );
    }

    // The target-check needle is detected — built with concat! (split so no
    // literal in THIS file ever holds the banned substring; the
    // cfg_and_abi_gates pattern) yet the scanner still sees it at runtime.
    let cfg_line = concat!("#[", "cfg(", "target_os", " = \"linux\")]");
    let violations = scan_panels_str(synthetic, cfg_line);
    assert_eq!(violations.len(), 1, "target-check cfg must be denied");
    assert!(violations[0].detail.contains("target-check"));
}

// ---------------------------------------------------------------------------
// Fixture helper (manifest loading for the phase-2 banner test)
// ---------------------------------------------------------------------------

fn fixture_manifest(id: &str) -> greencam_plugin::manifest::PluginManifest {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join(format!("{id}.gcplug"));
    greencam_plugin::manifest::load_plugin_manifest(&path).expect("fixture manifest")
}
