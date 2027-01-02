//! Sunken segmented control with an elevated floating 2.5D active thumb (TD-3).

use egui::{pos2, vec2, Color32, Key, Rect, Sense, Ui, WidgetInfo, WidgetType};

use crate::frontend::egui::theme::{self, MIN_HIT_TARGET, RADIUS_THUMB, RADIUS_WELL};
use crate::frontend::egui::widgets::gradient::{
    paint_focus_ring, paint_inner_top_shadow, paint_outer_rim, paint_rounded_vertical_gradient,
    paint_soft_shadow, paint_top_catchlight, soft_shadow, Elevation,
};

const TRACK_INSET: f32 = 3.0;
const SEGMENT_HEIGHT: f32 = MIN_HIT_TARGET;
const SEGMENT_PAD_X: f32 = 10.0;
const THUMB_ANIM_SECONDS: f32 = 0.10;

/// Sunken segmented tabs with a floating 2.5D active thumb and full keyboard
/// navigation (`ArrowLeft`/`ArrowRight`/`ArrowUp`/`ArrowDown`/`Home`/`End`).
///
/// Returns `true` when `*current` changed this frame.
pub fn segmented_tabs<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    items: &[(T, &str)],
) -> bool {
    if items.is_empty() {
        return false;
    }

    let resolved = theme::resolved_theme(ui.ctx());
    let palette = resolved.palette;
    let font = theme::medium_font();

    let mut galleys = Vec::with_capacity(items.len());
    let mut max_label_w: f32 = 0.0;
    for &(_, label) in items {
        let g = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font.clone(), Color32::PLACEHOLDER);
        max_label_w = max_label_w.max(g.size().x);
        galleys.push(g);
    }

    let seg_w = (max_label_w + SEGMENT_PAD_X * 2.0).max(MIN_HIT_TARGET);
    let track_h = SEGMENT_HEIGHT + TRACK_INSET * 2.0;
    let track_w = seg_w * items.len() as f32 + TRACK_INSET * 2.0;

    let (track_rect, track_resp) = ui.allocate_exact_size(vec2(track_w, track_h), Sense::hover());
    let seg_rects: Vec<Rect> = (0..items.len())
        .map(|i| {
            let x = track_rect.left() + TRACK_INSET + i as f32 * seg_w;
            Rect::from_min_size(
                pos2(x, track_rect.top() + TRACK_INSET),
                vec2(seg_w, SEGMENT_HEIGHT),
            )
        })
        .collect();

    let mut seg_resps = Vec::with_capacity(items.len());
    let mut focused_idx = None;
    let mut changed = false;
    let mut clicked_idx = None;

    for (i, &(value, _)) in items.iter().enumerate() {
        let seg_id = track_resp.id.with(("seg", i));
        let resp = ui.interact(seg_rects[i], seg_id, Sense::click());
        if resp.has_focus() {
            focused_idx = Some(i);
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    seg_id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                );
            });
        }
        if resp.clicked() && *current != value {
            *current = value;
            changed = true;
            clicked_idx = Some(i);
        }
        seg_resps.push(resp);
    }

    // Keyboard navigation across segments when any segment holds focus.
    if let Some(active_focus) = focused_idx {
        let last = items.len() - 1;
        let next_idx = ui.input_mut(|inp| {
            if inp.consume_key(egui::Modifiers::NONE, Key::ArrowRight)
                || inp.consume_key(egui::Modifiers::NONE, Key::ArrowDown)
            {
                Some(if active_focus == last {
                    0
                } else {
                    active_focus + 1
                })
            } else if inp.consume_key(egui::Modifiers::NONE, Key::ArrowLeft)
                || inp.consume_key(egui::Modifiers::NONE, Key::ArrowUp)
            {
                Some(if active_focus == 0 {
                    last
                } else {
                    active_focus - 1
                })
            } else if inp.consume_key(egui::Modifiers::NONE, Key::Home) {
                Some(0)
            } else if inp.consume_key(egui::Modifiers::NONE, Key::End) {
                Some(last)
            } else {
                None
            }
        });
        if let Some(target_idx) = next_idx {
            let target_val = items[target_idx].0;
            if *current != target_val {
                *current = target_val;
                changed = true;
            }
            let target_id = seg_resps[target_idx].id;
            seg_resps[target_idx].request_focus();
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    target_id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                );
            });
        }
    }

    let selected_idx = items.iter().position(|(v, _)| *v == *current).unwrap_or(0);

    if ui.is_rect_visible(track_rect) {
        let painter = ui.painter();
        painter.rect_filled(track_rect, RADIUS_WELL, palette.bg_sunken);
        paint_inner_top_shadow(
            painter,
            track_rect,
            RADIUS_WELL,
            Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 0x1A),
        );
        paint_outer_rim(painter, track_rect, RADIUS_WELL, palette.rim_outer);

        let anim_pos = if resolved.reduce_motion {
            selected_idx as f32
        } else {
            ui.ctx().animate_value_with_time(
                track_resp.id.with("thumb"),
                selected_idx as f32,
                THUMB_ANIM_SECONDS,
            )
        };
        let thumb_x = track_rect.left() + TRACK_INSET + anim_pos * seg_w;
        let thumb_rect = Rect::from_min_size(
            pos2(thumb_x, track_rect.top() + TRACK_INSET),
            vec2(seg_w, SEGMENT_HEIGHT),
        );

        paint_soft_shadow(
            painter,
            thumb_rect,
            RADIUS_THUMB,
            soft_shadow(&palette, Elevation::Low),
        );
        paint_rounded_vertical_gradient(
            painter,
            thumb_rect,
            RADIUS_THUMB,
            palette.surface_grad_top,
            palette.surface_grad_bottom,
        );
        paint_outer_rim(painter, thumb_rect, RADIUS_THUMB, palette.rim_outer);
        paint_top_catchlight(painter, thumb_rect, RADIUS_THUMB, palette.rim_specular);

        for (i, (galley, resp)) in galleys.into_iter().zip(seg_resps.iter()).enumerate() {
            let is_selected = i == selected_idx;
            let text_color = if is_selected || resp.hovered() {
                palette.text_primary
            } else {
                palette.text_secondary
            };
            let pos = pos2(
                seg_rects[i].center().x - galley.size().x * 0.5,
                seg_rects[i].center().y - galley.size().y * 0.5,
            );
            painter.galley(pos, galley, text_color);

            if resp.has_focus() {
                paint_focus_ring(painter, seg_rects[i], RADIUS_THUMB, palette.focus_ring);
            }
        }
    }

    let enabled = ui.is_enabled();
    for (i, (resp, &(_, label))) in seg_resps.into_iter().zip(items.iter()).enumerate() {
        let is_selected = i == selected_idx;
        resp.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, enabled, is_selected, label)
        });
    }

    let _ = clicked_idx;
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, RawInput};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Tab {
        One,
        Two,
        Three,
    }

    #[test]
    fn segmented_tabs_switches_on_click() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let mut current = Tab::One;
        let items = [(Tab::One, "One"), (Tab::Two, "Two"), (Tab::Three, "Three")];

        let run = |ctx: &Context, current: &mut Tab, events: Vec<Event>| {
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 200.0))),
                events,
                ..Default::default()
            };
            input.time = Some(1.0);
            let mut changed = false;
            let _ = ctx.run_ui(input, |ui| {
                changed = segmented_tabs(ui, current, &items);
            });
            changed
        };

        assert!(!run(&ctx, &mut current, vec![]));
        // Click roughly on the third segment.
        let click_pos = pos2(140.0, 20.0);
        let _ = run(
            &ctx,
            &mut current,
            vec![
                Event::PointerMoved(click_pos),
                Event::PointerButton {
                    pos: click_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let changed = run(
            &ctx,
            &mut current,
            vec![Event::PointerButton {
                pos: click_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(changed);
        assert_eq!(current, Tab::Three);
    }

    #[test]
    fn segmented_tabs_supports_keyboard_arrows_home_and_end() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let mut current = Tab::One;
        let items = [(Tab::One, "A"), (Tab::Two, "B"), (Tab::Three, "C")];

        let press_key = |ctx: &Context, current: &mut Tab, key: Key| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0))),
                events: vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            };
            let mut changed = false;
            let _ = ctx.run_ui(input, |ui| {
                changed = segmented_tabs(ui, current, &items);
            });
            changed
        };

        // Tab once to focus segment 0.
        let _ = press_key(&ctx, &mut current, Key::Tab);
        assert!(press_key(&ctx, &mut current, Key::ArrowRight));
        assert_eq!(current, Tab::Two);
        assert!(press_key(&ctx, &mut current, Key::End));
        assert_eq!(current, Tab::Three);
        assert!(press_key(&ctx, &mut current, Key::ArrowRight));
        assert_eq!(current, Tab::One);
        assert!(press_key(&ctx, &mut current, Key::ArrowLeft));
        assert_eq!(current, Tab::Three);
        assert!(press_key(&ctx, &mut current, Key::Home));
        assert_eq!(current, Tab::One);
    }

    #[test]
    fn segmented_tabs_empty_slice_is_noop() {
        let ctx = Context::default();
        let mut current = Tab::One;
        let mut changed = true;
        let _ = ctx.run_ui(RawInput::default(), |ui| {
            changed = segmented_tabs(ui, &mut current, &[]);
        });
        assert!(!changed);
        assert_eq!(current, Tab::One);
    }

    #[test]
    fn segmented_tabs_renders_non_white_text_in_light_mode() {
        let ctx = Context::default();
        theme::apply_theme(&ctx, false, false, false);
        let light = theme::ThemePalette::light();
        let mut current = Tab::One;
        let items = [(Tab::One, "One"), (Tab::Two, "Two")];
        let out = ctx.run_ui(RawInput::default(), |ui| {
            segmented_tabs(ui, &mut current, &items);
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
        for (i, ts) in text_shapes.iter().enumerate() {
            let expected = if i == 0 {
                light.text_primary
            } else {
                light.text_secondary
            };
            assert_eq!(ts.fallback_color, expected);
            assert_ne!(ts.fallback_color, Color32::WHITE);
            for section in &ts.galley.job.sections {
                let effective = if section.format.color == Color32::PLACEHOLDER {
                    ts.override_text_color.unwrap_or(ts.fallback_color)
                } else {
                    section.format.color
                };
                assert_ne!(effective, Color32::WHITE);
                assert_eq!(effective, expected);
            }
        }
    }
}
