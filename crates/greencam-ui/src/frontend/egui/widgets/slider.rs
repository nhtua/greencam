//! 2.5D tactile slider with sunken track, Fresh Pine active fill, elevated
//! circular thumb, tabular-mono value pill, and full keyboard/reset/clamp
//! semantics (`DESIGN.md` §3, §5, §7; TD-3; I5).

use std::ops::RangeInclusive;

use egui::{pos2, vec2, Color32, Id, Key, Rect, Response, Sense, Ui, WidgetInfo};

use crate::frontend::egui::theme::{self, MIN_HIT_TARGET};
use crate::frontend::egui::widgets::gradient::{
    paint_focus_ring, paint_inner_top_shadow, paint_outer_rim, paint_rounded_vertical_gradient,
    paint_soft_shadow, paint_top_catchlight, soft_shadow, Elevation,
};

/// Track height in logical points.
pub const SLIDER_TRACK_HEIGHT: f32 = 6.0;
/// Circular elevated thumb diameter in logical points.
pub const SLIDER_THUMB_SIZE: f32 = 18.0;
/// Shared fixed width for Inspector slider value pills so all sliders and
/// numeric boxes align in one vertical column.
pub const SLIDER_VALUE_PILL_W: f32 = 58.0;
/// Shared compact height for Inspector slider value pills.
pub const SLIDER_VALUE_PILL_H: f32 = 22.0;
/// Shared horizontal gap between a slider track and its value pill.
pub const SLIDER_VALUE_GAP: f32 = 8.0;
/// Duration the inline clamp hint remains visible after clamping.
pub const CLAMP_HINT_SECONDS: f64 = 2.0;

/// Configuration for [`tactile_slider`]. All user-facing strings are passed by callers.
#[derive(Clone, Debug)]
pub struct SliderConfig<'a> {
    pub id_salt: Id,
    pub range: RangeInclusive<f64>,
    pub step: f64,
    pub default_value: f64,
    pub decimals: usize,
    /// Unit suffix appended inside the sunken mono value pill (empty for none).
    pub suffix: &'a str,
    /// Accessible name reported to AccessKit.
    pub label: &'a str,
    /// Optional inline hint shown for [`CLAMP_HINT_SECONDS`] after clamping.
    pub clamp_hint: Option<&'a str>,
}

/// Return value from [`tactile_slider`].
#[derive(Clone, Debug)]
pub struct TactileSliderResponse {
    pub response: Response,
    /// True whenever `*value` changed this frame.
    pub changed: bool,
    /// True on commit boundaries (drag release, keyboard edit, double-click reset).
    pub committed: bool,
    /// True if an edit attempted to exceed `range` and was clamped this frame.
    pub clamped: bool,
}

/// Compute a stepped and clamped slider value, returning `(new_value, clamped)`.
#[must_use]
pub fn apply_slider_delta(current: f64, delta: f64, range: &RangeInclusive<f64>) -> (f64, bool) {
    let min = *range.start();
    let max = *range.end();
    let target = current + delta;
    let clamped_val = target.clamp(min, max);
    let was_clamped = (target < min - f64::EPSILON) || (target > max + f64::EPSILON);
    (clamped_val, was_clamped)
}

/// Convenience `f32` wrapper around [`tactile_slider`].
pub fn tactile_slider_f32(
    ui: &mut Ui,
    value: &mut f32,
    cfg: SliderConfig<'_>,
) -> TactileSliderResponse {
    let mut v = f64::from(*value);
    let res = tactile_slider(ui, &mut v, cfg);
    *value = v as f32;
    res
}

