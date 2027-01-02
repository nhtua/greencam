//! Guided AI Model Manager and System Dependencies Setup modals.
//!
//! Flat sibling of `modals.rs` so `string_table_lint` scans this file directly.

use crate::app::command::{ModelPickerTarget, UiCommand};
use crate::app::controller::AppController;
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::port::ModelDownloadState;
use crate::app::view_model::UiViewModel;
use crate::frontend::egui::panels::PanelOut;
use crate::frontend::egui::theme;
use crate::frontend::egui::widgets::{
    self, elevated_card, paint_inner_top_shadow, paint_outer_rim, paint_rounded_vertical_gradient,
    paint_top_catchlight, segmented_tabs, sheet_frame, sunken_well, tactile_button,
    tactile_capsule_button, ButtonTone,
};
use greencam_ai::catalog::{
    lookup_downloadable, ModelTier, DOWNLOADABLE_CATALOG, RVM_GUIDED_DESCRIPTOR,
};
use greencam_io::{preview_install_command, SetupEvent, SetupResult, SystemDepsReport};

use super::modals::BACKDROP;

fn sheet_title(ui: &mut egui::Ui, text: &str, palette: &theme::ThemePalette) {
    let mut font = theme::semibold_font();
    font.size = 16.0;
    ui.label(
        egui::RichText::new(text)
            .font(font)
            .color(palette.text_primary),
    );
}

fn card_title(ui: &mut egui::Ui, text: &str, palette: &theme::ThemePalette) {
    let mut font = theme::semibold_font();
    font.size = 15.0;
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(font)
                .color(palette.text_primary),
        )
        .wrap_mode(egui::TextWrapMode::Wrap),
    );
}

fn muted_key_label(ui: &mut egui::Ui, text: &str, palette: &theme::ThemePalette) {
    ui.label(
        egui::RichText::new(text)
            .font(theme::body_font())
            .color(palette.text_secondary),
    );
}

fn status_pill(ui: &mut egui::Ui, text: &str, fg: egui::Color32, bg: egui::Color32) {
    let font = theme::caption_font();
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, fg);
    let desired = egui::vec2(galley.size().x + 14.0, (galley.size().y + 6.0).max(20.0));
    let (rect, _resp) = ui.allocate_exact_size(desired, egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let radius = rect.height() * 0.5;
        ui.painter().rect_filled(rect, radius, bg);
        let text_pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, fg);
    }
}

