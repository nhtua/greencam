//! End-to-end integration tests for the Wi-Fi phone camera companion flow
//! wired into `greencam-ui` (Wave 4 Task 10).

#![forbid(unsafe_code)]

use std::net::{Ipv4Addr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use greencam_companion::{
    open_companion_capture, CompanionConfig, CompanionSessionState, WIFI_CAMERA_DEVICE_ID,
};
use greencam_core::{CaptureReq, FrameFormat, OutputOrientation, OutputPreset};
use greencam_gpu::ingest::GpuContext;
use greencam_io::MOCK_DEVICE_ID;
use greencam_ui::app::pipeline::PipelineSession;
use greencam_ui::app::port::{MockPipeline, PipelinePort};
use greencam_ui::surface::PortHandle;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "greencam-wifi-flow-{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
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

fn wifi_req() -> CaptureReq {
    CaptureReq {
        device_id: Some(WIFI_CAMERA_DEVICE_ID.to_owned()),
        width: 1280,
        height: 720,
        fps: 30,
        preferred_formats: vec![FrameFormat::PlanarYuv420],
        prefer_mjpg: false,
    }
}

fn extract_host_port(url: &str) -> String {
    let rest = url.strip_prefix("https://").expect("https scheme");
    rest.split('/').next().expect("host:port").to_owned()
}

fn extract_port(url: &str) -> u16 {
    let host_port = extract_host_port(url);
    host_port
        .rsplit(':')
        .next()
        .expect("port")
        .parse()
        .expect("numeric port")
}

#[test]
fn portrait_dimensions_and_port_handle_forwarding() {
    assert_eq!(
        OutputPreset::P720.dimensions_for(OutputOrientation::Portrait),
        (720, 1280)
    );
    assert_eq!(
        OutputPreset::P1080.dimensions_for(OutputOrientation::Portrait),
        (1080, 1920)
    );

    let expected_state = CompanionSessionState::AwaitingPairing {
        url: "https://192.168.1.50:8443/?pin=123456".to_owned(),
        pin: "123456".to_owned(),
        selected_ip: "192.168.1.50".to_owned(),
        available_ips: vec!["192.168.1.50".to_owned(), "10.0.0.2".to_owned()],
    };
    let mut handle = PortHandle::new(MockPipeline {
        companion_state: Some(expected_state.clone()),
        ..MockPipeline::default()
    });

    assert_eq!(handle.companion_state(), Some(expected_state));

    let chosen_ip = Ipv4Addr::new(10, 0, 0, 2);
    handle.select_companion_ip(chosen_ip);
    handle.regenerate_companion_pin();

    handle.with(|mock| {
        assert_eq!(mock.companion_selected_ips, vec![chosen_ip]);
        assert_eq!(mock.companion_regenerate_pin_calls, 1);
    });
}

#[test]
fn companion_open_pair_transitions_and_drop_closes_server() {
    let tmp = TempDir::new("pair");
    let opened = open_companion_capture(
        CompanionConfig {
            logo_png: greencam_ui::LOGO_ICON_PNG,
            data_dir: tmp.path().to_path_buf(),
            preferred_port: 0,
            restrict_key_perms: Some(greencam_io::host::restrict_private_file_permissions),
        },
        wifi_req(),
    )
    .expect("companion capture opens");

    let (url, pin) = match opened.handle.state() {
        CompanionSessionState::AwaitingPairing { url, pin, .. } => (url, pin),
        other => panic!("expected AwaitingPairing, got {other:?}"),
    };
    let port = extract_port(&url);
    let pair_url = format!("https://127.0.0.1:{port}/api/pair");

    let tls = ureq::tls::TlsConfig::builder()
        .disable_verification(true)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .into();

    let body = format!(r#"{{"pin":"{pin}"}}"#);
    let resp = agent
        .post(&pair_url)
        .header("Content-Type", "application/json")
        .send(body.as_bytes())
        .expect("POST /api/pair succeeds");
    assert_eq!(resp.status().as_u16(), 200);
    assert_eq!(
        opened.handle.state(),
        CompanionSessionState::PairedWaitingForStream
    );

    let handle = opened.handle;
    drop(opened.capture);

    let addr = format!("127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if TcpStream::connect_timeout(
            &addr.parse().expect("socket addr"),
            Duration::from_millis(100),
        )
        .is_err()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "companion server port {port} stayed open after dropping capture"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Dropping capture leaves handle readable without panicking.
    assert_eq!(
        handle.state(),
        CompanionSessionState::PairedWaitingForStream
    );
}

#[test]
fn pipeline_session_opens_wifi_camera_and_clears_on_switch() {
    let tmp = TempDir::new("session");
    let ctx = GpuContext::new_headless().expect("headless gpu");
    let plugins_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
    let mut session = PipelineSession::with_context_and_user_plugins(
        &[plugins_dir.as_path()],
        wifi_req(),
        None,
        ctx,
        tmp.path().join("plugins"),
        Some("http://127.0.0.1:1".to_owned()),
    )
    .expect("PipelineSession opens WIFI_CAMERA_DEVICE_ID without OS camera permission");

    assert!(
        matches!(
            session.companion_state(),
            Some(CompanionSessionState::AwaitingPairing { .. })
        ),
        "expected AwaitingPairing companion state, got {:?}",
        session.companion_state()
    );

    session.reconfigure_capture(CaptureReq {
        device_id: Some(MOCK_DEVICE_ID.to_owned()),
        width: 640,
        height: 360,
        fps: 30,
        preferred_formats: vec![FrameFormat::Rgba8Unorm],
        prefer_mjpg: false,
    });
    assert!(
        session.companion_state().is_none(),
        "switching away from WIFI_CAMERA_DEVICE_ID must clear companion state"
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let _ = session.tick_render();
        if session.negotiated_layout().width == 640 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(session.companion_state().is_none());
    assert_eq!(session.negotiated_layout().width, 640);
}
