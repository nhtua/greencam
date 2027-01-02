//! Layers & Look Rail panel (M5 plan Task 10, `ui-ux.md` §4.3).
//!
//! Pure presentation: reads [`UiViewModel`] + [`StringTable`] + [`AppController`]
//! read accessors, appends [`UiCommand`]s, and emits panel-local
//! [`LayerStackAction`]s for the layer-stack operations the frozen `UiCommand`
//! set cannot express (the Task 11 shell dispatches those to `AppController`
//! mutators). Zero inline user-facing string literals (all copy via
//! [`StrKey`]/[`StringTable`]); zero pipeline calls and no direct `std::fs`
//! (plugin icons decode through the Plugin Manager modal's cached resolver).
//!
//! Layout: Look header (dropdown + `*` dirty + Save/SaveAs/Revert/Rename/
//! Delete) → `"3 layers (2 on)"` count + `+ Add Layer` → unchanged-camera
//! caption (0 enabled) → compact 2-line rows (top = foreground) → `Σ layers`
//! footer.

use std::collections::HashMap;

use egui::{
    pos2, vec2, Align, Button, Color32, Event, Id, Key, Label, Layout, Popup, PopupAnchor,
    PopupCloseBehavior, Rect, RichText, Sense, Stroke, TextEdit, Ui,
};

use greencam_plugin::catalog::PluginListing;

use super::modals::CachedPluginIcon;
use crate::app::command::{LookAction, RightRailTab, UiCommand};
use crate::app::controller::{AppController, MAX_LAYERS};
use crate::app::diagnostics::{BadgeSource, FoldedDiagnostics};
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::persistence::DEFAULT_LOOK;
use crate::app::view_model::{LayerRowView, UiViewModel};
use crate::frontend::egui::theme;
use crate::frontend::egui::widgets::gradient::{soft_shadow, Elevation};
use crate::frontend::egui::widgets::{
    elevated_card, pill_dropdown, pill_toggle, sheet, sunken_well, tactile_button,
    tactile_capsule_button, tactile_painted_icon_button, ButtonTone,
};

/// Layer-stack operations the frozen `UiCommand` set cannot express. The
/// shell (Task 11) dispatches these to `AppController` mutators; panel code
/// never calls mutators itself (pure-presentation rule).
#[derive(Clone, Debug, PartialEq)]
pub enum LayerStackAction {
    /// Instantiate `plugin_id` at the end of the stack.
    AddLayer { plugin_id: String },
    /// Instantiate the built-in `Person Cutout` matting layer (M6).
    AddBuiltinPersonCutout,
    /// Instantiate the built-in `Background Blur` matting layer (M6).
    AddBuiltinBackgroundBlur,
    /// Remove layer `instance_id` (controller `remove_layer`).
    RemoveLayer { instance_id: u64 },
    /// Toggle enabled state of `instance_id` (controller `set_layer_enabled`).
    SetLayerEnabled { instance_id: u64, enabled: bool },
    /// Set opacity of `instance_id` in 0..=1.
    SetLayerOpacity { instance_id: u64, opacity: f32 },
    /// Move `instance_id` to `target` (0-based top-of-stack index).
    MoveLayer { instance_id: u64, target: usize },
    /// Duplicate `instance_id` (controller `duplicate_layer`).
    DuplicateLayer { instance_id: u64 },
    /// Rename the selected layer (controller `rename_layer`; label is a
    /// draft-private map — undo restores config, not the label).
    RenameLayer { name: String },
    /// Start a measured capture (Measure Δ button; controller
    /// `measure_delta_start` kicks off the T6 tracker and disables the layer
    /// for the baseline; phase reactions are runtime-owned).
    MeasureDelta,
    /// Re-enable a TDR-trapped shader (controller `re_enable_shader`).
    ReEnableShader { plugin_id: String },
    /// `Enter` on a focused row moves keyboard focus into the Inspector.
    FocusInspector,
    /// Open the Plugin Manager modal on the `Installed` tab.
    OpenPluginManager,
}

/// Inline Look-name editor modes (`ui-ux` §4.3 popover actions).
#[derive(Clone, Debug)]
pub enum LookEdit {
    /// `Save As…`: buffer holds the new name.
    SaveAs { buf: String },
    /// `Rename`: `from` is the saved Look being renamed.
    Rename { from: String, buf: String },
}

/// Persistent UI state for the Layers & Look rail (owned by the Task 11
/// shell across frames; the panel itself stays stateless between calls).
#[derive(Clone, Debug, Default)]
pub struct LayerStackState {
    /// Roving-tabindex focus: index into `vm.layers` (the whole list is
    /// 1 Tab stop — `ui-ux` §4.3 keyboard accessibility).
    pub roving_index: Option<usize>,
    /// Row grabbed for WAI-ARIA `Shift+Space` → `↑`/`↓` → `Space`/`Esc`.
    pub grabbed: Option<usize>,
    /// Inline Look-name editor (Save As / Rename).
    pub look_edit: Option<LookEdit>,
    /// Two-step inline confirm for Look delete: the Look awaiting it.
    pub pending_look_delete: Option<String>,
    /// Open per-row context menu: instance id of the row.
    pub context_menu_row: Option<u64>,
    /// Inline layer-name editor (finding 24): the row being renamed and its
    /// current buffer (seeded with the row's current label). `Enter` commits
    /// via [`LayerStackAction::RenameLayer`], `Escape` cancels.
    pub renaming: Option<(u64, String)>,
    /// Pointer-drag reorder in flight: (instance id, target rail index).
    pub dragging: Option<(u64, usize)>,
    /// Pointer Y offset from the dragged row's top edge at grab time.
    pub(crate) drag_grab_offset_y: f32,
    /// Dragged row's current visual top Y relative to the list top.
    pub(crate) drag_visual_y_rel: f32,
    /// Per-row animated visual top Y relative to the list top.
    pub(crate) row_y_rel: HashMap<u64, f32>,
    /// Cached per-row heights from the previous frame.
    pub(crate) row_heights: HashMap<u64, f32>,
    /// Last-frame row geometry (drag insertion math reads the previous
    /// frame's rects).
    pub last_row_rects: Vec<(u64, Rect)>,
    /// AccessKit announcement text for the shell (reorder announcements).
    pub last_announcement: Option<String>,
    /// Decoded plugin-icon textures for the rail rows (shared cache type
    /// with the Plugin Manager modal; bounded by the installed plugin set).
    pub(crate) icon_cache: HashMap<String, CachedPluginIcon>,
}

/// Corner radius for layer icon / monogram chips (concentric inside `RADIUS_CARD`).
const ICON_CHIP_RADIUS: f32 = 6.0;

/// Full-width, single-line, uniform-height menu row button for Look and Layer popups.
fn menu_item_button(ui: &mut Ui, label: &str, enabled: bool) -> egui::Response {
    let btn = Button::selectable(false, RichText::new(label).font(theme::medium_font()))
        .wrap_mode(egui::TextWrapMode::Extend)
        .min_size(vec2(0.0, theme::MIN_HIT_TARGET));
    ui.add_enabled(enabled, btn)
}

/// Circular 2.5D icon-only menu button (`≥ 28×28 pt`, AccessKit name + tooltip)
/// opening a frosted [`Popup`] menu that closes on click inside.
fn circular_menu_button(
    ui: &mut Ui,
    id: Id,
    icon: theme::Icon,
    name: &str,
    tooltip: &str,
    add_contents: impl FnOnce(&mut Ui),
) -> egui::Response {
    let mut open = ui.data_mut(|d| d.get_temp::<bool>(id).unwrap_or(false));
    let resp = tactile_painted_icon_button(ui, icon, name, tooltip, ButtonTone::Secondary);
    if resp.clicked() {
        open = !open;
    }
    if open {
        let mut open_mut = open;
        Popup::new(
            id,
            ui.ctx().clone(),
            PopupAnchor::from(&resp),
            ui.layer_id(),
        )
        .open_bool(&mut open_mut)
        .close_behavior(PopupCloseBehavior::CloseOnClick)
        .frame(sheet::dropdown_frame(ui.ctx()))
        .show(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.set_min_width(150.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.with_layout(Layout::top_down_justified(Align::Min), add_contents);
        });
        open = open_mut;
    }
    ui.data_mut(|d| d.insert_temp(id, open));
    resp
}