fn sunken_progress_bar(ui: &mut egui::Ui, fraction: f32, text: &str, animate: bool) {
    let resolved = theme::resolved_theme(ui.ctx());
    let palette = resolved.palette;
    let clamped = fraction.clamp(0.0, 1.0);
    let desired_h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), desired_h),
        egui::Sense::hover(),
    );
    if !text.is_empty() {
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::ProgressIndicator, ui.is_enabled(), text)
        });
    }
    if !ui.is_rect_visible(rect) || rect.width() <= 0.0 {
        return;
    }

    let painter = ui.painter();
    let radius = theme::RADIUS_WELL;
    painter.rect_filled(rect, radius, palette.bg_sunken);
    paint_inner_top_shadow(
        painter,
        rect,
        radius,
        egui::Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 0x1A),
    );
    paint_outer_rim(painter, rect, radius, palette.rim_outer);

    let fill_w = rect.width() * clamped;
    let fill_rect = egui::Rect::from_min_size(rect.min, egui::vec2(fill_w, rect.height()));
    if fill_w > 1.0 {
        paint_rounded_vertical_gradient(
            painter,
            fill_rect,
            radius.min(fill_w * 0.5),
            palette.pine_grad_top,
            palette.pine_grad_bottom,
        );
        paint_top_catchlight(
            painter,
            fill_rect,
            radius.min(fill_w * 0.5),
            egui::Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x33),
        );
    }

    if !text.is_empty() {
        let galley = painter.layout_no_wrap(
            text.to_owned(),
            theme::caption_font(),
            egui::Color32::PLACEHOLDER,
        );
        let text_pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter_at(rect)
            .galley(text_pos, galley.clone(), palette.text_primary);
        if fill_w > 1.0 {
            ui.painter_at(fill_rect)
                .galley(text_pos, galley, egui::Color32::WHITE);
        }
    }

    if animate && !resolved.reduce_motion {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
}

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

    let palette = theme::palette_for(ui.ctx());
    let warn_fg = ui.visuals().warn_fg_color;
    let error_fg = ui.visuals().error_fg_color;

    let modal = egui::Modal::new(system_setup_modal_id())
        .frame(sheet_frame(ui.ctx(), None))
        .backdrop_color(BACKDROP)
        .show(ui.ctx(), |ui| {
            ui.set_min_width(500.0);
            ui.set_max_width(600.0);

            sheet_title(ui, strings.get(StrKey::SetupModalTitle), &palette);
            ui.add_space(theme::spacing::XS);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::SetupModalIntro))
                        .color(palette.text_secondary),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(theme::spacing::MD);

            let mut all_ready = false;
            let mut needs_elevation = false;
            let mut unsupported = false;
            if let Some(report) = &state.report {
                all_ready = report.all_ready();
                needs_elevation = report.needs_elevation();
                // Blocked-only (Python needs a missing Homebrew, nothing else to
                // do) also hides Install; the Homebrew hint stays.
                unsupported = !report.recipe_available || report.install_blocked();
                elevated_card(ui, theme::CARD_PADDING, false, |ui| {
                    ui.set_width(ui.available_width());
                    egui::Grid::new("greencam.setup_diag_grid")
                        .num_columns(2)
                        .spacing([theme::spacing::LG, theme::spacing::SM])
                        .show(ui, |ui| {
                            muted_key_label(ui, strings.get(StrKey::SetupModalOsLabel), &palette);
                            ui.label(
                                egui::RichText::new(&report.os_label).color(palette.text_primary),
                            );
                            ui.end_row();

                            if !report.kernel_release.is_empty() {
                                muted_key_label(
                                    ui,
                                    strings.get(StrKey::SetupModalKernelLabel),
                                    &palette,
                                );
                                ui.label(
                                    egui::RichText::new(&report.kernel_release)
                                        .font(theme::mono_font())
                                        .color(palette.text_primary),
                                );
                                ui.end_row();
                            }

                            muted_key_label(ui, strings.get(StrKey::SetupModalGpuLabel), &palette);
                            ui.label(
                                egui::RichText::new(report.gpu_vendor.to_string())
                                    .color(palette.text_primary),
                            );
                            ui.end_row();

                            if report.vcam_required {
                                muted_key_label(
                                    ui,
                                    strings.get(StrKey::SetupModalVcamLabel),
                                    &palette,
                                );
                                status_badge(ui, strings, report.v4l2loopback_ready);
                                ui.end_row();
                            }

                            muted_key_label(ui, &strings.setup_ort_label(), &palette);
                            status_badge(ui, strings, report.onnxruntime_ready);
                            ui.end_row();

                            muted_key_label(
                                ui,
                                strings.get(StrKey::SetupModalPythonLabel),
                                &palette,
                            );
                            status_badge(ui, strings, report.python_ready);
                            ui.end_row();

                            muted_key_label(
                                ui,
                                strings.get(StrKey::SetupModalPythonToolsLabel),
                                &palette,
                            );
                            status_badge(ui, strings, report.python_tools_ready);
                            ui.end_row();
                        });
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
                elevated_card(ui, theme::spacing::MD, false, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(egui::RichText::new(strings.get(msg_key)).color(warn_fg))
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    ui.add_space(theme::spacing::XS);
                    let install_cmd = strings.get(cmd_key);
                    sunken_well(ui, theme::spacing::SM, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(install_cmd)
                                        .font(theme::mono_font())
                                        .color(palette.text_secondary),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                            if tactile_button(
                                ui,
                                strings.get(StrKey::ActionCopy),
                                ButtonTone::Secondary,
                            )
                            .clicked()
                            {
                                out.intent(
                                    crate::frontend::egui::panels::PanelIntent::CopyCommand(
                                        install_cmd.to_owned(),
                                    ),
                                );
                            }
                        });
                    });
                });
            }

            if let Some(cmd) = state.command_preview.clone() {
                ui.add_space(theme::spacing::SM);
                ui.collapsing(strings.get(StrKey::SetupModalCommandLabel), |ui| {
                    sunken_well(ui, theme::spacing::SM, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&cmd)
                                    .font(theme::mono_font())
                                    .color(palette.text_secondary),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        ui.add_space(theme::spacing::XS);
                        if tactile_button(
                            ui,
                            strings.get(StrKey::ActionCopy),
                            ButtonTone::Secondary,
                        )
                        .clicked()
                        {
                            out.intent(crate::frontend::egui::panels::PanelIntent::CopyCommand(
                                cmd,
                            ));
                        }
                    });
                });
            }

            let mut submit_install = false;
            if !all_ready && !unsupported && !state.running {
                ui.add_space(theme::spacing::SM);
                if needs_elevation {
                    elevated_card(ui, theme::spacing::MD, false, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            egui::RichText::new(strings.get(StrKey::SetupModalPasswordLabel))
                                .font(theme::semibold_font())
                                .color(palette.text_primary),
                        );
                        ui.add_space(theme::spacing::XS);
                        let mut pw_submitted = false;
                        sunken_well(ui, 6.0, |ui| {
                            let pw_resp = ui.add(
                                egui::TextEdit::singleline(&mut state.password)
                                    .password(true)
                                    .frame(egui::Frame::NONE)
                                    .desired_width(f32::INFINITY)
                                    .hint_text(strings.get(StrKey::SetupModalPasswordHint)),
                            );
                            if pw_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                pw_submitted = true;
                            }
                        });
                        if pw_submitted {
                            submit_install = true;
                        }
                    });
                } else {
                    ui.label(
                        egui::RichText::new(strings.get(StrKey::SetupModalNoPasswordNote))
                            .font(theme::caption_font())
                            .color(palette.text_muted),
                    );
                }
            }

            if state.running || !state.logs.is_empty() {
                ui.add_space(theme::spacing::SM);
                let stage_text = if state.stage.is_empty() && state.running {
                    strings.get(StrKey::SetupModalInstalling)
                } else {
                    state.stage.as_str()
                };
                sunken_progress_bar(ui, state.progress, stage_text, state.running);
            }

            if !state.logs.is_empty() {
                ui.add_space(theme::spacing::XS);
                ui.label(
                    egui::RichText::new(strings.get(StrKey::SetupModalLogsLabel))
                        .font(theme::caption_font())
                        .color(palette.text_secondary),
                );
                sunken_well(ui, theme::spacing::SM, |ui| {
                    ui.set_width(ui.available_width());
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
                                            .color(palette.text_secondary),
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
                        (palette.accent_signal_text, message.clone())
                    }
                    SetupResult::AlreadyReady => (palette.accent_signal_text, result.summary()),
                    SetupResult::Cancelled | SetupResult::Unsupported { .. } => {
                        (warn_fg, result.summary())
                    }
                    SetupResult::Failed { message } => (error_fg, message.clone()),
                };
                elevated_card(ui, theme::spacing::MD, false, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(egui::RichText::new(text).color(color))
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                });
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
                    if tactile_capsule_button(ui, strings.get(btn_key), ButtonTone::Primary)
                        .clicked()
                    {
                        submit_install = true;
                    }
                }
                if ui
                    .add_enabled_ui(!state.running, |ui| {
                        tactile_button(
                            ui,
                            strings.get(StrKey::SetupModalReprobe),
                            ButtonTone::Secondary,
                        )
                    })
                    .inner
                    .clicked()
                {
                    out.intent(crate::frontend::egui::panels::PanelIntent::ReprobeSystemSetup);
                }
                if ui
                    .add_enabled_ui(!state.running, |ui| {
                        tactile_button(
                            ui,
                            strings.get(StrKey::SetupModalClose),
                            ButtonTone::Secondary,
                        )
                    })
                    .inner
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

    widgets::paint_top_catchlight(
        ui.painter(),
        modal.response.rect,
        theme::RADIUS_STAGE,
        palette.rim_specular,
    );

    if modal.should_close() && !state.running {
        out.intent(crate::frontend::egui::panels::PanelIntent::CloseSystemSetup);
    }
}

