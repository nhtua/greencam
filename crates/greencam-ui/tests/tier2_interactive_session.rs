//! End-to-end M7 integration test: `tier2_interactive_session` (plan Task 14).
//!
//! Exercises `PipelineSession::new_headless_mock` against the bundled
//! `plugins/` directory:
//! 1. Startup discovers both `golden-aura` and `soap-bubble-play` as
//!    `PluginTier::Tier2Wasm` in `PluginState::Enabled` with zero errors.
//! 2. Enabling and disabling both interactive layers transitions control-plane
//!    timing between active (`> 0 ns`) and idle (`0 ns`, passthrough).
//! 3. Reordering both interactive layers below, above, and bracketing
//!    `PersonCutout` ticks cleanly with zero panics.
//! 4. `UiCommand::ResetTrappedPlugin` emits `AppEffect::ResetTrappedPlugin`,
//!    and `PipelinePort::reset_trapped_plugin` through `PortHandle` runs cleanly.
//! 5. `poll_plugin_diagnostics()` surfaces both Tier-2 plugins throughout.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use greencam_core::{CaptureReq, FrameFormat, HostPlatform, LayerKind};
use greencam_io::MOCK_DEVICE_ID;
use greencam_plugin::state::{PluginDiagnostics, PluginState, PluginTier};
use greencam_ui::app::command::UiCommand;
use greencam_ui::app::controller::AppController;
use greencam_ui::app::effect::AppEffect;
use greencam_ui::app::persistence::SettingsStore;
use greencam_ui::app::pipeline::PipelineSession;
use greencam_ui::app::port::PipelinePort;
use greencam_ui::surface::PortHandle;

static COUNTER: AtomicU64 = AtomicU64::new(0);

const GOLDEN_AURA_ID: &str = "golden-aura";
const SOAP_BUBBLE_ID: &str = "soap-bubble-play";

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "greencam-m7-tier2-session-{}-{n}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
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

fn mock_req() -> CaptureReq {
    CaptureReq {
        device_id: Some(MOCK_DEVICE_ID.to_owned()),
        width: 160,
        height: 120,
        fps: 60,
        preferred_formats: vec![FrameFormat::Rgba8Unorm],
        prefer_mjpg: false,
    }
}

fn bundled_plugins_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

fn find_diag<'a>(diags: &'a [PluginDiagnostics], id: &str) -> &'a PluginDiagnostics {
    diags
        .iter()
        .find(|d| d.plugin_id == id)
        .unwrap_or_else(|| panic!("expected diagnostics entry for {id}"))
}

fn assert_tier2_enabled(diags: &[PluginDiagnostics], id: &str) {
    let diag = find_diag(diags, id);
    assert_eq!(diag.tier, PluginTier::Tier2Wasm, "{id} must be Tier2Wasm");
    assert_eq!(diag.state, PluginState::Enabled, "{id} must be Enabled");
    assert_eq!(diag.trapped_count, 0, "{id} must have 0 traps");
    assert_eq!(diag.uniform_overrun_count, 0, "{id} must have 0 overruns");
    assert_eq!(diag.last_trap_reason, None, "{id} must have no trap reason");
}

