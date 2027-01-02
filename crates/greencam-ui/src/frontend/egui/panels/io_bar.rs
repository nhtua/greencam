//! Top I/O Bar (M5 plan Task 9; 2027 Quiet Broadcast Desk redesign Task 7):
//! the unified 54 pt 3-zone toolbar:
//! - Left: optional native titlebar leading inset (e.g. macOS traffic lights),
//!   the 28×28 transparent GreenCam logo slot (hover-only), and the
//!   `GreenCam OSS` wordmark (hidden below 1180 pt).
//! - Center: grouped 2.5D `Camera → Output` signal capsule + circular `⚙`
//!   Camera & Output popover button (capture mode/FPS, Resolution, Output fit,
//!   Mirror pill toggles, UI Scale, Appearance).
//! - Right: 2.5D `Models` & `Plugins` quick pills + `⋯` overflow pill
//!   (`Doctor…`, `Help`), sunken 7-state Status Tally pill + tabular-mono retry
//!   countdown, and the 2.5D primary CTA capsule.
//!
//! Pure presentation: reads state from [`AppController`] accessors
//! ([`AppController::cta`], [`AppController::prefs`],
//! [`AppController::retry_countdown`], [`AppController::gpu_banner_phase`])
//! plus the shell-supplied [`IoBarCtx`] enumerations, and appends
//! [`UiCommand`]s / [`PanelIntent`]s to [`PanelOut`]. Zero inline
//! user-facing string literals (all copy via [`StringTable`]), zero
//! pipeline / `std::fs` calls.

use greencam_core::{DeniedBy, SinkState};
use greencam_io::RawCaptureFormat;

use crate::app::command::UiCommand;
use crate::app::controller::{AppController, Cta, GpuBannerPhase};
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::AppearanceMode;
use crate::frontend::egui::panels::{PanelIntent, PanelOut};
use crate::frontend::egui::theme;
use crate::frontend::egui::widgets::{
    self, paint_focus_ring, paint_inner_top_shadow, paint_outer_rim,
    paint_rounded_vertical_gradient, paint_soft_shadow, paint_top_catchlight, pill_toggle,
    segmented_tabs, sheet_frame, soft_shadow, tactile_button, tactile_painted_icon_button,
    ButtonTone, Elevation,
};

/// Fixed Top I/O Bar height (2027 Quiet Broadcast Desk redesign: 54 pt).
pub const IO_BAR_HEIGHT: f32 = 54.0;

/// Temporary `egui::Context` data key supplying `titlebar_leading_inset_pts`
/// from the native window shell (e.g. `78.0` on macOS for traffic lights).
/// Defaults to `0.0` when absent.
pub const TITLEBAR_LEADING_INSET_KEY: &str = "greencam.io_bar.titlebar_leading_inset_pts";

/// Leading identity logo size (transparent-corner mark, hover-only).
const LOGO_SLOT_SIZE: f32 = 28.0;

/// Hide the toolbar brand wordmark below this logical width so 1024 pt
/// windows keep generous dead-space for dragging.
const WORDMARK_MIN_WIDTH: f32 = 1180.0;

/// Official application wordmark displayed next to the transparent logo.
const BRAND_WORDMARK: &str = "GreenCam OSS";

/// Minimum selector dropdown width inside the center signal capsule.
const COMBO_MIN_WIDTH: f32 = 150.0;

/// Height of tactile toolbar pills and signal capsule controls.
const PILL_HEIGHT: f32 = 32.0;

/// Inner selector pill height inside the grouped signal capsule.
const CAPSULE_INNER_HEIGHT: f32 = 30.0;

/// Gap between a toolbar button's leading vector icon and its text label.
const ICON_TEXT_GAP: f32 = 6.0;

/// Minimal vector icons rendered on toolbar controls inside `io_bar.rs`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ToolbarIcon {
    Camera,
    Monitor,
    Models,
    Plugins,
}

/// Embedded 128×128 RGBA app icon for the leading I/O-bar logo slot.
use crate::LOGO_ICON_PNG;

/// GitHub Issues URL opened by the top-bar overflow menu → Help item.
const HELP_ISSUES_URL: &str = "https://github.com/nhtua/greencam/issues";

/// One enumerated capture device for the Camera dropdown. The shell filters
/// GreenCam's own `v4l2loopback` output node (self-capture loopback guard,
/// ui-ux §4.1) and appends `Mock Camera (Synthetic)` — names arrive as data,
/// never panel literals.
#[derive(Clone, Debug)]
pub struct CameraOption {
    /// Stable device id (stored in `DeviceViewPrefs::camera_id`).
    pub id: String,
    /// Friendly name shown in the dropdown.
    pub name: String,
}

/// One enumerated output sink for the Sink dropdown; the shell lists
/// `Preview (In-App)` first, then platform virtual cameras (unready sinks
/// stay selectable, ui-ux §4.1).
#[derive(Clone, Debug)]
pub struct SinkOption {
    /// Stable sink id (stored in `DeviceViewPrefs::sink_id`).
    pub id: String,
    /// Friendly name shown in the dropdown.
    pub name: String,
}

/// One negotiated/requested capture format for the `Capture Mode & FPS`
/// popover section (ui-ux §4.1; e.g. 1080p60 Raw YUYV vs 1080p30 MJPG).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureModeOption {
    /// Requested frame rate.
    pub fps: u32,
    /// `true` = MJPG-compressed capture, `false` = raw YUYV.
    pub mjpg: bool,
}

/// Shell-supplied state the bar cannot derive from the view model alone
/// (device/sink enumeration lives in `greencam-io`; the frozen
/// `UiViewModel` carries none of it — see the Task 9 contract note in
/// [`super`]).
pub struct IoBarCtx<'a> {
    /// Enumerated capture devices (loopback-filtered by the shell).
    pub cameras: &'a [CameraOption],
    /// Negotiated/requested capture formats.
    pub capture_modes: &'a [CaptureModeOption],
    /// Output sinks, `Preview (In-App)` first.
    pub sinks: &'a [SinkOption],
    /// Current UI-facing sink state (drives the tally pill).
    pub sink_state: &'a SinkState,
    /// `true` while a virtual camera sink is actually live (drives the
    /// `● Virtual camera on` vs `○ Preview only` tally, ui-ux §4.1).
    pub virtual_camera_live: bool,
    /// Current `mirror_output` Look-draft value (the Look draft's mirror
    /// flag has no controller accessor yet — the shell supplies it).
    pub mirror_output: bool,
    /// Monotonic clock for the retry countdown.
    pub now_ms: u64,
    /// Finding 17 (ui-ux §4.1): negotiated capture dimensions — the dims
    /// half of the negotiated-mode row.
    pub capture_dims: (u32, u32),
    /// Finding 17 (ui-ux §4.1): the wire codec the device ACTUALLY
    /// negotiated — the codec half of the negotiated-mode row. `None` when
    /// the backend reports none (mock); the row is hidden, never invented.
    pub negotiated_codec: Option<RawCaptureFormat>,
}

/// The frozen-command mapping for the unified CTA (ui-ux §4.1 matrix):
/// only `"Stop retrying"` maps to a frozen [`UiCommand`]
/// ([`UiCommand::StopRetrying`]); Start/Stop are [`PanelIntent`]s the shell
/// translates into capture/output effects. `Starting…` is a transient
/// progress state (non-interactive) and `None` renders no button at all.
#[must_use]
pub fn cta_command(cta: Cta) -> Option<UiCommand> {
    match cta {
        Cta::StopRetrying => Some(UiCommand::StopRetrying),
        Cta::Start | Cta::Stop | Cta::Starting | Cta::None => None,
    }
}

/// Read the shell-supplied native titlebar leading inset (in logical points).
fn titlebar_leading_inset(ctx: &egui::Context) -> f32 {
    ctx.data(|d| {
        d.get_temp::<f32>(egui::Id::new(TITLEBAR_LEADING_INSET_KEY))
            .unwrap_or(0.0)
    })
    .max(0.0)
}

