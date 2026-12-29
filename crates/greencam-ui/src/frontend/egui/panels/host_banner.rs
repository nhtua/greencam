//! Inline I/O Remediation Sub-Row (M5 plan Task 9;
//! [`ui-ux.md`](../../../../../../docs/modules/m5-desktop-ui/ui-ux.md) §4.2):
//! the non-modal strip beneath the Top I/O Bar shown whenever capture or the
//! selected virtual camera is not `Ready` — subject chip, verbatim
//! remediation text, command chip + Copy, the Linux `Check again` +
//! `Command failed?` troubleshooting disclosure, the reserved `Set Up
//! Virtual Camera…` hook — plus the two-phase `GpuDeviceLost` banner, the
//! one-time browser-cache advisory toast, and the Undo toast.
//!
//! Pure presentation: verbatim copy comes from [`StringTable`] via
//! [`AppController::remediation`], phase/trap state from controller
//! accessors, and shell-supplied [`HostBannerCtx`] flags. Zero inline
//! user-facing string literals, zero pipeline / `std::fs` calls.
//!
//! UX-10 (Task 11): the transient toasts (browser advisory, undo, notice)
//! render through [`toast_overlay`], placed by the shell OUT of the banner
//! flow (bottom-right overlay) so their appearance and dismissal never
//! resize the viewport. [`host_banner`] renders only the inline part: the
//! persistent remediation rows and the two-phase GPU banner.

use greencam_core::{HostPlatform, SinkState};

use crate::app::controller::{AppController, GpuBannerPhase};
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::update_check::AvailableUpdate;
use crate::app::view_model::UiViewModel;
use crate::frontend::egui::panels::{PanelIntent, PanelOut};
use crate::frontend::egui::theme;

/// Which host subject a remediation row disambiguates (ui-ux §4.2: the
/// verbatim `05` §5 strings say *"The camera…"* without naming input vs
/// output — the chip carries that).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemediationSubject {
    /// Capture side (`Camera:` chip).
    Camera,
    /// Output side (`Output:` chip).
    Output,
}

/// Shell-supplied state for the sub-row (the frozen `UiViewModel`'s
/// `HostBannerView` is a Task 1 placeholder — see the Task 9 contract note
/// in [`super`]).
pub struct HostBannerCtx<'a> {
    /// Capture-side state; `Some(non-Ready)` renders a `Camera:` row.
    pub camera_state: Option<&'a SinkState>,
    /// Selected-output state; `Some(non-Ready)` renders an `Output:` row.
    pub sink_state: Option<&'a SinkState>,
    /// Host platform (gates the Linux-only `Check again` + troubleshooting).
    pub platform: HostPlatform,
    /// `vcam_setup_helper_available()` — hidden in M5 until packaging ships
    /// the polkit helper (ui-ux §4.2).
    pub vcam_helper_available: bool,
    /// `true` → show the one-time browser-cache advisory toast (shell:
    /// first `Ready` transition while `!browser_advisory_seen`).
    pub browser_advisory: bool,
    /// Pre-formatted undo toast text
    /// ([`StringTable::undo_loaded_toast`]), `None` when no toast is due.
    pub undo_toast: Option<&'a str>,
    /// One-shot notice toast text (e.g. Add Layer failure —
    /// [`StringTable::layer_add_failed`]), `None` when no notice is due. The
    /// shell owns the lifetime (expiry), the toast has no action button.
    pub notice: Option<&'a str>,
    /// `true` → the Copy button shows the 2 s `✓ Copied` feedback (the
    /// shell owns the timer and re-renders).
    pub copied_feedback: bool,
    /// Available newer GitHub release to display inline below the Top I/O Bar.
    pub available_update: Option<&'a AvailableUpdate>,
    /// Monotonic clock (reserved for future toast timers).
    pub now_ms: u64,
}

