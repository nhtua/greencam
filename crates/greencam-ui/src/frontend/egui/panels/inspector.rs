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
    Color32, CornerRadius, DragValue, Key, Rect, Sense, Slider, Stroke, StrokeKind, Ui,
};

use greencam_ai::catalog::{
    lookup_downloadable, ModelTier, DOWNLOADABLE_CATALOG, RVM_GUIDED_DESCRIPTOR,
};
use greencam_core::{BlendMode, LayerKind, LayerScope, ModelInputPreset, ParamValue, PassScale};
use greencam_plugin::manifest::{ParamDescriptor, PluginManifest};

use std::cell::Cell;
use std::collections::HashMap;

use crate::app::command::{RightRailTab, UiCommand};
use crate::app::controller::AppController;
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::persistence::DeviceViewPrefs;
use crate::app::port::ModelDownloadState;
use crate::app::view_model::{LayerRowView, UiViewModel, WidgetSpec};
use crate::frontend::egui::theme;
use crate::frontend::egui::widgets::{
    elevated_card, pill_toggle, segmented_tabs, sunken_well, tactile_button,
    tactile_capsule_button, tactile_slider_f32, ButtonTone, SliderConfig, SLIDER_VALUE_GAP,
    SLIDER_VALUE_PILL_H, SLIDER_VALUE_PILL_W,
};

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
    /// Set the shared matte contour smoothing strength (controller `set_matte_smooth`).
    SetMatteSmooth(f32),
    /// Persist changed device prefs (controller `apply_device_prefs`).
    ApplyDevicePrefs(Box<DeviceViewPrefs>),
    /// Open the native RVM weights folder picker (shell `rfd` handler for
    /// `AppEffect::OpenRvmDirPicker`).
    ChooseRvmFolder,
    /// Open the guided AI Model Manager modal, optionally selecting a catalog model ID.
    OpenModelManager(Option<String>),
    /// Open the GIPHY GIF Search modal for a layer `file` param accepting `.gif`.
    OpenGifSearch {
        instance_id: u64,
        param_name: String,
    },
}

/// Persistent UI state for the Inspector rail (owned by the Task 11 shell).
///
/// Finding 40: the per-layer `Layer`-section values (opacity / scope / scale
/// / blend) and the shared MatteEdge values are NO LONGER kept panel-local —
/// they are projected into [`UiViewModel::layers`] (`LayerRowView`) and
/// [`AppController::matte_edge`], so Load / Undo / Redo are always reflected
/// and no stale controls can survive a state change. This struct remains the
/// shell-owned state anchor for the rail.
///
/// I5 (Task 14) adds one panel-local field: the inline clamp-hint deadlines
/// (a 2 s feedback window, the `copied_until` precedent in `panels/mod.rs`),
/// which are pure presentation state — no rendered value lives here.
#[derive(Clone, Debug, Default)]
pub struct InspectorState {
    /// Per-param inline clamp-hint deadlines: key `(instance_id, param
    /// name)`, value `(deadline, clamped_to_max)`. Armed by typed
    /// out-of-range commits and key-driven edits that hit a bound.
    pub clamp_hint_until: HashMap<(u64, String), (std::time::Instant, bool)>,
    /// Model ID currently awaiting inline delete confirmation (`Escape` cancels).
    pub pending_delete_model: Option<String>,
}

/// Render the Inspector rail content into `ui` (`ui-ux` §4.5): the `Layer`
/// section + manifest params for the selected layer, or the global
/// Model/Mask-Quality view when nothing is selected.
///
/// `state`: the shell-owned [`InspectorState`] anchor — finding 40 moved
/// every rendered value into the [`UiViewModel`] / [`AppController`]; the
/// only panel-local write is the I5 clamp-hint deadline.
pub fn render(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    state: &mut InspectorState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<InspectorAction>,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = theme::spacing::MD;
        right_rail_tabs(ui, vm, strings, ctrl, out);
        match ctrl.right_rail_tab() {
            RightRailTab::Inspector => {
                if vm.ai_models_attention {
                    missing_model_notice(ui, vm, strings, out);
                }
                match ctrl.selected_layer() {
                    Some(instance_id) => {
                        layer_section(ui, vm, strings, ctrl, instance_id, state, out, actions);
                    }
                    None => global_view(ui, strings, ctrl, out, actions),
                }
            }
            RightRailTab::AiModels => {
                ai_models_tab(ui, vm, strings, ctrl, out, actions);
            }
        }
    });
}

fn right_rail_tabs(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    out: &mut Vec<UiCommand>,
) {
    let palette = theme::palette_for(ui.ctx());
    let mut active = ctrl.right_rail_tab();
    let tabs = [
        (
            RightRailTab::Inspector,
            strings.get(StrKey::RightRailInspector),
        ),
        (
            RightRailTab::AiModels,
            strings.get(StrKey::RightRailAiModels),
        ),
    ];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::spacing::SM;
        if segmented_tabs(ui, &mut active, &tabs) && active != ctrl.right_rail_tab() {
            out.push(UiCommand::SetRightRailTab(active));
        }
        if vm.ai_models_attention {
            let (badge_rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            let painter = ui.painter();
            painter.circle_filled(badge_rect.center(), 9.0, palette.state_warn_bg);
            painter.circle_stroke(
                badge_rect.center(),
                9.0,
                Stroke::new(1.0, palette.state_warn),
            );
            let icon_rect = Rect::from_center_size(badge_rect.center(), vec2(12.0, 12.0));
            theme::paint_icon(
                &ui.painter_at(icon_rect),
                icon_rect,
                theme::Icon::TriangleUp,
                ui.visuals().warn_fg_color,
            );
        }
    });
}

fn missing_model_notice(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    out: &mut Vec<UiCommand>,
) {
    let palette = theme::palette_for(ui.ctx());
    let warn_fg = ui.visuals().warn_fg_color;
    egui::Frame::new()
        .fill(palette.state_warn_bg)
        .stroke(Stroke::new(1.0, palette.state_warn))
        .corner_radius(theme::RADIUS_CARD)
        .inner_margin(theme::CARD_PADDING)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme::spacing::SM;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (icon_rect, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                theme::paint_icon(ui.painter(), icon_rect, theme::Icon::TriangleUp, warn_fg);
                ui.colored_label(
                    warn_fg,
                    egui::RichText::new(strings.get(StrKey::AiMissingModelTitle))
                        .font(theme::semibold_font()),
                );
            });
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::AiMissingModelBody))
                        .font(theme::caption_font())
                        .color(palette.text_secondary),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            if let Some(rec_id) = vm.missing_model_recommendation.as_deref() {
                if let Some(entry) = lookup_downloadable(rec_id) {
                    let mb = entry.expected_size_bytes / 1_000_000;
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!("{} (~{mb} MB)", entry.display_name))
                                .font(theme::caption_font())
                                .color(palette.text_primary),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
            }
            if tactile_capsule_button(
                ui,
                strings.get(StrKey::ActionOpenAiModels),
                ButtonTone::Secondary,
            )
            .clicked()
            {
                out.push(UiCommand::SetRightRailTab(RightRailTab::AiModels));
            }
        });
}

fn status_pill(ui: &mut Ui, text: &str, bg: Color32, fg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(text)
                    .font(theme::caption_font())
                    .color(fg),
            );
        });
}

