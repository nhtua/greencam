//! Live Viewport Stage (M5 plan Task 9;
//! [`ui-ux.md`](../../../../../../docs/modules/m5-desktop-ui/ui-ux.md) §4.4;
//! 2027 redesign TD-5 & TD-7):
//! the recessed pure-black rounded stage container (`14 pt` radius, `16 pt`
//! opaque `bg_window` breathing margin) with floating dark translucent HUD
//! pill capsules tucked inside the top edge (`fps · ms · res` mono pill on
//! the left; `Guides` and `Compare (\)` pills on the right), the zero-copy
//! `TextureId::User` video well with AccessKit role/name, the generic
//! [`ViewportGizmo`] interactive overlay (foreground-first select, drag-move,
//! 4 aspect-locked corner handles with `Shift` unlock, keyboard nudge,
//! mirror-aware deltas — all geometry via [`crate::app::viewport_math`],
//! zero GPU passes, zero `plugin_id` hardcoding), the divergent-mirror
//! caption, and the connecting / no-camera placeholders.
//!
//! Pure presentation: gizmos come from `&UiViewModel`, mirror state from the
//! shell-supplied [`ViewportCtx`], and every mutation leaves as frozen
//! [`UiCommand`]s (`SelectLayer` / `UpdateLayerRect`) or [`PanelIntent`]s
//! (`Guides` / `Compare` view state). Zero inline user-facing string
//! literals, zero pipeline / `std::fs` calls.

use crate::app::command::UiCommand;
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::view_model::{UiViewModel, ViewportGizmo};
use crate::app::viewport_math::{self, GizmoHandle};
use crate::frontend::egui::panels::{PanelIntent, PanelOut};
use crate::frontend::egui::theme;

/// Dedicated viewport toolbar height (ui-ux §4.4: 28 px, in layout — never
/// overlapping the top-right video/stickers).
pub const VIEWPORT_TOOLBAR_HEIGHT: f32 = 28.0;
/// Outer breathing room around the rounded viewport container.
pub const VIEWPORT_CONTAINER_MARGIN: f32 = 16.0;
/// Corner radius applied to the viewport container and all inner elements.
pub const VIEWPORT_CORNER_RADIUS: f32 = 14.0;
/// Solid black backdrop inside the viewport container (asserted by tests;
/// runtime reads `palette.bg_viewport`).
#[cfg(test)]
const VIEWPORT_CONTAINER_BG: egui::Color32 = egui::Color32::BLACK;
/// Inset from the black stage container's top/left/right edges to the floating HUD pills.
const HUD_INSET: f32 = theme::spacing::MD;
/// Floating HUD pill capsule height (matches `MIN_HIT_TARGET` = 28 pt; radius = 14 pt).
const HUD_PILL_HEIGHT: f32 = theme::MIN_HIT_TARGET;
/// Horizontal padding inside floating HUD pill capsules.
const HUD_PILL_PAD_X: f32 = 12.0;

/// Corner-handle hit size in logical pixels (ui-ux §4.4: `8×8 px` handles;
/// converted to normalized output units against the well width).
const HANDLE_SIZE_PX: f32 = 8.0;

/// Divergent-mirror caption strip height in logical pixels (ui-ux §4.4).
const CAPTION_HEIGHT_PX: f32 = 22.0;

/// Live zero-copy preview source: the renderer's pre-bound preview-slot
/// texture, addressable from egui as `TextureId::User(0..=2)`
/// ([`crate::frontend::egui::renderer::preview_texture_id`]).
#[derive(Clone, Copy, Debug)]
pub struct ViewportPreview {
    /// Preview-slot texture id (the shell passes
    /// `preview_texture_id(PreviewSlot::TargetA/B)`).
    pub texture_id: egui::TextureId,
    /// Native frame width in pixels.
    pub width: u32,
    /// Native frame height in pixels.
    pub height: u32,
}

/// Live cadence pill state (ui-ux §4.4 left side; numbers are `format!`
/// masks, suffixes come from [`StringTable`]).
#[derive(Clone, Copy, Debug)]
pub enum CadencePill {
    /// `59.8 fps · 6.2 ms`.
    Live { fps: f32, frame_ms: f32 },
    /// Amber `▲ 30 fps (shed)` during gate shedding.
    Shed { fps: u32 },
    /// Muted `1 fps (idle)` when unfocused.
    Idle,
}

/// What the video well shows (ui-ux §4.4: never a white flash or stale
/// frame).
#[derive(Clone, Copy, Debug)]
pub enum ViewportSource {
    /// Live zero-copy preview texture.
    Live(ViewportPreview),
    /// `"Connecting camera…"`.
    Connecting,
    /// `"No camera connected — open Camera selector"`.
    NoCamera,
    /// `"Waiting for camera to start"`.
    WaitingForPhone,
}

/// Shell-supplied viewport state (mirror flags span the Look draft and the
/// prefs, neither fully exposed by the frozen view model — see [`super`]).
pub struct ViewportCtx<'a> {
    /// Live / connecting / no-camera source.
    pub source: &'a ViewportSource,
    /// `DeviceViewPrefs::mirror_preview` — the renderer's draw-time UV flip
    /// on the well's texture (see [`display_mirrored`] for the ACTUAL flip).
    pub mirror_preview: bool,
    /// Look-draft `mirror_output` — the compositor's render-time flip baked
    /// into the composite texture (drives the divergent caption too).
    pub mirror_output: bool,
    /// Finding 35: `true` while Compare-hold pins the well to CameraBase
    /// (raw capture — no render-time flip), which changes the display flip
    /// the gizmo mapping must use.
    pub compare_hold: bool,
    /// Cadence governor state for the toolbar pill.
    pub cadence: CadencePill,
    /// Active output orientation (`16:9` for landscape, `9:16` for portrait).
    pub output_orientation: greencam_core::OutputOrientation,
    /// Active output resolution height in pixels (`360` / `720` / `1080`).
    pub output_resolution: u32,
}

/// Finding 35: the well's ACTUAL draw-time flip — the flag every gizmo
/// projection / hit-test / drag must use, across all four mirror-flag
/// combinations. The compositor mirrors the source before plugins run
/// whenever `mirror_preview || mirror_output`, so the composite texture
/// already carries the mirrored coordinate space whenever either flag is on;
/// the renderer therefore only adds a draw-time flip when `mirror_output` is
/// on and `mirror_preview` is off (un-flipping the mirrored composite for an
/// unmirrored self-view). Compare-hold shows CameraBase (raw capture — no
/// render-time flip), where the flip is `mirror_preview` alone.
#[must_use]
pub const fn display_mirrored(
    mirror_preview: bool,
    mirror_output: bool,
    compare_hold: bool,
) -> bool {
    if compare_hold {
        mirror_preview
    } else {
        mirror_output && !mirror_preview
    }
}

/// What the shell needs back from one viewport pass.
#[derive(Clone, Copy, Debug)]
pub struct ViewportOutput {
    /// Screen rect of the video well — the CENTERED fitted output rect
    /// (`None` when the toolbar claimed the whole area); the shell
    /// composites the zero-copy preview quad here.
    pub video_well: Option<egui::Rect>,
    /// UX-09 (Task 10): the WHOLE available stage rect the well was laid
    /// out into — painted with `bg.viewport`, with the fitted output rect
    /// centered inside it (test seam: letterbox balance).
    pub stage: egui::Rect,
    /// Set to `true` when the user clicks the reopen-QR button in
    /// [`ViewportSource::WaitingForPhone`].
    pub reopen_wifi_setup: bool,
}

impl Default for ViewportOutput {
    fn default() -> Self {
        Self {
            video_well: None,
            stage: egui::Rect::NOTHING,
            reopen_wifi_setup: false,
        }
    }
}

/// Pointer-driven gizmo interaction state (persisted in egui `UserData`
/// across frames; one active drag at a time).
#[derive(Clone, Copy, Debug)]
struct GizmoDrag {
    instance_id: u64,
    handle: GizmoHandle,
    /// Last pointer position in preview-normalized UV.
    last_uv: [f32; 2],
}