/// Render the inline remediation sub-row + GPU banner into `ui` (the shell
/// places it directly beneath the Top I/O Bar, part of the I/O region —
/// never modal, never blocking the live preview). The transient toasts are
/// NOT rendered here — the shell draws them through [`toast_overlay`] in
/// the bottom-right overlay (UX-10 / Task 11), out of the banner flow.
pub fn host_banner(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    vm: &UiViewModel,
    ctx: &HostBannerCtx<'_>,
    out: &mut PanelOut,
) {
    for (subject, state) in [
        (RemediationSubject::Camera, ctx.camera_state),
        (RemediationSubject::Output, ctx.sink_state),
    ] {
        // `Ready` and `GpuDeviceLost` rows are covered elsewhere: `Ready`
        // needs no remediation, `GpuDeviceLost` gets the two-phase banner.
        let Some(state) =
            state.filter(|s| !matches!(s, SinkState::Ready | SinkState::GpuDeviceLost))
        else {
            continue;
        };
        remediation_row(ui, controller, strings, subject, state, ctx, out);
    }
    gpu_banner(ui, controller, strings, vm, out);
    if let Some(update) = ctx.available_update {
        update_row(ui, strings, update, out);
    }
}

/// Render the transient toast stack (browser advisory, undo, notice) into
/// `ui` — the shell places this in the dismissible bottom-right overlay,
/// OUT of the banner flow: appearance and dismissal never resize the
/// viewport (UX-10 / Task 11, Review Focus #2). Stack order top → bottom:
/// advisory, undo, notice.
pub fn toast_overlay(
    ui: &mut egui::Ui,
    strings: &StringTable,
    ctx: &HostBannerCtx<'_>,
    out: &mut PanelOut,
) {
    if ctx.browser_advisory {
        browser_advisory_toast(ui, strings, out);
    }
    if let Some(text) = ctx.undo_toast {
        undo_toast(ui, strings, text, out);
    }
    if let Some(text) = ctx.notice {
        notice_toast(ui, text);
    }
}

// ---------------------------------------------------------------------------
// Remediation row
// ---------------------------------------------------------------------------

