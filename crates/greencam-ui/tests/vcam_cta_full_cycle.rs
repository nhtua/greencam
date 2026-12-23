//! UX-01 (M5 UX remediation Task 2): the full CTA liveness cycle on a real
//! `v4l2loopback` sink through the PRODUCTION wiring — `PortHandle` wrapping
//! a real [`PipelineSession`], boxed as `Box<dyn PipelinePort>` into an
//! [`AppController`]. This is the exact shape `window.rs` / `build_runtime`
//! build, so it proves the `PortHandle` forwarding fix end to end:
//! Preview → `Start` → `Starting…` → live `Stop` + named tally → `Stop` →
//! `Start` / preview tally.
//!
//! SETUP (exact):
//!   sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
//! RUN:
//!   cargo test -p greencam-ui --test vcam_cta_full_cycle -- --ignored

use std::path::{Path, PathBuf};
use std::time::Duration;

use greencam_core::{CaptureReq, FrameFormat, FrameLayout, HostPlatform, SinkKind, SinkState};
use greencam_io::host::{enumerate_output_sinks, MOCK_DEVICE_ID, V4L2LOOPBACK_SINK_ID};
use greencam_ui::app::controller::{AppController, Cta};
use greencam_ui::app::persistence::SettingsStore;
use greencam_ui::app::pipeline::PipelineSession;
use greencam_ui::app::port::OutputCmd;
use greencam_ui::app::PipelinePort;
use greencam_ui::app::StrKey;
use greencam_ui::surface::PortHandle;

fn plugins_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

/// Tiny RAII temp config dir (same pattern as the ignored sibling test).
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "greencam-cta-cycle-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore]
fn cta_full_cycle_on_real_v4l2_sink() {
    // SETUP gate (same contract as `vcam_attach_after_ready`): with the
    // module loaded the v4l2loopback sink must enumerate and be Ready.
    let sinks = enumerate_output_sinks();
    let vcam = sinks
        .iter()
        .find(|s| s.sink_id == V4L2LOOPBACK_SINK_ID)
        .unwrap_or_else(|| {
            panic!(
                "v4l2loopback sink not enumerated — run: \
                 sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1"
            )
        });
    assert_eq!(
        vcam.state,
        SinkState::Ready,
        "with the module loaded the sink must be Ready, got {:?}",
        vcam.state
    );

    let dir = plugins_dir();
    let req = CaptureReq {
        device_id: Some(MOCK_DEVICE_ID.to_owned()),
        width: 160,
        height: 120,
        fps: 60,
        preferred_formats: vec![FrameFormat::Rgba8Unorm],
        prefer_mjpg: false,
    };
    let session =
        PipelineSession::new_headless_mock(&[dir.as_path()], req).expect("session builds");
    // The production box: PortHandle over the real session, cloned into the
    // controller exactly as window.rs / build_runtime wire it.
    let mut handle = PortHandle::new(session);
    let tmp = TempDir::new("cta-cycle");
    let mut ctrl = AppController::new(
        Box::new(handle.clone()),
        SettingsStore::with_root(tmp.path()),
        HostPlatform::Linux,
    );

    // 1. Fresh session: Preview → green Start, nothing live.
    let _ = ctrl.build_view_model(0);
    assert_eq!(ctrl.cta(), Cta::Start);
    assert!(ctrl.active_sink().is_none());

    // 2. Activation requested → transient Starting… (the sink is not live
    //    yet, so Starting cannot be skipped at this point).
    ctrl.note_activation_requested();
    assert_eq!(ctrl.cta(), Cta::Starting);
    assert_eq!(ctrl.cta().label_key(), Some(StrKey::CtaStarting));

    // 3. Start through the production port; tick until the sink is live.
    //    YUYV 160x120 at the standard 2 B/px stride — the packable preset
    //    geometry (same as vcam_attach_after_ready).
    let layout = FrameLayout {
        width: 160,
        height: 120,
        stride_bytes: 320,
        format: FrameFormat::Yuyv,
    };
    handle.send_output_cmd(OutputCmd::Start {
        sink_id: V4L2LOOPBACK_SINK_ID.to_owned(),
        layout,
    });
    let mut live = false;
    for step in 0..400u64 {
        handle.tick_render().expect("tick_render");
        let _ = ctrl.build_view_model(step * 5);
        if ctrl.active_sink().is_some() {
            live = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        live,
        "the v4l2loopback sink must go live (module loaded, /dev/video10 present)"
    );
    assert_eq!(
        ctrl.cta(),
        Cta::Stop,
        "a live sink flips the CTA to Stop (UX-01)"
    );
    let sink = ctrl.active_sink().expect("live sink identity");
    assert_eq!(sink.id, V4L2LOOPBACK_SINK_ID);
    assert_eq!(sink.kind, SinkKind::VirtualCamera);
    assert!(sink.generation >= 1);

    // 4. The live identity survives repaints with no new frame (no further
    //    ticks — only view-model rebuilds over the same pipeline state).
    let _ = ctrl.build_view_model(5_000);
    let _ = ctrl.build_view_model(5_100);
    assert_eq!(ctrl.cta(), Cta::Stop);
    assert_eq!(
        ctrl.active_sink().map(|s| s.id.as_str()),
        Some(V4L2LOOPBACK_SINK_ID)
    );

    // 5. The live tally names the sink (frozen formatter).
    assert_eq!(
        ctrl.strings()
            .tally_virtual_camera_on_sink(V4L2LOOPBACK_SINK_ID),
        "Virtual camera on — v4l2loopback"
    );

    // 6. Stop reverses both: live identity cleared, CTA back to Start.
    handle.send_output_cmd(OutputCmd::Stop);
    let mut stopped = false;
    for _ in 0..40 {
        handle.tick_render().expect("tick_render");
        let _ = ctrl.build_view_model(6_000);
        std::thread::sleep(Duration::from_millis(5));
        if ctrl.active_sink().is_none() && ctrl.cta() == Cta::Start {
            stopped = true;
            break;
        }
    }
    assert!(
        stopped,
        "Stop must clear the live identity and restore Start"
    );
    assert!(ctrl.active_sink().is_none());
    assert_eq!(ctrl.cta(), Cta::Start);
}
