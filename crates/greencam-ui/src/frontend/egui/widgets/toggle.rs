//! Animated 2.5D pill toggle switch (`DESIGN.md` §6, §7; TD-3).

use egui::{pos2, vec2, Color32, Context, Id, Rect, Response, Sense, Ui, WidgetInfo, WidgetType};

use crate::frontend::egui::theme::{self, MIN_HIT_TARGET};
use crate::frontend::egui::widgets::gradient::{
    lerp_premultiplied, paint_focus_ring, paint_inner_top_shadow, paint_outer_rim,
    paint_rounded_vertical_gradient, paint_soft_shadow, paint_top_catchlight, soft_shadow,
    Elevation,
};

/// Capsule track width in logical points.
pub const TOGGLE_WIDTH: f32 = 38.0;
/// Capsule track height in logical points.
pub const TOGGLE_HEIGHT: f32 = 22.0;
/// Circular elevated knob diameter in logical points.
pub const TOGGLE_KNOB_SIZE: f32 = 18.0;
/// State-change transition duration (`DESIGN.md` §6).
pub const TOGGLE_ANIM_SECONDS: f32 = 0.10;

fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

/// Compute the normalized knob position (`0.0` = off, `1.0` = on).
///
/// When `reduce_motion` is `true`, snaps instantaneously without requesting
/// additional animation frames.
#[must_use]
pub fn pill_toggle_progress(ctx: &Context, id: Id, checked: bool, reduce_motion: bool) -> f32 {
    if reduce_motion {
        return if checked { 1.0 } else { 0.0 };
    }
    ctx.animate_bool_with_time_and_easing(id, checked, TOGGLE_ANIM_SECONDS, ease_out_cubic)
}

/// A `38×22 pt` 2.5D pill toggle switch with an `18 pt` elevated circular knob.
///
/// The hit rect is expanded vertically to `MIN_HIT_TARGET` (`28 pt`). `label`
/// supplies the AccessKit accessible name (callers render any adjacent visible
/// label text).
pub fn pill_toggle(ui: &mut Ui, checked: &mut bool, label: &str) -> Response {
    let desired = vec2(TOGGLE_WIDTH, TOGGLE_HEIGHT.max(MIN_HIT_TARGET));
    let (hit_rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }

    if ui.is_rect_visible(hit_rect) {
        let resolved = theme::resolved_theme(ui.ctx());
        let palette = resolved.palette;
        let t = pill_toggle_progress(ui.ctx(), resp.id, *checked, resolved.reduce_motion);

        let track_rect =
            Rect::from_center_size(hit_rect.center(), vec2(TOGGLE_WIDTH, TOGGLE_HEIGHT));
        let track_radius = TOGGLE_HEIGHT * 0.5;
        let track_fill = lerp_premultiplied(palette.bg_sunken, palette.accent_signal, t);
        let painter = ui.painter();

        painter.rect_filled(track_rect, track_radius, track_fill);
        if t < 0.5 {
            paint_inner_top_shadow(
                painter,
                track_rect,
                track_radius,
                Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 0x1E),
            );
        }
        paint_outer_rim(painter, track_rect, track_radius, palette.rim_outer);

        let inset = (TOGGLE_HEIGHT - TOGGLE_KNOB_SIZE) * 0.5;
        let x_off = track_rect.left() + inset + TOGGLE_KNOB_SIZE * 0.5;
        let x_on = track_rect.right() - inset - TOGGLE_KNOB_SIZE * 0.5;
        let knob_cx = x_off + (x_on - x_off) * t;
        let knob_y_press = if resp.is_pointer_button_down_on() {
            0.5
        } else {
            0.0
        };
        let knob_rect = Rect::from_center_size(
            pos2(knob_cx, track_rect.center().y + knob_y_press),
            vec2(TOGGLE_KNOB_SIZE, TOGGLE_KNOB_SIZE),
        );
        let knob_radius = TOGGLE_KNOB_SIZE * 0.5;

        paint_soft_shadow(
            painter,
            knob_rect,
            knob_radius,
            soft_shadow(&palette, Elevation::Low),
        );
        paint_rounded_vertical_gradient(
            painter,
            knob_rect,
            knob_radius,
            Color32::WHITE,
            Color32::from_rgb(0xF2, 0xF1, 0xEC),
        );
        paint_outer_rim(painter, knob_rect, knob_radius, palette.rim_outer);
        paint_top_catchlight(
            painter,
            knob_rect,
            knob_radius,
            Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0xE6),
        );

        if resp.has_focus() {
            paint_focus_ring(painter, track_rect, track_radius, palette.focus_ring);
        }
    }

    let enabled = ui.is_enabled();
    let value = *checked;
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, value, label));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{PointerButton, RawInput};

    #[test]
    fn pill_toggle_snaps_instantaneously_with_reduce_motion() {
        let ctx = Context::default();
        let id = Id::new("toggle-reduce-motion");

        let mut input = RawInput {
            time: Some(0.0),
            ..Default::default()
        };
        let _ = ctx.run_ui(input.clone(), |_| {});
        assert_eq!(pill_toggle_progress(&ctx, id, false, true), 0.0);

        input.time = Some(0.01);
        let _ = ctx.run_ui(input, |_| {});
        assert_eq!(
            pill_toggle_progress(&ctx, id, true, true),
            1.0,
            "reduce_motion must snap immediately to 1.0 in 1 frame"
        );
        assert_eq!(
            pill_toggle_progress(&ctx, id, false, true),
            0.0,
            "reduce_motion must snap immediately to 0.0 in 1 frame"
        );
    }

    #[test]
    fn pill_toggle_animates_without_reduce_motion() {
        let ctx = Context::default();
        let id = Id::new("toggle-animated");

        let mut input = RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        let mut t0 = 0.0;
        let _ = ctx.run_ui(input.clone(), |_| {
            t0 = pill_toggle_progress(&ctx, id, false, false);
        });
        assert_eq!(t0, 0.0);

        input.time = Some(1.02);
        let mut t_mid = 0.0;
        let _ = ctx.run_ui(input, |_| {
            t_mid = pill_toggle_progress(&ctx, id, true, false);
        });
        assert!(
            t_mid > 0.0 && t_mid < 1.0,
            "expected mid-animation progress, got {t_mid}"
        );
    }

    #[test]
    fn pill_toggle_clicks_and_meets_hit_target_across_scales() {
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let ctx = Context::default();
            let mut checked = false;
            let frame = |ctx: &Context, checked: &mut bool, events: Vec<egui::Event>| {
                let mut input = RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0))),
                    events,
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(ctx.viewport_id())
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                let mut resp = None;
                let _ = ctx.run_ui(input, |ui| {
                    resp = Some(pill_toggle(ui, checked, "Enabled"));
                });
                resp.expect("rendered")
            };

            let r1 = frame(&ctx, &mut checked, vec![]);
            assert!(r1.rect.width() >= TOGGLE_WIDTH - 0.1);
            assert!(r1.rect.height() >= MIN_HIT_TARGET - 0.1);

            let center = r1.rect.center();
            let _ = frame(
                &ctx,
                &mut checked,
                vec![
                    egui::Event::PointerMoved(center),
                    egui::Event::PointerButton {
                        pos: center,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            let r3 = frame(
                &ctx,
                &mut checked,
                vec![egui::Event::PointerButton {
                    pos: center,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            assert!(r3.changed());
            assert!(checked);
        }
    }
}