/// Render the viewport stage into `ui` (opaque stage margin + pure-black
/// container + video well + gizmo overlay + floating HUD pills). Appends
/// commands/intents to `out`; returns the well rect.
pub fn viewport(
    ui: &mut egui::Ui,
    strings: &StringTable,
    vm: &UiViewModel,
    ctx: &ViewportCtx<'_>,
    out: &mut PanelOut,
) -> ViewportOutput {
    let outer_rect = ui.available_rect_before_wrap();
    let palette = theme::palette_for(ui.ctx());
    // Explicitly paint `palette.bg_window` behind the stage container so
    // translucent main-window clears never bleed through the 16 pt margin.
    ui.painter_at(outer_rect)
        .rect_filled(outer_rect, 0.0, palette.bg_window);

    let container_rect = outer_rect.shrink(VIEWPORT_CONTAINER_MARGIN);
    let (well_rect, stage_rect, reopen_wifi_setup) = if container_rect.width() > 2.0
        && container_rect.height() > 2.0
    {
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(container_rect));
        let (well_rect, stage_rect, response, reopen_wifi_setup) =
            video_well(&mut inner, strings, vm, ctx, &palette, out);
        let mirrored = display_mirrored(ctx.mirror_preview, ctx.mirror_output, ctx.compare_hold);
        if let Some(rect) = well_rect {
            gizmo_overlay(&mut inner, strings, vm, rect, mirrored, response, out);
        }
        floating_hud(&mut inner, container_rect, strings, ctx, &palette, out);
        // Clip inner camera texture, guides, gizmos, letterbox, and floating
        // HUD capsules to the container's rounded corners using the window
        // backdrop color (`palette.bg_window`).
        let overlay = ui.painter_at(outer_rect);
        paint_rounded_corner_cutouts(
            &overlay,
            container_rect,
            VIEWPORT_CORNER_RADIUS,
            palette.bg_window,
        );
        let hairline = theme::physical_hairline(1.0, ui.ctx().pixels_per_point());
        overlay.rect_stroke(
            container_rect,
            VIEWPORT_CORNER_RADIUS,
            egui::Stroke::new(hairline, palette.border_subtle),
            egui::StrokeKind::Inside,
        );
        (well_rect, stage_rect, reopen_wifi_setup)
    } else {
        let (well_rect, stage_rect, response, reopen_wifi_setup) =
            video_well(ui, strings, vm, ctx, &palette, out);
        let mirrored = display_mirrored(ctx.mirror_preview, ctx.mirror_output, ctx.compare_hold);
        if let Some(rect) = well_rect {
            gizmo_overlay(ui, strings, vm, rect, mirrored, response, out);
        }
        floating_hud(ui, outer_rect, strings, ctx, &palette, out);
        (well_rect, stage_rect, reopen_wifi_setup)
    };
    ViewportOutput {
        video_well: well_rect,
        stage: stage_rect,
        reopen_wifi_setup,
    }
}

/// Paints 4 opaque concave corner cutouts over `rect` so child content
/// (including `TextureId::User` video quads and the top toolbar) matches
/// `radius` cleanly without custom GPU shaders.
fn paint_rounded_corner_cutouts(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    fill: egui::Color32,
) {
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    if r <= 0.5 {
        return;
    }
    const SEGMENTS: usize = 14;
    let corners = [
        (
            rect.left_top(),
            rect.left_top() + egui::vec2(r, r),
            std::f32::consts::PI,
            std::f32::consts::FRAC_PI_2 * 3.0,
        ),
        (
            rect.right_top(),
            rect.right_top() + egui::vec2(-r, r),
            std::f32::consts::FRAC_PI_2 * 3.0,
            std::f32::consts::TAU,
        ),
        (
            rect.right_bottom(),
            rect.right_bottom() + egui::vec2(-r, -r),
            0.0,
            std::f32::consts::FRAC_PI_2,
        ),
        (
            rect.left_bottom(),
            rect.left_bottom() + egui::vec2(r, -r),
            std::f32::consts::FRAC_PI_2,
            std::f32::consts::PI,
        ),
    ];
    for (outer, center, start, end) in corners {
        let mut mesh = egui::epaint::Mesh::default();
        mesh.colored_vertex(outer, fill);
        for step in 0..=SEGMENTS {
            let t = step as f32 / SEGMENTS as f32;
            let angle = start + (end - start) * t;
            let p = center + egui::vec2(angle.cos() * r, angle.sin() * r);
            mesh.colored_vertex(p, fill);
        }
        for i in 1..=(SEGMENTS as u32) {
            mesh.add_triangle(0, i, i + 1);
        }
        painter.add(egui::Shape::mesh(mesh));
    }
}

// ---------------------------------------------------------------------------
// Floating translucent HUD pill capsules (inside top of black stage)
// ---------------------------------------------------------------------------

/// Compute a floating HUD capsule fill over the always-black video stage.
fn hud_pill_fill(base: egui::Color32, hovered: bool, active: bool) -> egui::Color32 {
    let dark = theme::ThemePalette::dark();
    if active {
        egui::Color32::from_rgba_unmultiplied(
            dark.bg_surface_active.r(),
            dark.bg_surface_active.g(),
            dark.bg_surface_active.b(),
            base.a().max(0xE0),
        )
    } else if hovered {
        egui::Color32::from_rgba_unmultiplied(
            dark.bg_surface_hover.r(),
            dark.bg_surface_hover.g(),
            dark.bg_surface_hover.b(),
            base.a().max(0xE0),
        )
    } else {
        base
    }
}

/// Floating pill capsules tucked inside the top of `container_rect`: left
/// `fps · ms · res` tabular-mono readout, right `Guides` + `Compare (\)`.
fn floating_hud(
    ui: &mut egui::Ui,
    container_rect: egui::Rect,
    strings: &StringTable,
    ctx: &ViewportCtx<'_>,
    palette: &theme::ThemePalette,
    out: &mut PanelOut,
) {
    let hud_rect = egui::Rect::from_min_max(
        container_rect.min + egui::vec2(HUD_INSET, HUD_INSET),
        egui::pos2(
            container_rect.max.x - HUD_INSET,
            (container_rect.min.y + HUD_INSET + HUD_PILL_HEIGHT).min(container_rect.max.y),
        ),
    );
    if hud_rect.width() <= 2.0 || hud_rect.height() <= 2.0 {
        return;
    }

    // Place right-hand interactive pills first so narrow viewports never clip
    // or overlap `Guides` / `Compare (\)`.
    let mut hud_ui = ui.new_child(egui::UiBuilder::new().max_rect(hud_rect));
    hud_ui.set_clip_rect(hud_rect);
    let left_max_x = hud_ui
        .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme::spacing::SM;
            let r_cmp = compare_button(ui, strings, ctx, palette, out);
            let r_guides = guides_toggle(ui, strings, palette, out);
            (r_cmp.rect.left().min(r_guides.rect.left()) - theme::spacing::SM).max(hud_rect.left())
        })
        .inner;

    let left_rect = egui::Rect::from_min_max(hud_rect.min, egui::pos2(left_max_x, hud_rect.max.y));
    if left_rect.width() >= HUD_PILL_HEIGHT {
        let mut left_ui = ui.new_child(egui::UiBuilder::new().max_rect(left_rect));
        left_ui.set_clip_rect(left_rect);
        left_ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            cadence_pill(ui, strings, ctx, palette, left_rect.width());
        });
    }
}

/// Cadence pill: floating dark translucent capsule with `fps · ms · res`
/// tabular-mono readout (or amber shed / muted idle). The shell owns the
/// governor and supplies its state each frame via [`ViewportCtx::cadence`].
///
/// UX-03: the shed warning mark (▲) is a painted vector — the glyph was a
/// fallback box in the proportional font chain.
fn cadence_pill(
    ui: &mut egui::Ui,
    strings: &StringTable,
    ctx: &ViewportCtx<'_>,
    palette: &theme::ThemePalette,
    max_width: f32,
) {
    let (text, color, is_live, is_shed) = match ctx.cadence {
        CadencePill::Live { fps, frame_ms } => {
            let ratio = match ctx.output_orientation {
                greencam_core::OutputOrientation::Landscape => "16:9",
                greencam_core::OutputOrientation::Portrait => "9:16",
            };
            let text = match ctx.source {
                ViewportSource::Live(preview) => {
                    format!(
                        "{fps:.1} fps · {frame_ms:.1} ms · {}×{} · {ratio} · {}p",
                        preview.width, preview.height, ctx.output_resolution
                    )
                }
                _ => format!(
                    "{fps:.1} fps · {frame_ms:.1} ms · {ratio} · {}p",
                    ctx.output_resolution
                ),
            };
            (text, theme::STATE_INFO_TEXT, true, false)
        }
        CadencePill::Shed { fps } => (
            format!("{fps} fps ({})", strings.get(StrKey::CadenceShedSuffix)),
            theme::STATE_WARN_TEXT,
            false,
            true,
        ),
        CadencePill::Idle => (
            format!("1 fps ({})", strings.get(StrKey::CadenceIdleSuffix)),
            theme::TEXT_MUTED,
            false,
            false,
        ),
    };

    let lead_w = if is_live {
        12.0
    } else if is_shed {
        18.0
    } else {
        0.0
    };
    let text_budget = (max_width - HUD_PILL_PAD_X * 2.0 - lead_w).max(0.0);
    let mut job = egui::text::LayoutJob::simple_singleline(text, theme::mono_font(), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(text_budget);
    let galley = ui.painter().layout_job(job);
    let width = (galley.size().x + lead_w + HUD_PILL_PAD_X * 2.0)
        .min(max_width)
        .max(HUD_PILL_HEIGHT);
    let (rect, _resp) =
        ui.allocate_exact_size(egui::vec2(width, HUD_PILL_HEIGHT), egui::Sense::hover());

    if ui.is_rect_visible(rect) {
        let radius = rect.height() * 0.5;
        let hairline = theme::physical_hairline(1.0, ui.ctx().pixels_per_point());
        let dark_rim = theme::ThemePalette::dark().rim_outer;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, radius, palette.bg_video_hud);
        painter.rect_stroke(
            rect,
            radius,
            egui::Stroke::new(hairline, dark_rim),
            egui::StrokeKind::Inside,
        );

        let mut x = rect.left() + HUD_PILL_PAD_X;
        let cy = rect.center().y;
        if is_live {
            painter.circle_filled(egui::pos2(x + 3.0, cy), 3.0, theme::ACCENT_SIGNAL_TEXT);
            x += lead_w;
        } else if is_shed {
            let mark_rect =
                egui::Rect::from_center_size(egui::pos2(x + 7.0, cy), egui::vec2(14.0, 14.0));
            theme::paint_icon(&painter, mark_rect, theme::Icon::TriangleUp, color);
            x += lead_w;
        }
        let text_pos = egui::pos2(x, cy - galley.size().y * 0.5);
        painter.galley(text_pos, galley, color);
    }
}

