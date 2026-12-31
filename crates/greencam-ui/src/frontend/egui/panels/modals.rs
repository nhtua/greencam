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
const BACKDROP: egui::Color32 = egui::Color32::from_black_alpha(168);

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
    let modal = egui::Modal::new(modal_id())
        .backdrop_color(BACKDROP)
        .show(ui.ctx(), |ui| {
            ui.set_width(400.0);
            ui.spacing_mut().item_spacing.y = theme::spacing::MD;

            // D2 resolved (review :200): no undo-depth count — the frozen
            // `"Unsaved changes to '<Look>'"` formatter.
            ui.strong(
                egui::RichText::new(strings.unsaved_changes_to(controller.look_name()))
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
            // Save As with an inline name field. Task 4: while the field is
            // empty, the frozen read-only explanation ("Default is
            // read-only. Enter a name to save a copy.") is the guidance
            // that suggests entering a valid name (no new StrKey).
            let mut save_as_name = String::new();
            if is_default {
                if save_as_name.trim().is_empty() {
                    ui.label(strings.get(StrKey::DefaultReadOnlySaveCopy));
                }
                ui.horizontal(|ui| {
                    ui.label(strings.get(StrKey::QuitSaveAsNameLabel));
                    save_as_name = ui
                        .ctx()
                        .data_mut(|d| d.remove_temp::<String>(save_as_name_id()))
                        .unwrap_or_default();
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut save_as_name)
                            .id(save_as_field_id())
                            .desired_width(200.0)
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
                    .add_enabled(
                        save_enabled,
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
                // Task 4 (review UX-08): Discard & Quit is de-promoted —
                // the default secondary button, never the initial focus.
                if ui.button(strings.get(StrKey::QuitDiscardAndQuit)).clicked() {
                    answered = true;
                    out.command(quit_answer(QuitChoice::DiscardAndQuit));
                }
                let cancel = ui.button(strings.get(StrKey::QuitCancel));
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

use greencam_io::{preview_install_command, SetupEvent, SetupResult, SystemDepsReport};

/// Maximum log lines retained in [`SystemSetupModalState::logs`].
const MAX_SETUP_LOG_LINES: usize = 400;

/// UI state for the guided `System Dependencies Setup` modal.
#[derive(Clone, Debug, Default)]
pub struct SystemSetupModalState {
    pub open: bool,
    pub report: Option<SystemDepsReport>,
    pub command_preview: Option<String>,
    /// Transient password entered by the user; cleared immediately on submit or close.
    pub password: String,
    pub running: bool,
    pub progress: f32,
    pub stage: String,
    pub logs: Vec<String>,
    pub result: Option<SetupResult>,
}

impl SystemSetupModalState {
    /// Opens the modal with a fresh diagnosis snapshot.
    pub fn open_with_report(&mut self, report: SystemDepsReport) {
        self.command_preview = preview_install_command(&report);
        self.report = Some(report);
        if !self.running {
            self.result = None;
            self.progress = 0.0;
            self.stage.clear();
        }
        self.open = true;
    }

    /// Refreshes the diagnosis snapshot without discarding existing logs.
    pub fn update_report(&mut self, report: SystemDepsReport) {
        self.command_preview = preview_install_command(&report);
        self.report = Some(report);
    }

    /// Marks an install run as started and clears the transient password buffer.
    pub fn begin_run(&mut self) {
        self.password.clear();
        self.running = true;
        self.progress = 0.05;
        self.stage = "Starting installer…".to_owned();
        self.logs.clear();
        self.result = None;
    }

    /// Applies one streaming [`SetupEvent`] from the background installer thread.
    pub fn apply_event(&mut self, event: SetupEvent) {
        match event {
            SetupEvent::Log(line) => {
                if self.logs.len() >= MAX_SETUP_LOG_LINES {
                    self.logs.remove(0);
                }
                self.logs.push(line);
            }
            SetupEvent::Progress { fraction, stage } => {
                self.progress = fraction.clamp(0.0, 1.0);
                self.stage = stage;
            }
            SetupEvent::Finished(res) => {
                self.running = false;
                if matches!(
                    res,
                    SetupResult::Installed { .. } | SetupResult::AlreadyReady
                ) {
                    self.progress = 1.0;
                }
                self.result = Some(res);
            }
        }
    }

    /// Closes the modal and clears any typed password.
    pub fn close(&mut self) {
        if !self.running {
            self.open = false;
            self.password.clear();
        }
    }
}

/// Stable modal id for the guided system dependencies window.
#[must_use]
pub fn system_setup_modal_id() -> egui::Id {
    egui::Id::new("greencam.system_setup_modal")
}

/// Renders the guided `System Dependencies Setup` modal (diagnosis, optional
/// password prompt for DEs without a polkit agent, live progress bar, and logs).
pub fn system_setup_modal(
    ui: &mut egui::Ui,
    strings: &StringTable,
    state: &mut SystemSetupModalState,
    out: &mut PanelOut,
) {
    if !state.open {
        return;
    }

    let modal = egui::Modal::new(system_setup_modal_id())
        .frame(
            egui::Frame::popup(ui.style())
                .fill(theme::BG_SURFACE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
                .inner_margin(theme::spacing::LG),
        )
        .backdrop_color(BACKDROP)
        .show(ui.ctx(), |ui| {
            ui.set_min_width(500.0);
            ui.set_max_width(600.0);

            ui.heading(strings.get(StrKey::SetupModalTitle));
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::SetupModalIntro))
                        .color(theme::TEXT_SECONDARY),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(theme::spacing::SM);

            let mut all_ready = false;
            let mut needs_elevation = false;
            let mut unsupported = false;
            if let Some(report) = &state.report {
                all_ready = report.all_ready();
                needs_elevation = report.needs_elevation();
                // Blocked-only (Python needs a missing Homebrew, nothing else to
                // do) also hides Install; the Homebrew hint stays.
                unsupported = !report.recipe_available || report.install_blocked();
                egui::Grid::new("greencam.setup_diag_grid")
                    .num_columns(2)
                    .spacing([theme::spacing::LG, theme::spacing::XS])
                    .show(ui, |ui| {
                        ui.weak(strings.get(StrKey::SetupModalOsLabel));
                        ui.label(&report.os_label);
                        ui.end_row();

                        if !report.kernel_release.is_empty() {
                            ui.weak(strings.get(StrKey::SetupModalKernelLabel));
                            ui.monospace(&report.kernel_release);
                            ui.end_row();
                        }

                        ui.weak(strings.get(StrKey::SetupModalGpuLabel));
                        ui.label(report.gpu_vendor.to_string());
                        ui.end_row();

                        if report.vcam_required {
                            ui.weak(strings.get(StrKey::SetupModalVcamLabel));
                            status_badge(ui, strings, report.v4l2loopback_ready);
                            ui.end_row();
                        }

                        ui.weak(strings.setup_ort_label());
                        status_badge(ui, strings, report.onnxruntime_ready);
                        ui.end_row();

                        ui.weak(strings.get(StrKey::SetupModalPythonLabel));
                        status_badge(ui, strings, report.python_ready);
                        ui.end_row();

                        ui.weak(strings.get(StrKey::SetupModalPythonToolsLabel));
                        status_badge(ui, strings, report.python_tools_ready);
                        ui.end_row();
                    });
            }

            if let Some(hint) = state
                .report
                .as_ref()
                .and_then(SystemDepsReport::missing_package_manager_hint)
            {
                let (msg_key, cmd_key) = match hint {
                    greencam_io::setup_helper::PackageManagerHint::Homebrew => (
                        StrKey::SetupModalHomebrewMissing,
                        StrKey::SetupModalHomebrewInstallCommand,
                    ),
                    greencam_io::setup_helper::PackageManagerHint::Winget => (
                        StrKey::SetupModalWingetMissing,
                        StrKey::SetupModalWingetInstallCommand,
                    ),
                };
                ui.add_space(theme::spacing::SM);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(strings.get(msg_key)).color(theme::STATE_WARN_TEXT),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                let install_cmd = strings.get(cmd_key);
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(install_cmd)
                                .font(theme::mono_font())
                                .color(theme::TEXT_SECONDARY),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    if ui.small_button(strings.get(StrKey::ActionCopy)).clicked() {
                        out.intent(crate::frontend::egui::panels::PanelIntent::CopyCommand(
                            install_cmd.to_owned(),
                        ));
                    }
                });
            }

            if let Some(cmd) = state.command_preview.clone() {
                ui.add_space(theme::spacing::SM);
                ui.collapsing(strings.get(StrKey::SetupModalCommandLabel), |ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&cmd)
                                .font(theme::mono_font())
                                .color(theme::TEXT_SECONDARY),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    if ui.small_button(strings.get(StrKey::ActionCopy)).clicked() {
                        out.intent(crate::frontend::egui::panels::PanelIntent::CopyCommand(cmd));
                    }
                });
            }

            let mut submit_install = false;
            if !all_ready && !unsupported && !state.running {
                ui.add_space(theme::spacing::SM);
                ui.separator();
                ui.add_space(theme::spacing::XS);
                if needs_elevation {
                    ui.strong(strings.get(StrKey::SetupModalPasswordLabel));
                    let pw_resp = ui.add(
                        egui::TextEdit::singleline(&mut state.password)
                            .password(true)
                            .desired_width(f32::INFINITY)
                            .hint_text(strings.get(StrKey::SetupModalPasswordHint)),
                    );
                    if pw_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_install = true;
                    }
                } else {
                    ui.weak(strings.get(StrKey::SetupModalNoPasswordNote));
                }
            }

            if state.running || !state.logs.is_empty() {
                ui.add_space(theme::spacing::SM);
                let bar = egui::ProgressBar::new(state.progress)
                    .text(if state.stage.is_empty() && state.running {
                        strings.get(StrKey::SetupModalInstalling)
                    } else {
                        state.stage.as_str()
                    })
                    .animate(state.running);
                ui.add(bar);
            }

            if !state.logs.is_empty() {
                ui.add_space(theme::spacing::XS);
                ui.weak(strings.get(StrKey::SetupModalLogsLabel));
                egui::Frame::default()
                    .fill(theme::BG_CHROME)
                    .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .inner_margin(theme::spacing::SM)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("greencam.setup_logs")
                            .max_height(180.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                for line in &state.logs {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(line)
                                                .font(theme::mono_font())
                                                .color(theme::TEXT_SECONDARY),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                    );
                                }
                            });
                    });
            }

            if let Some(result) = &state.result {
                ui.add_space(theme::spacing::SM);
                let (color, text) = match result {
                    SetupResult::Installed { message } => {
                        (theme::ACCENT_SIGNAL_TEXT, message.clone())
                    }
                    SetupResult::AlreadyReady => (theme::ACCENT_SIGNAL_TEXT, result.summary()),
                    SetupResult::Cancelled | SetupResult::Unsupported { .. } => {
                        (theme::STATE_WARN_TEXT, result.summary())
                    }
                    SetupResult::Failed { message } => (theme::STATE_ERROR_TEXT, message.clone()),
                };
                ui.add(
                    egui::Label::new(egui::RichText::new(text).color(color))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
            }

            ui.add_space(theme::spacing::MD);
            ui.horizontal(|ui| {
                let can_install = !all_ready && !unsupported && !state.running;
                if can_install {
                    let btn_key = if state.result.is_some() {
                        StrKey::ModelActionRetry
                    } else {
                        StrKey::SetupModalInstallNow
                    };
                    if ui.button(strings.get(btn_key)).clicked() {
                        submit_install = true;
                    }
                }
                if ui
                    .add_enabled(
                        !state.running,
                        egui::Button::new(strings.get(StrKey::SetupModalReprobe)),
                    )
                    .clicked()
                {
                    out.intent(crate::frontend::egui::panels::PanelIntent::ReprobeSystemSetup);
                }
                if ui
                    .add_enabled(
                        !state.running,
                        egui::Button::new(strings.get(StrKey::SetupModalClose)),
                    )
                    .clicked()
                {
                    out.intent(crate::frontend::egui::panels::PanelIntent::CloseSystemSetup);
                }
            });

            if submit_install {
                let password = std::mem::take(&mut state.password);
                out.intent(
                    crate::frontend::egui::panels::PanelIntent::StartSystemSetup { password },
                );
            }
        });

    if modal.should_close() && !state.running {
        out.intent(crate::frontend::egui::panels::PanelIntent::CloseSystemSetup);
    }
}

fn status_badge(ui: &mut egui::Ui, strings: &StringTable, ready: bool) {
    let (color, key) = if ready {
        (theme::ACCENT_SIGNAL_TEXT, StrKey::SetupModalReady)
    } else {
        (theme::STATE_WARN_TEXT, StrKey::SetupModalMissing)
    };
    ui.colored_label(color, strings.get(key));
}

use crate::app::command::ModelPickerTarget;
use crate::app::port::ModelDownloadState;
use crate::app::view_model::UiViewModel;
use greencam_ai::catalog::{
    lookup_downloadable, ModelTier, DOWNLOADABLE_CATALOG, RVM_GUIDED_DESCRIPTOR,
};

const CUSTOM_MODEL_ID: &str = "custom";

fn is_known_modal_model(id: &str) -> bool {
    id == RVM_GUIDED_DESCRIPTOR.id
        || id == CUSTOM_MODEL_ID
        || lookup_downloadable(id).is_some_and(|e| e.visible_in_ui)
}

/// UI state for the guided `AI Model Manager` modal.
#[derive(Clone, Debug)]
pub struct ModelManagerModalState {
    pub open: bool,
    pub selected_model_id: String,
    pub pending_delete: bool,
    pub logs_copied_at: Option<f64>,
    pub export_side: u32,
    pub export_fp16: bool,
}

impl Default for ModelManagerModalState {
    fn default() -> Self {
        Self {
            open: false,
            selected_model_id: String::new(),
            pending_delete: false,
            logs_copied_at: None,
            export_side: 512,
            export_fp16: true,
        }
    }
}

impl ModelManagerModalState {
    /// Opens the modal, selecting `model_id` or the first catalog entry if empty.
    pub fn open_for(&mut self, model_id: Option<String>) {
        if let Some(id) = model_id {
            self.selected_model_id = id;
            self.pending_delete = false;
            self.logs_copied_at = None;
        } else if self.selected_model_id.is_empty() {
            if let Some(first) = DOWNLOADABLE_CATALOG.iter().find(|e| e.visible_in_ui) {
                self.selected_model_id = first.id.to_owned();
            }
        }
        self.open = true;
    }

    /// Closes the modal without cancelling any in-flight background download.
    pub fn close(&mut self) {
        self.open = false;
        self.pending_delete = false;
        self.logs_copied_at = None;
    }
}

/// Stable modal id for the guided AI Model Manager window.
#[must_use]
pub fn model_manager_modal_id() -> egui::Id {
    egui::Id::new("greencam.model_manager_modal")
}

