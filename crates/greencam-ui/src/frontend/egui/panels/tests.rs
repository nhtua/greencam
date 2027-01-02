//! Headless `egui` tests for the Task 10 panels (`ui-ux` §4.3/§4.5/§4.6):
//! every panel renders through `egui::Context::run_ui` with frozen data
//! built from real controller state — no inline user-facing string literals
//! are produced by panel code (all copy flows through [`StringTable`]).

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use egui::{pos2, vec2, Context, Event, Id, Key, Modifiers, RawInput, Rect};

use greencam_core::{HostPlatform, LayerKind, StageId};
use greencam_plugin::catalog::{PluginIconRef, PluginListing, PluginSource, VerificationBadge};
use greencam_plugin::manifest::{ParamDescriptor, PluginManifest};
use greencam_plugin::state::PluginTier;

use crate::app::command::UiCommand;
use crate::app::controller::AppController;
use crate::app::diagnostics::{CaptureClass, DiagnosticsAggregator, FrameSample, GateStatus};
use crate::app::i18n::{self, StringTable};
use crate::app::keys::StrKey;
use crate::app::persistence::SettingsStore;
use crate::app::port::MockPipeline;
use crate::app::view_model::{UiViewModel, WidgetSpec};

use super::diagnostics::{
    DiagTab, DiagnosticsAction, DiagnosticsBarData, DiagnosticsPanelState, BAR_HEIGHT,
    DRAWER_HEIGHT, WIDE_BREAKPOINT,
};
use super::inspector::{InspectorAction, InspectorState};
use super::layer_stack::{humanize, LayerStackAction, LayerStackState};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// Minimal tempdir (same pattern as the controller tests).
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "greencam-panels-{}-{}-{}-{}",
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
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture_manifest(id: &str) -> PluginManifest {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join(format!("{id}.gcplug"));
    greencam_plugin::manifest::load_plugin_manifest(&path).expect("fixture manifest")
}

/// Controller with the two fixture plugins registered (tint-color +
/// image-sticker), over a temp settings root.
fn controller(tag: &str) -> (AppController, TempDir) {
    let tmp = TempDir::new(tag);
    let mut ctrl = AppController::new(
        Box::new(MockPipeline::default()),
        SettingsStore::with_root(&tmp.0),
        HostPlatform::Linux,
    );
    ctrl.register_manifest(fixture_manifest("tint-color"));
    ctrl.register_manifest(fixture_manifest("image-sticker"));
    (ctrl, tmp)
}

/// Synthetic PersonCutout manifest: exercises the MatteEdge section and the
/// `LayerKind`-gated affordances without any `plugin_id` hardcoding.
fn person_cutout_manifest() -> PluginManifest {
    PluginManifest {
        id: "test-person-cutout".to_owned(),
        version: "1.0.0".to_owned(),
        api_version: greencam_core::HOST_API_VERSION,
        kind: Some(LayerKind::PersonCutout),
        requires: vec!["matting".to_owned()],
        shaders: Vec::new(),
        params: Vec::new(),
        assets: Vec::new(),
        wasm: None,
        limits: None,
        name: None,
        publisher: None,
        description: None,
        released_at: None,
        icon: None,
        homepage: None,
        trusted: false,
    }
}

/// Synthetic manifest declaring one param of each kind (slider, toggle,
/// choice, color, vec2, file) — the "all five param kinds" acceptance case
/// plus the file picker.
fn every_param_kind_manifest() -> PluginManifest {
    PluginManifest {
        id: "test-all-kinds".to_owned(),
        version: "1.0.0".to_owned(),
        api_version: greencam_core::HOST_API_VERSION,
        kind: Some(LayerKind::Overlay),
        requires: Vec::new(),
        shaders: Vec::new(),
        params: vec![
            ParamDescriptor::Slider {
                name: "gain".to_owned(),
                index: 0,
                default: 0.5,
                min: 0.0,
                max: 1.0,
            },
            ParamDescriptor::Toggle {
                name: "enabled_fx".to_owned(),
                index: 1,
                default: true,
            },
            ParamDescriptor::Choice {
                name: "mode".to_owned(),
                index: 2,
                default: 0,
                options: (0..6).map(|i| format!("mode-{i}")).collect(),
            },
            ParamDescriptor::Color {
                name: "tint".to_owned(),
                index: 3,
                default: [1.0, 0.5, 0.25, 1.0],
            },
            ParamDescriptor::Vec2 {
                name: "offset".to_owned(),
                index: 4,
                default: [0.1, 0.1],
                min: [0.0, 0.0],
                max: [1.0, 1.0],
            },
            ParamDescriptor::File {
                name: "overlay".to_owned(),
                index: 5,
                extensions: vec!["png".to_owned()],
            },
        ],
        assets: Vec::new(),
        wasm: None,
        limits: None,
        name: None,
        publisher: None,
        description: None,
        released_at: None,
        icon: None,
        homepage: None,
        trusted: false,
    }
}

/// Folded diagnostics from `frames` identical frames: pipeline `total_ns`,
/// per-layer `gpu_ns` costs, UI delta, and gate under `class`.
fn folded(total_ns: u32, layer_costs: &[(u64, u32)]) -> crate::app::diagnostics::FoldedDiagnostics {
    let mut agg = DiagnosticsAggregator::new();
    let mut stage_ns = [0_u32; StageId::COUNT];
    stage_ns[StageId::Composite.index()] = total_ns / 2;
    let costs: Vec<crate::app::diagnostics::LayerCostSample> = layer_costs
        .iter()
        .map(|&(id, ns)| crate::app::diagnostics::LayerCostSample {
            instance_id: id,
            gpu_ns: ns,
            passes: 1,
        })
        .collect();
    let sample = FrameSample {
        stage_ns: &stage_ns,
        total_active_ns: total_ns,
        ui_cpu_delta_ns: Some(400_000),
        unattributed_gpu_ns: 100_000,
        layers: &costs,
        timing_source: crate::app::diagnostics::TimingSourceKind::GpuTimestampQuery,
    };
    for _ in 0..5 {
        agg.record_frame(sample);
    }
    agg.fold(std::time::Instant::now(), CaptureClass::RawYuv)
        .clone()
}

// ---------------------------------------------------------------------------
// Headless run helpers
// ---------------------------------------------------------------------------

/// Headless frame at `width` × 900 px with optional raw input.
fn run_frame(ctx: &Context, width: f32, input: RawInput, draw: impl FnMut(&mut egui::Ui)) {
    crate::frontend::egui::theme::install_fonts(ctx);
    let mut input = input;
    input.screen_rect = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 900.0)));
    let _ = ctx.run_ui(input, draw);
}

fn key_event(key: Key, modifiers: Modifiers) -> RawInput {
    RawInput {
        events: vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }],
        ..RawInput::default()
    }
}

fn alt(modifiers: Modifiers) -> Modifiers {
    Modifiers {
        alt: true,
        ..modifiers
    }
}

fn shift(modifiers: Modifiers) -> Modifiers {
    Modifiers {
        shift: true,
        ..modifiers
    }
}

// ---------------------------------------------------------------------------
// Layer stack (§4.3)
// ---------------------------------------------------------------------------

fn accesskit_labels(output: &egui::FullOutput) -> Vec<String> {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .map(|update| {
            update
                .nodes
                .iter()
                .filter_map(|(_, node)| node.label().or(node.value()).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Every piece of text the frame actually paints with its color (monograms
/// and other painted glyphs never reach AccessKit — inspect the clipped
/// shapes).
fn painted_text_colors(output: &egui::FullOutput) -> Vec<(String, egui::Color32)> {
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect_painted_text(&clipped.shape, &mut texts);
    }
    texts
}

fn collect_painted_text(shape: &egui::epaint::Shape, texts: &mut Vec<(String, egui::Color32)>) {
    match shape {
        egui::epaint::Shape::Text(text) => {
            texts.push((text.galley.text().to_owned(), text.fallback_color));
        }
        egui::epaint::Shape::Vec(children) => {
            for child in children {
                collect_painted_text(child, texts);
            }
        }
        _ => {}
    }
}

/// Fill colors of every rect the frame paints (recursing into nested shape
/// groups) — pins e.g. the monogram's white square.
fn painted_rect_fills(output: &egui::FullOutput) -> Vec<egui::Color32> {
    let mut fills = Vec::new();
    for clipped in &output.shapes {
        collect_painted_rects(&clipped.shape, &mut fills);
    }
    fills
}

fn collect_painted_rects(shape: &egui::epaint::Shape, fills: &mut Vec<egui::Color32>) {
    match shape {
        egui::epaint::Shape::Rect(rect) => fills.push(rect.fill),
        egui::epaint::Shape::Vec(children) => {
            for child in children {
                collect_painted_rects(child, fills);
            }
        }
        _ => {}
    }
}

#[test]
fn layer_stack_empty_state_renders_caption_and_add_button() {
    let (mut ctrl, _tmp) = controller("empty");
    let vm = ctrl.build_view_model(0);
    assert!(vm.layers.is_empty());

    let ctx = Context::default();
    crate::frontend::egui::theme::install_fonts(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    let folded = folded(0, &[]);

    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 900.0))),
        ..Default::default()
    };
    let empty_frame = ctx.run_ui(input.clone(), |ui| {
        super::layer_stack::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &folded,
            &mut state,
            &mut out,
            &mut actions,
        );
    });
    assert!(out.is_empty());
    assert!(actions.is_empty());
    let empty_labels = accesskit_labels(&empty_frame);
    assert!(
        empty_labels.iter().any(|l| l == "+ Add Layer"),
        "count row must carry the + Add Layer button: {empty_labels:?}"
    );
    assert!(empty_labels
        .iter()
        .any(|l| l == &strings.empty_state_card(0.0)));
    // The Plugin Picker card is gone: no plugin rows, no `Manage Plugins`,
    // no per-row `Details`.
    assert!(!empty_labels.iter().any(|l| l == "Tint Color"));
    assert!(!empty_labels.iter().any(|l| l == "Image Sticker"));
    assert!(!empty_labels
        .iter()
        .any(|l| l == strings.get(StrKey::PluginActionManage)));
    assert!(!empty_labels
        .iter()
        .any(|l| l == strings.get(StrKey::DetailsDisclosure)));
    assert!(!empty_labels
        .iter()
        .any(|l| l == strings.get(StrKey::BuiltinPersonCutout)));
    assert!(!empty_labels
        .iter()
        .any(|l| l == strings.get(StrKey::BuiltinBackgroundBlur)));

    // After adding an enabled layer, the Plugin Picker stays open while the
    // unchanged-camera caption hides.
    let _ = ctrl.instantiate_layer("tint-color").expect("tint");
    let vm_nonempty = ctrl.build_view_model(1);
    let nonempty_frame = ctx.run_ui(input.clone(), |ui| {
        super::layer_stack::render(
            ui,
            &vm_nonempty,
            &strings,
            &ctrl,
            &folded,
            &mut state,
            &mut out,
            &mut actions,
        );
    });
    let nonempty_labels = accesskit_labels(&nonempty_frame);
    assert!(
        !nonempty_labels
            .iter()
            .any(|l| l == &strings.empty_state_card(0.0)),
        "empty caption hides once a layer is enabled"
    );
    assert!(
        !nonempty_labels.iter().any(|l| l == "Image Sticker"),
        "Plugin Picker card stays removed after adding a layer: {nonempty_labels:?}"
    );
}

