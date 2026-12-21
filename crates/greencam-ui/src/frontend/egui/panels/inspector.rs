//! Dynamic Inspector Rail panel (M5 plan Task 10, `ui-ux.md` §4.5).
//!
//! Pure presentation: reads [`UiViewModel::inspector`] ([`WidgetSpec`]s from
//! Task 6) + [`StringTable`] + [`AppController`] read accessors, appends
//! [`UiCommand`]s, and emits panel-local [`InspectorAction`]s for operations
//! the frozen `UiCommand` set cannot express (Task 11 shell dispatches them
//! to `AppController` mutators). Zero inline user-facing string literals;
//! zero pipeline or `std::fs` calls.
//!
//! Sections: `Layer` common controls (Enabled / opacity / M5-disabled scope
//! segments / Advanced ▸ scale + blend) → `<Plugin>` manifest params (all
//! six kinds) → `MatteEdge` (PersonCutout kind only, zero `plugin_id`
//! hardcoding via `LayerKind`) → global Model/Mask-Quality view when no
//! layer is selected.

use egui::{
    pos2, vec2,
    widgets::color_picker::{color_edit_button_srgba, Alpha},
    Color32, DragValue, Rect, Sense, Slider, Stroke, StrokeKind, Ui,
};

use greencam_core::{BlendMode, LayerKind, LayerScope, ParamValue, PassScale};
use greencam_plugin::manifest::{ParamDescriptor, PluginManifest};

use crate::app::command::UiCommand;
use crate::app::controller::AppController;
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::persistence::DeviceViewPrefs;
use crate::app::view_model::{UiViewModel, WidgetSpec};
use crate::frontend::egui::theme;

/// Inspector operations the frozen `UiCommand` set cannot express. The
/// shell (Task 11) dispatches these to `AppController` mutators; panel code
/// never calls mutators itself (pure-presentation rule).
#[derive(Clone, Debug)]
pub enum InspectorAction {
    /// Toggle enabled state of a layer (controller `set_layer_enabled`).
    SetLayerEnabled { instance_id: u64, enabled: bool },
    /// Set layer opacity 0..=1 (controller `set_layer_opacity`).
    SetLayerOpacity { instance_id: u64, opacity: f32 },
    /// Set mask scope (controller `set_mask_scope`).
    SetMaskScope { instance_id: u64, scope: LayerScope },
    /// Set render scale (controller `set_pass_scale`).
    SetPassScale { instance_id: u64, scale: PassScale },
    /// Set blend mode (controller `set_blend_mode`).
    SetBlendMode { instance_id: u64, blend: BlendMode },
    /// Set the shared cutout edge (controller `set_matte_edge`).
    SetMatteEdge { feather_px: u32, threshold: f32 },
    /// Persist changed device prefs (controller `apply_device_prefs`).
    ApplyDevicePrefs(DeviceViewPrefs),
    /// Open the native RVM weights folder picker (shell `rfd` handler for
    /// `AppEffect::OpenRvmDirPicker`).
    ChooseRvmFolder,
}

/// Persistent UI state for the Inspector rail (owned by the Task 11 shell).
///
/// Finding 40: the per-layer `Layer`-section values (opacity / scope / scale
/// / blend) and the shared MatteEdge values are NO LONGER kept panel-local —
/// they are projected into [`UiViewModel::layers`] (`LayerRowView`) and
/// [`AppController::matte_edge`], so Load / Undo / Redo are always reflected
/// and no stale controls can survive a state change. This struct remains the
/// shell-owned state anchor for the rail.
#[derive(Clone, Debug, Default)]
pub struct InspectorState {}