/// Humanize a plugin slug for display (`tint-color` → `Tint Color`). The
/// controller's humanizer is private, so panels do it locally (pure string
/// transform, no I/O). Last-resort fallback only — the manifest's
/// author-defined `name` wins via [`AppController::plugin_display_name`].
pub(crate) fn humanize(slug: &str) -> String {
    slug.split(['-', '_', '.'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<String>>()
        .join(" ")
}

/// Paint a plugin icon centered in `slot`, preserving its aspect ratio
/// (fit inside the square; upscaled when the source is smaller). Drawn with
/// the same 4 px corner radius as the monogram chip so both slots round alike.
fn paint_rail_icon(painter: &egui::Painter, slot: Rect, tex: &egui::TextureHandle) {
    let [w, h] = tex.size();
    if w == 0 || h == 0 {
        return;
    }
    let scale = (slot.width() / w as f32).min(slot.height() / h as f32);
    let icon_rect = Rect::from_center_size(slot.center(), vec2(w as f32 * scale, h as f32 * scale));
    // A textured RectShape — how egui's Image widget draws corner_radius != 0
    // (its rounded path is filled with the texture via fill_with_uv). The fill
    // color is the texture tint: WHITE = untinted, matching Painter::image.
    painter.add(
        egui::epaint::RectShape::filled(icon_rect, ICON_CHIP_RADIUS, Color32::WHITE)
            .with_texture(tex.id(), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
    );
}

/// The installed-plugin listing for `plugin_id` — the rail's icon source
/// (absolute `PluginIconRef::LocalFile` paths come from the plugin manager
/// view). `None` for unknown/uninstalled ids.
#[must_use]
pub(crate) fn rail_listing<'a>(vm: &'a UiViewModel, plugin_id: &str) -> Option<&'a PluginListing> {
    vm.plugin_manager
        .installed_listings
        .iter()
        .find(|listing| listing.id == plugin_id)
}

/// The display name a rail row shows: the user's rename if set, else the
/// manifest's author-defined `name` (humanized id only as last resort).
/// Feeds the row label, its tooltip, and every announcement.
fn row_display_name(ctrl: &AppController, row: &LayerRowView) -> String {
    ctrl.layer_label(row.instance_id)
        .map(str::to_owned)
        .unwrap_or_else(|| ctrl.plugin_display_name(&row.plugin_id))
}

/// Render the Layers & Look rail content into `ui` (`ui-ux` §4.3).
#[allow(clippy::too_many_arguments)]
pub fn render(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    folded: &FoldedDiagnostics,
    state: &mut LayerStackState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<LayerStackAction>,
) {
    // Ensure named font families (`medium` / `semibold`) are bound even if a
    // caller rendered into a bare `egui::Context::default()`. Guarded by an
    // init-once temp flag, so steady-state frames pay a single boolean lookup.
    theme::install_fonts(ui.ctx());
    let palette = theme::palette_for(ui.ctx());
    handle_keyboard(ui, vm, strings, ctrl, state, out, actions);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = theme::spacing::SM;
        look_header(ui, strings, ctrl, state, out);
        // Subtle 1 physical-px hairline between the Look header and the stack.
        let (sep_rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width().max(1.0), 1.0), Sense::hover());
        let hair = theme::physical_hairline(1.0, ui.ctx().pixels_per_point());
        let y = theme::snap_to_physical(sep_rect.center().y, ui.ctx().pixels_per_point());
        ui.painter().line_segment(
            [pos2(sep_rect.left(), y), pos2(sep_rect.right(), y)],
            Stroke::new(hair, palette.border_subtle),
        );
        stack_controls(ui, vm, strings, actions);
        let enabled = vm.layers.iter().filter(|row| row.enabled).count();
        if enabled == 0 {
            ui.label(
                RichText::new(strings.empty_state_card(0.0))
                    .font(theme::caption_font())
                    .color(palette.text_muted),
            );
        }
        if !vm.layers.is_empty() {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = theme::spacing::SM;
                layer_list(ui, vm, strings, ctrl, folded, state, out, actions);
                rail_footer(ui, strings, ctrl, vm, folded, out);
            });
        }
    });
}

// ---------------------------------------------------------------------------
// Keyboard (roving tabindex — the whole list is 1 Tab stop)
// ---------------------------------------------------------------------------

/// Process keyboard events while a layer row owns focus: `↑`/`↓` move the
/// roving selection, `Space` toggles enabled, `Shift+Space` grabs for
/// WAI-ARIA reorder (`↑`/`↓` move, `Space` drops, `Esc` cancels), `Alt+↑/↓`
/// quick-moves, `Delete` removes, `Enter` focuses the Inspector
/// (`ui-ux` §4.3 "Keyboard & Drag Accessibility").
fn handle_keyboard(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    state: &mut LayerStackState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<LayerStackAction>,
) {
    let Some(idx) = state.roving_index else {
        return;
    };
    let Some(row) = vm.layers.get(idx) else {
        state.roving_index = None;
        return;
    };
    let row_id = Id::new(("layer_row", row.instance_id));
    if ui.ctx().memory(|m| m.focused()) != Some(row_id) {
        return;
    }

    let events: Vec<Event> = ui.ctx().input(|i| i.events.to_vec());
    for event in events {
        let Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            continue;
        };
        match key {
            Key::ArrowUp => {
                if modifiers.alt {
                    reorder(vm, strings, ctrl, state, actions, idx, -1);
                } else if state.grabbed.is_some() {
                    reorder(vm, strings, ctrl, state, actions, idx, -1);
                    state.grabbed = Some(clamp_index(idx as isize - 1, vm.layers.len()));
                } else {
                    move_roving(vm, state, out, -1);
                }
            }
            Key::ArrowDown => {
                if modifiers.alt {
                    reorder(vm, strings, ctrl, state, actions, idx, 1);
                } else if state.grabbed.is_some() {
                    reorder(vm, strings, ctrl, state, actions, idx, 1);
                    state.grabbed = Some(clamp_index(idx as isize + 1, vm.layers.len()));
                } else {
                    move_roving(vm, state, out, 1);
                }
            }
            Key::Space => {
                if modifiers.shift {
                    if state.grabbed.is_none() {
                        state.grabbed = Some(idx);
                    } else {
                        state.grabbed = None;
                    }
                } else if state.grabbed.is_some() {
                    state.grabbed = None;
                } else {
                    actions.push(LayerStackAction::SetLayerEnabled {
                        instance_id: row.instance_id,
                        enabled: !row.enabled,
                    });
                }
            }
            Key::Delete | Key::Backspace => {
                actions.push(LayerStackAction::RemoveLayer {
                    instance_id: row.instance_id,
                });
                state.roving_index = None;
            }
            Key::Enter => actions.push(LayerStackAction::FocusInspector),
            Key::Escape => state.grabbed = None,
            _ => {}
        }
    }
}

fn clamp_index(index: isize, len: usize) -> usize {
    index.clamp(0, len.saturating_sub(1) as isize) as usize
}

fn move_roving(
    vm: &UiViewModel,
    state: &mut LayerStackState,
    out: &mut Vec<UiCommand>,
    delta: isize,
) {
    let Some(idx) = state.roving_index else {
        return;
    };
    let next = clamp_index(idx as isize + delta, vm.layers.len());
    state.roving_index = Some(next);
    if let Some(row) = vm.layers.get(next) {
        out.push(UiCommand::SelectLayer(Some(row.instance_id)));
    }
}

/// Emit a reorder action + AccessKit announcement (`ui-ux` §4.3: `"Moved
/// Tint Color to position 2 of 3"`). Consecutive presses queue actions; the
/// shell applies them in order.
fn reorder(
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    state: &mut LayerStackState,
    actions: &mut Vec<LayerStackAction>,
    from: usize,
    delta: isize,
) {
    let total = vm.layers.len();
    let target = clamp_index(from as isize + delta, total);
    if target == from {
        return;
    }
    if let Some(row) = vm.layers.get(from) {
        actions.push(LayerStackAction::MoveLayer {
            instance_id: row.instance_id,
            target,
        });
        state.last_announcement =
            Some(strings.moved_to_position(&row_display_name(ctrl, row), target + 1, total));
        state.roving_index = Some(target);
    }
}