#[test]
fn layer_stack_multi_instance_rows_and_trapped_pills() {
    let (mut ctrl, _tmp) = controller("multi");
    let tint = ctrl.instantiate_layer("tint-color").expect("tint #1");
    let tint2 = ctrl.instantiate_layer("tint-color").expect("tint #2");
    let sticker = ctrl.instantiate_layer("image-sticker").expect("sticker");
    assert_ne!(tint, tint2);

    // Two GPU traps on the same plugin → Trapped pill count ≥ 2.
    ctrl.record_shader_trap("tint-color");
    ctrl.record_shader_trap("tint-color");
    assert!(ctrl.gpu_trap_count("tint-color") >= 2);

    let vm = ctrl.build_view_model(1);
    assert_eq!(vm.layers.len(), 3);

    let ctx = Context::default();
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    let folded = folded(
        6_000_000,
        &[(tint, 2_000_000), (tint2, 1_500_000), (sticker, 500_000)],
    );

    run_frame(&ctx, 320.0, RawInput::default(), |ui| {
        super::layer_stack::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &folded,
            &mut state,
            &mut out,
            &mut actions,
        );
    });
    // Rows render without emitting (no interaction in this frame).
    assert!(out.is_empty());
    assert!(actions.is_empty());

    // Cost badges resolve for every row (share bar + `Σ layers` footer data).
    assert!(folded.layer(tint).is_some());
    assert!(folded
        .heaviest_layer(&[tint, tint2, sticker])
        .is_some_and(|b| b.instance_id == tint));
}

/// Finding 24: the inline rename editor commits on `Enter` — selecting the
/// row FIRST (so the shell's `RenameLayer` fallback targets the right row)
/// then emitting the rename — and cancels on `Escape`. An empty/blank buffer
/// never commits.
#[test]
fn layer_stack_rename_editor_commits_and_cancels() {
    let (mut ctrl, _tmp) = controller("rename-editor");
    let id = ctrl.instantiate_layer("tint-color").expect("layer");
    let vm = ctrl.build_view_model(3);
    let folded = folded(0, &[]);
    let ctx = Context::default();
    let strings = StringTable::new();

    // `Enter` with a seeded buffer commits SelectLayer + RenameLayer and
    // closes the editor.
    let mut state = LayerStackState {
        renaming: Some((id, "Warm Tint".to_owned())),
        ..Default::default()
    };
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    run_frame(
        &ctx,
        320.0,
        key_event(Key::Enter, Modifiers::default()),
        |ui| {
            super::layer_stack::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &folded,
                &mut state,
                &mut out,
                &mut actions,
            );
        },
    );
    assert!(
        matches!(out.as_slice(), [UiCommand::SelectLayer(Some(s))] if *s == id),
        "the row is selected first so the rename lands on it: {out:?}"
    );
    assert_eq!(
        actions,
        vec![LayerStackAction::RenameLayer {
            name: "Warm Tint".to_owned()
        }]
    );
    assert!(state.renaming.is_none(), "Enter closes the editor");

    // `Escape` cancels: nothing emitted, editor closed.
    let mut state = LayerStackState {
        renaming: Some((id, "Discard".to_owned())),
        ..Default::default()
    };
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    run_frame(
        &ctx,
        320.0,
        key_event(Key::Escape, Modifiers::default()),
        |ui| {
            super::layer_stack::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &folded,
                &mut state,
                &mut out,
                &mut actions,
            );
        },
    );
    assert!(out.is_empty() && actions.is_empty());
    assert!(state.renaming.is_none(), "Escape closes the editor");

    // A blank buffer never commits (Enter is a no-op, editor stays open).
    let mut state = LayerStackState {
        renaming: Some((id, "   ".to_owned())),
        ..Default::default()
    };
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    run_frame(
        &ctx,
        320.0,
        key_event(Key::Enter, Modifiers::default()),
        |ui| {
            super::layer_stack::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &folded,
                &mut state,
                &mut out,
                &mut actions,
            );
        },
    );
    assert!(
        out.is_empty() && actions.is_empty(),
        "a blank name commits nothing"
    );
    assert!(
        state.renaming.is_some(),
        "the editor stays open on a blank buffer"
    );
}

#[test]
fn layer_stack_keyboard_space_toggles_and_grabs() {
    let (mut ctrl, _tmp) = controller("keys");
    let id = ctrl.instantiate_layer("image-sticker").expect("layer");
    let vm = ctrl.build_view_model(2);

    let ctx = Context::default();
    let strings = StringTable::new();
    let mut state = LayerStackState {
        roving_index: Some(0),
        ..Default::default()
    };
    let row_id = Id::new(("layer_row", id));

    let mut actions: Vec<LayerStackAction> = Vec::new();

    // Frame 1: Space toggles enabled.
    ctx.memory_mut(|m| m.request_focus(row_id));
    let mut out: Vec<UiCommand> = Vec::new();
    run_frame(
        &ctx,
        320.0,
        key_event(Key::Space, Modifiers::default()),
        |ui| {
            super::layer_stack::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &folded(0, &[]),
                &mut state,
                &mut out,
                &mut actions,
            );
        },
    );
    assert_eq!(
        actions,
        vec![LayerStackAction::SetLayerEnabled {
            instance_id: id,
            enabled: false,
        }]
    );

    // Frame 2: Shift+Space grabs the row.
    actions.clear();
    ctx.memory_mut(|m| m.request_focus(row_id));
    run_frame(
        &ctx,
        320.0,
        key_event(Key::Space, shift(Modifiers::default())),
        |ui| {
            super::layer_stack::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &folded(0, &[]),
                &mut state,
                &mut out,
                &mut actions,
            );
        },
    );
    assert_eq!(state.grabbed, Some(0));

    // Frame 3: plain Space drops (cancels the grab, no toggle).
    actions.clear();
    ctx.memory_mut(|m| m.request_focus(row_id));
    run_frame(
        &ctx,
        320.0,
        key_event(Key::Space, Modifiers::default()),
        |ui| {
            super::layer_stack::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &folded(0, &[]),
                &mut state,
                &mut out,
                &mut actions,
            );
        },
    );
    assert_eq!(state.grabbed, None);
    assert!(actions.is_empty());
}

#[test]
fn layer_stack_keyboard_alt_arrows_move_and_announce() {
    let (mut ctrl, _tmp) = controller("altmove");
    let first = ctrl.instantiate_layer("tint-color").expect("first");
    let second = ctrl.instantiate_layer("image-sticker").expect("second");
    let mut vm = ctrl.build_view_model(3);
    assert_eq!(vm.layers.len(), 2);
    // Finding 22: the rail is foreground-first — vm.layers[0] = second
    // (frontmost, top), vm.layers[1] = first (background, bottom).
    assert_eq!(vm.layers[0].instance_id, second);
    assert_eq!(vm.layers[1].instance_id, first);

    let ctx = Context::default();
    let strings = StringTable::new();
    // Focus the bottom row (rail 1 = `first`); Alt+ArrowUp quick-moves it to
    // the top (rail 0 = foreground).
    let mut state = LayerStackState {
        roving_index: Some(1),
        ..Default::default()
    };
    let bottom_id = Id::new(("layer_row", first));

    let mut actions: Vec<LayerStackAction> = Vec::new();
    let mut out: Vec<UiCommand> = Vec::new();

    ctx.memory_mut(|m| m.request_focus(bottom_id));
    run_frame(
        &ctx,
        320.0,
        key_event(Key::ArrowUp, alt(Modifiers::default())),
        |ui| {
            super::layer_stack::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &folded(0, &[]),
                &mut state,
                &mut out,
                &mut actions,
            );
        },
    );
    assert_eq!(
        actions,
        vec![LayerStackAction::MoveLayer {
            instance_id: first,
            target: 0,
        }]
    );
    assert_eq!(state.roving_index, Some(0));
    assert!(state.last_announcement.is_some());

    // Alt+ArrowUp on the top row (rail 0 = `second`) is a no-op (target
    // clamps to itself). The move above was only emitted, not applied, so the
    // rebuilt VM keeps the same order.
    actions.clear();
    vm = ctrl.build_view_model(4);
    let top_id = Id::new(("layer_row", second));
    state.roving_index = Some(0);
    ctx.memory_mut(|m| m.request_focus(top_id));
    run_frame(
        &ctx,
        320.0,
        key_event(Key::ArrowUp, alt(Modifiers::default())),
        |ui| {
            super::layer_stack::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &folded(0, &[]),
                &mut state,
                &mut out,
                &mut actions,
            );
        },
    );
    assert!(actions.is_empty());
}

#[test]
fn layer_stack_humanize_has_no_copy_literals() {
    assert_eq!(humanize("tint-color"), "Tint Color");
    assert_eq!(humanize("image-sticker"), "Image Sticker");
}

#[test]
fn layer_stack_clicking_row_title_selects_layer() {
    let (mut ctrl, _tmp) = controller("click-title");
    let first = ctrl.instantiate_layer("tint-color").expect("first");
    let second = ctrl.instantiate_layer("image-sticker").expect("second");
    let vm = ctrl.build_view_model(1);
    let folded = folded(0, &[]);
    let ctx = Context::default();
    crate::frontend::egui::theme::install_fonts(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();

    let render_once = |input: RawInput,
                       state: &mut LayerStackState,
                       out: &mut Vec<UiCommand>,
                       actions: &mut Vec<LayerStackAction>| {
        let mut input = input;
        input.screen_rect = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 900.0)));
        ctx.run_ui(input, |ui| {
            super::layer_stack::render(ui, &vm, &strings, &ctrl, &folded, state, out, actions);
        })
    };

    // Frame 1: populate row rects and locate the AccessKit bounds for `#<first> Tint Color`.
    let frame1 = render_once(RawInput::default(), &mut state, &mut out, &mut actions);
    let target_label = format!("#{first} Tint Color");
    let title_center = frame1
        .platform_output
        .accesskit_update
        .as_ref()
        .and_then(|update| {
            update.nodes.iter().find_map(|(_, node)| {
                let text = node.label().or(node.value());
                if text == Some(target_label.as_str()) {
                    node.bounds()
                        .map(|b| pos2(((b.x0 + b.x1) * 0.5) as f32, ((b.y0 + b.y1) * 0.5) as f32))
                } else {
                    None
                }
            })
        })
        .unwrap_or_else(|| {
            let labels = accesskit_labels(&frame1);
            panic!("missing title label bounds for {target_label:?}; saw {labels:?}");
        });
    assert_ne!(first, second);

    // Frame 2: pointer down on title center.
    out.clear();
    let _ = render_once(
        RawInput {
            events: vec![
                Event::PointerMoved(title_center),
                Event::PointerButton {
                    pos: title_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::default(),
                },
            ],
            ..RawInput::default()
        },
        &mut state,
        &mut out,
        &mut actions,
    );

    // Frame 3: pointer up on title center emits SelectLayer(Some(first)).
    let _ = render_once(
        RawInput {
            events: vec![Event::PointerButton {
                pos: title_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::default(),
            }],
            ..RawInput::default()
        },
        &mut state,
        &mut out,
        &mut actions,
    );

    assert!(
        matches!(out.as_slice(), [UiCommand::SelectLayer(Some(s))] if *s == first),
        "clicking row title should emit SelectLayer(Some({first})), got {out:?}"
    );
    assert_eq!(state.roving_index, Some(1));
}