/// Render the unified 3-zone 54 pt Top I/O Bar into `ui`. Appends
/// commands/intents to `out`. Returns the rect of the reserved 28×28 logo
/// slot at the leading edge (UX-04) — identity chrome, never a button.
pub fn io_bar(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
    out: &mut PanelOut,
) -> egui::Rect {
    let resolved = theme::resolved_theme(ui.ctx());
    let palette = resolved.palette;
    let bar_fill = if resolved.reduce_transparency {
        palette.chrome_opaque
    } else {
        palette.chrome_glass
    };

    let total_w = ui.available_width();
    let (bar_rect, _) =
        ui.allocate_exact_size(egui::vec2(total_w, IO_BAR_HEIGHT), egui::Sense::hover());

    // Paint the bar surface and crisp bottom hairline.
    let painter = ui.painter();
    painter.rect_filled(bar_rect, egui::CornerRadius::ZERO, bar_fill);
    let hair = theme::physical_hairline(1.0, ui.ctx().pixels_per_point());
    let y_bottom = theme::snap_to_physical(bar_rect.bottom(), ui.ctx().pixels_per_point());
    painter.line_segment(
        [
            egui::pos2(bar_rect.left(), y_bottom),
            egui::pos2(bar_rect.right(), y_bottom),
        ],
        egui::Stroke::new(hair, palette.rim_outer),
    );

    // Track every interactive widget rect so empty toolbar dead-space emits
    // DragWindow / TitlebarDoubleClick strictly outside interactive pills.
    let mut interactive_rects: Vec<egui::Rect> = Vec::with_capacity(12);

    let pad_x = theme::spacing::MD;
    let inset = titlebar_leading_inset(ui.ctx());
    let content_left = bar_rect.left() + pad_x + inset;
    let content_right = bar_rect.right() - pad_x;
    let content_cy = bar_rect.center().y;
    let zone_gap = theme::spacing::SM;

    // -----------------------------------------------------------------------
    // Zone 1: Left — Identity (inset + 28×28 logo + optional wordmark)
    // -----------------------------------------------------------------------
    let show_wordmark = bar_rect.width() >= WORDMARK_MIN_WIDTH;
    let logo_rect = egui::Rect::from_min_size(
        egui::pos2(content_left, content_cy - LOGO_SLOT_SIZE * 0.5),
        egui::vec2(LOGO_SLOT_SIZE, LOGO_SLOT_SIZE),
    );
    let mut left_child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(egui::Rect::from_min_max(
                egui::pos2(content_left, bar_rect.top()),
                egui::pos2(content_right, bar_rect.bottom()),
            ))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    left_child.spacing_mut().item_spacing.x = theme::spacing::SM;
    let logo_resp = logo_slot(&mut left_child);
    let mut left_end = logo_resp.rect.right();
    if show_wordmark {
        let wm_resp = left_child.add(
            egui::Label::new(
                egui::RichText::new(BRAND_WORDMARK)
                    .font(theme::semibold_font())
                    .color(palette.text_primary),
            )
            .sense(egui::Sense::hover()),
        );
        left_end = wm_resp.rect.right();
    }
    let _ = logo_rect;

    // -----------------------------------------------------------------------
    // Zone 3: Right — Studio tools, Status Tally pill, primary CTA capsule
    // (measured first so the Center zone centers cleanly without colliding)
    // -----------------------------------------------------------------------
    let right_max_w = (content_right - left_end - zone_gap).max(0.0);
    let right_area = egui::Rect::from_min_max(
        egui::pos2((content_right - right_max_w).max(left_end), bar_rect.top()),
        egui::pos2(content_right, bar_rect.bottom()),
    );
    let mut right_left_edge = content_right;
    let mut right_child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(right_area)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    right_child.spacing_mut().item_spacing.x = 6.0;

    if let Some(cta_rect) = cta_button(&mut right_child, controller, strings, out) {
        interactive_rects.push(cta_rect);
        right_left_edge = right_left_edge.min(cta_rect.left());
    }

    let tally_rect = tally_pill(&mut right_child, controller, strings, ctx, &palette, 180.0);
    right_left_edge = right_left_edge.min(tally_rect.left());

    // Subtle vertical divider between Status Tally and Studio Tools.
    let (div_rect, _) =
        right_child.allocate_exact_size(egui::vec2(5.0, 20.0), egui::Sense::hover());
    right_child.painter().line_segment(
        [
            egui::pos2(div_rect.center().x, div_rect.top()),
            egui::pos2(div_rect.center().x, div_rect.bottom()),
        ],
        egui::Stroke::new(hair, palette.border_subtle),
    );
    right_left_edge = right_left_edge.min(div_rect.left());

    let more_resp = overflow_menu_button(&mut right_child, strings, out);
    interactive_rects.push(more_resp.rect);
    right_left_edge = right_left_edge.min(more_resp.rect.left());

    let plugins_resp = compact_pill_button(
        &mut right_child,
        Some(ToolbarIcon::Plugins),
        strings.get(StrKey::ToolbarPlugins),
        ButtonTone::Secondary,
    );
    if plugins_resp.clicked() {
        out.intent(PanelIntent::OpenPluginManager(None));
    }
    interactive_rects.push(plugins_resp.rect);
    right_left_edge = right_left_edge.min(plugins_resp.rect.left());

    let models_resp = compact_pill_button(
        &mut right_child,
        Some(ToolbarIcon::Models),
        strings.get(StrKey::ToolbarModels),
        ButtonTone::Secondary,
    );
    if models_resp.clicked() {
        out.intent(PanelIntent::OpenModelManager(None));
    }
    interactive_rects.push(models_resp.rect);
    right_left_edge = right_left_edge.min(models_resp.rect.left());

    let is_dark = theme::relative_luminance(palette.bg_window) < 0.5;
    let (theme_icon, target_mode, theme_label) = if is_dark {
        (
            theme::Icon::Sun,
            AppearanceMode::Light,
            strings.get(StrKey::AppearanceLight),
        )
    } else {
        (
            theme::Icon::Moon,
            AppearanceMode::Dark,
            strings.get(StrKey::AppearanceDark),
        )
    };
    let theme_resp = tactile_painted_icon_button(
        &mut right_child,
        theme_icon,
        theme_label,
        theme_label,
        ButtonTone::Secondary,
    );
    if theme_resp.clicked() {
        out.intent(PanelIntent::SetAppearanceMode(target_mode));
    }
    interactive_rects.push(theme_resp.rect);
    right_left_edge = right_left_edge.min(theme_resp.rect.left());

    // -----------------------------------------------------------------------
    // Zone 2: Center — Grouped 2.5D Camera > Output signal capsule + ⚙ button
    // -----------------------------------------------------------------------
    let cam_w = selector_width(ui, controller, ctx.cameras, StrKey::SelectCamera, strings);
    let sink_w = sink_selector_width(ui, controller, ctx.sinks, StrKey::SelectOutput, strings);
    let capsule_pad_x = 3.0;
    let arrow_w = 18.0;
    let capsule_inner_gap = 2.0;
    let capsule_w = capsule_pad_x * 2.0 + cam_w + capsule_inner_gap * 2.0 + arrow_w + sink_w;
    let capsule_h = PILL_HEIGHT + 4.0;
    let settings_size = PILL_HEIGHT;
    let settings_gap = 6.0;
    let center_total_w = capsule_w + settings_gap + settings_size;

    let min_center_x = left_end + zone_gap;
    let max_center_x = (right_left_edge - zone_gap - center_total_w).max(min_center_x);
    let ideal_center_x = bar_rect.center().x - center_total_w * 0.5;
    let center_x = ideal_center_x.clamp(min_center_x, max_center_x);

    let capsule_rect = egui::Rect::from_min_size(
        egui::pos2(center_x, content_cy - capsule_h * 0.5),
        egui::vec2(capsule_w, capsule_h),
    );
    let capsule_radius = capsule_rect.height() * 0.5;
    paint_soft_shadow(
        ui.painter(),
        capsule_rect,
        capsule_radius,
        soft_shadow(&palette, Elevation::Low),
    );
    paint_rounded_vertical_gradient(
        ui.painter(),
        capsule_rect,
        capsule_radius,
        palette.surface_grad_top,
        palette.surface_grad_bottom,
    );
    paint_outer_rim(
        ui.painter(),
        capsule_rect,
        capsule_radius,
        palette.rim_outer,
    );
    paint_top_catchlight(
        ui.painter(),
        capsule_rect,
        capsule_radius,
        palette.rim_specular,
    );

    let mut center_child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(capsule_rect.shrink2(egui::vec2(capsule_pad_x, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    center_child.spacing_mut().item_spacing.x = capsule_inner_gap;

    let cam_rect = camera_selector(&mut center_child, controller, strings, ctx, cam_w, out);
    interactive_rects.push(cam_rect);

    let (arrow_rect, _) = center_child.allocate_exact_size(
        egui::vec2(arrow_w, CAPSULE_INNER_HEIGHT),
        egui::Sense::hover(),
    );
    paint_chevron_right(center_child.painter(), arrow_rect, palette.text_muted);

    let sink_rect = sink_selector(&mut center_child, controller, strings, ctx, sink_w, out);
    interactive_rects.push(sink_rect);
    interactive_rects.push(capsule_rect);

    let settings_area = egui::Rect::from_min_size(
        egui::pos2(
            capsule_rect.right() + settings_gap,
            content_cy - settings_size * 0.5,
        ),
        egui::vec2(settings_size, settings_size),
    );
    let mut settings_child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(settings_area)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let settings_rect = camera_output_popover(&mut settings_child, controller, strings, ctx, out);
    interactive_rects.push(settings_rect);

    // -----------------------------------------------------------------------
    // Empty dead-space window drag & double-click zoom (TD-5, TD-8)
    // -----------------------------------------------------------------------
    handle_dead_space_events(ui, bar_rect, &interactive_rects, out);

    logo_resp.rect
}

/// Emit [`PanelIntent::DragWindow`] on primary pointer-down and
/// [`PanelIntent::TitlebarDoubleClick`] on primary double-click when the
/// pointer lies strictly inside empty toolbar dead-space (never over an
/// interactive pill or while a popup menu is open).
fn handle_dead_space_events(
    ui: &egui::Ui,
    bar_rect: egui::Rect,
    interactive_rects: &[egui::Rect],
    out: &mut PanelOut,
) {
    if egui::Popup::is_any_open(ui.ctx()) {
        return;
    }
    let (primary_pressed, double_clicked, press_pos) = ui.input(|i| {
        (
            i.pointer.button_pressed(egui::PointerButton::Primary),
            i.pointer
                .button_double_clicked(egui::PointerButton::Primary),
            i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()),
        )
    });
    let Some(pos) = press_pos else {
        return;
    };
    if !bar_rect.contains(pos) {
        return;
    }
    if interactive_rects.iter().any(|r| r.contains(pos)) {
        return;
    }
    if double_clicked {
        out.intent(PanelIntent::TitlebarDoubleClick);
    } else if primary_pressed {
        out.intent(PanelIntent::DragWindow);
    }
}

/// Paint a crisp vector right chevron (`>`) inside `rect`.
fn paint_chevron_right(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let c = rect.center();
    let stroke = egui::Stroke::new(1.35, color);
    let pts = [
        egui::pos2(c.x - 2.2, c.y - 4.0),
        egui::pos2(c.x + 2.2, c.y),
        egui::pos2(c.x - 2.2, c.y + 4.0),
    ];
    painter.add(egui::Shape::line(pts.to_vec(), stroke));
}

/// Paint minimal vector line-art icons used by the Top I/O Bar.
fn paint_toolbar_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    icon: ToolbarIcon,
    color: egui::Color32,
) {
    let c = rect.center();
    let stroke = egui::Stroke::new(1.2, color);
    match icon {
        ToolbarIcon::Camera => {
            let body =
                egui::Rect::from_center_size(c + egui::vec2(-1.6, 0.0), egui::vec2(7.8, 6.0));
            painter.rect_stroke(
                body,
                egui::CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Middle,
            );
            let lens = vec![
                egui::pos2(body.right() + 0.5, c.y - 1.5),
                egui::pos2(body.right() + 3.2, c.y - 2.6),
                egui::pos2(body.right() + 3.2, c.y + 2.6),
                egui::pos2(body.right() + 0.5, c.y + 1.5),
            ];
            painter.add(egui::Shape::closed_line(lens, stroke));
        }
        ToolbarIcon::Monitor => {
            let screen =
                egui::Rect::from_center_size(c + egui::vec2(0.0, -1.0), egui::vec2(10.0, 6.4));
            painter.rect_stroke(
                screen,
                egui::CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x, screen.bottom()),
                    egui::pos2(c.x, screen.bottom() + 2.1),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x - 2.6, screen.bottom() + 2.1),
                    egui::pos2(c.x + 2.6, screen.bottom() + 2.1),
                ],
                stroke,
            );
        }
        ToolbarIcon::Models => {
            // Two symmetric brain hemispheres + center spine for AI Models.
            let left_lobe = vec![
                egui::pos2(c.x, c.y - 4.4),
                egui::pos2(c.x - 2.3, c.y - 4.2),
                egui::pos2(c.x - 4.2, c.y - 2.2),
                egui::pos2(c.x - 4.0, c.y + 0.4),
                egui::pos2(c.x - 3.6, c.y + 2.8),
                egui::pos2(c.x - 1.6, c.y + 4.4),
                egui::pos2(c.x, c.y + 3.8),
            ];
            let right_lobe = vec![
                egui::pos2(c.x, c.y - 4.4),
                egui::pos2(c.x + 2.3, c.y - 4.2),
                egui::pos2(c.x + 4.2, c.y - 2.2),
                egui::pos2(c.x + 4.0, c.y + 0.4),
                egui::pos2(c.x + 3.6, c.y + 2.8),
                egui::pos2(c.x + 1.6, c.y + 4.4),
                egui::pos2(c.x, c.y + 3.8),
            ];
            painter.add(egui::Shape::line(left_lobe, stroke));
            painter.add(egui::Shape::line(right_lobe, stroke));
            painter.line_segment(
                [egui::pos2(c.x, c.y - 4.2), egui::pos2(c.x, c.y + 3.8)],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x - 2.4, c.y - 1.0),
                    egui::pos2(c.x - 0.6, c.y - 1.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x + 0.6, c.y + 1.0),
                    egui::pos2(c.x + 2.4, c.y + 1.0),
                ],
                stroke,
            );
        }
        ToolbarIcon::Plugins => {
            // Simple puzzle-piece silhouette with top and right tabs.
            let pts = vec![
                egui::pos2(c.x - 4.2, c.y - 2.6),
                egui::pos2(c.x - 1.6, c.y - 2.6),
                egui::pos2(c.x - 1.4, c.y - 4.4),
                egui::pos2(c.x + 0.4, c.y - 4.4),
                egui::pos2(c.x + 0.6, c.y - 2.6),
                egui::pos2(c.x + 2.8, c.y - 2.6),
                egui::pos2(c.x + 2.8, c.y - 0.6),
                egui::pos2(c.x + 4.6, c.y - 0.4),
                egui::pos2(c.x + 4.6, c.y + 1.4),
                egui::pos2(c.x + 2.8, c.y + 1.6),
                egui::pos2(c.x + 2.8, c.y + 4.0),
                egui::pos2(c.x - 4.2, c.y + 4.0),
            ];
            painter.add(egui::Shape::closed_line(pts, stroke));
        }
    }
}

