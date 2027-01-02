//! 2.5D tactile buttons (`DESIGN.md` §3, §5; TD-3).

use egui::{pos2, vec2, Color32, Rect, Response, Sense, Ui, WidgetInfo, WidgetType};

use crate::frontend::egui::theme::{
    self, paint_icon, Icon, ThemePalette, BUTTON_PADDING, MIN_HIT_TARGET, RADIUS_WELL,
};
use crate::frontend::egui::widgets::gradient::{
    paint_focus_ring, paint_outer_rim, paint_rounded_vertical_gradient, paint_soft_shadow,
    paint_top_catchlight, shade_color, soft_shadow, Elevation,
};

/// Visual tone for tactile 2.5D buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonTone {
    /// Fresh Pine vertical micro-sheen CTA.
    Primary,
    /// Warm-alabaster / smoked-glass surface control.
    Secondary,
    /// Amber warning / retry cancellation action.
    Warning,
    /// Borderless quiet control with subtle hover fill.
    Ghost,
}

fn button_colors(
    palette: &ThemePalette,
    tone: ButtonTone,
    hovered: bool,
    pressed: bool,
) -> (Color32, Color32, Color32, Color32, Color32) {
    let dark = theme::relative_luminance(palette.bg_window) < 0.5;
    match tone {
        ButtonTone::Primary => {
            let (mut top, mut bottom) = (palette.pine_grad_top, palette.pine_grad_bottom);
            if pressed {
                top = shade_color(top, 0.90);
                bottom = shade_color(bottom, 0.92);
            } else if hovered {
                top = palette.accent_signal_hover;
            }
            let rim = if dark {
                Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x18)
            } else {
                Color32::from_rgba_unmultiplied(0x0B, 0x42, 0x2E, 0x6B)
            };
            let catchlight = if dark {
                Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x24)
            } else {
                Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x4D)
            };
            (top, bottom, rim, catchlight, Color32::WHITE)
        }
        ButtonTone::Secondary => {
            let (mut top, mut bottom) = (palette.surface_grad_top, palette.surface_grad_bottom);
            if pressed {
                top = palette.bg_surface_hover;
                bottom = palette.bg_surface_hover;
            } else if hovered {
                top = palette.bg_surface_elevated;
                bottom = palette.bg_surface_hover;
            }
            (
                top,
                bottom,
                palette.rim_outer,
                palette.rim_specular,
                palette.text_primary,
            )
        }
        ButtonTone::Warning => {
            let mut top = palette.state_warn;
            let mut bottom = shade_color(palette.state_warn, 0.84);
            if pressed {
                top = shade_color(top, 0.90);
                bottom = shade_color(bottom, 0.90);
            } else if hovered {
                top = Color32::from_rgb(
                    top.r().saturating_add(16),
                    top.g().saturating_add(12),
                    top.b().saturating_add(4),
                );
            }
            let rim = Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 0x33);
            let catchlight = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x38);
            (top, bottom, rim, catchlight, Color32::WHITE)
        }
        ButtonTone::Ghost => {
            let fill = if pressed {
                palette.bg_surface_active
            } else if hovered {
                palette.bg_surface_hover
            } else {
                Color32::TRANSPARENT
            };
            let rim = if hovered || pressed {
                palette.rim_outer
            } else {
                Color32::TRANSPARENT
            };
            (fill, fill, rim, Color32::TRANSPARENT, palette.text_primary)
        }
    }
}

fn paint_tactile_chrome(
    ui: &Ui,
    resp: &Response,
    palette: &ThemePalette,
    tone: ButtonTone,
    radius: f32,
) -> (Rect, Color32) {
    let enabled = ui.is_enabled();
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let (top, bottom, rim, catchlight, fg) = button_colors(palette, tone, hovered, pressed);

    let y_offset = if pressed { 0.5 } else { 0.0 };
    let draw_rect = resp.rect.translate(vec2(0.0, y_offset));
    let painter = ui.painter();

    if enabled && tone != ButtonTone::Ghost && !pressed {
        paint_soft_shadow(
            painter,
            draw_rect,
            radius,
            soft_shadow(palette, Elevation::Low),
        );
    }

    let alpha_mul = if enabled { 1.0 } else { 0.5 };
    let scale = |c: Color32| {
        if enabled {
            c
        } else {
            crate::frontend::egui::widgets::gradient::scale_alpha(c, alpha_mul)
        }
    };

    paint_rounded_vertical_gradient(painter, draw_rect, radius, scale(top), scale(bottom));
    if rim.a() > 0 {
        paint_outer_rim(painter, draw_rect, radius, scale(rim));
    }
    if enabled && catchlight.a() > 0 {
        paint_top_catchlight(painter, draw_rect, radius, catchlight);
    }
    if resp.has_focus() {
        paint_focus_ring(painter, resp.rect, radius, palette.focus_ring);
    }

    (draw_rect, scale(fg))
}