// ---------------------------------------------------------------------------
// Inspector (§4.5)
// ---------------------------------------------------------------------------

#[test]
fn inspector_global_view_when_nothing_selected() {
    let (mut ctrl, _tmp) = controller("global");
    let vm = ctrl.build_view_model(5);
    assert!(ctrl.selected_layer().is_none());

    let ctx = Context::default();
    let strings = StringTable::new();
    let mut state = InspectorState::default();
    // Finding 40: the matte defaults now live on the controller (the read
    // path the inspector renders from), not in panel-local state.
    assert_eq!(ctrl.matte_edge().feather_px, 2);
    assert!((ctrl.matte_edge().threshold - 0.5).abs() < f32::EPSILON);

    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<InspectorAction> = Vec::new();
    run_frame(&ctx, 320.0, RawInput::default(), |ui| {
        super::inspector::render(ui, &vm, &strings, &ctrl, &mut state, &mut out, &mut actions);
    });
    assert!(out.is_empty());
    assert!(actions.is_empty());
}

#[test]
fn inspector_all_param_kinds_render_from_manifest() {
    let (mut ctrl, _tmp) = controller("kinds");
    ctrl.register_manifest(every_param_kind_manifest());
    let id = ctrl.instantiate_layer("test-all-kinds").expect("layer");
    let vm = ctrl.build_view_model(6);

    // Task 6 projects every manifest param kind into a widget spec.
    let kinds: Vec<&'static str> = vm
        .inspector
        .iter()
        .map(|spec| match spec {
            WidgetSpec::Slider { .. } => "slider",
            WidgetSpec::Toggle { .. } => "toggle",
            WidgetSpec::Choice { .. } => "choice",
            WidgetSpec::Color { .. } => "color",
            WidgetSpec::Vec2Rect { .. } => "rect",
            WidgetSpec::FilePicker { .. } => "file",
        })
        .collect();
    for expected in ["slider", "toggle", "choice", "color", "file"] {
        assert!(
            kinds.contains(&expected),
            "missing widget kind {expected} in {kinds:?}"
        );
    }

    let ctx = Context::default();
    let strings = StringTable::new();
    let mut state = InspectorState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<InspectorAction> = Vec::new();
    run_frame(&ctx, 320.0, RawInput::default(), |ui| {
        super::inspector::render(ui, &vm, &strings, &ctrl, &mut state, &mut out, &mut actions);
    });
    assert!(out.is_empty());
    assert!(actions.is_empty());
    let _ = id;
}

#[test]
fn inspector_unified_sticker_placement_pad() {
    let (mut ctrl, _tmp) = controller("pad");
    let first = ctrl.instantiate_layer("image-sticker").expect("sticker #1");
    let second = ctrl.instantiate_layer("image-sticker").expect("sticker #2");
    assert_ne!(first, second);
    let vm = ctrl.build_view_model(7);

    // The unified pad = paired position/size vec2 params projected into one
    // `WidgetSpec::Vec2Rect` (Task 6) — zero plugin_id hardcoding here.
    let rect_specs: Vec<&WidgetSpec> = vm
        .inspector
        .iter()
        .filter(|spec| matches!(spec, WidgetSpec::Vec2Rect { .. }))
        .collect();
    assert!(!rect_specs.is_empty());

    let ctx = Context::default();
    let strings = StringTable::new();
    let mut state = InspectorState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<InspectorAction> = Vec::new();
    run_frame(&ctx, 320.0, RawInput::default(), |ui| {
        super::inspector::render(ui, &vm, &strings, &ctrl, &mut state, &mut out, &mut actions);
    });
    assert!(out.is_empty());
    assert!(actions.is_empty());
}

#[test]
fn inspector_matte_edge_section_is_person_cutout_only() {
    let (mut ctrl, _tmp) = controller("matte");
    ctrl.register_manifest(person_cutout_manifest());
    ctrl.instantiate_layer("test-person-cutout")
        .expect("cutout");
    ctrl.instantiate_layer("tint-color").expect("tint");
    // Selection follows instantiation → the cutout is selected.
    assert!(ctrl.selected_layer().is_some());
    let vm = ctrl.build_view_model(8);

    let ctx = Context::default();
    let strings = StringTable::new();
    let mut cutout_state = InspectorState::default();
    let mut tint_state = InspectorState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<InspectorAction> = Vec::new();

    // PersonCutout kind → MatteEdge sliders render.
    run_frame(&ctx, 320.0, RawInput::default(), |ui| {
        super::inspector::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &mut cutout_state,
            &mut out,
            &mut actions,
        );
    });

    // Select the tint layer instead → same render path, no MatteEdge section.
    let tint_id = vm
        .layers
        .iter()
        .find(|r| r.plugin_id == "tint-color")
        .map(|r| r.instance_id);
    ctrl.apply(UiCommand::SelectLayer(tint_id));
    let vm = ctrl.build_view_model(9);
    run_frame(&ctx, 320.0, RawInput::default(), |ui| {
        super::inspector::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &mut tint_state,
            &mut out,
            &mut actions,
        );
    });
    assert!(out.is_empty());
    assert!(actions.is_empty());
}

// ---------------------------------------------------------------------------
// Diagnostics (§4.6)
// ---------------------------------------------------------------------------

#[test]
fn diagnostics_bar_dimensions_are_frozen() {
    assert_eq!(BAR_HEIGHT, 32.0);
    assert_eq!(DRAWER_HEIGHT, 288.0);
    assert_eq!(WIDE_BREAKPOINT, 1440.0);
}

#[test]
fn diagnostics_over_budget_pill_and_heaviest_detail() {
    let (mut ctrl, _tmp) = controller("gate");
    let heavy = ctrl.instantiate_layer("tint-color").expect("heavy");
    let light = ctrl.instantiate_layer("image-sticker").expect("light");
    let vm = ctrl.build_view_model(10);

    // 12.4 ms p95 > 11.5 ms Raw-YUV budget → Over.
    let folded = folded(12_400_000, &[(heavy, 4_100_000), (light, 900_000)]);
    assert_eq!(folded.gate().status, GateStatus::OverBudget);
    let heaviest = folded.heaviest_layer(&[heavy, light]);
    assert!(heaviest.is_some_and(|b| b.instance_id == heavy));

    let ctx = Context::default();
    let strings = StringTable::new();
    let data = DiagnosticsBarData {
        capture_summary: Some("1080p60 YUYV".to_owned()),
        vram_used_mib: Some(1.2),
        vram_total_mib: Some(256.0),
        ..Default::default()
    };

    let mut state = DiagnosticsPanelState {
        gate_pill_expanded: true,
        ..Default::default()
    };
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<DiagnosticsAction> = Vec::new();

    run_frame(&ctx, 1280.0, RawInput::default(), |ui| {
        super::diagnostics::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &[],
            &folded,
            &data,
            &mut state,
            &mut out,
            &mut actions,
        );
    });
    assert!(actions.is_empty());
    let _ = out;
}

#[test]
fn diagnostics_drawer_tabbed_below_and_columns_at_or_above_breakpoint() {
    let (mut ctrl, _tmp) = controller("drawer");
    ctrl.instantiate_layer("tint-color").expect("layer");
    ctrl.record_shader_trap("tint-color");
    ctrl.record_shader_trap("tint-color");
    assert!(ctrl.gpu_trap_count("tint-color") >= 2);

    // Drawer open via persisted prefs (shell dispatches `SetDrawerOpen`).
    let mut prefs = ctrl.prefs().clone();
    prefs.diagnostics_open = true;
    ctrl.apply_device_prefs(prefs).expect("persist prefs");

    let vm = ctrl.build_view_model(11);
    let folded = folded(7_100_000, &[]);
    let ctx = Context::default();
    let strings = StringTable::new();
    let data = DiagnosticsBarData {
        capture_summary: Some("1080p30 MJPG".to_owned()),
        pipeline_cache_used: Some(3),
        pipeline_cache_total: Some(8),
        preview_drops: Some(2),
        fps_sheds: Some(1),
        asset_budget_exceeded: true,
        ..Default::default()
    };

    // Tabbed layout at < 1440 px: every tab renders.
    let mut state = DiagnosticsPanelState::default();
    for tab in [DiagTab::Timing, DiagTab::Engine, DiagTab::Plugins] {
        state.tab = tab;
        let mut out: Vec<UiCommand> = Vec::new();
        let mut actions: Vec<DiagnosticsAction> = Vec::new();
        run_frame(&ctx, 1280.0, RawInput::default(), |ui| {
            super::diagnostics::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &[],
                &folded,
                &data,
                &mut state,
                &mut out,
                &mut actions,
            );
        });
    }

    // 3-column layout at ≥ 1440 px.
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<DiagnosticsAction> = Vec::new();
    run_frame(&ctx, 1600.0, RawInput::default(), |ui| {
        super::diagnostics::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &[],
            &folded,
            &data,
            &mut state,
            &mut out,
            &mut actions,
        );
    });
}

// ---------------------------------------------------------------------------
// UX-03: glyph coverage, icon-only accessibility, ≥28×28 hit targets
// ---------------------------------------------------------------------------

/// Review Focus #1 / UX-03 acceptance scales: no fallback boxes at
/// 100/125/150/200% UI scale.
const UX03_SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

/// UX-03 acceptance: user-facing copy never renders a glyph-fallback box.
///
/// egui 0.35's default Proportional chain is Ubuntu-Light → NotoEmoji →
/// emoji-icon-font (Hack is Monospace-only), and the runtime charmap
/// (harfrust/skrifa) covers only a subset of pictographic codepoints. This
/// gate is the permanent regression test for that fact: it scans EVERY
/// frozen [`StrKey`] value, and every non-ASCII codepoint of every string a
/// panel renders via `strings.get(..)` — plus every non-glyph frozen string,
/// rendered or not — must resolve via `has_glyph` at every acceptance scale.
/// A future copy change that reintroduces an uncovered glyph fails here
/// instead of silently shipping a `.notdef` box.
///
/// Icon-surface glyph keys (GlyphPlay ▶, GlyphDot ●, GlyphWarn ▲, GlyphDenied
/// ⊘, GlyphAlert ⚠, GlyphCheck ✓, …) that no panel renders as text are the
/// one exemption: UX-03 paints those icons as vectors ([`theme::paint_icon`]),
/// so their frozen values reach no pixels and cannot box. The source scan
/// below re-enforces any glyph key the moment a panel starts rendering it as
/// text — that transition is exactly what the gate must catch.
#[test]
fn ux03_frozen_copy_has_no_fallback_glyphs() {
    /// Every glyph-key variant (the icon surface; values are single symbols).
    const GLYPH_KEYS: &[StrKey] = &[
        StrKey::GlyphSettings,
        StrKey::GlyphPlay,
        StrKey::GlyphStopSquare,
        StrKey::GlyphCross,
        StrKey::GlyphCircle,
        StrKey::GlyphDot,
        StrKey::GlyphWarn,
        StrKey::GlyphDenied,
        StrKey::GlyphSpinner,
        StrKey::GlyphAlert,
        StrKey::GlyphCheck,
    ];
    // Concatenate the panel sources: a key is "rendered as text" when some
    // panel calls `strings.get(StrKey::<key>)` with it. Painted-icon call
    // sites (e.g. `tally_icon`'s match arms) reference keys without `get`,
    // so retired glyph keys drop out automatically. This test file is
    // excluded so its own key lists never count as render sites.
    let panels_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/frontend/egui/panels");
    let mut sources = String::new();
    for entry in fs::read_dir(&panels_dir).expect("panels dir") {
        let path = entry.expect("dir entry").path();
        let is_test_file = path
            .file_name()
            .is_some_and(|n| n == "tests.rs" || n == "testutil.rs");
        if !is_test_file && path.extension().is_some_and(|e| e == "rs") {
            sources.push_str(&fs::read_to_string(&path).expect("read panel source"));
        }
    }
    let strings = StringTable::new();
    for scale in UX03_SCALES {
        let ctx = Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1024.0, 768.0))),
            ..Default::default()
        };
        input
            .viewports
            .entry(ctx.viewport_id())
            .or_default()
            .native_pixels_per_point = Some(scale);
        let _ = ctx.run_ui(input, |_ui| {});
        let bad = ctx.fonts_mut(|fonts| {
            let font = crate::frontend::egui::theme::body_font();
            i18n::all_keys()
                .iter()
                .filter(|key| {
                    // Skip glyph keys no panel renders via `get` (painted now).
                    !(GLYPH_KEYS.contains(key)
                        && !sources.contains(&format!("get(StrKey::{key:?})")))
                })
                .filter_map(|key| {
                    let missing: Vec<char> = strings
                        .get(*key)
                        .chars()
                        .filter(|c| !c.is_ascii())
                        .filter(|c| !fonts.has_glyph(&font, *c))
                        .collect();
                    (!missing.is_empty()).then_some((*key, missing))
                })
                .collect::<Vec<_>>()
        });
        assert!(
            bad.is_empty(),
            "UI scale {scale}: frozen copy renders glyph-fallback boxes: {bad:?}"
        );
    }
}