// ---------------------------------------------------------------------------
// Look header
// ---------------------------------------------------------------------------

fn look_header(
    ui: &mut Ui,
    strings: &StringTable,
    ctrl: &AppController,
    state: &mut LayerStackState,
    out: &mut Vec<UiCommand>,
) {
    let palette = theme::palette_for(ui.ctx());
    let current = ctrl.look_name().to_owned();
    let dirty = ctrl.is_dirty();

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::spacing::XS;

        let mut options = vec![DEFAULT_LOOK.to_owned()];
        if let Ok(looks) = ctrl.list_looks() {
            for name in looks {
                if name != DEFAULT_LOOK && !options.contains(&name) {
                    options.push(name);
                }
            }
        }

        // Hide the header `Save` pill while the inline Look-name editor is
        // open so its `Save` button remains the single unambiguous action.
        let show_header_save = state.look_edit.is_none();
        let save_label = strings.get(StrKey::ToolbarSave);
        let save_w = if show_header_save {
            let galley = ui.painter().layout_no_wrap(
                save_label.to_owned(),
                theme::semibold_font(),
                Color32::WHITE,
            );
            (galley.size().x + theme::BUTTON_PADDING.x * 2.0).max(theme::MIN_HIT_TARGET)
                + theme::spacing::XS
        } else {
            0.0
        };
        let look_label_text = strings.get(StrKey::LookLabel);
        let look_label_w = ui
            .painter()
            .layout_no_wrap(
                look_label_text.to_owned(),
                theme::caption_font(),
                Color32::WHITE,
            )
            .size()
            .x;
        let menu_reserve = theme::MIN_HIT_TARGET + theme::spacing::XS;
        let dropdown_w =
            (ui.available_width() - look_label_w - theme::spacing::XS - save_w - menu_reserve)
                .max(theme::MIN_HIT_TARGET + 40.0);

        ui.label(
            RichText::new(look_label_text)
                .font(theme::caption_font())
                .color(palette.text_secondary),
        );

        let mut chosen = None;
        let dd_resp = pill_dropdown(ui, "look_selector", &current, dropdown_w, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
                for name in &options {
                    let selected = name.as_str() == current;
                    if ui
                        .add(
                            Button::selectable(
                                selected,
                                RichText::new(name.as_str()).font(theme::medium_font()),
                            )
                            .wrap_mode(egui::TextWrapMode::Extend)
                            .min_size(vec2(0.0, theme::MIN_HIT_TARGET)),
                        )
                        .clicked()
                    {
                        chosen = Some(name.clone());
                    }
                }
            });
        });
        if dirty {
            // Crisp amber unsaved indicator dot tucked left of the chevron.
            let dot_center = pos2(dd_resp.rect.right() - 26.0, dd_resp.rect.center().y);
            ui.painter()
                .circle_filled(dot_center, 3.5, palette.state_warn);
        }
        if let Some(name) = chosen {
            if name != current {
                out.push(UiCommand::Look(LookAction::Load { name }));
            }
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let name = strings.get(StrKey::A11yLookMenu);
            circular_menu_button(
                ui,
                Id::new("look_menu"),
                theme::Icon::MenuDots,
                name,
                name,
                |ui| {
                    look_actions(ui, strings, &current, dirty, state, out);
                },
            );

            if show_header_save {
                let tone = if dirty {
                    ButtonTone::Primary
                } else {
                    ButtonTone::Secondary
                };
                if tactile_capsule_button(ui, save_label, tone).clicked() {
                    if current == DEFAULT_LOOK {
                        state.look_edit = Some(LookEdit::SaveAs { buf: String::new() });
                    } else {
                        out.push(UiCommand::Look(LookAction::Save {
                            name: current.clone(),
                        }));
                    }
                }
            }
        });
    });

    // Inline Look-name editor (Save As / Rename) — Enter or Save commits, Esc or Cancel discards.
    if let Some(edit) = state.look_edit.clone() {
        let (is_rename, from, mut buf) = match edit {
            LookEdit::SaveAs { buf } => (false, String::new(), buf),
            LookEdit::Rename { from, buf } => (true, from, buf),
        };
        let mut commit = false;
        let mut cancel = false;
        let mut can_save = false;
        elevated_card(ui, theme::spacing::MD, false, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = theme::spacing::SM;

            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = theme::spacing::XS;
                ui.label(
                    RichText::new(strings.get(StrKey::LookFileNameLabel))
                        .font(theme::caption_font())
                        .color(palette.text_secondary),
                );
                sunken_well(ui, 0.0, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        TextEdit::singleline(&mut buf)
                            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 7)))
                            .font(theme::medium_font())
                            .text_color(palette.text_primary)
                            .desired_width(f32::INFINITY)
                            .cursor_at_end(true),
                    );
                });
            });

            can_save = !buf.trim().is_empty();
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 32.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = theme::spacing::SM;
                    let save_label = strings.get(StrKey::ActionSave);
                    if ui
                        .add_enabled_ui(can_save, |ui| {
                            tactile_button(ui, save_label, ButtonTone::Primary)
                        })
                        .inner
                        .clicked()
                    {
                        commit = true;
                    }
                    let cancel_label = strings.get(StrKey::QuitCancel);
                    if tactile_button(ui, cancel_label, ButtonTone::Secondary).clicked() {
                        cancel = true;
                    }
                },
            );
        });
        let enter = ui.ctx().input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        ..
                    }
                )
            })
        });
        let esc = ui.ctx().input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        ..
                    }
                )
            })
        });
        if (commit || enter) && can_save {
            let name = buf.trim().to_owned();
            if is_rename {
                out.push(UiCommand::Look(LookAction::Rename { from, to: name }));
            } else {
                out.push(UiCommand::Look(LookAction::SaveAs { name }));
            }
            state.look_edit = None;
        } else if cancel || esc {
            state.look_edit = None;
        } else {
            state.look_edit = Some(if is_rename {
                LookEdit::Rename { from, buf }
            } else {
                LookEdit::SaveAs { buf }
            });
        }
    }

    // Two-step inline confirm for Look delete (ui-ux §4.3).
    if state.pending_look_delete.as_deref() == Some(current.as_str()) {
        sunken_well(ui, theme::spacing::SM, |ui| {
            ui.horizontal(|ui| {
                if tactile_button(ui, strings.get(StrKey::ActionDelete), ButtonTone::Warning)
                    .clicked()
                {
                    out.push(UiCommand::Look(LookAction::Delete {
                        name: current.clone(),
                    }));
                    state.pending_look_delete = None;
                }
                if tactile_button(ui, strings.get(StrKey::QuitCancel), ButtonTone::Secondary)
                    .clicked()
                {
                    state.pending_look_delete = None;
                }
            });
        });
    }
}

fn look_actions(
    ui: &mut Ui,
    strings: &StringTable,
    current: &str,
    dirty: bool,
    state: &mut LayerStackState,
    out: &mut Vec<UiCommand>,
) {
    if menu_item_button(ui, strings.get(StrKey::ActionSave), true).clicked() {
        // `Default` is read-only: Save redirects to Save As (spec §6.3).
        if current == DEFAULT_LOOK {
            state.look_edit = Some(LookEdit::SaveAs { buf: String::new() });
        } else {
            out.push(UiCommand::Look(LookAction::Save {
                name: current.to_owned(),
            }));
        }
    }
    if menu_item_button(ui, strings.get(StrKey::ActionSaveAs), true).clicked() {
        state.look_edit = Some(LookEdit::SaveAs { buf: String::new() });
    }
    if menu_item_button(ui, strings.get(StrKey::ActionRevert), dirty).clicked() {
        out.push(UiCommand::Look(LookAction::Revert));
    }
    if menu_item_button(ui, strings.get(StrKey::ActionRename), true).clicked()
        && current != DEFAULT_LOOK
    {
        state.look_edit = Some(LookEdit::Rename {
            from: current.to_owned(),
            buf: current.to_owned(),
        });
    }
    if menu_item_button(ui, strings.get(StrKey::ActionDelete), true).clicked()
        && current != DEFAULT_LOOK
    {
        state.pending_look_delete = Some(current.to_owned());
    }
}

