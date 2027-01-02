//! Floating modal sheet frames and 2.5D pill dropdown selectors (`DESIGN.md` §3, §5; TD-3).

use std::hash::Hash;

use egui::{
    pos2, vec2, Color32, Context, CornerRadius, Frame, InnerResponse, Margin, Popup, PopupAnchor,
    PopupCloseBehavior, Rect, Response, Sense, Stroke, Ui, WidgetInfo, WidgetType,
};

use crate::frontend::egui::theme::{
    self, paint_icon, physical_hairline, Icon, MIN_HIT_TARGET, RADIUS_STAGE, RADIUS_WELL,
};
use crate::frontend::egui::widgets::gradient::{
    paint_focus_ring, paint_outer_rim, paint_rounded_vertical_gradient, paint_soft_shadow,
    paint_top_catchlight, soft_shadow, Elevation,
};

/// Construct a floating sheet [`Frame`] (`RADIUS_STAGE = 14.0`).
///
/// Respects `reduce_transparency` by substituting solid `chrome_opaque` for
/// `bg_surface_elevated`.
pub fn sheet_frame(ctx: &Context, _title: Option<&str>) -> Frame {
    let resolved = theme::resolved_theme(ctx);
    let palette = resolved.palette;
    let fill = if resolved.reduce_transparency {
        palette.chrome_opaque
    } else {
        palette.bg_surface_elevated
    };
    let radius = RADIUS_STAGE.round().clamp(0.0, 255.0) as u8;
    Frame::NONE
        .fill(fill)
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(Margin::same(18))
        .stroke(Stroke::new(
            physical_hairline(1.0, ctx.pixels_per_point()),
            palette.rim_outer,
        ))
        .shadow(soft_shadow(&palette, Elevation::High))
}

/// Construct a compact floating dropdown / menu [`Frame`] (`Margin::same(8)`).
///
/// Shares surface fill (`reduce_transparency`-aware), corner radius, stroke,
/// and shadow with [`sheet_frame`], keeping modal sheets at `Margin::same(18)`.
pub fn dropdown_frame(ctx: &Context) -> Frame {
    sheet_frame(ctx, None).inner_margin(Margin::same(8))
}

