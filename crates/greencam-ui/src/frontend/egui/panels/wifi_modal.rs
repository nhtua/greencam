//! 3-step Wi-Fi phone camera setup modal and crisp QR-code painter.
//!
//! Pure presentation: all copy flows from [`StringTable`], pairing state comes
//! from [`CompanionSessionState`], and user intents return as
//! [`WifiModalAction`]. Zero inline user-facing string literals, zero OS
//! `#[cfg]` predicates, zero `unsafe`.

use greencam_companion::CompanionSessionState;

use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::frontend::egui::theme::{self, ThemePalette, RADIUS_CARD, RADIUS_WELL};
use crate::frontend::egui::widgets::gradient::{
    paint_focus_ring, paint_outer_rim, paint_rounded_vertical_gradient, paint_soft_shadow,
    paint_top_catchlight, soft_shadow, Elevation,
};
use crate::frontend::egui::widgets::{
    pill_dropdown, sheet_frame, sunken_well, tactile_button, tactile_capsule_button, ButtonTone,
};

/// Scrim alpha separating the modal from the studio chrome (`DESIGN.md` §5.7).
const BACKDROP_LIGHT: egui::Color32 = egui::Color32::from_black_alpha(115);
const BACKDROP_DARK: egui::Color32 = egui::Color32::from_black_alpha(168);
/// Standard QR quiet-zone width in modules (ISO/IEC 18004 requires ≥ 4).
const QUIET_ZONE_MODULES: usize = 4;
/// Target logical side length for the rendered QR card.
const QR_DISPLAY_SIZE: f32 = 200.0;
/// Logical content width for the pairing dialog.
const MODAL_WIDTH: f32 = 440.0;
/// Duration (seconds) the Copy button shows [`StrKey::WifiCopied`] feedback.
const COPY_FEEDBACK_SECS: f64 = 2.0;

/// User action emitted by [`wifi_setup_modal`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WifiModalAction {
    None,
    Cancel,
    SelectIp(String),
    CopyUrl(String),
    RegeneratePin,
}

/// Stable modal id (allowlisted `Id::new` key — never displayed copy).
#[must_use]
pub fn modal_id() -> egui::Id {
    egui::Id::new("greencam.wifi_setup_modal")
}

/// Frame-1 marker so `Escape` closes the modal on the opening frame (matching
/// `modals.rs` finding 48).
fn seen_id() -> egui::Id {
    modal_id().with("seen")
}

/// Timestamp (egui input time) until which Copy feedback stays visible.
fn copied_until_id() -> egui::Id {
    modal_id().with("copied_until")
}

/// Encodes `url` into a square QR module matrix `(width, modules)` where `true`
/// represents a dark module. Returns `None` for empty input or encoding errors.
#[must_use]
pub fn qr_matrix(url: &str) -> Option<(usize, Vec<bool>)> {
    if url.is_empty() {
        return None;
    }
    let code = qrcode::QrCode::new(url.as_bytes()).ok()?;
    let width = code.width();
    let modules = code
        .into_colors()
        .into_iter()
        .map(|c| c == qrcode::Color::Dark)
        .collect();
    Some((width, modules))
}