/// Render the Inspector rail content into `ui` (`ui-ux` §4.5): the `Layer`
/// section + manifest params for the selected layer, or the global
/// Model/Mask-Quality view when nothing is selected.
///
/// `_state`: the shell-owned [`InspectorState`] is kept in the signature for
/// the rail's state anchor, but finding 40 moved every rendered value into
/// the [`UiViewModel`] / [`AppController`], so nothing panel-local is read
/// or written any more.
pub fn render(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    _state: &mut InspectorState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<InspectorAction>,
) {
    ui.vertical(|ui| {
        // UX-05: 4 px control gaps on the 4 px scale (egui's 3 px default
        // packed the labels/controls against the preview); section breaks
        // carry the extra space (hairlines + the SM markers below).
        ui.spacing_mut().item_spacing.y = theme::spacing::XS;
        match ctrl.selected_layer() {
            Some(instance_id) => {
                layer_section(ui, vm, strings, ctrl, instance_id, out, actions);
            }
            None => global_view(ui, strings, ctrl, out, actions),
        }
    });
}

/// Header + Section 1 (`Layer` common controls) + Section 2 (manifest
/// params) + the `MatteEdge` section (PersonCutout kind only).
fn layer_section(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    instance_id: u64,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<InspectorAction>,
) {
    let Some(row) = vm.layers.iter().find(|r| r.instance_id == instance_id) else {
        return;
    };
    let manifest = ctrl.manifest(&row.plugin_id);
    let name = super::layer_stack::humanize(&row.plugin_id);

    // Header: stable `#N` badge + humanized name + version + trust pill.
    ui.horizontal(|ui| {
        ui.strong(format!("#{instance_id} {name}"));
        if let Some(manifest) = manifest {
            ui.weak(manifest.version.as_str());
            let badge = if manifest.trusted {
                strings.get(StrKey::BadgeBundled)
            } else {
                strings.get(StrKey::BadgeUnverified)
            };
            let badge_resp = ui.colored_label(
                if manifest.trusted {
                    theme::ACCENT_SIGNAL_TEXT
                } else {
                    theme::TEXT_MUTED
                },
                badge,
            );
            if !manifest.trusted {
                badge_resp.on_hover_text(strings.get(StrKey::BadgeUnverifiedTooltip));
            }
        }
    });
    ui.separator();

    // --- Section 1: Layer common controls ---
    ui.strong(strings.get(StrKey::SectionLayer));

    // Enabled switch.
    let mut enabled = row.enabled;
    if ui
        .checkbox(&mut enabled, strings.get(StrKey::ControlEnabled))
        .changed()
    {
        actions.push(InspectorAction::SetLayerEnabled {
            instance_id,
            enabled,
        });
    }

    // Layer opacity slider (0–100%): finding 40 — the slider renders the
    // VM's REAL value (`LayerRowView::opacity`), so Load / Undo / Redo are
    // reflected immediately; `SetLayerOpacity` commits at interaction
    // boundaries.
    let mut opacity = row.opacity;
    let opacity_resp =
        ui.add(Slider::new(&mut opacity, 0.0..=1.0).text(strings.get(StrKey::ControlLayerOpacity)));
    // Finding 21: the command fires only at interaction boundaries — a
    // release always commits (even when the release frame itself is a
    // no-op), and non-drag changes (keyboard, click) emit at once. One undo
    // entry per drag instead of one per frame.
    if emits_at_boundary(
        opacity_resp.drag_stopped(),
        opacity_resp.changed(),
        opacity_resp.dragged(),
    ) {
        actions.push(InspectorAction::SetLayerOpacity {
            instance_id,
            opacity,
        });
    }

    // Mask scope segmented control: `All | BG | FG`; BG/FG are M5-disabled
    // with the `"Requires Person Cutout (M6)"` tooltip. Finding 40: the
    // selection renders the VM's REAL `LayerRowView::scope`.
    let mut current_scope = row.scope;
    ui.horizontal(|ui| {
        ui.label(strings.get(StrKey::ControlMaskScope));
        let segments = [
            (LayerScope::All, StrKey::ScopeAll),
            (LayerScope::BackgroundOnly, StrKey::ScopeBg),
            (LayerScope::ForegroundOnly, StrKey::ScopeFg),
        ];
        for (scope, key) in segments {
            let supported = ctrl.mask_scope_supported(scope);
            let mut resp = ui
                .add_enabled_ui(supported, |ui| {
                    ui.radio_value(&mut current_scope, scope, strings.get(key))
                })
                .inner;
            if !supported {
                resp = resp.on_hover_text(strings.get(StrKey::ScopeM6Tooltip));
            }
            if resp.changed() {
                actions.push(InspectorAction::SetMaskScope {
                    instance_id,
                    scope: current_scope,
                });
            }
        }
    });

    // Advanced ▸ disclosure: Render scale + Blend mode. Finding 40: both
    // render the VM's REAL `LayerRowView` values.
    ui.collapsing(strings.get(StrKey::AdvancedDisclosure), |ui| {
        // Render scale: `1× | 0.5× | 0.25×` (numeric labels from the frozen
        // `PassScale::factor` multipliers — no copy literals).
        let mut current_scale = row.scale;
        ui.horizontal(|ui| {
            for scale in [PassScale::Full, PassScale::Half, PassScale::Quarter] {
                let label = format!("{}×", scale.factor());
                if ui.radio_value(&mut current_scale, scale, label).changed() {
                    actions.push(InspectorAction::SetPassScale {
                        instance_id,
                        scale: current_scale,
                    });
                }
            }
        });
        // Blend mode: technical identifiers as they appear in manifest TOML
        // (`blend = "Replace"`), not localized copy — sourced from the
        // StringTable (finding 47), never inline literals.
        let mut current_blend = row.blend;
        ui.horizontal(|ui| {
            for blend in [BlendMode::SrcOver, BlendMode::Additive, BlendMode::Replace] {
                let label = match blend {
                    BlendMode::SrcOver => strings.get(StrKey::BlendSrcOver),
                    BlendMode::Additive => strings.get(StrKey::BlendAdditive),
                    BlendMode::Replace => strings.get(StrKey::BlendReplace),
                };
                if ui.radio_value(&mut current_blend, blend, label).changed() {
                    actions.push(InspectorAction::SetBlendMode {
                        instance_id,
                        blend: current_blend,
                    });
                }
            }
        });
    });

    // --- Section 2: manifest params (zero plugin_id hardcoding — every
    // widget comes from Task 6's `WidgetSpec`s built from the manifest). ---
    if !vm.inspector.is_empty() {
        // UX-05: `border.subtle` hairline between the common controls and
        // the manifest-param section.
        ui.separator();
    }
    for spec in &vm.inspector {
        render_spec(ui, strings, manifest, spec, out);
    }

    // --- MatteEdge section: PersonCutout kind only (zero plugin_id
    // hardcoding via the frozen `LayerKind`; M6+ feature). ---
    let is_person_cutout = manifest.is_some_and(|m| m.kind == Some(LayerKind::PersonCutout));
    if is_person_cutout {
        ui.separator();
        ui.strong(strings.get(StrKey::MatteEdgeSection));
        ui.weak(strings.get(StrKey::MatteEdgeSharedCaption));

        // Finding 40: the MatteEdge sliders render the controller's REAL
        // matte edge (`AppController::matte_edge`), so Load / Undo / Redo
        // are reflected; commands still fire at interaction boundaries
        // (finding 21 — one undo entry per drag).
        let edge = ctrl.matte_edge();
        let mut feather = edge.feather_px as f32;
        let feather_resp = ui.add(
            Slider::new(&mut feather, 0.0..=32.0).text(strings.get(StrKey::MatteFeatherRadius)),
        );
        if emits_at_boundary(
            feather_resp.drag_stopped(),
            feather_resp.changed(),
            feather_resp.dragged(),
        ) {
            actions.push(InspectorAction::SetMatteEdge {
                feather_px: feather.round() as u32,
                threshold: edge.threshold,
            });
        }

        let mut threshold = edge.threshold;
        let threshold_resp = ui
            .add(Slider::new(&mut threshold, 0.0..=1.0).text(strings.get(StrKey::MatteThreshold)));
        if emits_at_boundary(
            threshold_resp.drag_stopped(),
            threshold_resp.changed(),
            threshold_resp.dragged(),
        ) {
            actions.push(InspectorAction::SetMatteEdge {
                feather_px: edge.feather_px,
                threshold,
            });
        }
        ui.weak(strings.get(StrKey::MatteEdgeCaption));
    }
}