fn remediation_row(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    subject: RemediationSubject,
    state: &SinkState,
    ctx: &HostBannerCtx<'_>,
    out: &mut PanelOut,
) {
    let frame = egui::Frame::default()
        .fill(theme::BG_CHROME)
        .inner_margin(egui::vec2(theme::spacing::MD, theme::spacing::XS));
    let response = frame.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(theme::spacing::SM, theme::spacing::XS);

            // Subject chip (ui-ux §4.2).
            let chip_key = match subject {
                RemediationSubject::Camera => StrKey::SubjectCamera,
                RemediationSubject::Output => StrKey::SubjectOutput,
            };
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(chip_key))
                        .color(theme::TEXT_PRIMARY)
                        .font(theme::caption_font()),
                )
                .sense(egui::Sense::hover()),
            );

            // Verbatim remediation text (05 §5, byte-for-byte).
            if let Some(text) = controller.remediation(state) {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(text)
                            .color(theme::TEXT_PRIMARY)
                            .font(theme::body_font()),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            }

            // Command chip + Copy button (only when the string carries a
            // command; Copy copies ONLY the command, never the sentence).
            if let Some(text) = controller.remediation(state) {
                if let Some(command) = controller.copyable_command(text) {
                    egui::Frame::default()
                        .fill(theme::BG_SURFACE)
                        .stroke(egui::Stroke::new(1.0, theme::BORDER_STRONG))
                        .inner_margin(egui::vec2(theme::spacing::XS, 2.0))
                        .show(ui, |ui| {
                            ui.monospace(command.clone());
                        });
                    // UX-03 (Task 5): the `Copied` feedback mark is a
                    // painted vector — the spec copy prefixed it with `✓`,
                    // and U+2713 has no glyph in any bundled font. The
                    // button keeps its text label (its AccessKit name),
                    // carries a visible tooltip, and holds the ≥28×28
                    // minimum hit rect.
                    let copy_name = strings.get(StrKey::ActionCopy);
                    let copy_text = if ctx.copied_feedback {
                        strings.get(StrKey::FeedbackCopied)
                    } else {
                        strings.get(StrKey::ActionCopy)
                    };
                    let button = egui::Button::new(copy_text)
                        .min_size(egui::vec2(theme::MIN_HIT_TARGET, theme::MIN_HIT_TARGET));
                    let resp = if ctx.copied_feedback {
                        theme::icon_text_button(
                            ui,
                            true,
                            button,
                            theme::Icon::Check,
                            theme::TEXT_SECONDARY,
                            copy_text,
                        )
                    } else {
                        ui.add(button)
                    };
                    if resp.on_hover_text(copy_name).clicked() {
                        out.intent(PanelIntent::CopyCommand(command));
                    }
                }
            }

            // Linux re-detection button stays inline when space permits.
            if ctx.platform == HostPlatform::Linux
                && matches!(state, SinkState::NeedsSystemInstall { .. })
                && ui.button(strings.get(StrKey::ActionCheckAgain)).clicked()
            {
                out.intent(PanelIntent::CheckAgain);
            }

            // Reserved helper hook stays inline when space permits.
            if ctx.vcam_helper_available
                && ui
                    .button(strings.get(StrKey::ActionSetUpVirtualCamera))
                    .clicked()
            {
                out.intent(PanelIntent::LaunchVcamSetupHelper);
            }
        });

        // Linux troubleshooting disclosure (expands vertically when clicked).
        if ctx.platform == HostPlatform::Linux
            && matches!(state, SinkState::NeedsSystemInstall { .. })
        {
            ui.collapsing(strings.get(StrKey::CommandFailedHeader), |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(strings.get(StrKey::CommandFailedTroubleshooting))
                            .color(theme::TEXT_SECONDARY)
                            .font(theme::mono_font()),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            });
        }

        // Standing caption under every command-bearing row.
        if controller
            .remediation(state)
            .is_some_and(|text| controller.copyable_command(text).is_some())
        {
            ui.colored_label(
                theme::TEXT_MUTED,
                egui::RichText::new(strings.get(StrKey::CopyCaption)).font(theme::caption_font()),
            );
        }
    });

    let rect = response.response.rect;
    let stroke = egui::Stroke::new(1.0, theme::BORDER_SUBTLE);
    let painter = ui.painter();
    painter.line_segment([rect.left_top(), rect.right_top()], stroke);
    painter.line_segment([rect.left_bottom(), rect.right_bottom()], stroke);
}

// ---------------------------------------------------------------------------
// Two-phase GpuDeviceLost banner
// ---------------------------------------------------------------------------

fn gpu_banner(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    vm: &UiViewModel,
    out: &mut PanelOut,
) {
    let phase = controller.gpu_banner_phase();
    if phase == GpuBannerPhase::Hidden {
        return;
    }
    let frame = egui::Frame::default()
        .fill(theme::BG_SURFACE)
        .stroke(egui::Stroke::new(1.0, theme::STATE_WARN))
        .inner_margin(theme::spacing::SM);
    frame.show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(theme::spacing::SM, theme::spacing::XS);
            match phase {
                GpuBannerPhase::Recovering => {
                    ui.colored_label(
                        theme::STATE_INFO_TEXT,
                        egui::RichText::new(format!(
                            "{} {}",
                            strings.get(StrKey::GlyphSpinner),
                            strings.get(StrKey::BannerRecoveringGpu)
                        ))
                        .font(theme::body_font()),
                    );
                    if let Some(text) = controller.remediation(&SinkState::GpuDeviceLost) {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(text).color(theme::TEXT_SECONDARY),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                }
                GpuBannerPhase::Recovered => {
                    // UX-03 (Task 5): the `⚠` glyph is a fallback box —
                    // painted warning triangle beside the plain-text copy,
                    // matching every other warn mark in the app.
                    ui.horizontal(|ui| {
                        let mark = ui
                            .allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover())
                            .1;
                        theme::paint_icon(
                            &ui.painter_at(mark.rect),
                            mark.rect,
                            theme::Icon::TriangleUp,
                            theme::STATE_WARN_TEXT,
                        );
                        ui.colored_label(
                            theme::STATE_WARN_TEXT,
                            egui::RichText::new(strings.get(StrKey::BannerGpuRecovered))
                                .font(theme::body_font()),
                        );
                    });
                    // Any shader trapped ≥ 2 times escalates the copy
                    // (spec §6.6) — trap counts come from the controller.
                    let trapped = vm
                        .layers
                        .iter()
                        .any(|layer| controller.gpu_trap_count(&layer.plugin_id) >= 2);
                    let key = if trapped {
                        StrKey::ActionReEnableMayCrashAgain
                    } else {
                        StrKey::ActionReEnableAll
                    };
                    if ui.button(strings.get(key)).clicked() {
                        out.intent(PanelIntent::ReEnableAll);
                    }
                }
                GpuBannerPhase::Hidden => {}
            }
        });
    });
}