/// Paints a crisp, physical-pixel-aligned QR code on a white quiet-zone card.
fn paint_qr_code(ui: &mut egui::Ui, strings: &StringTable, palette: &ThemePalette, url: &str) {
    let Some((width, modules)) = qr_matrix(url) else {
        return;
    };
    let total_modules = width + 2 * QUIET_ZONE_MODULES;
    let ppp = ui.ctx().pixels_per_point().max(1.0);
    let module_px = ((QR_DISPLAY_SIZE * ppp) / total_modules as f32)
        .floor()
        .max(2.0);
    let module_size = module_px / ppp;
    let card_size = module_size * total_modules as f32;

    ui.vertical_centered(|ui| {
        let (raw_rect, response) =
            ui.allocate_exact_size(egui::vec2(card_size, card_size), egui::Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Image,
                true,
                strings.get(StrKey::WifiStep1Title),
            )
        });

        let origin = egui::pos2(
            theme::snap_to_physical(raw_rect.min.x, ppp),
            theme::snap_to_physical(raw_rect.min.y, ppp),
        );
        let rect = egui::Rect::from_min_size(origin, egui::vec2(card_size, card_size));
        let painter = ui.painter();
        paint_soft_shadow(
            painter,
            rect,
            RADIUS_CARD,
            soft_shadow(palette, Elevation::Low),
        );
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(RADIUS_CARD.round() as u8),
            egui::Color32::WHITE,
        );
        paint_outer_rim(painter, rect, RADIUS_CARD, palette.rim_outer);

        for row in 0..width {
            for col in 0..width {
                if !modules[row * width + col] {
                    continue;
                }
                let x0 = rect.min.x + (col + QUIET_ZONE_MODULES) as f32 * module_size;
                let y0 = rect.min.y + (row + QUIET_ZONE_MODULES) as f32 * module_size;
                let x1 = rect.min.x + (col + QUIET_ZONE_MODULES + 1) as f32 * module_size;
                let y1 = rect.min.y + (row + QUIET_ZONE_MODULES + 1) as f32 * module_size;
                let cell = egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1));
                painter.rect_filled(cell, egui::CornerRadius::ZERO, egui::Color32::BLACK);
            }
        }
    });
}

fn status_pill(
    ui: &mut egui::Ui,
    label: &str,
    bg: egui::Color32,
    fg: egui::Color32,
    border: egui::Color32,
) {
    let hairline = theme::physical_hairline(1.0, ui.ctx().pixels_per_point());
    egui::Frame::new()
        .fill(bg)
        .stroke(egui::Stroke::new(hairline, border))
        .corner_radius(egui::CornerRadius::same(255))
        .inner_margin(egui::Margin::symmetric(12, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (dot_rect, _) =
                    ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                theme::paint_icon(ui.painter(), dot_rect, theme::Icon::Dot, fg);
                let text = egui::RichText::new(label)
                    .font(theme::medium_font())
                    .color(fg);
                let resp = ui.label(text);
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label)
                });
            });
        });
}

fn render_step_heading(ui: &mut egui::Ui, palette: &ThemePalette, text: &str) {
    ui.add_space(theme::spacing::XS);
    let mut font = theme::semibold_font();
    font.size = 14.5;
    let resp = ui.label(
        egui::RichText::new(text)
            .font(font)
            .color(palette.text_primary),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text));
}

fn render_step2_guidance(ui: &mut egui::Ui, strings: &StringTable, palette: &ThemePalette) {
    render_step_heading(ui, palette, strings.get(StrKey::WifiStep2Title));
    let hairline = theme::physical_hairline(1.0, ui.ctx().pixels_per_point());
    egui::Frame::new()
        .fill(palette.state_warn_bg)
        .stroke(egui::Stroke::new(hairline, palette.state_warn))
        .corner_radius(egui::CornerRadius::same(RADIUS_CARD.round() as u8))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (icon_rect, _) =
                    ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                theme::paint_icon(
                    ui.painter(),
                    icon_rect,
                    theme::Icon::TriangleUp,
                    palette.state_warn_text,
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(strings.get(StrKey::WifiStep2Explain))
                            .font(theme::medium_font())
                            .color(palette.state_warn_text),
                    )
                    .wrap(),
                );
            });
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::WifiStep2IosSteps))
                        .font(theme::body_font())
                        .color(palette.text_primary),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::WifiStep2AndroidSteps))
                        .font(theme::body_font())
                        .color(palette.text_primary),
                )
                .wrap(),
            );
        });
}

fn render_mono_well(ui: &mut egui::Ui, palette: &ThemePalette, value: &str) {
    sunken_well(ui, 8.0, |ui| {
        let text = egui::RichText::new(value)
            .font(theme::mono_font())
            .color(palette.text_primary);
        ui.add(egui::Label::new(text).selectable(true));
    });
}

fn render_pin_well(ui: &mut egui::Ui, palette: &ThemePalette, pin: &str) -> f32 {
    let mut font = theme::mono_font();
    font.size = 24.0;
    let resp = sunken_well(ui, 10.0, |ui| {
        let text = egui::RichText::new(pin)
            .font(font)
            .color(palette.text_primary);
        ui.add(egui::Label::new(text).selectable(true));
    });
    resp.response.rect.height()
}

