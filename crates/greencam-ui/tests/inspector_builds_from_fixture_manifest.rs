//! M5 Task 6 named exit test (plan.md Task 6): the dynamic inspector builds
//! from the real fixture plugin manifests — `plugins/tint-color.gcplug` and
//! `plugins/image-sticker.gcplug` — covering **all six param kinds**
//! (`slider`, `toggle`, `choice`, `color`, paired `vec2` → `Vec2Rect`, `file`),
//! the generic `ViewportGizmo` projection (zero `plugin_id` hardcoding: the
//! gizmo appears only because the manifest declares paired `position` +
//! `size` `vec2` params), `vm_revision` gating, and the `file`-param round
//! trip through `ParamValue::File`.
//!
//! Finding F45 — the spec's composed exit contract (spec.md §6): per-
//! `instance_id` isolation across two instances, out-of-range rect
//! clamping/drop defense, unknown-param drop, `MatteEdge` clamping observed
//! through the persisted Look, M6-gated mask scope, and the mirror-aware
//! `viewport_math` hit-test/drag round trip.
//!
//! Framework-blind: runs under `cargo test -p greencam-ui --no-default-features`.

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use greencam_core::layer::{LayerScope, MatteEdge};
use greencam_core::{HostPlatform, ParamValue};
use greencam_plugin::manifest::load_plugin_manifest;
use greencam_ui::app::command::{LookAction, UiCommand};
use greencam_ui::app::controller::AppController;
use greencam_ui::app::i18n::StringTable;
use greencam_ui::app::keys::StrKey;
use greencam_ui::app::persistence::SettingsStore;
use greencam_ui::app::port::MockPipeline;
use greencam_ui::app::view_model::WidgetSpec;
use greencam_ui::app::viewport_math::{
    apply_gizmo_drag, default_handle_radius, hit_test_gizmos, output_rect_to_preview,
    preview_rect_to_output, GizmoHandle, GizmoHit,
};

/// Minimal tempdir (same pattern as the persistence tests): unique under
/// `std::env::temp_dir()`, removed on drop (no `tempfile` dev-dep).
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "greencam-inspector-{}-{}-{}-{}",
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

/// Repo-root fixture package dir (tests run with CWD = crate root, so the
/// compile-time `CARGO_MANIFEST_DIR` anchors the `plugins/` tree).
fn fixture(pkg: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join(pkg)
}

/// One discriminator name per [`WidgetSpec`] variant (the six manifest kinds).
fn kind_name(spec: &WidgetSpec) -> &'static str {
    match spec {
        WidgetSpec::Slider { .. } => "slider",
        WidgetSpec::Toggle { .. } => "toggle",
        WidgetSpec::Choice { .. } => "choice",
        WidgetSpec::Color { .. } => "color",
        WidgetSpec::Vec2Rect { .. } => "vec2",
        WidgetSpec::FilePicker { .. } => "file",
    }
}

