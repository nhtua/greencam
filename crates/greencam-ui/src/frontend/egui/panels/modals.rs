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

use crate::app::command::{QuitChoice, UiCommand};
use crate::app::controller::AppController;
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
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

/// Render the quit dialog when the Look draft is dirty (the shell calls this
/// on every close attempt; a clean draft renders nothing). Each closed path
/// emits exactly one [`UiCommand::Quit`]: a button click emits its own
/// answer, and `Escape`/backdrop close emits [`QuitChoice::Cancel`].
pub fn quit_modal(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    out: &mut PanelOut,
) {
    if !controller.is_dirty() {
        return;
    }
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
                out.command(quit_answer(QuitChoice::SaveAndQuit));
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
                out.command(quit_answer(QuitChoice::DiscardAndQuit));
            }
            if ui.button(strings.get(StrKey::QuitCancel)).clicked() {
                out.command(quit_answer(QuitChoice::Cancel));
            }
        });
    });
    if modal.should_close() {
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
    /// dirty, and a clean draft renders nothing at all.
    #[test]
    fn renders_across_sizes_scales_when_dirty_and_silent_when_clean() {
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
        // Clean draft: nothing renders, nothing emits.
        let (clean_dir, clean, _clean_shared) =
            testutil::controller(greencam_core::SinkState::Ready);
        let mut out = PanelOut::default();
        testutil::headless(1024.0, 768.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                quit_modal(ui, &clean, &strings, &mut out);
            });
        });
        assert!(out.commands.is_empty());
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
}