// ---------------------------------------------------------------------------
// Stack controls
// ---------------------------------------------------------------------------

/// Count row: `"N layers (M on)"` left, `+ Add Layer` right — the single
/// entry point to the Plugin Manager (`Installed` tab), where plugins are
/// installed and added as layers.
fn stack_controls(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    actions: &mut Vec<LayerStackAction>,
) {
    let palette = theme::palette_for(ui.ctx());
    let total = vm.layers.len();
    let enabled = vm.layers.iter().filter(|row| row.enabled).count();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(strings.layer_count(total, enabled))
                .font(theme::semibold_font())
                .color(palette.text_primary),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if tactile_capsule_button(
                ui,
                strings.get(StrKey::PluginActionAddLayer),
                ButtonTone::Primary,
            )
            .clicked()
            {
                actions.push(LayerStackAction::OpenPluginManager);
            }
        });
    });
}

/// Shared GPU layer total + AI capability cost sunken footer pill (`ui-ux.md` §3.1B).
fn rail_footer(
    ui: &mut Ui,
    strings: &StringTable,
    ctrl: &AppController,
    vm: &UiViewModel,
    folded: &FoldedDiagnostics,
    out: &mut Vec<UiCommand>,
) {
    let palette = theme::palette_for(ui.ctx());
    let total_ns: u64 = vm
        .layers
        .iter()
        .filter(|row| row.enabled)
        .filter_map(|row| folded.layer(row.instance_id))
        .map(|badge| u64::from(badge.median_ns))
        .sum();
    sunken_well(ui, theme::spacing::SM, |ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = theme::spacing::XS;
        if total_ns > 0 {
            ui.label(
                RichText::new(strings.sigma_total(total_ns as f32 / 1_000_000.0))
                    .font(theme::mono_font())
                    .color(palette.text_secondary),
            );
        }
        if vm.ai_models_attention {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(strings.get(StrKey::AiMissingModelTitle))
                        .font(theme::caption_font())
                        .color(palette.state_warn_text),
                );
                if tactile_capsule_button(ui, strings.get(StrKey::ActionSetup), ButtonTone::Warning)
                    .clicked()
                {
                    out.push(UiCommand::SetRightRailTab(RightRailTab::AiModels));
                }
            });
        } else if !ctrl.effective_requires_matting() {
            ui.label(
                RichText::new(strings.get(StrKey::AiSharedFooterIdle))
                    .font(theme::mono_font())
                    .color(palette.text_muted),
            );
        } else if vm.ai_telemetry.cpu_ep_clamped {
            let ms = vm.ai_telemetry.inference_ns as f32 / 1_000_000.0;
            ui.label(
                RichText::new(format!(
                    "{} {ms:.1} ms",
                    strings.get(StrKey::AiStatusCpuFallback)
                ))
                .font(theme::mono_font())
                .color(palette.state_info),
            );
        } else if vm.ai_telemetry.decoupled_30hz {
            let ms = vm.ai_telemetry.inference_ns as f32 / 1_000_000.0;
            ui.label(
                RichText::new(format!(
                    "{} {ms:.1} ms",
                    strings.get(StrKey::DiagDecoupled30Hz)
                ))
                .font(theme::mono_font())
                .color(palette.state_warn_text),
            );
        } else {
            let ms = vm.ai_telemetry.inference_ns as f32 / 1_000_000.0;
            let ep_label = vm.ai_telemetry.active_ep.map_or_else(
                || strings.get(StrKey::DiagNoGpuProvider).to_owned(),
                |ep| ep.to_string(),
            );
            ui.label(
                RichText::new(format!("{ep_label} {ms:.1} ms"))
                    .font(theme::mono_font())
                    .color(palette.text_secondary),
            );
        }
    });
}

// ---------------------------------------------------------------------------
// Layer rows (compact 2-line anatomy, top = foreground)
// ---------------------------------------------------------------------------

/// Exponential ease-out speed for layer reorder animations (higher = snappier).
const DRAG_ANIM_SPEED: f32 = 18.0;
/// Distance (pt) at which an animated row snaps cleanly to its resting slot.
const SNAP_EPSILON_PX: f32 = 0.5;

/// Advance one row's visual Y toward `target`, snapping immediately in one
/// frame when `reduce_motion` is `true`, otherwise using frame-rate-independent
/// exponential smoothing. Returns `(next_y, still_animating)`.
pub(super) fn step_animated_y_with_motion(
    current: f32,
    target: f32,
    dt: f32,
    reduce_motion: bool,
) -> (f32, bool) {
    if reduce_motion {
        return (target, false);
    }
    let diff = target - current;
    if diff.abs() <= SNAP_EPSILON_PX {
        return (target, false);
    }
    let alpha = 1.0 - (-DRAG_ANIM_SPEED * dt.clamp(0.0, 0.05)).exp();
    let next = current + diff * alpha;
    if (target - next).abs() <= SNAP_EPSILON_PX {
        (target, false)
    } else {
        (next, true)
    }
}

/// Advance one row's visual Y toward `target` using frame-rate-independent
/// exponential smoothing. Returns `(next_y, still_animating)`.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn step_animated_y(current: f32, target: f32, dt: f32) -> (f32, bool) {
    step_animated_y_with_motion(current, target, dt, false)
}

/// Choose the final rail index (`0..heights.len()`) whose resting center is
/// closest to `dragged_center_rel`, using the undisplaced heights of the
/// other rows so switching thresholds never oscillate during animation.
pub(super) fn compute_drag_target(
    heights: &[f32],
    gap: f32,
    from: usize,
    dragged_center_rel: f32,
) -> usize {
    let n = heights.len();
    if n <= 1 || from >= n {
        return 0;
    }
    let drag_h = heights[from];
    let mut y = 0.0;
    let mut best_slot = 0;
    let mut best_dist = f32::INFINITY;
    let mut slot = 0;
    for (i, &h) in heights.iter().enumerate() {
        if i == from {
            continue;
        }
        let dist = (dragged_center_rel - (y + drag_h * 0.5)).abs();
        if dist < best_dist {
            best_dist = dist;
            best_slot = slot;
        }
        y += h + gap;
        slot += 1;
    }
    let dist = (dragged_center_rel - (y + drag_h * 0.5)).abs();
    if dist < best_dist {
        best_slot = slot;
    }
    best_slot
}

/// Compute each layer's target top Y (relative to `list_top`) and the empty
/// drop-slot top Y while a drag is active.
pub(super) fn compute_slot_layout(
    heights: &[f32],
    gap: f32,
    drag_indices: Option<(usize, usize)>,
) -> (Vec<f32>, Option<f32>) {
    let n = heights.len();
    let mut tops = vec![0.0; n];
    let Some((from, target)) = drag_indices else {
        let mut y = 0.0;
        for (i, &h) in heights.iter().enumerate() {
            tops[i] = y;
            y += h + gap;
        }
        return (tops, None);
    };
    if from >= n {
        return compute_slot_layout(heights, gap, None);
    }
    let target = target.min(n.saturating_sub(1));
    let drag_h = heights[from];
    let mut y = 0.0;
    let mut placed_drag = false;
    let mut placeholder_top = 0.0;
    for (i, &h) in heights.iter().enumerate() {
        if i == from {
            continue;
        }
        let slot_index = i - usize::from(i > from);
        if slot_index == target {
            placeholder_top = y;
            tops[from] = y;
            y += drag_h + gap;
            placed_drag = true;
        }
        tops[i] = y;
        y += h + gap;
    }
    if !placed_drag {
        placeholder_top = y;
        tops[from] = y;
    }
    (tops, Some(placeholder_top))
}