#[test]
fn inspector_builds_from_fixture_manifest() {
    let tmp = TempDir::new("inspector");
    let mut controller = AppController::new(
        Box::new(MockPipeline::default()),
        SettingsStore::with_root(tmp.path()),
        HostPlatform::Linux,
    );

    // Load the two fixture manifests through the strict loader (same path
    // `PluginRegistry`/`PipelineSession` use) and register them.
    let tint = load_plugin_manifest(&fixture("tint-color.gcplug")).expect("tint-color manifest");
    let sticker =
        load_plugin_manifest(&fixture("image-sticker.gcplug")).expect("image-sticker manifest");
    controller.register_manifest(tint);
    controller.register_manifest(sticker);

    let tint_id = controller
        .instantiate_layer("tint-color")
        .expect("tint layer");
    let sticker_id = controller
        .instantiate_layer("image-sticker")
        .expect("sticker layer");
    assert_ne!(tint_id, sticker_id, "stable never-reused instance ids");

    // ---- tint-color inspector: `slider` + `color` from manifest defaults.
    controller.apply(UiCommand::SelectLayer(Some(tint_id)));
    let vm = controller.build_view_model(0);
    let mut kinds: HashSet<&str> = HashSet::new();
    let mut saw_tint_slider = false;
    let mut saw_tint_color = false;
    for spec in &vm.inspector {
        kinds.insert(kind_name(spec));
        assert_eq!(
            widget_instance(spec),
            tint_id,
            "inspector is scoped to the selected layer"
        );
        match spec {
            WidgetSpec::Slider {
                param_name,
                min,
                max,
                value,
                ..
            } if param_name == "strength" => {
                assert_eq!((*min, *max), (0.0, 1.0));
                assert_eq!(*value, 0.5, "manifest default");
                saw_tint_slider = true;
            }
            WidgetSpec::Color {
                param_name, value, ..
            } if param_name == "color" => {
                assert_eq!(*value, [1.0, 0.85, 0.65, 1.0], "manifest default");
                saw_tint_color = true;
            }
            other => panic!("unexpected tint-color widget: {other:?}"),
        }
    }
    assert!(saw_tint_slider && saw_tint_color);
    kinds.insert("slider");
    kinds.insert("color");

    // ---- image-sticker inspector: `choice`, paired `vec2` → `Vec2Rect`,
    //      `slider`, `toggle`, and the M5 `file` param.
    controller.apply(UiCommand::SelectLayer(Some(sticker_id)));
    let vm = controller.build_view_model(0);
    let mut saw_choice = false;
    let mut saw_rect = false;
    let mut saw_sticker_slider = false;
    let mut saw_toggle = false;
    let mut saw_file = false;
    for spec in &vm.inspector {
        kinds.insert(kind_name(spec));
        assert_eq!(widget_instance(spec), sticker_id);
        match spec {
            WidgetSpec::Choice {
                param_name,
                options,
                value,
                ..
            } if param_name == "asset" => {
                assert_eq!(options, &["badge", "frame", "pulse"][..]);
                assert_eq!(*value, 0);
                saw_choice = true;
            }
            WidgetSpec::Vec2Rect {
                pos_param,
                pos,
                size_param,
                size,
                aspect_locked,
                ..
            } => {
                assert_eq!(pos_param, "position");
                assert_eq!(size_param, "size");
                assert_eq!(*pos, [0.75, 0.05], "manifest default");
                assert_eq!(*size, [0.20, 0.20], "manifest default");
                assert!(*aspect_locked, "aspect locked by default");
                saw_rect = true;
            }
            WidgetSpec::Slider {
                param_name, value, ..
            } if param_name == "opacity" => {
                assert_eq!(*value, 1.0);
                saw_sticker_slider = true;
            }
            WidgetSpec::Toggle {
                param_name, value, ..
            } if param_name == "visible" => {
                assert!(*value);
                saw_toggle = true;
            }
            WidgetSpec::FilePicker {
                param_name,
                extensions,
                value,
                warning,
                ..
            } if param_name == "custom_file" => {
                assert_eq!(extensions, &["png", "jpg", "jpeg", "gif"][..]);
                assert_eq!(*value, None, "bundled asset by default");
                assert_eq!(*warning, None);
                saw_file = true;
            }
            other => panic!("unexpected image-sticker widget: {other:?}"),
        }
    }
    assert!(
        saw_choice && saw_rect && saw_sticker_slider && saw_toggle && saw_file,
        "every manifest param produced exactly its widget"
    );

    // All six param kinds covered across the two fixture manifests.
    assert_eq!(
        kinds,
        HashSet::from(["slider", "toggle", "choice", "color", "vec2", "file"]),
        "exit test must cover all six param kinds"
    );

    // ---- Generic gizmo projection: ONLY the layer whose manifest declares
    //      paired `position` + `size` vec2 params gets one (tint-color has
    //      neither → zero gizmos from it; zero plugin_id hardcoding).
    let vm = controller.build_view_model(0);
    assert_eq!(
        vm.viewport.gizmos.len(),
        1,
        "only image-sticker pairs pos+size"
    );
    let gizmo = &vm.viewport.gizmos[0];
    assert_eq!(gizmo.instance_id, sticker_id);
    assert_eq!(gizmo.label, "Image Sticker", "humanized plugin slug");
    assert!(gizmo.selected, "the selected layer's gizmo is selected");
    assert_eq!(gizmo.rect, [0.75, 0.05, 0.20, 0.20]);
    assert_eq!(gizmo.min_pos, [0.0, 0.0]);
    assert_eq!(gizmo.max_pos, [1.0, 1.0]);
    assert_eq!(gizmo.min_size, [0.01, 0.01]);
    assert_eq!(gizmo.max_size, [1.0, 1.0]);
    assert!(gizmo.aspect_locked);
    assert_eq!(gizmo.pos_param_name, "position");
    assert_eq!(gizmo.size_param_name, "size");

    // ---- `file` round trip: a picked path shows up in the FilePicker widget.
    let picked = PathBuf::from("/tmp/opencode/my-sticker.png");
    controller.apply(UiCommand::SetLayerParam {
        instance_id: sticker_id,
        name: "custom_file".to_owned(),
        value: ParamValue::File(Some(picked.clone())),
    });
    let vm = controller.build_view_model(0);
    let file_widget = vm
        .inspector
        .iter()
        .find_map(|spec| match spec {
            WidgetSpec::FilePicker { value, .. } => Some(value.clone()),
            _ => None,
        })
        .expect("FilePicker widget");
    assert_eq!(file_widget, Some(picked));

    // ---- `vm_revision` gating: unchanged state never advances the revision,
    //      even when the ≤ 4 Hz telemetry timer forces a rebuild.
    let revision = controller.vm_revision();
    let vm = controller.build_view_model(10_000);
    assert_eq!(
        vm.vm_revision, revision,
        "telemetry rebuild keeps the revision"
    );

    // ---- Layer rows mirror the draft, foreground-first (finding 22: the
    // LAST-instantiated layer is frontmost → top of the rail). tint-color was
    // instantiated first (config 0 = background), image-sticker last
    // (config 1 = foreground), so the rail leads with image-sticker.
    let vm = controller.build_view_model(0);
    assert_eq!(vm.layers.len(), 2);
    assert!(vm.layers.iter().all(|row| row.enabled));
    assert_eq!(vm.layers[0].plugin_id, "image-sticker");
    assert_eq!(vm.layers[1].plugin_id, "tint-color");
}