/// Renders the guided `AI Model Manager` modal with model selector, details grid,
/// hardware suitability warning, live download/optimization progress bar, and logs.
pub fn model_manager_modal(
    ui: &mut egui::Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    state: &mut ModelManagerModalState,
    out: &mut PanelOut,
) {
    if !state.open {
        return;
    }

    let default_id = DOWNLOADABLE_CATALOG
        .iter()
        .find(|e| e.visible_in_ui)
        .map(|e| e.id)
        .unwrap_or(RVM_GUIDED_DESCRIPTOR.id);
    if !is_known_modal_model(&state.selected_model_id) {
        state.selected_model_id = default_id.to_owned();
        state.pending_delete = false;
        state.logs_copied_at = None;
    }
    let selected_id = state.selected_model_id.clone();
    let catalog_entry = lookup_downloadable(&selected_id).filter(|e| e.visible_in_ui);
    let is_rvm = selected_id == RVM_GUIDED_DESCRIPTOR.id;
    let is_custom = selected_id == CUSTOM_MODEL_ID;
    let local_path = if is_rvm {
        ctrl.prefs().rvm_onnx_path.as_deref()
    } else if is_custom {
        ctrl.prefs().custom_onnx_path.as_deref()
    } else {
        None
    };

    let installed = vm
        .ai_telemetry
        .installed_models
        .iter()
        .any(|id| id == &selected_id)
        || local_path.is_some_and(std::path::Path::is_file);
    let active = ctrl.prefs().model_id == selected_id
        || vm.ai_telemetry.active_model_id.as_deref() == Some(selected_id.as_str());
    let dl_state = vm
        .ai_telemetry
        .download_states
        .get(&selected_id)
        .cloned()
        .unwrap_or(if installed {
            ModelDownloadState::Installed
        } else {
            ModelDownloadState::NotInstalled
        });
    let logs = vm
        .ai_telemetry
        .download_logs
        .get(&selected_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let escape_clears_delete =
        state.pending_delete && ui.ctx().input(|i| i.key_pressed(egui::Key::Escape));
    if escape_clears_delete {
        state.pending_delete = false;
    }

    let modal = egui::Modal::new(model_manager_modal_id())
        .frame(
            egui::Frame::popup(ui.style())
                .fill(theme::BG_SURFACE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
                .inner_margin(theme::spacing::LG),
        )
        .backdrop_color(BACKDROP)
        .show(ui.ctx(), |ui| {
            ui.set_min_width(520.0);
            ui.set_max_width(640.0);

            ui.heading(strings.get(StrKey::ModelModalTitle));
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::ModelModalIntro))
                        .color(theme::TEXT_SECONDARY),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(theme::spacing::SM);

            let tier_str_key = |tier: ModelTier| match tier {
                ModelTier::Quality => StrKey::ModelTierBestQuality,
                ModelTier::Balanced => StrKey::ModelTierBalanced,
                ModelTier::BalancedFast => StrKey::ModelTierFast,
                ModelTier::LowTierCpu => StrKey::ModelTierLowTier,
            };
            let tier_rank = |tier: ModelTier| match tier {
                ModelTier::Quality => 0u8,
                ModelTier::Balanced => 1,
                ModelTier::BalancedFast => 2,
                ModelTier::LowTierCpu => 3,
            };
            let mut ordered_tabs: Vec<(u8, String, &str)> = DOWNLOADABLE_CATALOG
                .iter()
                .filter(|e| e.visible_in_ui)
                .map(|item| {
                    (
                        tier_rank(item.tier),
                        item.id.to_owned(),
                        strings.get(tier_str_key(item.tier)),
                    )
                })
                .collect();
            ordered_tabs.push((
                tier_rank(RVM_GUIDED_DESCRIPTOR.tier),
                RVM_GUIDED_DESCRIPTOR.id.to_owned(),
                strings.get(tier_str_key(RVM_GUIDED_DESCRIPTOR.tier)),
            ));
            ordered_tabs.push((
                4,
                CUSTOM_MODEL_ID.to_owned(),
                strings.get(StrKey::ModelModalCustomTitle),
            ));
            ordered_tabs.sort_by_key(|(rank, _, _)| *rank);

            ui.horizontal_wrapped(|ui| {
                for (_, tab_id, tab_label) in &ordered_tabs {
                    let selected = *tab_id == selected_id;
                    if ui.selectable_label(selected, *tab_label).clicked() && !selected {
                        state.selected_model_id.clone_from(tab_id);
                        state.pending_delete = false;
                        state.logs_copied_at = None;
                    }
                }
            });
            ui.separator();

            let requires_onnxsim =
                catalog_entry.is_some_and(|e| e.requires_onnxsim) || is_rvm || is_custom;

            if let Some(entry) = catalog_entry {
                let mb = entry.expected_size_bytes / 1_000_000;

                ui.add(
                    egui::Label::new(egui::RichText::new(entry.display_name).strong().size(15.0))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.add_space(theme::spacing::XS);

                egui::Grid::new("greencam.model_manager_grid")
                    .num_columns(2)
                    .spacing([theme::spacing::LG, theme::spacing::XS])
                    .show(ui, |ui| {
                        ui.weak(strings.get(StrKey::ModelModalLicenseLabel));
                        ui.label(entry.license);
                        ui.end_row();

                        ui.weak(strings.get(StrKey::ModelModalInputLabel));
                        ui.monospace(format!("{}×{}", entry.input_width, entry.input_height));
                        ui.end_row();

                        ui.weak(strings.get(StrKey::ModelModalSizeLabel));
                        ui.label(format!("~{mb} MB"));
                        ui.end_row();

                        ui.weak(strings.get(StrKey::ModelModalOptimizeLabel));
                        let opt_key = if entry.requires_onnxsim {
                            StrKey::ModelModalOptimizeOnnxsim
                        } else {
                            StrKey::ModelModalOptimizeNone
                        };
                        ui.add(
                            egui::Label::new(strings.get(opt_key))
                                .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        ui.end_row();

                        ui.weak(strings.get(StrKey::ModelModalStatusLabel));
                        model_status_badge(ui, strings, &dl_state, active);
                        ui.end_row();
                    });

                if let Some(license_notice) = entry.license_notice {
                    ui.add_space(theme::spacing::XS);
                    ui.add(
                        egui::Label::new(egui::RichText::new(license_notice).weak())
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
                if let Some(license_url) = entry.license_url {
                    ui.hyperlink_to("View DINOv3 License (LICENSE.md)", license_url);
                }

                if entry.requires_dgpu
                    && (vm.cpu_ep_clamped || !vm.ai_telemetry.gpu_provider_available)
                {
                    ui.add_space(theme::spacing::XS);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(strings.get(StrKey::ModelSuitabilityDgpuWarning))
                                .color(theme::STATE_WARN_TEXT),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                } else if matches!(entry.tier, ModelTier::Balanced | ModelTier::BalancedFast)
                    && vm.cpu_ep_clamped
                {
                    ui.add_space(theme::spacing::XS);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(
                                strings.get(StrKey::ModelSuitabilityBalancedWarning),
                            )
                            .color(theme::STATE_WARN_TEXT),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
            } else if is_rvm {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(strings.get(StrKey::RvmCardTitle))
                            .strong()
                            .size(15.0),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.add_space(theme::spacing::XS);

                egui::Grid::new("greencam.model_manager_grid")
                    .num_columns(2)
                    .spacing([theme::spacing::LG, theme::spacing::XS])
                    .show(ui, |ui| {
                        ui.weak(strings.get(StrKey::ModelModalLicenseLabel));
                        ui.label(RVM_GUIDED_DESCRIPTOR.license);
                        ui.end_row();

                        ui.weak(strings.get(StrKey::ModelModalInputLabel));
                        ui.monospace(strings.get(StrKey::ModelModalRvmInputResolutions));
                        ui.end_row();

                        ui.weak(strings.get(StrKey::ModelModalOptimizeLabel));
                        ui.add(
                            egui::Label::new(strings.get(StrKey::ModelModalOptimizeAutoImport))
                                .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        ui.end_row();

                        ui.weak(strings.get(StrKey::ModelModalStatusLabel));
                        model_status_badge(ui, strings, &dl_state, active);
                        ui.end_row();
                    });
                ui.add_space(theme::spacing::XS);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(strings.get(StrKey::RvmAttribution)).weak(),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.add(
                    egui::Label::new(strings.get(StrKey::RvmLicenseNotice))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(strings.get(StrKey::RvmRecommendedFiles)).weak(),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                if let Some(path) = local_path {
                    let fname = path
                        .file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                    ui.monospace(fname);
                }
            } else {
                egui::Grid::new("greencam.model_manager_grid")
                    .num_columns(2)
                    .spacing([theme::spacing::LG, theme::spacing::XS])
                    .show(ui, |ui| {
                        ui.weak(strings.get(StrKey::ModelModalLicenseLabel));
                        ui.label(strings.get(StrKey::ModelModalCustomLicense));
                        ui.end_row();

                        ui.weak(strings.get(StrKey::ModelModalOptimizeLabel));
                        ui.add(
                            egui::Label::new(strings.get(StrKey::ModelModalOptimizeAutoImport))
                                .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        ui.end_row();

                        ui.weak(strings.get(StrKey::ModelModalStatusLabel));
                        model_status_badge(ui, strings, &dl_state, active);
                        ui.end_row();
                    });
                ui.add_space(theme::spacing::XS);
                if let Some(path) = local_path {
                    let fname = path
                        .file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                    ui.monospace(fname);
                    let is_ckpt = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                        e.eq_ignore_ascii_case("pth") || e.eq_ignore_ascii_case("safetensors")
                    });
                    let is_ben3_onnx = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("onnx"))
                        && path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .is_some_and(|s| s.to_ascii_lowercase().contains("ben3"));
                    if is_ckpt || is_ben3_onnx {
                        ui.add_space(theme::spacing::XS);
                        egui::Grid::new("greencam.model_manager_export_opts")
                            .num_columns(2)
                            .spacing([theme::spacing::LG, theme::spacing::XS])
                            .show(ui, |ui| {
                                ui.weak("Export resolution");
                                ui.horizontal(|ui| {
                                    for side_opt in [384u32, 512, 1024] {
                                        let label = format!("{side_opt}×{side_opt}");
                                        ui.selectable_value(
                                            &mut state.export_side,
                                            side_opt,
                                            label,
                                        );
                                    }
                                });
                                ui.end_row();

                                if is_ckpt {
                                    ui.weak("Export precision");
                                    ui.horizontal(|ui| {
                                        ui.selectable_value(
                                            &mut state.export_fp16,
                                            true,
                                            "FP16 (mixed, fast)",
                                        );
                                        ui.selectable_value(
                                            &mut state.export_fp16,
                                            false,
                                            "FP32 (full precision)",
                                        );
                                    });
                                    ui.end_row();
                                }
                            });
                    }
                } else {
                    ui.weak(strings.get(StrKey::CustomOnnxNone));
                }
            }

            if let Some(err) = ctrl.model_error() {
                ui.add_space(theme::spacing::XS);
                ui.add(
                    egui::Label::new(egui::RichText::new(err).color(theme::STATE_ERROR_TEXT))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
                if super::is_dependency_error(err) && super::install_deps_button(ui, strings) {
                    out.intent(crate::frontend::egui::panels::PanelIntent::LaunchVcamSetupHelper);
                }
            }

            if requires_onnxsim {
                ui.add_space(theme::spacing::XS);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(strings.get(StrKey::ModelModalHeavyConvertWarning))
                            .color(theme::STATE_WARN_TEXT),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            }

            match &dl_state {
                ModelDownloadState::Downloading {
                    downloaded_bytes,
                    total_bytes,
                } => {
                    ui.add_space(theme::spacing::SM);
                    let raw_frac = if *total_bytes > 0 {
                        (*downloaded_bytes as f32 / *total_bytes as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let cap = if requires_onnxsim { 0.60 } else { 0.95 };
                    let dl_mb = *downloaded_bytes as f64 / (1024.0 * 1024.0);
                    let text = if *total_bytes > 0 {
                        let total_mb = *total_bytes as f64 / (1024.0 * 1024.0);
                        let pct = (raw_frac * 100.0).round() as u32;
                        format!("Downloading… {dl_mb:.1} / {total_mb:.1} MB ({pct}%)")
                    } else {
                        format!("Downloading… {dl_mb:.1} MB")
                    };
                    ui.add(
                        egui::ProgressBar::new(raw_frac * cap)
                            .text(text)
                            .animate(true),
                    );
                }
                ModelDownloadState::Verifying => {
                    ui.add_space(theme::spacing::SM);
                    ui.add(
                        egui::ProgressBar::new(0.62)
                            .text(strings.get(StrKey::ModelStateVerifying))
                            .animate(true),
                    );
                }
                ModelDownloadState::Converting { percent, stage } => {
                    ui.add_space(theme::spacing::SM);
                    let base = if catalog_entry.is_some() { 0.65 } else { 0.0 };
                    let span = if catalog_entry.is_some() { 0.34 } else { 0.98 };
                    let progress = base + span * (f32::from(*percent) / 100.0);
                    let text = if stage.is_empty() {
                        strings.get(StrKey::ModelStateConverting)
                    } else {
                        stage.as_str()
                    };
                    ui.add(egui::ProgressBar::new(progress).text(text).animate(true));
                }
                ModelDownloadState::Installed if !logs.is_empty() => {
                    ui.add_space(theme::spacing::SM);
                    let text = if active {
                        strings.get(StrKey::ModelStateActive)
                    } else {
                        strings.get(StrKey::SetupModalReady)
                    };
                    ui.add(egui::ProgressBar::new(1.0).text(text));
                }
                _ => {}
            }

            if !logs.is_empty() {
                let log_text = logs.join("\n");
                let now = ui.ctx().input(|i| i.time);
                let copied_feedback = if let Some(at) = state.logs_copied_at {
                    let remaining = 2.0 - (now - at);
                    if remaining > 0.0 {
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_secs_f64(remaining));
                        true
                    } else {
                        state.logs_copied_at = None;
                        false
                    }
                } else {
                    false
                };

                ui.add_space(theme::spacing::XS);
                ui.horizontal(|ui| {
                    ui.weak(strings.get(StrKey::ModelModalLogsLabel));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let copy_label = strings.get(if copied_feedback {
                            StrKey::FeedbackCopied
                        } else {
                            StrKey::ActionCopy
                        });
                        if ui
                            .small_button(copy_label)
                            .on_hover_text(strings.get(StrKey::ActionCopy))
                            .clicked()
                        {
                            ui.ctx().copy_text(log_text.clone());
                            state.logs_copied_at = Some(now);
                        }
                    });
                });
                egui::Frame::default()
                    .fill(theme::BG_CHROME)
                    .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
                    .inner_margin(theme::spacing::SM)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("greencam.model_manager_logs")
                            .max_height(180.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                // Single read-only multiline TextEdit enables cross-line drag
                                // selection, Ctrl+A / Ctrl+C, and ScrollArea auto-scrolling.
                                let mut view_text = log_text.as_str();
                                ui.add(
                                    egui::TextEdit::multiline(&mut view_text)
                                        .id_salt("greencam.model_manager_logs_text")
                                        .font(theme::mono_font())
                                        .text_color(theme::TEXT_SECONDARY)
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(1)
                                        .frame(egui::Frame::NONE)
                                        .margin(egui::Margin::ZERO)
                                        .interactive(true),
                                );
                            });
                    });
            }

            if let ModelDownloadState::Failed(err) = &dl_state {
                ui.add_space(theme::spacing::SM);
                ui.add(
                    egui::Label::new(egui::RichText::new(err).color(theme::STATE_ERROR_TEXT))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
                if super::is_dependency_error(err) && super::install_deps_button(ui, strings) {
                    out.intent(crate::frontend::egui::panels::PanelIntent::LaunchVcamSetupHelper);
                }
            }

            ui.add_space(theme::spacing::MD);
            ui.horizontal_wrapped(|ui| {
                let busy = matches!(
                    dl_state,
                    ModelDownloadState::Downloading { .. }
                        | ModelDownloadState::Verifying
                        | ModelDownloadState::Converting { .. }
                );
                if busy {
                    if ui.button(strings.get(StrKey::ModelActionCancel)).clicked() {
                        out.command(UiCommand::CancelModelDownload(selected_id.clone()));
                    }
                } else if let Some(entry) = catalog_entry {
                    match &dl_state {
                        ModelDownloadState::NotInstalled | ModelDownloadState::Failed(_) => {
                            let key = if entry.requires_onnxsim {
                                StrKey::ModelModalDownloadAndOptimize
                            } else {
                                StrKey::ModelActionDownload
                            };
                            if ui.button(strings.get(key)).clicked() {
                                out.command(UiCommand::DownloadModel(entry.id.to_owned()));
                            }
                        }
                        ModelDownloadState::Installed => {
                            if active {
                                if ui.button(strings.get(StrKey::ModelActionDisable)).clicked() {
                                    out.command(UiCommand::SelectModel(String::new()));
                                }
                            } else if ui.button(strings.get(StrKey::ModelActionUse)).clicked() {
                                out.command(UiCommand::SelectModel(entry.id.to_owned()));
                            }
                            if state.pending_delete {
                                if ui.button(strings.get(StrKey::ModelActionConfirm)).clicked() {
                                    out.command(UiCommand::DeleteModel(entry.id.to_owned()));
                                    state.pending_delete = false;
                                }
                                if ui.button(strings.get(StrKey::ModelActionCancel)).clicked() {
                                    state.pending_delete = false;
                                }
                            } else if ui.button(strings.get(StrKey::ModelActionDelete)).clicked() {
                                state.pending_delete = true;
                            }
                        }
                        _ => {}
                    }
                } else {
                    // RVM (GPL-3.0, strictly ZERO download button) or Custom .onnx.
                    let picker_target = if is_rvm {
                        ModelPickerTarget::Rvm
                    } else {
                        ModelPickerTarget::CustomOnnx
                    };
                    if is_rvm && ui.button(strings.get(StrKey::RvmGoToDownload)).clicked() {
                        out.command(UiCommand::OpenExternalUrl(
                            RVM_GUIDED_DESCRIPTOR.releases_url.to_owned(),
                        ));
                    }
                    let import_key = if local_path.is_some() {
                        StrKey::RvmChangeFile
                    } else if is_rvm {
                        StrKey::RvmImportOnnx
                    } else {
                        StrKey::CustomOnnxBrowse
                    };
                    if ui.button(strings.get(import_key)).clicked() {
                        out.command(UiCommand::RequestModelFilePick(picker_target));
                    }
                    if local_path.is_some()
                        && ui.button(strings.get(StrKey::ModelActionConvert)).clicked()
                    {
                        let is_custom_ckpt = is_custom
                            && local_path
                                .and_then(|p| p.extension())
                                .and_then(|e| e.to_str())
                                .is_some_and(|e| {
                                    e.eq_ignore_ascii_case("pth")
                                        || e.eq_ignore_ascii_case("safetensors")
                                });
                        if is_custom_ckpt {
                            out.command(UiCommand::ConvertCustom {
                                input_side: state.export_side,
                                export_fp16: state.export_fp16,
                            });
                        } else {
                            out.command(UiCommand::ConvertModel(selected_id.clone()));
                        }
                    }
                    if installed {
                        if active {
                            if ui.button(strings.get(StrKey::ModelActionDisable)).clicked() {
                                out.command(UiCommand::SelectModel(String::new()));
                            }
                        } else if ui.button(strings.get(StrKey::ModelActionUse)).clicked() {
                            out.command(UiCommand::SelectModel(selected_id.clone()));
                        }
                        if state.pending_delete {
                            if ui.button(strings.get(StrKey::ModelActionConfirm)).clicked() {
                                out.command(UiCommand::DeleteModel(selected_id.clone()));
                                state.pending_delete = false;
                            }
                            if ui.button(strings.get(StrKey::ModelActionCancel)).clicked() {
                                state.pending_delete = false;
                            }
                        } else if ui.button(strings.get(StrKey::ModelActionDelete)).clicked() {
                            state.pending_delete = true;
                        }
                    }
                }

                if ui.button(strings.get(StrKey::ModelModalClose)).clicked() {
                    out.intent(crate::frontend::egui::panels::PanelIntent::CloseModelManager);
                }
            });
        });

    if modal.should_close() && !escape_clears_delete {
        out.intent(crate::frontend::egui::panels::PanelIntent::CloseModelManager);
    }
}

fn model_status_badge(
    ui: &mut egui::Ui,
    strings: &StringTable,
    state: &ModelDownloadState,
    active: bool,
) {
    match state {
        ModelDownloadState::Installed if active => {
            ui.colored_label(
                theme::ACCENT_SIGNAL_TEXT,
                strings.get(StrKey::ModelStateActive),
            );
        }
        ModelDownloadState::Installed => {
            ui.colored_label(theme::ACCENT_SIGNAL_TEXT, "Installed");
        }
        ModelDownloadState::NotInstalled => {
            ui.colored_label(theme::TEXT_MUTED, "Not Installed");
        }
        ModelDownloadState::Downloading {
            downloaded_bytes,
            total_bytes,
        } => {
            let pct = if *total_bytes > 0 {
                ((*downloaded_bytes as f32 / *total_bytes as f32).clamp(0.0, 1.0) * 100.0).round()
                    as u32
            } else {
                0
            };
            ui.colored_label(theme::STATE_INFO_TEXT, format!("Downloading ({pct}%)"));
        }
        ModelDownloadState::Verifying => {
            ui.colored_label(
                theme::STATE_INFO_TEXT,
                strings.get(StrKey::ModelStateVerifying),
            );
        }
        ModelDownloadState::Converting { .. } => {
            ui.colored_label(
                theme::STATE_INFO_TEXT,
                strings.get(StrKey::ModelStateConverting),
            );
        }
        ModelDownloadState::Failed(_) => {
            ui.colored_label(theme::STATE_ERROR_TEXT, "Failed");
        }
    }
}

use std::collections::{BTreeSet, HashMap};

use crate::app::command::PluginManagerTab;
use crate::app::port::{
    InstalledPluginSummaryView, PluginInstallPhase, PluginManagerView, PluginUpdateView,
    RepoPluginCandidateView,
};
use greencam_gpu::limits::GpuLimits;
use greencam_gpu::texture::{decode_asset, AssetSource};
use greencam_plugin::catalog::github_direct::parse_public_github_url;
use greencam_plugin::catalog::{PluginIconRef, PluginListing, PluginSource, VerificationBadge};
use greencam_plugin::manifest::{PluginManifest, MAX_ICON_BYTES};
use greencam_plugin::state::PluginTier;

/// Stable modal id for the 3-tab `Plugin Manager` window.
#[must_use]
pub fn plugin_manager_modal_id() -> egui::Id {
    egui::Id::new("greencam.plugin_manager_modal")
}

fn pm_seen_id() -> egui::Id {
    plugin_manager_modal_id().with("seen")
}

fn pm_trigger_focus_id() -> egui::Id {
    plugin_manager_modal_id().with("trigger_focus")
}

fn pm_url_field_id() -> egui::Id {
    plugin_manager_modal_id().with("url_field")
}

fn pm_search_field_id() -> egui::Id {
    plugin_manager_modal_id().with("search_field")
}

fn pm_marketplace_cta_id() -> egui::Id {
    plugin_manager_modal_id().with("marketplace_cta")
}

fn pm_risk_checkbox_id() -> egui::Id {
    plugin_manager_modal_id().with("risk_ack_checkbox")
}

fn pm_uninstall_cancel_id() -> egui::Id {
    plugin_manager_modal_id().with("uninstall_cancel")
}

fn pm_tab_id(tab: PluginManagerTab) -> egui::Id {
    match tab {
        PluginManagerTab::Marketplace => plugin_manager_modal_id().with("tab_marketplace"),
        PluginManagerTab::GitHub => plugin_manager_modal_id().with("tab_github"),
        PluginManagerTab::Installed => plugin_manager_modal_id().with("tab_installed"),
    }
}

/// Reason why the pasted GitHub URL failed client-side validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidUrlKind {
    ReleaseOrTag,
    Generic,
}

/// Pending pre-download unverified-plugin warning target (State B).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingRiskAck {
    pub normalized_url: String,
    pub target_subpath: Option<String>,
}

/// Unread background-job status badge rendered on the `GitHub` tab.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GitHubUnreadBadge {
    #[default]
    None,
    Success,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PluginModalFocus {
    ActiveTabPrimary,
    RiskCheckbox,
    UninstallCancel,
}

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

/// Persistent UI state for the 3-tab `Plugin Manager` modal (`ui-ux.md` §§2–6).
pub struct PluginManagerModalState {
    pub open: bool,
    pub active_tab: PluginManagerTab,
    pub url_input: String,
    pub invalid_url: Option<InvalidUrlKind>,
    pub risk_ack: Option<PendingRiskAck>,
    pub risk_ack_checked: bool,
    pub selected_repo_job_id: Option<u64>,
    pub selected_repo_ids: BTreeSet<String>,
    pub search_query: String,
    pub pending_uninstall_id: Option<String>,
    pub expanded_details: BTreeSet<String>,
    pub logs_expanded: bool,
    pub unread_github: GitHubUnreadBadge,
    pub cancelled_notice: bool,
    pub dismissed_phase_revision: Option<u64>,
    last_seen_revision: u64,
    last_announced_phase: u8,
    was_update_checking: bool,
    pending_announcement: Option<(String, bool)>,
    focus_request: Option<PluginModalFocus>,
    icon_cache: HashMap<String, CachedPluginIcon>,
}

impl std::fmt::Debug for PluginManagerModalState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginManagerModalState")
            .field("open", &self.open)
            .field("active_tab", &self.active_tab)
            .field("url_input", &self.url_input)
            .field("invalid_url", &self.invalid_url)
            .field("risk_ack", &self.risk_ack)
            .field("risk_ack_checked", &self.risk_ack_checked)
            .field("selected_repo_job_id", &self.selected_repo_job_id)
            .field("selected_repo_ids", &self.selected_repo_ids)
            .field("search_query", &self.search_query)
            .field("pending_uninstall_id", &self.pending_uninstall_id)
            .field("unread_github", &self.unread_github)
            .field("cancelled_notice", &self.cancelled_notice)
            .field("icon_cache_len", &self.icon_cache.len())
            .finish()
    }
}

