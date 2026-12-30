//! Finding 2 (BLOCKER): production plugin creation is wired end to end.
//!
//! * `PipelineSession::new` registers every discovered plugin's filter shader
//!   at construction — a filter layer composites WITHOUT an explicit
//!   `register_filter_shader` call (the compositor no longer skips it).
//! * The windowed startup registers every discovered manifest with the
//!   controller, so `instantiate_layer` (the Add Layer path) succeeds for a
//!   discovered plugin and fails cleanly for an unknown one.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use greencam_core::{HostPlatform, PipelineConfig};
use greencam_io::MOCK_DEVICE_ID;
use greencam_ui::app::controller::AppController;
use greencam_ui::app::persistence::SettingsStore;
use greencam_ui::app::pipeline::PipelineSession;
use greencam_ui::app::port::MockPipeline;
use greencam_ui::app::PipelinePort;

fn plugins_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

fn mock_req() -> greencam_core::CaptureReq {
    greencam_core::CaptureReq {
        device_id: Some(MOCK_DEVICE_ID.to_owned()),
        width: 160,
        height: 120,
        fps: 60,
        preferred_formats: vec![greencam_core::FrameFormat::Rgba8Unorm],
        prefer_mjpg: false,
    }
}

fn temp_store_root(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "greencam-wiring-{tag}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        seq
    ))
}

/// Construction-time registration: a tint-only config composites through the
/// automatically-registered filter shader — zero explicit registration calls.
#[test]
fn construction_registers_every_discovered_filter_shader() {
    let dir = plugins_dir();
    let mut session =
        PipelineSession::new_headless_mock(&[dir.as_path()], mock_req()).expect("session builds");

    // Instantiate a tint-only layer straight from discovery (no session call).
    let registry = greencam_plugin::host::PluginRegistry::discover_from_dirs(&[dir.as_path()]);
    let mut tint = registry
        .instantiate_layer("tint-color", 1)
        .expect("tint-color layer");
    tint.enabled = true;
    session.publish_config(std::sync::Arc::new(PipelineConfig {
        layers: vec![tint],
        output_preset: greencam_core::OutputPreset::P360,
        ..PipelineConfig::default()
    }));

    let mut last = None;
    for _ in 0..20 {
        last = Some(session.tick_render().expect("tick_render"));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let outcome = last.expect("ticks ran");
    assert!(
        !outcome.passthrough,
        "the auto-registered tint filter must composite (finding 2)"
    );
    assert!(outcome.render_passes_executed >= 1);
}

/// The windowed Add Layer path at the controller seam: a discovered manifest
/// registered with the controller instantiates; an unknown plugin does not.
#[test]
fn controller_instantiates_layer_from_registered_manifest() {
    let dir = plugins_dir();
    let session =
        PipelineSession::new_headless_mock(&[dir.as_path()], mock_req()).expect("session builds");
    let manifests = session.manifests();
    assert!(
        manifests.iter().any(|m| m.id == "tint-color"),
        "discovery must surface tint-color"
    );

    let store = SettingsStore::with_root(temp_store_root("add-layer"));
    let mut controller = AppController::new(
        Box::new(MockPipeline::default()),
        store,
        HostPlatform::Linux,
    );

    // Before registration, instantiation fails (the old silent-drop bug).
    assert!(controller.instantiate_layer("tint-color").is_none());

    for manifest in &manifests {
        controller.register_manifest(manifest.clone());
    }
    let id = controller
        .instantiate_layer("tint-color")
        .expect("registered manifest must instantiate");
    assert!(id >= 1);

    std::fs::remove_dir_all(temp_store_root("add-layer")).ok();
}