fn render_new_pin_button(
    ui: &mut egui::Ui,
    palette: &ThemePalette,
    label: &str,
    height: f32,
) -> egui::Response {
    let font = theme::caption_font();
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, egui::Color32::PLACEHOLDER);
    let size = egui::vec2((galley.size().x + 24.0).max(76.0), height.max(44.0));
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = ui.is_enabled() && resp.hovered();
        let pressed = ui.is_enabled() && resp.is_pointer_button_down_on();
        let y_off = if pressed { 0.5 } else { 0.0 };
        let draw_rect = rect.translate(egui::vec2(0.0, y_off));
        let painter = ui.painter();

        if !pressed {
            paint_soft_shadow(
                painter,
                draw_rect,
                RADIUS_WELL,
                soft_shadow(palette, Elevation::Low),
            );
        }
        let (top, bottom) = if pressed {
            (palette.bg_surface_hover, palette.bg_surface_hover)
        } else if hovered {
            (palette.bg_surface_elevated, palette.bg_surface_hover)
        } else {
            (palette.surface_grad_top, palette.surface_grad_bottom)
        };
        paint_rounded_vertical_gradient(painter, draw_rect, RADIUS_WELL, top, bottom);
        paint_outer_rim(painter, draw_rect, RADIUS_WELL, palette.rim_outer);
        paint_top_catchlight(painter, draw_rect, RADIUS_WELL, palette.rim_specular);

        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(draw_rect.center().x, draw_rect.center().y - 9.0),
            egui::vec2(16.0, 16.0),
        );
        theme::paint_icon(
            painter,
            icon_rect,
            theme::Icon::Lock,
            palette.text_secondary,
        );
        let text_pos = egui::pos2(
            draw_rect.center().x - galley.size().x * 0.5,
            draw_rect.center().y + 4.0,
        );
        painter.galley(text_pos, galley, palette.text_primary);

        if resp.has_focus() {
            paint_focus_ring(painter, rect, RADIUS_WELL, palette.focus_ring);
        }
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, resp.enabled(), label));
    resp
}