/// Header + Section 1 (`Layer` common controls card) + Section 2 (manifest
/// params card) + the `Cutout Edge` card (PersonCutout / matting kinds only).
// I5 (Task 14) adds the clamp-hint `state` anchor to the signature.
#[allow(clippy::too_many_arguments)]
fn layer_section(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    instance_id: u64,
    state: &mut InspectorState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<InspectorAction>,
) {
    let Some(row) = vm.layers.iter().find(|r| r.instance_id == instance_id) else {
        return;
    };
    let palette = theme::palette_for(ui.ctx());
    let warn_fg = ui.visuals().warn_fg_color;
    let manifest = ctrl.manifest(&row.plugin_id);
    let name = ctrl.plugin_display_name(&row.plugin_id);

    // Header: stable `#N` badge + humanized name + version + trust pill.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            egui::RichText::new(format!("#{instance_id} {name}"))
                .font(theme::semibold_font())
                .color(palette.text_primary),
        );
        if let Some(manifest) = manifest {
            ui.label(
                egui::RichText::new(manifest.version.as_str())
                    .font(theme::mono_font())
                    .color(palette.text_muted),
            );
            if manifest.trusted {
                status_pill(
                    ui,
                    strings.get(StrKey::BadgeBundled),
                    palette.state_ok_bg,
                    palette.accent_signal_text,
                );
            }
        }
    });

    if row.is_trapped {
        trapped_plugin_banner(ui, vm, strings, &name, row, out);
    }

    let model_not_loaded = ctrl.prefs().model_id.is_empty()
        && vm.ai_telemetry.active_model_id.is_none()
        && !vm.ai_telemetry.model_loading;
    if ctrl.layer_shows_matte_edge(instance_id) && model_not_loaded {
        egui::Frame::new()
            .fill(palette.state_warn_bg)
            .stroke(Stroke::new(1.0, palette.state_warn))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(theme::spacing::MD)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (icon_rect, _) = ui.allocate_exact_size(vec2(13.0, 13.0), Sense::hover());
                    theme::paint_icon(ui.painter(), icon_rect, theme::Icon::TriangleUp, warn_fg);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(
                                strings.get(StrKey::LayerRequiresMattingModelNotice),
                            )
                            .font(theme::caption_font())
                            .color(warn_fg),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                });
            });
    }

    // --- Card 1: Layer common controls ---
    elevated_card(ui, theme::CARD_PADDING, false, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = theme::spacing::MD;

        ui.label(
            egui::RichText::new(strings.get(StrKey::SectionLayer))
                .font(theme::semibold_font())
                .color(palette.text_primary),
        );

        // Enabled pill toggle switch.
        let mut enabled = row.enabled;
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(strings.get(StrKey::ControlEnabled))
                    .font(theme::medium_font())
                    .color(palette.text_primary),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pill_toggle(ui, &mut enabled, strings.get(StrKey::ControlEnabled)).changed() {
                    actions.push(InspectorAction::SetLayerEnabled {
                        instance_id,
                        enabled,
                    });
                }
            });
        });

        // Layer opacity tactile slider (0..=1): finding 40 — renders the VM's
        // REAL value (`LayerRowView::opacity`) and commits only at interaction
        // boundaries (finding 21).
        let mut opacity = row.opacity;
        param_field_group(ui, |ui| {
            ui.label(
                egui::RichText::new(strings.get(StrKey::ControlLayerOpacity))
                    .font(theme::medium_font())
                    .color(palette.text_secondary),
            );
            let opacity_res = tactile_slider_f32(
                ui,
                &mut opacity,
                SliderConfig {
                    id_salt: egui::Id::new(("layer_opacity", instance_id)),
                    range: 0.0..=1.0,
                    step: 0.01,
                    default_value: 1.0,
                    decimals: 2,
                    suffix: "",
                    label: strings.get(StrKey::ControlLayerOpacity),
                    clamp_hint: None,
                },
            );
            if opacity_res.committed {
                actions.push(InspectorAction::SetLayerOpacity {
                    instance_id,
                    opacity,
                });
            }
        });

        // Mask scope sunken segmented control: `All | BG | FG`.
        let mut current_scope = row.scope;
        param_field_group(ui, |ui| {
            ui.label(
                egui::RichText::new(strings.get(StrKey::ControlMaskScope))
                    .font(theme::medium_font())
                    .color(palette.text_secondary),
            );
            let all_supported = [
                LayerScope::All,
                LayerScope::BackgroundOnly,
                LayerScope::ForegroundOnly,
            ]
            .into_iter()
            .all(|s| ctrl.mask_scope_supported(s));
            if all_supported {
                let segments = [
                    (LayerScope::All, strings.get(StrKey::ScopeAll)),
                    (LayerScope::BackgroundOnly, strings.get(StrKey::ScopeBg)),
                    (LayerScope::ForegroundOnly, strings.get(StrKey::ScopeFg)),
                ];
                if segmented_tabs(ui, &mut current_scope, &segments) {
                    actions.push(InspectorAction::SetMaskScope {
                        instance_id,
                        scope: current_scope,
                    });
                }
            } else {
                sunken_well(ui, 3.0, |ui| {
                    ui.horizontal(|ui| {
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
                });
            }
        });

        // Advanced ▸ disclosure (collapsed by default): Render scale + Blend mode.
        egui::CollapsingHeader::new(
            egui::RichText::new(strings.get(StrKey::AdvancedDisclosure))
                .font(theme::medium_font())
                .color(palette.text_secondary),
        )
        .default_open(false)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = theme::spacing::SM;

            // Render scale: `1× | 0.5× | 0.25×` (numeric labels from frozen `PassScale::factor`).
            let mut current_scale = row.scale;
            let s_full = format!("{}×", PassScale::Full.factor());
            let s_half = format!("{}×", PassScale::Half.factor());
            let s_quarter = format!("{}×", PassScale::Quarter.factor());
            let scale_items = [
                (PassScale::Full, s_full.as_str()),
                (PassScale::Half, s_half.as_str()),
                (PassScale::Quarter, s_quarter.as_str()),
            ];
            if segmented_tabs(ui, &mut current_scale, &scale_items) {
                actions.push(InspectorAction::SetPassScale {
                    instance_id,
                    scale: current_scale,
                });
            }

            // Blend mode: sourced from StringTable (finding 47). For interactive
            // shaders the blend state and binding layout are fixed at load time.
            let is_interactive = manifest
                .is_some_and(|m| m.kind == Some(LayerKind::Interactive) || m.wasm.is_some());
            let blend_label = |blend: BlendMode| match blend {
                BlendMode::SrcOver => strings.get(StrKey::BlendSrcOver),
                BlendMode::Additive => strings.get(StrKey::BlendAdditive),
                BlendMode::Replace => strings.get(StrKey::BlendReplace),
            };
            if is_interactive {
                sunken_well(ui, 6.0, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} ({})",
                            blend_label(row.blend),
                            strings.get(StrKey::BlendFixedByShader)
                        ))
                        .font(theme::caption_font())
                        .color(palette.text_secondary),
                    );
                });
            } else {
                let mut current_blend = row.blend;
                let blend_items = [
                    (BlendMode::SrcOver, blend_label(BlendMode::SrcOver)),
                    (BlendMode::Additive, blend_label(BlendMode::Additive)),
                    (BlendMode::Replace, blend_label(BlendMode::Replace)),
                ];
                if ui.available_width() >= 234.0 {
                    if segmented_tabs(ui, &mut current_blend, &blend_items) {
                        actions.push(InspectorAction::SetBlendMode {
                            instance_id,
                            blend: current_blend,
                        });
                    }
                } else {
                    sunken_well(ui, 4.0, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for (blend, label) in blend_items {
                                if ui.selectable_label(current_blend == blend, label).clicked()
                                    && current_blend != blend
                                {
                                    current_blend = blend;
                                    actions.push(InspectorAction::SetBlendMode {
                                        instance_id,
                                        blend: current_blend,
                                    });
                                }
                            }
                        });
                    });
                }
            }
        });
    });

    // --- Card 2: manifest params (zero plugin_id hardcoding — every
    // widget comes from Task 6's `WidgetSpec`s built from the manifest). ---
    if !vm.inspector.is_empty() {
        elevated_card(ui, theme::CARD_PADDING, false, |ui| {
            let card_w = ui.available_width();
            ui.set_width(card_w);
            ui.set_max_width(card_w);
            ui.spacing_mut().item_spacing.y = theme::spacing::SM;
            for (i, spec) in vm.inspector.iter().enumerate() {
                if i > 0 {
                    param_divider(ui, &palette);
                }
                render_spec(ui, strings, manifest, spec, state, out, actions);
            }
        });
    }

    // --- Card 3: Cutout Edge (MatteEdge) section: shared across PersonCutout
    // and any layer requiring matting or BG/FG scope (zero plugin_id hardcoding). ---
    if ctrl.layer_shows_matte_edge(instance_id) {
        elevated_card(ui, theme::CARD_PADDING, false, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme::spacing::MD;

            param_field_group(ui, |ui| {
                ui.label(
                    egui::RichText::new(strings.get(StrKey::CutoutEdgeSection))
                        .font(theme::semibold_font())
                        .color(palette.text_primary),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(strings.get(StrKey::MatteEdgeSharedCaption))
                            .font(theme::caption_font())
                            .color(palette.text_muted),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            });

            let edge = ctrl.matte_edge();
            let mut feather = edge.feather_px as f32;
            param_field_group(ui, |ui| {
                ui.label(
                    egui::RichText::new(strings.get(StrKey::MatteFeatherRadius))
                        .font(theme::medium_font())
                        .color(palette.text_secondary),
                );
                let feather_res = tactile_slider_f32(
                    ui,
                    &mut feather,
                    SliderConfig {
                        id_salt: egui::Id::new("matte_feather_radius"),
                        range: 0.0..=32.0,
                        step: 1.0,
                        default_value: 2.0,
                        decimals: 0,
                        suffix: " px",
                        label: strings.get(StrKey::MatteFeatherRadius),
                        clamp_hint: None,
                    },
                );
                if feather_res.committed {
                    actions.push(InspectorAction::SetMatteEdge {
                        feather_px: feather.round() as u32,
                        threshold: edge.threshold,
                    });
                }
            });

            let mut threshold = edge.threshold;
            param_field_group(ui, |ui| {
                ui.label(
                    egui::RichText::new(strings.get(StrKey::MatteThreshold))
                        .font(theme::medium_font())
                        .color(palette.text_secondary),
                );
                let threshold_res = tactile_slider_f32(
                    ui,
                    &mut threshold,
                    SliderConfig {
                        id_salt: egui::Id::new("matte_threshold"),
                        range: 0.0..=1.0,
                        step: 0.01,
                        default_value: 0.5,
                        decimals: 2,
                        suffix: "",
                        label: strings.get(StrKey::MatteThreshold),
                        clamp_hint: None,
                    },
                );
                if threshold_res.committed {
                    actions.push(InspectorAction::SetMatteEdge {
                        feather_px: edge.feather_px,
                        threshold,
                    });
                }
            });

            let mut smooth = ctrl.matte_smooth();
            param_field_group(ui, |ui| {
                ui.label(
                    egui::RichText::new(strings.get(StrKey::MatteSmooth))
                        .font(theme::medium_font())
                        .color(palette.text_secondary),
                );
                let smooth_res = tactile_slider_f32(
                    ui,
                    &mut smooth,
                    SliderConfig {
                        id_salt: egui::Id::new("matte_smooth"),
                        range: 0.0..=1.0,
                        step: 0.01,
                        default_value: 0.0,
                        decimals: 2,
                        suffix: "",
                        label: strings.get(StrKey::MatteSmooth),
                        clamp_hint: None,
                    },
                );
                if smooth_res.committed {
                    actions.push(InspectorAction::SetMatteSmooth(smooth));
                }
            });

            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::CutoutEdgeNoReloadCaption))
                        .font(theme::caption_font())
                        .color(palette.text_muted),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
        });
    }
}

fn trapped_plugin_banner(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    plugin_name: &str,
    row: &LayerRowView,
    out: &mut Vec<UiCommand>,
) {
    let palette = theme::palette_for(ui.ctx());
    let error_fg = ui.visuals().error_fg_color;
    let trap_count = vm
        .diagnostics
        .plugin_diagnostics
        .iter()
        .find(|d| d.plugin_id == row.plugin_id)
        .map(|d| d.trapped_count)
        .unwrap_or(0);
    egui::Frame::new()
        .fill(palette.state_error_bg)
        .stroke(Stroke::new(1.0, palette.state_error))
        .corner_radius(theme::RADIUS_CARD)
        .inner_margin(theme::CARD_PADDING)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme::spacing::SM;
            ui.colored_label(
                error_fg,
                egui::RichText::new(strings.get(StrKey::PluginTrappedBannerTitle))
                    .font(theme::semibold_font()),
            );
            if let Some(reason) = row.last_trap_reason.as_deref() {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(reason)
                            .font(theme::caption_font())
                            .color(palette.text_secondary),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            }
            if trap_count > 0 {
                ui.label(
                    egui::RichText::new(format!(
                        "{}: {trap_count}",
                        strings.get(StrKey::PluginDiagTraps)
                    ))
                    .font(theme::mono_font())
                    .color(palette.text_muted),
                );
            }
            let btn_text = strings.get(StrKey::PluginResetAndReenable);
            let btn = tactile_capsule_button(ui, btn_text, ButtonTone::Secondary);
            let a11y_label = format!("{btn_text} {plugin_name}");
            let btn_enabled = btn.enabled();
            btn.widget_info(move || egui::WidgetInfo {
                typ: egui::WidgetType::Button,
                enabled: btn_enabled,
                label: Some(a11y_label.clone()),
                current_text_value: None,
                prev_text_value: None,
                selected: None,
                value: None,
                text_selection: None,
                hint_text: None,
            });
            if btn.clicked() {
                out.push(UiCommand::ResetTrappedPlugin(row.plugin_id.clone()));
            }
        });
}

// ---------------------------------------------------------------------------
// Manifest param widgets (all six frozen `WidgetSpec` kinds)
// ---------------------------------------------------------------------------

/// Tight vertical grouping so a field label sits close to its own control.
fn param_field_group(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        add_contents(ui);
    });
}