impl Default for PluginManagerModalState {
    fn default() -> Self {
        Self {
            open: false,
            active_tab: PluginManagerTab::Marketplace,
            url_input: String::new(),
            invalid_url: None,
            risk_ack: None,
            risk_ack_checked: false,
            selected_repo_job_id: None,
            selected_repo_ids: BTreeSet::new(),
            search_query: String::new(),
            pending_uninstall_id: None,
            expanded_details: BTreeSet::new(),
            logs_expanded: false,
            unread_github: GitHubUnreadBadge::None,
            cancelled_notice: false,
            dismissed_phase_revision: None,
            last_seen_revision: 0,
            last_announced_phase: 0,
            was_update_checking: false,
            pending_announcement: None,
            focus_request: None,
            icon_cache: HashMap::new(),
        }
    }
}

impl PluginManagerModalState {
    /// Opens the modal on `tab` (defaults to [`PluginManagerTab::Marketplace`]).
    pub fn open_on(&mut self, tab: Option<PluginManagerTab>) {
        let next_tab = tab.unwrap_or(PluginManagerTab::Marketplace);
        if self.active_tab != next_tab {
            self.switch_tab(next_tab);
        } else if next_tab == PluginManagerTab::GitHub {
            self.unread_github = GitHubUnreadBadge::None;
        }
        self.pending_uninstall_id = None;
        self.focus_request = Some(PluginModalFocus::ActiveTabPrimary);
        self.open = true;
    }

    /// Closes the modal without cancelling any in-flight background job.
    pub fn close(&mut self) {
        self.open = false;
        self.pending_uninstall_id = None;
    }

    /// Switches active tab; leaving `GitHub` clears any armed risk gate so a
    /// stale warning can never remain checked across tab switches.
    pub fn switch_tab(&mut self, tab: PluginManagerTab) {
        if self.active_tab == PluginManagerTab::GitHub && tab != PluginManagerTab::GitHub {
            self.clear_risk_ack();
        }
        if tab == PluginManagerTab::GitHub {
            self.unread_github = GitHubUnreadBadge::None;
        }
        self.active_tab = tab;
        self.pending_uninstall_id = None;
        self.focus_request = Some(PluginModalFocus::ActiveTabPrimary);
    }

    /// Clears the pre-download unverified-plugin risk gate.
    pub fn clear_risk_ack(&mut self) {
        self.risk_ack = None;
        self.risk_ack_checked = false;
    }

    /// Handles an edit to `url_input`, immediately invalidating any armed risk
    /// acknowledgment (prevents swapping Repo A for Repo B after ticking).
    pub fn on_url_edited(&mut self, view_revision: u64, phase: &PluginInstallPhase) {
        self.clear_risk_ack();
        self.invalid_url = None;
        self.cancelled_notice = false;
        if matches!(
            phase,
            PluginInstallPhase::Installed { .. } | PluginInstallPhase::Failed { .. }
        ) {
            self.dismissed_phase_revision = Some(view_revision);
        }
    }

    /// Validates `url_input` and either opens State B (`risk_ack`) or records
    /// an inline [`InvalidUrlKind`]. Never performs network I/O.
    pub fn try_arm_risk_ack(&mut self, target_subpath: Option<String>) -> bool {
        let trimmed = self.url_input.trim();
        if trimmed.is_empty() {
            self.invalid_url = Some(InvalidUrlKind::Generic);
            self.clear_risk_ack();
            return false;
        }
        match parse_public_github_url(trimmed) {
            Ok(parsed) => {
                self.invalid_url = None;
                self.cancelled_notice = false;
                self.risk_ack = Some(PendingRiskAck {
                    normalized_url: parsed.homepage_url,
                    target_subpath,
                });
                self.risk_ack_checked = false;
                self.focus_request = Some(PluginModalFocus::RiskCheckbox);
                true
            }
            Err(err) => {
                let is_release =
                    trimmed.contains("/releases/") || err.to_string().contains("release/tag");
                self.invalid_url = Some(if is_release {
                    InvalidUrlKind::ReleaseOrTag
                } else {
                    InvalidUrlKind::Generic
                });
                self.clear_risk_ack();
                false
            }
        }
    }

    /// Drains any pending AccessKit live-region announcement `(text, assertive)`.
    pub fn take_announcement(&mut self) -> Option<(String, bool)> {
        self.pending_announcement.take()
    }

    /// Number of cached icon textures currently held in memory.
    #[cfg(test)]
    pub(crate) fn cached_icon_count(&self) -> usize {
        self.icon_cache.len()
    }

    /// Synchronizes unread badges, multi-plugin candidate defaults, icon cache
    /// eviction, and AccessKit transition announcements even while closed.
    pub fn sync_view(
        &mut self,
        ctx: &egui::Context,
        view: &PluginManagerView,
        strings: &StringTable,
    ) {
        let _ = ctx;
        // Evict cached icons for uninstalled or upgraded plugins.
        self.icon_cache.retain(|id, entry| {
            view.installed_listings
                .iter()
                .any(|listing| &listing.id == id && icon_cache_key(listing) == entry.cache_key)
        });

        let phase_tag = phase_discriminant(&view.install_phase);
        let revision_changed = view.revision != self.last_seen_revision;
        let phase_changed = phase_tag != self.last_announced_phase || revision_changed;

        if phase_changed {
            match &view.install_phase {
                PluginInstallPhase::SelectingPlugins {
                    job_id, candidates, ..
                } => {
                    if self.selected_repo_job_id != Some(*job_id) {
                        self.selected_repo_job_id = Some(*job_id);
                        self.selected_repo_ids.clear();
                        for c in candidates {
                            if c.result.is_ok() {
                                self.selected_repo_ids.insert(c.id.clone());
                            }
                        }
                        self.pending_announcement = Some((
                            strings.plugin_a11y_found_candidates(candidates.len()),
                            false,
                        ));
                    }
                    self.dismissed_phase_revision = None;
                }
                PluginInstallPhase::Installed { items } => {
                    if !self.open || self.active_tab != PluginManagerTab::GitHub {
                        self.unread_github = GitHubUnreadBadge::Success;
                    }
                    if items.len() == 1 {
                        self.pending_announcement = Some((
                            strings.plugin_a11y_installed_single(&items[0].listing.name),
                            false,
                        ));
                    } else if items.len() > 1 {
                        self.pending_announcement =
                            Some((strings.plugin_a11y_installed_batch(items.len()), false));
                    }
                    self.selected_repo_job_id = None;
                    self.selected_repo_ids.clear();
                    if revision_changed {
                        self.dismissed_phase_revision = None;
                    }
                }
                PluginInstallPhase::Failed { error } => {
                    if !self.open || self.active_tab != PluginManagerTab::GitHub {
                        self.unread_github = GitHubUnreadBadge::Error;
                    }
                    self.pending_announcement = Some((error.clone(), true));
                    self.selected_repo_job_id = None;
                    self.selected_repo_ids.clear();
                    if revision_changed {
                        self.dismissed_phase_revision = None;
                    }
                }
                PluginInstallPhase::Cancelled => {
                    self.cancelled_notice = true;
                    self.pending_announcement =
                        Some((strings.get(StrKey::PluginCancelledNotice).to_owned(), false));
                    self.selected_repo_job_id = None;
                    self.selected_repo_ids.clear();
                }
                PluginInstallPhase::Downloading { .. }
                | PluginInstallPhase::Validating { .. }
                | PluginInstallPhase::Installing { .. } => {
                    self.cancelled_notice = false;
                    self.dismissed_phase_revision = None;
                }
                PluginInstallPhase::Idle => {
                    self.selected_repo_job_id = None;
                    self.selected_repo_ids.clear();
                }
            }
            self.last_seen_revision = view.revision;
            self.last_announced_phase = phase_tag;
        }

        let checking_now = view.update_check_in_flight.is_some();
        if self.was_update_checking && !checking_now {
            let updates = view
                .update_states
                .values()
                .filter(|s| matches!(s, PluginUpdateView::UpdateAvailable { .. }))
                .count();
            let text = if updates > 0 {
                strings.plugin_a11y_updates_available(updates)
            } else {
                strings.plugin_a11y_all_up_to_date().to_owned()
            };
            self.pending_announcement = Some((text, false));
        }
        self.was_update_checking = checking_now;
    }