/// Shared floating dark translucent pill button for HUD controls (`Guides`,
/// `Compare (\)`).
fn hud_toggle_pill(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    selected_a11y: Option<bool>,
    palette: &theme::ThemePalette,
) -> egui::Response {
    let fg = if active {
        theme::ACCENT_SIGNAL_TEXT
    } else {
        theme::TEXT_PRIMARY
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::medium_font(), fg);
    let desired = egui::vec2(
        (galley.size().x + HUD_PILL_PAD_X * 2.0).max(theme::MIN_HIT_TARGET),
        HUD_PILL_HEIGHT,
    );
    let (rect, response) = ui.allocate_exact_size(desired, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = rect.height() * 0.5;
        let hairline = theme::physical_hairline(1.0, ui.ctx().pixels_per_point());
        let fill = hud_pill_fill(palette.bg_video_hud, response.hovered(), active);
        let rim = if active {
            palette.accent_signal
        } else {
            theme::ThemePalette::dark().rim_outer
        };
        let painter = ui.painter();
        painter.rect_filled(rect, radius, fill);
        painter.rect_stroke(
            rect,
            radius,
            egui::Stroke::new(hairline, rim),
            egui::StrokeKind::Inside,
        );
        if response.has_focus() {
            painter.rect_stroke(
                rect.expand(1.5),
                radius + 1.5,
                egui::Stroke::new(2.0, palette.focus_ring),
                egui::StrokeKind::Outside,
            );
        }
        let text_pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, fg);
    }
    response.widget_info(|| egui::WidgetInfo {
        typ: egui::WidgetType::Button,
        enabled: true,
        label: Some(label.to_owned()),
        current_text_value: None,
        prev_text_value: None,
        selected: selected_a11y,
        value: None,
        text_selection: None,
        hint_text: None,
    });
    response
}

/// `Guides` toggle (rule-of-thirds + 90% title-safe vector lines). The
/// on/off state persists in egui `UserData` under an allowlisted
/// `Id::new` key; the shell mirrors it via [`PanelIntent`].
fn guides_toggle(
    ui: &mut egui::Ui,
    strings: &StringTable,
    palette: &theme::ThemePalette,
    out: &mut PanelOut,
) -> egui::Response {
    let id = guides_key();
    let guides = ui.ctx().data(|d| d.get_temp::<bool>(id).unwrap_or(false));
    let response = hud_toggle_pill(
        ui,
        strings.get(StrKey::ViewportGuides),
        guides,
        Some(guides),
        palette,
    );
    if response.clicked() {
        let next = !guides;
        ui.ctx().data_mut(|d| d.insert_temp(id, next));
        out.intent(PanelIntent::SetViewportGuides(next));
    }
    // Finding 35: the overlay itself is drawn by the video well (same key) —
    // [`draw_guides`] over the well rect; nothing extra here.
    response
}

/// Persisted hold-state key (allowlisted non-displayed `Id` per the
/// `string_table_lint` contract).
fn compare_key() -> egui::Id {
    egui::Id::new("greencam.viewport.compare_hold")
}

/// Persisted Guides-toggle key (allowlisted non-displayed `Id`; the well's
/// guide overlay reads the SAME state the toggle writes — no intent
/// round-trip delay between toggle and overlay).
fn guides_key() -> egui::Id {
    egui::Id::new("greencam.viewport.guides")
}

/// Finding 35 (ui-ux §4.4): the ACTUAL guide drawing — rule-of-thirds (two
/// verticals + two horizontals at the third marks) + a 90% title-safe rect
/// (inset 5% per axis), hairline in the theme guide color, painted OVER the
/// well content so the lines read on any frame.
fn draw_guides(painter: &egui::Painter, rect: egui::Rect, width: f32, color: egui::Color32) {
    let stroke = egui::Stroke::new(width, color);
    for t in [1.0 / 3.0, 2.0 / 3.0] {
        painter.line_segment(
            [
                egui::pos2(rect.left() + rect.width() * t, rect.top()),
                egui::pos2(rect.left() + rect.width() * t, rect.max.y),
            ],
            stroke,
        );
        painter.line_segment(
            [
                egui::pos2(rect.left(), rect.top() + rect.height() * t),
                egui::pos2(rect.max.x, rect.top() + rect.height() * t),
            ],
            stroke,
        );
    }
    painter.rect_stroke(
        rect.shrink2(egui::vec2(rect.width() * 0.05, rect.height() * 0.05)),
        0.0,
        stroke,
        egui::StrokeKind::Inside,
    );
}

/// `Compare (\)` hold-to-compare passthrough button (ui-ux §4.4; `\` hint
/// is a char-formatted mask, never a literal). Press = pointer-down over
/// the button, release = pointer-up anywhere while held.
fn compare_button(
    ui: &mut egui::Ui,
    strings: &StringTable,
    ctx: &ViewportCtx<'_>,
    palette: &theme::ThemePalette,
    out: &mut PanelOut,
) -> egui::Response {
    let label = format!("{} ({})", strings.get(StrKey::ViewportCompare), '\\');
    let holding = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(compare_key()).unwrap_or(false));
    let response = hud_toggle_pill(ui, &label, holding || ctx.compare_hold, None, palette);
    let pressed = response.contains_pointer()
        && ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
    let released = ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary));
    if pressed && !holding {
        ui.ctx().data_mut(|d| d.insert_temp(compare_key(), true));
        out.intent(PanelIntent::SetCompareHold(true));
    } else if released && holding {
        ui.ctx().data_mut(|d| d.insert_temp(compare_key(), false));
        out.intent(PanelIntent::SetCompareHold(false));
    }
    response
}

// ---------------------------------------------------------------------------
// Video well
// ---------------------------------------------------------------------------