// ---------------------------------------------------------------------------
// F45 — the spec's composed exit contract (spec.md §6): isolation, clamping,
// drop defense, MatteEdge, M6 gating, mirror-aware viewport math.
// ---------------------------------------------------------------------------

/// Two fixture layers (tint-color + image-sticker) on a fresh controller;
/// the tempdir is returned first so the caller keeps it alive.
fn two_layer_controller(tag: &str) -> (TempDir, AppController, u64, u64) {
    let tmp = TempDir::new(tag);
    let mut controller = AppController::new(
        Box::new(MockPipeline::default()),
        SettingsStore::with_root(tmp.path()),
        HostPlatform::Linux,
    );
    controller.register_manifest(
        load_plugin_manifest(&fixture("tint-color.gcplug")).expect("tint-color manifest"),
    );
    controller.register_manifest(
        load_plugin_manifest(&fixture("image-sticker.gcplug")).expect("image-sticker manifest"),
    );
    let tint_id = controller
        .instantiate_layer("tint-color")
        .expect("tint layer");
    let sticker_id = controller
        .instantiate_layer("image-sticker")
        .expect("sticker layer");
    (tmp, controller, tint_id, sticker_id)
}

/// Per-`instance_id` isolation: a param edit on one instance never leaks into
/// the other instance's widgets; each selection projects only its own state.
#[test]
fn per_instance_param_isolation_across_two_layers() {
    let (_tmp, mut controller, tint_id, sticker_id) = two_layer_controller("isolation");

    controller.apply(UiCommand::SelectLayer(Some(tint_id)));
    controller.apply(UiCommand::SetLayerParam {
        instance_id: tint_id,
        name: "strength".to_owned(),
        value: ParamValue::Slider(0.25),
    });

    // The edit shows up on the tint widgets only. (One build first so the
    // one-time status adoption settles before the revision is captured.)
    let vm = controller.build_view_model(0);
    let revision = controller.vm_revision();
    assert!(
        vm.inspector.iter().any(|spec| matches!(
            spec,
            WidgetSpec::Slider {
                param_name,
                value,
                instance_id,
                ..
            } if param_name == "strength" && *value == 0.25 && *instance_id == tint_id
        )),
        "the edited instance projects its new value"
    );

    // The other instance keeps its manifest defaults — no leakage.
    controller.apply(UiCommand::SelectLayer(Some(sticker_id)));
    let vm = controller.build_view_model(0);
    assert!(
        vm.inspector
            .iter()
            .all(|spec| widget_instance(spec) == sticker_id),
        "the inspector is scoped to the selected instance"
    );
    assert!(
        vm.inspector.iter().any(|spec| matches!(
            spec,
            WidgetSpec::Slider {
                param_name, value, ..
            } if param_name == "opacity" && *value == 1.0
        )),
        "the untouched instance keeps its manifest default"
    );

    // Re-selecting the edited instance still shows 0.25.
    controller.apply(UiCommand::SelectLayer(Some(tint_id)));
    let vm = controller.build_view_model(0);
    assert!(
        vm.inspector.iter().any(|spec| matches!(
            spec,
            WidgetSpec::Slider {
                param_name, value, ..
            } if param_name == "strength" && *value == 0.25
        )),
        "the edited value survives the re-selection"
    );
    assert_eq!(
        controller.vm_revision(),
        revision + 2,
        "only the two selections advanced the revision"
    );
}