#[test]
fn tier2_bundled_discovery_toggle_reorder_and_reset() {
    let store_dir = TempDir::new("store");
    let bundled = bundled_plugins_dir();

    let session = PipelineSession::new_headless_mock(&[bundled.as_path()], mock_req())
        .expect("headless session with bundled plugins");
    let mut port = PortHandle::new(session);

    // 1. Startup discovers both Tier-2 interactive plugins cleanly.
    let initial_diags = port.poll_plugin_diagnostics();
    assert_tier2_enabled(&initial_diags, GOLDEN_AURA_ID);
    assert_tier2_enabled(&initial_diags, SOAP_BUBBLE_ID);

    let mut controller = AppController::new(
        Box::new(port.clone()),
        SettingsStore::with_root(store_dir.path()),
        HostPlatform::Linux,
    );
    let mut prefs = controller.prefs().clone();
    prefs.output_resolution = 360;
    controller
        .apply_device_prefs(prefs)
        .expect("apply P360 prefs");
    let _ = controller.flush_frame_boundary();
    for manifest in port.manifests() {
        controller.register_manifest(manifest);
    }

    // Idle startup tick: no active Tier-2 instances, passthrough, 0 control timing.
    assert!(controller.flush_frame_boundary().is_none());
    let idle_tick = port.with(PipelinePort::tick_render).expect("idle tick");
    assert!(idle_tick.passthrough);
    assert_eq!(port.poll_control_timing_ns(), 0);

    // 2. Enable both interactive layers and verify active execution timing.
    let aura_id = controller
        .instantiate_layer(GOLDEN_AURA_ID)
        .expect("instantiate golden-aura");
    let bubble_id = controller
        .instantiate_layer(SOAP_BUBBLE_ID)
        .expect("instantiate soap-bubble-play");
    let active_cfg = controller.flush_frame_boundary().expect("active config");
    assert_eq!(active_cfg.layers.len(), 2);
    assert!(active_cfg
        .layers
        .iter()
        .all(|l| l.kind == LayerKind::Interactive));

    let mut active_control_ns = 0u32;
    for _ in 0..3 {
        let outcome = port.with(PipelinePort::tick_render).expect("active tick");
        assert!(!outcome.passthrough);
        active_control_ns = port.poll_control_timing_ns();
    }
    assert!(
        active_control_ns > 0,
        "expected non-zero control_ns with two active Tier-2 layers"
    );

    // Disable both interactive layers -> idle passthrough and 0 control timing.
    assert!(controller.set_layer_enabled(aura_id, false));
    assert!(controller.set_layer_enabled(bubble_id, false));
    let _ = controller.flush_frame_boundary().expect("disabled config");
    let disabled_tick = port.with(PipelinePort::tick_render).expect("disabled tick");
    assert!(disabled_tick.passthrough);
    assert_eq!(port.poll_control_timing_ns(), 0);

    // Re-enable both interactive layers -> active execution resumes.
    assert!(controller.set_layer_enabled(aura_id, true));
    assert!(controller.set_layer_enabled(bubble_id, true));
    let _ = controller
        .flush_frame_boundary()
        .expect("re-enabled config");
    let reenabled_tick = port
        .with(PipelinePort::tick_render)
        .expect("re-enabled tick");
    assert!(!reenabled_tick.passthrough);
    assert!(port.poll_control_timing_ns() > 0);

    // 3. Reorder interactive layers below, above, and bracketing PersonCutout.
    let cutout_id = controller
        .instantiate_builtin_person_cutout()
        .expect("instantiate person-cutout");

    // Both interactive layers below PersonCutout (rail 0 = top of GPU stack).
    assert!(controller.move_layer(cutout_id, 0));
    let below_cfg = controller.flush_frame_boundary().expect("below config");
    let pos_of = |id: u64| {
        below_cfg
            .layers
            .iter()
            .position(|l| l.instance_id == id)
            .expect("layer present")
    };
    assert!(pos_of(aura_id) < pos_of(cutout_id));
    assert!(pos_of(bubble_id) < pos_of(cutout_id));
    let below_tick = port.with(PipelinePort::tick_render).expect("below tick");
    assert!(!below_tick.passthrough);

    // Both interactive layers above PersonCutout (rail 2 = bottom of GPU stack).
    assert!(controller.move_layer(cutout_id, 2));
    let above_cfg = controller.flush_frame_boundary().expect("above config");
    let pos_of = |id: u64| {
        above_cfg
            .layers
            .iter()
            .position(|l| l.instance_id == id)
            .expect("layer present")
    };
    assert!(pos_of(aura_id) > pos_of(cutout_id));
    assert!(pos_of(bubble_id) > pos_of(cutout_id));
    let above_tick = port.with(PipelinePort::tick_render).expect("above tick");
    assert!(!above_tick.passthrough);

    // Bracket PersonCutout: bubble below, aura above.
    assert!(controller.move_layer(aura_id, 0));
    assert!(controller.move_layer(bubble_id, 2));
    let bracket_cfg = controller.flush_frame_boundary().expect("bracket config");
    let pos_of = |id: u64| {
        bracket_cfg
            .layers
            .iter()
            .position(|l| l.instance_id == id)
            .expect("layer present")
    };
    assert!(pos_of(bubble_id) < pos_of(cutout_id));
    assert!(pos_of(cutout_id) < pos_of(aura_id));
    let bracket_tick = port.with(PipelinePort::tick_render).expect("bracket tick");
    assert!(!bracket_tick.passthrough);

    // 4. ResetTrappedPlugin dispatches cleanly through PortHandle.
    let effects = controller.apply(UiCommand::ResetTrappedPlugin(GOLDEN_AURA_ID.to_owned()));
    assert_eq!(
        effects.len(),
        1,
        "expected single ResetTrappedPlugin effect"
    );
    match &effects[0] {
        AppEffect::ResetTrappedPlugin(plugin_id) => {
            assert_eq!(plugin_id, GOLDEN_AURA_ID);
            port.reset_trapped_plugin(plugin_id);
        }
        other => panic!("unexpected effect: {other:?}"),
    }
    port.reset_trapped_plugin(SOAP_BUBBLE_ID);
    let post_reset_tick = port
        .with(PipelinePort::tick_render)
        .expect("post-reset tick");
    assert!(!post_reset_tick.passthrough);

    // 5. Diagnostics continue to surface both Tier-2 plugins cleanly.
    let final_diags = port.poll_plugin_diagnostics();
    assert_tier2_enabled(&final_diags, GOLDEN_AURA_ID);
    assert_tier2_enabled(&final_diags, SOAP_BUBBLE_ID);
}