/// AccessKit nodes whose label equals `label`, from a rendered frame.
fn labeled_nodes<'a>(out: &'a egui::FullOutput, label: &str) -> Vec<&'a egui::accesskit::Node> {
    let update = out
        .platform_output
        .accesskit_update
        .as_ref()
        .expect("accesskit tree");
    update
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some(label))
        .map(|(_, node)| node)
        .collect()
}

/// UX-03 acceptance: every icon-only action in the Layers & Look rail has an
/// AccessKit name (frozen keys) and a ≥28×28 response rect — the drag handle
/// and both menu buttons included (the plan's hit-target audit).
#[test]
fn ux03_layer_rail_icon_controls_are_named_and_28px() {
    let (mut ctrl, _tmp) = controller("ux03-layer-a11y");
    ctrl.instantiate_layer("tint-color").expect("layer");
    let vm = ctrl.build_view_model(10);
    let strings = StringTable::new();
    let folded = folded(0, &[]);

    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let mut state = LayerStackState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 900.0))),
        ..Default::default()
    };
    let frame = ctx.run_ui(input, |ui| {
        super::layer_stack::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &folded,
            &mut state,
            &mut out,
            &mut actions,
        );
    });

    for (label, count) in [("Drag", 1usize), ("Layer menu", 1), ("Look menu", 1)] {
        let nodes = labeled_nodes(&frame, label);
        assert!(
            nodes.len() >= count,
            "{label}: expected ≥{count} named node(s), got {}",
            nodes.len()
        );
        for node in nodes {
            let b = node.bounds().expect("named icon control has bounds");
            assert!(
                b.x1 - b.x0 >= 27.5 && b.y1 - b.y0 >= 27.5,
                "{label}: response rect {:?} is below the 28×28 minimum",
                b
            );
        }
    }
}

/// UX-03 acceptance: the diagnostics drawer chevron is an icon-only control
/// with a frozen AccessKit name and a ≥28×28 response rect inside the 28 px
/// strip.
#[test]
fn ux03_diagnostics_chevron_is_named_and_28px() {
    let (mut ctrl, _tmp) = controller("ux03-diag-a11y");
    let vm = ctrl.build_view_model(10);
    let strings = StringTable::new();
    let folded = folded(0, &[]);
    let data = DiagnosticsBarData::default();

    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let mut state = DiagnosticsPanelState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<super::diagnostics::DiagnosticsAction> = Vec::new();
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 900.0))),
        ..Default::default()
    };
    let frame = ctx.run_ui(input, |ui| {
        super::diagnostics::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &[],
            &folded,
            &data,
            &mut state,
            &mut out,
            &mut actions,
        );
    });

    let nodes = labeled_nodes(&frame, "Expand");
    assert_eq!(nodes.len(), 1, "closed drawer shows one Expand control");
    let b = nodes[0].bounds().expect("named icon control has bounds");
    assert!(
        b.x1 - b.x0 >= 27.5 && b.y1 - b.y0 >= 27.5,
        "Expand rect {:?} is below the 28×28 minimum",
        b
    );
}

/// UX-03 hit-target audit: the gizmo corner handles keep their 8 px visible
/// square but their hit/tooltip zone is ≥28×28 points on BOTH axes at every
/// well geometry, and each handle exposes the frozen `A11yResize` name.
#[test]
fn ux03_gizmo_handles_have_28px_hit_targets_and_names() {
    // Pure radius math across well geometries and UI scales.
    for (w, h) in [
        (240.0_f32, 200.0),
        (1024.0, 576.0),
        (1920.0, 1080.0),
        (3840.0, 2160.0),
    ] {
        let well = Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h));
        let r = super::viewport::normalized_handle_radius(well);
        assert!(
            2.0 * r * w.min(h) >= 28.0 - 1e-3 && 2.0 * r * w.max(h) >= 28.0 - 1e-3,
            "well {w}×{h}: hit box {}×{} < 28×28",
            2.0 * r * w,
            2.0 * r * h
        );
    }

    // Rendered tree: one selected gizmo → four named Resize handles.
    use crate::app::view_model::{ViewportGizmo, ViewportView};
    let strings = StringTable::new();
    let gizmo = ViewportGizmo {
        instance_id: 9,
        label: String::new(),
        selected: true,
        rect: [0.3, 0.3, 0.3, 0.3],
        min_pos: [-0.5, -0.5],
        max_pos: [1.0, 1.0],
        min_size: [0.05, 0.05],
        max_size: [1.0, 1.0],
        aspect_locked: true,
        pos_param_name: "position".into(),
        size_param_name: "size".into(),
    };
    let vm = UiViewModel {
        viewport: ViewportView {
            gizmos: vec![gizmo],
        },
        ..Default::default()
    };
    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let source = super::viewport::ViewportSource::Connecting;
    let view_ctx = super::viewport::ViewportCtx {
        source: &source,
        mirror_preview: false,
        mirror_output: false,
        compare_hold: false,
        cadence: super::viewport::CadencePill::Idle,
        output_orientation: greencam_core::OutputOrientation::Landscape,
        output_resolution: 720,
    };
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1024.0, 768.0))),
        ..Default::default()
    };
    let frame = ctx.run_ui(input, |ui| {
        let _ = super::viewport::viewport(
            ui,
            &strings,
            &vm,
            &view_ctx,
            &mut super::PanelOut::default(),
        );
    });
    let nodes = labeled_nodes(&frame, "Resize");
    assert_eq!(nodes.len(), 4, "four corner handles, each named Resize");
}

/// Clicking the layer row's `⋯` menu button opens the row popup menu even when
/// the row background click handler is active, and no `Unverified` badge is
/// shown when `manifest.trusted` is `false`.
#[test]
fn layer_row_menu_button_opens_on_left_click_and_hides_unverified() {
    let (mut ctrl, _tmp) = controller("row-menu");
    let _id = ctrl.instantiate_layer("tint-color").expect("tint");
    let vm = ctrl.build_view_model(1);
    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out = Vec::new();
    let folded = folded(1_000_000, &[]);

    let render_once = |input: RawInput, state: &mut LayerStackState, out: &mut Vec<UiCommand>| {
        let mut local_actions = Vec::new();
        ctx.run_ui(input, |ui| {
            super::layer_stack::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &folded,
                state,
                out,
                &mut local_actions,
            );
        })
    };

    let base_input = || RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 600.0))),
        ..Default::default()
    };

    // Frame 1: lay out row (populates `last_row_rects`) and locate the ⋯ button.
    let frame1 = render_once(base_input(), &mut state, &mut out);
    assert!(
        labeled_nodes(&frame1, strings.get(StrKey::BadgeUnverified)).is_empty(),
        "Unverified badge must be omitted without a verification mechanism"
    );
    let menu_nodes = labeled_nodes(&frame1, strings.get(StrKey::A11yLayerMenu));
    assert_eq!(menu_nodes.len(), 1, "one row menu button");
    let menu_bounds = menu_nodes[0].bounds().expect("menu button bounds");
    let menu_center = pos2(
        ((menu_bounds.x0 + menu_bounds.x1) * 0.5) as f32,
        ((menu_bounds.y0 + menu_bounds.y1) * 0.5) as f32,
    );

    // Frame 2 + 3: left-click down then up on the ⋯ button.
    let mut down = base_input();
    down.events.push(egui::Event::PointerMoved(menu_center));
    down.events.push(egui::Event::PointerButton {
        pos: menu_center,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = render_once(down, &mut state, &mut out);

    let mut up = base_input();
    up.events.push(egui::Event::PointerMoved(menu_center));
    up.events.push(egui::Event::PointerButton {
        pos: menu_center,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    let frame_open = render_once(up, &mut state, &mut out);
    assert!(
        !labeled_nodes(&frame_open, strings.get(StrKey::MenuDuplicate)).is_empty(),
        "left-clicking the ⋯ button must open the row menu"
    );
}

#[test]
fn look_name_editor_shows_label_and_save_cancel_buttons() {
    let (mut ctrl, _tmp) = controller("look-editor");
    let vm = ctrl.build_view_model(1);
    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState {
        look_edit: Some(super::layer_stack::LookEdit::SaveAs {
            buf: "My Look".to_owned(),
        }),
        ..Default::default()
    };
    let mut out = Vec::new();
    let folded = folded(0, &[]);

    let render_once = |input: RawInput, state: &mut LayerStackState, out: &mut Vec<UiCommand>| {
        let mut actions = Vec::new();
        ctx.run_ui(input, |ui| {
            super::layer_stack::render(ui, &vm, &strings, &ctrl, &folded, state, out, &mut actions);
        })
    };
    let base_input = || RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(280.0, 600.0))),
        ..Default::default()
    };

    let frame = render_once(base_input(), &mut state, &mut out);
    let label_text = strings.get(StrKey::LookFileNameLabel);
    let label_rect = frame
        .platform_output
        .accesskit_update
        .as_ref()
        .expect("accesskit tree")
        .nodes
        .iter()
        .find_map(|(_, node)| {
            (node.label() == Some(label_text) || node.value() == Some(label_text))
                .then_some(node.bounds())
                .flatten()
        })
        .expect("File name: label must render");
    let save_nodes = labeled_nodes(&frame, strings.get(StrKey::ActionSave));
    assert_eq!(save_nodes.len(), 1, "Save button must render");
    assert!(
        !labeled_nodes(&frame, strings.get(StrKey::QuitCancel)).is_empty(),
        "Cancel button must render"
    );

    let b = save_nodes[0].bounds().expect("save button bounds");
    // The inline Save As card must hug its contents instead of stretching to
    // the full 600 pt pane height.
    assert!(
        b.y1 - label_rect.y0 < 140.0,
        "Save As editor stretched vertically: label y0={:.1}, save y1={:.1}",
        label_rect.y0,
        b.y1
    );
    let pos = pos2(((b.x0 + b.x1) * 0.5) as f32, ((b.y0 + b.y1) * 0.5) as f32);
    let mut down = base_input();
    down.events.push(egui::Event::PointerMoved(pos));
    down.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = render_once(down, &mut state, &mut out);
    let mut up = base_input();
    up.events.push(egui::Event::PointerMoved(pos));
    up.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    let _ = render_once(up, &mut state, &mut out);
    assert!(
        out.iter().any(|cmd| matches!(
            cmd,
            UiCommand::Look(crate::app::command::LookAction::SaveAs { name }) if name == "My Look"
        )),
        "clicking Save must emit SaveAs, got {out:?}"
    );
    assert!(state.look_edit.is_none());
}