/// The layer row list with roving tabindex, animated pointer-drag reorder,
/// per-row context menus, cost badges, and 2 px share-of-total cost bars
/// (`ui-ux` §4.3 "Compact 2-Line Layer Row Anatomy").
#[allow(clippy::too_many_arguments)]
fn layer_list(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    folded: &FoldedDiagnostics,
    state: &mut LayerStackState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<LayerStackAction>,
) {
    let resolved = theme::resolved_theme(ui.ctx());
    let palette = resolved.palette;
    let reduce_motion = resolved.reduce_motion;

    // UX-03: painted triangles beside plain-text foreground anchor label.
    ui.horizontal(|ui| {
        let anchor_icon = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover()).1;
        theme::paint_icon(
            &ui.painter_at(anchor_icon.rect),
            anchor_icon.rect,
            theme::Icon::TriangleUp,
            palette.text_muted,
        );
        ui.label(
            RichText::new(strings.get(StrKey::AnchorForeground))
                .font(theme::caption_font())
                .color(palette.text_muted),
        );
    });

    let list_left = ui.cursor().left();
    let list_top = ui.cursor().top();
    let list_width = ui.available_width();
    let gap = ui.spacing().item_spacing.y;
    let line_h = ui.text_style_height(&egui::TextStyle::Body);
    let fallback_h = 2.0 * theme::ROW_PADDING + 2.0 * line_h + theme::spacing::XS;
    let heights: Vec<f32> = vm
        .layers
        .iter()
        .map(|row| {
            state
                .row_heights
                .get(&row.instance_id)
                .copied()
                .unwrap_or(fallback_h)
        })
        .collect();
    let total_h = heights.iter().sum::<f32>() + gap * vm.layers.len().saturating_sub(1) as f32;
    let total = vm.layers.len();

    // Update drag lifecycle BEFORE drawing so the dragged card and every
    // displaced sibling respond on the same frame with zero lag.
    let drag_stopped = ui.ctx().drag_stopped_id();
    let drag_started = ui.ctx().drag_started_id();
    let dragged_widget = ui.ctx().dragged_id();

    if let Some((drag_id, target)) = state.dragging {
        let drag_widget_id = Id::new(("layer_drag", drag_id));
        match vm.layers.iter().position(|r| r.instance_id == drag_id) {
            None => state.dragging = None,
            Some(current) if drag_stopped == Some(drag_widget_id) => {
                state.row_y_rel.insert(drag_id, state.drag_visual_y_rel);
                if target != current {
                    actions.push(LayerStackAction::MoveLayer {
                        instance_id: drag_id,
                        target,
                    });
                    if let Some(dragged_row) = vm.layers.get(current) {
                        state.last_announcement = Some(strings.moved_to_position(
                            &row_display_name(ctrl, dragged_row),
                            target + 1,
                            total,
                        ));
                    }
                }
                state.dragging = None;
            }
            Some(_) => {}
        }
    }

    if state.dragging.is_none() {
        if let Some(started) = drag_started {
            if let Some((idx, row)) = vm
                .layers
                .iter()
                .enumerate()
                .find(|(_, r)| Id::new(("layer_drag", r.instance_id)) == started)
            {
                let (home_tops, _) = compute_slot_layout(&heights, gap, None);
                let current_top_rel = state
                    .row_y_rel
                    .get(&row.instance_id)
                    .copied()
                    .unwrap_or(home_tops[idx]);
                let current_top_abs = list_top + current_top_rel;
                let grab_y = ui
                    .ctx()
                    .input(|i| {
                        i.pointer
                            .press_origin()
                            .or_else(|| i.pointer.interact_pos())
                    })
                    .map(|p| p.y);
                state.drag_grab_offset_y = grab_y.map_or(heights[idx] * 0.5, |py| {
                    (py - current_top_abs).clamp(0.0, heights[idx])
                });
                state.drag_visual_y_rel = current_top_rel;
                state.dragging = Some((row.instance_id, idx));
            }
        }
    }

    if let Some((drag_id, _)) = state.dragging {
        let drag_widget_id = Id::new(("layer_drag", drag_id));
        if dragged_widget == Some(drag_widget_id) {
            if let Some(from) = vm.layers.iter().position(|r| r.instance_id == drag_id) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                if let Some(pointer) = ui.ctx().pointer_interact_pos() {
                    let drag_h = heights[from];
                    let max_y = (total_h - drag_h).max(0.0);
                    let next_y_rel =
                        (pointer.y - state.drag_grab_offset_y - list_top).clamp(0.0, max_y);
                    state.drag_visual_y_rel = next_y_rel;
                    let target =
                        compute_drag_target(&heights, gap, from, next_y_rel + drag_h * 0.5);
                    state.dragging = Some((drag_id, target));
                }
            }
        } else {
            state.row_y_rel.insert(drag_id, state.drag_visual_y_rel);
            state.dragging = None;
        }
    }

    let drag_indices = state.dragging.and_then(|(id, target)| {
        vm.layers
            .iter()
            .position(|r| r.instance_id == id)
            .map(|from| (from, target))
    });
    let (desired_tops, placeholder_top) = compute_slot_layout(&heights, gap, drag_indices);
    let dt = ui.ctx().input(|i| i.stable_dt);
    let mut animating = false;
    let mut visual_tops = Vec::with_capacity(vm.layers.len());
    for (i, row) in vm.layers.iter().enumerate() {
        let is_dragged = drag_indices.is_some_and(|(from, _)| from == i);
        let y_rel = if is_dragged {
            state
                .row_y_rel
                .insert(row.instance_id, state.drag_visual_y_rel);
            state.drag_visual_y_rel
        } else if let Some(&cur) = state.row_y_rel.get(&row.instance_id) {
            let (next, moving) =
                step_animated_y_with_motion(cur, desired_tops[i], dt, reduce_motion);
            animating |= moving;
            state.row_y_rel.insert(row.instance_id, next);
            next
        } else {
            state.row_y_rel.insert(row.instance_id, desired_tops[i]);
            desired_tops[i]
        };
        visual_tops.push(y_rel);
    }

    let all_heights_known = vm
        .layers
        .iter()
        .all(|r| state.row_heights.contains_key(&r.instance_id));

    // Subtle empty drop-slot placeholder behind the moving cards while dragging.
    if all_heights_known {
        if let (Some((from, _)), Some(py)) = (drag_indices, placeholder_top) {
            let slot_rect = Rect::from_min_size(
                pos2(list_left, list_top + py),
                vec2(list_width, heights[from]),
            );
            ui.painter().rect(
                slot_rect,
                theme::RADIUS_CARD,
                palette.accent_signal.gamma_multiply(0.08),
                Stroke::new(1.0, palette.accent_signal.gamma_multiply(0.55)),
                egui::StrokeKind::Inside,
            );
        }
    }

    let mut row_rects: Vec<Option<(u64, Rect)>> = vec![None; vm.layers.len()];
    // Pass 1: non-dragged rows in normal order. Each row gets a stable
    // `id_salt` keyed by `instance_id` so auto-generated widget IDs never
    // collide across rows or change when reordering / entering drag float.
    for (index, row) in vm.layers.iter().enumerate() {
        if drag_indices.is_some_and(|(from, _)| from == index) {
            continue;
        }
        let mut builder = egui::UiBuilder::new().id_salt(("layer_row_slot", row.instance_id));
        if all_heights_known {
            builder = builder.max_rect(Rect::from_min_size(
                pos2(list_left, list_top + visual_tops[index]),
                vec2(list_width, heights[index].max(200.0)),
            ));
            let mut child_ui = ui.new_child(builder);
            row_rects[index] = Some(layer_row(
                &mut child_ui,
                vm,
                index,
                row,
                strings,
                ctrl,
                folded,
                state,
                out,
                actions,
                false,
            ));
        } else {
            let mut slot_out = None;
            ui.scope_builder(builder, |ui| {
                slot_out = Some(layer_row(
                    ui, vm, index, row, strings, ctrl, folded, state, out, actions, false,
                ));
            });
            row_rects[index] = slot_out;
        }
    }

    // Pass 2: dragged row floated above all siblings and anchor labels.
    if let Some((from, _)) = drag_indices {
        let row = &vm.layers[from];
        let drag_layer = egui::LayerId::new(
            egui::Order::Foreground,
            Id::new(("layer_drag_float", row.instance_id)),
        );
        let row_max_rect = Rect::from_min_size(
            pos2(list_left, list_top + state.drag_visual_y_rel),
            vec2(list_width, heights[from].max(200.0)),
        );
        let mut child_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("layer_row_slot", row.instance_id))
                .max_rect(row_max_rect)
                .layer_id(drag_layer),
        );
        row_rects[from] = Some(layer_row(
            &mut child_ui,
            vm,
            from,
            row,
            strings,
            ctrl,
            folded,
            state,
            out,
            actions,
            true,
        ));
    }

    if all_heights_known {
        ui.advance_cursor_after_rect(Rect::from_min_size(
            pos2(list_left, list_top),
            vec2(list_width, total_h),
        ));
    }

    ui.horizontal(|ui| {
        let anchor_icon = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover()).1;
        theme::paint_icon(
            &ui.painter_at(anchor_icon.rect),
            anchor_icon.rect,
            theme::Icon::TriangleDown,
            palette.text_muted,
        );
        ui.label(
            RichText::new(strings.get(StrKey::AnchorBackground))
                .font(theme::caption_font())
                .color(palette.text_muted),
        );
    });

    let live_rects: Vec<(u64, Rect)> = row_rects.into_iter().flatten().collect();
    for &(id, rect) in &live_rects {
        state.row_heights.insert(id, rect.height());
        if !all_heights_known {
            state.row_y_rel.insert(id, rect.top() - list_top);
        }
    }
    state
        .row_y_rel
        .retain(|id, _| vm.layers.iter().any(|r| r.instance_id == *id));
    state
        .row_heights
        .retain(|id, _| vm.layers.iter().any(|r| r.instance_id == *id));
    state.last_row_rects = live_rects;

    if animating || state.dragging.is_some() {
        ui.ctx().request_repaint();
    }
}