/// Renders the Quiet Broadcast Desk 3-step Wi-Fi phone camera setup modal.
///
/// Handles `Escape` on frame 1 (before egui records the topmost modal layer)
/// as well as backdrop clicks, returning [`WifiModalAction::Cancel`].
#[must_use]
pub fn wifi_setup_modal(
    ui: &mut egui::Ui,
    strings: &StringTable,
    state: &CompanionSessionState,
) -> WifiModalAction {
    let ctx = ui.ctx().clone();
    let palette = theme::palette_for(&ctx);
    let is_dark = theme::relative_luminance(palette.bg_window) < 0.5;
    let backdrop = if is_dark {
        BACKDROP_DARK
    } else {
        BACKDROP_LIGHT
    };

    let first_frame = !ctx.data(|d| d.get_temp::<bool>(seen_id())).unwrap_or(false);
    ctx.data_mut(|d| d.insert_temp(seen_id(), true));

    let now = ctx.input(|i| i.time);
    let copied_until = ctx
        .data(|d| d.get_temp::<f64>(copied_until_id()))
        .unwrap_or(0.0);
    let recently_copied = now < copied_until;

    let mut action = WifiModalAction::None;

    let modal = egui::Modal::new(modal_id())
        .backdrop_color(backdrop)
        .frame(sheet_frame(&ctx, None))
        .show(&ctx, |ui| {
            ui.set_width(MODAL_WIDTH);
            ui.set_max_width(MODAL_WIDTH);
            ui.spacing_mut().item_spacing.y = theme::spacing::SM;

            let title = strings.get(StrKey::WifiModalTitle);
            let mut title_font = theme::semibold_font();
            title_font.size = 18.0;
            let title_resp = ui.label(
                egui::RichText::new(title)
                    .font(title_font)
                    .color(palette.text_primary),
            );
            title_resp
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, title));

            ui.separator();

            match state {
                CompanionSessionState::AwaitingPairing {
                    url,
                    pin,
                    selected_ip,
                    available_ips,
                } => {
                    render_step_heading(ui, &palette, strings.get(StrKey::WifiStep1Title));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(strings.get(StrKey::WifiStep1Body))
                                .font(theme::caption_font())
                                .color(palette.text_secondary),
                        )
                        .wrap(),
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(strings.get(StrKey::WifiBrowserRecommendation))
                                .font(theme::caption_font())
                                .color(palette.accent_signal_text),
                        )
                        .wrap(),
                    );

                    ui.add_space(theme::spacing::XS);
                    paint_qr_code(ui, strings, &palette, url);
                    ui.add_space(theme::spacing::XS);

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        render_mono_well(ui, &palette, url.as_str());
                        let copy_label = if recently_copied {
                            strings.get(StrKey::WifiCopied)
                        } else {
                            strings.get(StrKey::WifiCopyUrl)
                        };
                        let copy_btn = tactile_button(ui, copy_label, ButtonTone::Secondary);
                        if copy_btn.clicked() {
                            ctx.data_mut(|d| {
                                d.insert_temp(copied_until_id(), now + COPY_FEEDBACK_SECS);
                            });
                            action = WifiModalAction::CopyUrl(url.clone());
                        }
                    });

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let pin_height = render_pin_well(ui, &palette, pin.as_str());
                        let regen_label = strings.get(StrKey::WifiRegeneratePin);
                        let regen_btn =
                            render_new_pin_button(ui, &palette, regen_label, pin_height);
                        if regen_btn.clicked() {
                            action = WifiModalAction::RegeneratePin;
                        }
                    });

                    if available_ips.len() > 1 {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.label(
                                egui::RichText::new(strings.get(StrKey::WifiNetworkInterface))
                                    .font(theme::body_font())
                                    .color(palette.text_secondary),
                            );
                            let combo_resp = pill_dropdown(
                                ui,
                                "wifi_modal_ip_selector",
                                selected_ip.as_str(),
                                156.0,
                                |ui| {
                                    for ip in available_ips {
                                        let is_selected = ip == selected_ip;
                                        if ui.selectable_label(is_selected, ip.as_str()).clicked()
                                            && !is_selected
                                        {
                                            action = WifiModalAction::SelectIp(ip.clone());
                                        }
                                    }
                                },
                            );
                            combo_resp.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::ComboBox,
                                    true,
                                    strings.get(StrKey::WifiNetworkInterface),
                                )
                            });
                        });
                    }

                    ui.separator();
                    render_step2_guidance(ui, strings, &palette);

                    ui.separator();
                    render_step_heading(ui, &palette, strings.get(StrKey::WifiStep3Title));
                    status_pill(
                        ui,
                        strings.get(StrKey::WifiStep3Waiting),
                        palette.state_warn_bg,
                        palette.state_warn_text,
                        palette.state_warn,
                    );
                }
                CompanionSessionState::PairedWaitingForStream
                | CompanionSessionState::Streaming { .. } => {
                    render_step_heading(ui, &palette, strings.get(StrKey::WifiStep3Title));
                    status_pill(
                        ui,
                        strings.get(StrKey::WifiStep3Paired),
                        palette.state_ok_bg,
                        palette.accent_signal_text,
                        palette.accent_signal,
                    );
                }
                CompanionSessionState::Error(message) => {
                    let hairline = theme::physical_hairline(1.0, ui.ctx().pixels_per_point());
                    egui::Frame::new()
                        .fill(palette.state_error_bg)
                        .stroke(egui::Stroke::new(hairline, palette.state_error))
                        .corner_radius(egui::CornerRadius::same(RADIUS_CARD.round() as u8))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            let err_text = egui::RichText::new(message.as_str())
                                .font(theme::body_font())
                                .color(palette.state_error_text);
                            ui.add(egui::Label::new(err_text).selectable(true));
                        });
                }
            }

            ui.add_space(theme::spacing::SM);
            ui.separator();
            ui.add_space(theme::spacing::XS);
            let is_paired = matches!(
                state,
                CompanionSessionState::PairedWaitingForStream
                    | CompanionSessionState::Streaming { .. }
            );
            ui.horizontal(|ui| {
                if is_paired {
                    let pair_label = strings.get(StrKey::WifiPairAnotherSession);
                    let pair_btn = tactile_capsule_button(ui, pair_label, ButtonTone::Primary);
                    if pair_btn.clicked() {
                        action = WifiModalAction::RegeneratePin;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cancel_label = strings.get(StrKey::WifiCancelButton);
                    let cancel = tactile_button(ui, cancel_label, ButtonTone::Secondary);
                    if first_frame {
                        ctx.memory_mut(|m| m.request_focus(cancel.id));
                    }
                    if cancel.clicked() {
                        action = WifiModalAction::Cancel;
                    }
                });
            });
        });

    let closed = if first_frame {
        (modal.backdrop_response.clicked() || modal.response.should_close())
            || (!modal.any_popup_open
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)))
    } else {
        modal.should_close()
    };

    if matches!(action, WifiModalAction::Cancel) || closed {
        ctx.data_mut(|d| {
            d.remove_temp::<bool>(seen_id());
            d.remove_temp::<f64>(copied_until_id());
        });
    }

    if closed {
        return WifiModalAction::Cancel;
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use greencam_core::OutputOrientation;

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        ctx.enable_accesskit();
        ctx
    }

    fn run_modal(
        ctx: &egui::Context,
        raw_input: egui::RawInput,
        state: &CompanionSessionState,
    ) -> (WifiModalAction, egui::FullOutput) {
        let strings = StringTable::new();
        let mut action = WifiModalAction::None;
        let output = ctx.run_ui(raw_input, |ui| {
            action = wifi_setup_modal(ui, &strings, state);
        });
        (action, output)
    }

    fn accesskit_labels(out: &egui::FullOutput) -> Vec<String> {
        out.platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit update")
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().or(node.value()).map(ToOwned::to_owned))
            .collect()
    }

    #[test]
    fn qr_matrix_handles_valid_and_empty_urls() {
        assert!(qr_matrix("").is_none());

        let (width, modules) = qr_matrix("https://192.168.1.42:8443/?pin=123456")
            .expect("valid URL must encode to a QR matrix");
        assert!(width >= 21, "QR version 1 minimum is 21x21, got {width}");
        assert_eq!(modules.len(), width * width);
        assert!(modules.iter().any(|&m| m), "must contain dark modules");
        assert!(modules.iter().any(|&m| !m), "must contain light modules");
    }

    #[test]
    fn renders_awaiting_pairing_single_ip() {
        let ctx = test_ctx();
        let strings = StringTable::new();
        let state = CompanionSessionState::AwaitingPairing {
            url: "https://192.168.1.10:8443/?pin=654321".to_owned(),
            pin: "654321".to_owned(),
            selected_ip: "192.168.1.10".to_owned(),
            available_ips: vec!["192.168.1.10".to_owned()],
        };

        let (action, out) = run_modal(&ctx, egui::RawInput::default(), &state);
        assert_eq!(action, WifiModalAction::None);

        let used_w = ctx.globally_used_rect().width();
        assert!(
            used_w <= MODAL_WIDTH + 64.0,
            "AwaitingPairing modal stretched too wide: {used_w}px"
        );

        let labels = accesskit_labels(&out);
        assert!(labels.contains(&strings.get(StrKey::WifiModalTitle).to_owned()));
        assert!(labels.contains(&strings.get(StrKey::WifiStep1Title).to_owned()));
        assert!(labels.contains(&strings.get(StrKey::WifiStep2Title).to_owned()));
        assert!(labels.contains(&strings.get(StrKey::WifiStep3Title).to_owned()));
        assert!(labels.contains(&strings.get(StrKey::WifiStep3Waiting).to_owned()));
        assert!(labels.contains(&strings.get(StrKey::WifiCopyUrl).to_owned()));
        assert!(labels.contains(&strings.get(StrKey::WifiRegeneratePin).to_owned()));
        assert!(labels.contains(&strings.get(StrKey::WifiCancelButton).to_owned()));
        assert!(
            !labels.contains(&strings.get(StrKey::WifiNetworkInterface).to_owned()),
            "IP selector must stay hidden when only one IP is available"
        );
    }

    #[test]
    fn renders_awaiting_pairing_multi_ip() {
        let ctx = test_ctx();
        let strings = StringTable::new();
        let state = CompanionSessionState::AwaitingPairing {
            url: "https://192.168.1.10:8443/?pin=112233".to_owned(),
            pin: "112233".to_owned(),
            selected_ip: "192.168.1.10".to_owned(),
            available_ips: vec!["192.168.1.10".to_owned(), "10.0.0.5".to_owned()],
        };

        let (action, out) = run_modal(&ctx, egui::RawInput::default(), &state);
        assert_eq!(action, WifiModalAction::None);

        let labels = accesskit_labels(&out);
        assert!(
            labels.contains(&strings.get(StrKey::WifiNetworkInterface).to_owned()),
            "IP selector must appear when multiple IPs are available"
        );
    }

    #[test]
    fn renders_paired_waiting_for_stream_and_streaming() {
        let ctx = test_ctx();
        let strings = StringTable::new();

        for state in [
            CompanionSessionState::PairedWaitingForStream,
            CompanionSessionState::Streaming {
                width: 1280,
                height: 720,
                orientation: OutputOrientation::Landscape,
                requested_resolution: 720,
            },
        ] {
            let (action, out) = run_modal(&ctx, egui::RawInput::default(), &state);
            assert_eq!(action, WifiModalAction::None);
            let labels = accesskit_labels(&out);
            assert!(labels.contains(&strings.get(StrKey::WifiStep3Paired).to_owned()));
            assert!(labels.contains(&strings.get(StrKey::WifiPairAnotherSession).to_owned()));
            assert!(labels.contains(&strings.get(StrKey::WifiCancelButton).to_owned()));
        }
    }

    #[test]
    fn renders_error_state() {
        let ctx = test_ctx();
        let strings = StringTable::new();
        let state = CompanionSessionState::Error("port bind failed".to_owned());

        let (action, out) = run_modal(&ctx, egui::RawInput::default(), &state);
        assert_eq!(action, WifiModalAction::None);
        let labels = accesskit_labels(&out);
        assert!(labels.contains(&strings.get(StrKey::WifiCancelButton).to_owned()));
    }

    #[test]
    fn escape_cancels_on_first_frame() {
        let ctx = test_ctx();
        let state = CompanionSessionState::PairedWaitingForStream;
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };

        let (action, _) = run_modal(&ctx, input, &state);
        assert_eq!(action, WifiModalAction::Cancel);
    }

    #[test]
    fn renders_with_palette_colors_in_light_and_dark_modes() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            theme::apply_theme(&ctx, dark, false, false);
            ctx.enable_accesskit();
            let palette = theme::palette_for(&ctx);
            let state = CompanionSessionState::AwaitingPairing {
                url: "https://10.0.0.121:8443/?pin=358896".to_owned(),
                pin: "358896".to_owned(),
                selected_ip: "10.0.0.121".to_owned(),
                available_ips: vec!["10.0.0.121".to_owned(), "192.168.1.5".to_owned()],
            };
            let screen = Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 960.0),
            ));
            let _ = run_modal(
                &ctx,
                egui::RawInput {
                    screen_rect: screen,
                    time: Some(0.0),
                    ..Default::default()
                },
                &state,
            );
            let (action, out) = run_modal(
                &ctx,
                egui::RawInput {
                    screen_rect: screen,
                    time: Some(1.0),
                    ..Default::default()
                },
                &state,
            );
            assert_eq!(action, WifiModalAction::None);
            fn has_rect_fill(shape: &egui::Shape, target: egui::Color32) -> bool {
                match shape {
                    egui::Shape::Rect(r) => r.fill == target,
                    egui::Shape::Vec(v) => v.iter().any(|s| has_rect_fill(s, target)),
                    _ => false,
                }
            }
            let has_warn_bg = out
                .shapes
                .iter()
                .any(|s| has_rect_fill(&s.shape, palette.state_warn_bg));
            assert!(
                has_warn_bg,
                "Step 2 card must use palette.state_warn_bg (dark={dark}); shape_count={}",
                out.shapes.len()
            );
            let has_legacy_brown = out
                .shapes
                .iter()
                .any(|s| has_rect_fill(&s.shape, egui::Color32::from_rgb(0x26, 0x1D, 0x0E)));
            assert!(
                !has_legacy_brown,
                "must not use legacy hardcoded dark brown"
            );
        }
    }
}