// ---------------------------------------------------------------------------
// Update-available row
// ---------------------------------------------------------------------------

fn update_row(
    ui: &mut egui::Ui,
    strings: &StringTable,
    update: &AvailableUpdate,
    out: &mut PanelOut,
) {
    let icon_size = 18.0;
    let dismiss_size = theme::MIN_HIT_TARGET * 0.5;
    let spacing = theme::spacing::SM;
    let heading_text = strings.update_available_heading(&update.version);
    let current_text = strings.update_available_current(env!("CARGO_PKG_VERSION"));
    let current_rich = egui::RichText::new(current_text.as_str())
        .color(theme::STATE_INFO_TEXT)
        .font(theme::body_font());
    let url_rich = egui::RichText::new(update.url.as_str())
        .color(theme::FOCUS_RING)
        .font(theme::body_font());

    let frame = egui::Frame::default()
        .fill(theme::BG_SURFACE)
        .inner_margin(egui::vec2(theme::spacing::MD, theme::spacing::XS));
    let response = frame.show(ui, |ui| {
        let full_w = ui.available_width();
        ui.set_min_width(full_w);

        let heading_galley = ui.fonts_mut(|f| {
            f.layout_no_wrap(
                heading_text.clone(),
                theme::body_font(),
                theme::STATE_INFO_TEXT,
            )
        });
        let heading_w = heading_galley.size().x + 0.6;
        let current_w = ui.fonts_mut(|f| {
            f.layout_no_wrap(
                current_text.clone(),
                theme::body_font(),
                theme::STATE_INFO_TEXT,
            )
            .size()
            .x
        });
        let url_w = ui.fonts_mut(|f| {
            f.layout_no_wrap(update.url.clone(), theme::body_font(), theme::FOCUS_RING)
                .size()
                .x
        });
        let row_w = icon_size
            + spacing
            + heading_w
            + spacing
            + current_w
            + spacing
            + url_w
            + spacing
            + dismiss_size;
        let pad_left = ((full_w - row_w) * 0.5).max(0.0).floor();

        let render_contents = |ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing = egui::vec2(spacing, theme::spacing::XS);

            // Bouncing orange upward arrow (painted vector; fixed slot prevents text jitter).
            let (slot_rect, _) =
                ui.allocate_exact_size(egui::vec2(icon_size, icon_size), egui::Sense::hover());
            let t = ui.input(|i| i.time) as f32;
            let bounce_y = -((t * std::f32::consts::TAU * 1.5).sin().abs()) * 2.5;
            let icon_rect = slot_rect.translate(egui::vec2(0.0, bounce_y));
            theme::paint_icon(
                &ui.painter_at(slot_rect.expand(4.0)),
                icon_rect,
                theme::Icon::ArrowUp,
                theme::STATE_WARN,
            );
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));

            // Faux-bold heading: epaint 0.35 FontId has no bold weight axis, so
            // overpaint at +0.6 px for crisp bold weight on the bundled font.
            let (heading_rect, heading_resp) = ui.allocate_exact_size(
                egui::vec2(heading_w, heading_galley.size().y),
                egui::Sense::hover(),
            );
            let painter = ui.painter();
            painter.galley(
                heading_rect.min,
                std::sync::Arc::clone(&heading_galley),
                theme::STATE_INFO_TEXT,
            );
            painter.galley(
                heading_rect.min + egui::vec2(0.6, 0.0),
                std::sync::Arc::clone(&heading_galley),
                theme::STATE_INFO_TEXT,
            );
            heading_resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Label, true, heading_text.clone())
            });

            ui.add(egui::Label::new(current_rich).wrap_mode(egui::TextWrapMode::Wrap));
            let link = ui.add(egui::Link::new(url_rich));
            if link.clicked() {
                out.intent(PanelIntent::OpenExternalUrl(update.url.clone()));
            }

            // Compact 14×14 px dismiss button (50% of MIN_HIT_TARGET).
            let (dismiss_rect, dismiss) = ui
                .allocate_exact_size(egui::vec2(dismiss_size, dismiss_size), egui::Sense::click());
            let fill = if dismiss.is_pointer_button_down_on() {
                theme::BG_SURFACE_ACTIVE
            } else if dismiss.hovered() {
                theme::BG_SURFACE_HOVER
            } else {
                theme::BG_CHROME
            };
            ui.painter().rect(
                dismiss_rect,
                egui::CornerRadius::same(3),
                fill,
                egui::Stroke::new(1.0, theme::BORDER_STRONG),
                egui::StrokeKind::Inside,
            );
            theme::paint_icon(
                &ui.painter_at(dismiss_rect),
                dismiss_rect,
                theme::Icon::Cross,
                theme::TEXT_SECONDARY,
            );
            let dismiss = dismiss.on_hover_text(strings.get(StrKey::A11yClose));
            let enabled = dismiss.enabled();
            dismiss.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    enabled,
                    strings.get(StrKey::A11yClose),
                )
            });
            if dismiss.clicked() {
                out.intent(PanelIntent::DismissUpdateBanner(update.tag.clone()));
            }
        };

        if full_w > row_w {
            ui.allocate_ui_with_layout(
                egui::vec2(full_w, theme::MIN_HIT_TARGET),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    if pad_left > 0.0 {
                        ui.add_space(pad_left);
                    }
                    render_contents(ui);
                },
            );
        } else {
            ui.horizontal_wrapped(render_contents);
        }
    });

    // Subtle full-width top and bottom hairlines (no mid-window side box borders).
    let rect = response.response.rect;
    let stroke = egui::Stroke::new(1.0, theme::BORDER_SUBTLE);
    let painter = ui.painter();
    painter.line_segment([rect.left_top(), rect.right_top()], stroke);
    painter.line_segment([rect.left_bottom(), rect.right_bottom()], stroke);
}