#[allow(clippy::too_many_arguments)]
fn layer_row(
    ui: &mut Ui,
    vm: &UiViewModel,
    index: usize,
    row: &LayerRowView,
    strings: &StringTable,
    ctrl: &AppController,
    folded: &FoldedDiagnostics,
    state: &mut LayerStackState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<LayerStackAction>,
    is_dragged: bool,
) -> (u64, Rect) {
    let palette = theme::palette_for(ui.ctx());
    let row_id = Id::new(("layer_row", row.instance_id));
    let selected = ctrl.selected_layer() == Some(row.instance_id);
    let is_builtin = matches!(row.plugin_id.as_str(), "person-cutout" | "background-blur");
    let missing = !is_builtin && ctrl.manifest(&row.plugin_id).is_none();
    let traps = ctrl.gpu_trap_count(&row.plugin_id);
    // Finding 24: show the user's label when one exists, else the plugin's
    // display name (manifest `name`, humanized id only as last resort). The
    // same name feeds the row label, its tooltip, and the reorder
    // announcement.
    let name = row_display_name(ctrl, row);
    let total = vm.layers.len();

    // Register the row background click BEFORE painting child widgets so the
    // `⋯` menu button, enabled toggle, drag handle, and re-enable button sit
    // on top and receive primary clicks instead of being occluded.
    if !is_dragged {
        let prev_rect = state
            .last_row_rects
            .iter()
            .find(|(id, _)| *id == row.instance_id)
            .map(|(_, rect)| *rect);
        if let Some(rect) = prev_rect {
            let row_resp = ui.interact(rect, row_id, Sense::click());
            if row_resp.clicked() {
                state.roving_index = Some(index);
                ui.ctx().memory_mut(|m| m.request_focus(row_id));
                out.push(UiCommand::SelectLayer(Some(row.instance_id)));
            }
        }
    }

    let drag_shadow_slot = is_dragged.then(|| ui.painter().add(egui::epaint::Shape::Noop));
    let frame_resp = elevated_card(ui, theme::ROW_PADDING, selected || is_dragged, |ui| {
        ui.spacing_mut().item_spacing.y = theme::spacing::XS;
        // The icon column spans two text lines; the 28 px ⋯ button and pill
        // toggle grow line 1, so the two-line stack decides the final height.
        let line_h = ui.text_style_height(&egui::TextStyle::Body);
        let rows_h = (2.0 * line_h + ui.spacing().item_spacing.y).max(theme::MIN_HIT_TARGET);

        ui.horizontal(|ui| {
            // Tighter row spacing so the icon column and text stack sit cleanly
            // beside the drag handle.
            ui.spacing_mut().item_spacing.x = theme::spacing::XS;
            // UX-03: painted 2×3 grip dots, ≥28×28 hit target, visible tooltip
            // and AccessKit name (`A11yDrag`). The hit rect extends left into
            // the card's 12 pt padding so grabbing near the left card edge
            // starts a drag cleanly without overlapping the toggle or title.
            const GRIP_SLOT_WIDTH: f32 = 16.0;
            let (slot_rect, _) =
                ui.allocate_exact_size(vec2(GRIP_SLOT_WIDTH, rows_h), Sense::hover());
            let glyph_rect = Rect::from_center_size(
                slot_rect.center(),
                vec2(theme::MIN_HIT_TARGET, theme::MIN_HIT_TARGET),
            );
            theme::paint_icon(
                &ui.painter_at(glyph_rect),
                glyph_rect,
                theme::Icon::DragGrip,
                palette.text_muted,
            );
            let hit_left = slot_rect.left() - theme::ROW_PADDING;
            let hit_rect = Rect::from_min_size(
                pos2(hit_left, slot_rect.center().y - theme::MIN_HIT_TARGET * 0.5),
                vec2(theme::MIN_HIT_TARGET, theme::MIN_HIT_TARGET),
            );
            let drag_name = strings.get(StrKey::A11yDrag);
            let drag = ui
                .interact(
                    hit_rect,
                    Id::new(("layer_drag", row.instance_id)),
                    Sense::drag(),
                )
                .on_hover_text(drag_name)
                .on_hover_cursor(if is_dragged {
                    egui::CursorIcon::Grabbing
                } else {
                    egui::CursorIcon::Grab
                });
            let drag_enabled = drag.enabled();
            drag.widget_info(|| egui::WidgetInfo {
                typ: egui::WidgetType::Other,
                enabled: drag_enabled,
                label: Some(drag_name.to_owned()),
                current_text_value: None,
                prev_text_value: None,
                selected: None,
                value: None,
                text_selection: None,
                hint_text: None,
            });

            // Icon/monogram chip: square, two text lines tall, concentric 6 pt radius.
            let (icon_rect, _) = ui.allocate_exact_size(vec2(rows_h, rows_h), Sense::hover());
            let painter = ui.painter_at(icon_rect);
            let mut icon_drawn = false;
            if let Some(listing) = rail_listing(vm, &row.plugin_id) {
                if let Some(tex) =
                    super::modals::resolve_plugin_icon(&mut state.icon_cache, ui.ctx(), listing)
                {
                    paint_rail_icon(&painter, icon_rect, &tex);
                    icon_drawn = true;
                }
            }
            if !icon_drawn {
                painter.rect(
                    icon_rect,
                    ICON_CHIP_RADIUS,
                    palette.bg_sunken,
                    Stroke::new(
                        theme::physical_hairline(1.0, ui.ctx().pixels_per_point()),
                        palette.rim_outer,
                    ),
                    egui::StrokeKind::Inside,
                );
                if let Some(monogram) = super::modals::monogram_for_name(
                    ctrl.plugin_display_name(&row.plugin_id).as_str(),
                ) {
                    let mut font = theme::semibold_font();
                    font.size = (rows_h * 0.36).clamp(11.0, 15.0);
                    painter.text(
                        icon_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        monogram,
                        font,
                        palette.text_secondary,
                    );
                }
            }

            ui.vertical(|ui| {
                // --- Line 1: #N name, circular ⋯ menu ---
                ui.horizontal(|ui| {
                    // Truncated name with stable `#N` + full tooltip — or the
                    // inline rename editor (finding 24) when renaming this row.
                    if state
                        .renaming
                        .as_ref()
                        .is_some_and(|(id, _)| *id == row.instance_id)
                    {
                        render_rename_editor(ui, state, out, actions, row.instance_id);
                    } else {
                        let reserve = theme::MIN_HIT_TARGET + ui.spacing().item_spacing.x;
                        let name_width =
                            (ui.available_width() - reserve).max(theme::MIN_HIT_TARGET);
                        let title_resp = ui
                            .allocate_ui_with_layout(
                                vec2(name_width, theme::MIN_HIT_TARGET),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.add(
                                        Label::new(
                                            RichText::new(format!("#{} {name}", row.instance_id))
                                                .font(theme::medium_font())
                                                .color(if row.enabled {
                                                    palette.text_primary
                                                } else {
                                                    palette.text_muted
                                                }),
                                        )
                                        .truncate()
                                        .selectable(false)
                                        .sense(Sense::click()),
                                    )
                                },
                            )
                            .inner
                            .on_hover_text(name.as_str());
                        if title_resp.clicked() {
                            state.roving_index = Some(index);
                            ui.ctx().memory_mut(|m| m.request_focus(row_id));
                            out.push(UiCommand::SelectLayer(Some(row.instance_id)));
                        }
                    }

                    // Right-aligned circular ⋯ menu (`≥ 28×28`, `A11yLayerMenu`).
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let menu_name = strings.get(StrKey::A11yLayerMenu);
                        circular_menu_button(
                            ui,
                            Id::new(("row_menu_button", row.instance_id)),
                            theme::Icon::MenuDots,
                            menu_name,
                            menu_name,
                            |ui| {
                                row_menu(
                                    ui,
                                    row,
                                    index,
                                    total,
                                    strings,
                                    state,
                                    name.as_str(),
                                    out,
                                    actions,
                                );
                            },
                        );
                    });
                });

                // --- Line 2: pill toggle, status pills, right-aligned tabular ms badge ---
                ui.horizontal(|ui| {
                    let mut enabled = row.enabled;
                    if pill_toggle(ui, &mut enabled, name.as_str()).changed() {
                        actions.push(LayerStackAction::SetLayerEnabled {
                            instance_id: row.instance_id,
                            enabled,
                        });
                    }
                    if missing {
                        ui.label(
                            RichText::new(strings.get(StrKey::PillMissingPlugin))
                                .font(theme::caption_font())
                                .color(palette.state_warn_text),
                        );
                    }
                    if row.is_trapped {
                        let label = strings.get(StrKey::Tier2TrappedClickReset);
                        let resp = tactile_button(ui, label, ButtonTone::Warning)
                            .on_hover_text(row.last_trap_reason.as_deref().unwrap_or(label));
                        if resp.clicked() {
                            out.push(UiCommand::ResetTrappedPlugin(row.plugin_id.clone()));
                        }
                    } else if traps >= 1 {
                        ui.label(
                            RichText::new(strings.get(StrKey::PillTrappedTdr))
                                .font(theme::caption_font())
                                .color(palette.state_error_text),
                        );
                        if tactile_button(
                            ui,
                            strings.get(ctrl.re_enable_key(&row.plugin_id)),
                            ButtonTone::Secondary,
                        )
                        .clicked()
                        {
                            actions.push(LayerStackAction::ReEnableShader {
                                plugin_id: row.plugin_id.clone(),
                            });
                        }
                    } else if row.enabled && !missing && row.is_idle_zero_gpu {
                        ui.label(
                            RichText::new(strings.get(StrKey::Tier2IdleZeroGpu))
                                .font(theme::caption_font())
                                .color(palette.text_muted),
                        );
                    }
                    if row.enabled && !missing && !row.is_trapped && !row.is_idle_zero_gpu {
                        if let Some(badge) = folded.layer(row.instance_id) {
                            let ms = badge.median_ns as f32 / 1_000_000.0;
                            let approximate = badge.source == BadgeSource::CpuFallbackApprox;
                            let text = strings.cost_badge(ms, approximate);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (bg, fg, border) = if approximate {
                                    (
                                        palette.bg_sunken,
                                        palette.text_secondary,
                                        palette.border_strong,
                                    )
                                } else {
                                    (
                                        palette.state_ok_bg,
                                        palette.accent_signal_text,
                                        palette.rim_outer,
                                    )
                                };
                                egui::Frame::NONE
                                    .fill(bg)
                                    .stroke(Stroke::new(
                                        theme::physical_hairline(1.0, ui.ctx().pixels_per_point()),
                                        border,
                                    ))
                                    .corner_radius(theme::RADIUS_THUMB)
                                    .inner_margin(egui::Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(text).font(theme::mono_font()).color(fg),
                                        );
                                    });
                            });
                        }
                    }
                });
            });
        });
    });

    let row_rect = frame_resp.response.rect;
    if let Some(slot) = drag_shadow_slot {
        let shadow = soft_shadow(&palette, Elevation::High);
        ui.painter().set(
            slot,
            egui::epaint::Shape::Rect(shadow.as_shape(row_rect, theme::RADIUS_CARD)),
        );
    }

    // Secondary-click context menu anywhere on the row (does not occlude
    // primary clicks on child controls).
    if ui.rect_contains_pointer(row_rect) && ui.input(|i| i.pointer.secondary_clicked()) {
        state.context_menu_row = Some(row.instance_id);
    }

    // Smooth bottom share-of-total cost bar tucked cleanly inside the 12 pt card radius.
    let share = if row.enabled {
        folded
            .layer(row.instance_id)
            .and_then(|badge| {
                folded.total_active().map(|total_summary| {
                    if total_summary.median_ns > 0 {
                        (badge.median_ns as f32 / total_summary.median_ns as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                })
            })
            .unwrap_or(0.0)
    } else {
        0.0
    };
    if share > 0.0 {
        let track_inset = theme::RADIUS_CARD;
        let track_w = (row_rect.width() - track_inset * 2.0).max(0.0);
        if track_w > 0.0 {
            let track_h = 3.0;
            let track_rect = Rect::from_min_size(
                pos2(row_rect.left() + track_inset, row_rect.bottom() - 5.0),
                vec2(track_w, track_h),
            );
            ui.painter()
                .rect_filled(track_rect, track_h * 0.5, palette.bg_sunken);
            let fill_w = (track_w * share).max(track_h);
            let fill_rect =
                Rect::from_min_size(track_rect.left_top(), vec2(fill_w.min(track_w), track_h));
            ui.painter()
                .rect_filled(fill_rect, track_h * 0.5, palette.accent_signal);
        }
    }

    // Right-click context menu (same content as the ⋯ menu).
    if state.context_menu_row == Some(row.instance_id) {
        let mut menu_open = true;
        Popup::new(
            Id::new(("row_menu", row.instance_id)),
            ui.ctx().clone(),
            PopupAnchor::from(row_rect),
            ui.layer_id(),
        )
        .open_bool(&mut menu_open)
        .close_behavior(PopupCloseBehavior::CloseOnClick)
        .frame(sheet::dropdown_frame(ui.ctx()))
        .show(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.set_min_width(150.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
                row_menu(
                    ui,
                    row,
                    index,
                    total,
                    strings,
                    state,
                    name.as_str(),
                    out,
                    actions,
                );
            });
        });
        if !menu_open {
            state.context_menu_row = None;
        }
    }

    (row.instance_id, row_rect)
}