// ---------------------------------------------------------------------------
// Manifest param widgets (all six frozen `WidgetSpec` kinds)
// ---------------------------------------------------------------------------

/// Finding 21: a drag-sensitive control (slider) emits its command ONLY at
/// interaction boundaries — never on intermediate drag frames. A release
/// always commits (`drag_stopped`), and non-drag changes (keyboard, click)
/// emit at once (`!dragged`). Coalescing a whole drag into one controller
/// command means one Undo entry per drag instead of one per frame.
fn emits_at_boundary(drag_stopped: bool, changed: bool, dragged: bool) -> bool {
    drag_stopped || (changed && !dragged)
}

/// One manifest param widget. Micro-interactions per `ui-ux` §4.5:
/// double-click resets to the manifest default, a modified dot marks
/// deviations, `Shift` holds 0.1× fine adjustment, slider step is
/// `(max − min) / 100`, and typed values clamp on commit.
fn render_spec(
    ui: &mut Ui,
    strings: &StringTable,
    manifest: Option<&PluginManifest>,
    spec: &WidgetSpec,
    out: &mut Vec<UiCommand>,
) {
    match spec {
        WidgetSpec::Slider {
            instance_id,
            param_name,
            min,
            max,
            value,
        } => {
            let default_value = manifest_default(manifest, param_name);
            let mut v = *value;
            let shift = ui.ctx().input(|i| i.modifiers.shift);
            let mut slider =
                Slider::new(&mut v, *min..=*max).text(super::layer_stack::humanize(param_name));
            let step = (*max - *min) / 100.0;
            if step > 0.0 {
                let step = if shift { step / 10.0 } else { step };
                slider = slider.step_by(f64::from(step));
            }
            let resp = ui.add(slider);
            if resp.double_clicked() {
                if let Some(default_value) = default_value {
                    out.push(UiCommand::SetLayerParam {
                        instance_id: *instance_id,
                        name: param_name.clone(),
                        value: ParamValue::Slider(default_value),
                    });
                }
            } else if emits_at_boundary(resp.drag_stopped(), resp.changed(), resp.dragged()) {
                // Finding 21: emit only at interaction boundaries — the drag
                // release commits the final value (egui recomputes it from
                // the pointer on the release frame), and non-drag changes
                // (keyboard, click) emit at once. One undo entry per drag.
                out.push(UiCommand::SetLayerParam {
                    instance_id: *instance_id,
                    name: param_name.clone(),
                    value: ParamValue::Slider(v),
                });
            }
            // Subtle modified dot beside non-default params.
            let modified = default_value.is_some_and(|d| (d - v).abs() > f32::EPSILON);
            if modified {
                let dot_center = resp.rect.right_top() + vec2(6.0, -2.0);
                ui.painter()
                    .circle_filled(dot_center, 2.0, theme::ACCENT_SIGNAL);
            }
        }

        WidgetSpec::Toggle {
            instance_id,
            param_name,
            value,
        } => {
            let mut v = *value;
            ui.horizontal(|ui| {
                if ui
                    .checkbox(&mut v, super::layer_stack::humanize(param_name))
                    .changed()
                {
                    out.push(UiCommand::SetLayerParam {
                        instance_id: *instance_id,
                        name: param_name.clone(),
                        value: ParamValue::Toggle(v),
                    });
                }
                // Explicit On/Off state label (disambiguated from Layer
                // Enabled, ui-ux §4.5).
                ui.colored_label(
                    theme::TEXT_MUTED,
                    strings.get(if v {
                        StrKey::ToggleOn
                    } else {
                        StrKey::ToggleOff
                    }),
                );
            });
        }

        WidgetSpec::Choice {
            instance_id,
            param_name,
            options,
            value,
        } => {
            let mut v = *value;
            ui.horizontal(|ui| {
                ui.label(super::layer_stack::humanize(param_name));
                if options.len() <= 4 {
                    // Segmented control; option names come from the manifest
                    // (data, not copy). Asset thumbnails / GIF play-pause need
                    // texture plumbing panels don't have — residual for T12.
                    for (i, option) in options.iter().enumerate() {
                        if ui.radio_value(&mut v, i as i32, option.as_str()).changed() {
                            out.push(UiCommand::SetLayerParam {
                                instance_id: *instance_id,
                                name: param_name.clone(),
                                value: ParamValue::Choice(v),
                            });
                        }
                    }
                } else {
                    // ComboBox with type-ahead for > 4 options.
                    let selected = options
                        .get(usize::try_from(v).unwrap_or(0))
                        .map(String::as_str)
                        .unwrap_or_default();
                    egui::ComboBox::from_id_salt(("choice", param_name.as_str()))
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            for (i, option) in options.iter().enumerate() {
                                if ui
                                    .selectable_label(i as i32 == v, option.as_str())
                                    .clicked()
                                {
                                    v = i as i32;
                                    out.push(UiCommand::SetLayerParam {
                                        instance_id: *instance_id,
                                        name: param_name.clone(),
                                        value: ParamValue::Choice(v),
                                    });
                                }
                            }
                        });
                }
            });
        }

        WidgetSpec::Color {
            instance_id,
            param_name,
            value,
        } => {
            // sRGB [0..1] round-trip matching `tint.wgsl`'s `srgb_to_linear`
            // shader contract.
            let mut color = Color32::from_rgba_unmultiplied(
                (value[0] * 255.0).round().clamp(0.0, 255.0) as u8,
                (value[1] * 255.0).round().clamp(0.0, 255.0) as u8,
                (value[2] * 255.0).round().clamp(0.0, 255.0) as u8,
                (value[3] * 255.0).round().clamp(0.0, 255.0) as u8,
            );
            // Tier-1 filter manifests ignore alpha: hide the alpha option.
            let alpha = if manifest.is_some_and(|m| m.kind == Some(LayerKind::Filter)) {
                Alpha::Opaque
            } else {
                Alpha::OnlyBlend
            };
            ui.horizontal(|ui| {
                ui.label(super::layer_stack::humanize(param_name));
                if color_edit_button_srgba(ui, &mut color, alpha).changed() {
                    out.push(UiCommand::SetLayerParam {
                        instance_id: *instance_id,
                        name: param_name.clone(),
                        value: ParamValue::Color([
                            f32::from(color.r()) / 255.0,
                            f32::from(color.g()) / 255.0,
                            f32::from(color.b()) / 255.0,
                            f32::from(color.a()) / 255.0,
                        ]),
                    });
                }
            });
        }

        WidgetSpec::Vec2Rect { .. } | WidgetSpec::FilePicker { .. } => {
            render_placement_or_file(ui, strings, spec, out);
        }
    }
}