/// 2.5D tactile slider with drag-boundary commit semantics, `Shift` `0.1×` fine
/// drag, double-click default reset, and keyboard
/// `Left`/`Right`/`PageUp`/`PageDown`/`Home`/`End` editing.
pub fn tactile_slider(
    ui: &mut Ui,
    value: &mut f64,
    cfg: SliderConfig<'_>,
) -> TactileSliderResponse {
    let min = *cfg.range.start();
    let max = *cfg.range.end();
    let span = (max - min).max(f64::EPSILON);
    let base_step = if cfg.step > 0.0 {
        cfg.step
    } else {
        span * 0.01
    };

    let palette = theme::palette_for(ui.ctx());
    let now = ui.input(|i| i.time);
    let shift = ui.input(|i| i.modifiers.shift);

    // Format max-width value sample so the pill stays stable while dragging.
    let value_text = format!("{:.prec$}{}", *value, cfg.suffix, prec = cfg.decimals);
    let min_text = format!("{min:.prec$}{}", cfg.suffix, prec = cfg.decimals);
    let max_text = format!("{max:.prec$}{}", cfg.suffix, prec = cfg.decimals);
    let mono = theme::mono_font();
    let val_galley = ui
        .painter()
        .layout_no_wrap(value_text, mono.clone(), palette.text_primary);
    let sample_w = ui
        .painter()
        .layout_no_wrap(min_text, mono.clone(), Color32::PLACEHOLDER)
        .size()
        .x
        .max(
            ui.painter()
                .layout_no_wrap(max_text, mono, Color32::PLACEHOLDER)
                .size()
                .x,
        );
    let pill_w = (sample_w + 10.0).max(SLIDER_VALUE_PILL_W);
    let pill_h = SLIDER_VALUE_PILL_H;
    let gap = SLIDER_VALUE_GAP;

    let total_w = ui.available_width().max(80.0 + gap + pill_w);
    let row_h = MIN_HIT_TARGET;
    let (row_rect, _) = ui.allocate_exact_size(vec2(total_w, row_h), Sense::hover());

    let track_hit_rect = Rect::from_min_max(
        row_rect.min,
        pos2(
            (row_rect.right() - pill_w - gap).max(row_rect.left() + 40.0),
            row_rect.bottom(),
        ),
    );
    let pill_rect = Rect::from_center_size(
        pos2(row_rect.right() - pill_w * 0.5, row_rect.center().y),
        vec2(pill_w, pill_h),
    );

    let slider_id = ui.make_persistent_id(cfg.id_salt);
    let drag_dirty_id = slider_id.with("drag_dirty");
    let clamp_time_id = slider_id.with("clamp_time");

    let mut resp = ui.interact(track_hit_rect, slider_id, Sense::click_and_drag());

    let usable_left = track_hit_rect.left() + SLIDER_THUMB_SIZE * 0.5;
    let usable_right = (track_hit_rect.right() - SLIDER_THUMB_SIZE * 0.5).max(usable_left + 1.0);
    let usable_w = (usable_right - usable_left).max(1.0);

    let mut changed = false;
    let mut committed = false;
    let mut clamped = false;

    if ui.is_enabled() {
        // Double-click resets to manifest default.
        if resp.double_clicked() {
            let target = cfg.default_value.clamp(min, max);
            if (*value - target).abs() > 1e-12 {
                *value = target;
                changed = true;
                committed = true;
            }
            ui.data_mut(|d| d.remove::<bool>(drag_dirty_id));
        } else if resp.dragged() {
            // Shift applies 0.1x fine dragging relative to pointer delta.
            if shift {
                let dx = f64::from(resp.drag_delta().x);
                let delta = (dx / f64::from(usable_w)) * span * 0.1;
                if delta.abs() > 0.0 {
                    let (next, c) = apply_slider_delta(*value, delta, &cfg.range);
                    clamped |= c;
                    if (next - *value).abs() > 1e-12 {
                        *value = next;
                        changed = true;
                        ui.data_mut(|d| d.insert_temp(drag_dirty_id, true));
                    }
                }
            } else if let Some(ptr) = resp.interact_pointer_pos() {
                let raw_t = f64::from((ptr.x - usable_left) / usable_w);
                if !(0.0..=1.0).contains(&raw_t) {
                    clamped = true;
                }
                let next = (min + raw_t.clamp(0.0, 1.0) * span).clamp(min, max);
                if (next - *value).abs() > 1e-12 {
                    *value = next;
                    changed = true;
                    ui.data_mut(|d| d.insert_temp(drag_dirty_id, true));
                }
            }
        } else if resp.clicked() && !resp.double_clicked() {
            if let Some(ptr) = resp.interact_pointer_pos() {
                let t = f64::from((ptr.x - usable_left) / usable_w).clamp(0.0, 1.0);
                let next = (min + t * span).clamp(min, max);
                if (next - *value).abs() > 1e-12 {
                    *value = next;
                    changed = true;
                    committed = true;
                }
            }
        }

        if resp.drag_stopped() {
            let was_dirty = ui.data_mut(|d| {
                let dirty = d.get_temp::<bool>(drag_dirty_id).unwrap_or(false);
                d.remove::<bool>(drag_dirty_id);
                dirty
            });
            if was_dirty || changed {
                committed = true;
            }
        }

        // Full keyboard editing (I5) when focused.
        if resp.has_focus() {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    slider_id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: false,
                        ..Default::default()
                    },
                );
            });
            let step = if shift { base_step * 0.1 } else { base_step };
            let page_step = base_step * 10.0;
            let kb_action = ui.input(|inp| {
                if inp.key_pressed(Key::ArrowLeft) {
                    Some(Ok(-step))
                } else if inp.key_pressed(Key::ArrowRight) {
                    Some(Ok(step))
                } else if inp.key_pressed(Key::PageDown) {
                    Some(Ok(-page_step))
                } else if inp.key_pressed(Key::PageUp) {
                    Some(Ok(page_step))
                } else if inp.key_pressed(Key::Home) {
                    Some(Err(min))
                } else if inp.key_pressed(Key::End) {
                    Some(Err(max))
                } else {
                    None
                }
            });
            if let Some(action) = kb_action {
                let (next, c) = match action {
                    Ok(delta) => apply_slider_delta(*value, delta, &cfg.range),
                    Err(abs_val) => (abs_val, false),
                };
                clamped |= c;
                if (next - *value).abs() > 1e-12 {
                    *value = next;
                    changed = true;
                    committed = true;
                }
            }
        }
    }

    if clamped {
        ui.data_mut(|d| d.insert_temp(clamp_time_id, now));
    }
    if changed {
        resp.mark_changed();
    }

    let show_clamp_hint = cfg.clamp_hint.is_some_and(|s| !s.is_empty())
        && ui
            .data(|d| d.get_temp::<f64>(clamp_time_id))
            .is_some_and(|t0| {
                let elapsed = now - t0;
                if elapsed < CLAMP_HINT_SECONDS {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs_f64(
                            (CLAMP_HINT_SECONDS - elapsed).max(0.05),
                        ));
                    true
                } else {
                    false
                }
            });

    if ui.is_rect_visible(row_rect) {
        let painter = ui.painter();
        let t = ((*value - min) / span).clamp(0.0, 1.0) as f32;
        let thumb_cx = usable_left + usable_w * t;
        let cy = track_hit_rect.center().y;

        let track_rect = Rect::from_min_max(
            pos2(
                usable_left - SLIDER_TRACK_HEIGHT * 0.5,
                cy - SLIDER_TRACK_HEIGHT * 0.5,
            ),
            pos2(
                usable_right + SLIDER_TRACK_HEIGHT * 0.5,
                cy + SLIDER_TRACK_HEIGHT * 0.5,
            ),
        );
        let track_radius = SLIDER_TRACK_HEIGHT * 0.5;
        painter.rect_filled(track_rect, track_radius, palette.bg_sunken);
        paint_inner_top_shadow(
            painter,
            track_rect,
            track_radius,
            Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 0x1E),
        );
        paint_outer_rim(painter, track_rect, track_radius, palette.rim_outer);

        // Fresh Pine active fill.
        if thumb_cx > track_rect.left() + 1.0 {
            let active_rect =
                Rect::from_min_max(track_rect.min, pos2(thumb_cx, track_rect.bottom()));
            paint_rounded_vertical_gradient(
                painter,
                active_rect,
                track_radius,
                palette.pine_grad_top,
                palette.pine_grad_bottom,
            );
        }

        // Elevated 18 pt 2.5D circular thumb.
        let thumb_y_off = if resp.is_pointer_button_down_on() {
            0.5
        } else {
            0.0
        };
        let thumb_rect = Rect::from_center_size(
            pos2(thumb_cx, cy + thumb_y_off),
            vec2(SLIDER_THUMB_SIZE, SLIDER_THUMB_SIZE),
        );
        let thumb_radius = SLIDER_THUMB_SIZE * 0.5;
        paint_soft_shadow(
            painter,
            thumb_rect,
            thumb_radius,
            soft_shadow(&palette, Elevation::Low),
        );
        paint_rounded_vertical_gradient(
            painter,
            thumb_rect,
            thumb_radius,
            Color32::WHITE,
            Color32::from_rgb(0xF2, 0xF1, 0xEC),
        );
        paint_outer_rim(painter, thumb_rect, thumb_radius, palette.rim_outer);
        paint_top_catchlight(
            painter,
            thumb_rect,
            thumb_radius,
            Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0xE6),
        );

        if resp.has_focus() {
            paint_focus_ring(painter, thumb_rect, thumb_radius, palette.focus_ring);
        }

        // Sunken tabular-mono value pill.
        let pill_radius = 6.0;
        painter.rect_filled(pill_rect, pill_radius, palette.bg_sunken);
        paint_inner_top_shadow(
            painter,
            pill_rect,
            pill_radius,
            Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 0x16),
        );
        paint_outer_rim(painter, pill_rect, pill_radius, palette.rim_outer);
        let val_pos = pos2(
            pill_rect.center().x - val_galley.size().x * 0.5,
            pill_rect.center().y - val_galley.size().y * 0.5,
        );
        painter.galley(val_pos, val_galley, palette.text_primary);
    }

    if show_clamp_hint {
        if let Some(hint) = cfg.clamp_hint {
            ui.label(
                egui::RichText::new(hint)
                    .font(theme::caption_font())
                    .color(palette.text_muted),
            );
        }
    }

    let enabled = ui.is_enabled();
    let v = *value;
    resp.widget_info(|| WidgetInfo::slider(enabled, v, cfg.label));

    TactileSliderResponse {
        response: resp,
        changed,
        committed,
        clamped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, RawInput};

    fn run_slider(
        ctx: &Context,
        value: &mut f64,
        scale: f32,
        time: f64,
        events: Vec<Event>,
        modifiers: Modifiers,
    ) -> TactileSliderResponse {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 120.0))),
            time: Some(time),
            events,
            modifiers,
            ..Default::default()
        };
        input
            .viewports
            .entry(ctx.viewport_id())
            .or_default()
            .native_pixels_per_point = Some(scale);
        let mut res = None;
        let _ = ctx.run_ui(input, |ui| {
            res = Some(tactile_slider(
                ui,
                value,
                SliderConfig {
                    id_salt: Id::new("test-slider"),
                    range: 0.0..=100.0,
                    step: 5.0,
                    default_value: 40.0,
                    decimals: 0,
                    suffix: "%",
                    label: "Opacity",
                    clamp_hint: Some("Clamped"),
                },
            ));
        });
        res.expect("rendered")
    }

    #[test]
    fn slider_keyboard_editing_and_clamping() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let mut value = 50.0;

        let key_event = |key: Key, modifiers: Modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };

        // Focus slider via Tab.
        let r0 = run_slider(
            &ctx,
            &mut value,
            1.0,
            0.0,
            vec![key_event(Key::Tab, Modifiers::NONE)],
            Modifiers::NONE,
        );
        assert!(r0.response.rect.height() >= MIN_HIT_TARGET - 0.1);

        // Right arrow +5.
        let r1 = run_slider(
            &ctx,
            &mut value,
            1.0,
            0.1,
            vec![key_event(Key::ArrowRight, Modifiers::NONE)],
            Modifiers::NONE,
        );
        assert!(r1.changed && r1.committed);
        assert!((value - 55.0).abs() < 1e-6);

        // Shift+Left arrow -0.5.
        let r2 = run_slider(
            &ctx,
            &mut value,
            1.0,
            0.2,
            vec![key_event(Key::ArrowLeft, Modifiers::SHIFT)],
            Modifiers::SHIFT,
        );
        assert!(r2.changed && r2.committed);
        assert!((value - 54.5).abs() < 1e-6);

        // PageUp +50 clamps at 100.
        let r3 = run_slider(
            &ctx,
            &mut value,
            1.0,
            0.3,
            vec![key_event(Key::PageUp, Modifiers::NONE)],
            Modifiers::NONE,
        );
        assert!(r3.clamped);
        assert!((value - 100.0).abs() < 1e-6);

        // Home jumps to 0.
        let r4 = run_slider(
            &ctx,
            &mut value,
            1.0,
            0.4,
            vec![key_event(Key::Home, Modifiers::NONE)],
            Modifiers::NONE,
        );
        assert!(r4.changed && r4.committed);
        assert!((value - 0.0).abs() < 1e-6);

        // PageDown at 0 clamps.
        let r5 = run_slider(
            &ctx,
            &mut value,
            1.0,
            0.5,
            vec![key_event(Key::PageDown, Modifiers::NONE)],
            Modifiers::NONE,
        );
        assert!(r5.clamped);
        assert!((value - 0.0).abs() < 1e-6);

        // End jumps to 100.
        let r6 = run_slider(
            &ctx,
            &mut value,
            1.0,
            0.6,
            vec![key_event(Key::End, Modifiers::NONE)],
            Modifiers::NONE,
        );
        assert!(r6.changed && r6.committed);
        assert!((value - 100.0).abs() < 1e-6);
    }

    #[test]
    fn slider_double_click_resets_to_default() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let mut value = 80.0;
        let r0 = run_slider(&ctx, &mut value, 1.0, 0.0, vec![], Modifiers::NONE);
        let pos = r0.response.rect.center();

        let click_events = vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ];
        let _ = run_slider(&ctx, &mut value, 1.0, 0.05, click_events, Modifiers::NONE);
        let r_down = run_slider(
            &ctx,
            &mut value,
            1.0,
            0.10,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
        );
        let r_up = run_slider(
            &ctx,
            &mut value,
            1.0,
            0.12,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
        );
        let _ = r_down;
        assert!(r_up.changed && r_up.committed);
        assert!(
            (value - 40.0).abs() < 1e-6,
            "double-click must reset to default 40.0, got {value}"
        );
    }

    #[test]
    fn slider_meets_hit_target_across_scales() {
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let ctx = Context::default();
            theme::install_fonts(&ctx);
            let mut value = 25.0;
            let r = run_slider(&ctx, &mut value, scale, 0.0, vec![], Modifiers::NONE);
            assert!(
                r.response.rect.height() >= MIN_HIT_TARGET - 0.1,
                "scale {scale}: slider height {} < {MIN_HIT_TARGET}",
                r.response.rect.height()
            );
        }
    }
}