/// Out-of-range gizmo rect edits clamp to the manifest's declared vec2
/// bounds (generic — never plugin ids); unknown instances are ignored.
#[test]
fn out_of_range_rect_clamps_to_manifest_bounds() {
    let (_tmp, mut controller, _tint_id, sticker_id) = two_layer_controller("rect-clamp");

    controller.apply(UiCommand::SelectLayer(Some(sticker_id)));
    controller.apply(UiCommand::UpdateLayerRect {
        instance_id: sticker_id,
        pos_param: "position".to_owned(),
        pos: [5.0, -3.0],
        size_param: "size".to_owned(),
        size: [9.0, 0.0],
        dragging: false,
    });
    let vm = controller.build_view_model(0);
    let gizmo = &vm.viewport.gizmos[0];
    assert_eq!(
        gizmo.rect,
        [1.0, 0.0, 1.0, 0.01],
        "pos clamps to [min_pos, max_pos], size to [min_size, max_size]"
    );

    // An unknown instance is ignored — no state change, no revision bump.
    let revision = controller.vm_revision();
    controller.apply(UiCommand::UpdateLayerRect {
        instance_id: u64::MAX,
        pos_param: "position".to_owned(),
        pos: [0.5, 0.5],
        size_param: "size".to_owned(),
        size: [0.5, 0.5],
        dragging: false,
    });
    assert_eq!(
        controller.vm_revision(),
        revision,
        "the unknown-instance edit changed nothing"
    );
}