// ---------------------------------------------------------------------------
// Rail display name / truncation / badge placement / icons
// ---------------------------------------------------------------------------

/// Synthetic manifest carrying an author-defined `name` distinct from the
/// humanized id (the namespaced-id display-name case).
fn named_manifest(id: &str, name: &str) -> PluginManifest {
    PluginManifest {
        id: id.to_owned(),
        version: "1.0.0".to_owned(),
        api_version: greencam_core::HOST_API_VERSION,
        kind: Some(LayerKind::Filter),
        requires: Vec::new(),
        shaders: Vec::new(),
        params: Vec::new(),
        assets: Vec::new(),
        wasm: None,
        limits: None,
        name: Some(name.to_owned()),
        publisher: None,
        description: None,
        released_at: None,
        icon: None,
        homepage: None,
        trusted: false,
    }
}

/// Installed-tab listing shape for the rail icon lookup (mirrors
/// `build_installed_listings` output).
fn listing_with_icon(id: &str, icon: Option<PluginIconRef>) -> PluginListing {
    PluginListing {
        id: id.to_owned(),
        name: "Snowy".to_owned(),
        publisher: "Liam Nguyen".to_owned(),
        version: "1.0.0".to_owned(),
        released_at: None,
        description: String::new(),
        icon,
        homepage_url: None,
        source: PluginSource::LocalPath {
            path: PathBuf::from("/tmp/plugin"),
        },
        requires: Vec::new(),
        tier: PluginTier::Tier1Declarative,
        verification: VerificationBadge::Bundled,
        sha256_prefix: None,
    }
}

/// Render one layer-stack frame at 320 px and return the FullOutput.
#[allow(clippy::too_many_arguments)]
fn render_rail_frame(
    ctx: &Context,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    folded: &crate::app::diagnostics::FoldedDiagnostics,
    state: &mut LayerStackState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<LayerStackAction>,
) -> egui::FullOutput {
    crate::frontend::egui::theme::install_fonts(ctx);
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 900.0))),
        ..Default::default()
    };
    ctx.run_ui(input, |ui| {
        super::layer_stack::render(ui, vm, strings, ctrl, folded, state, out, actions);
    })
}

/// Locate the row-title AccessKit node by its `#N ` label prefix.
fn title_node(frame: &egui::FullOutput, instance: u64) -> Option<&egui::accesskit::Node> {
    let prefix = format!("#{instance} ");
    frame
        .platform_output
        .accesskit_update
        .as_ref()?
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label()
                .or(node.value())
                .is_some_and(|l| l.starts_with(prefix.as_str()))
        })
        .map(|(_, node)| node)
}

#[test]
fn layer_row_displays_manifest_name_not_humanized_id() {
    let (mut ctrl, _tmp) = controller("manifestname");
    ctrl.register_manifest(named_manifest("acme-repo-snowy", "Snowy"));
    let instance = ctrl
        .instantiate_layer("acme-repo-snowy")
        .expect("snowy layer");
    let vm = ctrl.build_view_model(0);

    let ctx = Context::default();
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    let frame = render_rail_frame(
        &ctx,
        &vm,
        &strings,
        &ctrl,
        &folded(0, &[]),
        &mut state,
        &mut out,
        &mut actions,
    );

    let labels = accesskit_labels(&frame);
    let target = format!("#{instance} Snowy");
    assert!(
        labels.iter().any(|l| l == &target),
        "row must show the manifest `name`, not the humanized id; saw {labels:?}"
    );
    assert!(
        !labels.iter().any(|l| l.contains("Acme")),
        "row must never humanize a namespaced id; saw {labels:?}"
    );
}

#[test]
fn layer_reorder_announcement_uses_manifest_name() {
    let (mut ctrl, _tmp) = controller("announce");
    ctrl.register_manifest(named_manifest("acme-repo-snowy", "Snowy"));
    let snowy = ctrl.instantiate_layer("acme-repo-snowy").expect("snowy");
    ctrl.instantiate_layer("tint-color").expect("tint");
    let vm = ctrl.build_view_model(0);
    // Foreground-first: the newest layer sits on top — snowy (instantiated
    // first) is the bottom row, rail index 1.
    assert_eq!(vm.layers[1].instance_id, snowy);

    let ctx = Context::default();
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState {
        roving_index: Some(1),
        ..Default::default()
    };
    let row_id = Id::new(("layer_row", snowy));
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();

    ctx.memory_mut(|m| m.request_focus(row_id));
    run_frame(
        &ctx,
        320.0,
        key_event(Key::ArrowUp, alt(Modifiers::default())),
        |ui| {
            super::layer_stack::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &folded(0, &[]),
                &mut state,
                &mut out,
                &mut actions,
            );
        },
    );
    let announcement = state
        .last_announcement
        .clone()
        .expect("reorder must announce");
    assert!(
        announcement.contains("Snowy"),
        "announcement must carry the manifest name; got {announcement:?}"
    );
    assert!(
        !announcement.contains("Acme"),
        "announcement must not humanize the namespaced id; got {announcement:?}"
    );
}

#[test]
fn layer_drag_target_and_slot_layout_handle_equal_and_variable_heights() {
    use super::layer_stack::{compute_drag_target, compute_slot_layout, step_animated_y};

    // Equal heights: [60, 60, 60], gap = 4 -> centers at 30, 94, 158.
    let eq = [60.0, 60.0, 60.0];
    assert_eq!(compute_drag_target(&eq, 4.0, 0, 20.0), 0);
    assert_eq!(compute_drag_target(&eq, 4.0, 0, 90.0), 1);
    assert_eq!(compute_drag_target(&eq, 4.0, 0, 160.0), 2);
    assert_eq!(compute_drag_target(&eq, 4.0, 2, 10.0), 0);
    assert_eq!(compute_drag_target(&eq, 4.0, 2, 100.0), 1);

    let (tops_down, slot_down) = compute_slot_layout(&eq, 4.0, Some((0, 1)));
    assert_eq!(tops_down, vec![64.0, 0.0, 128.0]);
    assert_eq!(slot_down, Some(64.0));

    let (tops_end, slot_end) = compute_slot_layout(&eq, 4.0, Some((0, 2)));
    assert_eq!(tops_end, vec![128.0, 0.0, 64.0]);
    assert_eq!(slot_end, Some(128.0));

    let (tops_up, slot_up) = compute_slot_layout(&eq, 4.0, Some((2, 0)));
    assert_eq!(tops_up, vec![64.0, 128.0, 0.0]);
    assert_eq!(slot_up, Some(0.0));

    // Variable heights: [60, 100, 60], gap = 4, dragging row 0 (h=60).
    // Resting centers for row 0: k=0 -> 30, k=1 -> 134, k=2 -> 198.
    let var = [60.0, 100.0, 60.0];
    assert_eq!(compute_drag_target(&var, 4.0, 0, 75.0), 0);
    assert_eq!(compute_drag_target(&var, 4.0, 0, 90.0), 1);
    assert_eq!(compute_drag_target(&var, 4.0, 0, 175.0), 2);

    // Smooth step moves partway then snaps within epsilon.
    let (mid, moving) = step_animated_y(0.0, 100.0, 1.0 / 60.0);
    assert!(moving);
    assert!(
        mid > 0.0 && mid < 100.0,
        "expected intermediate y, got {mid}"
    );
    let (snapped, moving_end) = step_animated_y(99.7, 100.0, 1.0 / 60.0);
    assert!(!moving_end);
    assert_eq!(snapped, 100.0);
}

