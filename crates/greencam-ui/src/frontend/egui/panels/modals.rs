//! Unsaved-Look Quit confirmation modal (M5 plan Task 9;
//! [`ui-ux.md`](../../../../../../docs/modules/m5-desktop-ui/ui-ux.md) §5):
//! the only modal in M5. The shell calls it on every close attempt; it
//! renders only while the Look draft is dirty
//! ([`AppController::is_dirty`]). Answers leave as the frozen
//! [`UiCommand::Quit`]; `Escape` or a backdrop click cancels. The egui modal
//! backdrop covers the viewport, trapping pointer + focus inside the dialog.
//!
//! Pure presentation: dirty state and the Look name come from
//! [`AppController`] public accessors, all copy from [`StringTable`]. Zero
//! inline user-facing string literals, zero pipeline / `std::fs` calls.

use crate::app::command::{LookAction, QuitChoice, UiCommand};
use crate::app::controller::{AppController, QuitSaveFailure};
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::persistence::DEFAULT_LOOK;
use crate::frontend::egui::panels::PanelOut;
use crate::frontend::egui::theme;
use crate::frontend::egui::widgets::{
    self, sheet_frame, sunken_well, tactile_button, tactile_capsule_button, ButtonTone,
};

/// Stable modal id (allowlisted `Id::new` key — never displayed copy).
#[must_use]
pub fn modal_id() -> egui::Id {
    egui::Id::new("greencam.quit_modal")
}

/// The frozen command a modal answer emits (ui-ux §5). Split out so the
/// answer mapping is unit-testable without synthesizing pointer clicks.
#[must_use]
pub fn quit_answer(choice: QuitChoice) -> UiCommand {
    UiCommand::Quit(choice)
}

/// The commands the `Save & Quit` button emits (finding 5). A dirty
/// `"Default"` draft is read-only, so the button routes through Save As
/// first; the frozen [`QuitChoice::SaveAndQuit`] answer always follows and
/// the controller quits only if that save chain succeeded. An empty Save As
/// name falls through to the controller's `DefaultReadOnly` refusal, which
/// the modal renders — nothing is ever silently discarded.
#[must_use]
pub fn save_and_quit_commands(is_default: bool, new_name: &str) -> Vec<UiCommand> {
    let mut commands = Vec::new();
    if is_default {
        let trimmed = new_name.trim();
        if !trimmed.is_empty() {
            commands.push(UiCommand::Look(LookAction::SaveAs {
                name: trimmed.to_owned(),
            }));
        }
    }
    commands.push(quit_answer(QuitChoice::SaveAndQuit));
    commands
}

/// Stable id of the Save As name buffer (finding 5). The buffer lives in
/// egui's per-`Id` temp storage so the modal stays a pure function of the
/// controller + `PanelOut` (the shell owns no modal state).
fn save_as_name_id() -> egui::Id {
    modal_id().with("save_as_name")
}

/// Stable id of the Save As name FIELD (Task 4): the initial-focus target
/// when a name is required, and what the headless tests address by id.
/// Non-displayed key — allowlisted like [`modal_id`].
fn save_as_field_id() -> egui::Id {
    modal_id().with("save_as_name_field")
}

/// Stable id of the captured trigger focus (Task 4: focus return on
/// close). Non-displayed key — allowlisted like [`modal_id`].
fn trigger_focus_id() -> egui::Id {
    modal_id().with("trigger_focus")
}

/// Review UX-08: stronger backdrop separation — the egui default scrim
/// (`from_black_alpha(100)`) reads too faint against the studio chrome,
/// so the dialog does not clearly separate from it. A heavier scrim makes
/// the dialog read as foreground.
pub(crate) const BACKDROP: egui::Color32 = egui::Color32::from_black_alpha(168);

/// Stable id of the "modal rendered at least once" marker (finding 48).
/// egui records the modal layer only at frame END (`Memory::end_pass` moves
/// `top_modal_layer_current_frame` into `top_modal_layer`), so on the
/// opening frame `is_top_modal` is `false` and `should_close()`'s Escape arm
/// is dead. The marker tells `quit_modal` whether the normal topmost-modal
/// path is live yet.
fn quit_seen_id() -> egui::Id {
    modal_id().with("quit_seen")
}

/// Render the quit dialog when the Look draft is dirty (the shell calls this
/// on every close attempt). Each closed path emits exactly one
/// [`UiCommand::Quit`]: a button click emits its own answer, and
/// `Escape`/backdrop close emits [`QuitChoice::Cancel`]. A CLEAN draft
/// renders no UI but still emits exactly one `Quit(Cancel)` (finding 37):
/// global shortcuts can make the draft clean while a close request is
/// outstanding, and the Cancel answer is what clears the shell's
/// `close_requested` flag — without it the stale close state is stranded.
///
/// Task 4 (review UX-08 / D2): the prompt drops the undo-depth count for
/// the frozen `"Unsaved changes to '<Look>'"` formatter; `Save & Quit` is
/// disabled until the trimmed Save As name is nonempty (a click that can
/// only fail is never permitted); initial focus lands on the name field
/// when a name is required, otherwise Cancel — never Discard & Quit; Enter
/// submits only from a valid name field; focus returns to the trigger on
/// close; a failed save keeps the dialog open with the draft intact.
///
/// `Escape` works on the OPENING frame too (finding 48): while egui has not
/// yet recorded the modal layer, Escape is handled explicitly (unless a
/// popup owns it); from frame 2 the normal topmost-modal path applies.
pub fn quit_modal(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    out: &mut PanelOut,
) {
    let ctx = ui.ctx().clone();
    if !controller.is_dirty() {
        // Finding 37: the draft became clean while `close_requested` was
        // outstanding (e.g. a global shortcut ran behind the modal). Emit
        // the frozen Cancel answer so the shell resets its close state —
        // and drop the frame marker so a re-opened modal gets the frame-1
        // Escape handling again. Focus returns to the trigger on close.
        ctx.data_mut(|d| d.remove_temp::<bool>(quit_seen_id()));
        if let Some(trigger) = ctx.data(|d| d.get_temp::<egui::Id>(trigger_focus_id())) {
            ctx.data_mut(|d| d.remove::<egui::Id>(trigger_focus_id()));
            ctx.memory_mut(|m| m.request_focus(trigger));
        }
        out.command(quit_answer(QuitChoice::Cancel));
        return;
    }
    let is_default = controller.look_name() == DEFAULT_LOOK;
    // Finding 48: frame-1 marker (see [`quit_seen_id`]). Computed BEFORE the
    // modal renders: the opening frame also captures the trigger focus and
    // places the initial focus (Task 4).
    let first_frame = !ctx
        .data(|d| d.get_temp::<bool>(quit_seen_id()))
        .unwrap_or(false);
    ctx.data_mut(|d| d.insert_temp(quit_seen_id(), true));

    // Task 4 (review UX-08 / W3C APG): remember what held focus when the
    // dialog opened so it can be restored on close. The capture survives a
    // failed-save re-open (the frame marker drops, but the trigger must
    // not be overwritten by whatever holds focus mid-session).
    if first_frame
        && ctx
            .data(|d| d.get_temp::<egui::Id>(trigger_focus_id()))
            .is_none()
    {
        if let Some(focus) = ctx.memory(|m| m.focused()) {
            ctx.data_mut(|d| d.insert_temp(trigger_focus_id(), focus));
        }
    }

    // Finding 48: a button answer ends the modal's life (the shell quits or
    // keeps `close_requested` set for a failed save); either way the frame
    // marker must not survive into a potential re-open.
    let mut answered = false;
    // A Cancel answer always closes the dialog (the shell clears
    // `close_requested`); a Save & Quit answer may keep it open when the
    // save fails, so focus is only restored for Cancel/close.
    let mut cancel_answered = false;
    let palette = theme::palette_for(ui.ctx());
    let error_fg = ui.visuals().error_fg_color;
    let modal = egui::Modal::new(modal_id())
        .frame(sheet_frame(ui.ctx(), None))
        .backdrop_color(BACKDROP)
        .show(ui.ctx(), |ui| {
            ui.set_width(420.0);
            ui.spacing_mut().item_spacing.y = theme::spacing::MD;

            // D2 resolved (review :200): no undo-depth count — the frozen
            // `"Unsaved changes to '<Look>'"` formatter.
            let mut title_font = theme::semibold_font();
            title_font.size = 16.0;
            ui.label(
                egui::RichText::new(strings.unsaved_changes_to(controller.look_name()))
                    .font(title_font)
                    .color(palette.text_primary),
            );

            // Finding 5: a failed `Save & Quit` keeps the modal open with a
            // visible reason — the draft was NOT discarded.
            if let Some(failure) = controller.quit_save_failure() {
                let text = match failure {
                    QuitSaveFailure::DefaultReadOnly => strings.get(StrKey::QuitSaveFailedDefault),
                    QuitSaveFailure::Io(_) => strings.get(StrKey::QuitSaveFailedIo),
                };
                ui.colored_label(error_fg, text);
            }

            // Finding 5: `"Default"` is read-only — Save & Quit routes through
            // Save As with an inline name field. Task 4: while the field is
            // empty, the frozen read-only explanation ("Default is
            // read-only. Enter a name to save a copy.") is the guidance
            // that suggests entering a valid name (no new StrKey).
            let mut save_as_name = String::new();
            if is_default {
                if save_as_name.trim().is_empty() {
                    ui.label(
                        egui::RichText::new(strings.get(StrKey::DefaultReadOnlySaveCopy))
                            .color(palette.text_secondary),
                    );
                }
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(strings.get(StrKey::QuitSaveAsNameLabel))
                            .color(palette.text_secondary),
                    );
                    save_as_name = ui
                        .ctx()
                        .data_mut(|d| d.remove_temp::<String>(save_as_name_id()))
                        .unwrap_or_default();
                    let mut enter_submitted = false;
                    sunken_well(ui, 6.0, |ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut save_as_name)
                                .id(save_as_field_id())
                                .frame(egui::Frame::NONE)
                                .desired_width(220.0)
                                .cursor_at_end(true),
                        );
                        if first_frame {
                            // Task 4 (W3C APG least-destructive initial focus):
                            // the name field when a name is required.
                            ctx.memory_mut(|m| m.request_focus(save_as_field_id()));
                        }
                        // Task 4: Enter saves only from a VALID name field — a
                        // singleline TextEdit surrenders focus on Enter; submit
                        // only when the name passes the same predicate that
                        // gates the button.
                        if edit.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            && controller.quit_save_enabled(&save_as_name)
                        {
                            enter_submitted = true;
                        }
                    });
                    if enter_submitted {
                        answered = true;
                        for command in save_and_quit_commands(is_default, &save_as_name) {
                            out.command(command);
                        }
                    }
                });
            }

            // Task 4 (review UX-08): Save & Quit is disabled until the
            // trimmed name is nonempty — the UI never permits a click (or
            // keyboard activation) that can only fail.
            let save_enabled = controller.quit_save_enabled(&save_as_name);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled_ui(save_enabled, |ui| {
                        tactile_capsule_button(
                            ui,
                            strings.get(StrKey::QuitSaveAndQuit),
                            ButtonTone::Primary,
                        )
                    })
                    .inner
                    .clicked()
                {
                    answered = true;
                    for command in save_and_quit_commands(is_default, &save_as_name) {
                        out.command(command);
                    }
                }
                // Task 4 (review UX-08): Discard & Quit is de-promoted —
                // the default secondary button, never the initial focus.
                if tactile_button(
                    ui,
                    strings.get(StrKey::QuitDiscardAndQuit),
                    ButtonTone::Secondary,
                )
                .clicked()
                {
                    answered = true;
                    out.command(quit_answer(QuitChoice::DiscardAndQuit));
                }
                let cancel =
                    tactile_button(ui, strings.get(StrKey::QuitCancel), ButtonTone::Secondary);
                if cancel.clicked() {
                    answered = true;
                    cancel_answered = true;
                    out.command(quit_answer(QuitChoice::Cancel));
                }
                if first_frame && !is_default {
                    // Task 4: no name required — the least-destructive
                    // initial focus is Cancel.
                    ctx.memory_mut(|m| m.request_focus(cancel.id));
                }
            });

            if is_default {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(save_as_name_id(), save_as_name));
            }
        });

    widgets::paint_top_catchlight(
        ui.painter(),
        modal.response.rect,
        theme::RADIUS_STAGE,
        palette.rim_specular,
    );

    // Finding 48: on the opening frame the modal layer is not recorded yet,
    // so `should_close()` cannot see Escape. Handle it explicitly exactly
    // once (a popup that owns Escape keeps it); from frame 2 the normal
    // topmost-modal path applies.
    let closed = if first_frame {
        (modal.backdrop_response.clicked() || modal.response.should_close())
            || (!modal.any_popup_open
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)))
    } else {
        modal.should_close()
    };
    if answered || closed {
        // The modal is answered or closed — never carry the marker into a
        // re-opened session.
        ctx.data_mut(|d| d.remove_temp::<bool>(quit_seen_id()));
    }
    if closed {
        // `Escape` (consumed only while this modal is topmost) or a backdrop
        // click — both mean "do not quit" (ui-ux §5).
        out.command(quit_answer(QuitChoice::Cancel));
    }
    // Task 4 (review UX-08 / W3C APG): focus returns to the trigger on
    // close. A failed Save & Quit keeps the dialog open, so its answer
    // does NOT restore focus — the user continues in the dialog.
    if closed || cancel_answered {
        if let Some(trigger) = ctx.data(|d| d.get_temp::<egui::Id>(trigger_focus_id())) {
            ctx.data_mut(|d| d.remove::<egui::Id>(trigger_focus_id()));
            ctx.memory_mut(|m| m.request_focus(trigger));
        }
    }
}