/// Manifest default for a param name (slider reset target), if present.
fn manifest_default(manifest: Option<&PluginManifest>, param_name: &str) -> Option<f32> {
    manifest.and_then(|m| {
        m.params.iter().find_map(|descriptor| match descriptor {
            ParamDescriptor::Slider { name, default, .. } if name == param_name => Some(*default),
            _ => None,
        })
    })
}

/// Unified placement controls for paired `position` + `size` `vec2` params,
/// or the `file` picker (`ui-ux` §4.5).
fn render_placement_or_file(
    ui: &mut Ui,
    strings: &StringTable,
    spec: &WidgetSpec,
    out: &mut Vec<UiCommand>,
) {
    match spec {
        WidgetSpec::Vec2Rect {
            instance_id,
            pos_param,
            pos,
            size_param,
            size,
            aspect_locked,
        } => {
            let mut pos = *pos;
            let mut size = *size;
            let old_size = size;
            let mut changed = false;

            // Synchronized keyboard-editable X / Y / W / H fields (axis
            // letters are field identifiers per ui-ux.md's naming — sourced
            // from the StringTable, finding 47: no lint exception needed).
            ui.horizontal(|ui| {
                ui.label(strings.get(StrKey::AxisFieldX));
                if ui.add(DragValue::new(&mut pos[0])).changed() {
                    changed = true;
                }
                ui.label(strings.get(StrKey::AxisFieldY));
                if ui.add(DragValue::new(&mut pos[1])).changed() {
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label(strings.get(StrKey::AxisFieldW));
                if ui.add(DragValue::new(&mut size[0])).changed() {
                    changed = true;
                }
                ui.label(strings.get(StrKey::AxisFieldH));
                if ui.add(DragValue::new(&mut size[1])).changed() {
                    changed = true;
                }
            });

            // Aspect Lock toggle (persistent lock state is a frozen command).
            let mut locked = *aspect_locked;
            if ui
                .checkbox(&mut locked, strings.get(StrKey::AspectLock))
                .changed()
            {
                out.push(UiCommand::SetGizmoAspectLock {
                    instance_id: *instance_id,
                    locked,
                });
            }

            // Aspect coupling: when locked, an axis edit scales the other.
            if locked
                && size[0] > 0.0
                && old_size[0] > 0.0
                && (size[0] - old_size[0]).abs() > f32::EPSILON
            {
                size[1] = old_size[1] * (size[0] / old_size[0]);
                changed = true;
            } else if locked
                && size[1] > 0.0
                && old_size[1] > 0.0
                && (size[1] - old_size[1]).abs() > f32::EPSILON
            {
                size[0] = old_size[0] * (size[1] / old_size[1]);
                changed = true;
            }

            if changed {
                out.push(UiCommand::UpdateLayerRect {
                    instance_id: *instance_id,
                    pos_param: pos_param.clone(),
                    pos,
                    size_param: size_param.clone(),
                    size,
                    dragging: false,
                });
            }

            // Synchronized 16:9 mini-preview box + caption.
            mini_preview(ui, pos, size);
            ui.weak(strings.get(StrKey::RectPreviewCaption));
        }

        WidgetSpec::FilePicker {
            instance_id,
            param_name,
            value,
            warning,
            ..
        } => {
            ui.horizontal(|ui| {
                ui.label(super::layer_stack::humanize(param_name));
                match value {
                    Some(path) => {
                        let name = path
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        ui.weak(name);
                    }
                    None => {
                        ui.weak(strings.get(StrKey::FileBuiltinPlaceholder));
                    }
                }
                if ui.small_button(strings.get(StrKey::FileChoose)).clicked() {
                    out.push(UiCommand::RequestLayerFilePick {
                        instance_id: *instance_id,
                        param_name: param_name.clone(),
                    });
                }
                if value.is_some() && ui.small_button(strings.get(StrKey::FileClear)).clicked() {
                    out.push(UiCommand::SetLayerParam {
                        instance_id: *instance_id,
                        name: param_name.clone(),
                        value: ParamValue::File(None),
                    });
                }
            });
            if let Some(warning) = warning {
                // Controller-provided inline warning (missing file / budget).
                ui.colored_label(theme::STATE_WARN_TEXT, warning.as_str());
            }
        }

        _ => {}
    }
}

/// Synchronized 16:9 mini-preview box: the layer rect drawn in output space
/// (top-left anchor, normalized coords) inside a 16:9 frame.
fn mini_preview(ui: &mut Ui, pos: [f32; 2], size: [f32; 2]) {
    let width = ui.available_width().min(160.0);
    let height = width * 9.0 / 16.0;
    let (frame_rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter();
    painter.rect_stroke(
        frame_rect,
        theme::spacing::XS,
        Stroke::new(1.0, theme::BORDER_SUBTLE),
        StrokeKind::Middle,
    );
    let inner = Rect::from_min_size(
        pos2(
            frame_rect.left() + pos[0] * frame_rect.width(),
            frame_rect.top() + pos[1] * frame_rect.height(),
        ),
        vec2(size[0] * frame_rect.width(), size[1] * frame_rect.height()),
    );
    painter.rect_filled(inner, 1.0, theme::ACCENT_SIGNAL);
}

// ---------------------------------------------------------------------------
// Global view (no layer selected)
// ---------------------------------------------------------------------------

/// Global AI Model / Mask-Quality view (ui-ux §4.5): model choice + RVM
/// folder picker + informational M6 badge, mask quality segments, and the
/// undoable `Reset All to Defaults` (frozen command).
fn global_view(
    ui: &mut Ui,
    strings: &StringTable,
    ctrl: &AppController,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<InspectorAction>,
) {
    // AI Model section: MODNet (default) vs user-loaded RVM.
    ui.strong(strings.get(StrKey::AiModelSection));
    let mut is_rvm = ctrl.prefs().model_id == "rvm";
    ui.horizontal(|ui| {
        if ui
            .radio_value(&mut is_rvm, false, strings.get(StrKey::ModelModnet))
            .changed()
        {
            let mut prefs = ctrl.prefs().clone();
            prefs.model_id = "modnet".to_owned();
            actions.push(InspectorAction::ApplyDevicePrefs(prefs));
        }
        if ui
            .radio_value(&mut is_rvm, true, strings.get(StrKey::ModelRvm))
            .changed()
        {
            let mut prefs = ctrl.prefs().clone();
            prefs.model_id = "rvm".to_owned();
            actions.push(InspectorAction::ApplyDevicePrefs(prefs));
        }
    });
    if ui
        .small_button(strings.get(StrKey::ChooseRvmFolder))
        .clicked()
    {
        actions.push(InspectorAction::ChooseRvmFolder);
    }
    // Informational M6 badge: inference is not active in M5.
    ui.weak(strings.get(StrKey::ModelM6Badge));

    // Mask Quality section: Fast 256 vs Detailed 512.
    ui.add_space(theme::spacing::SM);
    ui.strong(strings.get(StrKey::MaskQualitySection));
    let mut input = ctrl.prefs().model_input;
    ui.horizontal(|ui| {
        if ui
            .radio_value(&mut input, 256, strings.get(StrKey::MaskQualityFast))
            .changed()
        {
            let mut prefs = ctrl.prefs().clone();
            prefs.model_input = 256;
            actions.push(InspectorAction::ApplyDevicePrefs(prefs));
        }
        if ui
            .radio_value(&mut input, 512, strings.get(StrKey::MaskQualityDetailed))
            .changed()
        {
            let mut prefs = ctrl.prefs().clone();
            prefs.model_input = 512;
            actions.push(InspectorAction::ApplyDevicePrefs(prefs));
        }
    });

    // Undoable global reset (frozen command; `Cmd/Ctrl+Z` reverts).
    ui.add_space(theme::spacing::SM);
    if ui
        .small_button(strings.get(StrKey::ActionResetAllDefaults))
        .clicked()
    {
        out.push(UiCommand::ResetAllDefaults);
    }
}

#[cfg(test)]
mod tests {
    use super::emits_at_boundary;

    /// Finding 21: the slider emission gate is boundary-only — a whole drag
    /// coalesces into ONE command (one Undo entry), while non-drag changes
    /// emit at once and idle frames emit nothing.
    #[test]
    fn slider_emission_is_boundary_only() {
        // Intermediate drag frame: dragging + changed → deferred (no emit).
        assert!(!emits_at_boundary(false, true, true));
        // Drag frame where the pointer held still (no value change) → no emit.
        assert!(!emits_at_boundary(false, false, true));
        // Release frame: `drag_stopped` → commit, even when the release
        // frame itself is a no-op (changed == false).
        assert!(emits_at_boundary(true, false, false));
        assert!(emits_at_boundary(true, true, false));
        // Keyboard / click (not a drag): changed → emit at once.
        assert!(emits_at_boundary(false, true, false));
        // Idle frame: nothing changed, no drag → no emit.
        assert!(!emits_at_boundary(false, false, false));
    }
}