#[test]
fn layer_drag_animates_siblings_and_commits_exact_target_on_release() {
    let (mut ctrl, _tmp) = controller("drag-anim");
    let bottom = ctrl.instantiate_layer("tint-color").expect("bottom");
    let middle = ctrl.instantiate_layer("tint-color").expect("middle");
    let top = ctrl.instantiate_layer("tint-color").expect("top");
    let vm = ctrl.build_view_model(0);
    assert_eq!(
        vm.layers.iter().map(|r| r.instance_id).collect::<Vec<_>>(),
        vec![top, middle, bottom]
    );

    let ctx = Context::default();
    crate::frontend::egui::theme::install_fonts(&ctx);
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();

    let mut time = 0.0;
    let mut render_input = |events: Vec<egui::Event>,
                            state: &mut LayerStackState,
                            actions: &mut Vec<LayerStackAction>| {
        time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 600.0))),
            time: Some(time),
            predicted_dt: 1.0 / 60.0,
            events,
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            super::layer_stack::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &folded(0, &[]),
                state,
                &mut out,
                actions,
            );
        });
    };

    // Frame 1: populate row heights & rects.
    render_input(vec![], &mut state, &mut actions);
    let top_rect = state
        .last_row_rects
        .iter()
        .find(|(id, _)| *id == top)
        .expect("top rect")
        .1;
    let mid_rect_0 = state
        .last_row_rects
        .iter()
        .find(|(id, _)| *id == middle)
        .expect("mid rect")
        .1;
    let bot_rect_0 = state
        .last_row_rects
        .iter()
        .find(|(id, _)| *id == bottom)
        .expect("bot rect")
        .1;

    let grab = pos2(top_rect.left() + 10.0, top_rect.center().y);
    let drop_over_middle = pos2(grab.x, mid_rect_0.center().y + 6.0);

    // Press down on the top row's 6-dot handle.
    render_input(
        vec![
            egui::Event::PointerMoved(grab),
            egui::Event::PointerButton {
                pos: grab,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        &mut state,
        &mut actions,
    );
    assert_eq!(state.dragging.map(|(id, _)| id), Some(top));

    // Drag down onto middle row's slot; middle row must move smoothly upward
    // instead of teleporting straight to the top edge.
    render_input(
        vec![egui::Event::PointerMoved(drop_over_middle)],
        &mut state,
        &mut actions,
    );
    assert_eq!(state.dragging, Some((top, 1)));
    let top_rect_drag = state
        .last_row_rects
        .iter()
        .find(|(id, _)| *id == top)
        .expect("dragged top rect")
        .1;
    let mid_rect_drag = state
        .last_row_rects
        .iter()
        .find(|(id, _)| *id == middle)
        .expect("mid rect during drag")
        .1;
    assert!(
        top_rect_drag.top() > top_rect.top(),
        "dragged row must follow pointer down: before={} after={}",
        top_rect.top(),
        top_rect_drag.top()
    );
    assert!(
        mid_rect_drag.top() < mid_rect_0.top() && mid_rect_drag.top() > top_rect.top(),
        "middle sibling must animate partway up: start={} now={} target={}",
        mid_rect_0.top(),
        mid_rect_drag.top(),
        top_rect.top()
    );
    assert!(
        (state
            .last_row_rects
            .iter()
            .find(|(id, _)| *id == bottom)
            .expect("bot rect")
            .1
            .top()
            - bot_rect_0.top())
        .abs()
            < 0.5,
        "bottom row stays put when dragging top into slot 1"
    );

    // Release emits exactly one MoveLayer placing `top` at final rail index 1.
    render_input(
        vec![egui::Event::PointerButton {
            pos: drop_over_middle,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
        &mut state,
        &mut actions,
    );
    assert_eq!(state.dragging, None);
    assert_eq!(
        actions,
        vec![LayerStackAction::MoveLayer {
            instance_id: top,
            target: 1
        }]
    );
}

#[test]
fn layer_row_truncates_long_name_without_overlapping_menu() {
    let (mut ctrl, _tmp) = controller("trunc");
    // The id humanizes to the same long string, so the row is long-named
    // before AND after the manifest-name fix — the test pins truncation,
    // not name source.
    let long = "Falling Snow With Fake Depth And Swaying Gusts";
    let long_id = "falling-snow-with-fake-depth-and-swaying-gusts";
    ctrl.register_manifest(named_manifest(long_id, long));
    let instance = ctrl.instantiate_layer(long_id).expect("long-named layer");
    let vm = ctrl.build_view_model(0);

    let ctx = Context::default();
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    let frame = render_rail_frame(
        &ctx,
        &vm,
        &strings,
        &ctrl,
        &folded(0, &[]),
        &mut state,
        &mut out,
        &mut actions,
    );

    let title = title_node(&frame, instance).unwrap_or_else(|| {
        let labels = accesskit_labels(&frame);
        panic!("missing row title node; saw {labels:?}");
    });
    let menu = labeled_nodes(&frame, strings.get(StrKey::A11yLayerMenu))
        .first()
        .copied()
        .expect("menu button node");
    let tb = title.bounds().expect("title bounds");
    let mb = menu.bounds().expect("menu bounds");
    assert!(
        tb.x1 <= mb.x0 + 0.5,
        "truncated name must not overlap the ⋯ menu: title {tb:?}, menu {mb:?}"
    );
}

#[test]
fn layer_cost_badge_renders_on_second_line_right_aligned() {
    let (mut ctrl, _tmp) = controller("badge");
    ctrl.register_manifest(named_manifest("snowy", "Snowy"));
    let instance = ctrl.instantiate_layer("snowy").expect("snowy");
    let vm = ctrl.build_view_model(0);
    let folded = folded(0, &[(instance, 900_000)]);

    let ctx = Context::default();
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    let frame = render_rail_frame(
        &ctx,
        &vm,
        &strings,
        &ctrl,
        &folded,
        &mut state,
        &mut out,
        &mut actions,
    );

    let badge_text = strings.cost_badge(0.9, false);
    let badge = frame
        .platform_output
        .accesskit_update
        .as_ref()
        .and_then(|update| {
            update.nodes.iter().find_map(|(_, node)| {
                if node.label() == Some(badge_text.as_str())
                    || node.value() == Some(badge_text.as_str())
                {
                    Some(node)
                } else {
                    None
                }
            })
        })
        .expect("cost badge node");
    let title = title_node(&frame, instance).unwrap_or_else(|| {
        let labels = accesskit_labels(&frame);
        panic!("missing row title node; saw {labels:?}");
    });
    let menu = labeled_nodes(&frame, strings.get(StrKey::A11yLayerMenu))
        .first()
        .copied()
        .expect("menu button node");

    let bb = badge.bounds().expect("badge bounds");
    let tb = title.bounds().expect("title bounds");
    let mb = menu.bounds().expect("menu bounds");
    assert!(
        bb.y0 >= tb.y1 - 0.5,
        "cost badge must render below the name line: badge {bb:?}, title {tb:?}"
    );
    assert!(
        bb.x1 >= mb.x1 - 8.0 && bb.x1 <= mb.x1 + 0.5,
        "cost badge must sit right-aligned under the ⋯ menu: badge {bb:?}, menu {mb:?}"
    );
}

#[test]
fn layer_row_names_left_align_to_the_same_edge() {
    let (mut ctrl, _tmp) = controller("align");
    ctrl.register_manifest(named_manifest("snowy", "Snowy"));
    ctrl.register_manifest(named_manifest(
        "falling-snow-with-fake-depth-and-swaying-gusts",
        "Falling Snow With Fake Depth And Swaying Gusts",
    ));
    let short = ctrl.instantiate_layer("snowy").expect("short layer");
    let long = ctrl
        .instantiate_layer("falling-snow-with-fake-depth-and-swaying-gusts")
        .expect("long layer");
    let vm = ctrl.build_view_model(0);

    let ctx = Context::default();
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    let frame = render_rail_frame(
        &ctx,
        &vm,
        &strings,
        &ctrl,
        &folded(0, &[]),
        &mut state,
        &mut out,
        &mut actions,
    );

    let short_title = title_node(&frame, short).expect("short title node");
    let long_title = title_node(&frame, long).expect("long title node");
    let sb = short_title.bounds().expect("short bounds");
    let lb = long_title.bounds().expect("long bounds");
    assert!(
        (sb.x0 - lb.x0).abs() <= 0.5,
        "short and long names must start at the same left edge (never centered \
         in their slot): short {sb:?}, long {lb:?}"
    );
    assert!(
        (sb.x1 - sb.x0) < (lb.x1 - lb.x0) - 1.0,
        "a short name's rect must hug its text, not be stretched across the \
         whole slot (centered/justified layouts do that): short {sb:?}, long {lb:?}"
    );
}

#[test]
fn rail_icon_resolves_listing_icon_and_caches_texture() {
    let png = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join("image-sticker.gcplug/assets/badge.png");
    assert!(png.exists(), "bundled icon fixture must exist");

    let mut vm = UiViewModel::default();
    vm.plugin_manager.installed_listings.push(listing_with_icon(
        "snowy",
        Some(PluginIconRef::LocalFile(png)),
    ));

    let listing = super::layer_stack::rail_listing(&vm, "snowy").expect("listing lookup");
    let ctx = Context::default();
    let mut cache = HashMap::new();
    let tex = super::modals::resolve_plugin_icon(&mut cache, &ctx, listing)
        .expect("local icon must decode");
    let tex2 = super::modals::resolve_plugin_icon(&mut cache, &ctx, listing)
        .expect("cached icon must resolve");
    assert_eq!(tex.id(), tex2.id(), "second resolve must hit the cache");

    assert!(super::layer_stack::rail_listing(&vm, "nope").is_none());
    let no_icon = listing_with_icon("bare", None);
    assert!(
        super::modals::resolve_plugin_icon(&mut cache, &ctx, &no_icon).is_none(),
        "plugins without an icon resolve to no texture"
    );
}

#[test]
fn monogram_takes_first_chars_of_first_two_words() {
    assert_eq!(
        super::modals::monogram_for_name("Virtual Background").as_deref(),
        Some("VB")
    );
    assert_eq!(
        super::modals::monogram_for_name("Super Rentina Virtual Pet Friend").as_deref(),
        Some("SR")
    );
    assert_eq!(
        super::modals::monogram_for_name("Snowy").as_deref(),
        Some("S")
    );
    assert_eq!(
        super::modals::monogram_for_name("  spaced out   ").as_deref(),
        Some("SO")
    );
    assert!(super::modals::monogram_for_name("").is_none());
}

/// Rail row for a plugin with no icon paints a grey monogram on a white
/// square, using the plugin's display name (`plugin_display_name`: manifest
/// name, humanized id last). The row label keeps the full display name.
#[test]
fn layer_row_no_icon_falls_back_to_monogram() {
    let (mut ctrl, _tmp) = controller("monogram");
    let instance = ctrl.instantiate_layer("tint-color").expect("tint layer");
    let vm = ctrl.build_view_model(0);

    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    let frame = render_rail_frame(
        &ctx,
        &vm,
        &strings,
        &ctrl,
        &folded(0, &[]),
        &mut state,
        &mut out,
        &mut actions,
    );

    let labels = accesskit_labels(&frame);
    assert!(
        labels
            .iter()
            .any(|l| l == &format!("#{instance} Tint Color")),
        "row label must keep the full display name; saw {labels:?}"
    );
    assert!(
        painted_text_colors(&frame).iter().any(|(t, c)| t == "TC"
            && *c == crate::frontend::egui::theme::palette_for(&ctx).text_secondary),
        "icon-less plugin must fall back to a muted monogram of the display \
         name (\"Tint Color\" → TC); painted {:#?}",
        painted_text_colors(&frame)
    );
    assert!(
        painted_rect_fills(&frame)
            .contains(&crate::frontend::egui::theme::palette_for(&ctx).bg_sunken),
        "the monogram square must use the sunken chip fill; fills {:#?}",
        painted_rect_fills(&frame)
    );
}

/// The monogram follows the plugin's display name (`plugin_display_name`:
/// manifest name, humanized id last) — not the per-row rename label —
/// matching the Plugin Manager list fallback.
#[test]
fn layer_row_monogram_follows_plugin_display_name() {
    let (mut ctrl, _tmp) = controller("monogram-rename");
    ctrl.register_manifest(named_manifest("acme-repo-snowy", "Snowy"));
    let instance = ctrl.instantiate_layer("acme-repo-snowy").expect("snowy");
    assert!(ctrl.rename_layer(instance, "Blue Frost"));
    let vm = ctrl.build_view_model(0);

    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out: Vec<UiCommand> = Vec::new();
    let mut actions: Vec<LayerStackAction> = Vec::new();
    let frame = render_rail_frame(
        &ctx,
        &vm,
        &strings,
        &ctrl,
        &folded(0, &[]),
        &mut state,
        &mut out,
        &mut actions,
    );

    let painted = painted_text_colors(&frame);
    assert!(
        painted.iter().any(|(t, _)| t == "S"),
        "monogram must come from the manifest display name (\"Snowy\" → S); \
         saw {painted:?}"
    );
    assert!(
        !painted.iter().any(|(t, _)| t == "BF"),
        "the row rename label must not drive the monogram; saw {painted:?}"
    );
}

// ---------------------------------------------------------------------------
// M7 Tier-2 Interactive Plugins (ui-ux §2–§5)
// ---------------------------------------------------------------------------

fn interactive_manifest(id: &str, name: &str) -> PluginManifest {
    PluginManifest {
        id: id.to_owned(),
        version: "1.0.0".to_owned(),
        api_version: greencam_core::HOST_API_VERSION,
        kind: Some(LayerKind::Interactive),
        requires: vec!["matting".to_owned()],
        shaders: Vec::new(),
        params: Vec::new(),
        assets: Vec::new(),
        wasm: Some("plugin.wasm".to_owned()),
        limits: None,
        name: Some(name.to_owned()),
        publisher: None,
        description: None,
        released_at: None,
        icon: None,
        homepage: None,
        trusted: true,
    }
}

fn node_center(
    frame: &egui::FullOutput,
    pred: impl Fn(&egui::accesskit::Node) -> bool,
) -> egui::Pos2 {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .and_then(|update| {
            update.nodes.iter().find_map(|(_, node)| {
                if pred(node) {
                    node.bounds()
                        .map(|b| pos2(((b.x0 + b.x1) * 0.5) as f32, ((b.y0 + b.y1) * 0.5) as f32))
                } else {
                    None
                }
            })
        })
        .expect("matching AccessKit node with bounds")
}

fn click_pos(pos: egui::Pos2, pressed: bool, width: f32) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 900.0))),
        events: vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::default(),
            },
        ],
        ..RawInput::default()
    }
}