/// Compact 2.5D capsule pill button sized for the 54 pt toolbar.
fn compact_pill_button(
    ui: &mut egui::Ui,
    icon: Option<ToolbarIcon>,
    label: &str,
    tone: ButtonTone,
) -> egui::Response {
    let palette = theme::palette_for(ui.ctx());
    let font = if tone == ButtonTone::Primary {
        theme::semibold_font()
    } else {
        theme::medium_font()
    };
    let fg = match tone {
        ButtonTone::Primary | ButtonTone::Warning => egui::Color32::WHITE,
        ButtonTone::Secondary | ButtonTone::Ghost => palette.text_primary,
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let icon_w = if icon.is_some() { 13.0 } else { 0.0 };
    let icon_gap = if icon.is_some() { ICON_TEXT_GAP } else { 0.0 };
    let content_w = icon_w + icon_gap + galley.size().x;
    let pad_x = 11.0;
    let desired = egui::vec2(
        (content_w + pad_x * 2.0).max(theme::MIN_HIT_TARGET),
        PILL_HEIGHT,
    );
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = ui.is_enabled() && resp.hovered();
        let pressed = ui.is_enabled() && resp.is_pointer_button_down_on();
        let draw_rect = rect.translate(egui::vec2(0.0, if pressed { 0.5 } else { 0.0 }));
        let radius = draw_rect.height() * 0.5;
        let painter = ui.painter();
        if !pressed {
            paint_soft_shadow(
                painter,
                draw_rect,
                radius,
                soft_shadow(&palette, Elevation::Low),
            );
        }
        let (top, bottom) = match tone {
            ButtonTone::Primary => (
                if hovered {
                    palette.accent_signal_hover
                } else {
                    palette.pine_grad_top
                },
                palette.pine_grad_bottom,
            ),
            ButtonTone::Secondary | ButtonTone::Ghost => (
                if pressed {
                    palette.bg_surface_hover
                } else if hovered {
                    palette.bg_surface_elevated
                } else {
                    palette.surface_grad_top
                },
                if pressed || hovered {
                    palette.bg_surface_hover
                } else {
                    palette.surface_grad_bottom
                },
            ),
            ButtonTone::Warning => (palette.state_warn, palette.state_warn),
        };
        paint_rounded_vertical_gradient(painter, draw_rect, radius, top, bottom);
        paint_outer_rim(painter, draw_rect, radius, palette.rim_outer);
        paint_top_catchlight(painter, draw_rect, radius, palette.rim_specular);
        if resp.has_focus() {
            paint_focus_ring(painter, rect, radius, palette.focus_ring);
        }
        let start_x = draw_rect.center().x - content_w * 0.5;
        let text_x = if let Some(icon_kind) = icon {
            let icon_rect = egui::Rect::from_center_size(
                egui::pos2(start_x + icon_w * 0.5, draw_rect.center().y),
                egui::vec2(icon_w, icon_w),
            );
            let icon_color = match tone {
                ButtonTone::Primary | ButtonTone::Warning => egui::Color32::WHITE,
                ButtonTone::Secondary | ButtonTone::Ghost => palette.text_secondary,
            };
            paint_toolbar_icon(&ui.painter_at(icon_rect), icon_rect, icon_kind, icon_color);
            start_x + icon_w + icon_gap
        } else {
            start_x
        };
        let pos = egui::pos2(text_x, draw_rect.center().y - galley.size().y * 0.5);
        painter.galley(pos, galley, fg);
    }
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    resp
}

/// Full-pill selector dropdown rendered inside the center `Camera > Output`
/// signal capsule. Uses explicit `palette.text_primary` in `layout_no_wrap` so
/// Light Mode renders dark readable text, plus a leading vector icon and
/// trailing chevron.
fn signal_selector<R>(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    icon: ToolbarIcon,
    selected_text: &str,
    width: f32,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::Response {
    let id = ui.make_persistent_id(id_salt);
    let mut open = ui.data_mut(|d| d.get_temp::<bool>(id).unwrap_or(false));
    let palette = theme::palette_for(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(width, CAPSULE_INNER_HEIGHT),
        egui::Sense::click(),
    );
    if resp.clicked() {
        open = !open;
    }
    if ui.is_rect_visible(rect) {
        let hovered = ui.is_enabled() && resp.hovered();
        let pressed = ui.is_enabled() && resp.is_pointer_button_down_on();
        let draw_rect = rect.translate(egui::vec2(0.0, if pressed { 0.5 } else { 0.0 }));
        let radius = draw_rect.height() * 0.5;
        let painter = ui.painter();
        if pressed || open {
            painter.rect_filled(draw_rect, radius, palette.bg_surface_hover);
            paint_outer_rim(painter, draw_rect, radius, palette.border_subtle);
        } else if hovered {
            painter.rect_filled(draw_rect, radius, palette.bg_surface_elevated);
            paint_outer_rim(painter, draw_rect, radius, palette.border_subtle);
        }
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(draw_rect.left() + 16.0, draw_rect.center().y),
            egui::vec2(14.0, 14.0),
        );
        paint_toolbar_icon(
            &ui.painter_at(icon_rect),
            icon_rect,
            icon,
            palette.text_secondary,
        );

        let chevron_rect = egui::Rect::from_center_size(
            egui::pos2(draw_rect.right() - 12.0, draw_rect.center().y),
            egui::vec2(14.0, 14.0),
        );
        theme::paint_icon(
            &ui.painter_at(chevron_rect),
            chevron_rect,
            theme::Icon::ChevronDown,
            palette.text_secondary,
        );

        let text_left = draw_rect.left() + 27.0;
        let text_right = (draw_rect.right() - 21.0).max(text_left + 8.0);
        let text_clip = egui::Rect::from_min_max(
            egui::pos2(text_left, draw_rect.top()),
            egui::pos2(text_right, draw_rect.bottom()),
        );
        let galley = painter.layout_no_wrap(
            selected_text.to_owned(),
            theme::medium_font(),
            palette.text_primary,
        );
        let text_pos = egui::pos2(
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
        egui::Popup::new(
            id,
            ui.ctx().clone(),
            egui::PopupAnchor::from(&resp),
            ui.layer_id(),
        )
        .open_bool(&mut open_mut)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .frame(sheet_frame(ui.ctx(), None))
        .show(|ui| {
            let _ = add_contents(ui);
        });
        open = open_mut;
    }
    ui.data_mut(|d| d.insert_temp(id, open));

    resp
}

/// Compute selector dropdown width: `150 pt` floor for short names, slightly
/// wider (capped at `184 pt`) only for very long names so they truncate cleanly.
fn selector_width(
    ui: &egui::Ui,
    controller: &AppController,
    cameras: &[CameraOption],
    placeholder: StrKey,
    strings: &StringTable,
) -> f32 {
    let selected = controller.prefs().camera_id.as_deref();
    let matched = cameras
        .iter()
        .find(|c| Some(c.id.as_str()) == selected)
        .map(|c| c.name.as_str());
    let (current, _) = selector_label(strings, placeholder, matched);
    dropdown_width_for_label(ui, current)
}

fn sink_selector_width(
    ui: &egui::Ui,
    controller: &AppController,
    sinks: &[SinkOption],
    placeholder: StrKey,
    strings: &StringTable,
) -> f32 {
    let selected = controller.prefs().sink_id.as_deref();
    let matched = sinks
        .iter()
        .find(|s| Some(s.id.as_str()) == selected)
        .map(|s| s.name.as_str());
    let (current, _) = selector_label(strings, placeholder, matched);
    dropdown_width_for_label(ui, current)
}

fn dropdown_width_for_label(ui: &egui::Ui, text: &str) -> f32 {
    let palette = theme::palette_for(ui.ctx());
    let text_w = ui
        .painter()
        .layout_no_wrap(text.to_owned(), theme::medium_font(), palette.text_primary)
        .size()
        .x;
    if text_w > 180.0 {
        184.0
    } else {
        COMBO_MIN_WIDTH
    }
}

// ---------------------------------------------------------------------------
// Groups
// ---------------------------------------------------------------------------

/// Decodes and caches [`LOGO_ICON_PNG`] once per egui context (zero decode on
/// steady frames).
fn logo_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let key = egui::Id::new("greencam.io_bar.logo_texture");
    if let Some(handle) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return Some(handle);
    }
    let source =
        greencam_gpu::texture::AssetSource::EncodedPngBytes(std::sync::Arc::from(LOGO_ICON_PNG));
    let decoded =
        greencam_gpu::texture::decode_asset(&source, &greencam_gpu::limits::GpuLimits::default())
            .ok()?;
    let image = egui::ColorImage::from_rgba_premultiplied(
        [decoded.width as usize, decoded.height as usize],
        &decoded.pixels,
    );
    let handle = ctx.load_texture("greencam_logo", image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(key, handle.clone()));
    Some(handle)
}