// ---------------------------------------------------------------------------
// Shared plugin icon cache & helpers (used by `layer_stack` & Plugin Manager)
// ---------------------------------------------------------------------------

use std::collections::HashMap;

use greencam_gpu::limits::GpuLimits;
use greencam_gpu::texture::{decode_asset, AssetSource};
use greencam_plugin::catalog::{PluginIconRef, PluginListing};
use greencam_plugin::manifest::MAX_ICON_BYTES;

pub use super::modals_models_setup::{
    model_manager_modal, model_manager_modal_id, system_setup_modal, system_setup_modal_id,
    ModelManagerModalState, SystemSetupModalState,
};
pub use super::modals_plugins_giphy::{
    gif_search_modal, gif_search_modal_id, plugin_list_item, plugin_manager_modal,
    plugin_manager_modal_id, GifModalTab, GifSearchModalState, GitHubUnreadBadge, InvalidUrlKind,
    PendingRiskAck, PluginManagerModalState,
};

#[derive(Clone)]
pub(crate) struct CachedPluginIcon {
    pub(crate) cache_key: String,
    pub(crate) texture: Option<egui::TextureHandle>,
}

impl std::fmt::Debug for CachedPluginIcon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedPluginIcon")
            .field("cache_key", &self.cache_key)
            .field("texture", &self.texture.as_ref().map(|t| t.id()))
            .finish()
    }
}

/// Decode + cache a listing's icon texture — shared by the Plugin Manager
/// modal and the Layers & Look rail rows. The cache is keyed by plugin id
/// and invalidated when the listing's version/sha cache key changes; a
/// failed decode is cached too (no per-frame disk retry).
pub(crate) fn resolve_plugin_icon(
    cache: &mut HashMap<String, CachedPluginIcon>,
    ctx: &egui::Context,
    listing: &PluginListing,
) -> Option<egui::TextureHandle> {
    let Some(PluginIconRef::LocalFile(path)) = &listing.icon else {
        return None;
    };
    let key = icon_cache_key(listing);
    if let Some(entry) = cache.get(&listing.id) {
        if entry.cache_key == key {
            return entry.texture.clone();
        }
    }
    let texture = decode_cached_icon(ctx, &listing.id, path);
    cache.insert(
        listing.id.clone(),
        CachedPluginIcon {
            cache_key: key,
            texture: texture.clone(),
        },
    );
    texture
}

pub(super) fn icon_cache_key(listing: &PluginListing) -> String {
    let sha = listing.sha256_prefix.as_deref().unwrap_or("");
    format!("{}:{}", listing.version, sha)
}

fn decode_cached_icon(
    ctx: &egui::Context,
    plugin_id: &str,
    path: &std::path::Path,
) -> Option<egui::TextureHandle> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() == 0 || meta.len() > MAX_ICON_BYTES {
        return None;
    }
    let ext = path.extension()?.to_str()?;
    let source = match ext {
        "png" => AssetSource::PngFile(path.to_path_buf()),
        "jpg" | "jpeg" => AssetSource::JpegFile(path.to_path_buf()),
        _ => return None,
    };
    let decoded = decode_asset(&source, &GpuLimits::default()).ok()?;
    if decoded.width == 0 || decoded.height == 0 {
        return None;
    }
    let image = egui::ColorImage::from_rgba_premultiplied(
        [decoded.width as usize, decoded.height as usize],
        &decoded.pixels,
    );
    Some(ctx.load_texture(
        format!("greencam.plugin_icon.{plugin_id}"),
        image,
        egui::TextureOptions::LINEAR,
    ))
}