// ---------------------------------------------------------------------------
// Toasts
// ---------------------------------------------------------------------------

/// One-time dismissible browser-cache advisory (ui-ux §4.2: bottom-right in
/// the shell layout; the shell decides `ctx.browser_advisory` and persists
/// `browser_advisory_seen`).
fn browser_advisory_toast(ui: &mut egui::Ui, strings: &StringTable, out: &mut PanelOut) {
    let frame = egui::Frame::default()
        .fill(theme::BG_SURFACE)
        .stroke(egui::Stroke::new(1.0, theme::BORDER_STRONG))
        .inner_margin(theme::spacing::SM);
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::BrowserCacheAdvisory))
                        .color(theme::TEXT_SECONDARY)
                        .font(theme::caption_font()),
                )
                .wrap_mode(egui::TextWrapMode::Extend),
            );
            // UX-03 (Task 5): icon-only dismiss — painted cross (the `✕`
            // glyph is a fallback box), ≥28×28 target, visible tooltip +
            // AccessKit name (frozen `A11yClose`).
            let dismiss = theme::icon_button(
                ui,
                theme::Icon::Cross,
                theme::TEXT_SECONDARY,
                strings.get(StrKey::A11yClose),
                strings.get(StrKey::A11yClose),
            );
            if dismiss.clicked() {
                out.intent(PanelIntent::DismissBrowserAdvisory);
            }
        });
    });
}