/// Render a floating sheet container with optional title header and top catchlight.
pub fn sheet_container<R>(
    ui: &mut Ui,
    title: Option<&str>,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<R> {
    let palette = theme::palette_for(ui.ctx());
    let inner = sheet_frame(ui.ctx(), title).show(ui, |ui| {
        if let Some(title_text) = title {
            if !title_text.is_empty() {
                let mut font = theme::semibold_font();
                font.size = 16.0;
                ui.label(
                    egui::RichText::new(title_text)
                        .font(font)
                        .color(palette.text_primary),
                );
                ui.add_space(8.0);
            }
        }
        add_contents(ui)
    });
    paint_top_catchlight(
        ui.painter(),
        inner.response.rect,
        RADIUS_STAGE,
        palette.rim_specular,
    );
    inner
}

/// 2.5D rounded selector dropdown button with chevron and popup menu.
pub fn pill_dropdown<R>(
    ui: &mut Ui,
    id_salt: impl Hash + std::fmt::Debug,
    selected_text: &str,
    width: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> Response {
    let id = ui.make_persistent_id(id_salt);
    let mut open = ui.data_mut(|d| d.get_temp::<bool>(id).unwrap_or(false));

    let palette = theme::palette_for(ui.ctx());
    let desired_w = width.max(MIN_HIT_TARGET + 20.0);
    let desired_h = 32.0_f32.max(MIN_HIT_TARGET);
    let (rect, resp) = ui.allocate_exact_size(vec2(desired_w, desired_h), Sense::click());

    if resp.clicked() {
        open = !open;
    }

    if ui.is_rect_visible(rect) {
        let hovered = ui.is_enabled() && resp.hovered();
        let pressed = ui.is_enabled() && resp.is_pointer_button_down_on();
        let y_off = if pressed { 0.5 } else { 0.0 };
        let draw_rect = rect.translate(vec2(0.0, y_off));
        let radius = RADIUS_WELL;
        let painter = ui.painter();

        if !pressed {
            paint_soft_shadow(
                painter,
                draw_rect,
                radius,
                soft_shadow(&palette, Elevation::Low),
            );
        }
        let (top, bottom) = if pressed {
            (palette.bg_surface_hover, palette.bg_surface_hover)
        } else if hovered || open {
            (palette.bg_surface_elevated, palette.bg_surface_hover)
        } else {
            (palette.surface_grad_top, palette.surface_grad_bottom)
        };
        paint_rounded_vertical_gradient(painter, draw_rect, radius, top, bottom);
        paint_outer_rim(painter, draw_rect, radius, palette.rim_outer);
        paint_top_catchlight(painter, draw_rect, radius, palette.rim_specular);

        let chevron_rect = Rect::from_center_size(
            pos2(draw_rect.right() - 14.0, draw_rect.center().y),
            vec2(16.0, 16.0),
        );
        paint_icon(
            &ui.painter_at(chevron_rect),
            chevron_rect,
            Icon::ChevronDown,
            palette.text_secondary,
        );

        let text_max_w = (draw_rect.width() - 36.0).max(8.0);
        let text_clip = Rect::from_min_max(
            pos2(draw_rect.left() + 12.0, draw_rect.top()),
            pos2(draw_rect.left() + 12.0 + text_max_w, draw_rect.bottom()),
        );
        let font = theme::medium_font();
        let galley = painter.layout_no_wrap(selected_text.to_owned(), font, Color32::PLACEHOLDER);
        let text_pos = pos2(
            text_clip.left(),
            draw_rect.center().y - galley.size().y * 0.5,
        );
        ui.painter_at(text_clip)
            .galley(text_pos, galley, palette.text_primary);

        if resp.has_focus() {
            paint_focus_ring(painter, rect, radius, palette.focus_ring);
        }
    }

    if open {
        let mut open_mut = open;
        let min_w = resp.rect.width().max(160.0);
        Popup::new(
            id,
            ui.ctx().clone(),
            PopupAnchor::from(&resp),
            ui.layer_id(),
        )
        .open_bool(&mut open_mut)
        .close_behavior(PopupCloseBehavior::CloseOnClick)
        .frame(dropdown_frame(ui.ctx()))
        .show(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.set_min_width(min_w);
            let _ = add_contents(ui);
        });
        open = open_mut;
    }
    ui.data_mut(|d| d.insert_temp(id, open));

    let resp = resp.on_hover_text(selected_text);
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::ComboBox, enabled, selected_text));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::RawInput;

    #[test]
    fn sheet_frame_respects_reduce_transparency() {
        let ctx = Context::default();
        theme::apply_theme(&ctx, false, false, false);
        let normal = sheet_frame(&ctx, Some("Title"));
        let resolved_normal = theme::resolved_theme(&ctx);
        assert_eq!(normal.fill, resolved_normal.palette.bg_surface_elevated);
        assert_eq!(
            normal.corner_radius,
            CornerRadius::same(RADIUS_STAGE.round() as u8)
        );

        theme::apply_theme(&ctx, false, true, false);
        let opaque = sheet_frame(&ctx, Some("Title"));
        let resolved_opaque = theme::resolved_theme(&ctx);
        assert_eq!(opaque.fill, resolved_opaque.palette.chrome_opaque);
    }

    #[test]
    fn pill_dropdown_renders_min_size_and_tooltip() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let _ = ctx.run_ui(RawInput::default(), |ui| {
            let resp = pill_dropdown(ui, "dd-test", "Sample Option", 160.0, |ui| {
                ui.label("Item");
            });
            assert!(resp.rect.width() >= 160.0 - 0.1);
            assert!(resp.rect.height() >= MIN_HIT_TARGET - 0.1);
        });
    }

    #[test]
    fn pill_dropdown_renders_non_white_text_in_light_mode() {
        let ctx = Context::default();
        theme::apply_theme(&ctx, false, false, false);
        let light = theme::ThemePalette::light();
        let out = ctx.run_ui(RawInput::default(), |ui| {
            pill_dropdown(ui, "dd-light", "Sample Option", 160.0, |ui| {
                ui.label("Item");
            });
        });
        let text_shapes: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Text(ts) => Some(ts),
                _ => None,
            })
            .collect();
        assert_eq!(text_shapes.len(), 1);
        let ts = text_shapes[0];
        assert_eq!(ts.fallback_color, light.text_primary);
        assert_ne!(ts.fallback_color, Color32::WHITE);
        for section in &ts.galley.job.sections {
            let effective = if section.format.color == Color32::PLACEHOLDER {
                ts.override_text_color.unwrap_or(ts.fallback_color)
            } else {
                section.format.color
            };
            assert_ne!(effective, Color32::WHITE);
            assert_eq!(effective, light.text_primary);
        }
    }

    #[test]
    fn dropdown_frame_uses_compact_margin_and_keeps_sheet_margin() {
        let ctx = Context::default();
        theme::apply_theme(&ctx, false, false, false);
        assert_eq!(
            sheet_frame(&ctx, Some("Title")).inner_margin,
            Margin::same(18)
        );
        assert_eq!(dropdown_frame(&ctx).inner_margin, Margin::same(8));
    }

    #[test]
    fn pill_dropdown_popup_expands_beyond_narrow_trigger() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let mut popup_w = 0.0;
        let _ = ctx.run_ui(RawInput::default(), |ui| {
            let id = ui.make_persistent_id("dd-narrow");
            ui.data_mut(|d| d.insert_temp(id, true));
            let trigger = pill_dropdown(ui, "dd-narrow", "Default", 80.0, |ui| {
                popup_w = ui.min_rect().width().max(ui.available_width());
                assert_eq!(ui.style().wrap_mode, Some(egui::TextWrapMode::Extend));
                ui.label("Bubbule-game");
            });
            assert!(trigger.rect.width() < 160.0);
        });
        assert!(
            popup_w >= 160.0 - 0.1,
            "expected min_width >= 160, got {popup_w}"
        );
    }
}