    fn resolve_icon_texture(
        &mut self,
        ctx: &egui::Context,
        listing: &PluginListing,
    ) -> Option<egui::TextureHandle> {
        resolve_plugin_icon(&mut self.icon_cache, ctx, listing)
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

fn phase_discriminant(phase: &PluginInstallPhase) -> u8 {
    match phase {
        PluginInstallPhase::Idle => 0,
        PluginInstallPhase::Downloading { .. } => 1,
        PluginInstallPhase::Validating { .. } => 2,
        PluginInstallPhase::SelectingPlugins { .. } => 3,
        PluginInstallPhase::Installing { .. } => 4,
        PluginInstallPhase::Installed { .. } => 5,
        PluginInstallPhase::Cancelled => 6,
        PluginInstallPhase::Failed { .. } => 7,
    }
}

fn icon_cache_key(listing: &PluginListing) -> String {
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

fn paint_plugin_icon_or_monogram(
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

fn truncate_description(desc: &str, max_chars: usize) -> String {
    let mut chars = desc.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let trimmed = collected.trim_end();
        format!("{trimmed}…")
    } else {
        collected
    }
}

fn short_branch_name(resolved_ref: &str) -> &str {
    resolved_ref
        .strip_prefix("refs/heads/")
        .unwrap_or(resolved_ref)
}

fn is_install_busy(phase: &PluginInstallPhase) -> bool {
    matches!(
        phase,
        PluginInstallPhase::Downloading { .. }
            | PluginInstallPhase::Validating { .. }
            | PluginInstallPhase::SelectingPlugins { .. }
            | PluginInstallPhase::Installing { .. }
    )
}

fn fallback_listing_from_manifest(
    manifest: &PluginManifest,
    bundled_ids: &[String],
) -> PluginListing {
    let bundled = manifest.trusted || bundled_ids.iter().any(|id| id == &manifest.id);
    let name = manifest
        .name
        .clone()
        .unwrap_or_else(|| crate::frontend::egui::panels::layer_stack::humanize(&manifest.id));
    let publisher = manifest.publisher.clone().unwrap_or_default();
    let description = manifest.description.clone().unwrap_or_default();
    let tier = if manifest.wasm.is_some() {
        PluginTier::Tier2Wasm
    } else {
        PluginTier::Tier1Declarative
    };
    PluginListing {
        id: manifest.id.clone(),
        name,
        publisher,
        version: manifest.version.clone(),
        released_at: manifest.released_at.clone(),
        description,
        icon: None,
        homepage_url: manifest.homepage.clone(),
        source: PluginSource::LocalPath {
            path: std::path::PathBuf::new(),
        },
        requires: manifest.requires.clone(),
        tier,
        verification: if bundled {
            VerificationBadge::Bundled
        } else {
            VerificationBadge::UnverifiedCommunity
        },
        sha256_prefix: None,
    }
}

fn effective_installed_listings(
    view: &PluginManagerView,
    manifests: &[PluginManifest],
) -> Vec<PluginListing> {
    let mut items = view.installed_listings.clone();
    for manifest in manifests {
        if !items.iter().any(|l| l.id == manifest.id) {
            items.push(fallback_listing_from_manifest(manifest, &view.bundled_ids));
        }
    }
    items
}

fn left_accent_card(
    ui: &mut egui::Ui,
    accent: egui::Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let frame_resp = egui::Frame::new()
        .fill(theme::BG_SURFACE)
        .stroke(egui::Stroke::new(1.0, theme::BORDER_STRONG))
        .corner_radius(4.0)
        .inner_margin(egui::Margin {
            left: (theme::spacing::MD + 2.0) as i8,
            right: theme::spacing::MD as i8,
            top: theme::spacing::SM as i8,
            bottom: theme::spacing::SM as i8,
        })
        .show(ui, add_contents);
    let r = frame_resp.response.rect;
    let bar = egui::Rect::from_min_max(r.min, egui::pos2(r.min.x + 2.0, r.max.y));
    ui.painter().rect_filled(bar, 0.0, accent);
}

fn icon_badge_pill(
    ui: &mut egui::Ui,
    icon: Option<theme::Icon>,
    text: &str,
    color: egui::Color32,
    tooltip: Option<&str>,
) {
    let resp = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            if let Some(ic) = icon {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                theme::paint_icon(&ui.painter_at(rect), rect, ic, color);
            }
            ui.label(
                egui::RichText::new(text)
                    .font(theme::caption_font())
                    .color(color),
            )
        })
        .response;
    if let Some(tip) = tooltip {
        let _ = resp.on_hover_text(tip);
    }
}

fn icon_link_button(
    ui: &mut egui::Ui,
    label: &str,
    icon: theme::Icon,
    color: egui::Color32,
) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        let btn = ui.small_button(label);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
        theme::paint_icon(&ui.painter_at(rect), rect, icon, color);
        btn
    })
    .inner
}

/// Renders the 3-tab `Plugin Manager` popup modal (`ui-ux.md` §§2–6):
/// `Marketplace` (default, Coming Soon) -> `GitHub` (URL installer, risk gate,
/// State C2 multi-plugin selector, State D summary) -> `Installed` (detailed
/// cards, search, update checks, inline two-step hot-uninstall).
pub fn plugin_manager_modal(
    ui: &mut egui::Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    manifests: &[PluginManifest],
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    let ctx = ui.ctx().clone();
    if !state.open {
        ctx.data_mut(|d| d.remove_temp::<bool>(pm_seen_id()));
        if let Some(trigger) = ctx.data(|d| d.get_temp::<egui::Id>(pm_trigger_focus_id())) {
            ctx.data_mut(|d| d.remove::<egui::Id>(pm_trigger_focus_id()));
            ctx.memory_mut(|m| m.request_focus(trigger));
        }
        return;
    }

    state.sync_view(&ctx, &vm.plugin_manager, strings);

    let first_frame = !ctx
        .data(|d| d.get_temp::<bool>(pm_seen_id()))
        .unwrap_or(false);
    ctx.data_mut(|d| d.insert_temp(pm_seen_id(), true));

    if first_frame
        && ctx
            .data(|d| d.get_temp::<egui::Id>(pm_trigger_focus_id()))
            .is_none()
    {
        if let Some(focus) = ctx.memory(|m| m.focused()) {
            ctx.data_mut(|d| d.insert_temp(pm_trigger_focus_id(), focus));
        }
        state.focus_request = Some(PluginModalFocus::ActiveTabPrimary);
    }

    let screen = ctx.input(|i| i.content_rect());
    let viewport_w = screen.width().max(320.0);
    let viewport_h = screen.height().max(240.0);
    let target_w = (viewport_w - 32.0).clamp(320.0, 680.0);
    let min_w = target_w.min(560.0);
    let max_body_h = (viewport_h - 190.0).clamp(160.0, 400.0);
    let compact = target_w < 520.0;
    let icon_size = if compact { 32.0 } else { 40.0 };

    // Escape precedence (`ui-ux.md` §6): inline uninstall -> AwaitingRiskAck ->
    // SelectingPlugins (discards .staging/) -> close modal (keeps jobs alive).
    let mut close_requested = false;
    let escape_pressed = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let mut escape_handled_inner = false;
    if escape_pressed {
        if state.pending_uninstall_id.is_some() {
            state.pending_uninstall_id = None;
            escape_handled_inner = true;
        } else if state.risk_ack.is_some() {
            state.clear_risk_ack();
            escape_handled_inner = true;
        } else if state.active_tab == PluginManagerTab::GitHub {
            if let PluginInstallPhase::SelectingPlugins { job_id, .. } =
                &vm.plugin_manager.install_phase
            {
                out.command(UiCommand::DiscardRepoPluginSelection { job_id: *job_id });
                state.selected_repo_job_id = None;
                state.selected_repo_ids.clear();
                escape_handled_inner = true;
            } else {
                close_requested = true;
            }
        } else {
            close_requested = true;
        }
    }

    let listings = effective_installed_listings(&vm.plugin_manager, manifests);
    let installed_count = listings.len();

    let modal = egui::Modal::new(plugin_manager_modal_id())
        .frame(
            egui::Frame::popup(ui.style())
                .fill(theme::BG_SURFACE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER_STRONG))
                .inner_margin(theme::spacing::LG),
        )
        .backdrop_color(BACKDROP)
        .show(&ctx, |ui| {
            ui.set_min_width(min_w);
            ui.set_max_width(target_w);

            // Header row: Title + Close [×]
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.heading(
                        egui::RichText::new(strings.get(StrKey::PluginModalTitle))
                            .font(theme::title_font())
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.label(
                        egui::RichText::new(strings.get(StrKey::PluginModalSubtitle))
                            .font(theme::caption_font())
                            .color(theme::TEXT_SECONDARY),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    let close_label = strings.get(StrKey::A11yClose);
                    if theme::icon_button(
                        ui,
                        theme::Icon::Cross,
                        theme::TEXT_SECONDARY,
                        close_label,
                        close_label,
                    )
                    .clicked()
                    {
                        close_requested = true;
                    }
                });
            });
            ui.add_space(theme::spacing::SM);

            // Fixed 3-tab bar: Marketplace -> GitHub -> Installed (N)
            pm_tab_bar(ui, strings, &vm.plugin_manager, installed_count, state);
            ui.separator();

            // Persistent status strip above body when a GitHub job is active or
            // unread while viewing another tab.
            if state.active_tab != PluginManagerTab::GitHub {
                pm_background_status_strip(ui, strings, &vm.plugin_manager, state);
            }

            // Scrollable middle tab body.
            egui::ScrollArea::vertical()
                .id_salt("greencam.plugin_manager_body")
                .max_height(max_body_h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    match state.active_tab {
                        PluginManagerTab::Marketplace => {
                            pm_marketplace_tab(ui, strings, installed_count, state);
                        }
                        PluginManagerTab::GitHub => {
                            pm_github_tab(
                                ui,
                                &ctx,
                                strings,
                                &vm.plugin_manager,
                                icon_size,
                                compact,
                                state,
                                out,
                            );
                        }
                        PluginManagerTab::Installed => {
                            pm_installed_tab(
                                ui, &ctx, vm, strings, ctrl, &listings, icon_size, compact, state,
                                out,
                            );
                        }
                    }
                });

            ui.add_space(theme::spacing::SM);
            ui.separator();
            // Fixed footer: User plugins dir (on Installed) + Close.
            ui.horizontal_wrapped(|ui| {
                if state.active_tab == PluginManagerTab::Installed {
                    let dir_str = vm.plugin_manager.user_plugins_dir.display().to_string();
                    let label = format!(
                        "{} {dir_str}",
                        strings.get(StrKey::PluginUserPluginsDirLabel)
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&label)
                                .font(theme::caption_font())
                                .color(theme::TEXT_MUTED),
                        )
                        .truncate(),
                    )
                    .on_hover_text(dir_str);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(strings.get(StrKey::PluginModalClose)).clicked() {
                        close_requested = true;
                    }
                });
            });
        });

    if let Some(target) = state.focus_request.take() {
        let id = match target {
            PluginModalFocus::ActiveTabPrimary => match state.active_tab {
                PluginManagerTab::Marketplace => pm_marketplace_cta_id(),
                PluginManagerTab::GitHub => pm_url_field_id(),
                PluginManagerTab::Installed => pm_search_field_id(),
            },
            PluginModalFocus::RiskCheckbox => pm_risk_checkbox_id(),
            PluginModalFocus::UninstallCancel => pm_uninstall_cancel_id(),
        };
        ctx.memory_mut(|m| m.request_focus(id));
    }

    let modal_closed = modal.backdrop_response.clicked()
        || (modal.should_close() && !escape_handled_inner && !first_frame);
    if close_requested || modal_closed {
        state.close();
        ctx.data_mut(|d| d.remove_temp::<bool>(pm_seen_id()));
        if let Some(trigger) = ctx.data(|d| d.get_temp::<egui::Id>(pm_trigger_focus_id())) {
            ctx.data_mut(|d| d.remove::<egui::Id>(pm_trigger_focus_id()));
            ctx.memory_mut(|m| m.request_focus(trigger));
        }
        out.intent(crate::frontend::egui::panels::PanelIntent::ClosePluginManager);
    }
}

fn pm_tab_bar(
    ui: &mut egui::Ui,
    strings: &StringTable,
    view: &PluginManagerView,
    installed_count: usize,
    state: &mut PluginManagerModalState,
) {
    let tabs = [
        PluginManagerTab::Marketplace,
        PluginManagerTab::GitHub,
        PluginManagerTab::Installed,
    ];
    let focused = ui.ctx().memory(|m| m.focused());
    let focused_idx = tabs.iter().position(|t| focused == Some(pm_tab_id(*t)));
    if let Some(idx) = focused_idx {
        if ui
            .ctx()
            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight))
        {
            let next = tabs[(idx + 1) % tabs.len()];
            state.switch_tab(next);
            ui.ctx().memory_mut(|m| m.request_focus(pm_tab_id(next)));
        } else if ui
            .ctx()
            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft))
        {
            let prev = tabs[(idx + tabs.len() - 1) % tabs.len()];
            state.switch_tab(prev);
            ui.ctx().memory_mut(|m| m.request_focus(pm_tab_id(prev)));
        }
    }

    let in_flight = is_install_busy(&view.install_phase);
    let github_badge = if in_flight {
        Some((theme::Icon::Spinner, theme::STATE_INFO_TEXT))
    } else {
        match state.unread_github {
            GitHubUnreadBadge::Success => Some((theme::Icon::Check, theme::ACCENT_SIGNAL_TEXT)),
            GitHubUnreadBadge::Error => Some((theme::Icon::Cross, theme::STATE_ERROR_TEXT)),
            GitHubUnreadBadge::None => None,
        }
    };

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme::spacing::SM;
        for tab in tabs {
            let selected = state.active_tab == tab;
            let text = match tab {
                PluginManagerTab::Marketplace => {
                    strings.get(StrKey::PluginTabMarketplace).to_owned()
                }
                PluginManagerTab::GitHub => strings.get(StrKey::PluginTabGitHub).to_owned(),
                PluginManagerTab::Installed => strings.plugin_tab_installed_count(installed_count),
            };
            let btn = egui::Button::selectable(selected, text);
            let resp = ui.push_id(pm_tab_id(tab), |ui| ui.add(btn)).inner;
            if tab == PluginManagerTab::GitHub {
                if let Some((icon, color)) = github_badge {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                    theme::paint_icon(&ui.painter_at(rect), rect, icon, color);
                }
            }
            if resp.clicked() && !selected {
                state.switch_tab(tab);
            }
        }
    });
}

fn pm_background_status_strip(
    ui: &mut egui::Ui,
    strings: &StringTable,
    view: &PluginManagerView,
    state: &mut PluginManagerModalState,
) {
    let strip = match &view.install_phase {
        PluginInstallPhase::Downloading { .. } => Some((
            theme::Icon::Spinner,
            theme::STATE_INFO_TEXT,
            strings.get(StrKey::PluginPhaseDownloadingTitle),
        )),
        PluginInstallPhase::Validating { .. } => Some((
            theme::Icon::Spinner,
            theme::STATE_INFO_TEXT,
            strings.get(StrKey::PluginPhaseValidating),
        )),
        PluginInstallPhase::Installing { .. } => Some((
            theme::Icon::Spinner,
            theme::STATE_INFO_TEXT,
            strings.get(StrKey::PluginPhaseInstalling),
        )),
        PluginInstallPhase::SelectingPlugins { .. } => Some((
            theme::Icon::Check,
            theme::STATE_INFO_TEXT,
            strings.get(StrKey::PluginSelectTitle),
        )),
        PluginInstallPhase::Installed { .. }
            if state.unread_github == GitHubUnreadBadge::Success =>
        {
            Some((
                theme::Icon::Check,
                theme::ACCENT_SIGNAL_TEXT,
                strings.get(StrKey::PluginInstalledReadyTitle),
            ))
        }
        PluginInstallPhase::Failed { .. } if state.unread_github == GitHubUnreadBadge::Error => {
            Some((
                theme::Icon::Cross,
                theme::STATE_ERROR_TEXT,
                strings.get(StrKey::PluginErrorTitle),
            ))
        }
        _ => None,
    };
    if let Some((icon, color, text)) = strip {
        egui::Frame::new()
            .fill(theme::BG_CHROME)
            .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
            .corner_radius(4.0)
            .inner_margin(theme::spacing::XS)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                    theme::paint_icon(&ui.painter_at(rect), rect, icon, color);
                    ui.colored_label(color, text);
                    if ui
                        .small_button(strings.get(StrKey::PluginTabGitHub))
                        .clicked()
                    {
                        state.switch_tab(PluginManagerTab::GitHub);
                    }
                });
            });
        ui.add_space(theme::spacing::XS);
    }
}