/// Per-row context menu / ⋯ menu content (ui-ux §4.3 line 1).
/// Inline layer-name editor (finding 24): `Enter` commits the trimmed buffer
/// via [`LayerStackAction::RenameLayer`], `Escape` cancels. The commit also
/// selects the row first, so the shell's `row_action_target` fallback (which
/// `RenameLayer` relies on — the frozen action carries no instance id) lands
/// on THIS row even when the menu was opened without selecting it.
fn render_rename_editor(
    ui: &mut Ui,
    state: &mut LayerStackState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<LayerStackAction>,
    instance_id: u64,
) {
    // Clone the buffer, edit it, write it back — the same pattern as the
    // Look-name editor (no long-lived borrow across the widget call).
    let Some((_, mut buf)) = state.renaming.clone() else {
        return;
    };
    ui.add(
        TextEdit::singleline(&mut buf)
            .desired_width(120.0)
            .cursor_at_end(true),
    );
    let enter = ui.ctx().input(|i| {
        i.events.iter().any(|e| {
            matches!(
                e,
                Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    ..
                }
            )
        })
    });
    let esc = ui.ctx().input(|i| {
        i.events.iter().any(|e| {
            matches!(
                e,
                Event::Key {
                    key: Key::Escape,
                    pressed: true,
                    ..
                }
            )
        })
    });
    if esc {
        state.renaming = None;
    } else if enter && !buf.trim().is_empty() {
        // Select first (dispatched before `layer_actions`), then rename.
        out.push(UiCommand::SelectLayer(Some(instance_id)));
        actions.push(LayerStackAction::RenameLayer {
            name: buf.trim().to_owned(),
        });
        state.renaming = None;
    } else {
        state.renaming = Some((instance_id, buf));
    }
}

