//! Unsaved-Look Quit confirmation modal (M5 plan Task 9;
//! [`ui-ux.md`](../../../../../../docs/modules/m5-desktop-ui/ui-ux.md) §5):
//! the only modal in M5. The shell calls it on every close attempt; it
//! renders only while the Look draft is dirty
//! ([`AppController::is_dirty`]). Answers leave as the frozen
//! [`UiCommand::Quit`]; `Escape` or a backdrop click cancels. The egui modal
//! backdrop covers the viewport, trapping pointer + focus inside the dialog.
//!
//! Pure presentation: dirty state, change count, and Look name come from
//! [`AppController`] public accessors, all copy from [`StringTable`]. Zero
//! inline user-facing string literals, zero pipeline / `std::fs` calls.

use crate::app::command::{LookAction, QuitChoice, UiCommand};
use crate::app::controller::{AppController, QuitSaveFailure};
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::persistence::DEFAULT_LOOK;
use crate::frontend::egui::panels::PanelOut;
use crate::frontend::egui::theme;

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
        // Escape handling again.
        ctx.data_mut(|d| d.remove_temp::<bool>(quit_seen_id()));
        out.command(quit_answer(QuitChoice::Cancel));
        return;
    }
    let is_default = controller.look_name() == DEFAULT_LOOK;
    // Finding 48: a button answer ends the modal's life (the shell quits or
    // keeps `close_requested` set for a failed save); either way the frame
    // marker must not survive into a potential re-open.
    let mut answered = false;
    let modal = egui::Modal::new(modal_id()).show(ui.ctx(), |ui| {
        ui.set_width(400.0);
        ui.spacing_mut().item_spacing.y = theme::spacing::MD;

        // "You have N unsaved changes in '<Look>'" — the dirty draft's
        // undo-ring depth counts its unpublished edits (controller: ≤ 1
        // undo entry per interaction).
        ui.strong(
            egui::RichText::new(
                strings.unsaved_changes_prompt(controller.undo_depth(), controller.look_name()),
            )
            .font(theme::body_font()),
        );

        // Finding 5: a failed `Save & Quit` keeps the modal open with a
        // visible reason — the draft was NOT discarded.
        if let Some(failure) = controller.quit_save_failure() {
            let text = match failure {
                QuitSaveFailure::DefaultReadOnly => strings.get(StrKey::QuitSaveFailedDefault),
                QuitSaveFailure::Io(_) => strings.get(StrKey::QuitSaveFailedIo),
            };
            ui.colored_label(theme::STATE_ERROR_TEXT, text);
        }

        // Finding 5: `"Default"` is read-only — Save & Quit routes through
        // Save As with an inline name field.
        let mut save_as_name = String::new();
        if is_default {
            ui.horizontal(|ui| {
                ui.label(strings.get(StrKey::QuitSaveAsNameLabel));
                save_as_name = ui
                    .ctx()
                    .data_mut(|d| d.remove_temp::<String>(save_as_name_id()))
                    .unwrap_or_default();
                ui.add(
                    egui::TextEdit::singleline(&mut save_as_name)
                        .desired_width(200.0)
                        .cursor_at_end(true),
                );
            });
        }

        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(strings.get(StrKey::QuitSaveAndQuit))
                            .color(theme::ACCENT_SIGNAL_ON),
                    )
                    .fill(theme::ACCENT_SIGNAL),
                )
                .clicked()
            {
                answered = true;
                for command in save_and_quit_commands(is_default, &save_as_name) {
                    out.command(command);
                }
            }
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(strings.get(StrKey::QuitDiscardAndQuit))
                            .color(theme::STATE_ERROR_ON),
                    )
                    .fill(theme::STATE_ERROR),
                )
                .clicked()
            {
                answered = true;
                out.command(quit_answer(QuitChoice::DiscardAndQuit));
            }
            if ui.button(strings.get(StrKey::QuitCancel)).clicked() {
                answered = true;
                out.command(quit_answer(QuitChoice::Cancel));
            }
        });

        if is_default {
            ui.ctx()
                .data_mut(|d| d.insert_temp(save_as_name_id(), save_as_name));
        }
    });

    // Finding 48: on the opening frame the modal layer is not recorded yet,
    // so `should_close()` cannot see Escape. Handle it explicitly exactly
    // once (a popup that owns Escape keeps it); from frame 2 the normal
    // topmost-modal path applies.
    let first_frame = !ctx
        .data(|d| d.get_temp::<bool>(quit_seen_id()))
        .unwrap_or(false);
    ctx.data_mut(|d| d.insert_temp(quit_seen_id(), true));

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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::i18n::StringTable;
    use crate::frontend::egui::panels::testutil;
    use greencam_core::{LayerKind, HOST_API_VERSION};
    use greencam_plugin::manifest::PluginManifest;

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
}