/// A param name absent from the manifest is dropped without a state change
/// (no revision bump); so is an edit aimed at an unknown instance.
#[test]
fn unknown_params_are_dropped_without_state_change() {
    let (_tmp, mut controller, tint_id, _sticker_id) = two_layer_controller("param-drop");

    controller.apply(UiCommand::SelectLayer(Some(tint_id)));
    let revision = controller.vm_revision();
    controller.apply(UiCommand::SetLayerParam {
        instance_id: tint_id,
        name: "bogus".to_owned(),
        value: ParamValue::Slider(0.9),
    });
    controller.apply(UiCommand::SetLayerParam {
        instance_id: u64::MAX,
        name: "strength".to_owned(),
        value: ParamValue::Slider(0.9),
    });
    assert_eq!(
        controller.vm_revision(),
        revision,
        "dropped edits never bump the revision"
    );
    let vm = controller.build_view_model(0);
    assert!(
        vm.inspector.iter().any(|spec| matches!(
            spec,
            WidgetSpec::Slider {
                param_name, value, ..
            } if param_name == "strength" && *value == 0.5
        )),
        "strength stays at the manifest default"
    );
}

/// `MatteEdge` clamps exactly like the core (`feather_px` 0..=32,
/// `threshold` 0.0..=1.0) — observed through the persisted Look file.
#[test]
fn matte_edge_clamps_to_core_bounds() {
    let (tmp, mut controller, _tint_id, _sticker_id) = two_layer_controller("matte-clamp");

    controller.set_matte_edge(MatteEdge {
        feather_px: 100,
        threshold: 2.5,
    });
    controller.apply(UiCommand::Look(LookAction::SaveAs {
        name: "Clamp Probe".to_owned(),
    }));
    controller.set_matte_edge(MatteEdge {
        feather_px: 5,
        threshold: -3.0,
    });
    controller.apply(UiCommand::Look(LookAction::SaveAs {
        name: "Edge Probe".to_owned(),
    }));

    let high = fs::read_to_string(tmp.path().join("presets").join("clamp-probe.toml"))
        .expect("saved Look A");
    assert!(
        high.contains("feather_px = 32") && high.contains("threshold = 1.0"),
        "out-of-range values clamp to the core bounds, got:\n{high}"
    );
    let low = fs::read_to_string(tmp.path().join("presets").join("edge-probe.toml"))
        .expect("saved Look B");
    assert!(
        low.contains("feather_px = 5") && low.contains("threshold = 0.0"),
        "the second clamp round-trips, got:\n{low}"
    );
}

/// M6 mask gating (ui-ux §4.3): only `LayerScope::All` is live at M5;
/// BG/FG scopes are rejected by the controller and carry the M6 copy keys
/// the frontend renders the disabled controls with.
#[test]
fn mask_scope_is_m6_gated_at_m5() {
    let (_tmp, mut controller, tint_id, _sticker_id) = two_layer_controller("scope-gate");

    assert!(
        controller.mask_scope_supported(LayerScope::All),
        "All is live at M5"
    );
    assert!(
        !controller.mask_scope_supported(LayerScope::BackgroundOnly),
        "BG needs Person Cutout (M6)"
    );
    assert!(
        !controller.mask_scope_supported(LayerScope::ForegroundOnly),
        "FG needs Person Cutout (M6)"
    );

    // Gated scopes never change state...
    assert!(!controller.set_mask_scope(tint_id, LayerScope::BackgroundOnly));
    assert!(!controller.set_mask_scope(tint_id, LayerScope::ForegroundOnly));
    // ...All is live (a no-op re-set of the default stays true)...
    assert!(controller.set_mask_scope(tint_id, LayerScope::All));
    // ...and an unknown instance is rejected even for the live scope.
    assert!(!controller.set_mask_scope(u64::MAX, LayerScope::All));

    // The disabled controls carry M6 copy (frontend renders them disabled
    // from `mask_scope_supported`; the keys must resolve to real copy).
    let strings = StringTable::new();
    for key in [
        StrKey::RequiresAiMattingM6,
        StrKey::ScopeM6Tooltip,
        StrKey::ModelM6Badge,
    ] {
        assert!(
            !strings.get(key).is_empty(),
            "M6 copy key {key:?} must resolve to real copy"
        );
    }
}