/// UX-04 / TD-6: reserve the 28×28 transparent GreenCam logo slot at the
/// bar's leading edge. Hover sense only — NOT a button (no action to bind).
fn logo_slot(ui: &mut egui::Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(LOGO_SLOT_SIZE, LOGO_SLOT_SIZE),
        egui::Sense::hover(),
    );
    if let Some(texture) = logo_texture(ui.ctx()) {
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter_at(rect)
            .image(texture.id(), rect, uv, egui::Color32::WHITE);
    } else {
        let palette = theme::palette_for(ui.ctx());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, egui::CornerRadius::same(6), palette.bg_surface);
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(6),
            egui::Stroke::new(1.0, palette.border_subtle),
            egui::StrokeKind::Inside,
        );
    }
    response
}

/// UX-04: the selector's visible label + hover tooltip, zero-alloc. A
/// matched, non-empty name is shown in full (the 150 pt combo truncates it)
/// and carried by the tooltip; a blank or missing match falls back to the
/// frozen placeholder — the combo is never blank.
#[must_use]
fn selector_label<'a>(
    strings: &StringTable,
    placeholder: StrKey,
    matched_name: Option<&'a str>,
) -> (&'a str, Option<&'a str>) {
    match matched_name.filter(|name| !name.is_empty()) {
        Some(name) => (name, Some(name)),
        None => (strings.get(placeholder), None),
    }
}

/// The Camera dropdown (ui-ux §4.1). Uses [`pill_dropdown`] and sets
/// AccessKit `current_text_value` to preserve UX-04 placeholder assertions.
fn camera_selector(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
    width: f32,
    out: &mut PanelOut,
) -> egui::Rect {
    let selected = controller.prefs().camera_id.as_deref();
    let matched = ctx
        .cameras
        .iter()
        .find(|c| Some(c.id.as_str()) == selected)
        .map(|c| c.name.as_str());
    let (current, tooltip) = selector_label(strings, StrKey::SelectCamera, matched);
    let resp = signal_selector(
        ui,
        "greencam.camera",
        ToolbarIcon::Camera,
        current,
        width,
        |ui| {
            for camera in ctx.cameras {
                let is_selected = Some(camera.id.as_str()) == selected;
                if ui
                    .selectable_label(is_selected, camera.name.clone())
                    .clicked()
                    && !is_selected
                {
                    out.intent(PanelIntent::SelectCamera(Some(camera.id.clone())));
                }
            }
        },
    );
    let resp = if let Some(text) = tooltip {
        resp.on_hover_text(text)
    } else {
        resp
    };
    let enabled = ui.is_enabled();
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::new(egui::WidgetType::ComboBox);
        info.enabled = enabled;
        info.current_text_value = Some(current.to_owned());
        info
    });
    resp.rect
}

/// Finding 17 (ui-ux §4.1 "negotiated/requested format & rate"): the
/// negotiated-mode row text — `"{label}: {w}×{h} · {codec}"` using the codec
/// the device ACTUALLY negotiated. `None` codec yields `None`: the row is
/// hidden, never showing an invented codec (mock / codec-blind backend).
fn negotiated_row(
    strings: &StringTable,
    dims: (u32, u32),
    codec: Option<RawCaptureFormat>,
) -> Option<String> {
    let codec = codec?;
    let codec_label = match codec {
        RawCaptureFormat::Mjpg => strings.get(StrKey::CaptureCodecMjpg),
        _ => strings.get(StrKey::CaptureCodecRaw),
    };
    Some(format!(
        "{}: {}×{} · {}",
        strings.get(StrKey::CaptureNegotiatedLabel),
        dims.0,
        dims.1,
        codec_label
    ))
}

/// Circular 2.5D `⚙` Camera & Output popover button + frosted sheet popover.
fn camera_output_popover(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
    out: &mut PanelOut,
) -> egui::Rect {
    let palette = theme::palette_for(ui.ctx());
    let popup_id = ui.make_persistent_id("greencam.io_bar.camera_output_popover");
    let mut open = ui.data_mut(|d| d.get_temp::<bool>(popup_id).unwrap_or(false));

    let a11y_label = format!(
        "{} {}",
        strings.get(StrKey::GlyphSettings),
        strings.get(StrKey::IoBarCameraOutput)
    );
    let desired = egui::vec2(PILL_HEIGHT, PILL_HEIGHT);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = ui.is_enabled() && resp.hovered();
        let pressed = ui.is_enabled() && resp.is_pointer_button_down_on();
        let draw_rect = rect.translate(egui::vec2(0.0, if pressed { 0.5 } else { 0.0 }));
        let radius = draw_rect.height() * 0.5;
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
        if resp.has_focus() {
            paint_focus_ring(painter, rect, radius, palette.focus_ring);
        }
        let glyph = strings.get(StrKey::GlyphSettings);
        let galley =
            painter.layout_no_wrap(glyph.to_owned(), theme::medium_font(), palette.text_primary);
        painter.galley(
            egui::pos2(
                draw_rect.center().x - galley.size().x * 0.5,
                draw_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            palette.text_primary,
        );
    }
    let resp = resp.on_hover_text(a11y_label.as_str());
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, &a11y_label));

    if resp.clicked() {
        open = !open;
    }

    if open {
        let mut open_mut = open;
        egui::Popup::new(
            popup_id,
            ui.ctx().clone(),
            egui::PopupAnchor::from(&resp),
            ui.layer_id(),
        )
        .open_bool(&mut open_mut)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(sheet_frame(ui.ctx(), None))
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = theme::spacing::SM;

            // Capture Mode & FPS (ui-ux §4.1, `05` §3).
            ui.label(
                egui::RichText::new(strings.get(StrKey::CaptureModeLabel))
                    .font(theme::caption_font())
                    .color(palette.text_muted),
            );
            for mode in ctx.capture_modes {
                let codec = if mode.mjpg {
                    strings.get(StrKey::CaptureCodecMjpg)
                } else {
                    strings.get(StrKey::CaptureCodecRaw)
                };
                let mode_label = format!("{codec} · {} fps", mode.fps);
                let active = controller.prefs().capture_fps == mode.fps
                    && controller.prefs().capture_mjpg == mode.mjpg;
                let mut selected = active;
                if ui.radio_value(&mut selected, true, mode_label).clicked() && !active {
                    out.intent(PanelIntent::SetCaptureMode {
                        fps: mode.fps,
                        mjpg: mode.mjpg,
                    });
                }
            }

            if let Some(row) = negotiated_row(strings, ctx.capture_dims, ctx.negotiated_codec) {
                widgets::sunken_well(ui, theme::spacing::XS, |ui| {
                    ui.label(
                        egui::RichText::new(row)
                            .font(theme::mono_font())
                            .color(palette.text_secondary),
                    );
                });
            }

            ui.separator();

            // Output Resolution segmented 360p | 720p | 1080p.
            ui.label(
                egui::RichText::new(strings.get(StrKey::ResolutionLabel))
                    .font(theme::caption_font())
                    .color(palette.text_muted),
            );
            let res_labels = [
                (360_u32, format!("{}p", 360)),
                (720_u32, format!("{}p", 720)),
                (1080_u32, format!("{}p", 1080)),
            ];
            let res_items: Vec<(u32, &str)> =
                res_labels.iter().map(|(v, s)| (*v, s.as_str())).collect();
            let mut resolution = controller.prefs().output_resolution;
            if segmented_tabs(ui, &mut resolution, &res_items) {
                out.intent(PanelIntent::SetOutputResolution(resolution));
            }

            // Output fit — OUTPUT-side preference (UX-09).
            ui.label(
                egui::RichText::new(strings.get(StrKey::OutputFitLabel))
                    .font(theme::caption_font())
                    .color(palette.text_muted),
            );
            let fit_items = [
                (false, strings.get(StrKey::OutputFitContain)),
                (true, strings.get(StrKey::OutputFitCover)),
            ];
            let mut aspect_fill = controller.prefs().aspect_fill;
            if segmented_tabs(ui, &mut aspect_fill, &fit_items) {
                out.intent(PanelIntent::SetAspectFill(aspect_fill));
            }

            ui.separator();

            // Mirroring — pill toggle switches (single canonical home).
            ui.horizontal(|ui| {
                let mut mirror_preview = controller.prefs().mirror_preview;
                let preview_label = strings.get(StrKey::MirrorPreviewToggle);
                if pill_toggle(ui, &mut mirror_preview, preview_label).changed() {
                    out.intent(PanelIntent::SetMirrorPreview(mirror_preview));
                }
                ui.label(
                    egui::RichText::new(preview_label)
                        .font(theme::body_font())
                        .color(palette.text_primary),
                );
            });
            ui.horizontal(|ui| {
                let mut mirror_output = ctx.mirror_output;
                let output_label = strings.get(StrKey::MirrorOutputToggle);
                if pill_toggle(ui, &mut mirror_output, output_label).changed() {
                    out.intent(PanelIntent::SetMirrorOutput(mirror_output));
                }
                ui.label(
                    egui::RichText::new(output_label)
                        .font(theme::body_font())
                        .color(palette.text_primary),
                );
            });

            ui.separator();

            // UI Scale 100% | 125% | 150% | 200%.
            ui.label(
                egui::RichText::new(strings.get(StrKey::UiScaleLabel))
                    .font(theme::caption_font())
                    .color(palette.text_muted),
            );
            let scale_steps = [1.0_f32, 1.25, 1.5, 2.0];
            let scale_labels: Vec<(usize, String)> = scale_steps
                .iter()
                .enumerate()
                .map(|(idx, scale)| (idx, format!("{}%", (scale * 100.0).round() as u32)))
                .collect();
            let scale_items: Vec<(usize, &str)> =
                scale_labels.iter().map(|(i, s)| (*i, s.as_str())).collect();
            let mut scale_idx = scale_steps
                .iter()
                .position(|s| (controller.prefs().ui_scale - s).abs() < f32::EPSILON)
                .unwrap_or(0);
            if segmented_tabs(ui, &mut scale_idx, &scale_items) {
                out.intent(PanelIntent::SetUiScale(scale_steps[scale_idx]));
            }

            // Appearance: System | Light | Dark.
            ui.label(
                egui::RichText::new(strings.get(StrKey::AppearanceLabel))
                    .font(theme::caption_font())
                    .color(palette.text_muted),
            );
            let appearance_items = [
                (
                    AppearanceMode::System,
                    strings.get(StrKey::AppearanceSystem),
                ),
                (AppearanceMode::Light, strings.get(StrKey::AppearanceLight)),
                (AppearanceMode::Dark, strings.get(StrKey::AppearanceDark)),
            ];
            let mut appearance = controller.prefs().appearance;
            if segmented_tabs(ui, &mut appearance, &appearance_items) {
                out.intent(PanelIntent::SetAppearanceMode(appearance));
            }
        });
        open = open_mut;
    }
    ui.data_mut(|d| d.insert_temp(popup_id, open));

    rect
}