fn status_badge(ui: &mut egui::Ui, strings: &StringTable, ready: bool) {
    let palette = theme::palette_for(ui.ctx());
    let (fg, bg, key) = if ready {
        (
            palette.accent_signal_text,
            palette.state_ok_bg,
            StrKey::SetupModalReady,
        )
    } else {
        (
            ui.visuals().warn_fg_color,
            palette.state_warn_bg,
            StrKey::SetupModalMissing,
        )
    };
    status_pill(ui, strings.get(key), fg, bg);
}

pub(super) const CUSTOM_MODEL_ID: &str = "custom";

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

    let palette = theme::palette_for(ui.ctx());
    let warn_fg = ui.visuals().warn_fg_color;
    let error_fg = ui.visuals().error_fg_color;

    let modal = egui::Modal::new(model_manager_modal_id())
        .frame(sheet_frame(ui.ctx(), None))
        .backdrop_color(BACKDROP)
        .show(ui.ctx(), |ui| {
            ui.set_min_width(540.0);
            ui.set_max_width(660.0);

            sheet_title(ui, strings.get(StrKey::ModelModalTitle), &palette);
            ui.add_space(theme::spacing::XS);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::ModelModalIntro))
                        .color(palette.text_secondary),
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

            let mut selected_idx = ordered_tabs
                .iter()
                .position(|(_, tab_id, _)| *tab_id == selected_id)
                .unwrap_or(0);
            let tab_items: Vec<(usize, &str)> = ordered_tabs
                .iter()
                .enumerate()
                .map(|(i, (_, _, label))| (i, *label))
                .collect();
            if segmented_tabs(ui, &mut selected_idx, &tab_items) {
                let (_, ref new_id, _) = ordered_tabs[selected_idx];
                if *new_id != state.selected_model_id {
                    state.selected_model_id.clone_from(new_id);
                    state.pending_delete = false;
                    state.logs_copied_at = None;
                }
            }
            ui.add_space(theme::spacing::MD);

            let requires_onnxsim =
                catalog_entry.is_some_and(|e| e.requires_onnxsim) || is_rvm || is_custom;

            elevated_card(ui, theme::CARD_PADDING, active, |ui| {
                ui.set_width(ui.available_width());
                if let Some(entry) = catalog_entry {
                    let mb = entry.expected_size_bytes / 1_000_000;

                    card_title(ui, entry.display_name, &palette);
                    ui.add_space(theme::spacing::SM);

                    egui::Grid::new("greencam.model_manager_grid")
                        .num_columns(2)
                        .spacing([theme::spacing::LG, theme::spacing::SM])
                        .show(ui, |ui| {
                            muted_key_label(
                                ui,
                                strings.get(StrKey::ModelModalLicenseLabel),
                                &palette,
                            );
                            ui.label(
                                egui::RichText::new(entry.license).color(palette.text_primary),
                            );
                            ui.end_row();

                            muted_key_label(
                                ui,
                                strings.get(StrKey::ModelModalInputLabel),
                                &palette,
                            );
                            ui.label(
                                egui::RichText::new(format!(
                                    "{}×{}",
                                    entry.input_width, entry.input_height
                                ))
                                .font(theme::mono_font())
                                .color(palette.text_primary),
                            );
                            ui.end_row();

                            muted_key_label(ui, strings.get(StrKey::ModelModalSizeLabel), &palette);
                            ui.label(
                                egui::RichText::new(format!("~{mb} MB"))
                                    .font(theme::mono_font())
                                    .color(palette.text_primary),
                            );
                            ui.end_row();

                            muted_key_label(
                                ui,
                                strings.get(StrKey::ModelModalOptimizeLabel),
                                &palette,
                            );
                            let opt_key = if entry.requires_onnxsim {
                                StrKey::ModelModalOptimizeOnnxsim
                            } else {
                                StrKey::ModelModalOptimizeNone
                            };
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(strings.get(opt_key))
                                        .color(palette.text_primary),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                            ui.end_row();

                            muted_key_label(
                                ui,
                                strings.get(StrKey::ModelModalStatusLabel),
                                &palette,
                            );
                            model_status_badge(ui, strings, &dl_state, active);
                            ui.end_row();
                        });

                    if let Some(license_notice) = entry.license_notice {
                        ui.add_space(theme::spacing::SM);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(license_notice)
                                    .font(theme::caption_font())
                                    .color(palette.text_muted),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                    if let Some(license_url) = entry.license_url {
                        ui.hyperlink_to("View DINOv3 License (LICENSE.md)", license_url);
                    }

                    if entry.requires_dgpu
                        && (vm.cpu_ep_clamped || !vm.ai_telemetry.gpu_provider_available)
                    {
                        ui.add_space(theme::spacing::SM);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(
                                    strings.get(StrKey::ModelSuitabilityDgpuWarning),
                                )
                                .color(warn_fg),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    } else if matches!(entry.tier, ModelTier::Balanced | ModelTier::BalancedFast)
                        && vm.cpu_ep_clamped
                    {
                        ui.add_space(theme::spacing::SM);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(
                                    strings.get(StrKey::ModelSuitabilityBalancedWarning),
                                )
                                .color(warn_fg),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                } else if is_rvm {
                    card_title(ui, strings.get(StrKey::RvmCardTitle), &palette);
                    ui.add_space(theme::spacing::SM);

                    egui::Grid::new("greencam.model_manager_grid")
                        .num_columns(2)
                        .spacing([theme::spacing::LG, theme::spacing::SM])
                        .show(ui, |ui| {
                            muted_key_label(
                                ui,
                                strings.get(StrKey::ModelModalLicenseLabel),
                                &palette,
                            );
                            ui.label(
                                egui::RichText::new(RVM_GUIDED_DESCRIPTOR.license)
                                    .color(palette.text_primary),
                            );
                            ui.end_row();

                            muted_key_label(
                                ui,
                                strings.get(StrKey::ModelModalInputLabel),
                                &palette,
                            );
                            ui.label(
                                egui::RichText::new(
                                    strings.get(StrKey::ModelModalRvmInputResolutions),
                                )
                                .font(theme::mono_font())
                                .color(palette.text_primary),
                            );
                            ui.end_row();

                            muted_key_label(
                                ui,
                                strings.get(StrKey::ModelModalOptimizeLabel),
                                &palette,
                            );
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(
                                        strings.get(StrKey::ModelModalOptimizeAutoImport),
                                    )
                                    .color(palette.text_primary),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                            ui.end_row();

                            muted_key_label(
                                ui,
                                strings.get(StrKey::ModelModalStatusLabel),
                                &palette,
                            );
                            model_status_badge(ui, strings, &dl_state, active);
                            ui.end_row();
                        });
                    ui.add_space(theme::spacing::SM);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(strings.get(StrKey::RvmAttribution))
                                .font(theme::caption_font())
                                .color(palette.text_muted),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(strings.get(StrKey::RvmLicenseNotice))
                                .color(palette.text_secondary),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(strings.get(StrKey::RvmRecommendedFiles))
                                .font(theme::caption_font())
                                .color(palette.text_muted),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    if let Some(path) = local_path {
                        let fname = path
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        ui.add_space(theme::spacing::XS);
                        sunken_well(ui, theme::spacing::SM, |ui| {
                            ui.label(
                                egui::RichText::new(fname)
                                    .font(theme::mono_font())
                                    .color(palette.text_primary),
                            );
                        });
                    }
                } else {
                    egui::Grid::new("greencam.model_manager_grid")
                        .num_columns(2)
                        .spacing([theme::spacing::LG, theme::spacing::SM])
                        .show(ui, |ui| {
                            muted_key_label(
                                ui,
                                strings.get(StrKey::ModelModalLicenseLabel),
                                &palette,
                            );
                            ui.label(
                                egui::RichText::new(strings.get(StrKey::ModelModalCustomLicense))
                                    .color(palette.text_primary),
                            );
                            ui.end_row();

                            muted_key_label(
                                ui,
                                strings.get(StrKey::ModelModalOptimizeLabel),
                                &palette,
                            );
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(
                                        strings.get(StrKey::ModelModalOptimizeAutoImport),
                                    )
                                    .color(palette.text_primary),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                            ui.end_row();

                            muted_key_label(
                                ui,
                                strings.get(StrKey::ModelModalStatusLabel),
                                &palette,
                            );
                            model_status_badge(ui, strings, &dl_state, active);
                            ui.end_row();
                        });
                    ui.add_space(theme::spacing::SM);
                    if let Some(path) = local_path {
                        let fname = path
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        sunken_well(ui, theme::spacing::SM, |ui| {
                            ui.label(
                                egui::RichText::new(fname)
                                    .font(theme::mono_font())
                                    .color(palette.text_primary),
                            );
                        });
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
                            ui.add_space(theme::spacing::SM);
                            egui::Grid::new("greencam.model_manager_export_opts")
                                .num_columns(2)
                                .spacing([theme::spacing::LG, theme::spacing::SM])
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
                        ui.label(
                            egui::RichText::new(strings.get(StrKey::CustomOnnxNone))
                                .color(palette.text_muted),
                        );
                    }
                }
            });

            if let Some(err) = ctrl.model_error() {
                ui.add_space(theme::spacing::SM);
                ui.add(
                    egui::Label::new(egui::RichText::new(err).color(error_fg))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
                if super::is_dependency_error(err) && super::install_deps_button(ui, strings) {
                    out.intent(crate::frontend::egui::panels::PanelIntent::LaunchVcamSetupHelper);
                }
            }

            if requires_onnxsim {
                ui.add_space(theme::spacing::SM);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(strings.get(StrKey::ModelModalHeavyConvertWarning))
                            .color(warn_fg),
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
                    sunken_progress_bar(ui, raw_frac * cap, &text, true);
                }
                ModelDownloadState::Verifying => {
                    ui.add_space(theme::spacing::SM);
                    sunken_progress_bar(ui, 0.62, strings.get(StrKey::ModelStateVerifying), true);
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
                    sunken_progress_bar(ui, progress, text, true);
                }
                ModelDownloadState::Installed if !logs.is_empty() => {
                    ui.add_space(theme::spacing::SM);
                    let text = if active {
                        strings.get(StrKey::ModelStateActive)
                    } else {
                        strings.get(StrKey::SetupModalReady)
                    };
                    sunken_progress_bar(ui, 1.0, text, false);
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

                ui.add_space(theme::spacing::SM);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(strings.get(StrKey::ModelModalLogsLabel))
                            .font(theme::caption_font())
                            .color(palette.text_secondary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let copy_label = strings.get(if copied_feedback {
                            StrKey::FeedbackCopied
                        } else {
                            StrKey::ActionCopy
                        });
                        if tactile_button(ui, copy_label, ButtonTone::Secondary)
                            .on_hover_text(strings.get(StrKey::ActionCopy))
                            .clicked()
                        {
                            ui.ctx().copy_text(log_text.clone());
                            state.logs_copied_at = Some(now);
                        }
                    });
                });
                ui.add_space(theme::spacing::XS);
                sunken_well(ui, theme::spacing::SM, |ui| {
                    ui.set_width(ui.available_width());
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
                                    .text_color(palette.text_secondary)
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
                    egui::Label::new(egui::RichText::new(err).color(error_fg))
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
                    if tactile_button(
                        ui,
                        strings.get(StrKey::ModelActionCancel),
                        ButtonTone::Secondary,
                    )
                    .clicked()
                    {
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
                            if tactile_capsule_button(ui, strings.get(key), ButtonTone::Primary)
                                .clicked()
                            {
                                out.command(UiCommand::DownloadModel(entry.id.to_owned()));
                            }
                        }
                        ModelDownloadState::Installed => {
                            if active {
                                if tactile_button(
                                    ui,
                                    strings.get(StrKey::ModelActionDisable),
                                    ButtonTone::Secondary,
                                )
                                .clicked()
                                {
                                    out.command(UiCommand::SelectModel(String::new()));
                                }
                            } else if tactile_capsule_button(
                                ui,
                                strings.get(StrKey::ModelActionUse),
                                ButtonTone::Primary,
                            )
                            .clicked()
                            {
                                out.command(UiCommand::SelectModel(entry.id.to_owned()));
                            }
                            if state.pending_delete {
                                if tactile_button(
                                    ui,
                                    strings.get(StrKey::ModelActionConfirm),
                                    ButtonTone::Warning,
                                )
                                .clicked()
                                {
                                    out.command(UiCommand::DeleteModel(entry.id.to_owned()));
                                    state.pending_delete = false;
                                }
                                if tactile_button(
                                    ui,
                                    strings.get(StrKey::ModelActionCancel),
                                    ButtonTone::Secondary,
                                )
                                .clicked()
                                {
                                    state.pending_delete = false;
                                }
                            } else if tactile_button(
                                ui,
                                strings.get(StrKey::ModelActionDelete),
                                ButtonTone::Secondary,
                            )
                            .clicked()
                            {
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
                    if is_rvm
                        && tactile_button(
                            ui,
                            strings.get(StrKey::RvmGoToDownload),
                            ButtonTone::Secondary,
                        )
                        .clicked()
                    {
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
                    if tactile_capsule_button(ui, strings.get(import_key), ButtonTone::Primary)
                        .clicked()
                    {
                        out.command(UiCommand::RequestModelFilePick(picker_target));
                    }
                    if local_path.is_some()
                        && tactile_button(
                            ui,
                            strings.get(StrKey::ModelActionConvert),
                            ButtonTone::Secondary,
                        )
                        .clicked()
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
                            if tactile_button(
                                ui,
                                strings.get(StrKey::ModelActionDisable),
                                ButtonTone::Secondary,
                            )
                            .clicked()
                            {
                                out.command(UiCommand::SelectModel(String::new()));
                            }
                        } else if tactile_capsule_button(
                            ui,
                            strings.get(StrKey::ModelActionUse),
                            ButtonTone::Primary,
                        )
                        .clicked()
                        {
                            out.command(UiCommand::SelectModel(selected_id.clone()));
                        }
                        if state.pending_delete {
                            if tactile_button(
                                ui,
                                strings.get(StrKey::ModelActionConfirm),
                                ButtonTone::Warning,
                            )
                            .clicked()
                            {
                                out.command(UiCommand::DeleteModel(selected_id.clone()));
                                state.pending_delete = false;
                            }
                            if tactile_button(
                                ui,
                                strings.get(StrKey::ModelActionCancel),
                                ButtonTone::Secondary,
                            )
                            .clicked()
                            {
                                state.pending_delete = false;
                            }
                        } else if tactile_button(
                            ui,
                            strings.get(StrKey::ModelActionDelete),
                            ButtonTone::Secondary,
                        )
                        .clicked()
                        {
                            state.pending_delete = true;
                        }
                    }
                }

                if tactile_button(
                    ui,
                    strings.get(StrKey::ModelModalClose),
                    ButtonTone::Secondary,
                )
                .clicked()
                {
                    out.intent(crate::frontend::egui::panels::PanelIntent::CloseModelManager);
                }
            });
        });

    widgets::paint_top_catchlight(
        ui.painter(),
        modal.response.rect,
        theme::RADIUS_STAGE,
        palette.rim_specular,
    );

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
    let palette = theme::palette_for(ui.ctx());
    match state {
        ModelDownloadState::Installed if active => {
            status_pill(
                ui,
                strings.get(StrKey::ModelStateActive),
                palette.accent_signal_text,
                palette.state_ok_bg,
            );
        }
        ModelDownloadState::Installed => {
            status_pill(
                ui,
                "Installed",
                palette.accent_signal_text,
                palette.state_ok_bg,
            );
        }
        ModelDownloadState::NotInstalled => {
            status_pill(ui, "Not Installed", palette.text_muted, palette.bg_sunken);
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
            status_pill(
                ui,
                &format!("Downloading ({pct}%)"),
                palette.state_info,
                palette.bg_sunken,
            );
        }
        ModelDownloadState::Verifying => {
            status_pill(
                ui,
                strings.get(StrKey::ModelStateVerifying),
                palette.state_info,
                palette.bg_sunken,
            );
        }
        ModelDownloadState::Converting { .. } => {
            status_pill(
                ui,
                strings.get(StrKey::ModelStateConverting),
                palette.state_info,
                palette.bg_sunken,
            );
        }
        ModelDownloadState::Failed(_) => {
            status_pill(
                ui,
                "Failed",
                ui.visuals().error_fg_color,
                palette.state_error_bg,
            );
        }
    }
}
