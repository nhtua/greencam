//! M5 Task 12 named exit suite: composable layer reorder + Look
//! save/revert lifecycle + cost badges (M5 spec §6.3–§6.5, `05` §7, §10).
//!
//! Covers, headless on every OS:
//!
//! 1. Multi-instance image-sticker + tint-color reorder through BOTH landed
//!    public paths — (a) `SettingsStore::save_look` with a swapped layer
//!    order + `UiCommand::Look(LookAction::Load)` through the real
//!    controller → `PipelineSession` publish flow, and (b) direct
//!    `publish_config` of a reordered `Arc<PipelineConfig>` — proving
//!    `pipeline_cache_misses` never moves on the reorder ticks (the
//!    structural reorder re-runs `sync_pipelines`, but every per-layer
//!    pipeline must come from cache).
//! 2. A 60 Hz non-structural slider drag runs ZERO `sync_pipelines` re-runs
//!    (observable: zero new cache misses + `target_generation` never bumps;
//!    the control — an `output_preset` change — proves the observable moves
//!    when a structural resync actually happens).
//! 3. The Look-vs-Device/View dirty split (OPEN-UI-2 / ui-ux §3): Look edits
//!    dirty the draft, prefs never dirty it but still publish, and one
//!    boundary carries both in a single snapshot.
//! 4. The ~50-step Undo/Redo ring (`UNDO_LIMIT` cap), coalesced gizmo drags
//!    = 1 step, undoable `Revert`/`Load`, and the read-only `"Default"` Look
//!    enforced at BOTH store and controller level.
//! 5. Atomic Save/SaveAs/Rename/Delete/reload round-trips incl. corrupt
//!    files, schema drift, and missing-plugin Looks.
//! 6. GPU-timestamp + CPU-fallback cost badges and the 30-frame `Measure Δ`
//!    A/B tracker.
//!
//! `--no-default-features` clean: app/surface layer + `greencam_gpu`/`io`/
//! `plugin` public APIs only, zero egui/winit/rfd imports (enforced by
//! `tests/ui_boundary_scan.rs` and the no-default-features compile).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_core::{
    CaptureReq, FrameFormat, HostPlatform, LayerKind, ModelInputPreset, OutputPreset, ParamValue,
    PipelineConfig, StageId,
};
use greencam_io::MOCK_DEVICE_ID;
use greencam_plugin::host::PluginRegistry;
use greencam_plugin::manifest::{load_plugin_manifest, PluginManifest};
use greencam_ui::app::command::{LookAction, UiCommand};
use greencam_ui::app::controller::{AppController, UNDO_LIMIT};
use greencam_ui::app::diagnostics::{
    BadgeSource, CaptureClass, DiagnosticsAggregator, FrameSample, LayerCostSample,
    MeasureDeltaEvent, MeasureDeltaPhase, MeasureDeltaTracker, TimingSourceKind,
};
use greencam_ui::app::persistence::{
    DeviceViewPrefs, LayerSnapshot, LoadIssue, LookFile, SettingsError, SettingsStore,
    DEFAULT_LOOK, SCHEMA_VERSION,
};
use greencam_ui::app::pipeline::PipelineSession;
use greencam_ui::app::port::{MockPipeline, PipelinePort};
use greencam_ui::surface::PortHandle;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Unique temp config dir per test (same pattern as the crate-internal
/// tests; no `tempfile` dev-dep in this crate).
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "greencam-t12-reorder-{}-{}-{}-{}",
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

fn plugins_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

fn fixture_manifest(id: &str) -> PluginManifest {
    let path = plugins_dir().join(format!("{id}.gcplug"));
    load_plugin_manifest(&path).expect("fixture manifest")
}

fn mock_req(width: u32, height: u32, fps: u32) -> CaptureReq {
    CaptureReq {
        device_id: Some(MOCK_DEVICE_ID.to_owned()),
        width,
        height,
        fps,
        preferred_formats: vec![FrameFormat::Rgba8Unorm],
        prefer_mjpg: false,
    }
}

fn headless_session() -> PipelineSession {
    let dir = plugins_dir();
    let mut session = PipelineSession::new_headless_mock(&[dir.as_path()], mock_req(160, 120, 60))
        .expect("headless mock session builds");
    session
        .register_filter_shader("tint-color")
        .expect("tint-color shader registers");
    session
}

fn registry() -> PluginRegistry {
    PluginRegistry::discover_from_dirs(&[plugins_dir().as_path()])
}

/// Multi-instance stack: tint-color filter (1) + TWO image-sticker overlays
/// (2, 3), manifest defaults, all enabled.
fn multi_layer_config() -> Arc<PipelineConfig> {
    let registry = registry();
    let mut tint = registry.instantiate_layer("tint-color", 1).expect("tint");
    let mut sticker_a = registry
        .instantiate_layer("image-sticker", 2)
        .expect("sticker A");
    let mut sticker_b = registry
        .instantiate_layer("image-sticker", 3)
        .expect("sticker B");
    tint.enabled = true;
    sticker_a.enabled = true;
    sticker_b.enabled = true;
    Arc::new(PipelineConfig {
        layers: vec![tint, sticker_a, sticker_b],
        output_preset: OutputPreset::P360,
        ..PipelineConfig::default()
    })
}

fn tick_n(session: &mut PipelineSession, count: usize) {
    for _ in 0..count {
        session.tick_render().expect("tick_render");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Ticks until the bundled sticker asset decodes + registers (async worker).
fn wait_overlay_ready(session: &mut PipelineSession) {
    for _ in 0..400 {
        session.tick_render().expect("tick_render");
        if session.overlay_cache_len() >= 1 {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("bundled sticker asset never became Ready");
}

fn layer_snapshot(instance_id: u64, plugin_id: &str, opacity: f32) -> LayerSnapshot {
    LayerSnapshot {
        instance_id,
        plugin_id: plugin_id.to_owned(),
        enabled: true,
        opacity,
        scope: None,
        blend: None,
        scale: None,
        params: BTreeMap::new(),
    }
}

// ---------------------------------------------------------------------------
// 1. Composable reorder → zero new pipeline-cache misses
// ---------------------------------------------------------------------------

#[test]
fn reorder_through_saved_look_reuses_cached_pipelines() {
    let tmp = TempDir::new("reorder-look");
    let handle = PortHandle::new(headless_session());
    let mut c = AppController::new(
        Box::new(handle.clone()),
        SettingsStore::with_root(tmp.path()),
        HostPlatform::Linux,
    );
    let mut prefs = c.prefs().clone();
    prefs.output_resolution = 360;
    c.apply_device_prefs(prefs).expect("apply P360 prefs");
    c.register_manifest(fixture_manifest("tint-color"));
    c.register_manifest(fixture_manifest("image-sticker"));

    // Multi-instance stack: tint(1) + sticker(2) + sticker(3).
    let tint = c.instantiate_layer("tint-color").expect("tint");
    let sticker_a = c.instantiate_layer("image-sticker").expect("sticker A");
    let sticker_b = c.instantiate_layer("image-sticker").expect("sticker B");
    assert_eq!((tint, sticker_a, sticker_b), (1, 2, 3));

    // Publish the stack and warm every per-layer pipeline + the sticker
    // assets before measuring.
    let cfg0 = c.flush_frame_boundary().expect("publish");
    assert_eq!(cfg0.layers.len(), 3);
    handle.with(|s| {
        tick_n(s, 5);
        wait_overlay_ready(s);
        tick_n(s, 3);
    });
    let misses_before = handle.with(|s| s.engine().counters().pipeline_cache_misses);

    // Save the draft (order tint, A, B), then swap the STORED order — the
    // exact file shape the Layers rail's MoveLayer produces before saving.
    c.apply(UiCommand::Look(LookAction::SaveAs {
        name: "Reorder".to_owned(),
    }));
    let mut look = c
        .store()
        .load_look("Reorder")
        .expect("load ok")
        .expect("look present")
        .0;
    look.layers.swap(0, 2); // [B, A, tint]
    c.store().save_look(&look).expect("save swapped");

    // Load through the REAL controller → pipeline publish path.
    c.apply(UiCommand::Look(LookAction::Load {
        name: "Reorder".to_owned(),
    }));
    let published = c.flush_frame_boundary().expect("load publishes");
    assert_eq!(
        published
            .layers
            .iter()
            .map(|l| l.instance_id)
            .collect::<Vec<_>>(),
        vec![3, 2, 1],
        "the loaded draft carries the reordered stack"
    );

    // The structural reorder re-runs `sync_pipelines`, but the per-layer
    // pipeline cache must hit — zero new misses (acceptance gate).
    handle.with(|s| tick_n(s, 8));
    assert_eq!(
        handle.with(|s| s.engine().counters().pipeline_cache_misses),
        misses_before,
        "saved-look reorder must reuse cached pipelines"
    );
}

#[test]
fn direct_reordered_publish_reuses_cached_pipelines() {
    let mut session = headless_session();
    session.publish_config(multi_layer_config());
    tick_n(&mut session, 5);
    wait_overlay_ready(&mut session);
    tick_n(&mut session, 3);
    let misses_before = session.engine().counters().pipeline_cache_misses;

    // Same layers, fully swapped order (sticker B first, tint last).
    let registry = registry();
    let mut tint = registry.instantiate_layer("tint-color", 1).expect("tint");
    let mut sticker_a = registry.instantiate_layer("image-sticker", 2).expect("A");
    let mut sticker_b = registry.instantiate_layer("image-sticker", 3).expect("B");
    tint.enabled = true;
    sticker_a.enabled = true;
    sticker_b.enabled = true;
    session.publish_config(Arc::new(PipelineConfig {
        layers: vec![sticker_b, sticker_a, tint],
        output_preset: OutputPreset::P360,
        ..PipelineConfig::default()
    }));
    tick_n(&mut session, 8);

    assert_eq!(
        session.engine().counters().pipeline_cache_misses,
        misses_before,
        "direct reordered publish must reuse cached pipelines"
    );
}

// ---------------------------------------------------------------------------
// 2. 60 Hz drag → zero sync_pipelines re-runs
// ---------------------------------------------------------------------------

#[test]
fn sixty_hz_param_drag_never_resyncs_pipelines() {
    let mut session = headless_session();
    let base = multi_layer_config();
    session.publish_config(Arc::clone(&base));
    tick_n(&mut session, 5);
    wait_overlay_ready(&mut session);
    tick_n(&mut session, 3);

    let misses_before = session.engine().counters().pipeline_cache_misses;
    let gen_before = session.engine().target_generation();
    let frames_before = session.engine().counters().frames_rendered;

    // 60 Hz slider drag: every frame publishes a config whose NON-structural
    // fields churn — params, opacity, mirror_preview, model_id, model_input
    // (spec §6.2 item 2). None of these may re-run `sync_pipelines`: the
    // observables are zero new cache misses and a frozen target_generation.
    for step in 0..60u32 {
        let mut cfg = (*base).clone();
        for (name, value) in cfg.layers[0].params.iter_mut() {
            if name == "strength" {
                *value = ParamValue::Slider(step as f32 * 0.001);
            }
        }
        cfg.layers[0].opacity = 0.5 + (step % 2) as f32 * 0.25;
        cfg.mirror_preview = step % 2 == 0;
        cfg.model_id = format!("model-{step}");
        cfg.model_input = if step % 2 == 0 {
            ModelInputPreset::M256
        } else {
            ModelInputPreset::M512
        };
        session.publish_config(Arc::new(cfg));
        session.tick_render().expect("drag frame");
        std::thread::sleep(Duration::from_millis(2));
    }

    assert_eq!(
        session.engine().counters().pipeline_cache_misses,
        misses_before,
        "drag frames never rebuild a pipeline (0 sync_pipelines re-runs)"
    );
    assert_eq!(
        session.engine().target_generation(),
        gen_before,
        "no structural resync during the drag"
    );
    assert!(
        session.engine().counters().frames_rendered > frames_before + 50,
        "the 60 drag frames actually rendered"
    );

    // Control: a STRUCTURAL change (output_preset) does re-sync and bumps
    // the target generation — proving the observables above move whenever a
    // resync actually happens.
    let mut cfg = (*base).clone();
    cfg.output_preset = OutputPreset::P720;
    session.publish_config(Arc::new(cfg));
    session.tick_render().expect("preset-change frame");
    assert_eq!(
        session.engine().target_generation(),
        gen_before + 1,
        "output_preset change recreates targets -> generation bump"
    );
}

// ---------------------------------------------------------------------------
// 3. Look vs Device/View dirty split (OPEN-UI-2, ui-ux §3)
// ---------------------------------------------------------------------------

#[test]
fn look_and_device_view_dirty_stay_split() {
    let (mut c, handle, _tmp) = controller("split", HostPlatform::Linux);
    c.register_manifest(fixture_manifest("tint-color"));
    let layer = c.instantiate_layer("tint-color").expect("layer");
    c.flush_frame_boundary().expect("base publish");
    assert!(
        !c.publish_pending(),
        "the base publish clears the pending-publish flag"
    );

    // Look edit → pending until the boundary publishes it.
    c.set_layer_opacity(layer, 0.5);
    assert!(c.is_dirty(), "Look edits dirty the draft");
    let look_publish = c.flush_frame_boundary().expect("look publishes");
    assert_eq!(look_publish.layers[0].opacity, 0.5);
    assert!(!c.publish_pending());
    // Finding 4 (inverted): publication is NOT saving — the unsaved-Look
    // flag survives the boundary, so edit → flush → close still prompts.
    assert!(c.is_dirty(), "publishing does not save the Look");

    // Anchor: save the Look so the prefs section below proves on a clean
    // draft that prefs never dirty-tracked the Look.
    c.apply(UiCommand::Look(LookAction::SaveAs {
        name: "Split".to_owned(),
    }));
    assert!(!c.is_dirty());

    // Device/View prefs → NEVER dirty the Look, but still publish.
    c.apply_device_prefs(DeviceViewPrefs {
        output_resolution: 720,
        ..DeviceViewPrefs::default()
    })
    .expect("prefs persist");
    assert!(
        !c.is_dirty(),
        "prefs never dirty-tracked (ui-ux §3: immediate, off-cadence)"
    );
    let prefs_publish = c.flush_frame_boundary().expect("prefs publish");
    assert_eq!(prefs_publish.output_preset, OutputPreset::P720);
    assert!(!c.is_dirty());
    assert!(c.flush_frame_boundary().is_none(), "nothing left pending");
    // Prefs round-trip through the store.
    assert_eq!(c.store().load_settings().0.output_resolution, 720);

    // One boundary carries BOTH a Look edit and pending prefs in the single
    // immutable snapshot (OPEN-UI-2: ≤ 1 config publish per boundary).
    c.set_layer_opacity(layer, 0.25);
    c.apply_device_prefs(DeviceViewPrefs {
        output_resolution: 360,
        ..DeviceViewPrefs::default()
    })
    .expect("prefs persist");
    let both = c.flush_frame_boundary().expect("one snapshot");
    assert_eq!(both.layers[0].opacity, 0.25, "Look half");
    assert_eq!(both.output_preset, OutputPreset::P360, "prefs half");
    assert!(c.is_dirty(), "the Look edit is unsaved again");
    assert_eq!(
        handle.with(|m| m.published_configs.len()),
        5,
        "exactly one publish per boundary"
    );
}

// ---------------------------------------------------------------------------
// 4. Undo/Redo ring + coalesced steps + read-only Default
// ---------------------------------------------------------------------------

fn strength_of(c: &mut AppController, instance_id: u64) -> ParamValue {
    let cfg = c.flush_frame_boundary().expect("dirty draft publishes");
    cfg.layers
        .iter()
        .find(|l| l.instance_id == instance_id)
        .and_then(|l| l.params.iter().find(|(n, _)| n == "strength"))
        .map(|(_, v)| v.clone())
        .expect("strength param")
}

fn opacity_of(c: &mut AppController, instance_id: u64) -> f32 {
    let cfg = c.flush_frame_boundary().expect("dirty draft publishes");
    cfg.layers
        .iter()
        .find(|l| l.instance_id == instance_id)
        .map(|l| l.opacity)
        .expect("layer")
}

#[test]
fn undo_ring_caps_at_fifty_and_coalesced_steps_hold() {
    let (mut c, _handle, _tmp) = controller("undo", HostPlatform::Linux);
    c.register_manifest(fixture_manifest("tint-color"));
    let layer = c.instantiate_layer("tint-color").expect("layer");

    // 55 distinct param edits → the ring caps at UNDO_LIMIT (50).
    for step in 0..55u32 {
        c.apply(UiCommand::SetLayerParam {
            instance_id: layer,
            name: "strength".to_owned(),
            value: ParamValue::Slider(step as f32 * 0.001),
        });
    }
    assert_eq!(c.undo_depth(), UNDO_LIMIT, "the ring never exceeds 50");

    // Exhaust undo: the draft lands on the state after edit #5 (the ring
    // kept the 50 newest snapshots, so edits #1–#5 are unreachable).
    let mut steps = 0;
    while c.can_undo() {
        c.undo();
        steps += 1;
    }
    assert_eq!(steps, UNDO_LIMIT);
    assert!(!c.can_undo());
    assert_eq!(
        strength_of(&mut c, layer),
        ParamValue::Slider(4f32 * 0.001),
        "exhausted undo lands on the 5th edit's state"
    );
    // Redo replays the newest edit; a new edit clears redo.
    c.redo();
    assert_eq!(strength_of(&mut c, layer), ParamValue::Slider(5f32 * 0.001));
    c.apply(UiCommand::SetLayerParam {
        instance_id: layer,
        name: "strength".to_owned(),
        value: ParamValue::Slider(0.9),
    });
    assert!(!c.can_redo(), "a new edit clears redo");

    // Coalesced gizmo drag = exactly ONE undo step.
    c.register_manifest(fixture_manifest("image-sticker"));
    let sticker = c.instantiate_layer("image-sticker").expect("sticker");
    let depth = c.undo_depth();
    for pos in [[0.74f32, 0.06], [0.72, 0.08], [0.70, 0.10]] {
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
    c.undo();
    let restored = c
        .flush_frame_boundary()
        .expect("undo dirties")
        .layers
        .iter()
        .find(|l| l.instance_id == sticker)
        .and_then(|l| l.params.iter().find(|(n, _)| n == "position"))
        .map(|(_, v)| v.clone())
        .expect("position param");
    assert_eq!(
        restored,
        ParamValue::Vec2([0.75, 0.05]),
        "undoing the drag restores the pre-drag baseline (manifest defaults) in one step"
    );

    // Revert is undoable: it pushes the pre-revert draft, then restores the
    // last saved state.
    c.apply(UiCommand::Look(LookAction::SaveAs {
        name: "Undoable".to_owned(),
    }));
    let depth_before = c.undo_depth();
    c.set_layer_opacity(layer, 0.25);
    c.apply(UiCommand::Look(LookAction::Revert));
    assert_eq!(
        c.undo_depth(),
        depth_before + 2,
        "edit + revert = two steps"
    );
    assert_eq!(
        opacity_of(&mut c, layer),
        1.0,
        "revert restores the saved state"
    );
    c.undo();
    assert_eq!(opacity_of(&mut c, layer), 0.25, "undo reverses the revert");

    // LoadLook is undoable the same way.
    c.set_layer_opacity(layer, 0.5);
    c.apply(UiCommand::Look(LookAction::Load {
        name: "Undoable".to_owned(),
    }));
    assert_eq!(
        opacity_of(&mut c, layer),
        1.0,
        "load applies the saved file"
    );
    c.undo();
    assert_eq!(opacity_of(&mut c, layer), 0.5, "undo reverses the load");
}

#[test]
fn default_look_is_read_only_at_store_and_controller() {
    let tmp = TempDir::new("readonly");
    let store = SettingsStore::with_root(tmp.path());

    // Store level: every mutation addressed to "Default" is rejected.
    assert!(matches!(
        store.save_look(&LookFile {
            name: DEFAULT_LOOK.to_owned(),
            ..LookFile::default()
        }),
        Err(SettingsError::DefaultReadOnly)
    ));
    assert!(matches!(
        store.rename_look(DEFAULT_LOOK, "Alias"),
        Err(SettingsError::DefaultReadOnly)
    ));
    assert!(matches!(
        store.rename_look("Other", DEFAULT_LOOK),
        Err(SettingsError::DefaultReadOnly)
    ));
    assert!(matches!(
        store.delete_look(DEFAULT_LOOK),
        Err(SettingsError::DefaultReadOnly)
    ));
    // ...while "Default" always LOADS as the built-in empty Look.
    let (look, issue) = store.load_look(DEFAULT_LOOK).expect("ok").expect("present");
    assert_eq!(look.name, DEFAULT_LOOK);
    assert!(look.layers.is_empty());
    assert_eq!(issue, None);

    // Controller level: Save addressed to "Default" is a no-op (the draft
    // stays dirty for the Save As redirect), Save As works, Rename/Delete
    // through the commands leave state untouched.
    let (mut c, _handle, _tmp) = controller("readonly", HostPlatform::Linux);
    c.register_manifest(fixture_manifest("tint-color"));
    let layer = c.instantiate_layer("tint-color").expect("layer");
    c.set_layer_opacity(layer, 0.5);
    assert!(c.is_dirty());
    c.apply(UiCommand::Look(LookAction::Save {
        name: DEFAULT_LOOK.to_owned(),
    }));
    assert!(c.is_dirty(), "Save on Default is a no-op");
    assert_eq!(c.look_name(), DEFAULT_LOOK);
    c.apply(UiCommand::Look(LookAction::SaveAs {
        name: "Mine".to_owned(),
    }));
    assert!(!c.is_dirty());
    assert_eq!(c.look_name(), "Mine");
    assert!(c
        .store()
        .list_looks()
        .expect("list")
        .contains(&"Mine".to_owned()));
    c.apply(UiCommand::Look(LookAction::Rename {
        from: DEFAULT_LOOK.to_owned(),
        to: "Nope".to_owned(),
    }));
    c.apply(UiCommand::Look(LookAction::Delete {
        name: DEFAULT_LOOK.to_owned(),
    }));
    assert_eq!(
        c.look_name(),
        "Mine",
        "Default-targeted Rename/Delete are no-ops"
    );
}

// ---------------------------------------------------------------------------
// 5. Look lifecycle: atomic save/rename/delete/reload + corrupt/drift/missing
// ---------------------------------------------------------------------------

#[test]
fn look_lifecycle_save_saveas_rename_delete_reload_round_trips() {
    let tmp = TempDir::new("lifecycle");
    let store = SettingsStore::with_root(tmp.path());

    let look = LookFile {
        name: "Studio Warm".to_owned(),
        mirror_output: true,
        layers: vec![
            layer_snapshot(1, "tint-color", 0.8),
            layer_snapshot(2, "image-sticker", 1.0),
        ],
        ..LookFile::default()
    };

    // Save → atomic write → no leftover tmp → reload round-trips.
    store.save_look(&look).expect("save");
    assert!(store.preset_path("Studio Warm").is_file());
    let leftovers: Vec<_> = fs::read_dir(tmp.path().join("presets"))
        .expect("presets dir")
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "tmp"))
        .collect();
    assert!(leftovers.is_empty(), "write_atomic leaves no tmp files");
    let (loaded, issue) = store
        .load_look("Studio Warm")
        .expect("ok")
        .expect("present");
    assert_eq!(issue, None);
    assert_eq!(loaded.name, "Studio Warm");
    assert_eq!(loaded.layers, look.layers);
    assert!(loaded.mirror_output);
    assert_eq!(loaded.schema_version, SCHEMA_VERSION);
    assert_eq!(
        loaded.next_instance_id, 3,
        "recomputed as max(loaded ids) + 1"
    );

    // SaveAs (a second save under a new name) leaves the original untouched.
    let mut as_copy = look.clone();
    as_copy.name = "Studio Cool".to_owned();
    store.save_look(&as_copy).expect("save as");
    assert!(store.preset_path("Studio Cool").is_file());
    assert_eq!(
        store
            .load_look("Studio Warm")
            .expect("ok")
            .expect("present")
            .0
            .name,
        "Studio Warm"
    );

    // Rename moves the file + rewrites the name, preserving layers.
    let renamed = store
        .rename_look("Studio Warm", "Studio Renamed")
        .expect("rename");
    assert_eq!(renamed.name, "Studio Renamed");
    assert_eq!(renamed.layers, look.layers);
    assert!(!store.preset_path("Studio Warm").exists(), "source gone");
    assert!(store.preset_path("Studio Renamed").is_file());
    // Rename errors: collision + missing source.
    assert!(matches!(
        store.rename_look("Studio Renamed", "Studio Cool"),
        Err(SettingsError::AlreadyExists)
    ));
    assert!(matches!(
        store.rename_look("Nope", "AlsoNope"),
        Err(SettingsError::NotFound)
    ));

    // Controller-level lifecycle over the same root: Load → Rename → Delete.
    let controller_handle = PortHandle::new(MockPipeline::default());
    let mut c = AppController::new(
        Box::new(controller_handle),
        SettingsStore::with_root(tmp.path()),
        HostPlatform::Linux,
    );
    c.register_manifest(fixture_manifest("tint-color"));
    c.register_manifest(fixture_manifest("image-sticker"));
    c.apply(UiCommand::Look(LookAction::Load {
        name: "Studio Renamed".to_owned(),
    }));
    let published = c.flush_frame_boundary().expect("load publishes");
    assert_eq!(published.layers.len(), 2);
    assert!(published.mirror_output);
    assert_eq!(c.look_name(), "Studio Renamed");
    c.apply(UiCommand::Look(LookAction::Rename {
        from: "Studio Renamed".to_owned(),
        to: "Studio Final".to_owned(),
    }));
    assert_eq!(
        c.look_name(),
        "Studio Final",
        "the current look follows a rename"
    );
    c.apply(UiCommand::Look(LookAction::Delete {
        name: "Studio Final".to_owned(),
    }));
    assert!(!c.store().preset_path("Studio Final").exists());
    assert!(!c
        .store()
        .list_looks()
        .expect("list")
        .contains(&"Studio Final".to_owned()));
    // Delete of a missing look → NotFound (surfaced, never panicked).
    assert!(matches!(
        c.store().delete_look("Studio Final"),
        Err(SettingsError::NotFound)
    ));
}

#[test]
fn corrupt_and_schema_drift_looks_load_with_placeholder_and_issue() {
    let tmp = TempDir::new("corrupt");
    let store = SettingsStore::with_root(tmp.path());
    fs::create_dir_all(tmp.path().join("presets")).expect("presets dir");

    // Corrupt: unparseable TOML → placeholder Look (keeps the display name,
    // empty layers) + the one-time notice issue; the file stays in place so
    // the user can Delete or overwrite it.
    fs::write(store.preset_path("Broken"), "this is not = = toml").expect("write");
    let (look, issue) = store.load_look("Broken").expect("ok").expect("listed");
    assert_eq!(issue, Some(LoadIssue::Corrupt));
    assert_eq!(look.name, "Broken", "placeholder keeps the display name");
    assert!(look.layers.is_empty());
    assert!(store.preset_path("Broken").is_file(), "file left in place");
    // A corrupt Look still LISTs (by its slug, since the file no longer
    // parses to a display name), so the UI can offer Delete.
    assert!(
        store
            .list_looks()
            .expect("list")
            .contains(&"broken".to_owned()),
        "corrupt presets list by slug so Delete stays reachable"
    );
    // Overwriting it with a good save clears the issue.
    store
        .save_look(&LookFile {
            name: "Broken".to_owned(),
            ..LookFile::default()
        })
        .expect("overwrite");
    assert_eq!(store.load_look("Broken").expect("ok").expect("2").1, None);

    // Schema drift: parseable TOML, wrong schema_version → fields cannot be
    // trusted → placeholder + SchemaDrift.
    fs::write(
        store.preset_path("Future"),
        format!(
            "schema_version = {}\nname = \"Future\"\n",
            SCHEMA_VERSION + 99
        ),
    )
    .expect("write");
    let (look, issue) = store.load_look("Future").expect("ok").expect("listed");
    assert_eq!(issue, Some(LoadIssue::SchemaDrift));
    assert_eq!(look.name, "Future");
    assert!(look.layers.is_empty());
}

#[test]
fn missing_plugin_is_reported_and_load_still_applies() {
    let tmp = TempDir::new("missing-plugin");
    let store = SettingsStore::with_root(tmp.path());
    let look = LookFile {
        name: "Legacy".to_owned(),
        layers: vec![
            layer_snapshot(1, "tint-color", 1.0),
            layer_snapshot(2, "gone-plugin", 0.5),
        ],
        ..LookFile::default()
    };
    store.save_look(&look).expect("save");

    // The rail's "Missing plugin" pill source: ids present in the file but
    // absent from the installed set.
    let installed = vec!["tint-color".to_owned(), "image-sticker".to_owned()];
    assert_eq!(
        store.missing_plugins(&look, &installed),
        vec!["gone-plugin".to_owned()]
    );
    assert!(store.missing_plugins(&look, &installed).len() == 1);

    // A controller over the same root still LOADS it: the unknown layer
    // applies with fallback defaults instead of blocking the stack.
    let handle = PortHandle::new(MockPipeline::default());
    let mut c = AppController::new(
        Box::new(handle),
        SettingsStore::with_root(tmp.path()),
        HostPlatform::Linux,
    );
    c.register_manifest(fixture_manifest("tint-color"));
    c.apply(UiCommand::Look(LookAction::Load {
        name: "Legacy".to_owned(),
    }));
    let published = c.flush_frame_boundary().expect("load publishes");
    assert_eq!(published.layers.len(), 2);
    assert_eq!(published.layers[1].plugin_id, "gone-plugin");
    assert_eq!(
        published.layers[1].kind,
        LayerKind::Overlay,
        "unknown plugin falls back to safe defaults"
    );
    assert_eq!(published.layers[1].opacity, 0.5, "stored opacity survives");
}

// ---------------------------------------------------------------------------
// 6. Cost badges: GPU timestamps, CPU fallback, Measure Δ
// ---------------------------------------------------------------------------

#[test]
fn cost_badges_cover_gpu_timestamps_and_cpu_fallback() {
    // GPU timestamps: solid badges carrying the per-layer median.
    let mut agg = DiagnosticsAggregator::new();
    let layers = [
        LayerCostSample {
            instance_id: 1,
            gpu_ns: 300_000,
            passes: 2,
        },
        LayerCostSample {
            instance_id: 2,
            gpu_ns: 100_000,
            passes: 1,
        },
    ];
    for _ in 0..3 {
        let mut stage_ns = [0u32; StageId::COUNT];
        stage_ns[StageId::Composite.index()] = 400_000;
        agg.record_frame(FrameSample {
            stage_ns: &stage_ns,
            total_active_ns: 500_000,
            ui_cpu_delta_ns: Some(120_000),
            unattributed_gpu_ns: 50_000,
            layers: &layers,
            timing_source: TimingSourceKind::GpuTimestampQuery,
        });
    }
    let folded = agg.fold(Instant::now(), CaptureClass::RawYuv);
    let badge = folded.layer(1).expect("badge");
    assert_eq!(badge.source, BadgeSource::GpuTimestamp);
    assert_eq!(badge.median_ns, 300_000);
    assert_eq!(badge.passes, 2);
    assert_eq!(folded.layer(2).expect("badge").median_ns, 100_000);

    // CPU wall-clock fallback (OPEN-UI-10): dashed ~badges — the Composite
    // median distributed across layers by pass weight.
    let mut agg = DiagnosticsAggregator::new();
    let layers = [
        LayerCostSample {
            instance_id: 1,
            gpu_ns: 0,
            passes: 3,
        },
        LayerCostSample {
            instance_id: 2,
            gpu_ns: 0,
            passes: 1,
        },
    ];
    for _ in 0..3 {
        let mut stage_ns = [0u32; StageId::COUNT];
        stage_ns[StageId::Composite.index()] = 800_000;
        agg.record_frame(FrameSample {
            stage_ns: &stage_ns,
            total_active_ns: 900_000,
            ui_cpu_delta_ns: None,
            unattributed_gpu_ns: 0,
            layers: &layers,
            timing_source: TimingSourceKind::CpuWallClockFallback,
        });
    }
    let folded = agg.fold(Instant::now(), CaptureClass::RawYuv);
    let badge = folded.layer(1).expect("badge");
    assert_eq!(badge.source, BadgeSource::CpuFallbackApprox);
    assert_eq!(
        badge.median_ns, 600_000,
        "3/4 pass-weight share of the 800 µs composite median"
    );
    assert_eq!(folded.layer(2).expect("badge").median_ns, 200_000);

    // Fold throttling: a refold inside FOLD_INTERVAL returns the cached
    // snapshot (only the gate re-evaluates).
    let cached = agg.fold(Instant::now(), CaptureClass::Mjpg30Hz);
    assert_eq!(cached.layer(1).expect("badge").median_ns, 600_000);
}

#[test]
fn measure_delta_tracker_runs_the_thirty_frame_ab() {
    let mut tracker = MeasureDeltaTracker::new();
    assert_eq!(tracker.record(500_000, true), MeasureDeltaEvent::Idle);

    tracker.start(2);
    assert_eq!(tracker.state().phase, MeasureDeltaPhase::Baseline);
    assert_eq!(tracker.state().instance_id, Some(2));

    // 30 layer-off baseline frames.
    for i in 0..29u32 {
        assert_eq!(
            tracker.record(1_000_000, false),
            MeasureDeltaEvent::NeedBaseline,
            "baseline frame {i}"
        );
    }
    assert_eq!(
        tracker.record(1_000_000, false),
        MeasureDeltaEvent::BaselineComplete
    );
    assert_eq!(tracker.state().baseline_frames, 30);

    // 30 layer-on frames (the first record after re-enable starts the phase).
    assert_eq!(
        tracker.record(1_500_000, true),
        MeasureDeltaEvent::NeedActive
    );
    assert_eq!(tracker.state().phase, MeasureDeltaPhase::Active);
    for i in 0..28u32 {
        assert_eq!(
            tracker.record(1_500_000, true),
            MeasureDeltaEvent::NeedActive,
            "active frame {i}"
        );
    }
    assert_eq!(
        tracker.record(1_500_000, true),
        MeasureDeltaEvent::Complete { delta_ns: 500_000 },
        "mean(on) − mean(off) = 1.5 ms − 1.0 ms"
    );
    assert_eq!(tracker.state().delta_ns, Some(500_000));
    assert_eq!(tracker.state().phase, MeasureDeltaPhase::Complete);
    // Completed measurements keep reporting their final delta.
    assert_eq!(
        tracker.record(1_500_000, true),
        MeasureDeltaEvent::Complete { delta_ns: 500_000 }
    );

    // Toggling the layer off mid-on-phase redoes a clean baseline.
    tracker.start(3);
    for _ in 0..10 {
        tracker.record(1_000_000, false);
    }
    tracker.record(1_500_000, true);
    assert_eq!(tracker.state().phase, MeasureDeltaPhase::Active);
    assert_eq!(
        tracker.record(9_999_999, false),
        MeasureDeltaEvent::NeedBaseline
    );
    assert_eq!(
        tracker.state().baseline_frames,
        1,
        "baseline restarted clean"
    );

    // Cancel returns to Idle.
    tracker.cancel();
    assert_eq!(tracker.state().phase, MeasureDeltaPhase::Idle);
    assert_eq!(tracker.state().instance_id, None);
    assert_eq!(tracker.record(1_000_000, false), MeasureDeltaEvent::Idle);
}