fn pm_marketplace_tab(
    ui: &mut egui::Ui,
    strings: &StringTable,
    installed_count: usize,
    state: &mut PluginManagerModalState,
) {
    ui.add_space(theme::spacing::SM);
    egui::Frame::new()
        .fill(theme::BG_CHROME)
        .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
        .corner_radius(4.0)
        .inner_margin(theme::spacing::LG)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong(
                egui::RichText::new(strings.get(StrKey::PluginMarketplaceComingSoonTitle))
                    .font(theme::title_font())
                    .color(theme::TEXT_PRIMARY),
            );
            ui.add_space(theme::spacing::XS);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::PluginMarketplaceComingSoonBody))
                        .color(theme::TEXT_SECONDARY),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(theme::spacing::MD);
            ui.horizontal_wrapped(|ui| {
                let cta_resp = ui.add(
                    egui::Button::new(
                        egui::RichText::new(
                            strings.get(StrKey::PluginMarketplaceInstallFromGitHub),
                        )
                        .color(theme::ACCENT_SIGNAL_ON),
                    )
                    .fill(theme::ACCENT_SIGNAL),
                );
                let _ = cta_resp.id;
                if ui.ctx().memory(|m| m.focused()) == Some(pm_marketplace_cta_id()) {
                    ui.ctx().memory_mut(|m| m.request_focus(cta_resp.id));
                }
                if cta_resp.clicked() {
                    state.switch_tab(PluginManagerTab::GitHub);
                }
                if ui
                    .button(strings.plugin_view_installed_count(installed_count))
                    .clicked()
                {
                    state.switch_tab(PluginManagerTab::Installed);
                }
            });
        });
}

#[allow(clippy::too_many_arguments)]
fn pm_github_tab(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    strings: &StringTable,
    view: &PluginManagerView,
    icon_size: f32,
    compact: bool,
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    let busy = is_install_busy(&view.install_phase);
    let risk_open = state.risk_ack.is_some();

    ui.label(
        egui::RichText::new(strings.get(StrKey::PluginGitHubSectionTitle))
            .font(theme::caption_font())
            .color(theme::TEXT_MUTED),
    );
    ui.add_space(theme::spacing::XS);

    let prev_url = state.url_input.clone();
    let mut submit_install = false;
    let mut validate_now = false;
    let pasted = ui
        .ctx()
        .input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));

    ui.horizontal(|ui| {
        let btn_reserve = 88.0;
        let field_w = (ui.available_width() - btn_reserve).max(140.0);
        let edit_resp = ui.add_enabled(
            !busy,
            egui::TextEdit::singleline(&mut state.url_input)
                .id(pm_url_field_id())
                .desired_width(field_w)
                .hint_text(strings.get(StrKey::PluginGitHubUrlPlaceholder)),
        );
        if edit_resp.changed() && state.url_input != prev_url {
            state.on_url_edited(view.revision, &view.install_phase);
        }
        if edit_resp.lost_focus() && !edit_resp.ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                submit_install = true;
            } else if !state.url_input.trim().is_empty() && state.risk_ack.is_none() {
                validate_now = true;
            }
        }
        if edit_resp.has_focus() && pasted {
            validate_now = true;
        }
        let install_enabled = !busy && !risk_open && !state.url_input.trim().is_empty();
        if ui
            .add_enabled(
                install_enabled,
                egui::Button::new(strings.get(StrKey::PluginActionInstall)),
            )
            .clicked()
        {
            submit_install = true;
        }
    });

    if submit_install && !busy && !risk_open {
        state.try_arm_risk_ack(None);
    } else if validate_now && !busy && !risk_open && !state.url_input.trim().is_empty() {
        let trimmed = state.url_input.trim();
        match parse_public_github_url(trimmed) {
            Ok(_) => state.invalid_url = None,
            Err(err) => {
                let is_release =
                    trimmed.contains("/releases/") || err.to_string().contains("release/tag");
                state.invalid_url = Some(if is_release {
                    InvalidUrlKind::ReleaseOrTag
                } else {
                    InvalidUrlKind::Generic
                });
            }
        }
    }

    ui.add(
        egui::Label::new(
            egui::RichText::new(strings.get(StrKey::PluginGitHubUrlHint))
                .font(theme::caption_font())
                .color(theme::TEXT_MUTED),
        )
        .wrap_mode(egui::TextWrapMode::Wrap),
    );

    if let Some(kind) = state.invalid_url {
        ui.add_space(theme::spacing::XS);
        let msg_key = match kind {
            InvalidUrlKind::ReleaseOrTag => StrKey::PluginInvalidUrlReleaseHint,
            InvalidUrlKind::Generic => StrKey::PluginInvalidUrlGeneric,
        };
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            theme::paint_icon(
                &ui.painter_at(rect),
                rect,
                theme::Icon::Cross,
                theme::STATE_ERROR_TEXT,
            );
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(msg_key)).color(theme::STATE_ERROR_TEXT),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
        });
    }

    if state.cancelled_notice
        && state.risk_ack.is_none()
        && matches!(
            view.install_phase,
            PluginInstallPhase::Idle | PluginInstallPhase::Cancelled
        )
    {
        ui.add_space(theme::spacing::XS);
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            theme::paint_icon(
                &ui.painter_at(rect),
                rect,
                theme::Icon::Circle,
                theme::TEXT_SECONDARY,
            );
            ui.label(
                egui::RichText::new(strings.get(StrKey::PluginCancelledNotice))
                    .color(theme::TEXT_SECONDARY),
            );
        });
    }

    // State B: Pre-download unverified-plugin risk gate.
    if let Some(target) = state.risk_ack.clone() {
        ui.add_space(theme::spacing::SM);
        left_accent_card(ui, theme::STATE_WARN, |ui| {
            ui.horizontal_wrapped(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                theme::paint_icon(
                    &ui.painter_at(rect),
                    rect,
                    theme::Icon::TriangleUp,
                    theme::STATE_WARN_TEXT,
                );
                ui.strong(
                    egui::RichText::new(strings.get(StrKey::PluginRiskWarningTitle))
                        .color(theme::STATE_WARN_TEXT),
                );
            });
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.plugin_risk_target(&target.normalized_url))
                        .font(theme::mono_font())
                        .color(theme::TEXT_PRIMARY),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(theme::spacing::XS);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::PluginRiskWarningBody))
                        .color(theme::TEXT_SECONDARY),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(theme::spacing::XS);
            ui.horizontal_wrapped(|ui| {
                if icon_link_button(
                    ui,
                    strings.get(StrKey::PluginActionOpenRepository),
                    theme::Icon::OpenExternal,
                    theme::STATE_INFO_TEXT,
                )
                .clicked()
                {
                    out.command(UiCommand::OpenExternalUrl(target.normalized_url.clone()));
                }
                ui.label(
                    egui::RichText::new(strings.get(StrKey::PluginRiskWarningSandboxNote))
                        .font(theme::caption_font())
                        .color(theme::TEXT_MUTED),
                );
            });
            ui.add_space(theme::spacing::XS);
            ui.horizontal_wrapped(|ui| {
                let chk = ui.add(egui::Checkbox::new(
                    &mut state.risk_ack_checked,
                    strings.get(StrKey::PluginRiskWarningAckCheckbox),
                ));
                if ui.ctx().memory(|m| m.focused()) == Some(pm_risk_checkbox_id()) {
                    ui.ctx().memory_mut(|m| m.request_focus(chk.id));
                }
            });
            ui.add_space(theme::spacing::SM);
            ui.horizontal_wrapped(|ui| {
                let download_btn = egui::Button::new(
                    egui::RichText::new(strings.get(StrKey::PluginActionDownloadAndInstall)).color(
                        if state.risk_ack_checked {
                            theme::ACCENT_SIGNAL_ON
                        } else {
                            theme::TEXT_MUTED
                        },
                    ),
                )
                .fill(if state.risk_ack_checked {
                    theme::ACCENT_SIGNAL
                } else {
                    theme::BG_SURFACE_ACTIVE
                });
                if ui
                    .add_enabled(state.risk_ack_checked, download_btn)
                    .clicked()
                {
                    out.command(UiCommand::StartPluginInstall {
                        url: target.normalized_url,
                        target_subpath: target.target_subpath,
                    });
                    state.clear_risk_ack();
                    state.dismissed_phase_revision = None;
                }
                if ui.button(strings.get(StrKey::PluginActionCancel)).clicked() {
                    state.clear_risk_ack();
                }
            });
        });
        return;
    }

    let phase_dismissed = state.dismissed_phase_revision == Some(view.revision);
    match &view.install_phase {
        PluginInstallPhase::Downloading {
            job_id,
            downloaded_bytes,
            total_bytes,
        } => {
            ui.add_space(theme::spacing::SM);
            pm_progress_card(
                ui,
                strings,
                *job_id,
                Some((*downloaded_bytes, *total_bytes)),
                StrKey::PluginPhaseDownloadingTitle,
                true,
                &view.logs,
                out,
            );
        }
        PluginInstallPhase::Validating { job_id } => {
            ui.add_space(theme::spacing::SM);
            pm_progress_card(
                ui,
                strings,
                *job_id,
                None,
                StrKey::PluginPhaseValidating,
                true,
                &view.logs,
                out,
            );
        }
        PluginInstallPhase::Installing { job_id } => {
            ui.add_space(theme::spacing::SM);
            pm_progress_card(
                ui,
                strings,
                *job_id,
                None,
                StrKey::PluginPhaseInstalling,
                false,
                &view.logs,
                out,
            );
        }
        PluginInstallPhase::SelectingPlugins {
            job_id,
            repo,
            resolved_ref,
            candidates,
        } => {
            ui.add_space(theme::spacing::SM);
            pm_select_plugins_card(
                ui,
                strings,
                *job_id,
                repo,
                resolved_ref,
                candidates,
                icon_size,
                state,
                out,
            );
        }
        PluginInstallPhase::Installed { items } if !phase_dismissed && !items.is_empty() => {
            ui.add_space(theme::spacing::SM);
            pm_installed_summary_card(ui, ctx, strings, items, icon_size, compact, state, out);
        }
        PluginInstallPhase::Failed { error } if !phase_dismissed => {
            ui.add_space(theme::spacing::SM);
            pm_failed_card(ui, strings, error, &view.logs, view.revision, state);
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn pm_progress_card(
    ui: &mut egui::Ui,
    strings: &StringTable,
    job_id: u64,
    bytes: Option<(u64, u64)>,
    title_key: StrKey,
    cancel_enabled: bool,
    logs: &[String],
    out: &mut PanelOut,
) {
    left_accent_card(ui, theme::STATE_INFO_TEXT, |ui| {
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
            theme::paint_icon(
                &ui.painter_at(rect),
                rect,
                theme::Icon::Spinner,
                theme::STATE_INFO_TEXT,
            );
            ui.strong(strings.get(title_key));
        });
        ui.add_space(theme::spacing::XS);
        let (frac, label) = match bytes {
            Some((dl, total)) if total > 0 => {
                let f = (dl as f32 / total as f32).clamp(0.0, 1.0);
                let pct = (f * 100.0).round() as u8;
                let dl_mb = dl as f32 / (1024.0 * 1024.0);
                let total_mb = total as f32 / (1024.0 * 1024.0);
                let branch = if logs.iter().any(|l| l.contains("master")) {
                    "master"
                } else {
                    "main"
                };
                (
                    f,
                    strings.plugin_downloading_progress(branch, dl_mb, total_mb, pct),
                )
            }
            Some((dl, _)) => {
                let dl_mb = dl as f32 / (1024.0 * 1024.0);
                (
                    0.35,
                    strings.plugin_downloading_progress("main", dl_mb, 0.0, 0),
                )
            }
            None => (0.65, strings.get(title_key).to_owned()),
        };
        ui.add(egui::ProgressBar::new(frac).text(label).animate(true));

        if !logs.is_empty() {
            ui.add_space(theme::spacing::XS);
            ui.weak(strings.get(StrKey::PluginLogsLabel));
            pm_logs_box(ui, logs);
        }

        ui.add_space(theme::spacing::XS);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut btn = ui.add_enabled(
                cancel_enabled,
                egui::Button::new(strings.get(StrKey::PluginActionCancel)),
            );
            if !cancel_enabled {
                btn = btn.on_hover_text(strings.get(StrKey::PluginInstallCancelDisabledTooltip));
            }
            if btn.clicked() {
                out.command(UiCommand::CancelPluginInstall { job_id });
            }
        });
    });
}

fn pm_logs_box(ui: &mut egui::Ui, logs: &[String]) {
    egui::Frame::default()
        .fill(theme::BG_CHROME)
        .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
        .inner_margin(theme::spacing::SM)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("greencam.plugin_manager_logs")
                .max_height(130.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for line in logs {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(line)
                                    .font(theme::mono_font())
                                    .color(theme::TEXT_SECONDARY),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                });
        });
}

