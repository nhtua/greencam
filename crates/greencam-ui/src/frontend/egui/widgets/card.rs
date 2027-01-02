//! Elevated 2.5D cards and sunken recessed wells (`DESIGN.md` §3, §5; TD-3).

use egui::epaint::Shape;
use egui::{Color32, Frame, InnerResponse, Margin, Ui};

use crate::frontend::egui::theme::{self, RADIUS_CARD, RADIUS_WELL};
use crate::frontend::egui::widgets::gradient::{
    inner_top_shadow_shape, outer_rim_shape, rounded_vertical_gradient_shape, soft_shadow,
    top_catchlight_shape, Elevation,
};

/// Elevated 2.5D section/layer/model card (`RADIUS_CARD = 12.0`).
///
/// Uses `Shape::Noop` slots behind the contents so shadow, fill, rim, and top
/// specular catchlight render cleanly behind arbitrarily sized inner content
/// in a single layout pass.
pub fn elevated_card<R>(
    ui: &mut Ui,
    padding: f32,
    selected: bool,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<R> {
    let palette = theme::palette_for(ui.ctx());
    let ppp = ui.ctx().pixels_per_point();

    let shadow_slot = ui.painter().add(Shape::Noop);
    let fill_slot = ui.painter().add(Shape::Noop);
    let rim_slot = ui.painter().add(Shape::Noop);
    let catchlight_slot = ui.painter().add(Shape::Noop);

    let pad = padding.round().clamp(0.0, 127.0) as i8;
    let inner = Frame::NONE
        .inner_margin(Margin::same(pad))
        .show(ui, add_contents);
    let rect = inner.response.rect;

    if rect.width() > 0.0 && rect.height() > 0.0 {
        let shadow = soft_shadow(&palette, Elevation::Medium);
        ui.painter()
            .set(shadow_slot, Shape::Rect(shadow.as_shape(rect, RADIUS_CARD)));

        let (top, bottom) = if selected {
            (palette.bg_surface_active, palette.bg_surface_active)
        } else {
            (palette.bg_surface, palette.bg_surface)
        };
        ui.painter().set(
            fill_slot,
            rounded_vertical_gradient_shape(rect, RADIUS_CARD, top, bottom, ppp),
        );

        let rim_shape = if selected {
            Shape::Rect(egui::epaint::RectShape::stroke(
                rect,
                RADIUS_CARD,
                egui::Stroke::new(1.5, palette.accent_signal),
                egui::epaint::StrokeKind::Inside,
            ))
        } else {
            outer_rim_shape(rect, RADIUS_CARD, palette.rim_outer, ppp)
        };
        ui.painter().set(rim_slot, rim_shape);

        ui.painter().set(
            catchlight_slot,
            top_catchlight_shape(rect, RADIUS_CARD, palette.rim_specular, ppp),
        );
    }

    inner
}

/// Sunken warm-stone / deep-slate recessed well (`RADIUS_WELL = 10.0`).
pub fn sunken_well<R>(
    ui: &mut Ui,
    padding: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<R> {
    let palette = theme::palette_for(ui.ctx());
    let ppp = ui.ctx().pixels_per_point();

    let fill_slot = ui.painter().add(Shape::Noop);
    let shadow_slot = ui.painter().add(Shape::Noop);
    let rim_slot = ui.painter().add(Shape::Noop);

    let pad = padding.round().clamp(0.0, 127.0) as i8;
    let inner = Frame::NONE
        .inner_margin(Margin::same(pad))
        .show(ui, add_contents);
    let rect = inner.response.rect;

    if rect.width() > 0.0 && rect.height() > 0.0 {
        ui.painter().set(
            fill_slot,
            rounded_vertical_gradient_shape(
                rect,
                RADIUS_WELL,
                palette.bg_sunken,
                palette.bg_sunken,
                ppp,
            ),
        );
        ui.painter().set(
            shadow_slot,
            inner_top_shadow_shape(
                rect,
                RADIUS_WELL,
                Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 0x1A),
                ppp,
            ),
        );
        ui.painter().set(
            rim_slot,
            outer_rim_shape(rect, RADIUS_WELL, palette.rim_outer, ppp),
        );
    }

    inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, RawInput};

    #[test]
    fn card_and_well_render_with_padding_and_selected_state() {
        let ctx = Context::default();
        let out = ctx.run_ui(RawInput::default(), |ui| {
            let c1 = elevated_card(ui, 16.0, false, |ui| ui.label("A"));
            let c2 = elevated_card(ui, 16.0, true, |ui| ui.label("B"));
            let w = sunken_well(ui, 10.0, |ui| ui.label("C"));
            assert!(c1.response.rect.width() >= 32.0);
            assert!(c2.response.rect.width() >= 32.0);
            assert!(w.response.rect.width() >= 20.0);
        });
        assert!(!out.shapes.is_empty());
    }
}