fn render_labeled_button(ui: &mut Ui, label: &str, tone: ButtonTone, capsule: bool) -> Response {
    let palette = theme::palette_for(ui.ctx());
    let font = if tone == ButtonTone::Primary {
        theme::semibold_font()
    } else {
        theme::medium_font()
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
    let desired = vec2(
        (galley.size().x + BUTTON_PADDING.x * 2.0).max(MIN_HIT_TARGET),
        (galley.size().y + BUTTON_PADDING.y * 2.0).max(32.0),
    );
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = if capsule {
            rect.height() * 0.5
        } else {
            RADIUS_WELL
        };
        let (draw_rect, fg) = paint_tactile_chrome(ui, &resp, &palette, tone, radius);
        let text_pos = pos2(
            draw_rect.center().x - galley.size().x * 0.5,
            draw_rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, fg);
    }
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    resp
}

/// Standard 2.5D tactile button (`RADIUS_WELL`, `14×8 pt` padding, `≥ 32 pt` height).
pub fn tactile_button(ui: &mut Ui, label: &str, tone: ButtonTone) -> Response {
    render_labeled_button(ui, label, tone, false)
}

/// Capsule-shaped 2.5D tactile CTA button (`radius = height / 2`, `14×8 pt` padding).
pub fn tactile_capsule_button(ui: &mut Ui, label: &str, tone: ButtonTone) -> Response {
    render_labeled_button(ui, label, tone, true)
}

/// Compact 2.5D icon/glyph button enforcing `≥ 28×28 pt` hit target.
pub fn tactile_icon_button(
    ui: &mut Ui,
    label_or_glyph: &str,
    tooltip: &str,
    tone: ButtonTone,
) -> Response {
    let palette = theme::palette_for(ui.ctx());
    let font = theme::medium_font();
    let galley = ui
        .painter()
        .layout_no_wrap(label_or_glyph.to_owned(), font, Color32::PLACEHOLDER);
    let desired = vec2(
        (galley.size().x + 12.0).max(MIN_HIT_TARGET),
        (galley.size().y + 8.0).max(MIN_HIT_TARGET),
    );
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = 8.0;
        let (draw_rect, fg) = paint_tactile_chrome(ui, &resp, &palette, tone, radius);
        let text_pos = pos2(
            draw_rect.center().x - galley.size().x * 0.5,
            draw_rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, fg);
    }
    let a11y_label = if tooltip.is_empty() {
        label_or_glyph
    } else {
        tooltip
    };
    let resp = if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    };
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, a11y_label));
    resp
}

/// 2.5D icon-only button painting a vector [`Icon`] (UX-03) inside a `≥ 28×28 pt` rect.
pub fn tactile_painted_icon_button(
    ui: &mut Ui,
    icon: Icon,
    name: &str,
    tooltip: &str,
    tone: ButtonTone,
) -> Response {
    let palette = theme::palette_for(ui.ctx());
    let desired = vec2(MIN_HIT_TARGET, MIN_HIT_TARGET);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if ui.is_rect_visible(rect) {
        let (draw_rect, fg) = paint_tactile_chrome(ui, &resp, &palette, tone, rect.height() * 0.5);
        paint_icon(&ui.painter_at(draw_rect), draw_rect, icon, fg);
    }
    let resp = if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    };
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, name));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, RawInput};

    fn run_at_scale<R>(scale: f32, mut f: impl FnMut(&mut Ui) -> R) -> R {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 480.0))),
            ..Default::default()
        };
        input
            .viewports
            .entry(ctx.viewport_id())
            .or_default()
            .native_pixels_per_point = Some(scale);
        let mut result = None;
        let _ = ctx.run_ui(input, |ui| {
            result = Some(f(ui));
        });
        result.expect("rendered")
    }

    #[test]
    fn tactile_buttons_meet_min_hit_target_across_scales() {
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            for tone in [
                ButtonTone::Primary,
                ButtonTone::Secondary,
                ButtonTone::Warning,
                ButtonTone::Ghost,
            ] {
                let (std_r, cap_r, ico_r, vec_r) = run_at_scale(scale, |ui| {
                    (
                        tactile_button(ui, "OK", tone).rect,
                        tactile_capsule_button(ui, "Go", tone).rect,
                        tactile_icon_button(ui, "x", "Close", tone).rect,
                        tactile_painted_icon_button(ui, Icon::MenuDots, "Menu", "Menu", tone).rect,
                    )
                });
                for (name, r) in [
                    ("standard", std_r),
                    ("capsule", cap_r),
                    ("icon", ico_r),
                    ("painted_icon", vec_r),
                ] {
                    assert!(
                        r.width() >= MIN_HIT_TARGET - 0.1 && r.height() >= MIN_HIT_TARGET - 0.1,
                        "scale {scale} {tone:?} {name}: rect {:?} < {MIN_HIT_TARGET}",
                        r.size()
                    );
                }
            }
        }
    }

    #[test]
    fn secondary_buttons_render_non_white_text_in_light_mode() {
        let ctx = Context::default();
        theme::apply_theme(&ctx, false, false, false);
        let light = theme::ThemePalette::light();
        let out = ctx.run_ui(RawInput::default(), |ui| {
            tactile_button(ui, "Cancel", ButtonTone::Secondary);
            tactile_icon_button(ui, "?", "Help", ButtonTone::Secondary);
        });
        let text_shapes: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::Shape::Text(ts) => Some(ts),
                _ => None,
            })
            .collect();
        assert_eq!(text_shapes.len(), 2);
        for ts in text_shapes {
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
    }
}