#[allow(clippy::too_many_arguments)]
fn pm_select_plugins_card(
    ui: &mut egui::Ui,
    strings: &StringTable,
    job_id: u64,
    repo: &str,
    resolved_ref: &str,
    candidates: &[RepoPluginCandidateView],
    icon_size: f32,
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    let valid_ids: Vec<String> = candidates
        .iter()
        .filter(|c| c.result.is_ok())
        .map(|c| c.id.clone())
        .collect();
    let valid_count = valid_ids.len();
    let selected_count = valid_ids
        .iter()
        .filter(|id| state.selected_repo_ids.contains(*id))
        .count();

    left_accent_card(ui, theme::STATE_INFO_TEXT, |ui| {
        ui.strong(strings.get(StrKey::PluginSelectTitle));
        ui.label(
            egui::RichText::new(strings.plugin_found_in_repo(
                candidates.len(),
                repo,
                short_branch_name(resolved_ref),
            ))
            .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(theme::spacing::XS);
        ui.horizontal_wrapped(|ui| {
            if ui
                .small_button(strings.get(StrKey::PluginActionSelectAll))
                .clicked()
            {
                for id in &valid_ids {
                    state.selected_repo_ids.insert(id.clone());
                }
            }
            if ui
                .small_button(strings.get(StrKey::PluginActionSelectNone))
                .clicked()
            {
                state.selected_repo_ids.clear();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(
                        strings.plugin_selected_of_valid(selected_count, valid_count),
                    )
                    .font(theme::caption_font())
                    .color(theme::TEXT_MUTED),
                );
            });
        });
        ui.separator();

        for candidate in candidates {
            ui.push_id(&candidate.id, |ui| {
                match &candidate.result {
                    Ok(listing) => {
                        let mut checked = state.selected_repo_ids.contains(&candidate.id);
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut checked, "").changed() {
                                if checked {
                                    state.selected_repo_ids.insert(candidate.id.clone());
                                } else {
                                    state.selected_repo_ids.remove(&candidate.id);
                                }
                            }
                            paint_plugin_icon_or_monogram(
                                ui,
                                icon_size.min(32.0),
                                &listing.name,
                                None,
                            );
                            ui.vertical(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.strong(&listing.name);
                                    let meta = match &listing.released_at {
                                        Some(date) => format!("v{} · {date}", listing.version),
                                        None => format!("v{}", listing.version),
                                    };
                                    ui.label(
                                        egui::RichText::new(meta)
                                            .font(theme::mono_font())
                                            .color(theme::TEXT_SECONDARY),
                                    );
                                });
                                if listing.requires.iter().any(|r| r == "matting") {
                                    icon_badge_pill(
                                        ui,
                                        None,
                                        strings.get(StrKey::PluginAiMattingBadge),
                                        theme::STATE_INFO_TEXT,
                                        None,
                                    );
                                }
                                let desc = if listing.description.is_empty() {
                                    strings.get(StrKey::PluginNoDescription).to_owned()
                                } else {
                                    truncate_description(&listing.description, 120)
                                };
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(desc).color(theme::TEXT_SECONDARY),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                                if let Some(prev) = &candidate.previous_version {
                                    icon_badge_pill(
                                        ui,
                                        Some(theme::Icon::Dot),
                                        &strings.plugin_already_installed_update_version(prev),
                                        theme::STATE_INFO_TEXT,
                                        None,
                                    );
                                }
                            });
                        });
                    }
                    Err(reason) => {
                        let mut unchecked = false;
                        ui.horizontal(|ui| {
                            ui.add_enabled(false, egui::Checkbox::new(&mut unchecked, ""));
                            paint_plugin_icon_or_monogram(
                                ui,
                                icon_size.min(32.0),
                                &candidate.id,
                                None,
                            );
                            ui.vertical(|ui| {
                                let title = format!(
                                    "{} {}",
                                    candidate.id,
                                    strings.get(StrKey::PluginDisabledRowSuffix)
                                );
                                ui.label(egui::RichText::new(title).color(theme::TEXT_MUTED));
                                ui.horizontal_wrapped(|ui| {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(12.0, 12.0),
                                        egui::Sense::hover(),
                                    );
                                    theme::paint_icon(
                                        &ui.painter_at(rect),
                                        rect,
                                        theme::Icon::Cross,
                                        theme::STATE_ERROR_TEXT,
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(reason)
                                                .color(theme::STATE_ERROR_TEXT),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                    );
                                });
                            });
                        });
                    }
                }
                ui.separator();
            });
        }

        ui.horizontal_wrapped(|ui| {
            let install_btn = egui::Button::new(
                egui::RichText::new(strings.plugin_install_selected_count(selected_count)).color(
                    if selected_count > 0 {
                        theme::ACCENT_SIGNAL_ON
                    } else {
                        theme::TEXT_MUTED
                    },
                ),
            )
            .fill(if selected_count > 0 {
                theme::ACCENT_SIGNAL
            } else {
                theme::BG_SURFACE_ACTIVE
            });
            if ui.add_enabled(selected_count > 0, install_btn).clicked() {
                let selected_ids: Vec<String> = candidates
                    .iter()
                    .filter(|c| c.result.is_ok() && state.selected_repo_ids.contains(&c.id))
                    .map(|c| c.id.clone())
                    .collect();
                out.command(UiCommand::ConfirmRepoPluginSelection {
                    job_id,
                    selected_ids,
                });
                state.selected_repo_job_id = None;
                state.selected_repo_ids.clear();
            }
            if ui.button(strings.get(StrKey::PluginActionCancel)).clicked() {
                out.command(UiCommand::DiscardRepoPluginSelection { job_id });
                state.selected_repo_job_id = None;
                state.selected_repo_ids.clear();
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn pm_installed_summary_card(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    strings: &StringTable,
    items: &[InstalledPluginSummaryView],
    icon_size: f32,
    compact: bool,
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    left_accent_card(ui, theme::ACCENT_SIGNAL, |ui| {
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
            theme::paint_icon(
                &ui.painter_at(rect),
                rect,
                theme::Icon::Check,
                theme::ACCENT_SIGNAL_TEXT,
            );
            ui.strong(
                egui::RichText::new(strings.get(StrKey::PluginInstalledReadyTitle))
                    .color(theme::ACCENT_SIGNAL_TEXT),
            );
        });
        ui.add_space(theme::spacing::XS);

        if items.len() == 1 {
            let item = &items[0];
            let tex = state.resolve_icon_texture(ctx, &item.listing);
            ui.horizontal(|ui| {
                paint_plugin_icon_or_monogram(ui, icon_size, &item.listing.name, tex.as_ref());
                ui.vertical(|ui| {
                    let meta = match &item.listing.released_at {
                        Some(d) => format!("v{} · {d}", item.listing.version),
                        None => format!("v{}", item.listing.version),
                    };
                    if compact {
                        ui.strong(&item.listing.name);
                        ui.label(
                            egui::RichText::new(meta)
                                .font(theme::mono_font())
                                .color(theme::TEXT_SECONDARY),
                        );
                    } else {
                        ui.horizontal(|ui| {
                            ui.strong(&item.listing.name);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(meta)
                                            .font(theme::mono_font())
                                            .color(theme::TEXT_SECONDARY),
                                    );
                                },
                            );
                        });
                    }
                    if let Some(prev) = &item.previous_version {
                        ui.label(
                            egui::RichText::new(
                                strings.plugin_updated_from_to(prev, &item.listing.version),
                            )
                            .color(theme::ACCENT_SIGNAL_TEXT),
                        );
                    }
                    let publisher = if item.listing.publisher.is_empty() {
                        strings.get(StrKey::PluginUnknownDeveloper)
                    } else {
                        item.listing.publisher.as_str()
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(publisher)
                                .font(theme::caption_font())
                                .color(theme::TEXT_SECONDARY),
                        );
                        icon_badge_pill(
                            ui,
                            None,
                            strings.get(StrKey::PluginSourceGitHub),
                            theme::STATE_INFO_TEXT,
                            None,
                        );
                        icon_badge_pill(
                            ui,
                            Some(theme::Icon::TriangleUp),
                            strings.get(StrKey::BadgeUnverified),
                            theme::STATE_WARN_TEXT,
                            Some(strings.get(StrKey::BadgeUnverifiedTooltip)),
                        );
                    });
                    if !item.listing.description.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(truncate_description(
                                    &item.listing.description,
                                    if compact { 88 } else { 140 },
                                ))
                                .color(theme::TEXT_SECONDARY),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                });
            });
            ui.add_space(theme::spacing::SM);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(strings.get(StrKey::PluginActionAddLayer))
                    .clicked()
                {
                    out.intent(crate::frontend::egui::panels::PanelIntent::AddPluginLayer(
                        item.listing.id.clone(),
                    ));
                }
                if ui
                    .button(strings.get(StrKey::PluginActionViewInInstalled))
                    .clicked()
                {
                    state.switch_tab(PluginManagerTab::Installed);
                }
                if ui
                    .button(strings.get(StrKey::PluginActionInstallAnother))
                    .clicked()
                {
                    state.url_input.clear();
                    state.clear_risk_ack();
                    state.invalid_url = None;
                    state.cancelled_notice = false;
                    state.dismissed_phase_revision = Some(state.last_seen_revision);
                }
            });
        } else {
            let repo = match &items[0].listing.source {
                PluginSource::GitHost { repo, .. } => repo.as_str(),
                _ => strings.get(StrKey::PluginSourceGitHub),
            };
            ui.label(
                egui::RichText::new(strings.plugin_installed_batch_title(items.len(), repo))
                    .color(theme::TEXT_PRIMARY),
            );
            ui.add_space(theme::spacing::XS);
            for item in items {
                let tex = state.resolve_icon_texture(ctx, &item.listing);
                ui.horizontal_wrapped(|ui| {
                    paint_plugin_icon_or_monogram(ui, 32.0, &item.listing.name, tex.as_ref());
                    ui.strong(&item.listing.name);
                    ui.label(
                        egui::RichText::new(format!("v{}", item.listing.version))
                            .font(theme::mono_font())
                            .color(theme::TEXT_SECONDARY),
                    );
                    if let Some(prev) = &item.previous_version {
                        ui.label(
                            egui::RichText::new(
                                strings.plugin_updated_from_to(prev, &item.listing.version),
                            )
                            .font(theme::caption_font())
                            .color(theme::ACCENT_SIGNAL_TEXT),
                        );
                    }
                    if ui
                        .small_button(strings.get(StrKey::PluginActionAddLayer))
                        .clicked()
                    {
                        out.intent(crate::frontend::egui::panels::PanelIntent::AddPluginLayer(
                            item.listing.id.clone(),
                        ));
                    }
                });
            }
            ui.add_space(theme::spacing::SM);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(strings.get(StrKey::PluginActionViewInInstalled))
                    .clicked()
                {
                    state.switch_tab(PluginManagerTab::Installed);
                }
                if ui
                    .button(strings.get(StrKey::PluginActionInstallAnother))
                    .clicked()
                {
                    state.url_input.clear();
                    state.clear_risk_ack();
                    state.invalid_url = None;
                    state.cancelled_notice = false;
                    state.dismissed_phase_revision = Some(state.last_seen_revision);
                }
            });
        }
    });
}

fn pm_failed_card(
    ui: &mut egui::Ui,
    strings: &StringTable,
    error: &str,
    logs: &[String],
    revision: u64,
    state: &mut PluginManagerModalState,
) {
    left_accent_card(ui, theme::STATE_ERROR, |ui| {
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
            theme::paint_icon(
                &ui.painter_at(rect),
                rect,
                theme::Icon::Cross,
                theme::STATE_ERROR_TEXT,
            );
            ui.strong(
                egui::RichText::new(strings.get(StrKey::PluginErrorTitle))
                    .color(theme::STATE_ERROR_TEXT),
            );
        });
        if error.to_ascii_lowercase().contains("bundled") {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::PluginErrorBundledCollision))
                        .color(theme::TEXT_PRIMARY),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
        }
        ui.add(
            egui::Label::new(egui::RichText::new(error).color(theme::STATE_ERROR_TEXT))
                .wrap_mode(egui::TextWrapMode::Wrap),
        );
        if !logs.is_empty() {
            ui.add_space(theme::spacing::XS);
            ui.collapsing(strings.get(StrKey::PluginLogsLabel), |ui| {
                pm_logs_box(ui, logs);
            });
        }
        ui.add_space(theme::spacing::XS);
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(strings.get(StrKey::PluginActionTryAgain))
                .clicked()
            {
                state.dismissed_phase_revision = Some(revision);
                state.focus_request = Some(PluginModalFocus::ActiveTabPrimary);
            }
            if ui
                .button(strings.get(StrKey::PluginActionDismiss))
                .clicked()
            {
                state.dismissed_phase_revision = Some(revision);
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn pm_installed_tab(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    listings: &[PluginListing],
    icon_size: f32,
    compact: bool,
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    let remote_count = listings
        .iter()
        .filter(|l| matches!(l.source, PluginSource::GitHost { .. }))
        .count();
    let community_count = listings
        .iter()
        .filter(|l| {
            l.verification != VerificationBadge::Bundled
                && !vm.plugin_manager.bundled_ids.iter().any(|b| b == &l.id)
        })
        .count();

    // Filter + Check Updates row.
    ui.horizontal_wrapped(|ui| {
        ui.label(strings.get(StrKey::PluginFilterLabel));
        let filter_w = (ui.available_width() - 180.0).clamp(120.0, 280.0);
        ui.add(
            egui::TextEdit::singleline(&mut state.search_query)
                .id(pm_search_field_id())
                .desired_width(filter_w)
                .hint_text(strings.get(StrKey::PluginSearchPlaceholder)),
        );
        if let Some((done, total)) = vm.plugin_manager.update_check_in_flight {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            theme::paint_icon(
                &ui.painter_at(rect),
                rect,
                theme::Icon::Spinner,
                theme::STATE_INFO_TEXT,
            );
            ui.label(
                egui::RichText::new(strings.plugin_checking_progress(done, total))
                    .color(theme::STATE_INFO_TEXT),
            );
            if ui
                .small_button(strings.get(StrKey::PluginActionCancel))
                .clicked()
            {
                out.command(UiCommand::CancelPluginUpdateCheck);
            }
        } else if ui
            .add_enabled(
                remote_count > 0,
                egui::Button::new(strings.get(StrKey::PluginActionCheckUpdates)),
            )
            .clicked()
        {
            out.command(UiCommand::CheckPluginUpdates);
        }
    });

    if vm.plugin_manager.update_rate_limited {
        ui.add_space(theme::spacing::XS);
        left_accent_card(ui, theme::STATE_WARN, |ui| {
            ui.horizontal_wrapped(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                theme::paint_icon(
                    &ui.painter_at(rect),
                    rect,
                    theme::Icon::TriangleUp,
                    theme::STATE_WARN_TEXT,
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(strings.get(StrKey::PluginUpdateRateLimited))
                            .color(theme::STATE_WARN_TEXT),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            });
        });
    }

    ui.add_space(theme::spacing::SM);

    let q = state.search_query.trim().to_ascii_lowercase();
    let filtered: Vec<&PluginListing> = listings
        .iter()
        .filter(|l| {
            q.is_empty()
                || l.name.to_ascii_lowercase().contains(&q)
                || l.publisher.to_ascii_lowercase().contains(&q)
                || l.id.to_ascii_lowercase().contains(&q)
        })
        .collect();

    if filtered.is_empty() && !q.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(strings.plugin_no_search_matches(state.search_query.trim()))
                    .color(theme::TEXT_SECONDARY),
            );
            if ui
                .small_button(strings.get(StrKey::PluginActionClearFilter))
                .clicked()
            {
                state.search_query.clear();
            }
        });
        return;
    }

    for listing in filtered {
        let is_bundled = listing.verification == VerificationBadge::Bundled
            || vm
                .plugin_manager
                .bundled_ids
                .iter()
                .any(|b| b == &listing.id);
        let update_state = vm.plugin_manager.update_states.get(&listing.id);
        let traps = ctrl.gpu_trap_count(&listing.id);
        let active_layers = vm
            .layers
            .iter()
            .filter(|l| l.plugin_id == listing.id)
            .count();
        plugin_list_item(
            ui,
            ctx,
            strings,
            listing,
            is_bundled,
            update_state,
            traps,
            active_layers,
            icon_size,
            compact,
            state,
            out,
        );
        ui.add_space(theme::spacing::XS);
    }

    if community_count == 0 {
        ui.add_space(theme::spacing::XS);
        ui.add(
            egui::Label::new(
                egui::RichText::new(strings.get(StrKey::PluginNoCommunityPluginsCaption))
                    .font(theme::caption_font())
                    .color(theme::TEXT_MUTED),
            )
            .wrap_mode(egui::TextWrapMode::Wrap),
        );
    }
}