/// Subtle physical-pixel horizontal hairline separating Inspector fields.
fn param_divider(ui: &mut Ui, palette: &theme::ThemePalette) {
    let ppp = ui.ctx().pixels_per_point();
    let (div_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    let y = theme::snap_to_physical(div_rect.center().y, ppp);
    ui.painter().line_segment(
        [pos2(div_rect.left(), y), pos2(div_rect.right(), y)],
        Stroke::new(theme::physical_hairline(1.0, ppp), palette.border_subtle),
    );
}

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
/// `(max − min) / 100`, and typed values clamp on commit. I5 (Task 14)
/// adds the slider's keyboard editing (←/→ ±1 step, PageUp/PageDown
/// ±10 steps, Home/End min/max) and the inline clamp hint; `state`
/// carries the hint deadlines.
fn render_spec(
    ui: &mut Ui,
    strings: &StringTable,
    manifest: Option<&PluginManifest>,
    spec: &WidgetSpec,
    state: &mut InspectorState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<InspectorAction>,
) {
    let palette = theme::palette_for(ui.ctx());
    let warn_fg = ui.visuals().warn_fg_color;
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
            let base_step = (*max - *min) / 100.0;
            let step = if base_step > 0.0 {
                if shift {
                    base_step / 10.0
                } else {
                    base_step
                }
            } else {
                0.0
            };
            let label = super::layer_stack::humanize(param_name);
            let modified = default_value.is_some_and(|d| (d - v).abs() > f32::EPSILON);
            let (lo, hi) = (f64::from(*min), f64::from(*max));
            let typed_clamp = Cell::new(0u8); // 1 = max, 2 = min

            let mut key_clamp = None;
            let mut nudged = false;
            let mut emitted_reset = false;
            let mut should_emit = false;

            param_field_group(ui, |ui| {
                // Label row ABOVE the control so long plugin parameter names wrap
                // cleanly inside the card instead of expanding the ScrollArea and
                // overflowing subsequent cards (Quiet Broadcast Desk §5.5).
                let label_resp = ui
                    .horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let resp = ui.add(
                            egui::Label::new(
                                egui::RichText::new(&label)
                                    .font(theme::medium_font())
                                    .color(palette.text_secondary),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        if modified {
                            let (dot_rect, _) =
                                ui.allocate_exact_size(vec2(6.0, 14.0), Sense::hover());
                            ui.painter().circle_filled(
                                dot_rect.center(),
                                2.5,
                                palette.accent_signal,
                            );
                        }
                        resp
                    })
                    .inner;

                // Fixed-column compact value pill matching `tactile_slider` so
                // every slider track and numeric box lines up across all cards.
                let row_w = ui.available_width();
                let gap = SLIDER_VALUE_GAP;
                let pill_w = SLIDER_VALUE_PILL_W.min((row_w - 60.0 - gap).max(40.0));
                let pill_h = SLIDER_VALUE_PILL_H;
                let track_w = (row_w - pill_w - gap).max(60.0);

                // Keep separate native `Slider` (`show_value(false)`) and
                // `DragValue` so AccessKit always exposes both a labelled
                // `Role::Slider` and an aligned `Role::SpinButton`, while both
                // stay strictly inside `row_w`.
                let prev_style = ui.style().clone();
                {
                    let style = ui.style_mut();
                    let visuals = &mut style.visuals;
                    visuals.widgets.inactive.bg_fill = palette.bg_sunken;
                    visuals.widgets.inactive.weak_bg_fill = palette.bg_sunken;
                    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, palette.rim_outer);
                    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, palette.border_strong);
                    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
                    visuals.widgets.hovered.bg_fill = palette.bg_surface_elevated;
                    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, palette.border_strong);
                    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, palette.accent_signal);
                    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
                    visuals.widgets.active.bg_fill = palette.bg_surface_elevated;
                    visuals.widgets.active.bg_stroke = Stroke::new(1.0, palette.accent_signal);
                    visuals.widgets.active.fg_stroke = Stroke::new(1.5, palette.accent_signal);
                    visuals.widgets.active.corner_radius = CornerRadius::same(6);
                    visuals.selection.bg_fill = palette.accent_signal;
                    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
                    visuals.handle_shape = egui::style::HandleShape::Circle;
                    // Override the app-wide `BUTTON_PADDING` (14×8) so `DragValue`
                    // stays compact (22 pt tall) and never inflates row width.
                    style.spacing.button_padding = vec2(4.0, 2.0);
                    style.spacing.interact_size = vec2(pill_w, pill_h);
                    style.spacing.slider_rail_height = 6.0;
                    style.spacing.slider_width = track_w;
                    style.spacing.item_spacing.x = gap;
                    style.override_text_style = Some(egui::TextStyle::Monospace);
                }

                let (slider_resp, dv_resp) = ui
                    .horizontal(|ui| {
                        let mut slider = Slider::new(&mut v, *min..=*max)
                            .show_value(false)
                            .trailing_fill(true);
                        if step > 0.0 {
                            slider = slider.step_by(f64::from(step));
                        }
                        let slider_resp = ui.add(slider);
                        let enabled = ui.is_enabled();
                        slider_resp.widget_info(|| {
                            egui::WidgetInfo::slider(enabled, f64::from(v), &label)
                        });
                        let slider_resp = slider_resp.labelled_by(label_resp.id);

                        let dv_speed = if step > 0.0 { f64::from(step) } else { 0.01 };
                        let dv = DragValue::new(&mut v)
                            .range(*min..=*max)
                            .clamp_existing_to_range(true)
                            .speed(dv_speed)
                            .update_while_editing(true)
                            // Record which bound a TYPED value exceeded for the inline
                            // hint. Clamping itself stays egui's via `range(...)` +
                            // `clamp_existing_to_range(true)`.
                            .custom_parser(|text| {
                                let cleaned: String = text
                                    .chars()
                                    .filter(|c| !c.is_whitespace())
                                    .map(|c| if c == '−' { '-' } else { c })
                                    .collect();
                                match cleaned.parse::<f64>() {
                                    Ok(parsed) => {
                                        if parsed > hi {
                                            typed_clamp.set(1);
                                        } else if parsed < lo {
                                            typed_clamp.set(2);
                                        }
                                        Some(parsed)
                                    }
                                    Err(_) => None,
                                }
                            });
                        let dv_resp = ui
                            .add_sized(vec2(pill_w, pill_h), dv)
                            .labelled_by(label_resp.id);

                        (slider_resp, dv_resp)
                    })
                    .inner;
                ui.set_style(prev_style);

                let typed_clamp_code = typed_clamp.get();
                key_clamp = match typed_clamp_code {
                    1 => Some(true),
                    2 => Some(false),
                    _ => None,
                };

                // I5: keyboard editing (←/→ ±1 step, PageUp/PageDown ±10 steps,
                // Home/End min/max) on either the slider track or the value box.
                let focused_id = if dv_resp.has_focus() {
                    Some(dv_resp.id)
                } else if slider_resp.has_focus() {
                    Some(slider_resp.id)
                } else {
                    None
                };
                if let Some(focus_id) = focused_id {
                    if base_step > 0.0 {
                        ui.memory_mut(|m| {
                            m.set_focus_lock_filter(
                                focus_id,
                                egui::EventFilter {
                                    horizontal_arrows: true,
                                    vertical_arrows: false,
                                    ..Default::default()
                                },
                            );
                        });
                        let scale = if shift { 0.1 } else { 1.0 };
                        let mut new_v = f64::from(v);
                        let mut moved = false;
                        let mut clear_focus_dir = false;
                        let any_changed = slider_resp.changed() || dv_resp.changed();
                        ui.ctx().input(|i| {
                            let lr = i.num_presses(Key::ArrowRight) as i64
                                - i.num_presses(Key::ArrowLeft) as i64;
                            if lr != 0 && !any_changed {
                                new_v += lr as f64 * f64::from(base_step) * scale;
                                moved = true;
                                clear_focus_dir = true;
                            }
                            let pg = i.num_presses(Key::PageUp) as i64
                                - i.num_presses(Key::PageDown) as i64;
                            if pg != 0 {
                                new_v += pg as f64 * 10.0 * f64::from(base_step) * scale;
                                moved = true;
                            }
                            if i.num_presses(Key::Home) > 0 {
                                new_v = lo;
                                moved = true;
                            }
                            if i.num_presses(Key::End) > 0 {
                                new_v = hi;
                                moved = true;
                            }
                        });
                        if clear_focus_dir {
                            ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
                        }
                        if moved {
                            let clamped = new_v.clamp(lo, hi);
                            if clamped != new_v {
                                key_clamp = Some(new_v > hi);
                            }
                            let next = clamped as f32;
                            if (next - v).abs() > f32::EPSILON {
                                v = next;
                                nudged = true;
                                // Keep the value box's edit buffer in sync.
                                ui.data_mut(|d| d.remove::<String>(dv_resp.id));
                            }
                        }
                    }
                }

                if slider_resp.double_clicked() && default_value.is_some() {
                    emitted_reset = true;
                } else {
                    let drag_stopped = slider_resp.drag_stopped() || dv_resp.drag_stopped();
                    let changed = slider_resp.changed() || dv_resp.changed();
                    let dragged = slider_resp.dragged() || dv_resp.dragged();
                    should_emit = nudged || emits_at_boundary(drag_stopped, changed, dragged);
                }

                // I5: inline clamp hint — 2 s deadline, frozen `ClampHint*` text.
                if let Some(to_max) = key_clamp {
                    state.clamp_hint_until.insert(
                        (*instance_id, param_name.clone()),
                        (
                            std::time::Instant::now() + std::time::Duration::from_secs(2),
                            to_max,
                        ),
                    );
                }
                if !state.clamp_hint_until.is_empty() {
                    if let Some((until, to_max)) = state
                        .clamp_hint_until
                        .get(&(*instance_id, param_name.clone()))
                    {
                        if *until > std::time::Instant::now() {
                            let text = if *to_max {
                                strings.get(StrKey::ClampHintMax)
                            } else {
                                strings.get(StrKey::ClampHintMin)
                            };
                            ui.colored_label(
                                warn_fg,
                                egui::RichText::new(text).font(theme::caption_font()),
                            );
                        }
                    }
                }
            });

            if emitted_reset {
                if let Some(default_value) = default_value {
                    out.push(UiCommand::SetLayerParam {
                        instance_id: *instance_id,
                        name: param_name.clone(),
                        value: ParamValue::Slider(default_value),
                    });
                }
            } else if should_emit {
                // Finding 21: emit only at interaction boundaries — one undo entry per drag.
                out.push(UiCommand::SetLayerParam {
                    instance_id: *instance_id,
                    name: param_name.clone(),
                    value: ParamValue::Slider(v),
                });
            }
        }

        WidgetSpec::Toggle {
            instance_id,
            param_name,
            value,
        } => {
            let mut v = *value;
            let label = super::layer_stack::humanize(param_name);
            ui.horizontal(|ui| {
                let label_w = (ui.available_width() - 82.0).max(40.0);
                ui.allocate_ui_with_layout(
                    vec2(label_w, 0.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&label)
                                    .font(theme::medium_font())
                                    .color(palette.text_primary),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill_toggle(ui, &mut v, &label).changed() {
                        out.push(UiCommand::SetLayerParam {
                            instance_id: *instance_id,
                            name: param_name.clone(),
                            value: ParamValue::Toggle(v),
                        });
                    }
                    // Explicit On/Off state label (disambiguated from Layer Enabled).
                    ui.label(
                        egui::RichText::new(strings.get(if v {
                            StrKey::ToggleOn
                        } else {
                            StrKey::ToggleOff
                        }))
                        .font(theme::caption_font())
                        .color(palette.text_muted),
                    );
                });
            });
        }

        WidgetSpec::Choice {
            instance_id,
            param_name,
            options,
            value,
        } => {
            let mut v = *value;
            let emit = |v: i32, out: &mut Vec<UiCommand>| {
                out.push(UiCommand::SetLayerParam {
                    instance_id: *instance_id,
                    name: param_name.clone(),
                    value: ParamValue::Choice(v),
                });
            };
            param_field_group(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(super::layer_stack::humanize(param_name))
                            .font(theme::medium_font())
                            .color(palette.text_secondary),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                if options.len() <= 2 {
                    let items: Vec<(i32, &str)> = options
                        .iter()
                        .enumerate()
                        .map(|(i, o)| (i as i32, o.as_str()))
                        .collect();
                    if segmented_tabs(ui, &mut v, &items) {
                        emit(v, out);
                    }
                } else if options.len() <= 4 {
                    let items: Vec<(i32, &str)> = options
                        .iter()
                        .enumerate()
                        .map(|(i, o)| (i as i32, o.as_str()))
                        .collect();
                    let max_chars = options.iter().map(|o| o.len()).max().unwrap_or(0);
                    let est_width = (max_chars as f32 * 7.5 + 22.0) * options.len() as f32 + 6.0;
                    if est_width <= ui.available_width() {
                        if segmented_tabs(ui, &mut v, &items) {
                            emit(v, out);
                        }
                    } else {
                        sunken_well(ui, 4.0, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                for (i, option) in options.iter().enumerate() {
                                    if ui
                                        .selectable_label(i as i32 == v, option.as_str())
                                        .clicked()
                                        && i as i32 != v
                                    {
                                        v = i as i32;
                                        emit(v, out);
                                    }
                                }
                            });
                        });
                    }
                } else {
                    // ComboBox with type-ahead for > 4 options.
                    let selected = options
                        .get(usize::try_from(v).unwrap_or(0))
                        .map(String::as_str)
                        .unwrap_or_default();
                    egui::ComboBox::from_id_salt(("choice", param_name.as_str()))
                        .width(ui.available_width())
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            for (i, option) in options.iter().enumerate() {
                                if ui
                                    .selectable_label(i as i32 == v, option.as_str())
                                    .clicked()
                                {
                                    v = i as i32;
                                    emit(v, out);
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
                let label_w = (ui.available_width() - 48.0).max(40.0);
                ui.allocate_ui_with_layout(
                    vec2(label_w, 0.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(super::layer_stack::humanize(param_name))
                                    .font(theme::medium_font())
                                    .color(palette.text_primary),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let resp = color_edit_button_srgba(ui, &mut color, alpha);
                    // `color_edit_button_srgba` strokes with `widgets.inactive.bg_fill`,
                    // which hides white swatches on white Light-Mode cards.
                    ui.painter().rect_stroke(
                        resp.rect,
                        2.0,
                        Stroke::new(1.0, palette.border_strong),
                        StrokeKind::Inside,
                    );
                    if resp.changed() {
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
            });
        }

        WidgetSpec::Vec2Rect { .. } | WidgetSpec::FilePicker { .. } => {
            render_placement_or_file(ui, strings, spec, out, actions);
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
    actions: &mut Vec<InspectorAction>,
) {
    let palette = theme::palette_for(ui.ctx());
    let warn_fg = ui.visuals().warn_fg_color;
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

            // Synchronized keyboard-editable X / Y / W / H fields in sunken mono wells.
            ui.scope(|ui| {
                let visuals = &mut ui.style_mut().visuals;
                visuals.widgets.inactive.bg_fill = palette.bg_sunken;
                visuals.widgets.inactive.weak_bg_fill = palette.bg_sunken;
                visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, palette.rim_outer);
                visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
                ui.style_mut().override_text_style = Some(egui::TextStyle::Monospace);

                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(strings.get(StrKey::AxisFieldX))
                            .font(theme::caption_font())
                            .color(palette.text_secondary),
                    );
                    if ui.add(DragValue::new(&mut pos[0]).speed(0.01)).changed() {
                        changed = true;
                    }
                    ui.add_space(theme::spacing::SM);
                    ui.label(
                        egui::RichText::new(strings.get(StrKey::AxisFieldY))
                            .font(theme::caption_font())
                            .color(palette.text_secondary),
                    );
                    if ui.add(DragValue::new(&mut pos[1]).speed(0.01)).changed() {
                        changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(strings.get(StrKey::AxisFieldW))
                            .font(theme::caption_font())
                            .color(palette.text_secondary),
                    );
                    if ui.add(DragValue::new(&mut size[0]).speed(0.01)).changed() {
                        changed = true;
                    }
                    ui.add_space(theme::spacing::SM);
                    ui.label(
                        egui::RichText::new(strings.get(StrKey::AxisFieldH))
                            .font(theme::caption_font())
                            .color(palette.text_secondary),
                    );
                    if ui.add(DragValue::new(&mut size[1]).speed(0.01)).changed() {
                        changed = true;
                    }
                });
            });

            // Aspect Lock pill toggle.
            let mut locked = *aspect_locked;
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(strings.get(StrKey::AspectLock))
                        .font(theme::medium_font())
                        .color(palette.text_primary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill_toggle(ui, &mut locked, strings.get(StrKey::AspectLock)).changed() {
                        out.push(UiCommand::SetGizmoAspectLock {
                            instance_id: *instance_id,
                            locked,
                        });
                    }
                });
            });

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
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::RectPreviewCaption))
                        .font(theme::caption_font())
                        .color(palette.text_muted),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
        }

        WidgetSpec::FilePicker {
            instance_id,
            param_name,
            extensions,
            value,
            warning,
        } => {
            ui.label(
                egui::RichText::new(super::layer_stack::humanize(param_name))
                    .font(theme::medium_font())
                    .color(palette.text_secondary),
            );
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                if extensions.iter().any(|ext| ext.eq_ignore_ascii_case("gif"))
                    && tactile_capsule_button(
                        ui,
                        strings.get(StrKey::FileSearchGif),
                        ButtonTone::Secondary,
                    )
                    .clicked()
                {
                    actions.push(InspectorAction::OpenGifSearch {
                        instance_id: *instance_id,
                        param_name: param_name.clone(),
                    });
                }
                if tactile_capsule_button(
                    ui,
                    strings.get(StrKey::FileChoose),
                    ButtonTone::Secondary,
                )
                .clicked()
                {
                    out.push(UiCommand::RequestLayerFilePick {
                        instance_id: *instance_id,
                        param_name: param_name.clone(),
                    });
                }
                if value.is_some()
                    && tactile_button(ui, strings.get(StrKey::FileClear), ButtonTone::Ghost)
                        .clicked()
                {
                    out.push(UiCommand::SetLayerParam {
                        instance_id: *instance_id,
                        name: param_name.clone(),
                        value: ParamValue::File(None),
                    });
                }
            });
            sunken_well(ui, 8.0, |ui| {
                ui.set_width(ui.available_width());
                match value {
                    Some(path) => {
                        let name = path
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        let full = path.display().to_string();
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(name)
                                    .font(theme::mono_font())
                                    .color(palette.text_primary),
                            )
                            .truncate(),
                        )
                        .on_hover_text(full);
                    }
                    None => {
                        ui.label(
                            egui::RichText::new(strings.get(StrKey::FileBuiltinPlaceholder))
                                .font(theme::caption_font())
                                .color(palette.text_muted),
                        );
                    }
                }
            });
            if let Some(warning) = warning {
                ui.colored_label(
                    warn_fg,
                    egui::RichText::new(warning.as_str()).font(theme::caption_font()),
                );
            }
        }

        _ => {}
    }
}