/// Mirror-aware viewport math (OPEN-UI-5): preview-space pointer coords flip
/// X on a mirrored well, hit-test + drag round-trip through output space,
/// and a clamped drag feeds the controller's rect clamp.
#[test]
fn mirror_aware_viewport_hit_test_and_drag() {
    let (_tmp, mut controller, _tint_id, sticker_id) = two_layer_controller("viewport");

    controller.apply(UiCommand::SelectLayer(Some(sticker_id)));
    let vm = controller.build_view_model(0);
    let gizmo = &vm.viewport.gizmos[0];
    assert_eq!(gizmo.rect, [0.75, 0.05, 0.20, 0.20], "fixture default rect");
    let radius = default_handle_radius();

    // Unmirrored well: the pointer at the rect center hits the body.
    assert_eq!(
        hit_test_gizmos(&vm.viewport.gizmos, [0.85, 0.15], false, radius),
        Some(GizmoHit {
            instance_id: sticker_id,
            handle: GizmoHandle::Body
        })
    );
    // The same preview point misses on a mirrored well (output X flipped).
    assert_eq!(
        hit_test_gizmos(&vm.viewport.gizmos, [0.85, 0.15], true, radius),
        None
    );
    // Mirrored well: the flipped preview point hits the same body.
    assert_eq!(
        hit_test_gizmos(&vm.viewport.gizmos, [0.15, 0.15], true, radius),
        Some(GizmoHit {
            instance_id: sticker_id,
            handle: GizmoHandle::Body
        })
    );
    // Corner handle under mirroring: output TopRight (0.95, 0.05) appears
    // at preview X = 1 − 0.95 = 0.05.
    assert_eq!(
        hit_test_gizmos(&vm.viewport.gizmos, [0.05, 0.05], true, radius),
        Some(GizmoHit {
            instance_id: sticker_id,
            handle: GizmoHandle::TopRight
        })
    );

    // Rect round trip: output → preview → output is the identity, and the
    // mirrored rect's X flips (x → 1 − x − w).
    let flipped = output_rect_to_preview(gizmo.rect, true);
    assert!(
        flipped[0] < gizmo.rect[0],
        "mirroring moves the rect's left edge ({:?} → {:?})",
        gizmo.rect,
        flipped
    );
    let back = preview_rect_to_output(flipped, true);
    for i in 0..4 {
        assert!(
            (back[i] - gizmo.rect[i]).abs() < 1e-6,
            "round trip drifted at slot {i}: {:?} → {:?}",
            gizmo.rect,
            back
        );
    }

    // Body drag beyond the bounds clamps; the result feeds the controller,
    // which clamps again (defense in depth).
    let dragged = apply_gizmo_drag(gizmo, GizmoHandle::Body, [1.0, 1.0], false);
    assert_eq!(dragged, [1.0, 1.0, 0.20, 0.20], "drag clamps to max_pos");
    controller.apply(UiCommand::UpdateLayerRect {
        instance_id: sticker_id,
        pos_param: "position".to_owned(),
        pos: [dragged[0], dragged[1]],
        size_param: "size".to_owned(),
        size: [dragged[2], dragged[3]],
        dragging: false,
    });
    let vm = controller.build_view_model(0);
    assert_eq!(
        vm.viewport.gizmos[0].rect,
        [1.0, 1.0, 0.20, 0.20],
        "the dragged rect projects back unchanged"
    );
}

fn widget_instance(spec: &WidgetSpec) -> u64 {
    match spec {
        WidgetSpec::Slider { instance_id, .. }
        | WidgetSpec::Toggle { instance_id, .. }
        | WidgetSpec::Choice { instance_id, .. }
        | WidgetSpec::Color { instance_id, .. }
        | WidgetSpec::Vec2Rect { instance_id, .. }
        | WidgetSpec::FilePicker { instance_id, .. } => *instance_id,
    }
}