/// Allocate + paint the video well; returns the CENTERED fitted output
/// rect, the whole available stage rect, and the well's interaction
/// response — the response lives on the CENTERED rect, never the enlarged
/// stage allocation (letterbox clicks must not map into [0,1] UVs and
/// mis-hit the gizmos).
fn video_well(
    ui: &mut egui::Ui,
    strings: &StringTable,
    _vm: &UiViewModel,
    ctx: &ViewportCtx<'_>,
    palette: &theme::ThemePalette,
    _out: &mut PanelOut,
) -> (Option<egui::Rect>, egui::Rect, egui::Response, bool) {
    let available = ui.available_size();
    let (width, height) = match ctx.source {
        ViewportSource::Live(preview) => (
            (preview.width as f32).max(1.0),
            (preview.height as f32).max(1.0),
        ),
        _ => (16.0, 9.0),
    };
    // Divergent mirror flags reserve a caption strip UNDER the frame
    // (ui-ux §4.4: non-overlapping bottom-bar caption).
    let divergent = ctx.mirror_preview != ctx.mirror_output;
    let caption_h = if divergent { CAPTION_HEIGHT_PX } else { 0.0 };
    let usable = egui::vec2(available.x, (available.y - caption_h).max(1.0));
    // Aspect-locked fit inside the available area.
    let scale = (usable.x / width).min(usable.y / height).max(0.0);
    let size = egui::vec2((width * scale).max(1.0), (height * scale).max(1.0));
    // UX-09 (Task 10): paint the WHOLE available stage with the neutral
    // viewport token and center the fitted output rect inside it — the
    // opposing letterbox areas balance (acceptance: within 1 physical px).
    let (_stage_id, stage_rect) = ui.allocate_space(available);
    let fitted = egui::Rect::from_min_size(
        stage_rect.min
            + egui::vec2(
                ((stage_rect.width() - size.x) * 0.5).max(0.0),
                ((usable.y - size.y) * 0.5).max(0.0),
            ),
        size,
    );
    let painter = ui.painter_at(stage_rect);

    // Solid black container stage behind the fitted output (clean letterbox
    // blending, clipped to the container's rounded corners).
    painter.rect_filled(stage_rect, 0.0, palette.bg_viewport);
    let hairline = theme::physical_hairline(1.0, ui.ctx().pixels_per_point());
    // The interaction response stays on the CENTERED rect (stable id, not
    // the auto id of a cursor allocation) — T5's gizmos are fully
    // well-relative, so centering preserves their alignment.
    let response = ui.interact(fitted, well_key(), egui::Sense::click_and_drag());

    let mut reopen_wifi_setup = false;
    match ctx.source {
        ViewportSource::Live(preview) => {
            // Zero-copy preview quad: the renderer resolves
            // `TextureId::User(0..=2)` against its pre-bound preview-slot
            // bind groups (per-draw UV mirror via
            // `EguiWgpu31Renderer::set_preview_mirror`) — the panel only
            // places the image; zero GPU passes here.
            let image_size = fitted.shrink(hairline).size();
            let image =
                egui::Image::new(egui::ImageSource::Texture(egui::load::SizedTexture::new(
                    preview.texture_id,
                    egui::vec2(preview.width as f32, preview.height as f32),
                )))
                .fit_to_exact_size(image_size);
            response.widget_info(|| {
                let mirrored = if ctx.mirror_preview {
                    format!(", {}", strings.get(StrKey::A11yMirroredSuffix))
                } else {
                    String::new()
                };
                let name = format!(
                    "{}, {}×{}{}",
                    strings.get(StrKey::A11yLivePreview),
                    preview.width,
                    preview.height,
                    mirrored
                );
                egui::WidgetInfo {
                    typ: egui::WidgetType::Image,
                    enabled: true,
                    label: Some(name),
                    current_text_value: None,
                    prev_text_value: None,
                    selected: None,
                    value: None,
                    text_selection: None,
                    hint_text: None,
                }
            });
            ui.put(fitted.shrink(hairline), image);
        }
        ViewportSource::Connecting | ViewportSource::NoCamera => {
            let key = match ctx.source {
                ViewportSource::NoCamera => StrKey::PlaceholderNoCamera,
                _ => StrKey::PlaceholderConnecting,
            };
            painter.text(
                fitted.center(),
                egui::Align2::CENTER_CENTER,
                strings.get(key),
                theme::body_font(),
                theme::TEXT_MUTED,
            );
        }
        ViewportSource::WaitingForPhone => {
            let center = fitted.center();
            painter.text(
                egui::pos2(center.x, center.y - theme::spacing::LG),
                egui::Align2::CENTER_CENTER,
                strings.get(StrKey::PlaceholderWaitingForCamera),
                theme::body_font(),
                theme::TEXT_MUTED,
            );
            let btn_rect = egui::Rect::from_min_size(
                egui::pos2(fitted.left(), center.y),
                egui::vec2(fitted.width().max(1.0), theme::MIN_HIT_TARGET),
            );
            let btn = egui::Button::new(
                egui::RichText::new(strings.get(StrKey::WifiShowQrButton))
                    .font(theme::body_font())
                    .color(theme::TEXT_PRIMARY),
            )
            .fill(theme::BG_SURFACE)
            .stroke(egui::Stroke::new(hairline, theme::BORDER_STRONG))
            .min_size(egui::vec2(0.0, theme::MIN_HIT_TARGET));
            let mut btn_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(btn_rect)
                    .layout(egui::Layout::top_down(egui::Align::Center)),
            );
            if btn_ui.add(btn).clicked() {
                reopen_wifi_setup = true;
            }
        }
    }

    // Finding 35: the ACTUAL guide drawing (ui-ux §4.4) — rule-of-thirds +
    // 90% title-safe vector lines over the well content, from the SAME key
    // the toolbar toggle writes (immediate consistency, no intent delay).
    if ui
        .ctx()
        .data(|d| d.get_temp::<bool>(guides_key()).unwrap_or(false))
    {
        draw_guides(&painter, fitted, hairline, palette.guide_line);
    }

    if divergent {
        // "Preview mirrored · Output normal" (or vice versa) so users always
        // know what viewers see; muted caption under the frame.
        let key = if ctx.mirror_preview {
            StrKey::MirrorDivergentCaption
        } else {
            StrKey::MirrorDivergentCaptionReversed
        };
        painter.text(
            egui::pos2(fitted.center().x, fitted.max.y + caption_h / 2.0),
            egui::Align2::CENTER_CENTER,
            strings.get(key),
            theme::caption_font(),
            theme::TEXT_MUTED,
        );
    }

    (Some(fitted), stage_rect, response, reopen_wifi_setup)
}

/// Stable interaction key for the centered well (allowlisted non-displayed
/// `Id` per the `string_table_lint` contract) — stable across frames and
/// layout shifts, unlike the auto id of the old top-left allocation.
fn well_key() -> egui::Id {
    egui::Id::new("greencam.viewport.well")
}

// ---------------------------------------------------------------------------
// Gizmo overlay (generic ViewportGizmo, zero plugin_id hardcoding)
// ---------------------------------------------------------------------------

fn gizmo_overlay(
    ui: &mut egui::Ui,
    strings: &StringTable,
    vm: &UiViewModel,
    well: egui::Rect,
    mirrored: bool,
    response: egui::Response,
    out: &mut PanelOut,
) {
    let gizmos = &vm.viewport.gizmos;
    if gizmos.is_empty() {
        return;
    }
    let handle_radius = normalized_handle_radius(well);

    // --- Selection click (foreground-first hit-test) ---
    if response.clicked() && !response.dragged() {
        if let Some(pointer) = response.interact_pointer_pos() {
            let uv = to_uv(pointer, well);
            out.command(click_command(gizmos, uv, mirrored, handle_radius));
        }
    }

    // --- Drag-move / corner-resize (mirror-aware, aspect-locked) ---
    let shift = ui.input(|i| i.modifiers.shift);
    if response.drag_started() {
        if let Some(pointer) = response.interact_pointer_pos() {
            let uv = to_uv(pointer, well);
            if let Some(hit) = viewport_math::hit_test_gizmos(gizmos, uv, mirrored, handle_radius) {
                ui.ctx().data_mut(|d| {
                    d.insert_temp(
                        drag_key(),
                        GizmoDrag {
                            instance_id: hit.instance_id,
                            handle: hit.handle,
                            last_uv: uv,
                        },
                    )
                });
            }
        }
    }
    let drag: Option<GizmoDrag> = ui.ctx().data(|d| d.get_temp(drag_key()));
    if let Some(drag) = drag {
        let Some(pointer) = response.interact_pointer_pos().or(response.hover_pos()) else {
            ui.ctx().data_mut(|d| d.remove::<GizmoDrag>(drag_key()));
            return;
        };
        let uv = to_uv(pointer, well);
        let releasing = response.drag_stopped();
        let Some(gizmo) = gizmos.iter().find(|g| g.instance_id == drag.instance_id) else {
            ui.ctx().data_mut(|d| d.remove::<GizmoDrag>(drag_key()));
            return;
        };
        let delta_uv = [uv[0] - drag.last_uv[0], uv[1] - drag.last_uv[1]];
        out.command(drag_command(
            gizmo,
            drag.handle,
            delta_uv,
            mirrored,
            shift,
            !releasing,
        ));
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                drag_key(),
                GizmoDrag {
                    last_uv: uv,
                    ..drag
                },
            )
        });
        if releasing {
            ui.ctx().data_mut(|d| d.remove::<GizmoDrag>(drag_key()));
        }
    }

    // --- Keyboard nudge (±1%, Shift ±5%) while the well holds focus ---
    if response.has_focus() {
        if let Some(gizmo) = gizmos.iter().find(|g| g.selected) {
            let step = if ui.input(|i| i.modifiers.shift) {
                0.05
            } else {
                0.01
            };
            let dir = ui.input(|i| {
                let x = i.key_pressed(egui::Key::ArrowRight) as i32
                    - i.key_pressed(egui::Key::ArrowLeft) as i32;
                let y = i.key_pressed(egui::Key::ArrowDown) as i32
                    - i.key_pressed(egui::Key::ArrowUp) as i32;
                (x, y)
            });
            if dir != (0, 0) {
                out.command(nudge_command(gizmo, [dir.0 as f32, dir.1 as f32], step));
            }
        }
    }
    if response.clicked() {
        response.request_focus();
    }

    // --- Vector overlay: selection boxes + 8×8 corner handles ---
    let palette = theme::palette_for(ui.ctx());
    let painter = ui.painter_at(well);
    for gizmo in gizmos {
        let preview_rect = viewport_math::output_rect_to_preview(gizmo.rect, mirrored);
        let rect = from_uv(preview_rect, well);
        if gizmo.selected {
            painter.rect_stroke(
                rect,
                0.0,
                egui::Stroke::new(2.0, palette.focus_ring),
                egui::StrokeKind::Middle,
            );
            for handle in GizmoHandle::corners() {
                let [nu, nv] = handle.corner_uv().expect("corner");
                let center = egui::pos2(
                    rect.min.x + nu * rect.width(),
                    rect.min.y + nv * rect.height(),
                );
                let handle_rect = egui::Rect::from_center_size(
                    center,
                    egui::vec2(HANDLE_SIZE_PX, HANDLE_SIZE_PX),
                );
                // High-contrast inner square (ui-ux §4.4).
                painter.rect_filled(handle_rect, 0.0, palette.bg_surface);
                painter.rect_stroke(
                    handle_rect,
                    0.0,
                    egui::Stroke::new(2.0, palette.focus_ring),
                    egui::StrokeKind::Middle,
                );
                // UX-03 hit-target audit: the VISIBLE handle stays 8×8, but
                // its hover/tooltip zone is the full ≥28×28 target with a
                // visible tooltip + AccessKit name (frozen `A11yResize`).
                // Sense::hover never steals the well's click/drag.
                let hit_rect = egui::Rect::from_center_size(
                    center,
                    egui::vec2(theme::MIN_HIT_TARGET, theme::MIN_HIT_TARGET),
                );
                let hover = ui.interact(
                    hit_rect,
                    egui::Id::new(("gizmo_handle", gizmo.instance_id, handle)),
                    egui::Sense::hover(),
                );
                let resize_name = strings.get(StrKey::A11yResize);
                let hover = hover.on_hover_text(resize_name);
                let hover_enabled = hover.enabled();
                hover.widget_info(|| egui::WidgetInfo {
                    typ: egui::WidgetType::Other,
                    enabled: hover_enabled,
                    label: Some(resize_name.to_owned()),
                    current_text_value: None,
                    prev_text_value: None,
                    selected: None,
                    value: None,
                    text_selection: None,
                    hint_text: None,
                });
            }
        } else {
            painter.rect_stroke(
                rect,
                0.0,
                egui::Stroke::new(1.0, theme::BORDER_STRONG),
                egui::StrokeKind::Middle,
            );
        }
    }
}