/// Synchronized 16:9 mini-preview box: the layer rect drawn in output space
/// (top-left anchor, normalized coords) inside a sunken 16:9 frame.
fn mini_preview(ui: &mut Ui, pos: [f32; 2], size: [f32; 2]) {
    let palette = theme::palette_for(ui.ctx());
    let width = ui.available_width().min(196.0);
    let height = width * 9.0 / 16.0;
    let (frame_rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(frame_rect, 8.0, palette.bg_sunken);
    painter.rect_stroke(
        frame_rect,
        8.0,
        Stroke::new(1.0, palette.rim_outer),
        StrokeKind::Inside,
    );
    let inner = Rect::from_min_size(
        pos2(
            frame_rect.left() + pos[0] * frame_rect.width(),
            frame_rect.top() + pos[1] * frame_rect.height(),
        ),
        vec2(size[0] * frame_rect.width(), size[1] * frame_rect.height()),
    );
    painter.rect_filled(inner, 3.0, palette.accent_signal);
}

// ---------------------------------------------------------------------------
// Global view (no layer selected)
// ---------------------------------------------------------------------------

/// Global view inside the `Inspector` tab when no layer is selected.
fn global_view(
    ui: &mut Ui,
    strings: &StringTable,
    _ctrl: &AppController,
    out: &mut Vec<UiCommand>,
    _actions: &mut Vec<InspectorAction>,
) {
    elevated_card(ui, theme::CARD_PADDING, false, |ui| {
        ui.set_width(ui.available_width());
        if tactile_button(
            ui,
            strings.get(StrKey::ActionResetAllDefaults),
            ButtonTone::Secondary,
        )
        .clicked()
        {
            out.push(UiCommand::ResetAllDefaults);
        }
    });
}

/// Right-rail `AI Models` tab: elevated status/quality card + 5-tier model
/// cards where each row shows strictly ONE 2.5D pill CTA:
/// `[Activate | Disable | Setup]`.
fn ai_models_tab(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<InspectorAction>,
) {
    let palette = theme::palette_for(ui.ctx());
    let warn_fg = ui.visuals().warn_fg_color;
    let error_fg = ui.visuals().error_fg_color;

    // Surface model-load errors (and the Install Dependencies CTA) at the top
    // of the AI Models tab so users do not miss them below the model list.
    let ctrl_err = ctrl.model_error();
    let telem_err = vm.ai_telemetry.last_error.as_deref();
    if ctrl_err.is_some() || telem_err.is_some() {
        egui::Frame::new()
            .fill(palette.state_error_bg)
            .stroke(Stroke::new(1.0, palette.state_error))
            .corner_radius(theme::RADIUS_CARD)
            .inner_margin(theme::CARD_PADDING)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = theme::spacing::SM;
                let mut needs_deps = false;
                if let Some(err) = ctrl_err {
                    needs_deps |= super::is_dependency_error(err);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(err)
                                .font(theme::caption_font())
                                .color(error_fg),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
                if let Some(err) = telem_err {
                    needs_deps |= super::is_dependency_error(err);
                    if ctrl_err != Some(err) {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(err)
                                    .font(theme::caption_font())
                                    .color(error_fg),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                }
                if needs_deps && super::install_deps_button(ui, strings) {
                    out.push(UiCommand::LaunchSystemSetup);
                }
            });
    }

    // --- AI Engine status & Mask Quality card ---
    elevated_card(ui, theme::CARD_PADDING, false, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = theme::spacing::SM;

        ui.label(
            egui::RichText::new(strings.get(StrKey::AiEngineSection))
                .font(theme::semibold_font())
                .color(palette.text_primary),
        );
        if vm.ai_telemetry.model_loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.colored_label(
                    palette.state_info,
                    egui::RichText::new(strings.get(StrKey::AiStatusLoading))
                        .font(theme::caption_font()),
                );
            });
        } else if !ctrl.effective_requires_matting() {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::AiStatusIdle))
                        .font(theme::caption_font())
                        .color(palette.text_muted),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
        } else if vm.cpu_ep_clamped {
            ui.colored_label(
                palette.state_info,
                egui::RichText::new(strings.get(StrKey::AiStatusCpuFallback))
                    .font(theme::caption_font()),
            );
        } else if let Some(ep) = vm.ai_telemetry.active_ep {
            let ms = vm.ai_telemetry.inference_ns as f32 / 1_000_000.0;
            ui.colored_label(
                palette.accent_signal_text,
                egui::RichText::new(format!("{ep} · {ms:.1} ms")).font(theme::mono_font()),
            );
        } else {
            ui.colored_label(
                warn_fg,
                egui::RichText::new(strings.get(StrKey::DiagNoGpuProvider))
                    .font(theme::caption_font()),
            );
        }

        ui.add_space(theme::spacing::XS);
        ui.label(
            egui::RichText::new(strings.get(StrKey::MaskQualitySection))
                .font(theme::semibold_font())
                .color(palette.text_primary),
        );
        let mut input = if vm.cpu_ep_clamped {
            256u32
        } else {
            ctrl.prefs().model_input
        };
        let detailed_enabled = !vm.cpu_ep_clamped;
        if detailed_enabled && ui.available_width() >= 224.0 {
            let presets = [
                (256u32, strings.get(StrKey::MaskQualityFast)),
                (512u32, strings.get(StrKey::MaskQualityDetailed)),
            ];
            if segmented_tabs(ui, &mut input, &presets) {
                let preset = if input == 512 {
                    ModelInputPreset::M512
                } else {
                    ModelInputPreset::M256
                };
                out.push(UiCommand::SetModelInputPreset(preset));
            }
        } else {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = theme::spacing::XS;
                if ui
                    .radio_value(&mut input, 256, strings.get(StrKey::MaskQualityFast))
                    .changed()
                {
                    out.push(UiCommand::SetModelInputPreset(ModelInputPreset::M256));
                }
                if ui
                    .add_enabled(
                        detailed_enabled,
                        egui::RadioButton::new(
                            input == 512,
                            strings.get(StrKey::MaskQualityDetailed),
                        ),
                    )
                    .clicked()
                    && detailed_enabled
                {
                    out.push(UiCommand::SetModelInputPreset(ModelInputPreset::M512));
                }
            });
        }
        if vm.cpu_ep_clamped {
            status_pill(
                ui,
                strings.get(StrKey::M256ClampBadge),
                palette.bg_sunken,
                palette.state_info,
            );
        }
        if let Some((w, h)) = vm.ai_telemetry.active_model_input_size {
            let is_custom = vm.ai_telemetry.active_model_id.as_deref() == Some("custom")
                || ctrl.prefs().model_id == "custom";
            if w != input || h != input {
                ui.colored_label(
                    palette.state_info,
                    egui::RichText::new(strings.model_native_overrides(w, h, input))
                        .font(theme::mono_font()),
                );
            } else if is_custom {
                ui.label(
                    egui::RichText::new(strings.model_native(w, h))
                        .font(theme::mono_font())
                        .color(palette.text_muted),
                );
            }
        }
    });

    ui.spacing_mut().item_spacing.y = theme::spacing::SM;

    ui.label(
        egui::RichText::new(strings.get(StrKey::MattingModelsHeader))
            .font(theme::semibold_font())
            .color(palette.text_primary),
    );
    if tactile_button(
        ui,
        strings.get(StrKey::ModelActionOpenManager),
        ButtonTone::Secondary,
    )
    .clicked()
    {
        actions.push(InspectorAction::OpenModelManager(None));
    }

    // --- Models ordered: Best Quality > Balanced > Fast > Low-Tier > Custom .onnx ---
    enum RightPaneModel<'a> {
        Catalog(&'a greencam_ai::catalog::CatalogModelEntry),
        Rvm,
        Custom,
    }
    let tier_rank = |tier: ModelTier| match tier {
        ModelTier::Quality => 0u8,
        ModelTier::Balanced => 1,
        ModelTier::BalancedFast => 2,
        ModelTier::LowTierCpu => 3,
    };
    let mut ordered: Vec<(u8, RightPaneModel<'_>)> = DOWNLOADABLE_CATALOG
        .iter()
        .filter(|e| e.visible_in_ui)
        .map(|entry| (tier_rank(entry.tier), RightPaneModel::Catalog(entry)))
        .collect();
    ordered.push((tier_rank(RVM_GUIDED_DESCRIPTOR.tier), RightPaneModel::Rvm));
    ordered.push((4, RightPaneModel::Custom));
    ordered.sort_by_key(|(rank, _)| *rank);

    for (_, item) in ordered {
        match item {
            RightPaneModel::Catalog(entry) => {
                let installed = vm
                    .ai_telemetry
                    .installed_models
                    .iter()
                    .any(|id| id == entry.id);
                let active = ctrl.prefs().model_id == entry.id
                    || vm.ai_telemetry.active_model_id.as_deref() == Some(entry.id);
                let tier_key = match entry.tier {
                    ModelTier::Quality => StrKey::ModelTierBestQuality,
                    ModelTier::BalancedFast => StrKey::ModelTierFast,
                    ModelTier::Balanced => StrKey::ModelTierBalanced,
                    ModelTier::LowTierCpu => StrKey::ModelTierLowTier,
                };
                let subtitle = format!("{} - {}", entry.display_name, entry.license);
                let dl_state = vm.ai_telemetry.download_states.get(entry.id);
                let ready = installed
                    && !matches!(
                        dl_state,
                        Some(
                            ModelDownloadState::Downloading { .. }
                                | ModelDownloadState::Verifying
                                | ModelDownloadState::Converting { .. }
                                | ModelDownloadState::Failed(_)
                        )
                    );
                compact_model_row(
                    ui,
                    entry.id,
                    strings.get(tier_key),
                    &subtitle,
                    None,
                    ready,
                    active,
                    vm.ai_telemetry.model_loading,
                    dl_state,
                    strings,
                    out,
                    actions,
                );
            }
            RightPaneModel::Rvm => {
                let rvm_id = RVM_GUIDED_DESCRIPTOR.id;
                let dl_state = vm.ai_telemetry.download_states.get(rvm_id);
                let file_present = vm
                    .ai_telemetry
                    .installed_models
                    .iter()
                    .any(|id| id == rvm_id)
                    || ctrl
                        .prefs()
                        .rvm_onnx_path
                        .as_ref()
                        .is_some_and(|p| p.is_file());
                let active = ctrl.prefs().model_id == rvm_id
                    || vm.ai_telemetry.active_model_id.as_deref() == Some(rvm_id);
                let ready = file_present
                    && !matches!(
                        dl_state,
                        Some(
                            ModelDownloadState::Downloading { .. }
                                | ModelDownloadState::Verifying
                                | ModelDownloadState::Converting { .. }
                                | ModelDownloadState::Failed(_)
                        )
                    );
                let subtitle = format!(
                    "{} - {}",
                    strings.get(StrKey::RvmCardTitle),
                    RVM_GUIDED_DESCRIPTOR.license
                );
                let tier_key = match RVM_GUIDED_DESCRIPTOR.tier {
                    ModelTier::Quality => StrKey::ModelTierBestQuality,
                    ModelTier::Balanced => StrKey::ModelTierBalanced,
                    ModelTier::BalancedFast => StrKey::ModelTierFast,
                    ModelTier::LowTierCpu => StrKey::ModelTierLowTier,
                };
                compact_model_row(
                    ui,
                    rvm_id,
                    strings.get(tier_key),
                    &subtitle,
                    None,
                    ready,
                    active,
                    vm.ai_telemetry.model_loading,
                    dl_state,
                    strings,
                    out,
                    actions,
                );
            }
            RightPaneModel::Custom => {
                let custom_id = "custom";
                let dl_state = vm.ai_telemetry.download_states.get(custom_id);
                let file_present = vm
                    .ai_telemetry
                    .installed_models
                    .iter()
                    .any(|id| id == custom_id)
                    || ctrl
                        .prefs()
                        .custom_onnx_path
                        .as_ref()
                        .is_some_and(|p| p.is_file());
                let active = ctrl.prefs().model_id == custom_id
                    || vm.ai_telemetry.active_model_id.as_deref() == Some(custom_id);
                let ready = file_present
                    && !matches!(
                        dl_state,
                        Some(
                            ModelDownloadState::Downloading { .. }
                                | ModelDownloadState::Verifying
                                | ModelDownloadState::Converting { .. }
                                | ModelDownloadState::Failed(_)
                        )
                    );
                let base_subtitle = ctrl
                    .prefs()
                    .custom_onnx_path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map_or_else(
                        || strings.get(StrKey::CustomOnnxNone).to_owned(),
                        |n| n.to_string_lossy().into_owned(),
                    );
                let subtitle = match (active && ready, vm.ai_telemetry.active_model_input_size) {
                    (true, Some((w, h))) => format!("{base_subtitle} · {w}×{h}"),
                    _ => base_subtitle,
                };
                compact_model_row(
                    ui,
                    custom_id,
                    strings.get(StrKey::ModelModalCustomTitle),
                    &subtitle,
                    None,
                    ready,
                    active,
                    vm.ai_telemetry.model_loading,
                    dl_state,
                    strings,
                    out,
                    actions,
                );
            }
        }
    }

    if tactile_button(
        ui,
        strings.get(StrKey::ActionResetAllDefaults),
        ButtonTone::Secondary,
    )
    .clicked()
    {
        out.push(UiCommand::ResetAllDefaults);
    }
}

