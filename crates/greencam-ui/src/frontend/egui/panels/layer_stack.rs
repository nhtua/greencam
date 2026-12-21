//! Layers & Look Rail panel (M5 plan Task 10, `ui-ux.md` §4.3).
//!
//! Pure presentation: reads [`UiViewModel`] + [`StringTable`] + [`AppController`]
//! read accessors, appends [`UiCommand`]s, and emits panel-local
//! [`LayerStackAction`]s for the layer-stack operations the frozen `UiCommand`
//! set cannot express (the Task 11 shell dispatches those to `AppController`
//! mutators). Zero inline user-facing string literals (all copy via
//! [`StrKey`]/[`StringTable`]); zero pipeline or `std::fs` calls.
//!
//! Layout: Look header (dropdown + `*` dirty + Save/SaveAs/Revert/Rename/
//! Delete) → `"3 layers (2 on)"` count + `+ Add Layer ▾` popover → compact
//! 2-line rows (top = foreground) → `Σ layers` footer → empty-state starters.

use egui::{
    pos2, vec2, Align, Button, ComboBox, Event, Frame, Id, Key, Label, Layout, Margin, Popup,
    PopupAnchor, PopupCloseBehavior, Rect, RichText, Sense, Stroke, TextEdit, Ui,
};

use greencam_plugin::manifest::PluginManifest;

use crate::app::command::{LookAction, UiCommand};
use crate::app::controller::{AppController, MAX_LAYERS};
use crate::app::diagnostics::{BadgeSource, FoldedDiagnostics};
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::persistence::DEFAULT_LOOK;
use crate::app::view_model::{LayerRowView, UiViewModel};
use crate::frontend::egui::theme;

/// M4 proof-plugin ids for the one-click empty-state starters (`ui-ux` §4.3:
/// "instantiating M4 proof plugins immediately"). These are internal plugin
/// identifiers, not user-facing copy — button labels come from [`StrKey`].
const STARTER_TINT_PLUGIN: &str = "tint-color";
const STARTER_STICKER_PLUGIN: &str = "image-sticker";

/// Layer-stack operations the frozen `UiCommand` set cannot express. The
/// shell (Task 11) dispatches these to `AppController` mutators; panel code
/// never calls mutators itself (pure-presentation rule).
#[derive(Clone, Debug, PartialEq)]
pub enum LayerStackAction {
    /// Instantiate `plugin_id` at the end of the stack.
    AddLayer { plugin_id: String },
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
    /// `+ Add Layer` popover open.
    pub add_popover_open: bool,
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
    /// Pointer-drag reorder in flight: (instance id, insertion index).
    pub dragging: Option<(u64, usize)>,
    /// Last-frame row geometry (drag insertion math reads the previous
    /// frame's rects).
    pub last_row_rects: Vec<(u64, Rect)>,
    /// AccessKit announcement text for the shell (reorder announcements).
    pub last_announcement: Option<String>,
}

/// Pictographic glyph kept as text: `*` (dirty marker) — ASCII, renders in
/// every font in the chain. Every other former panel glyph (⠿ ⋯ ▲ ▼ ▾) is
/// UX-03: it rendered as a fallback box in the proportional font chain, so
/// those icons are now painted vectors from [`theme`] (see the Task 5
/// commit message for the full inventory).
const GLYPH_DIRTY: &str = "*";

/// Humanize a plugin slug for display (`tint-color` → `Tint Color`). The
/// controller's humanizer is private and `PluginManifest` carries no title
/// field, so panels do it locally (pure string transform, no I/O). Shared
/// by the layer-stack and inspector panels.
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