#[allow(clippy::too_many_arguments)]
fn row_menu(
    ui: &mut Ui,
    row: &LayerRowView,
    index: usize,
    total: usize,
    strings: &StringTable,
    state: &mut LayerStackState,
    current_label: &str,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<LayerStackAction>,
) {
    // Finding 23: Duplicate is capped exactly like Add — at the cap it is
    // disabled with the same visible explanation (`MaxLayersReached`).
    let at_cap = total >= MAX_LAYERS;
    let mut dup_btn = menu_item_button(ui, strings.get(StrKey::MenuDuplicate), !at_cap);
    if at_cap {
        dup_btn = dup_btn.on_hover_text(strings.get(StrKey::MaxLayersReached));
    }
    if dup_btn.clicked() {
        actions.push(LayerStackAction::DuplicateLayer {
            instance_id: row.instance_id,
        });
    }
    // Rename: open the targeted inline editor (finding 24) seeded with the
    // row's current label — never supply the humanized id as a no-op name.
    if menu_item_button(ui, strings.get(StrKey::ActionRename), true).clicked() {
        state.renaming = Some((row.instance_id, current_label.to_owned()));
    }
    if index > 0 && menu_item_button(ui, strings.get(StrKey::MenuMoveUp), true).clicked() {
        actions.push(LayerStackAction::MoveLayer {
            instance_id: row.instance_id,
            target: index - 1,
        });
    }
    if index + 1 < total && menu_item_button(ui, strings.get(StrKey::MenuMoveDown), true).clicked()
    {
        actions.push(LayerStackAction::MoveLayer {
            instance_id: row.instance_id,
            target: index + 1,
        });
    }
    if index > 0 && menu_item_button(ui, strings.get(StrKey::MenuMoveToTop), true).clicked() {
        actions.push(LayerStackAction::MoveLayer {
            instance_id: row.instance_id,
            target: 0,
        });
    }
    if index + 1 < total
        && menu_item_button(ui, strings.get(StrKey::MenuMoveToBottom), true).clicked()
    {
        actions.push(LayerStackAction::MoveLayer {
            instance_id: row.instance_id,
            target: total - 1,
        });
    }
    if menu_item_button(ui, strings.get(StrKey::MenuMeasureDelta), true).clicked() {
        // Finding 40: pin the target BEFORE the action. The menu closes on
        // click (which clears `context_menu_row`), and `MeasureDelta`
        // carries no explicit instance id — the shell's fallback would use
        // whatever row is selected at dispatch time, which may not be the
        // row whose menu was opened. Selecting the menu's row first (the
        // shell dispatches `out.commands` before `layer_actions`) pins the
        // measurement to THIS row.
        out.push(UiCommand::SelectLayer(Some(row.instance_id)));
        actions.push(LayerStackAction::MeasureDelta);
    }
    if menu_item_button(ui, strings.get(StrKey::MenuRemove), true).clicked() {
        actions.push(LayerStackAction::RemoveLayer {
            instance_id: row.instance_id,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduce_motion_snaps_animated_y_in_one_frame() {
        let (next, moving) = step_animated_y_with_motion(0.0, 120.0, 1.0 / 60.0, true);
        assert_eq!(next, 120.0);
        assert!(!moving);

        let (smooth, smooth_moving) = step_animated_y_with_motion(0.0, 120.0, 1.0 / 60.0, false);
        assert!(smooth_moving);
        assert!(smooth > 0.0 && smooth < 120.0);
    }

    #[test]
    fn layer_list_snaps_immediately_when_theme_reduce_motion_is_enabled() {
        let (_dir, mut ctrl, _shared) =
            crate::frontend::egui::panels::testutil::controller(greencam_core::SinkState::Ready);
        let manifest = greencam_plugin::manifest::PluginManifest {
            id: "test-tint".to_owned(),
            version: "1.0.0".to_owned(),
            api_version: greencam_core::HOST_API_VERSION,
            kind: Some(greencam_core::LayerKind::Filter),
            requires: Vec::new(),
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
        };
        ctrl.register_manifest(manifest);
        let id1 = ctrl.instantiate_layer("test-tint").expect("layer 1");
        let id2 = ctrl.instantiate_layer("test-tint").expect("layer 2");
        let vm = ctrl.build_view_model(1);
        let strings = StringTable::new();
        let mut agg = crate::app::diagnostics::DiagnosticsAggregator::new();
        let folded = agg
            .fold(
                std::time::Instant::now(),
                crate::frontend::egui::panels::CaptureClass::RawYuv,
            )
            .clone();

        let ctx = egui::Context::default();
        theme::apply_theme(&ctx, false, false, true);
        assert!(theme::resolved_theme(&ctx).reduce_motion);

        let mut state = LayerStackState::default();
        let mut out = Vec::new();
        let mut actions = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(280.0, 600.0))),
            time: Some(0.0),
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        };

        // Frame 1: seed row heights and resting Y positions.
        let _ = ctx.run_ui(input.clone(), |ui| {
            render(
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
        let h1 = state.row_heights[&id1];
        let y2_target = state.row_y_rel[&id2];
        assert!(h1 > 0.0);

        // Displace row 2 off-slot; with reduce_motion on, one render frame must
        // snap it straight back to its resting slot.
        state.row_y_rel.insert(id2, y2_target + 80.0);
        let _ = ctx.run_ui(input, |ui| {
            render(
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
            (state.row_y_rel[&id2] - y2_target).abs() < 1e-3,
            "expected instant snap to {y2_target}, got {}",
            state.row_y_rel[&id2]
        );
    }

    #[test]
    fn look_actions_render_uniform_height_menu_items() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        ctx.enable_accesskit();
        let strings = StringTable::new();
        let mut state = LayerStackState::default();
        let mut out = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 400.0))),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            ui.set_min_width(150.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
                look_actions(ui, &strings, "Cat party", false, &mut state, &mut out);
            });
        });
        let update = output
            .platform_output
            .accesskit_update
            .expect("accesskit tree");
        let keys = [
            StrKey::ActionSave,
            StrKey::ActionSaveAs,
            StrKey::ActionRevert,
            StrKey::ActionRename,
            StrKey::ActionDelete,
        ];
        let mut heights = Vec::new();
        let mut widths = Vec::new();
        for key in keys {
            let label = strings.get(key);
            let node = update
                .nodes
                .iter()
                .find_map(|(_, n)| (n.label() == Some(label)).then_some(n))
                .unwrap_or_else(|| panic!("missing menu item {label}"));
            let b = node.bounds().expect("bounds");
            heights.push((b.y1 - b.y0) as f32);
            widths.push((b.x1 - b.x0) as f32);
        }
        let h0 = heights[0];
        let w0 = widths[0];
        for (i, (&h, &w)) in heights.iter().zip(widths.iter()).enumerate() {
            assert!(
                (h - h0).abs() < 0.1,
                "item {} height {h} != {h0}",
                strings.get(keys[i])
            );
            assert!(
                (w - w0).abs() < 0.1,
                "item {} width {w} != {w0}",
                strings.get(keys[i])
            );
        }
        assert!(h0 >= theme::MIN_HIT_TARGET - 0.1);
    }
}