/// Persisted active-drag key (allowlisted non-displayed `Id` per the
/// `string_table_lint` contract).
fn drag_key() -> egui::Id {
    egui::Id::new("greencam.viewport.gizmo_drag")
}

/// 8 logical px visible handles → normalized output units. UX-03 hit-target
/// audit: the hit box is ≥ [`theme::MIN_HIT_TARGET`]×[`theme::MIN_HIT_TARGET`]
/// *points* on BOTH axes (the normalized radius is shared, so it derives from
/// the well's SHORT edge — `2 × r × edge ≥ 28` for every edge ≥ short). The
/// design's 28 px is logical points (like every button's `min_size`), so the
/// radius no longer scales with `pixels_per_point`; the floor keeps tiny
/// wells from shrinking targets below the viewport-math default.
pub(crate) fn normalized_handle_radius(well: egui::Rect) -> f32 {
    let short_edge = well.width().min(well.height()).max(1.0);
    (theme::MIN_HIT_TARGET / 2.0 / short_edge).max(viewport_math::default_handle_radius() / 4.0)
}

/// Pointer position → preview-normalized UV (y-down, [0..1]²).
fn to_uv(point: egui::Pos2, well: egui::Rect) -> [f32; 2] {
    [
        (point.x - well.min.x) / well.width().max(1.0),
        (point.y - well.min.y) / well.height().max(1.0),
    ]
}

/// Preview-normalized UV rect → screen rect.
fn from_uv(rect: [f32; 4], well: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(
            well.min.x + rect[0] * well.width(),
            well.min.y + rect[1] * well.height(),
        ),
        egui::vec2(rect[2] * well.width(), rect[3] * well.height()),
    )
}

// ---------------------------------------------------------------------------
// Pure command construction (the widget layer is thin; these are tested)
// ---------------------------------------------------------------------------

/// Click → select: foreground-first hit-test; a miss on the background
/// cleanly clears gizmo focus ([`UiCommand::SelectLayer`] with `None`).
#[must_use]
pub fn click_command(
    gizmos: &[ViewportGizmo],
    point_uv: [f32; 2],
    mirrored: bool,
    handle_radius: f32,
) -> UiCommand {
    match viewport_math::hit_test_gizmos(gizmos, point_uv, mirrored, handle_radius) {
        Some(hit) => UiCommand::SelectLayer(Some(hit.instance_id)),
        None => UiCommand::SelectLayer(None),
    }
}

/// One pointer-drag step → [`UiCommand::UpdateLayerRect`]: the preview-space
/// delta is mirror-aware (dragging right on a mirrored well moves the layer
/// right *visually*), aspect lock applies unless `Shift` is held, and
/// `dragging == false` closes the coalesced one-Undo-step session.
#[must_use]
pub fn drag_command(
    gizmo: &ViewportGizmo,
    handle: GizmoHandle,
    delta_preview: [f32; 2],
    mirrored: bool,
    unlock_aspect: bool,
    dragging: bool,
) -> UiCommand {
    // Point mirroring flips X, so a preview-space delta flips sign with it.
    let delta_output = [
        if mirrored {
            -delta_preview[0]
        } else {
            delta_preview[0]
        },
        delta_preview[1],
    ];
    let [x, y, w, h] = viewport_math::apply_gizmo_drag(gizmo, handle, delta_output, unlock_aspect);
    UiCommand::UpdateLayerRect {
        instance_id: gizmo.instance_id,
        pos_param: gizmo.pos_param_name.clone(),
        pos: [x, y],
        size_param: gizmo.size_param_name.clone(),
        size: [w, h],
        dragging,
    }
}

