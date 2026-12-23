//! Finding 3 (BLOCKER, pipeline side): the readback ring attaches ONLY after
//! a virtual-camera primary actually reaches `Ready`; Preview stays detached.
//!
//! The hermetic half (preview detachment, unknown-sink named state) lives in
//! `src/app/pipeline.rs` unit tests. The attach transition needs a real
//! v4l2loopback node, so it is `#[ignore]`'d per the AGENTS.md hardware rule.
//!
//! SETUP (exact):
//!   sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
//! RUN:
//!   cargo test -p greencam-ui --test vcam_attach_after_ready -- --ignored

use std::path::{Path, PathBuf};
use std::time::Duration;

use greencam_core::{CaptureReq, FrameFormat, FrameLayout, SinkKind, SinkState};
use greencam_io::host::{enumerate_output_sinks, MOCK_DEVICE_ID, V4L2LOOPBACK_SINK_ID};
use greencam_ui::app::pipeline::PipelineSession;
use greencam_ui::app::port::OutputCmd;
use greencam_ui::app::PipelinePort;

fn plugins_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

#[test]
#[ignore]
fn vcam_start_attaches_ring_only_after_primary_ready() {
    // SETUP gate: with the module loaded the v4l2loopback sink must be Ready
    // (same contract as gpu_device_lost_ui_recovery::v4l2loopback_coexistence).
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
    let mut session =
        PipelineSession::new_headless_mock(&[dir.as_path()], req).expect("session builds");

    // YUYV 160x120 at the standard 2 B/px stride — the packable preset geometry.
    let layout = FrameLayout {
        width: 160,
        height: 120,
        stride_bytes: 320,
        format: FrameFormat::Yuyv,
    };
    session.send_output_cmd(OutputCmd::Start {
        sink_id: V4L2LOOPBACK_SINK_ID.to_owned(),
        layout,
    });

    // Tick until the attach transition lands (output thread → UI tick boundary).
    let mut attached = false;
    for _ in 0..200 {
        session.tick_render().expect("tick_render");
        if session.has_output_ring() {
            attached = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        attached,
        "a Ready virtual-camera primary must attach the readback ring"
    );
    assert!(session.output_active());
    assert_eq!(session.poll_status().sink_state, SinkState::Ready);

    // Finding 12: the live sink identity is published — id, kind, and a
    // nonzero generation (every (re)start bumps it).
    let active = session.active_sink().expect("live virtual-camera sink");
    assert_eq!(active.id, V4L2LOOPBACK_SINK_ID);
    assert_eq!(active.kind, SinkKind::VirtualCamera);
    assert!(active.generation >= 1);

    // Stop detaches again — Preview-only rung, zero readback.
    session.send_output_cmd(OutputCmd::Stop);
    std::thread::sleep(Duration::from_millis(20));
    for _ in 0..10 {
        session.tick_render().expect("tick_render");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!session.has_output_ring());
    assert!(!session.output_active());
    // Finding 12: Stop clears the live identity.
    assert!(session.active_sink().is_none());
}