/// The Output Sink dropdown (ui-ux §4.1). Uses [`pill_dropdown`] and sets
/// AccessKit `current_text_value` to preserve UX-04 placeholder assertions.
fn sink_selector(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
    width: f32,
    out: &mut PanelOut,
) -> egui::Rect {
    let selected = controller.prefs().sink_id.as_deref();
    let matched = ctx
        .sinks
        .iter()
        .find(|s| Some(s.id.as_str()) == selected)
        .map(|s| s.name.as_str());
    let (current, tooltip) = selector_label(strings, StrKey::SelectOutput, matched);
    let resp = signal_selector(
        ui,
        "greencam.sink",
        ToolbarIcon::Monitor,
        current,
        width,
        |ui| {
            for sink in ctx.sinks {
                let is_selected = Some(sink.id.as_str()) == selected;
                if ui
                    .selectable_label(is_selected, sink.name.clone())
                    .clicked()
                    && !is_selected
                {
                    out.intent(PanelIntent::SelectSink(Some(sink.id.clone())));
                }
            }
        },
    );
    let resp = if let Some(text) = tooltip {
        resp.on_hover_text(text)
    } else {
        resp
    };
    let enabled = ui.is_enabled();
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::new(egui::WidgetType::ComboBox);
        info.enabled = enabled;
        info.current_text_value = Some(current.to_owned());
        info
    });
    resp.rect
}

/// Circular `⋯` overflow pill (`Doctor…`, `Help`).
fn overflow_menu_button(
    ui: &mut egui::Ui,
    strings: &StringTable,
    out: &mut PanelOut,
) -> egui::Response {
    let popup_id = ui.make_persistent_id("greencam.io_bar.overflow_menu");
    let mut open = ui.data_mut(|d| d.get_temp::<bool>(popup_id).unwrap_or(false));
    let label = strings.get(StrKey::ToolbarMoreTools);
    let resp = tactile_painted_icon_button(
        ui,
        theme::Icon::MenuDots,
        label,
        label,
        ButtonTone::Secondary,
    );
    if resp.clicked() {
        open = !open;
    }
    if open {
        let mut open_mut = open;
        egui::Popup::new(
            popup_id,
            ui.ctx().clone(),
            egui::PopupAnchor::from(&resp),
            ui.layer_id(),
        )
        .open_bool(&mut open_mut)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .frame(sheet_frame(ui.ctx(), None))
        .show(|ui| {
            ui.set_min_width(160.0);
            if tactile_button(ui, strings.get(StrKey::MenuDoctor), ButtonTone::Ghost)
                .on_hover_text(strings.get(StrKey::ActionInstallSystemDeps))
                .clicked()
            {
                out.intent(PanelIntent::LaunchVcamSetupHelper);
                ui.close();
            }
            if tactile_button(ui, strings.get(StrKey::MenuHelp), ButtonTone::Ghost)
                .on_hover_text(HELP_ISSUES_URL)
                .clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(HELP_ISSUES_URL));
                ui.close();
            }
        });
        open = open_mut;
    }
    ui.data_mut(|d| d.insert_temp(popup_id, open));
    resp
}

/// The unified primary CTA capsule (ui-ux §4.1): one button, four labels,
/// state driven by [`AppController::cta`]. `Cta::None` renders nothing.
/// Returns the rendered button rect when visible so dead-space drag excludes it.
fn cta_button(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    out: &mut PanelOut,
) -> Option<egui::Rect> {
    let cta = controller.cta();
    let key = cta.label_key()?;
    let label = strings.get(key);
    let (icon, tone, enabled) = match cta {
        Cta::Start => (theme::Icon::Play, ButtonTone::Primary, true),
        Cta::Stop => (theme::Icon::StopSquare, ButtonTone::Secondary, true),
        Cta::StopRetrying => (theme::Icon::Cross, ButtonTone::Warning, true),
        Cta::Starting => (theme::Icon::Spinner, ButtonTone::Secondary, false),
        Cta::None => return None,
    };

    let resp = ui
        .add_enabled_ui(enabled, |ui| {
            let palette = theme::palette_for(ui.ctx());
            let font = if tone == ButtonTone::Primary {
                theme::semibold_font()
            } else {
                theme::medium_font()
            };
            let fg = match tone {
                ButtonTone::Primary | ButtonTone::Warning => egui::Color32::WHITE,
                ButtonTone::Secondary | ButtonTone::Ghost => palette.text_primary,
            };
            let icon_color = match tone {
                ButtonTone::Primary | ButtonTone::Warning => egui::Color32::WHITE,
                ButtonTone::Secondary | ButtonTone::Ghost => palette.text_secondary,
            };
            let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
            let icon_size = 11.0;
            let content_w = icon_size + ICON_TEXT_GAP + galley.size().x;
            let pad_x = 14.0;
            let desired = egui::vec2(
                (content_w + pad_x * 2.0).max(theme::MIN_HIT_TARGET),
                PILL_HEIGHT,
            );
            let (rect, r) = ui.allocate_exact_size(desired, egui::Sense::click());
            if ui.is_rect_visible(rect) {
                let is_on = ui.is_enabled();
                let hovered = is_on && r.hovered();
                let pressed = is_on && r.is_pointer_button_down_on();
                let draw_rect = rect.translate(egui::vec2(0.0, if pressed { 0.5 } else { 0.0 }));
                let radius = draw_rect.height() * 0.5;
                let painter = ui.painter();
                if is_on && !pressed {
                    paint_soft_shadow(
                        painter,
                        draw_rect,
                        radius,
                        soft_shadow(&palette, Elevation::Low),
                    );
                }
                let (top, bottom) = match tone {
                    ButtonTone::Primary => (
                        if hovered {
                            palette.accent_signal_hover
                        } else {
                            palette.pine_grad_top
                        },
                        palette.pine_grad_bottom,
                    ),
                    ButtonTone::Secondary | ButtonTone::Ghost => (
                        if pressed {
                            palette.bg_surface_hover
                        } else if hovered {
                            palette.bg_surface_elevated
                        } else {
                            palette.surface_grad_top
                        },
                        if pressed || hovered {
                            palette.bg_surface_hover
                        } else {
                            palette.surface_grad_bottom
                        },
                    ),
                    ButtonTone::Warning => (palette.state_warn, palette.state_warn),
                };
                paint_rounded_vertical_gradient(painter, draw_rect, radius, top, bottom);
                paint_outer_rim(painter, draw_rect, radius, palette.rim_outer);
                if is_on {
                    paint_top_catchlight(painter, draw_rect, radius, palette.rim_specular);
                }
                if r.has_focus() {
                    paint_focus_ring(painter, rect, radius, palette.focus_ring);
                }
                let start_x = draw_rect.center().x - content_w * 0.5;
                let icon_rect = egui::Rect::from_center_size(
                    egui::pos2(start_x + icon_size * 0.5, draw_rect.center().y),
                    egui::vec2(icon_size, icon_size),
                );
                theme::paint_icon(&ui.painter_at(icon_rect), icon_rect, icon, icon_color);
                let text_pos = egui::pos2(
                    start_x + icon_size + ICON_TEXT_GAP,
                    draw_rect.center().y - galley.size().y * 0.5,
                );
                painter.galley(text_pos, galley, fg);
            }
            let is_on = ui.is_enabled();
            r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, is_on, label));
            r
        })
        .inner;

    if enabled && resp.clicked() {
        match cta_command(cta) {
            Some(command) => out.command(command),
            None => match cta {
                Cta::Start => out.intent(PanelIntent::CtaStart),
                Cta::Stop => out.intent(PanelIntent::CtaStop),
                Cta::StopRetrying | Cta::Starting | Cta::None => {}
            },
        }
    }
    Some(resp.rect)
}

/// Sunken 7-state Status Tally pill + optional tabular-mono retry countdown.
fn tally_pill(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
    palette: &theme::ThemePalette,
    max_label_w: f32,
) -> egui::Rect {
    let (glyph_key, label, color) = tally_for(controller, strings, ctx, palette);
    let icon = tally_icon(glyph_key);
    let countdown = controller
        .retry_countdown(ctx.now_ms)
        .map(|s| strings.retry_countdown(s));

    let label_galley = ui
        .painter()
        .layout_no_wrap(label.clone(), theme::caption_font(), color);
    let shown_label_w = label_galley.size().x.min(max_label_w);
    let countdown_galley = countdown.as_deref().map(|text| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), theme::mono_font(), palette.state_info)
    });
    let countdown_w = countdown_galley
        .as_ref()
        .map(|g| g.size().x + 8.0)
        .unwrap_or(0.0);

    let pad_x = 10.0;
    let icon_w = 12.0;
    let gap = 5.0;
    let total_w = pad_x + icon_w + gap + shown_label_w + countdown_w + pad_x;
    let pill_h = 28.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total_w, pill_h), egui::Sense::hover());

    if ui.is_rect_visible(rect) {
        let radius = rect.height() * 0.5;
        let painter = ui.painter();
        painter.rect_filled(rect, radius, palette.bg_sunken);
        paint_inner_top_shadow(
            painter,
            rect,
            radius,
            egui::Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 0x1A),
        );
        paint_outer_rim(painter, rect, radius, palette.rim_outer);

        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(rect.left() + pad_x + icon_w * 0.5, rect.center().y),
            egui::vec2(icon_w, icon_w),
        );
        theme::paint_icon(&ui.painter_at(icon_rect), icon_rect, icon, color);

        let text_x = icon_rect.right() + gap;
        let text_clip = egui::Rect::from_min_max(
            egui::pos2(text_x, rect.top()),
            egui::pos2(text_x + shown_label_w, rect.bottom()),
        );
        ui.painter_at(text_clip).galley(
            egui::pos2(text_x, rect.center().y - label_galley.size().y * 0.5),
            label_galley,
            color,
        );

        if let Some(cd_galley) = countdown_galley {
            let cd_x = text_clip.right() + 8.0;
            painter.galley(
                egui::pos2(cd_x, rect.center().y - cd_galley.size().y * 0.5),
                cd_galley,
                palette.state_info,
            );
        }
    }
    rect
}