#[test]
fn layer_stack_tier2_idle_badge_and_trapped_reset_command() {
    let (mut ctrl, _tmp) = controller("tier2-rail");
    ctrl.register_manifest(interactive_manifest("golden-aura", "Golden Aura"));
    let _id = ctrl.instantiate_layer("golden-aura").expect("golden-aura");
    let mut vm = (*ctrl.build_view_model(1)).clone();
    vm.layers[0].is_idle_zero_gpu = true;

    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = LayerStackState::default();
    let mut out = Vec::new();
    let mut actions = Vec::new();
    let folded = folded(0, &[]);

    let idle_frame = render_rail_frame(
        &ctx,
        &vm,
        &strings,
        &ctrl,
        &folded,
        &mut state,
        &mut out,
        &mut actions,
    );
    let expected_idle = strings.get(StrKey::Tier2IdleZeroGpu);
    let idle_labels = accesskit_labels(&idle_frame);
    assert!(
        idle_labels.iter().any(|l| l == expected_idle),
        "expected Tier-2 idle badge {expected_idle:?}; saw {idle_labels:?}"
    );

    // Flip to trapped and click the pill button -> emits ResetTrappedPlugin.
    vm.layers[0].is_idle_zero_gpu = false;
    vm.layers[0].is_trapped = true;
    vm.layers[0].last_trap_reason = Some("fuel limit exceeded".to_owned());
    let trapped_frame = render_rail_frame(
        &ctx,
        &vm,
        &strings,
        &ctrl,
        &folded,
        &mut state,
        &mut out,
        &mut actions,
    );
    let trapped_text = strings.get(StrKey::Tier2TrappedClickReset);
    let pill_center = node_center(&trapped_frame, |n| {
        n.label() == Some(trapped_text) || n.value() == Some(trapped_text)
    });

    out.clear();
    let _ = ctx.run_ui(click_pos(pill_center, true, 320.0), |ui| {
        super::layer_stack::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &folded,
            &mut state,
            &mut out,
            &mut actions,
        );
    });
    let _ = ctx.run_ui(click_pos(pill_center, false, 320.0), |ui| {
        super::layer_stack::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &folded,
            &mut state,
            &mut out,
            &mut actions,
        );
    });
    assert!(
        out.iter()
            .any(|cmd| matches!(cmd, UiCommand::ResetTrappedPlugin(id) if id == "golden-aura")),
        "clicking trapped pill must emit ResetTrappedPlugin; got {out:?}"
    );
}

#[test]
fn inspector_interactive_blend_mode_is_read_only() {
    let (mut ctrl, _tmp) = controller("tier2-blend");
    ctrl.register_manifest(interactive_manifest("golden-aura", "Golden Aura"));
    let _id = ctrl.instantiate_layer("golden-aura").expect("golden-aura");
    let mut vm = (*ctrl.build_view_model(1)).clone();
    vm.layers[0].blend = greencam_core::BlendMode::Additive;

    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = InspectorState::default();
    let mut out = Vec::new();
    let mut actions = Vec::new();

    let render_once = |input: RawInput,
                       state: &mut InspectorState,
                       out: &mut Vec<UiCommand>,
                       actions: &mut Vec<InspectorAction>| {
        ctx.run_ui(input, |ui| {
            super::inspector::render(ui, &vm, &strings, &ctrl, state, out, actions);
        })
    };

    let base = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 900.0))),
        ..Default::default()
    };
    let frame1 = render_once(base.clone(), &mut state, &mut out, &mut actions);
    let adv_label = strings.get(StrKey::AdvancedDisclosure);
    let adv_center = node_center(&frame1, |n| {
        n.label()
            .or(n.value())
            .is_some_and(|l| l.contains(adv_label))
    });

    // Expand Advanced disclosure.
    let _ = render_once(
        click_pos(adv_center, true, 320.0),
        &mut state,
        &mut out,
        &mut actions,
    );
    let frame_open = render_once(
        click_pos(adv_center, false, 320.0),
        &mut state,
        &mut out,
        &mut actions,
    );
    let labels = accesskit_labels(&frame_open);
    let expected = format!(
        "{} ({})",
        strings.get(StrKey::BlendAdditive),
        strings.get(StrKey::BlendFixedByShader)
    );
    assert!(
        labels.iter().any(|l| l == &expected),
        "interactive layer must display read-only blend label {expected:?}; saw {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|l| l == strings.get(StrKey::BlendSrcOver)),
        "interactive layer must not render SrcOver radio button; saw {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|l| l == strings.get(StrKey::BlendReplace)),
        "interactive layer must not render Replace radio button; saw {labels:?}"
    );
}

#[test]
fn inspector_trapped_banner_emits_reset_command() {
    use greencam_plugin::state::{PluginDiagnostics, PluginState};

    let (mut ctrl, _tmp) = controller("tier2-banner");
    ctrl.register_manifest(interactive_manifest("golden-aura", "Golden Aura"));
    let _id = ctrl.instantiate_layer("golden-aura").expect("golden-aura");
    let mut vm = (*ctrl.build_view_model(1)).clone();
    vm.layers[0].is_trapped = true;
    vm.layers[0].last_trap_reason = Some("fuel limit exceeded".to_owned());
    vm.diagnostics.plugin_diagnostics.push(PluginDiagnostics {
        plugin_id: "golden-aura".to_owned(),
        state: PluginState::Trapped,
        tier: PluginTier::Tier2Wasm,
        trusted: true,
        trapped_count: 3,
        uniform_overrun_count: 0,
        last_trap_reason: Some("fuel limit exceeded".to_owned()),
    });

    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let mut state = InspectorState::default();
    let mut out = Vec::new();
    let mut actions = Vec::new();

    let base = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 900.0))),
        ..Default::default()
    };
    let frame = ctx.run_ui(base, |ui| {
        super::inspector::render(ui, &vm, &strings, &ctrl, &mut state, &mut out, &mut actions);
    });
    let labels = accesskit_labels(&frame);
    assert!(
        labels
            .iter()
            .any(|l| l == strings.get(StrKey::PluginTrappedBannerTitle)),
        "missing trapped banner title; saw {labels:?}"
    );
    assert!(
        labels.iter().any(|l| l == "fuel limit exceeded"),
        "missing last_trap_reason; saw {labels:?}"
    );
    let expected_traps = format!("{}: 3", strings.get(StrKey::PluginDiagTraps));
    assert!(
        labels.iter().any(|l| l == &expected_traps),
        "missing trap count {expected_traps:?}; saw {labels:?}"
    );

    let reset_a11y = format!(
        "{} Golden Aura",
        strings.get(StrKey::PluginResetAndReenable)
    );
    let btn_center = node_center(&frame, |n| n.label() == Some(reset_a11y.as_str()));
    let _ = ctx.run_ui(click_pos(btn_center, true, 320.0), |ui| {
        super::inspector::render(ui, &vm, &strings, &ctrl, &mut state, &mut out, &mut actions);
    });
    let _ = ctx.run_ui(click_pos(btn_center, false, 320.0), |ui| {
        super::inspector::render(ui, &vm, &strings, &ctrl, &mut state, &mut out, &mut actions);
    });
    assert!(
        out.iter()
            .any(|cmd| matches!(cmd, UiCommand::ResetTrappedPlugin(id) if id == "golden-aura")),
        "clicking Inspector Reset & Re-enable must emit ResetTrappedPlugin; got {out:?}"
    );
}

#[test]
fn diagnostics_plugins_tab_renders_tier2_and_emits_reset_command() {
    use greencam_plugin::state::{PluginDiagnostics, PluginState};

    let (mut ctrl, _tmp) = controller("tier2-diag");
    ctrl.register_manifest(interactive_manifest("golden-aura", "Golden Aura"));
    ctrl.register_manifest(interactive_manifest("soap-bubble-play", "Soap Bubble Play"));
    let _aura = ctrl.instantiate_layer("golden-aura").expect("golden-aura");
    let _bubbles = ctrl
        .instantiate_layer("soap-bubble-play")
        .expect("soap-bubble-play");
    let mut prefs = ctrl.prefs().clone();
    prefs.diagnostics_open = true;
    ctrl.apply_device_prefs(prefs).expect("persist prefs");

    let mut vm = (*ctrl.build_view_model(1)).clone();
    if let Some(row) = vm
        .layers
        .iter_mut()
        .find(|r| r.plugin_id == "soap-bubble-play")
    {
        row.is_idle_zero_gpu = true;
    }
    vm.diagnostics.plugin_diagnostics = vec![
        PluginDiagnostics {
            plugin_id: "golden-aura".to_owned(),
            state: PluginState::Trapped,
            tier: PluginTier::Tier2Wasm,
            trusted: true,
            trapped_count: 2,
            uniform_overrun_count: 1,
            last_trap_reason: Some("uniform_len exceeds 65,536 B".to_owned()),
        },
        PluginDiagnostics {
            plugin_id: "soap-bubble-play".to_owned(),
            state: PluginState::Enabled,
            tier: PluginTier::Tier2Wasm,
            trusted: true,
            trapped_count: 0,
            uniform_overrun_count: 0,
            last_trap_reason: None,
        },
    ];

    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let folded = folded(5_000_000, &[]);
    let data = DiagnosticsBarData::default();
    let mut state = DiagnosticsPanelState {
        tab: DiagTab::Plugins,
        ..Default::default()
    };
    let mut out = Vec::new();
    let mut actions = Vec::new();

    let base = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 900.0))),
        ..Default::default()
    };
    let frame = ctx.run_ui(base, |ui| {
        super::diagnostics::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &[],
            &folded,
            &data,
            &mut state,
            &mut out,
            &mut actions,
        );
    });
    let labels = accesskit_labels(&frame);
    assert!(
        labels
            .iter()
            .any(|l| l == strings.get(StrKey::PluginTier2Wasm)),
        "missing Tier 2 Wasm label; saw {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|l| l == strings.get(StrKey::Tier2IdleZeroGpu)),
        "missing Idle (0 ms GPU) status; saw {labels:?}"
    );
    assert!(
        labels.iter().any(|l| l == "uniform_len exceeds 65,536 B"),
        "missing last_trap_reason; saw {labels:?}"
    );
    let expected_counters = format!(
        "{}: 2 · {}: 1",
        strings.get(StrKey::PluginDiagTraps),
        strings.get(StrKey::PluginDiagOverruns)
    );
    assert!(
        labels.iter().any(|l| l == &expected_counters),
        "missing counters {expected_counters:?}; saw {labels:?}"
    );

    let reset_a11y = format!(
        "{} Golden Aura",
        strings.get(StrKey::PluginResetAndReenable)
    );
    let btn_center = node_center(&frame, |n| n.label() == Some(reset_a11y.as_str()));
    let _ = ctx.run_ui(click_pos(btn_center, true, 1280.0), |ui| {
        super::diagnostics::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &[],
            &folded,
            &data,
            &mut state,
            &mut out,
            &mut actions,
        );
    });
    let _ = ctx.run_ui(click_pos(btn_center, false, 1280.0), |ui| {
        super::diagnostics::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &[],
            &folded,
            &data,
            &mut state,
            &mut out,
            &mut actions,
        );
    });
    assert!(
        out.iter()
            .any(|cmd| matches!(cmd, UiCommand::ResetTrappedPlugin(id) if id == "golden-aura")),
        "clicking Diagnostics Reset & Re-enable must emit ResetTrappedPlugin; got {out:?}"
    );
}

