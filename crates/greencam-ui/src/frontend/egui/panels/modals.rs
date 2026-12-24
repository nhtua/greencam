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
            let mut unsupported = false;
            if let Some(report) = &state.report {
                all_ready = report.all_ready();
                unsupported = matches!(
                    report.distro,
                    greencam_io::DistroFamily::DebianUbuntu
                        | greencam_io::DistroFamily::FedoraRhel
                        | greencam_io::DistroFamily::Unknown
                );
                egui::Grid::new("greencam.setup_diag_grid")
                    .num_columns(2)
                    .spacing([theme::spacing::LG, theme::spacing::XS])
                    .show(ui, |ui| {
                        ui.weak(strings.get(StrKey::SetupModalOsLabel));
                        let os_text = if report.distro_id.is_empty() {
                            report.distro.to_string()
                        } else {
                            format!("{} ({})", report.distro, report.distro_id)
                        };
                        ui.label(os_text);
                        ui.end_row();

                        ui.weak(strings.get(StrKey::SetupModalKernelLabel));
                        ui.monospace(&report.kernel_release);
                        ui.end_row();

                        ui.weak(strings.get(StrKey::SetupModalGpuLabel));
                        ui.label(report.gpu_vendor.to_string());
                        ui.end_row();

                        ui.weak(strings.get(StrKey::SetupModalVcamLabel));
                        status_badge(ui, strings, report.v4l2loopback_ready);
                        ui.end_row();

                        ui.weak(strings.get(StrKey::SetupModalOrtLabel));
                        status_badge(ui, strings, report.onnxruntime_ready);
                        ui.end_row();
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
#[derive(Clone, Debug, Default)]
pub struct ModelManagerModalState {
    pub open: bool,
    pub selected_model_id: String,
    pub pending_delete: bool,
}

impl ModelManagerModalState {
    /// Opens the modal, selecting `model_id` or the first catalog entry if empty.
    pub fn open_for(&mut self, model_id: Option<String>) {
        if let Some(id) = model_id {
            self.selected_model_id = id;
            self.pending_delete = false;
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

            ui.horizontal_wrapped(|ui| {
                for item in DOWNLOADABLE_CATALOG.iter().filter(|e| e.visible_in_ui) {
                    let selected = item.id == selected_id;
                    if ui.selectable_label(selected, item.display_name).clicked() && !selected {
                        state.selected_model_id = item.id.to_owned();
                        state.pending_delete = false;
                    }
                }
                let rvm_selected = selected_id == RVM_GUIDED_DESCRIPTOR.id;
                if ui
                    .selectable_label(rvm_selected, strings.get(StrKey::RvmCardTitle))
                    .clicked()
                    && !rvm_selected
                {
                    state.selected_model_id = RVM_GUIDED_DESCRIPTOR.id.to_owned();
                    state.pending_delete = false;
                }
                let custom_selected = selected_id == CUSTOM_MODEL_ID;
                if ui
                    .selectable_label(custom_selected, strings.get(StrKey::ModelModalCustomTitle))
                    .clicked()
                    && !custom_selected
                {
                    state.selected_model_id = CUSTOM_MODEL_ID.to_owned();
                    state.pending_delete = false;
                }
            });
            ui.separator();

            let requires_onnxsim =
                catalog_entry.is_some_and(|e| e.requires_onnxsim) || is_rvm || is_custom;

            if let Some(entry) = catalog_entry {
                let tier_key = match entry.tier {
                    ModelTier::Quality => StrKey::ModelTierBestQuality,
                    ModelTier::BalancedFast => StrKey::ModelTierFast,
                    ModelTier::Balanced => StrKey::ModelTierBalanced,
                    ModelTier::LowTierCpu => StrKey::ModelTierLowTier,
                };
                let mb = entry.expected_size_bytes / 1_000_000;

                egui::Grid::new("greencam.model_manager_grid")
                    .num_columns(2)
                    .spacing([theme::spacing::LG, theme::spacing::XS])
                    .show(ui, |ui| {
                        ui.weak(strings.get(StrKey::ModelModalTierLabel));
                        ui.label(strings.get(tier_key));
                        ui.end_row();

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
                egui::Grid::new("greencam.model_manager_grid")
                    .num_columns(2)
                    .spacing([theme::spacing::LG, theme::spacing::XS])
                    .show(ui, |ui| {
                        ui.weak(strings.get(StrKey::ModelModalTierLabel));
                        let rvm_tier_key = match RVM_GUIDED_DESCRIPTOR.tier {
                            ModelTier::Quality => StrKey::ModelTierBestQuality,
                            ModelTier::Balanced => StrKey::ModelTierBalanced,
                            ModelTier::BalancedFast => StrKey::ModelTierFast,
                            ModelTier::LowTierCpu => StrKey::ModelTierLowTier,
                        };
                        ui.label(strings.get(rvm_tier_key));
                        ui.end_row();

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
                ui.add_space(theme::spacing::XS);
                ui.weak(strings.get(StrKey::ModelModalLogsLabel));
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

            if let ModelDownloadState::Failed(err) = &dl_state {
                ui.add_space(theme::spacing::SM);
                ui.add(
                    egui::Label::new(egui::RichText::new(err).color(theme::STATE_ERROR_TEXT))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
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
                        out.command(UiCommand::ConvertModel(selected_id.clone()));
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
        assert!(nodes.iter().any(|(t, _)| t == "BiRefNet-lite"));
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
}