/// UX-03: the painted mark for a tally glyph key (the pure [`tally_for`]
/// matrix decision is unchanged — only the rendering moved from font glyphs
/// to vector primitives).
#[must_use]
pub fn tally_icon(key: StrKey) -> theme::Icon {
    match key {
        StrKey::GlyphDot => theme::Icon::Dot,
        StrKey::GlyphCircle => theme::Icon::Circle,
        StrKey::GlyphWarn => theme::Icon::TriangleUp,
        StrKey::GlyphDenied => theme::Icon::Denied,
        StrKey::GlyphSpinner => theme::Icon::Spinner,
        _ => theme::Icon::TriangleUp,
    }
}

/// Pure tally-pill decision (ui-ux §4.1 matrix): `(glyph key, label, color)`
/// for the current sink state, virtual-camera liveness, and GPU banner
/// phase. Split out so the 7-state matrix is unit-testable headless.
#[must_use]
pub fn tally_for(
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
    palette: &theme::ThemePalette,
) -> (StrKey, String, egui::Color32) {
    match ctx.sink_state {
        SinkState::Ready => {
            if controller.preview_window_live() {
                (
                    StrKey::GlyphDot,
                    strings.get(StrKey::TallyPreviewWindowOn).to_owned(),
                    palette.accent_signal_text,
                )
            } else if ctx.virtual_camera_live {
                let label = match controller.active_sink() {
                    Some(sink) => strings.tally_virtual_camera_on_sink(&sink.id),
                    None => strings.get(StrKey::TallyVirtualCameraOn).to_owned(),
                };
                (StrKey::GlyphDot, label, palette.accent_signal_text)
            } else {
                (
                    StrKey::GlyphCircle,
                    strings.get(StrKey::TallyPreviewOnly).to_owned(),
                    palette.text_secondary,
                )
            }
        }
        SinkState::PermissionDenied { denied_by, .. } => (
            StrKey::GlyphDenied,
            format!(
                "{} ({})",
                strings.get(StrKey::TallyPermissionDenied),
                denied_by_label(*denied_by)
            ),
            palette.state_error_text,
        ),
        SinkState::NeedsSystemInstall { .. } => (
            StrKey::GlyphWarn,
            strings.get(StrKey::TallyNeedsSystemInstall).to_owned(),
            palette.state_warn_text,
        ),
        SinkState::DeviceBusy => (
            StrKey::GlyphWarn,
            strings.get(StrKey::TallyCameraBusy).to_owned(),
            palette.state_warn_text,
        ),
        SinkState::DeviceLost => (
            StrKey::GlyphWarn,
            strings.get(StrKey::TallyDisconnected).to_owned(),
            palette.state_warn_text,
        ),
        SinkState::ProducerNotConnected => (
            StrKey::GlyphSpinner,
            strings.get(StrKey::TallyConnecting).to_owned(),
            palette.state_info,
        ),
        SinkState::GpuDeviceLost => match controller.gpu_banner_phase() {
            GpuBannerPhase::Recovering => (
                StrKey::GlyphSpinner,
                strings.get(StrKey::BannerRecoveringGpu).to_owned(),
                palette.state_info,
            ),
            GpuBannerPhase::Recovered => (
                StrKey::GlyphAlert,
                strings.get(StrKey::BannerGpuRecovered).to_owned(),
                palette.state_warn_text,
            ),
            GpuBannerPhase::Hidden => (
                StrKey::GlyphSpinner,
                strings.get(StrKey::TallyConnecting).to_owned(),
                palette.state_info,
            ),
        },
    }
}

