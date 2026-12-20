//! M5 Task 6 named exit test (plan.md Task 6): the dynamic inspector builds
//! from the real fixture plugin manifests — `plugins/tint-color.gcplug` and
//! `plugins/image-sticker.gcplug` — covering **all six param kinds**
//! (`slider`, `toggle`, `choice`, `color`, paired `vec2` → `Vec2Rect`, `file`),
//! the generic `ViewportGizmo` projection (zero `plugin_id` hardcoding: the
//! gizmo appears only because the manifest declares paired `position` +
//! `size` `vec2` params), `vm_revision` gating, and the `file`-param round
//! trip through `ParamValue::File`.
//!
//! Framework-blind: runs under `cargo test -p greencam-ui --no-default-features`.

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use greencam_core::{HostPlatform, ParamValue};
use greencam_plugin::manifest::load_plugin_manifest;
use greencam_ui::app::command::UiCommand;
use greencam_ui::app::controller::AppController;
use greencam_ui::app::persistence::SettingsStore;
use greencam_ui::app::port::MockPipeline;
use greencam_ui::app::view_model::WidgetSpec;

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

    // ---- Layer rows mirror the draft (order + enabled flags).
    let vm = controller.build_view_model(0);
    assert_eq!(vm.layers.len(), 2);
    assert!(vm.layers.iter().all(|row| row.enabled));
    assert_eq!(vm.layers[0].plugin_id, "tint-color");
    assert_eq!(vm.layers[1].plugin_id, "image-sticker");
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