#[test]
fn diagnostics_plugins_tab_install_deps_button_emits_launch_system_setup() {
    let (mut ctrl, _tmp) = controller("diag-install-deps");
    let mut prefs = ctrl.prefs().clone();
    prefs.diagnostics_open = true;
    ctrl.apply_device_prefs(prefs).expect("persist prefs");

    let vm = ctrl.build_view_model(1);
    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let folded = folded(5_000_000, &[]);
    let data = DiagnosticsBarData::default();
    let mut state = DiagnosticsPanelState {
        tab: DiagTab::Plugins,
        ..Default::default()
    };
    let mut out = Vec::new();
    let mut actions = Vec::new();

    let base = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 900.0))),
        ..Default::default()
    };
    let frame = ctx.run_ui(base, |ui| {
        super::diagnostics::render(
            ui,
            &vm,
            &strings,
            &ctrl,
            &[],
            &folded,
            &data,
            &mut state,
            &mut out,
            &mut actions,
        );
    });
    let labels = accesskit_labels(&frame);
    let deps_label = strings.get(StrKey::ActionInstallSystemDeps);
    assert!(
        labels
            .iter()
            .any(|l| l == strings.get(StrKey::PluginActionManage)),
        "missing Manage Plugins button; saw {labels:?}"
    );
    assert!(
        labels.iter().any(|l| l == deps_label),
        "missing Install System Dependencies button; saw {labels:?}"
    );

    let btn_center = node_center(&frame, |n| n.label() == Some(deps_label));
    for pressed in [true, false] {
        let _ = ctx.run_ui(click_pos(btn_center, pressed, 1280.0), |ui| {
            super::diagnostics::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &[],
                &folded,
                &data,
                &mut state,
                &mut out,
                &mut actions,
            );
        });
    }
    assert!(
        out.iter()
            .any(|cmd| matches!(cmd, UiCommand::LaunchSystemSetup)),
        "clicking Install System Dependencies next to Manage Plugins must emit LaunchSystemSetup; got {out:?}"
    );
    let effects = ctrl.apply(UiCommand::LaunchSystemSetup);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, crate::app::AppEffect::LaunchVcamSetupHelper)),
        "LaunchSystemSetup must emit LaunchVcamSetupHelper; got {effects:?}"
    );
}

#[test]
fn diagnostics_log_view_enable_filter_collect_clear_and_disable() {
    use greencam_core::{LogChannel, LogLevel};

    static LOG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    greencam_core::logging::set_enabled(false);
    greencam_core::logging::set_level_enabled(LogLevel::Error, true);
    greencam_core::logging::set_level_enabled(LogLevel::Info, true);
    greencam_core::logging::set_level_enabled(LogLevel::Debug, false);
    for ch in [
        LogChannel::Ai,
        LogChannel::Gpu,
        LogChannel::Io,
        LogChannel::Plugin,
        LogChannel::Ui,
    ] {
        greencam_core::logging::set_channel_enabled(ch, true);
    }
    greencam_core::logging::set_channel_enabled(LogChannel::Ort, false);

    let (mut ctrl, _tmp) = controller("diag-log-view");
    let mut prefs = ctrl.prefs().clone();
    prefs.diagnostics_open = true;
    ctrl.apply_device_prefs(prefs).expect("persist prefs");
    let vm = ctrl.build_view_model(1);

    let ctx = Context::default();
    crate::frontend::egui::theme::apply(&ctx);
    ctx.enable_accesskit();
    let strings = StringTable::new();
    let folded = folded(5_000_000, &[]);
    let data = DiagnosticsBarData::default();
    let mut state = DiagnosticsPanelState::default();
    let mut out = Vec::new();
    let mut actions = Vec::new();

    // Disabled by default: emits zero collected entries and shows disabled hint.
    greencam_core::gc_error!(LogChannel::Ai, "ignored-while-disabled");
    assert!(greencam_core::logging::snapshot_entries().1.is_empty());

    let render_once = |input: RawInput,
                       state: &mut DiagnosticsPanelState,
                       out: &mut Vec<UiCommand>,
                       actions: &mut Vec<DiagnosticsAction>| {
        ctx.run_ui(input, |ui| {
            super::diagnostics::render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &[],
                &folded,
                &data,
                state,
                out,
                actions,
            );
        })
    };

    let base = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 900.0))),
        ..Default::default()
    };
    let frame = render_once(base.clone(), &mut state, &mut out, &mut actions);
    let labels = accesskit_labels(&frame);
    assert!(
        labels
            .iter()
            .any(|l| l == strings.get(StrKey::DiagLogsDisabledHint)),
        "expected disabled hint when logging is off; saw {labels:?}"
    );
    assert_eq!(super::diagnostics::drawer_height(false), DRAWER_HEIGHT);
    assert!(super::diagnostics::drawer_height(true) > DRAWER_HEIGHT);

    // Click Enable -> emits SetLogEnabled { enabled: true }.
    let enable_pos = node_center(&frame, |n| {
        n.label() == Some(strings.get(StrKey::DiagLogsEnable))
    });
    for pressed in [true, false] {
        let _ = render_once(
            click_pos(enable_pos, pressed, 1600.0),
            &mut state,
            &mut out,
            &mut actions,
        );
    }
    assert!(
        actions.contains(&DiagnosticsAction::SetLogEnabled { enabled: true }),
        "expected SetLogEnabled(true); got {actions:?}"
    );
    greencam_core::logging::set_enabled(true);
    actions.clear();

    // Emit across levels and channels: only enabled (Info/Error, non-ORT) are collected.
    greencam_core::gc_info!(LogChannel::Ai, "ai-info-visible");
    greencam_core::gc_debug!(LogChannel::Ai, "ai-debug-filtered");
    greencam_core::gc_error!(LogChannel::Ort, "ort-error-filtered");

    let frame = render_once(base.clone(), &mut state, &mut out, &mut actions);
    assert!(state.cached_log_text.contains("ai-info-visible"));
    assert!(!state.cached_log_text.contains("ai-debug-filtered"));
    assert!(!state.cached_log_text.contains("ort-error-filtered"));

    // Toggle Debug and ORT on via UI clicks.
    let debug_pos = node_center(&frame, |n| {
        n.label() == Some(strings.get(StrKey::DiagLogsLevelDebug))
    });
    for pressed in [true, false] {
        let _ = render_once(
            click_pos(debug_pos, pressed, 1600.0),
            &mut state,
            &mut out,
            &mut actions,
        );
    }
    assert!(actions.contains(&DiagnosticsAction::SetLogLevel {
        level: LogLevel::Debug,
        enabled: true
    }));
    greencam_core::logging::set_level_enabled(LogLevel::Debug, true);
    actions.clear();

    let ort_pos = node_center(&frame, |n| {
        n.label() == Some(strings.get(StrKey::DiagLogsChannelOrt))
    });
    for pressed in [true, false] {
        let _ = render_once(
            click_pos(ort_pos, pressed, 1600.0),
            &mut state,
            &mut out,
            &mut actions,
        );
    }
    assert!(actions.contains(&DiagnosticsAction::SetLogChannel {
        channel: LogChannel::Ort,
        enabled: true
    }));
    greencam_core::logging::set_channel_enabled(LogChannel::Ort, true);
    actions.clear();

    greencam_core::gc_debug!(LogChannel::Ort, "ort-debug-visible");
    let frame = render_once(base.clone(), &mut state, &mut out, &mut actions);
    assert!(state.cached_log_text.contains("ort-debug-visible"));

    // Click Clear -> emits ClearLogs and empties cached text.
    let clear_pos = node_center(&frame, |n| {
        n.label() == Some(strings.get(StrKey::DiagLogsClear))
    });
    for pressed in [true, false] {
        let _ = render_once(
            click_pos(clear_pos, pressed, 1600.0),
            &mut state,
            &mut out,
            &mut actions,
        );
    }
    assert!(actions.contains(&DiagnosticsAction::ClearLogs));
    greencam_core::logging::clear();
    actions.clear();
    let frame = render_once(base.clone(), &mut state, &mut out, &mut actions);
    assert!(state.cached_log_text.is_empty());

    // Click Disable -> emits SetLogEnabled(false), clears buffer, stops collecting.
    let disable_pos = node_center(&frame, |n| {
        n.label() == Some(strings.get(StrKey::DiagLogsDisable))
    });
    for pressed in [true, false] {
        let _ = render_once(
            click_pos(disable_pos, pressed, 1600.0),
            &mut state,
            &mut out,
            &mut actions,
        );
    }
    assert!(actions.contains(&DiagnosticsAction::SetLogEnabled { enabled: false }));
    greencam_core::logging::set_enabled(false);
    greencam_core::logging::set_level_enabled(LogLevel::Debug, false);
    greencam_core::logging::set_channel_enabled(LogChannel::Ort, false);

    greencam_core::gc_error!(LogChannel::Ui, "ignored-after-disable");
    let _ = render_once(base, &mut state, &mut out, &mut actions);
    assert!(state.cached_log_text.is_empty());
    assert!(greencam_core::logging::snapshot_entries().1.is_empty());
}

#[test]
fn diagnostics_bar_places_help_button_before_capture_summary() {
    let strings = StringTable::new();
    let folded = folded(5_000_000, &[]);
    let data = DiagnosticsBarData {
        capture_summary: Some("1080p60 MJPG".to_owned()),
        ..Default::default()
    };

    for drawer_open in [false, true] {
        let tag = if drawer_open {
            "diag-help-open"
        } else {
            "diag-help-closed"
        };
        let (mut ctrl, _tmp) = controller(tag);
        let mut prefs = ctrl.prefs().clone();
        prefs.diagnostics_open = drawer_open;
        ctrl.apply_device_prefs(prefs).expect("persist prefs");
        let vm = ctrl.build_view_model(1);
        let ctx = Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        ctx.enable_accesskit();
        let mut state = DiagnosticsPanelState::default();
        let mut out = Vec::new();
        let mut actions = Vec::new();

        let frame = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 900.0))),
                ..Default::default()
            },
            |ui| {
                super::diagnostics::render(
                    ui,
                    &vm,
                    &strings,
                    &ctrl,
                    &[],
                    &folded,
                    &data,
                    &mut state,
                    &mut out,
                    &mut actions,
                );
            },
        );

        let help_label = strings.get(StrKey::HelpButtonLabel);
        let labels = accesskit_labels(&frame);
        assert!(
            labels.iter().any(|l| l == help_label),
            "drawer_open={drawer_open}: missing {help_label:?}; saw {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l == "1080p60 MJPG"),
            "drawer_open={drawer_open}: missing capture summary; saw {labels:?}"
        );
        let help_pos = node_center(&frame, |n| n.label().or(n.value()) == Some(help_label));
        let summary_pos = node_center(&frame, |n| n.label().or(n.value()) == Some("1080p60 MJPG"));
        assert!(
            help_pos.x < summary_pos.x,
            "drawer_open={drawer_open}: expected ? Help ({help_pos:?}) left of capture summary ({summary_pos:?})"
        );
        assert!(
            (help_pos.y - summary_pos.y).abs() <= BAR_HEIGHT * 0.5,
            "drawer_open={drawer_open}: expected ? Help ({help_pos:?}) on the same row as capture summary ({summary_pos:?})"
        );
    }
}