/// Shared detailed plugin list card rendered across `Installed` (and future
/// `Marketplace` listings) (`ui-ux.md` §3.3).
#[allow(clippy::too_many_arguments)]
pub fn plugin_list_item(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    strings: &StringTable,
    listing: &PluginListing,
    is_bundled: bool,
    update_state: Option<&PluginUpdateView>,
    traps: u32,
    active_layers: usize,
    icon_size: f32,
    compact: bool,
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    let tex = state.resolve_icon_texture(ctx, listing);
    let expanded = state.expanded_details.contains(&listing.id);
    let confirm_open = state.pending_uninstall_id.as_deref() == Some(listing.id.as_str());

    ui.push_id(&listing.id, |ui| {
        egui::Frame::new()
            .fill(theme::BG_CHROME)
            .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
            .corner_radius(4.0)
            .inner_margin(theme::spacing::SM)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    paint_plugin_icon_or_monogram(ui, icon_size, &listing.name, tex.as_ref());
                    ui.vertical(|ui| {
                        let meta = match &listing.released_at {
                            Some(date) => format!("v{} · {date}", listing.version),
                            None => format!("v{}", listing.version),
                        };
                        if compact {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&listing.name)
                                        .strong()
                                        .color(theme::TEXT_PRIMARY),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&listing.name);
                            ui.label(
                                egui::RichText::new(meta)
                                    .font(theme::mono_font())
                                    .color(theme::TEXT_SECONDARY),
                            );
                        } else {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&listing.name)
                                            .strong()
                                            .color(theme::TEXT_PRIMARY),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&listing.name);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(meta)
                                                .font(theme::mono_font())
                                                .color(theme::TEXT_SECONDARY),
                                        );
                                    },
                                );
                            });
                        }

                        // Publisher + trust/source/capability/state badges.
                        let publisher = if !listing.publisher.is_empty() {
                            listing.publisher.as_str()
                        } else if let PluginSource::GitHost { repo, .. } = &listing.source {
                            repo.split('/')
                                .next()
                                .unwrap_or_else(|| strings.get(StrKey::PluginUnknownDeveloper))
                        } else if is_bundled {
                            "GreenCam"
                        } else {
                            strings.get(StrKey::PluginUnknownDeveloper)
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(publisher)
                                    .font(theme::caption_font())
                                    .color(theme::TEXT_SECONDARY),
                            );
                            match listing.verification {
                                VerificationBadge::Bundled => {
                                    icon_badge_pill(
                                        ui,
                                        None,
                                        strings.get(StrKey::BadgeBundled),
                                        theme::STATE_INFO_TEXT,
                                        None,
                                    );
                                }
                                VerificationBadge::VerifiedMarketplace => {
                                    icon_badge_pill(
                                        ui,
                                        Some(theme::Icon::Check),
                                        strings.get(StrKey::BadgeVerified),
                                        theme::ACCENT_SIGNAL_TEXT,
                                        Some(strings.get(StrKey::BadgeVerifiedTooltip)),
                                    );
                                }
                                VerificationBadge::UnverifiedCommunity => {
                                    icon_badge_pill(
                                        ui,
                                        None,
                                        strings.get(StrKey::PluginSourceGitHub),
                                        theme::STATE_INFO_TEXT,
                                        None,
                                    );
                                    icon_badge_pill(
                                        ui,
                                        Some(theme::Icon::TriangleUp),
                                        strings.get(StrKey::BadgeUnverified),
                                        theme::STATE_WARN_TEXT,
                                        Some(strings.get(StrKey::BadgeUnverifiedTooltip)),
                                    );
                                }
                            }
                            if listing.requires.iter().any(|r| r == "matting") {
                                icon_badge_pill(
                                    ui,
                                    None,
                                    strings.get(StrKey::PluginAiMattingBadge),
                                    theme::STATE_INFO_TEXT,
                                    None,
                                );
                            }
                            if traps > 0 {
                                icon_badge_pill(
                                    ui,
                                    Some(theme::Icon::TriangleUp),
                                    strings.get(StrKey::PluginBadgeTrapped),
                                    theme::STATE_WARN_TEXT,
                                    None,
                                );
                            }
                        });

                        // 2-line description clamp.
                        let desc = if listing.description.is_empty() {
                            strings.get(StrKey::PluginNoDescription).to_owned()
                        } else {
                            truncate_description(
                                &listing.description,
                                if compact { 88 } else { 140 },
                            )
                        };
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(desc).color(theme::TEXT_SECONDARY),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );

                        // Per-row update status (GitHub-installed plugins).
                        if let Some(status) = update_state {
                            match status {
                                PluginUpdateView::Checking => icon_badge_pill(
                                    ui,
                                    Some(theme::Icon::Spinner),
                                    strings.get(StrKey::PluginUpdateChecking),
                                    theme::STATE_INFO_TEXT,
                                    None,
                                ),
                                PluginUpdateView::UpToDate => icon_badge_pill(
                                    ui,
                                    Some(theme::Icon::Check),
                                    strings.get(StrKey::PluginUpdateUpToDate),
                                    theme::TEXT_SECONDARY,
                                    None,
                                ),
                                PluginUpdateView::UpdateAvailable { .. } => icon_badge_pill(
                                    ui,
                                    Some(theme::Icon::Dot),
                                    strings.get(StrKey::PluginUpdateAvailable),
                                    theme::ACCENT_SIGNAL_TEXT,
                                    None,
                                ),
                                PluginUpdateView::Failed(reason) => icon_badge_pill(
                                    ui,
                                    Some(theme::Icon::TriangleUp),
                                    strings.get(StrKey::PluginUpdateCheckFailed),
                                    theme::STATE_WARN_TEXT,
                                    Some(reason.as_str()),
                                ),
                                PluginUpdateView::Idle => {}
                            }
                        }
                    });
                });

                ui.add_space(theme::spacing::XS);
                // Action row (wraps cleanly at 480-560 px).
                ui.horizontal_wrapped(|ui| {
                    let details_icon = if expanded {
                        theme::Icon::ChevronDown
                    } else {
                        theme::Icon::ChevronRight
                    };
                    if icon_link_button(
                        ui,
                        strings.get(StrKey::DetailsDisclosure),
                        details_icon,
                        theme::TEXT_SECONDARY,
                    )
                    .clicked()
                    {
                        if expanded {
                            state.expanded_details.remove(&listing.id);
                        } else {
                            state.expanded_details.insert(listing.id.clone());
                        }
                    }
                    if let Some(url) = &listing.homepage_url {
                        if icon_link_button(
                            ui,
                            strings.get(StrKey::PluginActionOpenRepo),
                            theme::Icon::OpenExternal,
                            theme::STATE_INFO_TEXT,
                        )
                        .clicked()
                        {
                            out.command(UiCommand::OpenExternalUrl(url.clone()));
                        }
                    }
                    if ui
                        .small_button(strings.get(StrKey::PluginActionAddLayer))
                        .clicked()
                    {
                        out.intent(crate::frontend::egui::panels::PanelIntent::AddPluginLayer(
                            listing.id.clone(),
                        ));
                    }
                    if matches!(update_state, Some(PluginUpdateView::UpdateAvailable { .. })) {
                        if let PluginSource::GitHost { repo, subpath, .. } = &listing.source {
                            if ui
                                .small_button(strings.get(StrKey::PluginActionUpdate))
                                .clicked()
                            {
                                let repo_url = format!("https://github.com/{repo}");
                                state.switch_tab(PluginManagerTab::GitHub);
                                state.url_input = repo_url;
                                state.try_arm_risk_ack(subpath.clone());
                            }
                        }
                    }
                    if is_bundled {
                        ui.label(
                            egui::RichText::new(strings.get(StrKey::BadgeBundled))
                                .font(theme::caption_font())
                                .color(theme::TEXT_MUTED),
                        );
                    } else if ui
                        .small_button(strings.get(StrKey::PluginActionUninstall))
                        .clicked()
                    {
                        state.pending_uninstall_id = Some(listing.id.clone());
                        state.focus_request = Some(PluginModalFocus::UninstallCancel);
                    }
                });

                if expanded {
                    ui.add_space(theme::spacing::XS);
                    ui.separator();
                    if !listing.description.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&listing.description)
                                    .font(theme::caption_font())
                                    .color(theme::TEXT_SECONDARY),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                    ui.label(
                        egui::RichText::new(listing.id.as_str())
                            .font(theme::mono_font())
                            .color(theme::TEXT_MUTED),
                    );
                    let tier_key = match listing.tier {
                        PluginTier::Tier1Declarative => StrKey::PluginTier1Wgsl,
                        PluginTier::Tier2Wasm => StrKey::PluginTier2Wasm,
                    };
                    ui.label(
                        egui::RichText::new(strings.get(tier_key))
                            .font(theme::caption_font())
                            .color(theme::TEXT_MUTED),
                    );
                    if let PluginSource::GitHost { resolved_ref, .. } = &listing.source {
                        let branch_line = format!(
                            "{}: {}",
                            strings.get(StrKey::PluginDetailsBranch),
                            resolved_ref
                        );
                        ui.label(
                            egui::RichText::new(branch_line)
                                .font(theme::mono_font())
                                .color(theme::TEXT_MUTED),
                        );
                    }
                    if let Some(sha) = &listing.sha256_prefix {
                        let sha_line =
                            format!("{}: sha256:{sha}", strings.get(StrKey::PluginDetailsSha256));
                        ui.label(
                            egui::RichText::new(sha_line)
                                .font(theme::mono_font())
                                .color(theme::TEXT_MUTED),
                        );
                    }
                }

                if confirm_open {
                    ui.add_space(theme::spacing::XS);
                    left_accent_card(ui, theme::STATE_WARN, |ui| {
                        let prompt = if active_layers > 0 {
                            strings
                                .plugin_uninstall_confirm_with_layers(&listing.name, active_layers)
                        } else {
                            strings.plugin_uninstall_confirm_no_layers(&listing.name)
                        };
                        ui.horizontal_wrapped(|ui| {
                            let (rect, _) = ui
                                .allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                            theme::paint_icon(
                                &ui.painter_at(rect),
                                rect,
                                theme::Icon::TriangleUp,
                                theme::STATE_WARN_TEXT,
                            );
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(prompt).color(theme::TEXT_PRIMARY),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        });
                        ui.add_space(theme::spacing::XS);
                        ui.horizontal_wrapped(|ui| {
                            let confirm_btn = egui::Button::new(
                                egui::RichText::new(
                                    strings.get(StrKey::PluginActionConfirmUninstall),
                                )
                                .color(theme::STATE_ERROR_ON),
                            )
                            .fill(theme::STATE_ERROR);
                            if ui.add(confirm_btn).clicked() {
                                out.command(UiCommand::UninstallPlugin {
                                    plugin_id: listing.id.clone(),
                                });
                                state.pending_uninstall_id = None;
                                state.pending_announcement =
                                    Some((strings.plugin_a11y_uninstalled(&listing.name), false));
                            }
                            let cancel_resp =
                                ui.add(egui::Button::new(strings.get(StrKey::PluginActionCancel)));
                            if ui.ctx().memory(|m| m.focused()) == Some(pm_uninstall_cancel_id()) {
                                ui.ctx().memory_mut(|m| m.request_focus(cancel_resp.id));
                            }
                            if cancel_resp.clicked() {
                                state.pending_uninstall_id = None;
                            }
                        });
                    });
                }
            });
    });
}

// ---------------------------------------------------------------------------
// GIPHY GIF Search modal
// ---------------------------------------------------------------------------

use std::collections::HashSet;

use crate::app::giphy::{
    DecodedThumbnail, DownloadedGif, GiphyItem, GiphyKind, GIF_GRID_COLUMNS, GIF_PAGE_SIZE,
    MAX_CONCURRENT_THUMBNAILS, MAX_REMOTE_PAGES,
};
use crate::frontend::egui::panels::PanelIntent;

/// Active tab in the GIPHY GIF Search modal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GifModalTab {
    #[default]
    Gifs,
    Stickers,
    Downloaded,
}

const GIF_MODAL_WIDTH: f32 = 640.0;
const GIF_GRID_MAX_HEIGHT: f32 = 300.0;
const GIF_TILE_WIDTH: f32 = 114.0;
const GIF_TILE_HEIGHT: f32 = 98.0;
const GIF_TILE_GAP: f32 = 8.0;
const GIF_THUMB_CACHE_CAP: usize = 120;

/// UI state for the GIPHY GIF Search modal (pure presentation; HTTP and disk
/// I/O live on background threads in `window.rs` + `app/giphy.rs`).
#[derive(Default)]
pub struct GifSearchModalState {
    pub open: bool,
    pub target: Option<(u64, String)>,
    pub tab: GifModalTab,
    pub query: String,
    pub active_query: String,
    pub kind: GiphyKind,
    pub results: Vec<GiphyItem>,
    pub visible_count: usize,
    pub downloaded: Vec<DownloadedGif>,
    pub downloaded_visible_count: usize,
    pub downloaded_refresh_needed: bool,
    pub delete_mode: bool,
    pub selected_for_delete: HashSet<String>,
    pub loaded_pages: u8,
    pub has_more_remote: bool,
    pub searching: bool,
    pub loading_more: bool,
    pub downloading_id: Option<String>,
    pub error: Option<String>,
    pub search_generation: u64,
    pub focus_search: bool,
    thumbnails: HashMap<String, Option<egui::TextureHandle>>,
    thumbnails_in_flight: HashSet<String>,
}

impl std::fmt::Debug for GifSearchModalState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GifSearchModalState")
            .field("open", &self.open)
            .field("target", &self.target)
            .field("query", &self.query)
            .field("active_query", &self.active_query)
            .field("kind", &self.kind)
            .field("results_len", &self.results.len())
            .field("visible_count", &self.visible_count)
            .field("loaded_pages", &self.loaded_pages)
            .field("searching", &self.searching)
            .field("loading_more", &self.loading_more)
            .field("downloading_id", &self.downloading_id)
            .field("error", &self.error)
            .finish()
    }
}

impl GifSearchModalState {
    /// Opens the modal targeting `(instance_id, param_name)`.
    pub fn open_for(&mut self, instance_id: u64, param_name: String) {
        self.open = true;
        self.target = Some((instance_id, param_name));
        self.error = None;
        self.downloading_id = None;
        self.focus_search = self.tab != GifModalTab::Downloaded;
        self.downloaded_refresh_needed = true;
        self.delete_mode = false;
        self.selected_for_delete.clear();
        if self.visible_count == 0 {
            self.visible_count = GIF_PAGE_SIZE;
        }
        if self.downloaded_visible_count == 0 {
            self.downloaded_visible_count = GIF_PAGE_SIZE;
        }
    }

    /// Replaces the cached list of locally downloaded GIFs.
    pub fn apply_downloaded_list(&mut self, items: Vec<DownloadedGif>) {
        self.downloaded = items;
        self.downloaded_refresh_needed = false;
        if self.downloaded_visible_count == 0 {
            self.downloaded_visible_count = GIF_PAGE_SIZE;
        }
    }

    /// Closes the modal without discarding cached thumbnail textures.
    pub fn close(&mut self) {
        self.open = false;
        self.downloading_id = None;
        self.delete_mode = false;
        self.selected_for_delete.clear();
    }

    /// Starts a fresh page-0 search and returns the new generation token.
    pub fn begin_search(&mut self, query: String, kind: GiphyKind) -> u64 {
        self.search_generation = self.search_generation.saturating_add(1);
        self.active_query = query;
        self.kind = kind;
        self.results.clear();
        self.visible_count = GIF_PAGE_SIZE;
        self.loaded_pages = 0;
        self.has_more_remote = true;
        self.searching = true;
        self.loading_more = false;
        self.downloading_id = None;
        self.error = None;
        self.thumbnails_in_flight.clear();
        self.search_generation
    }

    /// Marks the next remote page fetch in flight for the current query.
    pub fn begin_load_more(&mut self) -> u64 {
        self.loading_more = true;
        self.error = None;
        self.search_generation
    }

    /// Marks `id` as currently downloading so duplicate clicks are ignored.
    pub fn begin_download(&mut self, id: &str) {
        self.downloading_id = Some(id.to_owned());
        self.error = None;
    }

    /// Applies one background search response (ignores stale generations).
    pub fn apply_search_result(
        &mut self,
        generation: u64,
        page: u8,
        result: Result<Vec<GiphyItem>, String>,
    ) {
        if generation != self.search_generation {
            return;
        }
        self.searching = false;
        self.loading_more = false;
        match result {
            Ok(items) => {
                let mut existing: HashSet<String> =
                    self.results.iter().map(|i| i.id.clone()).collect();
                let mut added_any = false;
                for item in items {
                    if existing.insert(item.id.clone()) {
                        self.results.push(item);
                        added_any = true;
                    }
                }
                self.loaded_pages = self.loaded_pages.max(page.saturating_add(1));
                self.has_more_remote = added_any && self.loaded_pages < MAX_REMOTE_PAGES;
                self.error = None;
            }
            Err(err) => {
                self.error = Some(err);
            }
        }
    }

    /// Uploads a decoded preview thumbnail texture into egui's atlas.
    pub fn apply_thumbnail(
        &mut self,
        ctx: &egui::Context,
        id: String,
        decoded: Option<DecodedThumbnail>,
    ) {
        self.thumbnails_in_flight.remove(&id);
        let handle = decoded.and_then(|thumb| {
            if thumb.width == 0 || thumb.height == 0 {
                return None;
            }
            let image = egui::ColorImage::from_rgba_premultiplied(
                [thumb.width as usize, thumb.height as usize],
                &thumb.rgba_premultiplied,
            );
            Some(ctx.load_texture(
                format!("greencam.giphy_thumb.{id}"),
                image,
                egui::TextureOptions::LINEAR,
            ))
        });
        if self.thumbnails.len() >= GIF_THUMB_CACHE_CAP && !self.thumbnails.contains_key(&id) {
            let active_ids: HashSet<&str> = self.results.iter().map(|i| i.id.as_str()).collect();
            self.thumbnails
                .retain(|cached_id, _| active_ids.contains(cached_id.as_str()));
            if self.thumbnails.len() >= GIF_THUMB_CACHE_CAP {
                self.thumbnails.clear();
            }
        }
        self.thumbnails.insert(id, handle);
    }

    /// Handles completion of downloading the clicked GIF.
    pub fn apply_download_result(&mut self, result: Result<(), String>) {
        self.downloading_id = None;
        match result {
            Ok(()) => self.close(),
            Err(err) => self.error = Some(err),
        }
    }
}

/// Stable modal id for the GIPHY GIF Search window.
#[must_use]
pub fn gif_search_modal_id() -> egui::Id {
    egui::Id::new("greencam.gif_search_modal")
}

fn gif_search_input_id() -> egui::Id {
    gif_search_modal_id().with("search_input")
}

