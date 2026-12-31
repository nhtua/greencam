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
    pos2, vec2, Align, Button, Color32, ComboBox, Event, Frame, Id, Key, Label, Layout, Margin,
    Popup, PopupAnchor, PopupCloseBehavior, Rect, RichText, Sense, Stroke, TextEdit, Ui,
};

use greencam_core::LayerKind;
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

/// Pictographic glyph kept as text: `*` (dirty marker) — ASCII, renders in
/// every font in the chain. Every other former panel glyph (⠿ ⋯ ▲ ▼ ▾) is
/// UX-03: it rendered as a fallback box in the proportional font chain, so
/// those icons are now painted vectors from [`theme`] (see the Task 5
/// commit message for the full inventory).
const GLYPH_DIRTY: &str = "*";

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
        egui::epaint::RectShape::filled(icon_rect, 4.0, Color32::WHITE)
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
    handle_keyboard(ui, vm, strings, ctrl, state, out, actions);
    ui.vertical(|ui| {
        // UX-05: 8 px section gaps on the 4 px scale (egui's 3 px default
        // packed the header, the count row, and the list together).
        ui.spacing_mut().item_spacing.y = theme::spacing::SM;
        look_header(ui, strings, ctrl, state, out);
        // UX-05: `border.subtle` hairline between the Look header and the
        // stack (the theme's noninteractive stroke IS `BORDER_SUBTLE`).
        ui.separator();
        stack_controls(ui, vm, strings, actions);
        let enabled = vm.layers.iter().filter(|row| row.enabled).count();
        if enabled == 0 {
            ui.weak(strings.empty_state_card(0.0));
        }
        if !vm.layers.is_empty() {
            // UX-05: 4 px row/control gaps inside the stack block.
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = theme::spacing::XS;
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
    let current = ctrl.look_name().to_owned();
    let dirty = ctrl.is_dirty();

    ui.horizontal(|ui| {
        ui.strong(strings.get(StrKey::LookLabel));

        // Look selector dropdown: `Default` + saved Looks (ui-ux §4.3).
        let mut options = vec![DEFAULT_LOOK.to_owned()];
        if let Ok(looks) = ctrl.list_looks() {
            for name in looks {
                if name != DEFAULT_LOOK && !options.contains(&name) {
                    options.push(name);
                }
            }
        }
        let selected_text = if dirty {
            format!("{current} {GLYPH_DIRTY}")
        } else {
            current.clone()
        };
        let chosen = ComboBox::from_id_salt("look_selector")
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                let mut chosen = None;
                for name in &options {
                    if ui
                        .selectable_label(name.as_str() == current, name.as_str())
                        .clicked()
                    {
                        chosen = Some(name.clone());
                    }
                }
                chosen
            })
            .inner
            .flatten();
        if let Some(name) = chosen {
            if name != current {
                out.push(UiCommand::Look(LookAction::Load { name }));
            }
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // UX-03: painted three-dot menu icon (the `⋯` glyph was a
            // fallback box), ≥28×28 target, visible tooltip + AccessKit name
            // (frozen `A11yLookMenu`, Task 5 freeze extension).
            let name = strings.get(StrKey::A11yLookMenu);
            theme::icon_menu_button(
                ui,
                Id::new("look_menu"),
                theme::Icon::MenuDots,
                theme::TEXT_SECONDARY,
                name,
                name,
                |ui| {
                    look_actions(ui, strings, &current, dirty, state, out);
                },
            );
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
        ui.horizontal(|ui| {
            ui.small(strings.get(StrKey::LookFileNameLabel));
            ui.add(
                TextEdit::singleline(&mut buf)
                    .desired_width(ui.available_width().max(80.0))
                    .cursor_at_end(true),
            );
        });
        let can_save = !buf.trim().is_empty();
        ui.horizontal(|ui| {
            let save_label = strings.get(StrKey::ActionSave);
            let save_btn = Button::new(save_label).small().min_size(vec2(64.0, 22.0));
            if theme::icon_text_button(
                ui,
                can_save,
                save_btn,
                theme::Icon::Check,
                theme::ACCENT_SIGNAL_TEXT,
                save_label,
            )
            .clicked()
            {
                commit = true;
            }
            let cancel_label = strings.get(StrKey::QuitCancel);
            let cancel_btn = Button::new(cancel_label).small().min_size(vec2(72.0, 22.0));
            if theme::icon_text_button(
                ui,
                true,
                cancel_btn,
                theme::Icon::Cross,
                theme::TEXT_SECONDARY,
                cancel_label,
            )
            .clicked()
            {
                cancel = true;
            }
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
        ui.horizontal(|ui| {
            if ui.small_button(strings.get(StrKey::ActionDelete)).clicked() {
                out.push(UiCommand::Look(LookAction::Delete {
                    name: current.clone(),
                }));
                state.pending_look_delete = None;
            }
            if ui.small_button(strings.get(StrKey::QuitCancel)).clicked() {
                state.pending_look_delete = None;
            }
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
    if ui.small_button(strings.get(StrKey::ActionSave)).clicked() {
        // `Default` is read-only: Save redirects to Save As (spec §6.3).
        if current == DEFAULT_LOOK {
            state.look_edit = Some(LookEdit::SaveAs { buf: String::new() });
        } else {
            out.push(UiCommand::Look(LookAction::Save {
                name: current.to_owned(),
            }));
        }
    }
    if ui.small_button(strings.get(StrKey::ActionSaveAs)).clicked() {
        state.look_edit = Some(LookEdit::SaveAs { buf: String::new() });
    }
    let revert = ui.add_enabled(dirty, Button::new(strings.get(StrKey::ActionRevert)));
    if revert.clicked() {
        out.push(UiCommand::Look(LookAction::Revert));
    }
    if ui.small_button(strings.get(StrKey::ActionRename)).clicked() && current != DEFAULT_LOOK {
        state.look_edit = Some(LookEdit::Rename {
            from: current.to_owned(),
            buf: current.to_owned(),
        });
    }
    if ui.small_button(strings.get(StrKey::ActionDelete)).clicked() && current != DEFAULT_LOOK {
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
    let total = vm.layers.len();
    let enabled = vm.layers.iter().filter(|row| row.enabled).count();
    ui.horizontal(|ui| {
        ui.strong(strings.layer_count(total, enabled));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .small_button(strings.get(StrKey::PluginActionAddLayer))
                .clicked()
            {
                actions.push(LayerStackAction::OpenPluginManager);
            }
        });
    });
}

/// Shared GPU layer total + AI capability cost footer (`ui-ux.md` §3.1B).
fn rail_footer(
    ui: &mut Ui,
    strings: &StringTable,
    ctrl: &AppController,
    vm: &UiViewModel,
    folded: &FoldedDiagnostics,
    out: &mut Vec<UiCommand>,
) {
    let total_ns: u64 = vm
        .layers
        .iter()
        .filter(|row| row.enabled)
        .filter_map(|row| folded.layer(row.instance_id))
        .map(|badge| u64::from(badge.median_ns))
        .sum();
    if total_ns > 0 {
        ui.weak(strings.sigma_total(total_ns as f32 / 1_000_000.0));
    }
    if vm.ai_models_attention {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                theme::STATE_WARN_TEXT,
                strings.get(StrKey::AiMissingModelTitle),
            );
            if ui.small_button(strings.get(StrKey::ActionSetup)).clicked() {
                out.push(UiCommand::SetRightRailTab(RightRailTab::AiModels));
            }
        });
    } else if !ctrl.effective_requires_matting() {
        ui.weak(strings.get(StrKey::AiSharedFooterIdle));
    } else if vm.ai_telemetry.cpu_ep_clamped {
        let ms = vm.ai_telemetry.inference_ns as f32 / 1_000_000.0;
        ui.colored_label(
            theme::STATE_INFO_TEXT,
            format!("{} {ms:.1} ms", strings.get(StrKey::AiStatusCpuFallback)),
        );
    } else if vm.ai_telemetry.decoupled_30hz {
        let ms = vm.ai_telemetry.inference_ns as f32 / 1_000_000.0;
        ui.colored_label(
            theme::STATE_WARN_TEXT,
            format!("{} {ms:.1} ms", strings.get(StrKey::DiagDecoupled30Hz)),
        );
    } else {
        let ms = vm.ai_telemetry.inference_ns as f32 / 1_000_000.0;
        let ep_label = vm.ai_telemetry.active_ep.map_or_else(
            || strings.get(StrKey::DiagNoGpuProvider).to_owned(),
            |ep| ep.to_string(),
        );
        ui.colored_label(theme::TEXT_SECONDARY, format!("{ep_label} {ms:.1} ms"));
    }
}

// ---------------------------------------------------------------------------
// Layer rows (compact 2-line anatomy, top = foreground)
// ---------------------------------------------------------------------------

/// Exponential ease-out speed for layer reorder animations (higher = snappier).
const DRAG_ANIM_SPEED: f32 = 18.0;
/// Distance (pt) at which an animated row snaps cleanly to its resting slot.
const SNAP_EPSILON_PX: f32 = 0.5;

/// Advance one row's visual Y toward `target` using frame-rate-independent
/// exponential smoothing. Returns `(next_y, still_animating)`.
pub(super) fn step_animated_y(current: f32, target: f32, dt: f32) -> (f32, bool) {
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
    // UX-03: the anchor glyphs (▲/▼) were fallback boxes — painted triangles
    // next to the plain-text labels, which stay readable if an icon fails
    // (the labels are the anchor; the triangle is decoration).
    ui.horizontal(|ui| {
        let anchor_icon = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover()).1;
        theme::paint_icon(
            &ui.painter_at(anchor_icon.rect),
            anchor_icon.rect,
            theme::Icon::TriangleUp,
            theme::TEXT_MUTED,
        );
        ui.colored_label(theme::TEXT_MUTED, strings.get(StrKey::AnchorForeground));
    });

    let list_left = ui.cursor().left();
    let list_top = ui.cursor().top();
    let list_width = ui.available_width();
    let gap = ui.spacing().item_spacing.y;
    let line_h = ui.text_style_height(&egui::TextStyle::Body);
    let fallback_h = 2.0 * line_h + gap + 2.0 * theme::spacing::XS;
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
            let (next, moving) = step_animated_y(cur, desired_tops[i], dt);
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
                theme::spacing::XS,
                theme::ACCENT_SIGNAL.gamma_multiply(0.08),
                Stroke::new(1.0, theme::ACCENT_SIGNAL.gamma_multiply(0.55)),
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
            theme::TEXT_MUTED,
        );
        ui.colored_label(theme::TEXT_MUTED, strings.get(StrKey::AnchorBackground));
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
    // `⋯` menu button, enabled checkbox, drag handle, and re-enable button sit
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

    let mut frame = Frame::new()
        .fill(if selected || is_dragged {
            theme::BG_SURFACE_ACTIVE
        } else {
            theme::BG_SURFACE
        })
        .stroke(Stroke::new(
            if is_dragged { 1.5 } else { 1.0 },
            if selected || is_dragged {
                theme::ACCENT_SIGNAL
            } else {
                theme::BORDER_SUBTLE
            },
        ))
        .corner_radius(theme::spacing::XS)
        .inner_margin(Margin::symmetric(
            theme::spacing::XS as i8,
            theme::spacing::XS as i8,
        ));
    if is_dragged {
        frame = frame.shadow(egui::Shadow {
            offset: [0, 4],
            blur: 12,
            spread: 0,
            color: Color32::from_black_alpha(110),
        });
    }
    let frame_resp = frame.show(ui, |ui| {
        // The icon column spans two text lines; the 28 px ⋯ button grows
        // line 1, so the two-line stack decides the final card height.
        let line_h = ui.text_style_height(&egui::TextStyle::Body);
        let rows_h = 2.0 * line_h + ui.spacing().item_spacing.y;

        ui.horizontal(|ui| {
            // Tighter row spacing (default is 8 px) so the icon column and
            // text stack sit close to the drag handle. Scoped to this row
            // (child Uis inherit the copy).
            ui.spacing_mut().item_spacing.x = theme::spacing::XS;
            // UX-03: drag handle — painted grip dots (the `⠿` glyph was a
            // fallback box), a ≥28×28 hit target, visible tooltip and
            // AccessKit name (frozen `A11yDrag`). The layout slot hugs the
            // glyph so the icon column sits close; the hit target is an
            // invisible interact rect anchored at the slot's left edge (a
            // centered rect would be clipped by the frame). egui routes a
            // drag to the only drag-sensing widget under the pointer, so
            // the overlap with the hover-only icon column is harmless.
            // Pointer reorder keeps the insertion bar.
            const GRIP_SLOT_WIDTH: f32 = 16.0;
            let (slot_rect, _) = ui
                .allocate_exact_size(vec2(GRIP_SLOT_WIDTH, theme::MIN_HIT_TARGET), Sense::hover());
            // Paint the grip at its natural size (paint_icon scales by the
            // rect's short edge), centered in the slot.
            let glyph_rect = Rect::from_center_size(
                slot_rect.center(),
                vec2(theme::MIN_HIT_TARGET, theme::MIN_HIT_TARGET),
            );
            theme::paint_icon(
                &ui.painter_at(glyph_rect),
                glyph_rect,
                theme::Icon::DragGrip,
                theme::TEXT_MUTED,
            );
            let hit_rect = Rect::from_min_size(
                slot_rect.left_top(),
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

            // Icon column: square, two text lines tall, spanning both
            // rows. Decode + cache shared with the Plugin Manager modal;
            // plugins without an icon fall back to a grey monogram on the
            // icon surface (same as the modal's list rows).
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
                // White rounded square, grey monogram (user spec) — the
                // 4 px radius matches the Plugin Manager's icon chip. One
                // shape carries fill + stroke so both share a single
                // tessellated path; drawing them as two rects (fill via
                // `rect_filled`, stroke via `rect_stroke`) tessellates the
                // rounded corners independently and the edges diverge at
                // the corners — visible as broken corners on the white chip.
                painter.rect(
                    icon_rect,
                    4.0,
                    Color32::WHITE,
                    egui::Stroke::new(1.0, theme::BORDER_SUBTLE),
                    egui::StrokeKind::Inside,
                );
                if let Some(monogram) = super::modals::monogram_for_name(
                    ctrl.plugin_display_name(&row.plugin_id).as_str(),
                ) {
                    let font = egui::FontId::new(
                        (rows_h * 0.36).clamp(11.0, 15.0),
                        egui::FontFamily::Proportional,
                    );
                    painter.text(
                        icon_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        monogram,
                        font,
                        theme::TEXT_MUTED,
                    );
                }
            }

            ui.vertical(|ui| {
                // --- Line 1: switch, name, ⋯ menu ---
                ui.horizontal(|ui| {
                    // Enable switch — toggling emits SetLayerEnabled.
                    let mut enabled = row.enabled;
                    if ui.checkbox(&mut enabled, "").changed() {
                        actions.push(LayerStackAction::SetLayerEnabled {
                            instance_id: row.instance_id,
                            enabled,
                        });
                    }

                    // Truncated name with stable `#N` + full tooltip — or the
                    // inline rename editor (finding 24) when this row is the one
                    // being renamed. The ⋯ menu's width is reserved so a long
                    // name truncates with "…" instead of painting over it.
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
                        // Explicit left-aligned slot: `add_sized` wraps the label
                        // in a centered-and-justified layout, which centers short
                        // names and stretches them across the whole slot.
                        let title_resp = ui
                            .allocate_ui_with_layout(
                                vec2(name_width, line_h),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.add(
                                        Label::new(RichText::new(format!(
                                            "#{} {name}",
                                            row.instance_id
                                        )))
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

                    // Right-aligned ⋯ menu. UX-03: painted three-dot icon (the
                    // `⋯` glyph was a fallback box), ≥28×28 target, frozen
                    // `A11yLayerMenu` name + visible tooltip.
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let menu_name = strings.get(StrKey::A11yLayerMenu);
                        theme::icon_menu_button(
                            ui,
                            Id::new(("row_menu_button", row.instance_id)),
                            theme::Icon::MenuDots,
                            theme::TEXT_SECONDARY,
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

                // --- Line 2: status pills + right-aligned cost badge (under the
                // ⋯ menu); the share bar is drawn below the frame ---
                ui.horizontal(|ui| {
                    let is_interactive = ctrl.manifest(&row.plugin_id).is_some_and(|m| {
                        m.kind == Some(LayerKind::Interactive) || m.wasm.is_some()
                    });
                    if missing {
                        ui.colored_label(
                            theme::STATE_WARN_TEXT,
                            strings.get(StrKey::PillMissingPlugin),
                        );
                    }
                    if row.is_trapped {
                        let label = strings.get(StrKey::Tier2TrappedClickReset);
                        let btn = Button::new(RichText::new(label).color(theme::STATE_ERROR_TEXT))
                            .fill(theme::BG_SURFACE)
                            .stroke(Stroke::new(1.0, theme::STATE_ERROR))
                            .small();
                        let resp = ui
                            .add(btn)
                            .on_hover_text(row.last_trap_reason.as_deref().unwrap_or(label));
                        if resp.clicked() {
                            out.push(UiCommand::ResetTrappedPlugin(row.plugin_id.clone()));
                        }
                    } else if traps >= 1 {
                        ui.colored_label(
                            theme::STATE_ERROR_TEXT,
                            strings.get(StrKey::PillTrappedTdr),
                        );
                        if ui
                            .small_button(strings.get(ctrl.re_enable_key(&row.plugin_id)))
                            .clicked()
                        {
                            actions.push(LayerStackAction::ReEnableShader {
                                plugin_id: row.plugin_id.clone(),
                            });
                        }
                    } else if row.enabled && !missing && row.is_idle_zero_gpu {
                        ui.colored_label(
                            theme::TEXT_MUTED,
                            format!(
                                "{} · {}",
                                strings.get(StrKey::Tier2WasmBadge),
                                strings.get(StrKey::Tier2IdleZeroGpu),
                            ),
                        );
                    } else if is_interactive && row.enabled && !missing {
                        ui.colored_label(
                            theme::TEXT_SECONDARY,
                            strings.get(StrKey::Tier2WasmBadge),
                        );
                    }
                    if row.enabled && !missing && !row.is_trapped && !row.is_idle_zero_gpu {
                        if let Some(badge) = folded.layer(row.instance_id) {
                            let ms = badge.median_ns as f32 / 1_000_000.0;
                            let approximate = badge.source == BadgeSource::CpuFallbackApprox;
                            let text = strings.cost_badge(ms, approximate);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if approximate {
                                    // CPU-fallback approximation: "~" pill with a
                                    // subtle stroke (dashed styling is cosmetic).
                                    Frame::new()
                                        .fill(theme::BG_CHROME)
                                        .stroke(Stroke::new(1.0, theme::TEXT_MUTED))
                                        .corner_radius(theme::spacing::XS)
                                        .inner_margin(Margin::symmetric(
                                            theme::spacing::XS as i8,
                                            1,
                                        ))
                                        .show(ui, |ui| {
                                            ui.monospace(text);
                                        });
                                } else {
                                    ui.monospace(
                                        RichText::new(text).color(theme::ACCENT_SIGNAL_TEXT),
                                    );
                                }
                            });
                        }
                    }
                });
            });
        });
    });

    let row_rect = frame_resp.response.rect;

    // Secondary-click context menu anywhere on the row (does not occlude
    // primary clicks on child controls).
    if ui.rect_contains_pointer(row_rect) && ui.input(|i| i.pointer.secondary_clicked()) {
        state.context_menu_row = Some(row.instance_id);
    }

    // 2 px share-of-total cost bar along the row's bottom edge.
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
        let width = row_rect.width() * share;
        ui.painter().rect_filled(
            Rect::from_min_size(
                pos2(row_rect.right() - width, row_rect.bottom() - 2.0),
                vec2(width, 2.0),
            ),
            0.0,
            theme::ACCENT_SIGNAL,
        );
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
        .show(|ui| {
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
    let mut dup_btn = ui.add_enabled(
        !at_cap,
        Button::new(strings.get(StrKey::MenuDuplicate)).small(),
    );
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
    if ui.small_button(strings.get(StrKey::ActionRename)).clicked() {
        state.renaming = Some((row.instance_id, current_label.to_owned()));
    }
    if index > 0 && ui.small_button(strings.get(StrKey::MenuMoveUp)).clicked() {
        actions.push(LayerStackAction::MoveLayer {
            instance_id: row.instance_id,
            target: index - 1,
        });
    }
    if index + 1 < total && ui.small_button(strings.get(StrKey::MenuMoveDown)).clicked() {
        actions.push(LayerStackAction::MoveLayer {
            instance_id: row.instance_id,
            target: index + 1,
        });
    }
    if index > 0
        && ui
            .small_button(strings.get(StrKey::MenuMoveToTop))
            .clicked()
    {
        actions.push(LayerStackAction::MoveLayer {
            instance_id: row.instance_id,
            target: 0,
        });
    }
    if index + 1 < total
        && ui
            .small_button(strings.get(StrKey::MenuMoveToBottom))
            .clicked()
    {
        actions.push(LayerStackAction::MoveLayer {
            instance_id: row.instance_id,
            target: total - 1,
        });
    }
    if ui
        .small_button(strings.get(StrKey::MenuMeasureDelta))
        .clicked()
    {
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
    if ui.small_button(strings.get(StrKey::MenuRemove)).clicked() {
        actions.push(LayerStackAction::RemoveLayer {
            instance_id: row.instance_id,
        });
    }
}