#[allow(dead_code)]
pub(super) fn paint_plugin_icon_or_monogram(
    ui: &mut egui::Ui,
    size: f32,
    name: &str,
    texture: Option<&egui::TextureHandle>,
) {
    let (rect, _resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    if let Some(tex) = texture {
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter_at(rect)
            .image(tex.id(), rect, uv, egui::Color32::WHITE);
        return;
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, theme::BG_SURFACE_ACTIVE);
    painter.rect_stroke(
        rect,
        4.0,
        egui::Stroke::new(1.0, theme::BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );
    if let Some(monogram) = monogram_for_name(name) {
        let font = egui::FontId::new(
            (size * 0.36).clamp(11.0, 15.0),
            egui::FontFamily::Proportional,
        );
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            monogram,
            font,
            theme::TEXT_PRIMARY,
        );
    } else {
        theme::paint_icon(
            &painter,
            rect.shrink(size * 0.15),
            theme::Icon::Dot,
            theme::TEXT_PRIMARY,
        );
    }
}

/// Initials for a plugin without an icon: the first character of the first
/// two words, uppercased ("Virtual Background" → "VB", "Super Rentina
/// Virtual Pet Friend" → "SR"). `None` when the name has no leading
/// ASCII-alphanumeric character.
pub(crate) fn monogram_for_name(name: &str) -> Option<String> {
    let mut words = name
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_' || c == '.')
        .filter(|w| !w.is_empty());
    let first = words.next()?;
    let c1 = first.chars().next()?;
    if !c1.is_ascii_alphanumeric() {
        return None;
    }
    if let Some(second) = words.next() {
        if let Some(c2) = second.chars().next().filter(|c| c.is_ascii_alphanumeric()) {
            return Some(format!(
                "{}{}",
                c1.to_ascii_uppercase(),
                c2.to_ascii_uppercase()
            ));
        }
    }
    Some(c1.to_ascii_uppercase().to_string())
}

#[cfg(test)]
mod tests {
    use super::super::modals_models_setup::CUSTOM_MODEL_ID;
    use super::*;
    use crate::app::command::PluginManagerTab;
    use crate::app::effect::AppEffect;
    use crate::app::giphy::{
        DownloadedGif, GiphyItem, GiphyKind, GIF_PAGE_SIZE, MAX_CONCURRENT_THUMBNAILS,
    };
    use crate::app::i18n::StringTable;
    use crate::app::port::{
        InstalledPluginSummaryView, ModelDownloadState, PluginInstallPhase, RepoPluginCandidateView,
    };
    use crate::frontend::egui::panels::{testutil, PanelIntent};
    use greencam_ai::catalog::RVM_GUIDED_DESCRIPTOR;
    use greencam_core::{LayerKind, HOST_API_VERSION};
    use greencam_io::SystemDepsReport;
    use greencam_plugin::catalog::{PluginListing, PluginSource, VerificationBadge};
    use greencam_plugin::manifest::PluginManifest;
    use greencam_plugin::state::PluginTier;

    /// A minimal synthetic manifest so `instantiate_layer` can dirty the
    /// Look draft without touching `plugins/` fixtures.
    fn synthetic_manifest() -> PluginManifest {
        PluginManifest {
            id: "test-tint".to_owned(),
            version: "1.0.0".to_owned(),
            api_version: HOST_API_VERSION,
            kind: Some(LayerKind::Filter),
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
        }
    }

    /// A controller whose Look draft is dirty (one published-edit undo entry).
    fn dirty_controller() -> (testutil::TempDir, AppController) {
        let (dir, mut controller, _shared) = testutil::controller(greencam_core::SinkState::Ready);
        controller.register_manifest(synthetic_manifest());
        controller.instantiate_layer("test-tint").expect("layer");
        assert!(controller.is_dirty());
        (dir, controller)
    }

    /// Acceptance: the dialog renders across the size × scale matrix when
    /// dirty, and a clean draft renders no UI but emits exactly one
    /// `Quit(Cancel)` so the shell's `close_requested` never strands (finding
    /// 37: a global shortcut can clean the draft while a close request is
    /// outstanding).
    #[test]
    fn renders_across_sizes_scales_when_dirty_and_cancels_when_clean() {
        let strings = StringTable::new();
        let (_dir, controller) = dirty_controller();
        for (width, height) in testutil::SIZES {
            for scale in testutil::SCALES {
                let mut out = PanelOut::default();
                testutil::headless(width, height, scale, Vec::new(), |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        quit_modal(ui, &controller, &strings, &mut out);
                    });
                });
                assert!(out.commands.is_empty());
                assert!(out.intents.is_empty());
            }
        }
        // Clean draft: no UI, and exactly one Cancel answer — the shell's
        // `apply_cmd` maps it to `close_requested = false`.
        let (clean_dir, clean, _clean_shared) =
            testutil::controller(greencam_core::SinkState::Ready);
        let mut out = PanelOut::default();
        testutil::headless(1024.0, 768.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                quit_modal(ui, &clean, &strings, &mut out);
            });
        });
        assert_eq!(out.commands.len(), 1, "{:?}", out.commands);
        assert!(matches!(
            out.commands[0],
            UiCommand::Quit(QuitChoice::Cancel)
        ));
        assert!(out.intents.is_empty());
        drop(clean_dir);
    }

    /// `Escape` cancels: the topmost modal consumes it and emits the frozen
    /// [`UiCommand::Quit`] with [`QuitChoice::Cancel`] — end-to-end through
    /// `egui::Context`. Two frames: egui records the modal layer at end of
    /// pass 1, so `is_top_modal` (and the Escape path) is live from frame 2.
    #[test]
    fn escape_cancels() {
        let strings = StringTable::new();
        let (_dir, controller) = dirty_controller();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.text_styles.insert(
                egui::TextStyle::Button,
                crate::frontend::egui::theme::body_font(),
            );
        });
        // Frame 1: open (records the modal layer).
        testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                quit_modal(ui, &controller, &strings, &mut PanelOut::default());
            });
        });
        // Frame 2: Escape while topmost.
        let mut out = PanelOut::default();
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            testutil::key_press(egui::Key::Escape),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    quit_modal(ui, &controller, &strings, &mut out);
                });
            },
        );
        assert_eq!(out.commands.len(), 1, "{:?}", out.commands);
        assert!(matches!(
            out.commands[0],
            UiCommand::Quit(QuitChoice::Cancel)
        ));
    }

    /// Finding 48: `Escape` on the OPENING frame cancels. egui records the
    /// modal layer only at frame end, so `should_close()`'s Escape arm is
    /// dead on frame 1 — `quit_modal` must handle it explicitly and still
    /// emit exactly one [`QuitChoice::Cancel`].
    #[test]
    fn escape_on_the_opening_frame_cancels() {
        let strings = StringTable::new();
        let (_dir, controller) = dirty_controller();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.text_styles.insert(
                egui::TextStyle::Button,
                crate::frontend::egui::theme::body_font(),
            );
        });
        // Frame 1 IS the opening frame: the Escape arrives with the first
        // pass — before egui has ever seen the modal layer.
        let mut out = PanelOut::default();
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            testutil::key_press(egui::Key::Escape),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    quit_modal(ui, &controller, &strings, &mut out);
                });
            },
        );
        assert_eq!(out.commands.len(), 1, "{:?}", out.commands);
        assert!(matches!(
            out.commands[0],
            UiCommand::Quit(QuitChoice::Cancel)
        ));
    }

    /// All three answers map to the frozen quit command (ui-ux §5 matrix).
    #[test]
    fn answers_map_to_frozen_command() {
        for choice in [
            QuitChoice::SaveAndQuit,
            QuitChoice::DiscardAndQuit,
            QuitChoice::Cancel,
        ] {
            assert!(matches!(quit_answer(choice), UiCommand::Quit(_)));
        }
        assert!(matches!(
            quit_answer(QuitChoice::SaveAndQuit),
            UiCommand::Quit(QuitChoice::SaveAndQuit)
        ));
        assert!(matches!(
            quit_answer(QuitChoice::DiscardAndQuit),
            UiCommand::Quit(QuitChoice::DiscardAndQuit)
        ));
    }

    /// Finding 5: the Save & Quit mapping — a dirty `"Default"` routes
    /// through Save As first; anything else is the single frozen answer.
    #[test]
    fn save_and_quit_routes_default_through_save_as() {
        // Non-Default: exactly the frozen answer.
        let commands = save_and_quit_commands(false, "");
        assert_eq!(commands.len(), 1);
        assert!(matches!(
            commands[0],
            UiCommand::Quit(QuitChoice::SaveAndQuit)
        ));
        // Default + a real name: Save As (trimmed) then the answer.
        let commands = save_and_quit_commands(true, "  Mine  ");
        assert_eq!(commands.len(), 2);
        assert!(
            matches!(&commands[0], UiCommand::Look(LookAction::SaveAs { name }) if name == "Mine"),
            "{:?}",
            commands[0]
        );
        assert!(matches!(
            commands[1],
            UiCommand::Quit(QuitChoice::SaveAndQuit)
        ));
        // Default + empty name: only the answer — the controller refuses it
        // with `DefaultReadOnly`, which the modal then renders.
        let commands = save_and_quit_commands(true, "   ");
        assert_eq!(commands.len(), 1);
        assert!(matches!(
            commands[0],
            UiCommand::Quit(QuitChoice::SaveAndQuit)
        ));
    }

    /// Finding 5: a dirty `"Default"` draft renders the modal with the Save
    /// As name field and emits nothing until answered.
    #[test]
    fn default_draft_renders_the_save_as_route_silently() {
        let strings = StringTable::new();
        let (_dir, controller) = dirty_controller();
        assert_eq!(
            controller.look_name(),
            crate::app::persistence::DEFAULT_LOOK
        );
        let mut out = PanelOut::default();
        testutil::headless(1024.0, 768.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                quit_modal(ui, &controller, &strings, &mut out);
            });
        });
        assert!(out.commands.is_empty());
        assert!(out.intents.is_empty());
    }

    // ---- M5 UX remediation Task 4 (UX-08 / D2): safe quit dialog ----

    /// Seed the Save As name buffer (the modal reads it from egui temp
    /// storage under `save_as_name_id`).
    fn seed_name(ctx: &egui::Context, name: &str) {
        ctx.data_mut(|d| d.insert_temp(save_as_name_id(), name.to_owned()));
    }

    /// A clickable widget with a stable id rendered BEHIND the modal — the
    /// focus-trap fixture: it must never receive keyboard focus while the
    /// dialog is open.
    fn behind_widget(ui: &mut egui::Ui, id: egui::Id) {
        let rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(120.0, 32.0));
        ui.interact(rect, id, egui::Sense::click());
        ui.advance_cursor_after_rect(rect);
    }

    fn modal_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        ctx
    }

    /// Review UX-08 acceptance: empty/whitespace names cannot submit —
    /// Enter from the name field emits nothing while the name is invalid
    /// (the Save & Quit button is disabled by the same predicate). The
    /// name field also takes initial focus when a name is required, and
    /// the dialog runs at 200% scale (Review Focus #1 for this panel).
    #[test]
    fn empty_and_whitespace_names_cannot_submit() {
        let strings = StringTable::new();
        let (_dir, controller) = dirty_controller();
        let ctx = modal_ctx();
        seed_name(&ctx, "   ");

        // Frame 1: open — initial focus lands on the name field.
        let mut out1 = PanelOut::default();
        testutil::headless_in(&ctx, 1440.0, 900.0, 2.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                quit_modal(ui, &controller, &strings, &mut out1);
            });
        });
        assert!(out1.commands.is_empty(), "{:?}", out1.commands);
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(save_as_field_id()),
            "the name field takes initial focus when a name is required"
        );

        // Frame 2: Enter from the invalid name field must not submit.
        let mut out2 = PanelOut::default();
        testutil::headless_in(
            &ctx,
            1440.0,
            900.0,
            2.0,
            testutil::key_press(egui::Key::Enter),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    quit_modal(ui, &controller, &strings, &mut out2);
                });
            },
        );
        assert!(
            out2.commands.is_empty(),
            "a whitespace name must not submit: {:?}",
            out2.commands
        );
    }

    /// Review UX-08: Enter saves only from a VALID name field — a trimmed
    /// non-empty name routes the dirty `"Default"` draft through Save As
    /// and then the frozen answer (the same mapping as the button click).
    #[test]
    fn enter_saves_from_a_valid_name_field() {
        let strings = StringTable::new();
        let (_dir, controller) = dirty_controller();
        let ctx = modal_ctx();
        seed_name(&ctx, "  Mine  ");

        // Frame 1: open.
        testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                quit_modal(ui, &controller, &strings, &mut PanelOut::default());
            });
        });
        // Frame 2: Enter from the valid name field submits (trimmed).
        let mut out = PanelOut::default();
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            testutil::key_press(egui::Key::Enter),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    quit_modal(ui, &controller, &strings, &mut out);
                });
            },
        );
        assert_eq!(out.commands.len(), 2, "{:?}", out.commands);
        assert!(
            matches!(&out.commands[0], UiCommand::Look(LookAction::SaveAs { name }) if name == "Mine"),
            "{:?}",
            out.commands[0]
        );
        assert!(matches!(
            out.commands[1],
            UiCommand::Quit(QuitChoice::SaveAndQuit)
        ));
    }

    /// Review Focus #3 / UX-08: a failed save mid-quit (unwritable presets
    /// dir) preserves BOTH the draft and the dialog — no `QuitNow`, the
    /// failure is recorded, and the modal keeps rendering (dirty draft)
    /// without emitting anything until answered.
    #[test]
    fn failed_save_preserves_draft_and_dialog() {
        let strings = StringTable::new();
        let (_dir, mut controller) = dirty_controller();
        // Save under a real name first, then dirty it again — the failed
        // save path for a non-Default Look.
        controller.apply(UiCommand::Look(LookAction::SaveAs {
            name: "My Look".to_owned(),
        }));
        assert_eq!(controller.look_name(), "My Look");
        assert!(!controller.is_dirty());
        controller
            .instantiate_layer("test-tint")
            .expect("second layer");
        assert!(controller.is_dirty());

        // Sabotage the store WITHOUT sudo: `presets` becomes a regular
        // file, so `create_dir_all` fails with a real I/O error (the same
        // trick the controller's failed-save test uses).
        let presets = controller.store().root().join("presets");
        std::fs::remove_dir_all(&presets).expect("presets dir");
        std::fs::write(&presets, b"not a directory").expect("presets sabotage");

        let effects = controller.apply(UiCommand::Quit(QuitChoice::SaveAndQuit));
        assert!(
            !effects.iter().any(|e| matches!(e, AppEffect::QuitNow)),
            "a failed save must never quit: {effects:?}"
        );
        assert!(
            matches!(controller.quit_save_failure(), Some(QuitSaveFailure::Io(_))),
            "{:?}",
            controller.quit_save_failure()
        );
        assert!(controller.is_dirty(), "the draft survives a failed save");

        // The dialog survives too: it still renders (dirty draft) and
        // emits nothing until answered.
        let mut out = PanelOut::default();
        testutil::headless(1024.0, 768.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                quit_modal(ui, &controller, &strings, &mut out);
            });
        });
        assert!(out.commands.is_empty(), "{:?}", out.commands);
    }

    /// Review UX-08: Tab stays inside — focus cycles through the dialog's
    /// widgets (the disabled Save is skipped) and never reaches a widget
    /// rendered behind the backdrop.
    #[test]
    fn tab_stays_inside_the_dialog() {
        let strings = StringTable::new();
        let (_dir, controller) = dirty_controller();
        let ctx = modal_ctx();
        let behind = egui::Id::new("greencam.quit_modal_test_behind");

        // Frame 1: open — initial focus lands on the name field.
        testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                behind_widget(ui, behind);
                quit_modal(ui, &controller, &strings, &mut PanelOut::default());
            });
        });
        assert_eq!(ctx.memory(|m| m.focused()), Some(save_as_field_id()));

        // Frames 2-5: Tab cycles name → Discard → Cancel → wrap. The
        // widget behind the backdrop is never a focus candidate.
        for _ in 0..4 {
            testutil::headless_in(
                &ctx,
                1024.0,
                768.0,
                1.0,
                testutil::key_press(egui::Key::Tab),
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        behind_widget(ui, behind);
                        quit_modal(ui, &controller, &strings, &mut PanelOut::default());
                    });
                },
            );
            assert_ne!(
                ctx.memory(|m| m.focused()),
                Some(behind),
                "focus escaped the dialog"
            );
        }
        // After the wrap, focus is back on the name field (inside).
        assert_eq!(ctx.memory(|m| m.focused()), Some(save_as_field_id()));
    }

    /// Review UX-08 / W3C APG dialog pattern: focus returns to the trigger
    /// on close — the dialog remembers whatever held focus when it opened
    /// and restores it at the moment of close (the only frame the dialog
    /// controls).
    ///
    /// Known egui 0.35 artifact, NOT fixable from `modals.rs` (flagged to
    /// the lead): egui records the modal layer only at end of pass, so on
    /// the first frame after the dialog stops rendering the stale
    /// top-modal layer surrenders background focus for exactly one frame;
    /// persistent restoration needs a shell-side re-request
    /// (`panels/mod.rs` — out of Task 4's file scope). From the frame
    /// after that, focus is stable (verified: a re-request holds).
    #[test]
    fn focus_returns_to_the_trigger_on_close() {
        let strings = StringTable::new();
        let (_dir, controller) = dirty_controller();
        let ctx = modal_ctx();
        let trigger = egui::Id::new("greencam.quit_modal_test_trigger");

        // Frame 1: the trigger widget holds focus (pre-dialog state).
        testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                behind_widget(ui, trigger);
            });
        });
        ctx.memory_mut(|m| m.request_focus(trigger));

        // Frame 2: the dialog opens; initial focus lands on the name field.
        let mut out2 = PanelOut::default();
        testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                behind_widget(ui, trigger);
                quit_modal(ui, &controller, &strings, &mut out2);
            });
        });
        assert_eq!(ctx.memory(|m| m.focused()), Some(save_as_field_id()));

        // Frame 3: Escape cancels; the dialog restores the trigger focus
        // on close (exactly one Cancel answer, focus back on the trigger).
        let mut out3 = PanelOut::default();
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            testutil::key_press(egui::Key::Escape),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    behind_widget(ui, trigger);
                    quit_modal(ui, &controller, &strings, &mut out3);
                });
            },
        );
        assert_eq!(out3.commands.len(), 1, "{:?}", out3.commands);
        assert!(matches!(
            out3.commands[0],
            UiCommand::Quit(QuitChoice::Cancel)
        ));
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(trigger),
            "focus returns to the trigger on close"
        );
    }

    fn accesskit_nodes(out: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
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
                Some((
                    text,
                    egui::Rect::from_two_pos(
                        egui::pos2(b.x0 as f32, b.y0 as f32),
                        egui::pos2(b.x1 as f32, b.y1 as f32),
                    ),
                ))
            })
            .collect()
    }

    #[test]
    fn model_manager_modal_renders_details_converting_logs_and_actions() {
        let strings = StringTable::new();
        let (_dir, mut ctrl, _shared) = testutil::controller(greencam_core::SinkState::Ready);
        let ctx = modal_ctx();
        ctx.enable_accesskit();

        let model_id = "matting.pp_mattingv2.v1";
        let mut state = ModelManagerModalState::default();
        state.open_for(Some(model_id.to_owned()));

        // NotInstalled -> Download emits DownloadModel.
        // Warm up frame 1 so egui records the modal layer and settles centered bounds.
        let vm_not_installed = ctrl.build_view_model(0);
        let mut out = PanelOut::default();
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(ui, &vm_not_installed, &strings, &ctrl, &mut state, &mut out);
        });
        let f1 = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(ui, &vm_not_installed, &strings, &ctrl, &mut state, &mut out);
        });
        let nodes = accesskit_nodes(&f1);
        assert_eq!(state.selected_model_id, model_id);
        assert!(nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::ModelTierBestQuality)));
        assert!(nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::ModelTierBalanced)));
        assert!(nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::ModelTierFast)));
        assert!(nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::ModelTierLowTier)));
        assert!(nodes.iter().any(|(t, _)| t == "PP-MattingV2-STDC1"));
        assert!(nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::ModelModalTitle)));
        assert!(nodes.iter().any(|(t, _)| t == "Apache-2.0"));
        assert!(nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::ModelModalOptimizeNone)));
        let dl_rect = nodes
            .iter()
            .find(|(t, _)| t == strings.get(StrKey::ModelActionDownload))
            .expect("Download button")
            .1;
        let dl_center = dl_rect.center();
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            vec![
                egui::Event::PointerMoved(dl_center),
                egui::Event::PointerButton {
                    pos: dl_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            |ui| {
                model_manager_modal(ui, &vm_not_installed, &strings, &ctrl, &mut state, &mut out);
            },
        );
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            vec![egui::Event::PointerButton {
                pos: dl_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            |ui| {
                model_manager_modal(ui, &vm_not_installed, &strings, &ctrl, &mut state, &mut out);
            },
        );
        assert!(
            out.commands
                .iter()
                .any(|c| matches!(c, UiCommand::DownloadModel(id) if id == model_id)),
            "expected DownloadModel, got {:?}",
            out.commands
        );

        // Converting -> renders progress stage + log line; Cancel emits CancelModelDownload.
        let mut vm_converting = (*ctrl.build_view_model(0)).clone();
        vm_converting.ai_telemetry.download_states.insert(
            model_id.to_owned(),
            ModelDownloadState::Converting {
                percent: 50,
                stage: "Running onnxsim…".to_owned(),
            },
        );
        vm_converting.ai_telemetry.download_logs.insert(
            model_id.to_owned(),
            vec!["onnxsim simplified 42 nodes".to_owned()],
        );
        let mut out_conv = PanelOut::default();
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(
                ui,
                &vm_converting,
                &strings,
                &ctrl,
                &mut state,
                &mut out_conv,
            );
        });
        let f_conv = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(
                ui,
                &vm_converting,
                &strings,
                &ctrl,
                &mut state,
                &mut out_conv,
            );
        });
        let conv_nodes = accesskit_nodes(&f_conv);
        assert!(conv_nodes.iter().any(|(t, _)| t == "Running onnxsim…"));
        assert!(conv_nodes
            .iter()
            .any(|(t, _)| t == "onnxsim simplified 42 nodes"));
        let cancel_rect = conv_nodes
            .iter()
            .find(|(t, _)| t == strings.get(StrKey::ModelActionCancel))
            .expect("Cancel button")
            .1;
        let cancel_center = cancel_rect.center();
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            vec![
                egui::Event::PointerMoved(cancel_center),
                egui::Event::PointerButton {
                    pos: cancel_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            |ui| {
                model_manager_modal(
                    ui,
                    &vm_converting,
                    &strings,
                    &ctrl,
                    &mut state,
                    &mut out_conv,
                );
            },
        );
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            vec![egui::Event::PointerButton {
                pos: cancel_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            |ui| {
                model_manager_modal(
                    ui,
                    &vm_converting,
                    &strings,
                    &ctrl,
                    &mut state,
                    &mut out_conv,
                );
            },
        );
        assert!(
            out_conv
                .commands
                .iter()
                .any(|c| matches!(c, UiCommand::CancelModelDownload(id) if id == model_id)),
            "expected CancelModelDownload, got {:?}",
            out_conv.commands
        );
    }

    #[test]
    fn model_manager_modal_logs_copy_button_copies_all_lines() {
        let model_id = "matting.pp_mattingv2.v1";
        let strings = StringTable::new();
        let (_dir, mut ctrl, _shared) = testutil::controller(greencam_core::SinkState::Ready);
        let ctx = modal_ctx();
        ctx.enable_accesskit();

        let mut state = ModelManagerModalState::default();
        state.open_for(Some(model_id.to_owned()));
        let mut vm = (*ctrl.build_view_model(0)).clone();
        vm.ai_telemetry.download_logs.insert(
            model_id.to_owned(),
            vec!["line one".to_owned(), "line two".to_owned()],
        );

        let mut out = PanelOut::default();
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(ui, &vm, &strings, &ctrl, &mut state, &mut out);
        });
        let frame = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(ui, &vm, &strings, &ctrl, &mut state, &mut out);
        });
        let nodes = accesskit_nodes(&frame);
        assert!(nodes.iter().any(|(t, _)| t == "line one\nline two"));
        let copy_center = nodes
            .iter()
            .find(|(t, _)| t == strings.get(StrKey::ActionCopy))
            .expect("Copy button")
            .1
            .center();

        let _ = testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            vec![
                egui::Event::PointerMoved(copy_center),
                egui::Event::PointerButton {
                    pos: copy_center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            |ui| {
                model_manager_modal(ui, &vm, &strings, &ctrl, &mut state, &mut out);
            },
        );
        let released = testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            vec![egui::Event::PointerButton {
                pos: copy_center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            |ui| {
                model_manager_modal(ui, &vm, &strings, &ctrl, &mut state, &mut out);
            },
        );
        let copied = released.platform_output.commands.iter().any(
            |cmd| matches!(cmd, egui::OutputCommand::CopyText(s) if s == "line one\nline two"),
        );
        assert!(
            copied,
            "expected CopyText command, got {:?}",
            released.platform_output.commands
        );
        assert!(state.logs_copied_at.is_some());

        let after = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(ui, &vm, &strings, &ctrl, &mut state, &mut out);
        });
        assert!(accesskit_nodes(&after)
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::FeedbackCopied)));
    }

    #[test]
    fn model_manager_modal_installed_toggles_activate_and_disable() {
        let model_id = "matting.pp_mattingv2.v1";
        let strings = StringTable::new();
        let (_dir, mut ctrl, _shared) = testutil::controller(greencam_core::SinkState::Ready);
        let ctx = modal_ctx();
        ctx.enable_accesskit();

        let mut state = ModelManagerModalState::default();
        state.open_for(Some(model_id.to_owned()));

        // 1. Installed + inactive -> Activate button emits SelectModel(model_id).
        let mut vm_inactive = (*ctrl.build_view_model(0)).clone();
        vm_inactive
            .ai_telemetry
            .installed_models
            .push(model_id.to_owned());
        vm_inactive
            .ai_telemetry
            .download_states
            .insert(model_id.to_owned(), ModelDownloadState::Installed);

        let mut out_act = PanelOut::default();
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(ui, &vm_inactive, &strings, &ctrl, &mut state, &mut out_act);
        });
        let f_inact = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(ui, &vm_inactive, &strings, &ctrl, &mut state, &mut out_act);
        });
        let inactive_nodes = accesskit_nodes(&f_inact);
        let activate_rect = inactive_nodes
            .iter()
            .find(|(t, _)| t == strings.get(StrKey::ModelActionUse))
            .expect("Activate button")
            .1;
        let activate_center = activate_rect.center();
        for pressed in [true, false] {
            let events = if pressed {
                vec![
                    egui::Event::PointerMoved(activate_center),
                    egui::Event::PointerButton {
                        pos: activate_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                ]
            } else {
                vec![egui::Event::PointerButton {
                    pos: activate_center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                }]
            };
            testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, events, |ui| {
                model_manager_modal(ui, &vm_inactive, &strings, &ctrl, &mut state, &mut out_act);
            });
        }
        assert!(
            out_act
                .commands
                .iter()
                .any(|c| matches!(c, UiCommand::SelectModel(id) if id == model_id)),
            "expected SelectModel({model_id}), got {:?}",
            out_act.commands
        );

        // 2. Installed + active -> Disable button emits SelectModel("").
        let mut vm_active = vm_inactive;
        vm_active.ai_telemetry.active_model_id = Some(model_id.to_owned());
        let mut out_dis = PanelOut::default();
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(ui, &vm_active, &strings, &ctrl, &mut state, &mut out_dis);
        });
        let f_act = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(ui, &vm_active, &strings, &ctrl, &mut state, &mut out_dis);
        });
        let active_nodes = accesskit_nodes(&f_act);
        let disable_rect = active_nodes
            .iter()
            .find(|(t, _)| t == strings.get(StrKey::ModelActionDisable))
            .expect("Disable button")
            .1;
        let disable_center = disable_rect.center();
        for pressed in [true, false] {
            let events = if pressed {
                vec![
                    egui::Event::PointerMoved(disable_center),
                    egui::Event::PointerButton {
                        pos: disable_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                ]
            } else {
                vec![egui::Event::PointerButton {
                    pos: disable_center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                }]
            };
            testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, events, |ui| {
                model_manager_modal(ui, &vm_active, &strings, &ctrl, &mut state, &mut out_dis);
            });
        }
        assert!(
            out_dis
                .commands
                .iter()
                .any(|c| matches!(c, UiCommand::SelectModel(id) if id.is_empty())),
            "expected SelectModel(\"\"), got {:?}",
            out_dis.commands
        );
    }

    #[test]
    fn model_manager_modal_supports_rvm_and_custom_with_zero_rvm_download() {
        let strings = StringTable::new();
        let (dir, mut ctrl, _shared) = testutil::controller(greencam_core::SinkState::Ready);
        let ctx = modal_ctx();
        ctx.enable_accesskit();

        // 1. RVM tab without file: GPL notice + Go to download + Import, ZERO Download button.
        let mut state = ModelManagerModalState::default();
        state.open_for(Some(RVM_GUIDED_DESCRIPTOR.id.to_owned()));
        let vm = (*ctrl.build_view_model(0)).clone();
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &mut state,
                &mut PanelOut::default(),
            );
        });
        let f_rvm = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &mut state,
                &mut PanelOut::default(),
            );
        });
        let rvm_nodes = accesskit_nodes(&f_rvm);
        assert!(rvm_nodes
            .iter()
            .any(|(t, _)| t == greencam_ai::catalog::RVM_LICENSE_NOTICE));
        assert!(rvm_nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::RvmGoToDownload)));
        assert!(rvm_nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::RvmImportOnnx)));
        assert!(!rvm_nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::ModelActionDownload)));

        // 2. RVM tab with imported file: shows Convert + Activate + Change… + Delete.
        let fake_rvm = dir.path().join("rvm_mobilenetv3_fp16.onnx");
        std::fs::write(&fake_rvm, b"onnx").expect("write fake rvm");
        let mut prefs = ctrl.prefs().clone();
        prefs.rvm_onnx_path = Some(fake_rvm);
        let _ = ctrl.apply_device_prefs(prefs);
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &mut state,
                &mut PanelOut::default(),
            );
        });
        let f_rvm_inst = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &mut state,
                &mut PanelOut::default(),
            );
        });
        let inst_nodes = accesskit_nodes(&f_rvm_inst);
        assert!(inst_nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::ModelActionConvert)));
        assert!(inst_nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::ModelActionUse)));
        assert!(inst_nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::RvmChangeFile)));
        let delete_rect = inst_nodes
            .iter()
            .find(|(t, _)| t == strings.get(StrKey::ModelActionDelete))
            .expect("Delete button")
            .1;
        let del_center = delete_rect.center();
        for pressed in [true, false] {
            let events = if pressed {
                vec![
                    egui::Event::PointerMoved(del_center),
                    egui::Event::PointerButton {
                        pos: del_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                ]
            } else {
                vec![egui::Event::PointerButton {
                    pos: del_center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                }]
            };
            testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, events, |ui| {
                model_manager_modal(
                    ui,
                    &vm,
                    &strings,
                    &ctrl,
                    &mut state,
                    &mut PanelOut::default(),
                );
            });
        }
        assert!(state.pending_delete);
        let f_confirm = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &mut state,
                &mut PanelOut::default(),
            );
        });
        let confirm_rect = accesskit_nodes(&f_confirm)
            .into_iter()
            .find(|(t, _)| t == strings.get(StrKey::ModelActionConfirm))
            .expect("Confirm button")
            .1;
        let confirm_center = confirm_rect.center();
        let mut del_out = PanelOut::default();
        for pressed in [true, false] {
            let events = if pressed {
                vec![
                    egui::Event::PointerMoved(confirm_center),
                    egui::Event::PointerButton {
                        pos: confirm_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                ]
            } else {
                vec![egui::Event::PointerButton {
                    pos: confirm_center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                }]
            };
            testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, events, |ui| {
                model_manager_modal(ui, &vm, &strings, &ctrl, &mut state, &mut del_out);
            });
        }
        assert!(!state.pending_delete);
        assert!(del_out
            .commands
            .iter()
            .any(|c| matches!(c, UiCommand::DeleteModel(id) if id == RVM_GUIDED_DESCRIPTOR.id)));
        for cmd in del_out.commands {
            let _ = ctrl.apply(cmd);
        }
        assert!(ctrl.prefs().rvm_onnx_path.is_none());

        // 3. Custom .onnx tab renders Browse .onnx….
        state.open_for(Some(CUSTOM_MODEL_ID.to_owned()));
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &mut state,
                &mut PanelOut::default(),
            );
        });
        let f_custom = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            model_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &mut state,
                &mut PanelOut::default(),
            );
        });
        let custom_nodes = accesskit_nodes(&f_custom);
        assert!(custom_nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::CustomOnnxBrowse)));
    }

    // ---- M5b Task 9: 3-tab Plugin Manager modal tests ----

    fn sample_listing(
        id: &str,
        name: &str,
        verification: VerificationBadge,
        source: PluginSource,
    ) -> PluginListing {
        PluginListing {
            id: id.to_owned(),
            name: name.to_owned(),
            publisher: "alice".to_owned(),
            version: "1.2.0".to_owned(),
            released_at: Some("2026-12-20".to_owned()),
            description: "Adds an edge-reactive neon rim glow around your silhouette.".to_owned(),
            icon: None,
            homepage_url: Some("https://github.com/alice/greencam-neon-glow".to_owned()),
            source,
            requires: vec!["matting".to_owned()],
            tier: PluginTier::Tier1Declarative,
            verification,
            sha256_prefix: Some("7c4e9b2a10f8".to_owned()),
        }
    }

    fn github_source(repo: &str, subpath: Option<&str>) -> PluginSource {
        PluginSource::GitHost {
            host: greencam_plugin::catalog::AllowedHost::GitHub,
            repo: repo.to_owned(),
            subpath: subpath.map(str::to_owned),
            resolved_ref: "refs/heads/main".to_owned(),
            resolved_commit: Some("a".repeat(40)),
            asset_url: format!("https://github.com/{repo}/archive/refs/heads/main.zip"),
            sha256: "b".repeat(64),
        }
    }

    #[test]
    fn plugin_manager_renders_across_sizes_and_scales_on_all_tabs() {
        let strings = StringTable::new();
        let (_dir, mut ctrl, _shared) = testutil::controller(greencam_core::SinkState::Ready);
        let mut vm = (*ctrl.build_view_model(0)).clone();
        vm.plugin_manager.installed_listings.push(sample_listing(
            "neon-glow",
            "Neon Glow",
            VerificationBadge::UnverifiedCommunity,
            github_source("alice/greencam-neon-glow", None),
        ));
        vm.plugin_manager.user_plugins_dir = std::path::PathBuf::from("/tmp/greencam/plugins");
        let manifests = Vec::new();

        for tab in [
            PluginManagerTab::Marketplace,
            PluginManagerTab::GitHub,
            PluginManagerTab::Installed,
        ] {
            for (w, h) in testutil::SIZES {
                for scale in testutil::SCALES {
                    let mut state = PluginManagerModalState::default();
                    state.open_on(Some(tab));
                    let mut out = PanelOut::default();
                    testutil::headless(w, h, scale, Vec::new(), |ui| {
                        plugin_manager_modal(
                            ui, &vm, &strings, &ctrl, &manifests, &mut state, &mut out,
                        );
                    });
                }
            }
        }
    }

    #[test]
    fn plugin_manager_stale_url_resets_risk_ack_and_blocks_install() {
        let strings = StringTable::new();
        let (_dir, mut ctrl, _shared) = testutil::controller(greencam_core::SinkState::Ready);
        let vm = (*ctrl.build_view_model(0)).clone();
        let mut state = PluginManagerModalState::default();
        state.open_on(Some(PluginManagerTab::GitHub));
        state.url_input = "https://github.com/alice/repo-a".to_owned();
        assert!(state.try_arm_risk_ack(None));
        state.risk_ack_checked = true;
        assert!(state.risk_ack.is_some());

        // Editing the URL must immediately reset risk_ack_checked and close State B.
        state.url_input = "https://github.com/evil/repo-b".to_owned();
        state.on_url_edited(vm.plugin_manager.revision, &vm.plugin_manager.install_phase);
        assert!(state.risk_ack.is_none());
        assert!(!state.risk_ack_checked);

        // Release/tag URL shows dedicated release hint and never arms risk gate.
        state.url_input = "https://github.com/alice/repo-a/releases/tag/v1.0.0".to_owned();
        assert!(!state.try_arm_risk_ack(None));
        assert_eq!(state.invalid_url, Some(InvalidUrlKind::ReleaseOrTag));
        assert!(state.risk_ack.is_none());

        // Switching away from GitHub also clears armed risk ack.
        state.url_input = "https://github.com/alice/repo-a".to_owned();
        assert!(state.try_arm_risk_ack(None));
        state.risk_ack_checked = true;
        state.switch_tab(PluginManagerTab::Marketplace);
        assert!(state.risk_ack.is_none());
        assert!(!state.risk_ack_checked);

        let _ = strings;
    }

    #[test]
    fn plugin_manager_state_c2_select_all_none_disabled_and_escape_discard() {
        let strings = StringTable::new();
        let (_dir, mut ctrl, _shared) = testutil::controller(greencam_core::SinkState::Ready);
        let ctx = modal_ctx();
        ctx.enable_accesskit();

        let job_id = 42;
        let mut vm = (*ctrl.build_view_model(0)).clone();
        vm.plugin_manager.revision = 1;
        vm.plugin_manager.install_phase = PluginInstallPhase::SelectingPlugins {
            job_id,
            repo: "alice/my-greencam-pack".to_owned(),
            resolved_ref: "refs/heads/main".to_owned(),
            candidates: vec![
                RepoPluginCandidateView {
                    id: "neon-glow".to_owned(),
                    subpath: "plugins/neon-glow.gcplug".to_owned(),
                    result: Ok(sample_listing(
                        "neon-glow",
                        "Neon Glow",
                        VerificationBadge::UnverifiedCommunity,
                        github_source("alice/my-greencam-pack", Some("plugins/neon-glow.gcplug")),
                    )),
                    previous_version: Some("1.1.0".to_owned()),
                },
                RepoPluginCandidateView {
                    id: "stream-badges".to_owned(),
                    subpath: "plugins/stream-badges.gcplug".to_owned(),
                    result: Ok(sample_listing(
                        "stream-badges",
                        "Stream Badges",
                        VerificationBadge::UnverifiedCommunity,
                        github_source(
                            "alice/my-greencam-pack",
                            Some("plugins/stream-badges.gcplug"),
                        ),
                    )),
                    previous_version: None,
                },
                RepoPluginCandidateView {
                    id: "broken-blur".to_owned(),
                    subpath: "plugins/broken-blur.gcplug".to_owned(),
                    result: Err("ShaderRejected: unbounded loop".to_owned()),
                    previous_version: None,
                },
            ],
        };

        let mut state = PluginManagerModalState::default();
        state.open_on(Some(PluginManagerTab::GitHub));
        let manifests = Vec::new();
        let mut out = PanelOut::default();
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            plugin_manager_modal(ui, &vm, &strings, &ctrl, &manifests, &mut state, &mut out);
        });
        // Valid siblings default-checked; invalid sibling never selected.
        assert_eq!(state.selected_repo_ids.len(), 2);
        assert!(state.selected_repo_ids.contains("neon-glow"));
        assert!(state.selected_repo_ids.contains("stream-badges"));
        assert!(!state.selected_repo_ids.contains("broken-blur"));

        let f_sel = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            plugin_manager_modal(ui, &vm, &strings, &ctrl, &manifests, &mut state, &mut out);
        });
        let nodes = accesskit_nodes(&f_sel);
        assert!(nodes
            .iter()
            .any(|(t, _)| t == &strings.plugin_install_selected_count(2)));
        assert!(nodes
            .iter()
            .any(|(t, _)| t == &strings.plugin_already_installed_update_version("1.1.0")));
        assert!(nodes
            .iter()
            .any(|(t, _)| t == "ShaderRejected: unbounded loop"));

        // Click "Select None" -> Install Selected (0) disabled.
        let none_rect = nodes
            .iter()
            .find(|(t, _)| t == strings.get(StrKey::PluginActionSelectNone))
            .expect("Select None")
            .1;
        for events in [
            vec![
                egui::Event::PointerMoved(none_rect.center()),
                egui::Event::PointerButton {
                    pos: none_rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            vec![egui::Event::PointerButton {
                pos: none_rect.center(),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
        ] {
            testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, events, |ui| {
                plugin_manager_modal(ui, &vm, &strings, &ctrl, &manifests, &mut state, &mut out);
            });
        }
        assert!(state.selected_repo_ids.is_empty());
        let f_zero = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            plugin_manager_modal(ui, &vm, &strings, &ctrl, &manifests, &mut state, &mut out);
        });
        let zero_update = f_zero
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit");
        let zero_label = strings.plugin_install_selected_count(0);
        assert!(zero_update.nodes.iter().any(|(_, n)| {
            n.role() == egui::accesskit::Role::Button
                && n.label() == Some(zero_label.as_str())
                && n.is_disabled()
        }));

        // Escape in State C2 emits DiscardRepoPluginSelection and keeps modal open.
        let mut esc_out = PanelOut::default();
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            testutil::key_press(egui::Key::Escape),
            |ui| {
                plugin_manager_modal(
                    ui,
                    &vm,
                    &strings,
                    &ctrl,
                    &manifests,
                    &mut state,
                    &mut esc_out,
                );
            },
        );
        assert!(state.open, "Escape in State C2 must not close modal");
        assert!(esc_out
            .commands
            .iter()
            .any(|c| matches!(c, UiCommand::DiscardRepoPluginSelection { job_id: 42 })));
    }

    #[test]
    fn plugin_manager_state_d_summary_and_upgrade_copy() {
        let strings = StringTable::new();
        let (_dir, mut ctrl, _shared) = testutil::controller(greencam_core::SinkState::Ready);
        let ctx = modal_ctx();
        ctx.enable_accesskit();

        let mut vm = (*ctrl.build_view_model(0)).clone();
        vm.plugin_manager.revision = 2;
        vm.plugin_manager.install_phase = PluginInstallPhase::Installed {
            items: vec![InstalledPluginSummaryView {
                listing: sample_listing(
                    "neon-glow",
                    "Neon Glow",
                    VerificationBadge::UnverifiedCommunity,
                    github_source("alice/greencam-neon-glow", None),
                ),
                previous_version: Some("1.1.0".to_owned()),
            }],
        };

        let mut state = PluginManagerModalState::default();
        state.open_on(Some(PluginManagerTab::GitHub));
        let manifests = Vec::new();
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            plugin_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &manifests,
                &mut state,
                &mut PanelOut::default(),
            );
        });
        let frame = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            plugin_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &manifests,
                &mut state,
                &mut PanelOut::default(),
            );
        });
        let nodes = accesskit_nodes(&frame);
        assert!(nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::PluginInstalledReadyTitle)));
        assert!(nodes
            .iter()
            .any(|(t, _)| t == &strings.plugin_updated_from_to("1.1.0", "1.2.0")));
        assert!(nodes
            .iter()
            .any(|(t, _)| t == strings.get(StrKey::PluginActionAddLayer)));
    }

    #[test]
    fn plugin_manager_uninstall_escape_precedence_and_focus_return() {
        let strings = StringTable::new();
        let (_dir, mut ctrl, _shared) = testutil::controller(greencam_core::SinkState::Ready);
        let ctx = modal_ctx();
        ctx.enable_accesskit();

        let trigger = egui::Id::new("greencam.pm_test_trigger");
        let mut vm = (*ctrl.build_view_model(0)).clone();
        vm.plugin_manager.installed_listings.push(sample_listing(
            "neon-glow",
            "Neon Glow",
            VerificationBadge::UnverifiedCommunity,
            github_source("alice/greencam-neon-glow", None),
        ));
        let manifests = Vec::new();

        // Frame 1: trigger holds focus before modal opens.
        testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            behind_widget(ui, trigger);
        });
        ctx.memory_mut(|m| m.request_focus(trigger));

        // Frame 2: open modal on Installed with pending uninstall.
        let mut state = PluginManagerModalState::default();
        state.open_on(Some(PluginManagerTab::Installed));
        state.pending_uninstall_id = Some("neon-glow".to_owned());
        testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            behind_widget(ui, trigger);
            plugin_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &manifests,
                &mut state,
                &mut PanelOut::default(),
            );
        });

        // First Escape cancels inline uninstall only; modal stays open.
        let mut out1 = PanelOut::default();
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            testutil::key_press(egui::Key::Escape),
            |ui| {
                behind_widget(ui, trigger);
                plugin_manager_modal(ui, &vm, &strings, &ctrl, &manifests, &mut state, &mut out1);
            },
        );
        assert!(state.open);
        assert!(state.pending_uninstall_id.is_none());
        assert!(out1.intents.is_empty());

        // Second Escape closes modal and restores focus to trigger.
        let mut out2 = PanelOut::default();
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            testutil::key_press(egui::Key::Escape),
            |ui| {
                behind_widget(ui, trigger);
                plugin_manager_modal(ui, &vm, &strings, &ctrl, &manifests, &mut state, &mut out2);
            },
        );
        assert!(!state.open);
        assert!(out2.intents.iter().any(|i| matches!(
            i,
            crate::frontend::egui::panels::PanelIntent::ClosePluginManager
        )));
        assert_eq!(ctx.memory(|m| m.focused()), Some(trigger));
    }

    #[test]
    fn plugin_manager_icon_cache_evicts_on_uninstall_and_marketplace_has_no_pricing() {
        let strings = StringTable::new();
        let (_dir, mut ctrl, _shared) = testutil::controller(greencam_core::SinkState::Ready);
        let ctx = modal_ctx();
        ctx.enable_accesskit();

        let mut vm = (*ctrl.build_view_model(0)).clone();
        let mut listing = sample_listing(
            "neon-glow",
            "Neon Glow",
            VerificationBadge::UnverifiedCommunity,
            github_source("alice/greencam-neon-glow", None),
        );
        listing.icon = Some(PluginIconRef::LocalFile(std::path::PathBuf::from(
            "/nonexistent/icon.png",
        )));
        vm.plugin_manager.installed_listings.push(listing);

        let mut state = PluginManagerModalState::default();
        state.open_on(Some(PluginManagerTab::Installed));
        let manifests = Vec::new();
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            plugin_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &manifests,
                &mut state,
                &mut PanelOut::default(),
            );
        });
        assert_eq!(state.cached_icon_count(), 1);

        // Uninstall evicts the cache entry.
        vm.plugin_manager.installed_listings.clear();
        state.sync_view(&ctx, &vm.plugin_manager, &strings);
        assert_eq!(state.cached_icon_count(), 0);

        // Marketplace tab shows Coming Soon with zero monetary/pricing terms.
        state.open_on(Some(PluginManagerTab::Marketplace));
        let frame = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            plugin_manager_modal(
                ui,
                &vm,
                &strings,
                &ctrl,
                &manifests,
                &mut state,
                &mut PanelOut::default(),
            );
        });
        let text: String = accesskit_nodes(&frame)
            .into_iter()
            .map(|(t, _)| t.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("coming soon"));
        for banned in ["$", "price", "pricing", "subscription", "paid", "revenue"] {
            assert!(!text.contains(banned), "unexpected pricing term {banned}");
        }
    }

    /// M8 spec §7.3: the setup modal decides rows and support from the
    /// OS-aware report fields only (no distro match, no cfg).
    #[test]
    fn system_setup_modal_rows_follow_report_flags() {
        use greencam_core::HostPlatform;

        let strings = StringTable::new();
        let render = |report: SystemDepsReport| -> (Vec<String>, PanelOut) {
            let ctx = modal_ctx();
            ctx.enable_accesskit();
            let mut state = SystemSetupModalState::default();
            state.open_with_report(report);
            let mut out = PanelOut::default();
            let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
                system_setup_modal(ui, &strings, &mut state, &mut out);
            });
            let frame = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
                system_setup_modal(ui, &strings, &mut state, &mut out);
            });
            (
                accesskit_nodes(&frame)
                    .into_iter()
                    .map(|(t, _)| t)
                    .collect(),
                out,
            )
        };
        let has = |nodes: &[String], text: &str| nodes.iter().any(|t| t == text);

        let mac = SystemDepsReport {
            os_label: "macOS 27.2 (arm64)".to_owned(),
            recipe_available: true,
            kernel_release: "Darwin 27.2.0".to_owned(),
            python_tools_ready: true,
            ..SystemDepsReport::empty(HostPlatform::MacOs)
        };
        let (nodes, _) = render(SystemDepsReport {
            onnxruntime_ready: true,
            ..mac.clone()
        });
        assert!(has(&nodes, strings.get(StrKey::SetupModalHomebrewMissing)));
        assert!(
            !has(&nodes, strings.get(StrKey::SetupModalInstallNow)),
            "blocked-only report hides Install"
        );

        let (nodes, _) = render(mac.clone());
        assert!(has(&nodes, "macOS 27.2 (arm64)"));
        assert!(has(&nodes, "Darwin 27.2.0"));
        assert!(has(&nodes, &strings.setup_ort_label()));
        assert!(!has(&nodes, strings.get(StrKey::SetupModalVcamLabel)));
        assert!(has(&nodes, strings.get(StrKey::SetupModalHomebrewMissing)));
        assert!(has(&nodes, strings.get(StrKey::SetupModalNoPasswordNote)));
        assert!(has(&nodes, strings.get(StrKey::SetupModalInstallNow)));

        let mac_with_brew = SystemDepsReport {
            package_manager_ready: true,
            kernel_release: String::new(),
            ..mac
        };
        let (nodes, _) = render(mac_with_brew);
        assert!(!has(&nodes, strings.get(StrKey::SetupModalHomebrewMissing)));
        assert!(!has(&nodes, strings.get(StrKey::SetupModalKernelLabel)));

        let linux_unsupported = SystemDepsReport {
            os_label: "Fedora / RHEL (fedora)".to_owned(),
            vcam_required: true,
            recipe_available: false,
            kernel_release: "6.12.4".to_owned(),
            ..SystemDepsReport::empty(HostPlatform::Linux)
        };
        let (nodes, _) = render(linux_unsupported);
        assert!(has(&nodes, "Fedora / RHEL (fedora)"));
        assert!(has(&nodes, strings.get(StrKey::SetupModalVcamLabel)));
        assert!(!has(&nodes, strings.get(StrKey::SetupModalInstallNow)));
        assert!(!has(&nodes, strings.get(StrKey::SetupModalHomebrewMissing)));
    }

    fn fake_giphy_items(count: usize, prefix: &str) -> Vec<GiphyItem> {
        (0..count)
            .map(|i| GiphyItem {
                id: format!("{prefix}{i}"),
                title: format!("GIF {prefix}{i}"),
                aspect_ratio: 1.0,
                is_sticker: false,
                preview_url: format!("https://media0.giphy.com/media/v1.t/{prefix}{i}/200_s.gif"),
                fallback_preview_url: format!(
                    "https://media0.giphy.com/media/v1.t/{prefix}{i}/200.gif"
                ),
                download_url: format!("https://media0.giphy.com/media/v1.t/{prefix}{i}/giphy.gif"),
                fallback_download_url: format!(
                    "https://media0.giphy.com/media/v1.t/{prefix}{i}/200.gif"
                ),
            })
            .collect()
    }

    #[test]
    fn gif_search_modal_shows_first_15_caps_thumbnails_and_ignores_stale_generation() {
        let strings = StringTable::new();
        let ctx = modal_ctx();
        let mut state = GifSearchModalState::default();
        state.open_for(7, "custom_file".to_owned());
        let gen1 = state.begin_search("cats".to_owned(), GiphyKind::Gifs);
        let gen2 = state.begin_search("dogs".to_owned(), GiphyKind::Gifs);

        // Stale gen1 result must be ignored.
        state.apply_search_result(gen1, 0, Ok(fake_giphy_items(5, "cat")));
        assert!(state.results.is_empty());

        // Current gen2 result loads 25 items; initial visible_count stays 15.
        state.apply_search_result(gen2, 0, Ok(fake_giphy_items(25, "dog")));
        assert_eq!(state.results.len(), 25);
        assert_eq!(state.visible_count, GIF_PAGE_SIZE);
        assert!(state.has_more_remote);

        let mut out = PanelOut::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1024.0, 768.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run_ui(raw, |ui| {
            gif_search_modal(ui, &strings, &mut state, &mut out);
        });

        let thumb_reqs = out
            .intents
            .iter()
            .filter(|i| matches!(i, PanelIntent::RequestGifThumbnail { .. }))
            .count();
        assert_eq!(thumb_reqs, MAX_CONCURRENT_THUMBNAILS);

        // Dedup check on page 1: overlap is skipped and has_more_remote clears at MAX_REMOTE_PAGES.
        let mut page1 = fake_giphy_items(2, "dog");
        page1.extend(fake_giphy_items(10, "recent"));
        state.apply_search_result(gen2, 1, Ok(page1));
        assert_eq!(state.results.len(), 35);
        assert!(!state.has_more_remote);
    }

    #[test]
    fn inspector_shows_search_gif_button_only_when_gif_extension_supported() {
        let strings = StringTable::new();
        let ctx = modal_ctx();
        let mut state = super::super::inspector::InspectorState::default();

        let mut run_picker = |exts: &[&str]| -> Vec<String> {
            let (_dir, mut ctrl, _mock) = testutil::controller(greencam_core::SinkState::Ready);
            let mut manifest = PluginManifest {
                id: "sticker-test".to_owned(),
                version: "1.0.0".to_owned(),
                api_version: HOST_API_VERSION,
                name: Some("Sticker Test".to_owned()),
                publisher: None,
                description: None,
                released_at: None,
                kind: Some(LayerKind::Overlay),
                requires: Vec::new(),
                shaders: Vec::new(),
                wasm: None,
                assets: Vec::new(),
                params: vec![greencam_plugin::manifest::ParamDescriptor::File {
                    name: "custom_file".to_owned(),
                    index: 0,
                    extensions: exts.iter().map(|s| (*s).to_owned()).collect(),
                }],
                limits: Default::default(),
                icon: None,
                homepage: None,
                trusted: true,
            };
            manifest.params.shrink_to_fit();
            ctrl.register_manifest(manifest);
            let id = ctrl.instantiate_layer("sticker-test").expect("layer");
            let vm = ctrl.build_view_model(0);
            let mut cmds = Vec::new();
            let mut actions = Vec::new();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(400.0, 600.0),
                )),
                ..Default::default()
            };
            let output = ctx.run_ui(raw, |ui| {
                super::super::inspector::render(
                    ui,
                    &vm,
                    &strings,
                    &ctrl,
                    &mut state,
                    &mut cmds,
                    &mut actions,
                );
            });
            let _ = id;
            let mut labels = Vec::new();
            for shape in &output.shapes {
                if let egui::epaint::Shape::Text(t) = &shape.shape {
                    labels.push(t.galley.text().to_owned());
                }
            }
            labels
        };

        let with_gif = run_picker(&["png", "jpg", "gif"]);
        assert!(
            with_gif
                .iter()
                .any(|t| t == strings.get(StrKey::FileSearchGif)),
            "expected Search GIF button when gif extension is supported; got {with_gif:?}"
        );

        let png_only = run_picker(&["png"]);
        assert!(
            !png_only
                .iter()
                .any(|t| t == strings.get(StrKey::FileSearchGif)),
            "Search GIF button must not appear for png-only file params"
        );
    }

    #[test]
    fn gif_search_modal_downloaded_tab_caps_local_thumbnails_and_shows_15() {
        let strings = StringTable::new();
        let ctx = modal_ctx();
        let mut state = GifSearchModalState::default();
        state.open_for(9, "custom_file".to_owned());
        state.tab = GifModalTab::Downloaded;
        state.apply_downloaded_list(
            (0..20)
                .map(|i| DownloadedGif {
                    id: format!("SavedGif{i}"),
                    path: std::path::PathBuf::from(format!("/tmp/SavedGif{i}.gif")),
                    modified_unix_ms: 1000 + i as u128,
                })
                .collect(),
        );

        let mut out = PanelOut::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1024.0, 768.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run_ui(raw, |ui| {
            gif_search_modal(ui, &strings, &mut state, &mut out);
        });

        let local_thumb_reqs = out
            .intents
            .iter()
            .filter(|i| matches!(i, PanelIntent::RequestLocalGifThumbnail { .. }))
            .count();
        assert_eq!(local_thumb_reqs, MAX_CONCURRENT_THUMBNAILS);
        assert_eq!(state.downloaded_visible_count, GIF_PAGE_SIZE);
    }

    #[test]
    fn gif_search_modal_downloaded_delete_mode_shows_ok_and_cancel() {
        let strings = StringTable::new();
        let ctx = modal_ctx();
        ctx.enable_accesskit();
        let mut state = GifSearchModalState::default();
        state.open_for(9, "custom_file".to_owned());
        state.tab = GifModalTab::Downloaded;
        state.apply_downloaded_list(vec![DownloadedGif {
            id: "SavedGif0".to_owned(),
            path: std::path::PathBuf::from("/tmp/SavedGif0.gif"),
            modified_unix_ms: 1000,
        }]);

        let find_btn = |full: &egui::FullOutput, label: &str| -> Option<bool> {
            let update = full.platform_output.accesskit_update.as_ref()?;
            update.nodes.iter().find_map(|(_, n)| {
                (n.role() == egui::accesskit::Role::Button && n.label() == Some(label))
                    .then(|| n.is_disabled())
            })
        };

        // Warm up frame 1 so egui records the modal as topmost (finding 48).
        let mut out = PanelOut::default();
        let _ = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            gif_search_modal(ui, &strings, &mut state, &mut out);
        });

        // Normal mode shows enabled Delete (not OK/Cancel).
        let full = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            gif_search_modal(ui, &strings, &mut state, &mut out);
        });
        assert_eq!(
            find_btn(&full, strings.get(StrKey::GifModalDelete)),
            Some(false)
        );
        assert_eq!(find_btn(&full, strings.get(StrKey::GifModalDeleteOk)), None);

        // Delete mode with 0 selected shows disabled OK and enabled Cancel.
        state.delete_mode = true;
        let mut out2 = PanelOut::default();
        let full2 = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            gif_search_modal(ui, &strings, &mut state, &mut out2);
        });
        assert_eq!(
            find_btn(&full2, strings.get(StrKey::GifModalDeleteOk)),
            Some(true)
        );
        assert_eq!(
            find_btn(&full2, strings.get(StrKey::GifModalDeleteCancel)),
            Some(false)
        );

        // Ticking an image enables OK.
        state.selected_for_delete.insert("SavedGif0".to_owned());
        let mut out3 = PanelOut::default();
        let full3 = testutil::headless_in(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            gif_search_modal(ui, &strings, &mut state, &mut out3);
        });
        assert_eq!(
            find_btn(&full3, strings.get(StrKey::GifModalDeleteOk)),
            Some(false)
        );
    }
}