/// One-shot notice toast with no action button (final-review finding 2:
/// the shell owns expiry and re-renders until it lapses).
fn notice_toast(ui: &mut egui::Ui, text: &str) {
    let frame = egui::Frame::default()
        .fill(theme::BG_SURFACE)
        .stroke(egui::Stroke::new(1.0, theme::BORDER_STRONG))
        .inner_margin(theme::spacing::SM);
    frame.show(ui, |ui| {
        ui.colored_label(theme::TEXT_PRIMARY, text);
    });
}

/// Inline undo toast after `LoadLook`/`Revert` (ui-ux §4.3: `"Loaded
/// 'Studio' — Undo"`; the shell owns the toast lifetime and the Undo
/// translation).
fn undo_toast(ui: &mut egui::Ui, strings: &StringTable, text: &str, out: &mut PanelOut) {
    let frame = egui::Frame::default()
        .fill(theme::BG_SURFACE)
        .stroke(egui::Stroke::new(1.0, theme::BORDER_STRONG))
        .inner_margin(theme::spacing::SM);
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.colored_label(theme::TEXT_PRIMARY, text);
            if ui.button(strings.get(StrKey::ActionUndo)).clicked() {
                out.intent(PanelIntent::UndoLastEdit);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::i18n::StringTable;
    use crate::app::view_model::UiViewModel;
    use crate::frontend::egui::panels::testutil;
    use greencam_core::SinkState;

    fn needs_install() -> SinkState {
        SinkState::NeedsSystemInstall {
            remediation: std::borrow::Cow::Borrowed(""),
        }
    }

    fn ctx<'a>(camera: Option<&'a SinkState>, sink: Option<&'a SinkState>) -> HostBannerCtx<'a> {
        HostBannerCtx {
            camera_state: camera,
            sink_state: sink,
            platform: HostPlatform::Linux,
            vcam_helper_available: false,
            browser_advisory: false,
            undo_toast: None,
            notice: None,
            copied_feedback: false,
            available_update: None,
            now_ms: 1_000,
        }
    }

    /// Acceptance: renders across the size × scale matrix for every
    /// sub-row / banner / toast combination.
    #[test]
    fn renders_across_sizes_scales_and_sections() {
        let strings = StringTable::new();
        let vm = UiViewModel::default();
        let busy = SinkState::DeviceBusy;
        let lost = SinkState::DeviceLost;
        let install = needs_install();
        let gpu = SinkState::GpuDeviceLost;
        let cases: Vec<HostBannerCtx<'_>> = vec![
            ctx(None, None),
            ctx(Some(&busy), None),
            ctx(None, Some(&lost)),
            ctx(Some(&install), Some(&gpu)),
        ];
        for case in &cases {
            let (_dir, controller, _shared) = testutil::controller(SinkState::Ready);
            for (width, height) in testutil::SIZES {
                for scale in testutil::SCALES {
                    let mut out = PanelOut::default();
                    testutil::headless(width, height, scale, Vec::new(), |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            host_banner(ui, &controller, &strings, &vm, case, &mut out);
                        });
                    });
                    assert!(out.commands.is_empty());
                }
            }
        }
    }

    /// Toasts + the reserved helper hook render (and the helper hook emits
    /// only through intents when clicked — logic checked directly). UX-10
    /// (Task 11): the transient toasts render through [`toast_overlay`] —
    /// the same entry point the shell's bottom-right overlay uses.
    #[test]
    fn toasts_and_reserved_hook_render() {
        let strings = StringTable::new();
        let vm = UiViewModel::default();
        let (_dir, controller, _shared) = testutil::controller(SinkState::Ready);
        let mut case = ctx(None, None);
        case.browser_advisory = true;
        let toast = strings.undo_loaded_toast("Studio");
        case.undo_toast = Some(toast.as_str());
        case.vcam_helper_available = true;
        case.copied_feedback = true;
        let mut out = PanelOut::default();
        testutil::headless(1024.0, 768.0, 1.5, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                host_banner(ui, &controller, &strings, &vm, &case, &mut out);
                toast_overlay(ui, &strings, &case, &mut out);
            });
        });
        assert!(out.commands.is_empty());
        assert!(out.intents.is_empty());
    }

    /// The two-phase GPU banner walks Recovering → Recovered as the mock
    /// status transitions, and the phase-2 copy escalates at ≥ 2 traps.
    #[test]
    fn gpu_banner_phases_transition() {
        let (_dir, mut controller, shared) = testutil::controller(SinkState::GpuDeviceLost);
        let _vm = controller.build_view_model(0);
        assert_eq!(controller.gpu_banner_phase(), GpuBannerPhase::Recovering);
        shared.set_status(SinkState::Ready);
        let _vm = controller.build_view_model(10);
        assert_eq!(controller.gpu_banner_phase(), GpuBannerPhase::Recovered);
        // Trap threshold copy selection (no layers registered → base copy).
        let vm = UiViewModel::default();
        let key = if vm
            .layers
            .iter()
            .any(|layer| controller.gpu_trap_count(&layer.plugin_id) >= 2)
        {
            StrKey::ActionReEnableMayCrashAgain
        } else {
            StrKey::ActionReEnableAll
        };
        assert_eq!(key, StrKey::ActionReEnableAll);
    }

    #[test]
    fn windows_vcam_remediation_wraps_and_stays_compact() {
        let strings = StringTable::new();
        let vm = UiViewModel::default();
        let (_dir, _linux_ctrl, shared) = testutil::controller(SinkState::Ready);
        let dir2 = testutil::TempDir::new("ctrl-win");
        let store = crate::app::persistence::SettingsStore::with_root(dir2.path().join("config"));
        let controller = AppController::new(Box::new(shared), store, HostPlatform::Windows);
        let install = needs_install();
        let case = HostBannerCtx {
            camera_state: None,
            sink_state: Some(&install),
            platform: HostPlatform::Windows,
            vcam_helper_available: false,
            browser_advisory: false,
            undo_toast: None,
            notice: None,
            copied_feedback: false,
            available_update: None,
            now_ms: 1_000,
        };
        let mut rect = egui::Rect::NOTHING;
        let mut out = PanelOut::default();
        testutil::headless(800.0, 600.0, 1.0, Vec::new(), |ui| {
            let mut banner_ui = ui.new_child(egui::UiBuilder::new().max_rect(
                egui::Rect::from_min_size(egui::pos2(0.0, 48.0), egui::vec2(800.0, 552.0)),
            ));
            host_banner(&mut banner_ui, &controller, &strings, &vm, &case, &mut out);
            rect = banner_ui.min_rect();
        });
        assert!(
            rect.width() <= 800.0,
            "banner must not overflow window width: {rect:?}"
        );
        assert!(
            rect.height() <= 140.0,
            "banner must stay compact, not eat the window: {rect:?}"
        );
    }

    #[test]
    fn update_row_wraps_and_stays_compact() {
        let strings = StringTable::new();
        let vm = UiViewModel::default();
        let (_dir, controller, _shared) = testutil::controller(SinkState::Ready);
        let update = AvailableUpdate {
            version: "9.9.9".to_owned(),
            tag: "v9.9.9".to_owned(),
            url: "https://github.com/nhtua/greencam/releases/tag/v9.9.9".to_owned(),
        };
        let mut case = ctx(None, None);
        case.available_update = Some(&update);
        let mut rect = egui::Rect::NOTHING;
        let mut out = PanelOut::default();
        testutil::headless(800.0, 600.0, 1.0, Vec::new(), |ui| {
            let mut banner_ui = ui.new_child(egui::UiBuilder::new().max_rect(
                egui::Rect::from_min_size(egui::pos2(0.0, 48.0), egui::vec2(800.0, 552.0)),
            ));
            host_banner(&mut banner_ui, &controller, &strings, &vm, &case, &mut out);
            rect = banner_ui.min_rect();
        });
        assert!(
            rect.width() <= 800.0,
            "update row overflowed width: {rect:?}"
        );
        assert!(rect.height() > 0.0, "update row must take visible height");
        assert!(
            rect.height() <= 96.0,
            "update row must stay compact: {rect:?}"
        );
    }
}