#[allow(clippy::too_many_arguments)]
fn compact_model_row(
    ui: &mut Ui,
    model_id: &str,
    condition: &str,
    subtitle: &str,
    notice: Option<&str>,
    ready: bool,
    active: bool,
    model_loading: bool,
    dl_state: Option<&ModelDownloadState>,
    strings: &StringTable,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<InspectorAction>,
) {
    let palette = theme::palette_for(ui.ctx());
    let warn_fg = ui.visuals().warn_fg_color;
    let error_fg = ui.visuals().error_fg_color;

    ui.push_id(model_id, |ui| {
        elevated_card(ui, theme::CARD_PADDING, active && ready, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme::spacing::XS;

            // Top row: tier title on the left, strictly ONE 2.5D pill CTA on the right.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(condition)
                            .font(theme::semibold_font())
                            .color(palette.text_primary),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !ready {
                        if tactile_capsule_button(
                            ui,
                            strings.get(StrKey::ActionSetup),
                            ButtonTone::Secondary,
                        )
                        .clicked()
                        {
                            actions
                                .push(InspectorAction::OpenModelManager(Some(model_id.to_owned())));
                        }
                    } else if active {
                        if tactile_capsule_button(
                            ui,
                            strings.get(StrKey::ModelActionDisable),
                            ButtonTone::Secondary,
                        )
                        .clicked()
                        {
                            out.push(UiCommand::SelectModel(String::new()));
                        }
                    } else if tactile_capsule_button(
                        ui,
                        strings.get(StrKey::ModelActionUse),
                        ButtonTone::Primary,
                    )
                    .clicked()
                    {
                        out.push(UiCommand::SelectModel(model_id.to_owned()));
                    }
                });
            });
            ui.add(
                egui::Label::new(
                    egui::RichText::new(subtitle)
                        .font(theme::caption_font())
                        .color(palette.text_secondary),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            if active && ready {
                ui.label(
                    egui::RichText::new(strings.get(StrKey::ModelStateActive))
                        .font(theme::caption_font())
                        .color(palette.accent_signal_text),
                );
            }
            if let Some(state) = dl_state {
                match state {
                    ModelDownloadState::Downloading {
                        downloaded_bytes,
                        total_bytes,
                    } => {
                        let status = if *total_bytes > 0 {
                            let pct = ((*downloaded_bytes as f32 / *total_bytes as f32)
                                .clamp(0.0, 1.0)
                                * 100.0)
                                .round() as u32;
                            strings.model_downloading_pct(pct)
                        } else {
                            strings.get(StrKey::ModelDownloading).to_owned()
                        };
                        ui.colored_label(
                            palette.state_info,
                            egui::RichText::new(status).font(theme::mono_font()),
                        );
                    }
                    ModelDownloadState::Verifying => {
                        ui.colored_label(
                            palette.state_info,
                            egui::RichText::new(strings.get(StrKey::ModelStateVerifying))
                                .font(theme::caption_font()),
                        );
                    }
                    ModelDownloadState::Converting { stage, .. } => {
                        let text = if stage.is_empty() {
                            strings.get(StrKey::ModelStateConverting)
                        } else {
                            stage.as_str()
                        };
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(text)
                                    .font(theme::caption_font())
                                    .color(palette.state_info),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                    ModelDownloadState::Failed(err) => {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(err)
                                    .font(theme::caption_font())
                                    .color(error_fg),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                    ModelDownloadState::NotInstalled | ModelDownloadState::Installed => {}
                }
            }
            if active && model_loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.colored_label(
                        palette.state_info,
                        egui::RichText::new(strings.get(StrKey::AiStatusLoading))
                            .font(theme::caption_font()),
                    );
                });
            }
            if let Some(notice_text) = notice {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (icon_rect, _) = ui.allocate_exact_size(vec2(13.0, 13.0), Sense::hover());
                    theme::paint_icon(ui.painter(), icon_rect, theme::Icon::TriangleUp, warn_fg);
                    ui.colored_label(
                        warn_fg,
                        egui::RichText::new(notice_text).font(theme::caption_font()),
                    );
                });
            }
        });
    });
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

    // -------------------------------------------------------------------------
    // UX-11 (Task 13): the start screen's future-AI controls
    // -------------------------------------------------------------------------

    use super::super::{testutil, ShellData, ShellPass, StudioShell};
    use super::{theme, AppController, ParamValue, StrKey, UiCommand, UiViewModel};
    use greencam_core::SinkState;
    use std::sync::Arc;

    /// Shell fixture data for the global-view tests (no devices — the AI
    /// disclosure does not depend on enumeration). Mirrors the shell
    /// fixture in `panels::tests`.
    fn ux11_shell_data() -> ShellData {
        ShellData {
            cameras: Vec::new(),
            capture_modes: Vec::new(),
            sinks: Vec::new(),
            platform: greencam_core::HostPlatform::Linux,
            vcam_helper_available: false,
            camera_state: None,
            sink_state: SinkState::Ready,
            virtual_camera_live: false,
            preview: None,
            camera_selected: false,
            capture_dims: (1920, 1080),
            negotiated_codec: None,
            cadence: super::super::viewport::CadencePill::Idle,
            now_ms: 0,
            diag_data: super::super::diagnostics::DiagnosticsBarData::default(),
        }
    }

    /// A fresh controller over a temp settings root — no layers selected, so
    /// the inspector renders the global view.
    fn ux11_controller() -> (testutil::TempDir, AppController, testutil::SharedMock) {
        testutil::controller(SinkState::Ready)
    }

    /// Every AccessKit node whose bounds centre falls inside `rect` — the
    /// ux09 headless seam (label-role text rides in `value()`, control text
    /// in `label()`), extended with the disabled flag.
    fn ux11_nodes_in(out: &egui::FullOutput, rect: egui::Rect) -> Vec<(String, egui::Rect, bool)> {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                let text = node.label().or(node.value())?.to_owned();
                let b = node.bounds()?;
                let r = egui::Rect::from_two_pos(
                    egui::pos2(b.x0 as f32, b.y0 as f32),
                    egui::pos2(b.x1 as f32, b.y1 as f32),
                );
                (r.center().x >= rect.min.x
                    && r.center().x <= rect.max.x
                    && r.center().y >= rect.min.y
                    && r.center().y <= rect.max.y)
                    .then_some((text, r, node.is_disabled()))
            })
            .collect()
    }

    /// The headless fixtures one ux11 test drives across frames: a fresh
    /// context (AccessKit on) + the studio shell.
    struct Ux11Rig {
        ctx: egui::Context,
        shell: StudioShell,
    }

    impl Ux11Rig {
        fn new() -> Self {
            let ctx = egui::Context::default();
            theme::apply(&ctx);
            ctx.enable_accesskit();
            Self {
                ctx,
                shell: StudioShell::new(),
            }
        }

        /// One headless shell frame at the given window width + UI scale.
        fn frame(
            &mut self,
            ctrl: &AppController,
            vm: &Arc<UiViewModel>,
            width: f32,
            scale: f32,
            events: Vec<egui::Event>,
            pass: &mut ShellPass,
        ) -> egui::FullOutput {
            let data = ux11_shell_data();
            let ctx = &self.ctx;
            let shell = &mut self.shell;
            testutil::headless_root(ctx, width, 900.0, scale, events, |ui| {
                shell.run(ui, ctrl, vm, ctrl.strings(), &data, &[], pass)
            })
        }

        /// Switch to the `AI Models` tab and return the frame output + pane rect.
        fn open_ai_models_tab(
            &mut self,
            ctrl: &mut AppController,
            vm: &Arc<UiViewModel>,
            width: f32,
            scale: f32,
            pass: &mut ShellPass,
        ) -> (egui::FullOutput, egui::Rect) {
            let _ = ctrl.apply(UiCommand::SetRightRailTab(
                crate::app::command::RightRailTab::AiModels,
            ));
            let new_vm = ctrl.build_view_model(0);
            let _ = vm;
            let out = self.frame(ctrl, &new_vm, width, scale, Vec::new(), pass);
            let pane = pass.inspector_pane_rect.expect("Inspector pane");
            (out, pane)
        }
    }

    /// M6 acceptance: the Right Rail shows `[ Inspector | AI Models ]` tabs;
    /// `AI Models` renders the Model Manager button, all 3 permissive cards
    /// with Setup buttons, plus the RVM guided card with verbatim GPL-3.0 copy
    /// and ZERO Download button.
    #[test]
    fn ux11_inspector_ai_controls_live_behind_collapsed_m6_disclosure() {
        let (_dir, mut ctrl, _shared) = ux11_controller();
        assert!(ctrl.selected_layer().is_none());
        let vm = ctrl.build_view_model(0);
        let mut rig = Ux11Rig::new();
        let mut pass = ShellPass::default();

        // Inspector tab shows tab strip + Reset All to Defaults.
        let out = rig.frame(&ctrl, &vm, 1475.0, 1.0, Vec::new(), &mut pass);
        let pane = pass.inspector_pane_rect.expect("Inspector pane");
        let nodes = ux11_nodes_in(&out, pane);
        assert!(nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::RightRailInspector)));
        assert!(nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::RightRailAiModels)));
        assert!(nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::ActionResetAllDefaults)));

        // AI Models tab shows compact rows for visible catalog models + RVM + Custom .onnx,
        // each with strictly ONE [Activate | Disable | Setup] button (0 inline Download/Import/Go to download).
        let (out, pane) = rig.open_ai_models_tab(&mut ctrl, &vm, 1475.0, 1.0, &mut pass);
        let nodes = ux11_nodes_in(&out, pane);
        assert!(nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::ModelActionOpenManager)));
        let visible_entries: Vec<_> = greencam_ai::catalog::DOWNLOADABLE_CATALOG
            .iter()
            .filter(|e| e.visible_in_ui)
            .collect();
        for entry in &visible_entries {
            assert!(
                nodes.iter().any(|(l, _, _)| l.contains(entry.display_name)),
                "missing visible catalog card {}",
                entry.display_name
            );
        }
        assert!(nodes
            .iter()
            .any(|(l, _, _)| l.contains(ctrl.strings().get(StrKey::RvmCardTitle))));
        assert!(nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::ModelModalCustomTitle)));
        for entry in greencam_ai::catalog::DOWNLOADABLE_CATALOG
            .iter()
            .filter(|e| !e.visible_in_ui)
        {
            assert!(
                !nodes.iter().any(|(l, _, _)| l == entry.display_name),
                "hidden catalog card {} must not render",
                entry.display_name
            );
        }
        let setup_count = nodes
            .iter()
            .filter(|(l, _, _)| l == ctrl.strings().get(StrKey::ActionSetup))
            .count();
        assert_eq!(
            setup_count,
            visible_entries.len() + 2,
            "expected Setup on each visible catalog model + RVM + Custom .onnx when missing"
        );
        for forbidden in [
            StrKey::ModelActionDownload,
            StrKey::RvmGoToDownload,
            StrKey::RvmImportOnnx,
            StrKey::RvmChangeFile,
            StrKey::ModelActionUse,
            StrKey::ModelActionDisable,
        ] {
            let label = ctrl.strings().get(forbidden);
            assert!(
                !nodes.iter().any(|(l, _, _)| l == label),
                "sidebar AI Models tab must not render inline action {label:?}"
            );
        }
    }

    /// M6 acceptance: RVM row shows `Setup` when missing, `Disable` when active and present,
    /// and `Activate` when inactive and present — strictly one button per model row.
    #[test]
    fn ux11_inspector_weights_picker_renders_only_for_rvm() {
        let (dir, mut ctrl, _shared) = ux11_controller();
        let vm = ctrl.build_view_model(0);
        let mut rig = Ux11Rig::new();
        let mut pass = ShellPass::default();

        // Missing file -> Setup button only.
        let (out, pane) = rig.open_ai_models_tab(&mut ctrl, &vm, 1475.0, 1.0, &mut pass);
        let nodes = ux11_nodes_in(&out, pane);
        assert!(nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::ActionSetup)));
        assert!(!nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::RvmImportOnnx)));

        // Present + active -> Disable button.
        let fake_rvm = dir.path().join("rvm_mobilenetv3_fp16.onnx");
        std::fs::write(&fake_rvm, b"onnx").expect("write fake rvm");
        let mut prefs = ctrl.prefs().clone();
        prefs.model_id = greencam_ai::catalog::RVM_GUIDED_DESCRIPTOR.id.to_owned();
        prefs.rvm_onnx_path = Some(fake_rvm);
        let _ = ctrl.apply_device_prefs(prefs.clone());
        let (out, pane) = rig.open_ai_models_tab(&mut ctrl, &vm, 1475.0, 1.0, &mut pass);
        let nodes = ux11_nodes_in(&out, pane);
        assert!(nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::ModelActionDisable)));
        assert!(!nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::RvmChangeFile)));
        assert!(!nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::FileClear)));

        // Present + inactive -> Activate button.
        prefs.model_id.clear();
        let _ = ctrl.apply_device_prefs(prefs);
        let (out, pane) = rig.open_ai_models_tab(&mut ctrl, &vm, 1475.0, 1.0, &mut pass);
        let nodes = ux11_nodes_in(&out, pane);
        assert!(nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::ModelActionUse)));
        assert!(!nodes
            .iter()
            .any(|(l, _, _)| l == ctrl.strings().get(StrKey::ModelActionDisable)));
    }

    /// M6 acceptance: at the minimum rails (240/260 px) and at 100% / 200% scale,
    /// the AI Models tab renders every card without crossing the rail edges.
    #[test]
    fn ux11_inspector_ai_controls_never_clip_at_min_rails() {
        let pad = theme::spacing::SM;
        let eps = 1.5;
        for scale in [1.0, 2.0] {
            let (_dir, mut ctrl, _shared) = ux11_controller();
            let mut prefs = ctrl.prefs().clone();
            prefs.rail_widths = [240, 260];
            let _ = ctrl.apply_device_prefs(prefs);
            let vm = ctrl.build_view_model(0);
            let note = format!("rails 240/260, scale {scale}");
            let mut rig = Ux11Rig::new();
            let mut pass = ShellPass::default();
            let (out, pane) = rig.open_ai_models_tab(&mut ctrl, &vm, 1475.0, scale, &mut pass);
            assert_eq!(pane.width(), 260.0, "{note}: min Inspector rail width");
            for (label, r, _) in ux11_nodes_in(&out, pane) {
                assert!(
                    r.min.x >= pane.min.x + pad - eps,
                    "{note}: {label:?} touches the Inspector rail's left edge ({:.1} < {:.1})",
                    r.min.x,
                    pane.min.x + pad
                );
                assert!(
                    r.max.x <= pane.max.x - pad + eps,
                    "{note}: {label:?} crosses the Inspector rail's right edge ({:.1} > {:.1})",
                    r.max.x,
                    pane.max.x - pad
                );
            }
        }
    }

    // -----------------------------------------------------------------------
    // I5 (Task 14): plugin slider numeric editing (ui-ux §4.5, :223)
    // -----------------------------------------------------------------------

    /// The value box (AccessKit `SpinButton`) beside the slider labelled
    /// `label` — paired by vertical position. Ground truth from the tree
    /// probe: the common Layer-opacity slider ALSO renders a value box, so
    /// the manifest `strength` row cannot be found by role alone.
    fn slider_value_box(out: &egui::FullOutput, slider_label: &str) -> egui::Rect {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        let mut slider_y: Option<(f64, f64)> = None;
        let mut boxes: Vec<egui::Rect> = Vec::new();
        for (_id, node) in update.nodes.iter() {
            match node.role() {
                egui::accesskit::Role::Slider
                    if node.label().is_some_and(|l| l == slider_label) =>
                {
                    if let Some(b) = node.bounds() {
                        slider_y = Some((b.y0, b.y1));
                    }
                }
                egui::accesskit::Role::SpinButton => {
                    if let Some(b) = node.bounds() {
                        boxes.push(egui::Rect::from_min_max(
                            egui::pos2(b.x0 as f32, b.y0 as f32),
                            egui::pos2(b.x1 as f32, b.y1 as f32),
                        ));
                    }
                }
                _ => {}
            }
        }
        let (y0, y1) = slider_y.expect("the labelled slider node exists");
        boxes
            .into_iter()
            .find(|b| {
                let cy = b.center().y as f64;
                y0 <= cy && cy <= y1
            })
            .expect("the value box beside the slider")
    }

    fn key_press(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        }
    }

    /// The emitted `strength` slider value, if this frame emitted one.
    fn emitted_slider(out: &[UiCommand], layer: u64) -> Option<f32> {
        out.iter().find_map(|cmd| match cmd {
            UiCommand::SetLayerParam {
                instance_id,
                name,
                value: ParamValue::Slider(v),
            } if *instance_id == layer && name == "strength" => Some(*v),
            _ => None,
        })
    }

    /// One tint-color shell frame harness: controller + registered manifest
    /// + selected layer (so the inspector renders the `strength` param).
    fn i5_harness() -> (
        testutil::TempDir,
        AppController,
        u64,
        egui::Context,
        StudioShell,
        ShellData,
        Vec<greencam_plugin::manifest::PluginManifest>,
        ShellPass,
    ) {
        let dir = testutil::TempDir::new("ux14-i5");
        let manifest_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins")
            .join("tint-color.gcplug");
        let manifest = greencam_plugin::manifest::load_plugin_manifest(&manifest_path)
            .expect("tint-color manifest");
        let mut ctrl = AppController::new(
            Box::new(crate::app::port::MockPipeline::default()),
            crate::app::persistence::SettingsStore::with_root(dir.path().join("config")),
            greencam_core::HostPlatform::Linux,
        );
        ctrl.register_manifest(manifest.clone());
        let layer = ctrl.instantiate_layer("tint-color").expect("layer");
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        ctx.enable_accesskit();
        (
            dir,
            ctrl,
            layer,
            ctx,
            StudioShell::new(),
            ux11_shell_data(),
            vec![manifest],
            ShellPass::default(),
        )
    }

    /// I5 acceptance (typed path): a typed out-of-range value clamps on
    /// commit (focus loss) and the inline hint (frozen `ClampHintMax`)
    /// renders — ui-ux §4.5 :222.
    #[test]
    fn ux14_slider_typed_commit_clamps_with_hint() {
        let (_dir, mut ctrl, layer, ctx, mut shell, data, manifests, mut pass) = i5_harness();
        let mut vm = ctrl.build_view_model(0);
        macro_rules! frame {
            ($events:expr) => {
                testutil::headless_root(&ctx, 1475.0, 900.0, 1.0, $events, |ui| {
                    shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &manifests, &mut pass);
                })
            };
        }

        // Frame 1: locate the Strength value box in the tree.
        let f1 = frame!(Vec::new());
        let center = slider_value_box(&f1, "Strength").center();

        // Frames 2–3: click the box → keyboard edit mode, select-all armed.
        frame!(vec![
            egui::Event::PointerMoved(center),
            egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ]);
        frame!(vec![egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        }]);

        // Frame 4: type an out-of-range value (select-all → replaces
        // "0.50"). egui's value box updates while editing (the Slider
        // default), so the clamp + hint land on the typing frame.
        let f4 = frame!(vec![egui::Event::Text("99".to_string())]);
        let cmds = std::mem::take(&mut pass.inspector_commands);
        let v = emitted_slider(&cmds, layer).expect("SetLayerParam(strength) on clamp");
        assert!(
            (v - 1.0).abs() < 1e-6,
            "typed 99 clamps to max 1.0, got {v}"
        );
        let (hint_until, to_max) = shell
            .inspector
            .clamp_hint_until
            .get(&(layer, "strength".to_string()))
            .expect("clamp hint armed");
        assert!(*to_max, "the hint points at the max bound");
        assert!(
            *hint_until > std::time::Instant::now(),
            "deadline is in the future"
        );
        let pane = pass.inspector_pane_rect.expect("inspector pane");
        let hint = ctrl.strings().get(StrKey::ClampHintMax);
        assert!(
            ux11_nodes_in(&f4, pane)
                .iter()
                .any(|(text, ..)| text == hint),
            "hint renders inline ({hint:?})"
        );
        for cmd in cmds {
            ctrl.apply(cmd);
        }
        vm = ctrl.build_view_model(0);

        // Frame 5: Tab leaves the box; frame 6: the lost-focus commit
        // re-parses the buffer — the value is already clamped, so the
        // commit emits nothing new (no undo noise).
        frame!(vec![key_press(egui::Key::Tab)]);
        frame!(Vec::new());
        let cmds = std::mem::take(&mut pass.inspector_commands);
        assert!(
            emitted_slider(&cmds, layer).is_none(),
            "the commit of an already-clamped value emits nothing"
        );
    }

    /// I5 acceptance (keyboard path): ←/→ ±1 step, PageUp/PageDown ±10
    /// steps, Home/End min/max (ui-ux §4.5 :223); a key-driven edit that
    /// crosses a bound clamps and arms the hint. Frames chain through the
    /// controller (apply + view-model rebuild), as the real app does.
    #[test]
    fn ux14_slider_key_nudges_clamp_with_hint() {
        let (_dir, mut ctrl, layer, ctx, mut shell, data, manifests, mut pass) = i5_harness();
        let mut vm = ctrl.build_view_model(0);
        macro_rules! frame {
            ($events:expr) => {
                testutil::headless_root(&ctx, 1475.0, 900.0, 1.0, $events, |ui| {
                    shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &manifests, &mut pass);
                })
            };
        }
        // Frames 1–3: locate + click → the value box holds focus.
        let f1 = frame!(Vec::new());
        let center = slider_value_box(&f1, "Strength").center();
        frame!(vec![
            egui::Event::PointerMoved(center),
            egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
        ]);
        frame!(vec![egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        }]);

        // Frame 4: ArrowRight → +1 step (0.50 → 0.51).
        frame!(vec![key_press(egui::Key::ArrowRight)]);
        let cmds = std::mem::take(&mut pass.inspector_commands);
        let v = emitted_slider(&cmds, layer).expect("ArrowRight emits");
        assert!((v - 0.51).abs() < 1e-5, "ArrowRight = +1 step, got {v}");
        for cmd in cmds {
            ctrl.apply(cmd);
        }
        vm = ctrl.build_view_model(0);

        // Frame 5: PageUp → +10 steps (0.51 → 0.61).
        frame!(vec![key_press(egui::Key::PageUp)]);
        let cmds = std::mem::take(&mut pass.inspector_commands);
        let v = emitted_slider(&cmds, layer).expect("PageUp emits");
        assert!((v - 0.61).abs() < 1e-5, "PageUp = +10 steps, got {v}");
        for cmd in cmds {
            ctrl.apply(cmd);
        }
        vm = ctrl.build_view_model(0);

        // Frame 6: End → max (1.0).
        frame!(vec![key_press(egui::Key::End)]);
        let cmds = std::mem::take(&mut pass.inspector_commands);
        let v = emitted_slider(&cmds, layer).expect("End emits");
        assert!((v - 1.0).abs() < 1e-6, "End = max, got {v}");
        for cmd in cmds {
            ctrl.apply(cmd);
        }
        vm = ctrl.build_view_model(0);

        // Frame 7: ArrowRight at max → clamps, arms the hint, no emit.
        let f7 = frame!(vec![key_press(egui::Key::ArrowRight)]);
        let cmds = std::mem::take(&mut pass.inspector_commands);
        assert!(
            emitted_slider(&cmds, layer).is_none(),
            "a clamped nudge emits nothing (no undo noise)"
        );
        let (_, to_max) = shell
            .inspector
            .clamp_hint_until
            .get(&(layer, "strength".to_string()))
            .expect("clamp hint armed at max");
        assert!(*to_max, "the hint points at the max bound");
        let pane = pass.inspector_pane_rect.expect("inspector pane");
        let hint = ctrl.strings().get(StrKey::ClampHintMax);
        assert!(
            ux11_nodes_in(&f7, pane)
                .iter()
                .any(|(text, ..)| text == hint),
            "hint renders inline ({hint:?})"
        );

        // Frame 8: Home → min (0.0).
        frame!(vec![key_press(egui::Key::Home)]);
        let cmds = std::mem::take(&mut pass.inspector_commands);
        let v = emitted_slider(&cmds, layer).expect("Home emits");
        assert!((v - 0.0).abs() < 1e-6, "Home = min, got {v}");
        for cmd in cmds {
            ctrl.apply(cmd);
        }
        vm = ctrl.build_view_model(0);

        // Frame 9: ArrowLeft at min → clamps, arms the min hint, no emit.
        let f9 = frame!(vec![key_press(egui::Key::ArrowLeft)]);
        let cmds = std::mem::take(&mut pass.inspector_commands);
        assert!(
            emitted_slider(&cmds, layer).is_none(),
            "a clamped nudge emits nothing (no undo noise)"
        );
        let (_, to_max) = shell
            .inspector
            .clamp_hint_until
            .get(&(layer, "strength".to_string()))
            .expect("clamp hint armed at min");
        assert!(!*to_max, "the hint points at the min bound");
        let pane = pass.inspector_pane_rect.expect("inspector pane");
        let hint = ctrl.strings().get(StrKey::ClampHintMin);
        assert!(
            ux11_nodes_in(&f9, pane)
                .iter()
                .any(|(text, ..)| text == hint),
            "hint renders inline ({hint:?})"
        );
    }

    #[test]
    fn active_model_label_aligns_flush_left_with_heading_and_subtitle() {
        let (dir, mut ctrl, _shared) = ux11_controller();
        let fake_rvm = dir.path().join("rvm_mobilenetv3_fp16.onnx");
        std::fs::write(&fake_rvm, b"onnx").expect("write fake rvm");
        let mut prefs = ctrl.prefs().clone();
        prefs.model_id = greencam_ai::catalog::RVM_GUIDED_DESCRIPTOR.id.to_owned();
        prefs.rvm_onnx_path = Some(fake_rvm);
        let _ = ctrl.apply_device_prefs(prefs);
        let vm = ctrl.build_view_model(0);
        let mut rig = Ux11Rig::new();
        let mut pass = ShellPass::default();
        let (out, pane) = rig.open_ai_models_tab(&mut ctrl, &vm, 1475.0, 1.0, &mut pass);
        let nodes = ux11_nodes_in(&out, pane);
        let active_label = ctrl.strings().get(StrKey::ModelStateActive);
        let heading_label = ctrl.strings().get(StrKey::ModelTierBalanced);
        let subtitle_prefix = ctrl.strings().get(StrKey::RvmCardTitle);
        let active_rect = nodes
            .iter()
            .find(|(t, _, _)| t == active_label)
            .expect("Active label")
            .1;
        let heading_rect = nodes
            .iter()
            .find(|(t, _, _)| t == heading_label)
            .expect("Balanced heading")
            .1;
        let subtitle_rect = nodes
            .iter()
            .find(|(t, _, _)| t.starts_with(subtitle_prefix))
            .expect("RVM subtitle")
            .1;
        assert!(
            (active_rect.min.x - heading_rect.min.x).abs() <= 0.5,
            "Active x={} must match heading x={}",
            active_rect.min.x,
            heading_rect.min.x
        );
        assert!(
            (active_rect.min.x - subtitle_rect.min.x).abs() <= 0.5,
            "Active x={} must match subtitle x={}",
            active_rect.min.x,
            subtitle_rect.min.x
        );
    }

    #[test]
    fn long_slider_labels_stay_contained_and_above_controls() {
        use crate::frontend::egui::widgets::SLIDER_VALUE_PILL_H;
        use greencam_core::LayerKind;
        use greencam_plugin::manifest::{ParamDescriptor, PluginManifest};

        let dir = testutil::TempDir::new("long-slider-labels");
        let manifest = PluginManifest {
            id: "snow-weather".to_owned(),
            version: "1.0.0".to_owned(),
            api_version: greencam_core::HOST_API_VERSION,
            kind: Some(LayerKind::Filter),
            requires: vec!["matting".to_owned()],
            shaders: vec![],
            params: vec![
                ParamDescriptor::Slider {
                    name: "accumulate_speed".to_owned(),
                    index: 0,
                    min: 0.0,
                    max: 2.0,
                    default: 0.8,
                },
                ParamDescriptor::Slider {
                    name: "flake_size".to_owned(),
                    index: 1,
                    min: 0.5,
                    max: 2.0,
                    default: 1.0025,
                },
                ParamDescriptor::Slider {
                    name: "very_long_external_snow_parameter_label".to_owned(),
                    index: 2,
                    min: 0.0,
                    max: 10.0,
                    default: 3.5,
                },
                ParamDescriptor::Toggle {
                    name: "enable_automatic_accumulation_on_edges".to_owned(),
                    index: 3,
                    default: true,
                },
            ],
            assets: vec![],
            wasm: None,
            limits: None,
            name: Some("Snow Weather".to_owned()),
            publisher: None,
            description: None,
            released_at: None,
            icon: None,
            homepage: None,
            trusted: false,
        };

        let mut ctrl = AppController::new(
            Box::new(crate::app::port::MockPipeline::default()),
            crate::app::persistence::SettingsStore::with_root(dir.path().join("config")),
            greencam_core::HostPlatform::Linux,
        );
        ctrl.register_manifest(manifest.clone());
        let layer = ctrl.instantiate_layer("snow-weather").expect("layer");
        ctrl.apply(UiCommand::SelectLayer(Some(layer)));
        let vm = ctrl.build_view_model(0);
        let data = ux11_shell_data();
        let manifests = [manifest];
        let pad = theme::spacing::SM;
        let eps = 1.0;

        for (width, height, rail_widths, scale) in [
            (1475.0, 900.0, [280, 300], 1.0),
            (1300.0, 900.0, [280, 300], 1.0),
            (1024.0, 900.0, [280, 300], 1.0),
            (1475.0, 900.0, [240, 260], 2.0),
        ] {
            let mut prefs = ctrl.prefs().clone();
            prefs.rail_widths = rail_widths;
            let _ = ctrl.apply_device_prefs(prefs);

            let ctx = egui::Context::default();
            theme::apply(&ctx);
            ctx.enable_accesskit();
            let mut shell = StudioShell::new();
            let mut pass = ShellPass::default();
            let out = testutil::headless_root(&ctx, width, height, scale, Vec::new(), |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &manifests, &mut pass);
            });
            let pane = pass.inspector_pane_rect.expect("inspector pane");
            let note = format!("w={width} rails={rail_widths:?} scale={scale} pane={pane:?}");
            let update = out
                .platform_output
                .accesskit_update
                .as_ref()
                .expect("accesskit tree");

            // Check EVERY node (label, slider, spin button, toggle, Cutout Edge)
            // anchored inside the Inspector vertical band stays within the
            // horizontal rail bounds (including nodes that would have overflowed
            // past `pane.max.x`!).
            for (_, node) in &update.nodes {
                let Some(b) = node.bounds() else {
                    continue;
                };
                let r = egui::Rect::from_min_max(
                    egui::pos2(b.x0 as f32, b.y0 as f32),
                    egui::pos2(b.x1 as f32, b.y1 as f32),
                );
                if node.role() == egui::accesskit::Role::ScrollBar
                    || r.min.x < pane.min.x - 1.0
                    || r.center().y < pane.min.y
                    || r.center().y > pane.max.y
                {
                    continue;
                }
                let text = node.label().or(node.value()).unwrap_or("");
                assert!(
                    r.max.x <= pane.max.x - pad + eps,
                    "{note}: node {:?} ({text:?}) overflows right edge ({:.1} > {:.1})",
                    node.role(),
                    r.max.x,
                    pane.max.x - pad
                );
                assert!(
                    r.min.x >= pane.min.x + pad - eps,
                    "{note}: node {:?} ({text:?}) overflows left edge ({:.1} < {:.1})",
                    node.role(),
                    r.min.x,
                    pane.min.x + pad
                );
            }

            // Confirm manifest slider labels sit above their Slider tracks,
            // every slider track shares identical x-bounds (no staircase drift),
            // and every numeric value box aligns in one compact column.
            let mut slider_x_bounds: Vec<(f64, f64)> = Vec::new();
            let mut spin_x_bounds: Vec<(f64, f64, f64)> = Vec::new();
            for expected_label in [
                "Accumulate Speed",
                "Flake Size",
                "Very Long External Snow Parameter Label",
            ] {
                let label_rect = update
                    .nodes
                    .iter()
                    .find_map(|(_, n)| {
                        (n.role() == egui::accesskit::Role::Label
                            && n.value() == Some(expected_label))
                        .then_some(n.bounds())
                        .flatten()
                    })
                    .unwrap_or_else(|| panic!("{note}: missing label {expected_label:?}"));
                let slider_rect = update
                    .nodes
                    .iter()
                    .find_map(|(_, n)| {
                        (n.role() == egui::accesskit::Role::Slider
                            && n.label() == Some(expected_label))
                        .then_some(n.bounds())
                        .flatten()
                    })
                    .unwrap_or_else(|| panic!("{note}: missing slider {expected_label:?}"));
                assert!(
                    label_rect.y1 <= slider_rect.y0 + 1.0,
                    "{note}: label {expected_label:?} ({label_rect:?}) must be above slider ({slider_rect:?})"
                );
                slider_x_bounds.push((slider_rect.x0, slider_rect.x1));
                let spin_rect = update
                    .nodes
                    .iter()
                    .find_map(|(_, n)| {
                        (n.role() == egui::accesskit::Role::SpinButton)
                            .then_some(n.bounds())
                            .flatten()
                            .filter(|sb| {
                                let cy = (sb.y0 + sb.y1) * 0.5;
                                cy >= slider_rect.y0 - 2.0 && cy <= slider_rect.y1 + 2.0
                            })
                    })
                    .unwrap_or_else(|| panic!("{note}: missing SpinButton for {expected_label:?}"));
                spin_x_bounds.push((spin_rect.x0, spin_rect.x1, spin_rect.y1 - spin_rect.y0));
            }
            let (base_sx0, base_sx1) = slider_x_bounds[0];
            for (i, (x0, x1)) in slider_x_bounds.iter().enumerate() {
                assert!(
                    (x0 - base_sx0).abs() <= 0.5 && (x1 - base_sx1).abs() <= 0.5,
                    "{note}: slider {i} bounds ({x0:.1}, {x1:.1}) drifted from ({base_sx0:.1}, {base_sx1:.1})"
                );
            }
            let (base_vx0, base_vx1, base_vh) = spin_x_bounds[0];
            for (i, (x0, x1, h)) in spin_x_bounds.iter().enumerate() {
                assert!(
                    (x0 - base_vx0).abs() <= 0.5
                        && (x1 - base_vx1).abs() <= 0.5
                        && (h - base_vh).abs() <= 0.5,
                    "{note}: value box {i} ({x0:.1}, {x1:.1}, h={h:.1}) misaligned from ({base_vx0:.1}, {base_vx1:.1}, h={base_vh:.1})"
                );
                assert!(
                    *h <= f64::from(SLIDER_VALUE_PILL_H) + 1.0,
                    "{note}: value box {i} height {h:.1} exceeds compact pill height {SLIDER_VALUE_PILL_H}"
                );
            }
        }
    }
}