/// Render the Layers & Look rail content into `ui` (`ui-ux` §4.3).
#[allow(clippy::too_many_arguments)]
pub fn render(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    manifests: &[PluginManifest],
    folded: &FoldedDiagnostics,
    state: &mut LayerStackState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<LayerStackAction>,
) {
    handle_keyboard(ui, vm, strings, state, out, actions);
    ui.vertical(|ui| {
        // UX-05: 8 px section gaps on the 4 px scale (egui's 3 px default
        // packed the header, the count row, and the list together).
        ui.spacing_mut().item_spacing.y = theme::spacing::SM;
        look_header(ui, strings, ctrl, state, out);
        // UX-05: `border.subtle` hairline between the Look header and the
        // stack (the theme's noninteractive stroke IS `BORDER_SUBTLE`).
        ui.separator();
        stack_controls(ui, vm, strings, state, manifests, actions);
        let enabled = vm.layers.iter().filter(|row| row.enabled).count();
        if enabled == 0 {
            empty_state(ui, strings, actions);
        }
        if !vm.layers.is_empty() {
            // UX-05: 4 px row/control gaps inside the stack block.
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = theme::spacing::XS;
                layer_list(ui, vm, strings, ctrl, folded, state, out, actions);
                rail_footer(ui, strings, vm, folded);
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
                    reorder(vm, strings, state, actions, idx, -1);
                } else if state.grabbed.is_some() {
                    reorder(vm, strings, state, actions, idx, -1);
                    state.grabbed = Some(clamp_index(idx as isize - 1, vm.layers.len()));
                } else {
                    move_roving(vm, state, out, -1);
                }
            }
            Key::ArrowDown => {
                if modifiers.alt {
                    reorder(vm, strings, state, actions, idx, 1);
                } else if state.grabbed.is_some() {
                    reorder(vm, strings, state, actions, idx, 1);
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
            Some(strings.moved_to_position(&humanize(&row.plugin_id), target + 1, total));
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

    // Inline Look-name editor (Save As / Rename) — Enter commits, Esc cancels.
    if let Some(edit) = state.look_edit.clone() {
        let (is_rename, from, mut buf) = match edit {
            LookEdit::SaveAs { buf } => (false, String::new(), buf),
            LookEdit::Rename { from, buf } => (true, from, buf),
        };
        ui.horizontal(|ui| {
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
            if enter && !buf.is_empty() {
                if is_rename {
                    out.push(UiCommand::Look(LookAction::Rename { from, to: buf }));
                } else {
                    out.push(UiCommand::Look(LookAction::SaveAs { name: buf }));
                }
                state.look_edit = None;
            } else if esc {
                state.look_edit = None;
            } else {
                state.look_edit = Some(if is_rename {
                    LookEdit::Rename { from, buf }
                } else {
                    LookEdit::SaveAs { buf }
                });
            }
        });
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
// Empty state & footer
// ---------------------------------------------------------------------------

/// Zero-enabled-layers onboarding card with 1-click M4 proof-plugin
/// starters (`ui-ux` §4.3 "Empty State").
fn empty_state(ui: &mut Ui, strings: &StringTable, actions: &mut Vec<LayerStackAction>) {
    Frame::new()
        .fill(theme::BG_SURFACE)
        .corner_radius(theme::spacing::SM)
        .inner_margin(theme::spacing::MD)
        .show(ui, |ui| {
            ui.weak(strings.empty_state_card(0.0));
            ui.add_space(theme::spacing::SM);
            ui.horizontal(|ui| {
                if ui
                    .small_button(strings.get(StrKey::StarterWarmTint))
                    .clicked()
                {
                    actions.push(LayerStackAction::AddLayer {
                        plugin_id: STARTER_TINT_PLUGIN.to_owned(),
                    });
                }
                if ui
                    .small_button(strings.get(StrKey::StarterAddSticker))
                    .clicked()
                {
                    actions.push(LayerStackAction::AddLayer {
                        plugin_id: STARTER_STICKER_PLUGIN.to_owned(),
                    });
                }
            });
        });
}

/// `Σ layers 0.6 ms` footer: total active layer cost share.
fn rail_footer(ui: &mut Ui, strings: &StringTable, vm: &UiViewModel, folded: &FoldedDiagnostics) {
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
}

// ---------------------------------------------------------------------------
// Stack controls: count + `+ Add Layer` popover
// ---------------------------------------------------------------------------

fn stack_controls(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    state: &mut LayerStackState,
    manifests: &[PluginManifest],
    actions: &mut Vec<LayerStackAction>,
) {
    let total = vm.layers.len();
    let enabled = vm.layers.iter().filter(|row| row.enabled).count();
    let at_cap = total >= MAX_LAYERS;

    let mut add_rect = Rect::ZERO;
    ui.horizontal(|ui| {
        ui.strong(strings.layer_count(total, enabled));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // UX-03: the `▾` glyph was a fallback box — the disclosure chevron
            // is painted at the button's trailing edge instead; the label
            // stays plain text.
            let mut add_btn =
                ui.add_enabled(!at_cap, Button::new(strings.get(StrKey::ActionAddLayer)));
            if at_cap {
                add_btn = add_btn.on_hover_text(strings.get(StrKey::MaxLayersReached));
            }
            let chevron = Rect::from_center_size(
                add_btn.rect.right_center() - vec2(theme::spacing::MD, 0.0),
                vec2(
                    theme::spacing::SM + theme::spacing::XS,
                    theme::spacing::SM + theme::spacing::XS,
                ),
            );
            theme::paint_icon(
                &ui.painter_at(chevron),
                chevron,
                theme::Icon::ChevronDown,
                theme::TEXT_SECONDARY,
            );
            if add_btn.clicked() {
                state.add_popover_open = !state.add_popover_open;
            }
            add_rect = add_btn.rect;
        });
    });

    if state.add_popover_open {
        add_layer_popover(ui, strings, state, manifests, actions, add_rect);
    }
}

/// `+ Add Layer ▾` popover (ui-ux §4.3): M6-disabled built-ins, installed
/// plugins with `Bundled`/`Unverified` badges and a collapsible `Details ▸`.
fn add_layer_popover(
    ui: &mut Ui,
    strings: &StringTable,
    state: &mut LayerStackState,
    manifests: &[PluginManifest],
    actions: &mut Vec<LayerStackAction>,
    anchor: Rect,
) {
    // Plugin picks land in a local flag: `open_bool` holds the mutable borrow
    // of `state.add_popover_open` for the duration of `show`.
    let mut picked: Option<String> = None;

    Popup::new(
        Id::new("add_layer_popover"),
        ui.ctx().clone(),
        PopupAnchor::ParentRect(anchor),
        ui.layer_id(),
    )
    .open_bool(&mut state.add_popover_open)
    .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
    .show(|ui| {
        // Built-ins: disabled in M5 with a clear caption — never a broken
        // no-op control (ui-ux §4.3).
        ui.add_enabled(false, Label::new(strings.get(StrKey::BuiltinPersonCutout)));
        ui.add_enabled(
            false,
            Label::new(strings.get(StrKey::BuiltinBackgroundBlur)),
        );
        ui.weak(strings.get(StrKey::RequiresAiMattingM6));
        if !manifests.is_empty() {
            ui.separator();
        }
        for manifest in manifests {
            plugin_popover_row(ui, strings, manifest, &mut picked);
        }
    });

    if let Some(plugin_id) = picked {
        actions.push(LayerStackAction::AddLayer { plugin_id });
        state.add_popover_open = false;
    }
}

fn plugin_popover_row(
    ui: &mut Ui,
    strings: &StringTable,
    manifest: &PluginManifest,
    picked: &mut Option<String>,
) {
    let name = humanize(&manifest.id);
    ui.horizontal(|ui| {
        if ui.selectable_label(false, name.as_str()).clicked() {
            *picked = Some(manifest.id.clone());
        }
        // `Bundled` vs `Unverified`: `trusted` is host-derived and always
        // `false` in v2.0, so community plugins render `Unverified` + tooltip.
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
            RichText::new(badge).size(theme::caption_font().size),
        );
        if !manifest.trusted {
            badge_resp.on_hover_text(strings.get(StrKey::BadgeUnverifiedTooltip));
        }
    });
    // Collapsible `Details ▸`: Tier + requires[] metadata.
    ui.collapsing(strings.get(StrKey::DetailsDisclosure), |ui| {
        ui.weak(strings.get(StrKey::Tier1Wgsl));
        for requirement in &manifest.requires {
            ui.monospace(requirement);
        }
    });
}

// ---------------------------------------------------------------------------
// Layer rows (compact 2-line anatomy, top = foreground)
// ---------------------------------------------------------------------------

/// The layer row list with roving tabindex, pointer-drag reorder, per-row
/// context menus, cost badges, and 2 px share-of-total cost bars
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

    let mut row_rects: Vec<(u64, Rect)> = Vec::new();
    for (index, row) in vm.layers.iter().enumerate() {
        layer_row(
            ui,
            vm,
            index,
            row,
            strings,
            ctrl,
            folded,
            state,
            out,
            actions,
            &mut row_rects,
        );
    }

    // 2 px accent insertion bar while dragging (ui-ux §4.3).
    if let Some((_, insertion)) = state.dragging {
        if let Some(bar_y) = insertion_bar_y(&state.last_row_rects, insertion) {
            let x = ui.min_rect().left();
            ui.painter().rect_filled(
                Rect::from_min_size(pos2(x, bar_y), vec2(ui.max_rect().right() - x, 2.0)),
                0.0,
                theme::ACCENT_SIGNAL,
            );
        }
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
    state.last_row_rects = row_rects;
}

/// Y coordinate for the drag insertion bar: top edge of the row being
/// inserted before, or the bottom edge when appending at the end.
fn insertion_bar_y(row_rects: &[(u64, Rect)], insertion: usize) -> Option<f32> {
    if row_rects.is_empty() {
        return None;
    }
    row_rects.get(insertion).map_or_else(
        || row_rects.last().map(|(_, rect)| rect.bottom()),
        |(_, rect)| Some(rect.top()),
    )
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
    row_rects: &mut Vec<(u64, Rect)>,
) {
    let row_id = Id::new(("layer_row", row.instance_id));
    let selected = ctrl.selected_layer() == Some(row.instance_id);
    let missing = ctrl.manifest(&row.plugin_id).is_none();
    let traps = ctrl.gpu_trap_count(&row.plugin_id);
    // Finding 24: show the user's label when one exists, else the humanized
    // plugin id. The same name feeds the row label, its tooltip, and the
    // reorder announcement.
    let name = ctrl
        .layer_label(row.instance_id)
        .map_or_else(|| humanize(&row.plugin_id), |l| l.to_owned());
    let total = vm.layers.len();

    let frame_resp = Frame::new()
        .fill(if selected {
            theme::BG_SURFACE_ACTIVE
        } else {
            theme::BG_SURFACE
        })
        .stroke(Stroke::new(
            1.0,
            if selected {
                theme::ACCENT_SIGNAL
            } else {
                theme::BORDER_SUBTLE
            },
        ))
        .corner_radius(theme::spacing::XS)
        .inner_margin(Margin::symmetric(
            theme::spacing::SM as i8,
            theme::spacing::XS as i8,
        ))
        .show(ui, |ui| {
            // --- Line 1: handle, switch, name, cost badge, ⋯ menu ---
            ui.horizontal(|ui| {
                // UX-03: drag handle — painted grip dots (the `⠿` glyph was a
                // fallback box), a ≥28×28 response rect, visible tooltip and
                // AccessKit name (frozen `A11yDrag`). Pointer reorder keeps
                // the insertion bar.
                let (handle_rect, drag_resp) = ui.allocate_exact_size(
                    vec2(theme::MIN_HIT_TARGET, theme::MIN_HIT_TARGET),
                    Sense::drag(),
                );
                theme::paint_icon(
                    &ui.painter_at(handle_rect),
                    handle_rect,
                    theme::Icon::DragGrip,
                    theme::TEXT_MUTED,
                );
                let drag_name = strings.get(StrKey::A11yDrag);
                let drag = drag_resp.on_hover_text(drag_name);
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
                if drag.drag_started() {
                    state.dragging = Some((row.instance_id, index));
                }
                if drag.dragged() {
                    if let Some(pointer) = ui.ctx().pointer_interact_pos() {
                        let mut insertion = total;
                        for (i, (_, rect)) in state.last_row_rects.iter().enumerate() {
                            if pointer.y < rect.center().y {
                                insertion = i;
                                break;
                            }
                        }
                        state.dragging = Some((row.instance_id, insertion));
                    }
                }
                if drag.drag_stopped() {
                    if let Some((dragged_id, target)) = state.dragging.take() {
                        if let Some(dragged_row) =
                            vm.layers.iter().find(|r| r.instance_id == dragged_id)
                        {
                            let current = vm
                                .layers
                                .iter()
                                .position(|r| r.instance_id == dragged_id)
                                .unwrap_or(index);
                            if target != current {
                                actions.push(LayerStackAction::MoveLayer {
                                    instance_id: dragged_id,
                                    target,
                                });
                                state.last_announcement = Some(strings.moved_to_position(
                                    &ctrl.layer_label(dragged_row.instance_id).map_or_else(
                                        || humanize(&dragged_row.plugin_id),
                                        |l| l.to_owned(),
                                    ),
                                    target + 1,
                                    total,
                                ));
                            }
                        }
                    }
                }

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
                // being renamed.
                if state
                    .renaming
                    .as_ref()
                    .is_some_and(|(id, _)| *id == row.instance_id)
                {
                    render_rename_editor(ui, state, out, actions, row.instance_id);
                } else {
                    ui.add(
                        Label::new(RichText::new(format!("#{} {name}", row.instance_id)))
                            .truncate(),
                    )
                    .on_hover_text(name.as_str());
                }

                // Right-aligned cost badge + menu button. UX-03: painted
                // three-dot icon (the `⋯` glyph was a fallback box), ≥28×28
                // target, frozen `A11yLayerMenu` name + visible tooltip.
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
                    if row.enabled && !missing {
                        if let Some(badge) = folded.layer(row.instance_id) {
                            let ms = badge.median_ns as f32 / 1_000_000.0;
                            let approximate = badge.source == BadgeSource::CpuFallbackApprox;
                            let text = strings.cost_badge(ms, approximate);
                            if approximate {
                                // CPU-fallback approximation: "~" pill with a
                                // subtle stroke (dashed styling is cosmetic).
                                Frame::new()
                                    .fill(theme::BG_CHROME)
                                    .stroke(Stroke::new(1.0, theme::TEXT_MUTED))
                                    .corner_radius(theme::spacing::XS)
                                    .inner_margin(Margin::symmetric(theme::spacing::XS as i8, 1))
                                    .show(ui, |ui| {
                                        ui.monospace(text);
                                    });
                            } else {
                                ui.monospace(RichText::new(text).color(theme::ACCENT_SIGNAL_TEXT));
                            }
                        }
                    }
                });
            });

            // --- Line 2: status pills (+ share bar drawn below the frame) ---
            ui.horizontal(|ui| {
                if missing {
                    ui.colored_label(
                        theme::STATE_WARN_TEXT,
                        strings.get(StrKey::PillMissingPlugin),
                    );
                }
                if traps >= 1 {
                    ui.colored_label(theme::STATE_ERROR_TEXT, strings.get(StrKey::PillTrappedTdr));
                    if ui
                        .small_button(strings.get(ctrl.re_enable_key(&row.plugin_id)))
                        .clicked()
                    {
                        actions.push(LayerStackAction::ReEnableShader {
                            plugin_id: row.plugin_id.clone(),
                        });
                    }
                }
            });
        });

    let row_rect = frame_resp.response.rect;

    // Whole-row interaction: click selects (roving tabindex focus), the
    // secondary button opens the context menu.
    let row_resp = ui.interact(row_rect, row_id, Sense::click());
    if row_resp.clicked() {
        state.roving_index = Some(index);
        ui.ctx().memory_mut(|m| m.request_focus(row_id));
        out.push(UiCommand::SelectLayer(Some(row.instance_id)));
    }
    if row_resp.secondary_clicked() {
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

    row_rects.push((row.instance_id, row_rect));

    // Right-click context menu (same content as the ⋯ menu).
    if state.context_menu_row == Some(row.instance_id) {
        let mut menu_open = true;
        Popup::new(
            Id::new(("row_menu", row.instance_id)),
            ui.ctx().clone(),
            PopupAnchor::from(&row_resp),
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