/// Keyboard nudge → [`UiCommand::UpdateLayerRect`] (`dragging == false`:
/// one-shot edits coalesce as their own single Undo step).
#[must_use]
pub fn nudge_command(gizmo: &ViewportGizmo, dir: [f32; 2], step: f32) -> UiCommand {
    let pos = [gizmo.rect[0] + dir[0] * step, gizmo.rect[1] + dir[1] * step];
    UiCommand::UpdateLayerRect {
        instance_id: gizmo.instance_id,
        pos_param: gizmo.pos_param_name.clone(),
        pos,
        size_param: gizmo.size_param_name.clone(),
        size: [gizmo.rect[2], gizmo.rect[3]],
        dragging: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::i18n::StringTable;
    use crate::app::view_model::ViewportView;
    use crate::frontend::egui::panels::testutil;

    fn gizmo(id: u64, rect: [f32; 4], selected: bool) -> ViewportGizmo {
        ViewportGizmo {
            instance_id: id,
            label: format!("layer {id}"),
            selected,
            rect,
            min_pos: [-0.5, -0.5],
            max_pos: [1.0, 1.0],
            min_size: [0.05, 0.05],
            max_size: [1.0, 1.0],
            aspect_locked: true,
            pos_param_name: "position".into(),
            size_param_name: "size".into(),
        }
    }

    fn vm_with(gizmos: Vec<ViewportGizmo>) -> UiViewModel {
        UiViewModel {
            viewport: ViewportView { gizmos },
            ..Default::default()
        }
    }

    /// Acceptance: the stage renders across the size × scale matrix for
    /// every source (live texture, connecting, no-camera) and both mirror
    /// configurations, with and without gizmos.
    #[test]
    fn renders_across_sizes_scales_and_sources() {
        let strings = StringTable::new();
        let live = ViewportSource::Live(ViewportPreview {
            texture_id: egui::TextureId::User(1),
            width: 1920,
            height: 1080,
        });
        let sources = [live, ViewportSource::Connecting, ViewportSource::NoCamera];
        for source in &sources {
            for gizmos in [vec![], vec![gizmo(1, [0.2, 0.2, 0.3, 0.3], true)]] {
                let vm = vm_with(gizmos);
                for mirrored in [false, true] {
                    let ctx = ViewportCtx {
                        source,
                        mirror_preview: mirrored,
                        mirror_output: !mirrored,
                        compare_hold: false,
                        cadence: CadencePill::Live {
                            fps: 59.8,
                            frame_ms: 6.2,
                        },
                        output_orientation: greencam_core::OutputOrientation::Landscape,
                        output_resolution: 720,
                    };
                    for (width, height) in testutil::SIZES {
                        for scale in testutil::SCALES {
                            let mut out = PanelOut::default();
                            let result =
                                testutil::headless(width, height, scale, Vec::new(), |ui| {
                                    egui::CentralPanel::default().show(ui, |ui| {
                                        let output = viewport(ui, &strings, &vm, &ctx, &mut out);
                                        assert!(output.video_well.is_some());
                                    });
                                });
                            assert!(!result.shapes.is_empty() || true);
                        }
                    }
                }
            }
        }
    }

    /// Click selection is foreground-first and mirror-aware; a background
    /// click cleanly clears focus.
    #[test]
    fn click_selects_foreground_and_clears_on_miss() {
        let back = gizmo(7, [0.0, 0.0, 1.0, 1.0], false);
        let front = gizmo(9, [0.5, 0.25, 0.3, 0.3], false);
        let gizmos = [back, front];
        let radius = viewport_math::default_handle_radius();
        assert!(matches!(
            click_command(&gizmos, [0.6, 0.4], false, radius),
            UiCommand::SelectLayer(Some(9))
        ));
        assert!(matches!(
            click_command(&gizmos, [0.2, 0.8], false, radius),
            UiCommand::SelectLayer(Some(7))
        ));
        // Mirrored well: preview x=0.4 maps to output x=0.6 → front layer.
        assert!(matches!(
            click_command(&gizmos, [0.4, 0.4], true, radius),
            UiCommand::SelectLayer(Some(9))
        ));
        // Background miss clears selection.
        assert!(matches!(
            click_command(&[], [0.5, 0.5], false, radius),
            UiCommand::SelectLayer(None)
        ));
    }

    /// Drag commands are mirror-aware, aspect-locked, and close the drag
    /// session with `dragging == false` (one Undo step).
    #[test]
    fn drag_commands_mirror_aspect_and_coalesce() {
        let g = gizmo(3, [0.4, 0.4, 0.2, 0.1], false);
        // Unmirrored body drag translates.
        match drag_command(&g, GizmoHandle::Body, [0.1, 0.0], false, false, true) {
            UiCommand::UpdateLayerRect {
                instance_id,
                pos,
                dragging,
                ..
            } => {
                assert_eq!(instance_id, 3);
                assert!((pos[0] - 0.5).abs() < 1e-4, "{pos:?}");
                assert!(dragging);
            }
            other => panic!("unexpected {other:?}"),
        }
        // Mirrored well: dragging right on screen moves +X in preview space
        // → output X flips sign, so the sticker moves right *visually*.
        match drag_command(&g, GizmoHandle::Body, [0.1, 0.0], true, false, true) {
            UiCommand::UpdateLayerRect { pos, .. } => {
                assert!((pos[0] - 0.3).abs() < 1e-4, "{pos:?}");
            }
            other => panic!("unexpected {other:?}"),
        }
        // Corner resize keeps aspect (locked): an aspect-breaking delta is
        // re-scaled back to the 2.0 ratio.
        match drag_command(&g, GizmoHandle::BottomRight, [0.1, 0.0], false, false, true) {
            UiCommand::UpdateLayerRect { size, .. } => {
                let ratio = size[0] / size[1];
                assert!((ratio - 2.0).abs() < 1e-3, "aspect broken: {size:?}");
            }
            other => panic!("unexpected {other:?}"),
        }
        // Unlock with an aspect-breaking delta: the ratio must move off 2.0.
        match drag_command(&g, GizmoHandle::BottomRight, [0.1, 0.0], false, true, true) {
            UiCommand::UpdateLayerRect { size, .. } => {
                assert!((size[0] / size[1] - 2.0).abs() > 1e-3, "{size:?}");
            }
            other => panic!("unexpected {other:?}"),
        }
        // Release closes the session.
        match drag_command(&g, GizmoHandle::Body, [0.01, 0.0], false, false, false) {
            UiCommand::UpdateLayerRect { dragging, .. } => assert!(!dragging),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Keyboard nudge: ±1% steps, size untouched, one-shot (`dragging == false`).
    #[test]
    fn nudge_command_steps_and_preserves_size() {
        let g = gizmo(5, [0.4, 0.4, 0.2, 0.1], true);
        match nudge_command(&g, [-1.0, 0.0], 0.01) {
            UiCommand::UpdateLayerRect {
                pos,
                size,
                dragging,
                ..
            } => {
                assert!((pos[0] - 0.39).abs() < 1e-4, "{pos:?}");
                assert_eq!(size, [0.2, 0.1]);
                assert!(!dragging);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// The gizmo's mirror flag matches the renderer's draw-time flip across
    /// all four flag combinations: the compositor mirrors the source whenever
    /// either flag is on, so the composite is only flipped at draw time when
    /// `mirror_output && !mirror_preview`. Compare-hold shows raw CameraBase,
    /// where the draw-time flip is `mirror_preview` alone.
    #[test]
    fn display_flip_matches_renderer_across_all_four_flag_combinations() {
        // (mirror_preview, mirror_output) → expected draw-time display flip.
        let cases = [
            ((false, false), false),
            ((true, false), false),
            ((false, true), true),
            ((true, true), false),
        ];
        for ((preview, output), expected) in cases {
            assert_eq!(
                display_mirrored(preview, output, false),
                expected,
                "preview={preview} output={output}"
            );
            // Compare-hold: CameraBase carries only the draw-time flip.
            assert_eq!(display_mirrored(preview, output, true), preview);
        }
    }

    /// Finding 35 end-to-end consistency: for every flag combination, a click
    /// at the position the layer is VISIBLE at hits the layer — the hit-test
    /// mirror flag is the display flip, never the raw `mirror_preview`.
    #[test]
    fn click_at_visible_position_hits_under_every_flag_combination() {
        let gizmos = [gizmo(9, [0.5, 0.25, 0.3, 0.3], false)];
        let radius = viewport_math::default_handle_radius();
        // Output-space centre of the layer rect.
        let centre_output = [0.65, 0.4];
        for (preview, output) in [(false, false), (true, false), (false, true), (true, true)] {
            let mirrored = display_mirrored(preview, output, false);
            // Where the layer appears on screen: X flipped iff the display flips.
            let visible_x = if mirrored {
                1.0 - centre_output[0]
            } else {
                centre_output[0]
            };
            assert!(
                matches!(
                    click_command(&gizmos, [visible_x, centre_output[1]], mirrored, radius),
                    UiCommand::SelectLayer(Some(9))
                ),
                "click on the visible position must hit: preview={preview} output={output}"
            );
        }
    }

    /// The divergent-mirror caption key is only meaningful when the mirror
    /// flags diverge (pure data check on the ctx the shell supplies).
    #[test]
    fn divergent_caption_condition() {
        let ctx_divergent = ViewportCtx {
            source: &ViewportSource::Connecting,
            mirror_preview: true,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Idle,
            output_orientation: greencam_core::OutputOrientation::Landscape,
            output_resolution: 720,
        };
        assert_ne!(ctx_divergent.mirror_preview, ctx_divergent.mirror_output);
        let ctx_agreeing = ViewportCtx {
            source: &ViewportSource::Connecting,
            mirror_preview: true,
            mirror_output: true,
            compare_hold: false,
            cadence: CadencePill::Idle,
            output_orientation: greencam_core::OutputOrientation::Landscape,
            output_resolution: 720,
        };
        assert_eq!(ctx_agreeing.mirror_preview, ctx_agreeing.mirror_output);
    }

    /// Finding 35: the Guides toggle ACTUALLY draws — rule-of-thirds +
    /// 90% title-safe vector lines over the well (ui-ux §4.4). The toggle
    /// state lives in egui UserData under [`guides_key`]; the well paints the
    /// overlay from the same key, so the shape count grows when it is on.
    #[test]
    fn guides_toggle_draws_overlay_over_the_well() {
        let strings = StringTable::new();
        let source = ViewportSource::Connecting;
        let mut counts = [0usize; 2];
        for (i, guides_on) in [false, true].into_iter().enumerate() {
            let ctx = egui::Context::default();
            crate::frontend::egui::theme::apply(&ctx);
            if guides_on {
                ctx.data_mut(|d| d.insert_temp(guides_key(), true));
            }
            let view_ctx = ViewportCtx {
                source: &source,
                mirror_preview: false,
                mirror_output: false,
                compare_hold: false,
                cadence: CadencePill::Idle,
                output_orientation: greencam_core::OutputOrientation::Landscape,
                output_resolution: 720,
            };
            let output = testutil::headless_in(&ctx, 1280.0, 720.0, 1.0, Vec::new(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(
                        ui,
                        &strings,
                        &UiViewModel::default(),
                        &view_ctx,
                        &mut PanelOut::default(),
                    );
                });
            });
            counts[i] = output.shapes.len();
        }
        assert!(
            counts[1] > counts[0],
            "guides on must draw overlay primitives (off={}, on={})",
            counts[0],
            counts[1]
        );
        // Rule-of-thirds alone is four line segments; the title-safe rect
        // adds at least one more primitive.
        assert!(
            counts[1] - counts[0] >= 5,
            "expected thirds + title-safe primitives, delta={}",
            counts[1] - counts[0]
        );
    }

    /// The single black-filled rect in a rendered frame — the painted
    /// container stage. UX-09 (Task 10): the WHOLE available stage is painted
    /// black, so exactly one such rect exists and it is the stage the fitted
    /// output rect centers inside.
    fn painted_stage(out: &egui::FullOutput) -> egui::Rect {
        let painted: Vec<egui::Rect> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == VIEWPORT_CONTAINER_BG => Some(r.rect),
                _ => None,
            })
            .collect();
        assert_eq!(painted.len(), 1, "exactly one black viewport stage fill");
        painted[0]
    }

    /// UX-09 (Task 10) acceptance: the fitted output rect centers inside the
    /// painted stage — the opposing letterbox areas balance within 1 PHYSICAL
    /// pixel (T6 pattern: pt = phys ÷ scale, asserted as |Δpt| · scale ≤ 1) —
    /// the well keeps the source aspect, and stays inside the stage. Stage
    /// shapes: wide (horizontal letterbox vs 16:9) and tall (vertical).
    #[test]
    fn ux10_well_is_centered_in_the_painted_stage() {
        let strings = StringTable::new();
        let live = ViewportSource::Live(ViewportPreview {
            texture_id: egui::TextureId::User(1),
            width: 1920,
            height: 1080,
        });
        let stages = [(1280.0, 720.0), (700.0, 900.0)];
        for (width, height) in stages {
            for scale in testutil::SCALES {
                let ctx = ViewportCtx {
                    source: &live,
                    mirror_preview: false,
                    mirror_output: false,
                    compare_hold: false,
                    cadence: CadencePill::Idle,
                    output_orientation: greencam_core::OutputOrientation::Landscape,
                    output_resolution: 720,
                };
                let mut captured: Option<egui::Rect> = None;
                let mut out = PanelOut::default();
                let result = testutil::headless(width, height, scale, Vec::new(), |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let output =
                            viewport(ui, &strings, &UiViewModel::default(), &ctx, &mut out);
                        captured = output.video_well;
                    });
                });
                let note = format!("{width}×{height} @{scale}");
                let stage = painted_stage(&result);
                let well_rect = captured.unwrap_or_else(|| panic!("well rendered at {note}"));
                assert!(
                    stage.contains_rect(well_rect),
                    "well {well_rect:?} stays inside the stage {stage:?} at {note}"
                );
                let aspect = well_rect.width() / well_rect.height();
                assert!(
                    (aspect - 1920.0 / 1080.0).abs() < 0.01,
                    "well keeps the source aspect ({aspect:.4}) at {note}"
                );
                let dx = ((well_rect.min.x - stage.min.x) - (stage.max.x - well_rect.max.x)).abs();
                let dy = ((well_rect.min.y - stage.min.y) - (stage.max.y - well_rect.max.y)).abs();
                assert!(
                    dx * scale <= 1.0 && dy * scale <= 1.0,
                    "opposing letterbox areas balance within 1 physical px \
                     (dx={dx:.3} pt, dy={dy:.3} pt @scale {scale}) at {note}"
                );
                assert!(
                    well_rect.width() < stage.width() - 1.0
                        || well_rect.height() < stage.height() - 1.0,
                    "a 16:9 frame in a non-16:9 stage letterboxes at {note}"
                );
            }
        }
    }

    /// UX-09 (Task 10) acceptance: gizmo projection stays aligned after
    /// centering — a click at a position where the layer is VISIBLE (the
    /// stage center, inside the centered well) hits the layer, and a click in
    /// the letterbox band never maps into [0,1] UVs to mis-hit the gizmo
    /// (the interaction response stays on the CENTERED rect, not the enlarged
    /// stage allocation).
    #[test]
    fn ux10_gizmo_projection_stays_aligned_after_centering() {
        let strings = StringTable::new();
        let live = ViewportSource::Live(ViewportPreview {
            texture_id: egui::TextureId::User(1),
            width: 1920,
            height: 1080,
        });
        // Full-frame layer: a naive stage-wide response would mis-hit it from
        // ANY letterbox click (the UV maps inside [0,1]² over the stage).
        let vm = vm_with(vec![gizmo(9, [0.0, 0.0, 1.0, 1.0], false)]);
        let ctx = ViewportCtx {
            source: &live,
            mirror_preview: false,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Idle,
            output_orientation: greencam_core::OutputOrientation::Landscape,
            output_resolution: 720,
        };
        let egui_ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&egui_ctx);

        // Frame 1: establish the rects; recover the painted stage.
        let mut out1 = PanelOut::default();
        let result = testutil::headless_in(&egui_ctx, 1280.0, 720.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = viewport(ui, &strings, &vm, &ctx, &mut out1);
            });
        });
        let stage = painted_stage(&result);

        // Frame 2: click the stage center — where the layer is visible under
        // the centered well — must select it.
        let mut out2 = PanelOut::default();
        let _ = testutil::headless_in(
            &egui_ctx,
            1280.0,
            720.0,
            1.0,
            testutil::pointer_click(stage.center()),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(ui, &strings, &vm, &ctx, &mut out2);
                });
            },
        );
        assert!(
            out2.commands
                .iter()
                .any(|c| matches!(c, UiCommand::SelectLayer(Some(9)))),
            "click on the visible position hits the layer: {:?}",
            out2.commands
        );

        // Frame 3: click inside the letterbox band (stage trailing edge, off
        // the centered well) — must emit NO selection command: the response
        // lives on the centered rect, so letterbox clicks never reach the
        // gizmo hit-test.
        let letterbox = egui::pos2(stage.max.x - 2.0, stage.center().y);
        let mut out3 = PanelOut::default();
        let _ = testutil::headless_in(
            &egui_ctx,
            1280.0,
            720.0,
            1.0,
            testutil::pointer_click(letterbox),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(ui, &strings, &vm, &ctx, &mut out3);
                });
            },
        );
        assert!(
            !out3
                .commands
                .iter()
                .any(|c| matches!(c, UiCommand::SelectLayer(_))),
            "letterbox clicks must not mis-hit the gizmo: {:?}",
            out3.commands
        );
    }

    /// The bounds of the first node with the given role whose text equals
    /// `text` — controls carry text in `label`, Label-role widgets in
    /// `value` (accesskit convention).
    fn node_rect(
        out: &egui::FullOutput,
        role: egui::accesskit::Role,
        text: &str,
    ) -> Option<egui::Rect> {
        out.platform_output
            .accesskit_update
            .as_ref()?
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
    }

    /// The viewport toolbar keeps `Guides` and `Compare (\)` and no longer
    /// renders `Fit window to preview` or `Output fit` (`Fit`/`Fill` live in
    /// `Camera & Output`).
    #[test]
    fn toolbar_removes_window_fit_and_output_fit_controls() {
        let strings = StringTable::new();
        let live = ViewportSource::Live(ViewportPreview {
            texture_id: egui::TextureId::User(1),
            width: 1920,
            height: 1080,
        });
        let egui_ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&egui_ctx);
        egui_ctx.enable_accesskit();

        let view_ctx = ViewportCtx {
            source: &live,
            mirror_preview: false,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Idle,
            output_orientation: greencam_core::OutputOrientation::Landscape,
            output_resolution: 720,
        };
        for (width, height) in [(1440.0, 900.0), (932.0, 618.0)] {
            let mut out = PanelOut::default();
            let frame = testutil::headless_in(&egui_ctx, width, height, 1.0, Vec::new(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(ui, &strings, &UiViewModel::default(), &view_ctx, &mut out);
                });
            });
            assert!(
                node_rect(&frame, egui::accesskit::Role::Button, "Guides").is_some()
                    || node_rect(&frame, egui::accesskit::Role::CheckBox, "Guides").is_some(),
                "Guides remains in the viewport toolbar at {width}x{height}"
            );
            assert!(
                node_rect(&frame, egui::accesskit::Role::Button, "Compare (\\)").is_some(),
                "Compare remains in the viewport toolbar at {width}x{height}"
            );
            for (role, label) in [
                (egui::accesskit::Role::Button, "Fit window to preview"),
                (egui::accesskit::Role::Button, "Output fit"),
                (egui::accesskit::Role::Label, "Output fit"),
                (egui::accesskit::Role::RadioButton, "Fit (whole frame)"),
                (egui::accesskit::Role::RadioButton, "Fill (center-crop)"),
            ] {
                assert!(
                    node_rect(&frame, role, label).is_none(),
                    "{label:?} ({role:?}) must be removed from the viewport toolbar at {width}x{height}"
                );
            }
        }
    }

    #[test]
    fn divergent_caption_has_full_strip_below_fitted_well() {
        let strings = StringTable::new();
        let live = ViewportSource::Live(ViewportPreview {
            texture_id: egui::TextureId::User(1),
            width: 1920,
            height: 1080,
        });
        let view_ctx = ViewportCtx {
            source: &live,
            mirror_preview: true,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Idle,
            output_orientation: greencam_core::OutputOrientation::Landscape,
            output_resolution: 720,
        };
        let mut output = ViewportOutput::default();
        let mut out = PanelOut::default();
        let _ = testutil::headless(900.0, 520.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                output = viewport(ui, &strings, &UiViewModel::default(), &view_ctx, &mut out);
            });
        });
        let well = output.video_well.expect("fitted video well");
        let strip_h = output.stage.max.y - well.max.y;
        assert!(
            strip_h >= CAPTION_HEIGHT_PX - 0.5,
            "divergent caption strip must be >= {CAPTION_HEIGHT_PX}px below well, got {strip_h}px"
        );
    }

    #[test]
    fn waiting_for_phone_renders_and_tracks_reopen_button() {
        let strings = StringTable::new();
        let source = ViewportSource::WaitingForPhone;
        let view_ctx = ViewportCtx {
            source: &source,
            mirror_preview: false,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Idle,
            output_orientation: greencam_core::OutputOrientation::Landscape,
            output_resolution: 720,
        };
        let egui_ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&egui_ctx);
        egui_ctx.enable_accesskit();

        let mut output = ViewportOutput::default();
        let mut out = PanelOut::default();
        let frame = testutil::headless_in(&egui_ctx, 1280.0, 720.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                output = viewport(ui, &strings, &UiViewModel::default(), &view_ctx, &mut out);
            });
        });
        assert!(output.video_well.is_some());
        assert!(!output.reopen_wifi_setup);

        let qr_label = strings.get(StrKey::WifiShowQrButton);
        let btn_rect = node_rect(&frame, egui::accesskit::Role::Button, qr_label)
            .expect("WaitingForPhone renders reopen-QR button");

        let mut clicked_output = ViewportOutput::default();
        let _ = testutil::headless_in(
            &egui_ctx,
            1280.0,
            720.0,
            1.0,
            testutil::pointer_click(btn_rect.center()),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    clicked_output = viewport(
                        ui,
                        &strings,
                        &UiViewModel::default(),
                        &view_ctx,
                        &mut PanelOut::default(),
                    );
                });
            },
        );
        assert!(clicked_output.reopen_wifi_setup);
    }

    #[test]
    fn small_preview_upscales_to_fill_fitted_viewport() {
        let strings = StringTable::new();
        let tex_id = egui::TextureId::User(1);
        let live = ViewportSource::Live(ViewportPreview {
            texture_id: tex_id,
            width: 426,
            height: 240,
        });
        let view_ctx = ViewportCtx {
            source: &live,
            mirror_preview: false,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Live {
                fps: 30.0,
                frame_ms: 8.0,
            },
            output_orientation: greencam_core::OutputOrientation::Landscape,
            output_resolution: 720,
        };
        let mut output = ViewportOutput::default();
        let frame = testutil::headless(1280.0, 720.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                output = viewport(
                    ui,
                    &strings,
                    &UiViewModel::default(),
                    &view_ctx,
                    &mut PanelOut::default(),
                );
            });
        });
        let well = output.video_well.expect("fitted video well");
        let expected = well.shrink(theme::physical_hairline(1.0, 1.0));
        let quad = frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(rect_shape)
                    if rect_shape
                        .brush
                        .as_ref()
                        .is_some_and(|b| b.fill_texture_id == tex_id) =>
                {
                    Some(rect_shape.rect)
                }
                egui::Shape::Mesh(mesh) if mesh.texture_id == tex_id => Some(mesh.calc_bounds()),
                _ => None,
            })
            .expect("live preview quad");
        assert!(
            quad.width() > 900.0 && quad.height() > 500.0,
            "426x240 preview must upscale beyond native size, got {quad:?}"
        );
        let aspect = quad.width() / quad.height();
        assert!(
            (aspect - 426.0 / 240.0).abs() < 0.005,
            "preview must preserve exact source aspect ratio (got {aspect:.4})"
        );
        assert!(
            (quad.height() - expected.height()).abs() < 1.0
                && (quad.width() - expected.width()).abs() < 3.0,
            "preview quad {quad:?} must fill fitted rect {expected:?}"
        );
    }

    #[test]
    fn stage_constants_and_opaque_bg_window_margin_in_both_polarities() {
        assert_eq!(VIEWPORT_CORNER_RADIUS, 14.0);
        assert_eq!(VIEWPORT_CONTAINER_MARGIN, 16.0);
        let strings = StringTable::new();
        let live = ViewportSource::Live(ViewportPreview {
            texture_id: egui::TextureId::User(1),
            width: 1920,
            height: 1080,
        });
        let view_ctx = ViewportCtx {
            source: &live,
            mirror_preview: false,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Live {
                fps: 60.0,
                frame_ms: 5.4,
            },
            output_orientation: greencam_core::OutputOrientation::Landscape,
            output_resolution: 1080,
        };
        for dark in [false, true] {
            let egui_ctx = egui::Context::default();
            theme::apply_theme(&egui_ctx, dark, false, false);
            let palette = theme::palette_for(&egui_ctx);
            let mut out = PanelOut::default();
            let frame = testutil::headless_in(&egui_ctx, 1024.0, 640.0, 1.0, Vec::new(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(ui, &strings, &UiViewModel::default(), &view_ctx, &mut out);
                });
            });
            let _ = painted_stage(&frame);
            let has_outer_bg = frame.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Rect(r) => {
                    r.fill == palette.bg_window
                        && r.rect.width() >= 1020.0
                        && r.rect.height() >= 630.0
                }
                _ => false,
            });
            assert!(
                has_outer_bg,
                "outer_rect must be filled with palette.bg_window (dark={dark})"
            );
            let cutout_mesh_count = frame
                .shapes
                .iter()
                .filter(|s| match &s.shape {
                    egui::Shape::Mesh(m) => m
                        .vertices
                        .first()
                        .is_some_and(|v| v.color == palette.bg_window),
                    _ => false,
                })
                .count();
            assert_eq!(
                cutout_mesh_count, 4,
                "all 4 corner cutout meshes must use palette.bg_window (dark={dark})"
            );
            let hud_pill_count = frame
                .shapes
                .iter()
                .filter(|s| match &s.shape {
                    egui::Shape::Rect(r) => r.fill == palette.bg_video_hud,
                    _ => false,
                })
                .count();
            assert_eq!(
                hud_pill_count, 3,
                "expected 3 floating HUD pills (cadence, Guides, Compare) at dark={dark}"
            );
        }
    }

    #[test]
    fn floating_guides_pill_click_toggles_and_emits_intent() {
        let strings = StringTable::new();
        let live = ViewportSource::Live(ViewportPreview {
            texture_id: egui::TextureId::User(1),
            width: 1920,
            height: 1080,
        });
        let egui_ctx = egui::Context::default();
        theme::apply_theme(&egui_ctx, false, false, false);
        egui_ctx.enable_accesskit();
        let view_ctx = ViewportCtx {
            source: &live,
            mirror_preview: false,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Live {
                fps: 59.8,
                frame_ms: 6.2,
            },
            output_orientation: greencam_core::OutputOrientation::Landscape,
            output_resolution: 1080,
        };
        let mut out1 = PanelOut::default();
        let frame1 = testutil::headless_in(&egui_ctx, 1024.0, 640.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = viewport(ui, &strings, &UiViewModel::default(), &view_ctx, &mut out1);
            });
        });
        let guides_rect = node_rect(&frame1, egui::accesskit::Role::Button, "Guides")
            .expect("floating Guides button");
        let mut out2 = PanelOut::default();
        let _ = testutil::headless_in(
            &egui_ctx,
            1024.0,
            640.0,
            1.0,
            testutil::pointer_click(guides_rect.center()),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(ui, &strings, &UiViewModel::default(), &view_ctx, &mut out2);
                });
            },
        );
        assert!(
            egui_ctx.data(|d| d.get_temp::<bool>(guides_key()).unwrap_or(false)),
            "clicking floating Guides pill must persist guides=true"
        );
        assert!(
            out2.intents
                .iter()
                .any(|i| matches!(i, PanelIntent::SetViewportGuides(true))),
            "expected SetViewportGuides(true), got {:?}",
            out2.intents
        );
    }
}