/// Renders the GIPHY GIF Search modal: search input, GIFs/Stickers toggle,
/// 5-column thumbnail grid showing 15 items initially with scroll-to-load-more,
/// click-to-download selection, and GIPHY attribution.
pub fn gif_search_modal(
    ui: &mut egui::Ui,
    strings: &StringTable,
    state: &mut GifSearchModalState,
    out: &mut PanelOut,
) {
    if !state.open {
        return;
    }

    let modal = egui::Modal::new(gif_search_modal_id())
        .frame(
            egui::Frame::popup(ui.style())
                .fill(theme::BG_SURFACE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
                .inner_margin(theme::spacing::LG),
        )
        .backdrop_color(BACKDROP)
        .show(ui.ctx(), |ui| {
            ui.set_min_width(GIF_MODAL_WIDTH);
            ui.set_max_width(GIF_MODAL_WIDTH);
            ui.spacing_mut().item_spacing.y = theme::spacing::SM;

            // Header row: title + GIFs / Stickers / Downloaded tabs.
            let mut submit_search = false;
            if state.downloaded_refresh_needed {
                state.downloaded_refresh_needed = false;
                out.intent(PanelIntent::RefreshDownloadedGifs);
            }
            ui.horizontal(|ui| {
                ui.heading(strings.get(StrKey::GifModalTitle));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .selectable_label(
                            state.tab == GifModalTab::Downloaded,
                            strings.get(StrKey::GifModalTabDownloaded),
                        )
                        .clicked()
                        && state.tab != GifModalTab::Downloaded
                    {
                        state.tab = GifModalTab::Downloaded;
                        state.error = None;
                        state.downloaded_visible_count = GIF_PAGE_SIZE;
                        out.intent(PanelIntent::RefreshDownloadedGifs);
                    }
                    if ui
                        .selectable_label(
                            state.tab == GifModalTab::Stickers,
                            strings.get(StrKey::GifModalTabStickers),
                        )
                        .clicked()
                        && state.tab != GifModalTab::Stickers
                    {
                        state.tab = GifModalTab::Stickers;
                        state.kind = GiphyKind::Stickers;
                        state.delete_mode = false;
                        state.selected_for_delete.clear();
                        if !state.query.trim().is_empty() {
                            submit_search = true;
                        }
                    }
                    if ui
                        .selectable_label(
                            state.tab == GifModalTab::Gifs,
                            strings.get(StrKey::GifModalTabGifs),
                        )
                        .clicked()
                        && state.tab != GifModalTab::Gifs
                    {
                        state.tab = GifModalTab::Gifs;
                        state.kind = GiphyKind::Gifs;
                        state.delete_mode = false;
                        state.selected_for_delete.clear();
                        if !state.query.trim().is_empty() {
                            submit_search = true;
                        }
                    }
                });
            });

            // Search input + Search button (remote GIPHY tabs only).
            if state.tab != GifModalTab::Downloaded {
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut state.query)
                            .id(gif_search_input_id())
                            .hint_text(strings.get(StrKey::GifModalSearchHint))
                            .desired_width(GIF_MODAL_WIDTH - 108.0),
                    );
                    if state.focus_search {
                        state.focus_search = false;
                        ui.ctx().memory_mut(|m| m.request_focus(edit.id));
                    }
                    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_search = true;
                    }
                    let can_submit = !state.query.trim().is_empty() && !state.searching;
                    if ui
                        .add_enabled(
                            can_submit,
                            egui::Button::new(strings.get(StrKey::GifModalSearchButton)),
                        )
                        .clicked()
                    {
                        submit_search = true;
                    }
                });

                if submit_search {
                    let trimmed = state.query.trim().to_owned();
                    if !trimmed.is_empty() {
                        out.intent(PanelIntent::SubmitGifSearch {
                            query: trimmed,
                            kind: state.kind,
                            page: 0,
                        });
                    }
                }
            }

            if let Some(err) = state.error.as_deref() {
                ui.add(
                    egui::Label::new(egui::RichText::new(err).color(theme::STATE_WARN_TEXT))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
            }

            if state.downloading_id.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.colored_label(
                        theme::STATE_INFO_TEXT,
                        strings.get(StrKey::GifModalDownloading),
                    );
                });
            }

            ui.separator();

            if state.tab == GifModalTab::Downloaded {
                if !state.downloaded.is_empty() {
                    ui.horizontal(|ui| {
                        if state.delete_mode {
                            ui.label(strings.get(StrKey::GifModalDeleteHint));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button(strings.get(StrKey::GifModalDeleteCancel))
                                        .clicked()
                                    {
                                        state.delete_mode = false;
                                        state.selected_for_delete.clear();
                                    }
                                    let can_confirm = !state.selected_for_delete.is_empty();
                                    if ui
                                        .add_enabled(
                                            can_confirm,
                                            egui::Button::new(
                                                strings.get(StrKey::GifModalDeleteOk),
                                            )
                                            .small(),
                                        )
                                        .clicked()
                                    {
                                        let ids: Vec<String> =
                                            state.selected_for_delete.drain().collect();
                                        for id in &ids {
                                            state.thumbnails.remove(id);
                                        }
                                        state.delete_mode = false;
                                        out.intent(PanelIntent::DeleteDownloadedGifs(ids));
                                    }
                                },
                            );
                        } else {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button(strings.get(StrKey::GifModalDelete))
                                        .clicked()
                                    {
                                        state.delete_mode = true;
                                        state.selected_for_delete.clear();
                                    }
                                },
                            );
                        }
                    });
                } else if state.delete_mode {
                    state.delete_mode = false;
                    state.selected_for_delete.clear();
                }

                let mut want_load_more = false;
                let mut clicked_local: Option<std::path::PathBuf> = None;
                let mut toggled_delete_id: Option<String> = None;
                let mut to_load_local: Vec<(String, std::path::PathBuf)> = Vec::new();
                let shown = state.downloaded_visible_count.min(state.downloaded.len());
                let has_more_local = shown < state.downloaded.len();

                let scroll_output = egui::ScrollArea::vertical()
                    .id_salt("greencam.gif_downloaded_grid")
                    .max_height(GIF_GRID_MAX_HEIGHT)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if state.downloaded.is_empty() {
                            ui.weak(strings.get(StrKey::GifModalNoDownloaded));
                        } else {
                            let mut in_flight_budget = MAX_CONCURRENT_THUMBNAILS
                                .saturating_sub(state.thumbnails_in_flight.len());
                            ui.spacing_mut().item_spacing = egui::vec2(GIF_TILE_GAP, GIF_TILE_GAP);
                            for row in state.downloaded[..shown].chunks(GIF_GRID_COLUMNS) {
                                ui.horizontal(|ui| {
                                    for item in row {
                                        let tex =
                                            state.thumbnails.get(&item.id).and_then(Option::as_ref);
                                        let known = state.thumbnails.contains_key(&item.id);
                                        let loading_thumb =
                                            state.thumbnails_in_flight.contains(&item.id);
                                        if !known && !loading_thumb && in_flight_budget > 0 {
                                            in_flight_budget -= 1;
                                            to_load_local
                                                .push((item.id.clone(), item.path.clone()));
                                        }
                                        let delete_check = state
                                            .delete_mode
                                            .then(|| state.selected_for_delete.contains(&item.id));
                                        let resp = paint_gif_tile(
                                            ui,
                                            &item.id,
                                            1.0,
                                            tex,
                                            loading_thumb || !known,
                                            false,
                                            delete_check,
                                        );
                                        if resp.clicked() {
                                            if state.delete_mode {
                                                toggled_delete_id = Some(item.id.clone());
                                            } else {
                                                clicked_local = Some(item.path.clone());
                                            }
                                        }
                                    }
                                });
                            }
                            ui.add_space(theme::spacing::XS);
                            if has_more_local
                                && ui
                                    .small_button(strings.get(StrKey::GifModalLoadMore))
                                    .clicked()
                            {
                                want_load_more = true;
                            }
                        }
                    });

                if let Some(id) = toggled_delete_id {
                    if !state.selected_for_delete.remove(&id) {
                        state.selected_for_delete.insert(id);
                    }
                }

                for (id, path) in to_load_local {
                    state.thumbnails_in_flight.insert(id.clone());
                    out.intent(PanelIntent::RequestLocalGifThumbnail { id, path });
                }

                if !state.downloaded.is_empty() {
                    let max_scroll =
                        (scroll_output.content_size.y - scroll_output.inner_rect.height()).max(0.0);
                    let near_bottom = scroll_output.state.offset.y > 0.0
                        && max_scroll > 0.0
                        && scroll_output.state.offset.y >= (max_scroll - 48.0).max(0.0);
                    if (want_load_more || near_bottom) && has_more_local {
                        state.downloaded_visible_count =
                            state.downloaded_visible_count.saturating_add(GIF_PAGE_SIZE);
                    }
                }

                if let Some(path) = clicked_local {
                    if let Some((instance_id, param_name)) = state.target.clone() {
                        out.intent(PanelIntent::SelectDownloadedGif {
                            instance_id,
                            param_name,
                            path,
                        });
                    }
                }
            } else {
                // Scrollable 5-column remote GIPHY results grid.
                let mut want_load_more = false;
                let mut clicked_item: Option<GiphyItem> = None;
                let mut to_fetch: Vec<(String, String, String)> = Vec::new();
                let shown = state.visible_count.min(state.results.len());
                let has_more_buffered = shown < state.results.len();
                let can_fetch_next_remote =
                    state.has_more_remote && !state.loading_more && state.error.is_none();

                let scroll_output = egui::ScrollArea::vertical()
                    .id_salt("greencam.gif_search_grid")
                    .max_height(GIF_GRID_MAX_HEIGHT)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if state.searching {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(strings.get(StrKey::GifModalSearching));
                            });
                        } else if state.results.is_empty() {
                            let empty_key = if state.active_query.is_empty() {
                                StrKey::GifModalPromptEmpty
                            } else {
                                StrKey::GifModalNoResults
                            };
                            ui.weak(strings.get(empty_key));
                        } else {
                            let mut in_flight_budget = MAX_CONCURRENT_THUMBNAILS
                                .saturating_sub(state.thumbnails_in_flight.len());
                            ui.spacing_mut().item_spacing = egui::vec2(GIF_TILE_GAP, GIF_TILE_GAP);
                            for row in state.results[..shown].chunks(GIF_GRID_COLUMNS) {
                                ui.horizontal(|ui| {
                                    for item in row {
                                        let tex =
                                            state.thumbnails.get(&item.id).and_then(Option::as_ref);
                                        let known = state.thumbnails.contains_key(&item.id);
                                        let loading_thumb =
                                            state.thumbnails_in_flight.contains(&item.id);
                                        if !known && !loading_thumb && in_flight_budget > 0 {
                                            in_flight_budget -= 1;
                                            to_fetch.push((
                                                item.id.clone(),
                                                item.preview_url.clone(),
                                                item.fallback_preview_url.clone(),
                                            ));
                                        }
                                        let is_downloading = state.downloading_id.as_deref()
                                            == Some(item.id.as_str());
                                        let resp = paint_gif_tile(
                                            ui,
                                            &item.title,
                                            item.aspect_ratio,
                                            tex,
                                            loading_thumb || !known,
                                            is_downloading,
                                            None,
                                        );
                                        if resp.clicked() && state.downloading_id.is_none() {
                                            clicked_item = Some(item.clone());
                                        }
                                    }
                                });
                            }

                            ui.add_space(theme::spacing::XS);
                            if state.loading_more {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.weak(strings.get(StrKey::GifModalLoadingMore));
                                });
                            } else if (has_more_buffered || can_fetch_next_remote)
                                && ui
                                    .small_button(strings.get(StrKey::GifModalLoadMore))
                                    .clicked()
                            {
                                want_load_more = true;
                            }
                        }
                    });

                for (id, preview_url, fallback_url) in to_fetch {
                    state.thumbnails_in_flight.insert(id.clone());
                    out.intent(PanelIntent::RequestGifThumbnail {
                        id,
                        preview_url,
                        fallback_url,
                    });
                }

                if !state.searching && !state.results.is_empty() {
                    let max_scroll =
                        (scroll_output.content_size.y - scroll_output.inner_rect.height()).max(0.0);
                    let near_bottom = scroll_output.state.offset.y > 0.0
                        && max_scroll > 0.0
                        && scroll_output.state.offset.y >= (max_scroll - 48.0).max(0.0);
                    if want_load_more || near_bottom {
                        if has_more_buffered {
                            state.visible_count = state.visible_count.saturating_add(GIF_PAGE_SIZE);
                        }
                        let next_shown = state.visible_count.min(state.results.len());
                        if next_shown >= state.results.len()
                            && can_fetch_next_remote
                            && !state.active_query.is_empty()
                        {
                            out.intent(PanelIntent::SubmitGifSearch {
                                query: state.active_query.clone(),
                                kind: state.kind,
                                page: state.loaded_pages,
                            });
                        }
                    }
                }

                if let Some(item) = clicked_item {
                    if let Some((instance_id, param_name)) = state.target.clone() {
                        out.intent(PanelIntent::SelectGif {
                            instance_id,
                            param_name,
                            item,
                        });
                    }
                }
            }

            ui.separator();
            ui.horizontal(|ui| {
                ui.weak(strings.get(StrKey::GifModalAttribution));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(strings.get(StrKey::GifModalClose)).clicked() {
                        out.intent(PanelIntent::CloseGifSearch);
                    }
                });
            });
        });

    if modal.should_close() {
        out.intent(PanelIntent::CloseGifSearch);
    }
}

fn paint_gif_tile(
    ui: &mut egui::Ui,
    title: &str,
    aspect_ratio: f32,
    texture: Option<&egui::TextureHandle>,
    loading: bool,
    downloading: bool,
    delete_check: Option<bool>,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(GIF_TILE_WIDTH, GIF_TILE_HEIGHT),
        egui::Sense::click(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, theme::BG_CHROME);
    let ticked = delete_check == Some(true);
    let border_color = if ticked {
        theme::STATE_ERROR
    } else if downloading || resp.hovered() {
        theme::ACCENT_SIGNAL
    } else {
        theme::BORDER_SUBTLE
    };
    painter.rect_stroke(
        rect,
        4.0,
        egui::Stroke::new(
            if ticked || resp.hovered() || downloading {
                1.5
            } else {
                1.0
            },
            border_color,
        ),
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink(3.0);
    if let Some(tex) = texture {
        let tex_size = tex.size_vec2();
        let aspect = if tex_size.y > 0.0 {
            tex_size.x / tex_size.y
        } else {
            aspect_ratio.max(0.25)
        };
        let (draw_w, draw_h) = if inner.width() / inner.height() > aspect {
            (inner.height() * aspect, inner.height())
        } else {
            (inner.width(), inner.width() / aspect)
        };
        let img_rect = egui::Rect::from_center_size(inner.center(), egui::vec2(draw_w, draw_h));
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        painter.image(tex.id(), img_rect, uv, egui::Color32::WHITE);
    } else if loading {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.centered_and_justified(|ui| {
            ui.spinner();
        });
    } else {
        painter.text(
            inner.center(),
            egui::Align2::CENTER_CENTER,
            title,
            theme::body_font(),
            theme::TEXT_SECONDARY,
        );
    }

    if downloading {
        painter.rect_filled(rect, 4.0, egui::Color32::from_black_alpha(140));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.centered_and_justified(|ui| {
            ui.spinner();
        });
    }

    if let Some(checked) = delete_check {
        let box_size = 18.0;
        let box_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - box_size - 6.0, rect.top() + 6.0),
            egui::vec2(box_size, box_size),
        );
        let fill = if checked {
            theme::STATE_ERROR
        } else {
            egui::Color32::from_black_alpha(170)
        };
        let stroke = if checked {
            theme::STATE_ERROR
        } else {
            theme::TEXT_SECONDARY
        };
        painter.rect_filled(box_rect, 3.0, fill);
        painter.rect_stroke(
            box_rect,
            3.0,
            egui::Stroke::new(1.5, stroke),
            egui::StrokeKind::Inside,
        );
        if checked {
            let p1 = egui::pos2(box_rect.left() + 4.0, box_rect.center().y + 0.5);
            let p2 = egui::pos2(box_rect.center().x - 1.0, box_rect.bottom() - 4.5);
            let p3 = egui::pos2(box_rect.right() - 3.5, box_rect.top() + 4.5);
            painter.line_segment([p1, p2], egui::Stroke::new(2.0, egui::Color32::WHITE));
            painter.line_segment([p2, p3], egui::Stroke::new(2.0, egui::Color32::WHITE));
        }
    }

    resp.on_hover_text(title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::effect::AppEffect;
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
        let ctx = egui::Context::default();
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
        let ctx = egui::Context::default();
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
        let ctx = egui::Context::default();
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
        let ctx = egui::Context::default();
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