/// The machine-readable `DeniedBy` detail printed beside the tally
/// (`05` §5: beside the string, never inside it). Data, not copy.
fn denied_by_label(denied_by: DeniedBy) -> String {
    match denied_by {
        DeniedBy::Policy => "policy".to_owned(),
        DeniedBy::Tcc => "tcc".to_owned(),
        DeniedBy::Consent => "consent".to_owned(),
        DeniedBy::Portal => "portal".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::i18n::StringTable;
    use crate::app::persistence::SettingsStore;
    use crate::app::port::{ActiveSink, MockPipeline};
    use crate::frontend::egui::panels::testutil;
    use crate::surface::PortHandle;
    use greencam_core::{HostPlatform, SinkKind, SinkState};

    fn options() -> (Vec<CameraOption>, Vec<CaptureModeOption>, Vec<SinkOption>) {
        (
            vec![
                CameraOption {
                    id: "cam-0".into(),
                    name: "FaceTime HD Camera".into(),
                },
                CameraOption {
                    id: "mock".into(),
                    name: "Mock Camera (Synthetic)".into(),
                },
            ],
            vec![
                CaptureModeOption {
                    fps: 60,
                    mjpg: false,
                },
                CaptureModeOption {
                    fps: 30,
                    mjpg: true,
                },
            ],
            vec![
                SinkOption {
                    id: "preview".into(),
                    name: "Preview (In-App)".into(),
                },
                SinkOption {
                    id: "v4l2loopback".into(),
                    name: "v4l2loopback".into(),
                },
            ],
        )
    }

    fn ctx<'a>(
        cameras: &'a [CameraOption],
        modes: &'a [CaptureModeOption],
        sinks: &'a [SinkOption],
        state: &'a SinkState,
    ) -> IoBarCtx<'a> {
        IoBarCtx {
            cameras,
            capture_modes: modes,
            sinks,
            sink_state: state,
            virtual_camera_live: false,
            mirror_output: false,
            now_ms: 1_000,
            capture_dims: (1920, 1080),
            negotiated_codec: None,
        }
    }

    /// Quiet Broadcast Desk toolbar height constant (TD-7).
    #[test]
    fn io_bar_height_is_54_pt() {
        assert!((IO_BAR_HEIGHT - 54.0).abs() < f32::EPSILON);
    }

    /// Dead-space primary pointer-down emits `DragWindow`, double-click emits
    /// `TitlebarDoubleClick`, and clicking an interactive pill never drags.
    #[test]
    fn dead_space_emits_drag_and_double_click_while_pills_do_not() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let state = SinkState::Ready;
        let (_dir, controller, _shared) = testutil::controller(state.clone());
        let c = ctx(&cameras, &modes, &sinks, &state);

        let egui_ctx = egui::Context::default();
        theme::apply_theme(&egui_ctx, false, false, false);
        egui_ctx.enable_accesskit();

        // Warmup frame to discover the Models button rect.
        let warmup = testutil::headless_root(&egui_ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            io_bar(ui, &controller, &strings, &c, &mut PanelOut::default());
        });
        let models_rect = node_rect(&warmup, egui::accesskit::Role::Button, "Models");

        // Dead space well between Left identity and Center signal capsule.
        let dead_pos = egui::pos2(300.0, IO_BAR_HEIGHT * 0.5);

        // 1. Primary pointer-down on dead space -> DragWindow.
        let mut out_drag = PanelOut::default();
        let _ = testutil::headless_root(
            &egui_ctx,
            1440.0,
            900.0,
            1.0,
            vec![
                egui::Event::PointerMoved(dead_pos),
                egui::Event::PointerButton {
                    pos: dead_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut out_drag);
            },
        );
        assert!(
            out_drag
                .intents
                .iter()
                .any(|i| matches!(i, PanelIntent::DragWindow)),
            "expected DragWindow on dead-space press: {:?}",
            out_drag.intents
        );
        let _ = testutil::headless_root(
            &egui_ctx,
            1440.0,
            900.0,
            1.0,
            vec![egui::Event::PointerButton {
                pos: dead_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut PanelOut::default());
            },
        );

        // 2. Rapid second click on dead space -> TitlebarDoubleClick on release (no DragWindow).
        let mut out_dbl = PanelOut::default();
        let _ = testutil::headless_root(
            &egui_ctx,
            1440.0,
            900.0,
            1.0,
            testutil::pointer_click(dead_pos),
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut out_dbl);
            },
        );
        assert!(
            out_dbl
                .intents
                .iter()
                .any(|i| matches!(i, PanelIntent::TitlebarDoubleClick)),
            "expected TitlebarDoubleClick on dead-space double-click: {:?}",
            out_dbl.intents
        );
        assert!(
            !out_dbl
                .intents
                .iter()
                .any(|i| matches!(i, PanelIntent::DragWindow)),
            "double-click must not emit DragWindow"
        );

        // 3. Clicking the interactive Models pill emits OpenModelManager, NEVER DragWindow.
        let _ = testutil::headless_root(
            &egui_ctx,
            1440.0,
            900.0,
            1.0,
            vec![egui::Event::PointerMoved(models_rect.center())],
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut PanelOut::default());
            },
        );
        let mut out_pill = PanelOut::default();
        let _ = testutil::headless_root(
            &egui_ctx,
            1440.0,
            900.0,
            1.0,
            testutil::pointer_click(models_rect.center()),
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut out_pill);
            },
        );
        assert!(
            out_pill
                .intents
                .iter()
                .any(|i| matches!(i, PanelIntent::OpenModelManager(None))),
            "clicking Models pill must open Model Manager: {:?}",
            out_pill.intents
        );
        assert!(
            !out_pill.intents.iter().any(|i| matches!(
                i,
                PanelIntent::DragWindow | PanelIntent::TitlebarDoubleClick
            )),
            "clicking Models pill must never drag/zoom: {:?}",
            out_pill.intents
        );
    }

    /// Finding 17: the negotiated-mode row reports the codec the device
    /// ACTUALLY negotiated; an unknown codec hides the row instead of
    /// inventing one.
    #[test]
    fn negotiated_row_reports_the_actual_codec() {
        let strings = StringTable::new();
        assert_eq!(
            negotiated_row(&strings, (1920, 1080), Some(RawCaptureFormat::Mjpg)).as_deref(),
            Some("Negotiated: 1920×1080 · MJPG")
        );
        assert_eq!(
            negotiated_row(&strings, (640, 360), Some(RawCaptureFormat::Nv12)).as_deref(),
            Some("Negotiated: 640×360 · Raw YUYV")
        );
        assert_eq!(negotiated_row(&strings, (1920, 1080), None), None);
    }

    /// Acceptance: the bar renders across the full size × scale matrix for
    /// every state in the 7-state matrix in both Light and Dark themes.
    #[test]
    fn renders_across_sizes_scales_and_states() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let states = [
            SinkState::Ready,
            SinkState::PermissionDenied {
                denied_by: DeniedBy::Policy,
                remediation: std::borrow::Cow::Borrowed(""),
            },
            SinkState::NeedsSystemInstall {
                remediation: std::borrow::Cow::Borrowed(""),
            },
            SinkState::DeviceBusy,
            SinkState::DeviceLost,
            SinkState::ProducerNotConnected,
            SinkState::GpuDeviceLost,
        ];
        for dark in [false, true] {
            for state in &states {
                let (_dir, controller, _shared) = testutil::controller(state.clone());
                let c = ctx(&cameras, &modes, &sinks, state);
                for (width, height) in testutil::SIZES {
                    for scale in testutil::SCALES {
                        let egui_ctx = egui::Context::default();
                        theme::apply_theme(&egui_ctx, dark, false, false);
                        let mut out = PanelOut::default();
                        testutil::headless_in(&egui_ctx, width, height, scale, Vec::new(), |ui| {
                            io_bar(ui, &controller, &strings, &c, &mut out);
                        });
                        assert!(out.commands.is_empty());
                    }
                }
            }
        }
    }

    /// The 7-state CTA/tally matrix is decided correctly (pure logic).
    #[test]
    fn tally_matrix_matches_ui_ux() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let cases: Vec<(SinkState, StrKey)> = vec![
            (SinkState::Ready, StrKey::GlyphCircle),
            (
                SinkState::PermissionDenied {
                    denied_by: DeniedBy::Consent,
                    remediation: std::borrow::Cow::Borrowed(""),
                },
                StrKey::GlyphDenied,
            ),
            (
                SinkState::NeedsSystemInstall {
                    remediation: std::borrow::Cow::Borrowed(""),
                },
                StrKey::GlyphWarn,
            ),
            (SinkState::DeviceBusy, StrKey::GlyphWarn),
            (SinkState::DeviceLost, StrKey::GlyphWarn),
            (SinkState::ProducerNotConnected, StrKey::GlyphSpinner),
            (SinkState::GpuDeviceLost, StrKey::GlyphSpinner),
        ];
        for (state, glyph) in &cases {
            let (_dir, controller, _shared) = testutil::controller(state.clone());
            let c = ctx(&cameras, &modes, &sinks, state);
            let (got_glyph, label, _color) =
                tally_for(&controller, &strings, &c, &theme::ThemePalette::dark());
            assert_eq!(&got_glyph, glyph, "{state:?}");
            assert!(!label.is_empty(), "{state:?}");
        }
        let (_dir, controller, _shared) = testutil::controller(SinkState::Ready);
        let mut c = ctx(&cameras, &modes, &sinks, &SinkState::Ready);
        c.virtual_camera_live = true;
        let (glyph, label, _color) =
            tally_for(&controller, &strings, &c, &theme::ThemePalette::dark());
        assert_eq!(glyph, StrKey::GlyphDot);
        assert_eq!(label, strings.get(StrKey::TallyVirtualCameraOn));
    }

    /// Only `StopRetrying` maps to a frozen UiCommand; Start/Stop are
    /// shell-translated intents; `Starting…` is a transient non-interactive
    /// progress state.
    #[test]
    fn cta_command_mapping() {
        assert!(matches!(
            cta_command(Cta::StopRetrying),
            Some(UiCommand::StopRetrying)
        ));
        assert!(cta_command(Cta::Start).is_none());
        assert!(cta_command(Cta::Stop).is_none());
        assert!(cta_command(Cta::Starting).is_none());
        assert!(cta_command(Cta::None).is_none());
        assert_eq!(Cta::Starting.label_key(), Some(StrKey::CtaStarting));
    }

    #[test]
    fn preview_window_tally_is_not_a_virtual_camera() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let (_dir, mut controller, _shared) = testutil::controller(SinkState::Ready);
        let c = ctx(&cameras, &modes, &sinks, &SinkState::Ready);

        controller.set_preview_window_live(true);
        let (glyph, label, _color) =
            tally_for(&controller, &strings, &c, &theme::ThemePalette::dark());
        assert_eq!(glyph, StrKey::GlyphDot);
        assert_eq!(label, "Preview window on");
        assert_ne!(label, strings.get(StrKey::TallyVirtualCameraOn));
        assert_eq!(controller.cta(), Cta::Stop);
        assert!(controller.active_sink().is_none());

        controller.set_preview_window_live(false);
        let (_glyph, label, _color) =
            tally_for(&controller, &strings, &c, &theme::ThemePalette::dark());
        assert_eq!(label, strings.get(StrKey::TallyPreviewOnly));
        assert_eq!(controller.cta(), Cta::Start);
    }

    #[test]
    fn live_tally_names_the_sink() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let tmp = testutil::TempDir::new("tally-live-sink");
        let handle = PortHandle::new(MockPipeline {
            active_sink: Some(ActiveSink {
                id: "v4l2loopback".into(),
                kind: SinkKind::VirtualCamera,
                generation: 1,
            }),
            ..MockPipeline::default()
        });
        let mut controller = AppController::new(
            Box::new(handle),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );
        let _ = controller.build_view_model(1_000);
        assert_eq!(controller.cta(), Cta::Stop);

        let mut c = ctx(&cameras, &modes, &sinks, &SinkState::Ready);
        c.virtual_camera_live = true;
        let (glyph, label, _color) =
            tally_for(&controller, &strings, &c, &theme::ThemePalette::dark());
        assert_eq!(glyph, StrKey::GlyphDot);
        assert_eq!(label, strings.tally_virtual_camera_on_sink("v4l2loopback"));
        assert_eq!(label, "Virtual camera on — v4l2loopback");
    }

    #[test]
    fn busy_status_arms_stop_retrying_cta() {
        let busy = SinkState::DeviceBusy;
        let (_dir, mut controller, _shared) = testutil::controller(busy.clone());
        let _vm = controller.build_view_model(1_000);
        assert_eq!(controller.cta(), Cta::StopRetrying);
        assert!(matches!(
            cta_command(controller.cta()),
            Some(UiCommand::StopRetrying)
        ));
        assert!(controller.retry_countdown(1_000).is_some());
    }

    // -------------------------------------------------------------------------
    // UX-04: reserved logo slot + explicit blank-selector placeholders
    // -------------------------------------------------------------------------

    fn render_bar(
        controller: &AppController,
        strings: &StringTable,
        c: &IoBarCtx<'_>,
        width: f32,
        height: f32,
        scale: f32,
    ) -> (egui::FullOutput, PanelOut) {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        ctx.enable_accesskit();
        let mut out = PanelOut::default();
        let frame = testutil::headless_in(&ctx, width, height, scale, Vec::new(), |ui| {
            io_bar(ui, controller, strings, c, &mut out);
        });
        (frame, out)
    }

    fn combo_rect(out: &egui::FullOutput, value: &str) -> egui::Rect {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        update
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == egui::accesskit::Role::ComboBox)
            .find(|(_, node)| node.value() == Some(value))
            .map(|(_, node)| node.bounds().expect("combo node has bounds"))
            .map(|b| {
                egui::Rect::from_two_pos(
                    egui::pos2(b.x0 as f32, b.y0 as f32),
                    egui::pos2(b.x1 as f32, b.y1 as f32),
                )
            })
            .expect("combo node found")
    }

    fn combo_values(out: &egui::FullOutput) -> Vec<Option<&str>> {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        update
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == egui::accesskit::Role::ComboBox)
            .map(|(_, node)| node.value())
            .collect()
    }

    /// UX-04 / TD-6 acceptance: the logo slot is a 28×28 non-button rect at
    /// the bar's leading edge at every size × scale — and the camera selector
    /// is strictly to the right of it, vertically aligned.
    #[test]
    fn ux04_logo_slot_is_28px_non_button_at_leading_edge() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let state = SinkState::Ready;
        let (_dir, controller, _shared) = testutil::controller(state.clone());
        let c = ctx(&cameras, &modes, &sinks, &state);

        testutil::headless(1024.0, 768.0, 1.0, Vec::new(), |ui| {
            let resp = logo_slot(ui);
            assert_eq!(resp.rect.size(), egui::vec2(LOGO_SLOT_SIZE, LOGO_SLOT_SIZE));
            assert!(
                !resp.sense.interactive(),
                "the logo slot must stay a non-interactive identity mark"
            );
            assert!(
                logo_texture(ui.ctx()).is_some(),
                "embedded icon-128x128.png must decode and cache"
            );
        });

        for (width, height) in [(1024.0, 768.0), (1440.0, 900.0), (932.0, 618.0)] {
            for scale in testutil::SCALES {
                let egui_ctx = egui::Context::default();
                theme::apply(&egui_ctx);
                egui_ctx.enable_accesskit();
                let content_left = std::cell::Cell::new(f32::NAN);
                let logo = std::cell::Cell::new(egui::Rect::ZERO);
                let frame =
                    testutil::headless_in(&egui_ctx, width, height, scale, Vec::new(), |ui| {
                        content_left.set(ui.min_rect().left());
                        logo.set(io_bar(
                            ui,
                            &controller,
                            &strings,
                            &c,
                            &mut PanelOut::default(),
                        ));
                    });
                let at = format!("{width}×{height} @ {scale}");
                assert_eq!(
                    logo.get().size(),
                    egui::vec2(LOGO_SLOT_SIZE, LOGO_SLOT_SIZE),
                    "{at}"
                );
                assert!(
                    (logo.get().left() - (content_left.get() + theme::spacing::MD)).abs() < 0.01,
                    "{at}: slot not at the leading edge: {:?} vs content left {}",
                    logo.get(),
                    content_left.get()
                );
                let camera = combo_rect(&frame, "Select camera");
                assert!(
                    camera.left() > logo.get().right(),
                    "{at}: camera selector must sit strictly right of the logo: {camera:?} vs {:?}",
                    logo.get()
                );
                assert!(
                    (logo.get().center().y - camera.center().y).abs() < 0.5,
                    "{at}: slot not vertically aligned with the bar content"
                );
            }
        }
    }

    #[test]
    fn ux04_blank_selection_renders_frozen_placeholders() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let state = SinkState::Ready;
        let c = ctx(&cameras, &modes, &sinks, &state);

        let (_dir, controller, _shared) = testutil::controller(state.clone());
        assert!(controller.prefs().camera_id.is_none());
        assert!(controller.prefs().sink_id.is_none());
        let (out, _bar_out) = render_bar(&controller, &strings, &c, 1024.0, 768.0, 1.0);
        let values = combo_values(&out);
        assert!(
            values.contains(&Some("Select camera")),
            "camera combo must show the frozen placeholder: {values:?}"
        );
        assert!(
            values.contains(&Some("Select output")),
            "sink combo must show the frozen placeholder: {values:?}"
        );
        assert!(
            !values.contains(&Some("")),
            "no combo may render blank: {values:?}"
        );

        let (_dir2, mut controller2, _shared2) = testutil::controller(SinkState::Ready);
        let mut prefs = controller2.prefs().clone();
        prefs.camera_id = Some("no-such-camera".to_owned());
        prefs.sink_id = Some("no-such-sink".to_owned());
        controller2
            .apply_device_prefs(prefs)
            .expect("persist prefs");
        let (out, _bar_out) = render_bar(&controller2, &strings, &c, 1024.0, 768.0, 1.0);
        let values = combo_values(&out);
        assert!(values.contains(&Some("Select camera")), "{values:?}");
        assert!(values.contains(&Some("Select output")), "{values:?}");
        assert!(!values.contains(&Some("")), "{values:?}");

        let (_dir3, mut controller3, _shared3) = testutil::controller(SinkState::Ready);
        let mut prefs = controller3.prefs().clone();
        prefs.camera_id = Some("cam-0".to_owned());
        prefs.sink_id = Some("preview".to_owned());
        controller3
            .apply_device_prefs(prefs)
            .expect("persist prefs");
        let (out, _bar_out) = render_bar(&controller3, &strings, &c, 1024.0, 768.0, 1.0);
        let values = combo_values(&out);
        assert!(
            values.contains(&Some("FaceTime HD Camera")),
            "camera combo must show the selected name: {values:?}"
        );
        assert!(
            values.contains(&Some("Preview (In-App)")),
            "sink combo must show the selected name: {values:?}"
        );
    }

    #[test]
    fn ux04_selected_name_truncates_with_full_tooltip() {
        let strings = StringTable::new();
        let long = "Ultra Wide Master 9000 Mk II — Front Studio Camera".to_owned();
        assert_eq!(
            selector_label(&strings, StrKey::SelectCamera, Some(&long)),
            (long.as_str(), Some(long.as_str()))
        );
        assert_eq!(
            selector_label(&strings, StrKey::SelectCamera, None),
            ("Select camera", None)
        );
        assert_eq!(
            selector_label(&strings, StrKey::SelectOutput, Some("")),
            ("Select output", None)
        );

        let (cameras, modes, sinks) = options();
        let state = SinkState::Ready;

        let (_dir, mut controller, _shared) = testutil::controller(state.clone());
        let mut prefs = controller.prefs().clone();
        prefs.camera_id = Some("cam-0".to_owned());
        prefs.sink_id = Some("v4l2loopback".to_owned());
        controller.apply_device_prefs(prefs).expect("persist prefs");
        let c = ctx(&cameras, &modes, &sinks, &state);
        let (out, _bar_out) = render_bar(&controller, &strings, &c, 1024.0, 768.0, 1.0);
        let short = combo_rect(&out, "FaceTime HD Camera");
        assert!(
            (short.width() - COMBO_MIN_WIDTH).abs() < 0.5,
            "combo must keep its 150 px floor: {short:?}"
        );

        let long_name = "L".repeat(400);
        let cameras_long = vec![CameraOption {
            id: "long".into(),
            name: long_name.clone(),
        }];
        let (_dir2, mut controller2, _shared2) = testutil::controller(SinkState::Ready);
        let mut prefs = controller2.prefs().clone();
        prefs.camera_id = Some("long".to_owned());
        controller2
            .apply_device_prefs(prefs)
            .expect("persist prefs");
        let c2 = ctx(&cameras_long, &modes, &sinks, &state);
        let (out, _bar_out) = render_bar(&controller2, &strings, &c2, 1024.0, 768.0, 1.0);
        let wide = combo_rect(&out, &long_name);
        assert!(
            wide.width() > COMBO_MIN_WIDTH && wide.width() < 1024.0,
            "an overlong name must truncate inside the bar, not expand: {wide:?}"
        );
    }

    fn node_rect(out: &egui::FullOutput, role: egui::accesskit::Role, text: &str) -> egui::Rect {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        update
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == role)
            .find(|(_, node)| node.label().or(node.value()) == Some(text))
            .map(|(_, node)| node.bounds().expect("node has bounds"))
            .map(|b| {
                egui::Rect::from_two_pos(
                    egui::pos2(b.x0 as f32, b.y0 as f32),
                    egui::pos2(b.x1 as f32, b.y1 as f32),
                )
            })
            .unwrap_or_else(|| panic!("no {role:?} node with text {text:?}"))
    }

    fn node_rect_by_text(out: &egui::FullOutput, text: &str) -> egui::Rect {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        update
            .nodes
            .iter()
            .find(|(_, node)| node.label().or(node.value()) == Some(text))
            .map(|(_, node)| node.bounds().expect("node has bounds"))
            .map(|b| {
                egui::Rect::from_two_pos(
                    egui::pos2(b.x0 as f32, b.y0 as f32),
                    egui::pos2(b.x1 as f32, b.y1 as f32),
                )
            })
            .unwrap_or_else(|| panic!("no node with text {text:?}"))
    }

    /// UX-09 (Task 10) + 2027 redesign: the Camera & Output popover uses
    /// sunken segmented tabs for Resolution, Output fit, UI Scale, and
    /// Appearance, keeps output-side labels, and emits `SetAspectFill(true)`
    /// and `SetAppearanceMode(AppearanceMode::Dark)`.
    #[test]
    fn ux10_popover_aspect_fit_is_labelled_output_side() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let state = SinkState::Ready;
        let (_dir, controller, _shared) = testutil::controller(state.clone());
        let c = ctx(&cameras, &modes, &sinks, &state);
        assert!(
            !controller.prefs().aspect_fill,
            "fresh controller starts on Fit (whole frame)"
        );

        let egui_ctx = egui::Context::default();
        theme::apply(&egui_ctx);
        egui_ctx.enable_accesskit();

        let mut out1 = PanelOut::default();
        let frame1 = testutil::headless_in(&egui_ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            io_bar(ui, &controller, &strings, &c, &mut out1);
        });
        let trigger = node_rect(&frame1, egui::accesskit::Role::Button, "⚙ Camera & Output");

        let mut out2 = PanelOut::default();
        let frame2 = testutil::headless_in(
            &egui_ctx,
            1024.0,
            768.0,
            1.0,
            testutil::pointer_click(trigger.center()),
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut out2);
            },
        );
        let _section = node_rect(&frame2, egui::accesskit::Role::Label, "Output fit");
        let contain = node_rect_by_text(&frame2, "Fit (whole frame)");
        let cover = node_rect_by_text(&frame2, "Fill (center-crop)");
        let _dark_tab = node_rect_by_text(&frame2, "Dark");
        assert!(contain.width() > 0.0 && cover.width() > 0.0);

        let update = frame2
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        for bare in ["Fit", "Fill"] {
            assert!(
                !update
                    .nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some(bare)),
                "the bare {bare:?} segment label must be gone from the popover"
            );
        }

        let hover = testutil::headless_in(
            &egui_ctx,
            1024.0,
            768.0,
            1.0,
            vec![egui::Event::PointerMoved(cover.center())],
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut PanelOut::default());
            },
        );
        let cover_settled = node_rect_by_text(&hover, "Fill (center-crop)");
        let dark_settled = node_rect_by_text(&hover, "Dark");
        let _hover_cover = testutil::headless_in(
            &egui_ctx,
            1024.0,
            768.0,
            1.0,
            vec![egui::Event::PointerMoved(cover_settled.center())],
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut PanelOut::default());
            },
        );
        let mut out3 = PanelOut::default();
        let _frame3 = testutil::headless_in(
            &egui_ctx,
            1024.0,
            768.0,
            1.0,
            testutil::pointer_click(cover_settled.center()),
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut out3);
            },
        );
        assert!(
            out3.intents
                .iter()
                .any(|i| matches!(i, PanelIntent::SetAspectFill(true))),
            "clicking Fill (center-crop) emits the output-side intent: {:?} (cover={cover:?} settled={cover_settled:?})",
            out3.intents
        );

        let _hover_dark = testutil::headless_in(
            &egui_ctx,
            1024.0,
            768.0,
            1.0,
            vec![egui::Event::PointerMoved(dark_settled.center())],
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut PanelOut::default());
            },
        );
        let mut out4 = PanelOut::default();
        let _frame4 = testutil::headless_in(
            &egui_ctx,
            1024.0,
            768.0,
            1.0,
            testutil::pointer_click(dark_settled.center()),
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut out4);
            },
        );
        assert!(
            out4.intents
                .iter()
                .any(|i| matches!(i, PanelIntent::SetAppearanceMode(AppearanceMode::Dark))),
            "clicking Dark emits SetAppearanceMode(Dark): {:?}",
            out4.intents
        );
    }

    #[test]
    fn theme_toggle_button_sits_left_of_models_and_flips_polarity() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let state = SinkState::Ready;
        let (_dir, controller, _shared) = testutil::controller(state.clone());
        let c = ctx(&cameras, &modes, &sinks, &state);

        for (dark, expected_label, expected_mode) in [
            (
                false,
                strings.get(StrKey::AppearanceDark),
                AppearanceMode::Dark,
            ),
            (
                true,
                strings.get(StrKey::AppearanceLight),
                AppearanceMode::Light,
            ),
        ] {
            let egui_ctx = egui::Context::default();
            theme::apply_theme(&egui_ctx, dark, false, false);
            egui_ctx.enable_accesskit();

            let frame = testutil::headless_in(&egui_ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
                io_bar(ui, &controller, &strings, &c, &mut PanelOut::default());
            });
            let models_rect = node_rect(
                &frame,
                egui::accesskit::Role::Button,
                strings.get(StrKey::ToolbarModels),
            );
            let toggle_rect = node_rect(&frame, egui::accesskit::Role::Button, expected_label);
            assert!(
                toggle_rect.right() <= models_rect.left() + 0.5,
                "theme toggle {toggle_rect:?} must sit left of Models {models_rect:?}"
            );

            let mut out = PanelOut::default();
            let _ = testutil::headless_in(
                &egui_ctx,
                1440.0,
                900.0,
                1.0,
                testutil::pointer_click(toggle_rect.center()),
                |ui| {
                    io_bar(ui, &controller, &strings, &c, &mut out);
                },
            );
            assert!(
                out.intents
                    .iter()
                    .any(|i| matches!(i, PanelIntent::SetAppearanceMode(m) if *m == expected_mode)),
                "dark={dark} click must emit SetAppearanceMode({expected_mode:?}): {:?}",
                out.intents
            );
        }
    }
}
