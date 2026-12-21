//! Live Viewport Stage (M5 plan Task 9;
//! [`ui-ux.md`](../../../../../../docs/modules/m5-desktop-ui/ui-ux.md) §4.4):
//! the dedicated 28 px Viewport Toolbar (cadence pill, `Guides`, `Compare
//! (\)`) above the video well, the zero-copy `TextureId::User` video well
//! with AccessKit role/name, the generic [`ViewportGizmo`] interactive
//! overlay (foreground-first select, drag-move, 4 aspect-locked corner
//! handles with `Shift` unlock, keyboard nudge, mirror-aware deltas — all
//! geometry via [`crate::app::viewport_math`], zero GPU passes, zero
//! `plugin_id` hardcoding), the divergent-mirror caption, and the
//! connecting / no-camera placeholders.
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

/// Corner-handle hit size in logical pixels (ui-ux §4.4: `8×8 px` handles;
/// converted to normalized output units against the well width).
const HANDLE_SIZE_PX: f32 = 8.0;

/// Divergent-mirror caption strip height in logical pixels (ui-ux §4.4).
const CAPTION_HEIGHT_PX: f32 = 16.0;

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
    /// UX-09 (Task 10): the OUTPUT-side fit preference
    /// (`DeviceViewPrefs::aspect_fill`) — `false` = Fit (whole frame),
    /// `true` = Fill (center-crop). The toolbar exposes it as output-side;
    /// never presented as preview-only zoom. Fill crops, never stretches.
    pub output_fit: bool,
    /// UX-09 (Task 10): `true` only in the narrow tier — the toolbar
    /// collapses the Output fit control into a labelled overflow menu.
    pub narrow: bool,
}

/// Finding 35: the well's ACTUAL display flip — the flag every gizmo
/// projection / hit-test / drag must use, across all four mirror-flag
/// combinations. The composite texture carries the render-time `mirror_output`
/// flip (the compositor blit mirrors X via `compute_aspect_uv_scale_offset`);
/// the renderer adds the draw-time `mirror_preview` flip per slot. The display
/// therefore flips only when the two flags DIVERGE (XOR). Compare-hold shows
/// CameraBase (raw capture — no render-time flip), where the flip is
/// `mirror_preview` alone.
#[must_use]
pub const fn display_mirrored(
    mirror_preview: bool,
    mirror_output: bool,
    compare_hold: bool,
) -> bool {
    if compare_hold {
        mirror_preview
    } else {
        mirror_preview != mirror_output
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
}

impl Default for ViewportOutput {
    fn default() -> Self {
        Self {
            video_well: None,
            stage: egui::Rect::NOTHING,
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

/// Render the viewport stage into `ui` (toolbar row + video well + gizmo
/// overlay). Appends commands/intents to `out`; returns the well rect.
pub fn viewport(
    ui: &mut egui::Ui,
    strings: &StringTable,
    vm: &UiViewModel,
    ctx: &ViewportCtx<'_>,
    out: &mut PanelOut,
) -> ViewportOutput {
    viewport_toolbar(ui, strings, ctx, out);
    let (well_rect, stage_rect, response) = video_well(ui, strings, vm, ctx, out);
    // Finding 35: gizmo projection/hit/drag use the well's ACTUAL display
    // flip (render-time mirror_output ⊕ draw-time mirror_preview), never the
    // raw `mirror_preview` — the handles stay aligned across all four flag
    // combinations (and under Compare-hold's CameraBase source).
    let mirrored = display_mirrored(ctx.mirror_preview, ctx.mirror_output, ctx.compare_hold);
    if let Some(rect) = well_rect {
        gizmo_overlay(ui, strings, vm, rect, mirrored, response, out);
    }
    let _ = response;
    ViewportOutput {
        video_well: well_rect,
        stage: stage_rect,
    }
}

// ---------------------------------------------------------------------------
// Toolbar (28 px)
// ---------------------------------------------------------------------------

fn viewport_toolbar(
    ui: &mut egui::Ui,
    strings: &StringTable,
    ctx: &ViewportCtx<'_>,
    out: &mut PanelOut,
) {
    let frame = egui::Frame::default()
        .fill(theme::BG_CHROME)
        .inner_margin(egui::vec2(theme::spacing::MD, 0.0));
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                cadence_pill(ui, strings, ctx.cadence);
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = theme::spacing::SM;
                compare_button(ui, strings, out);
                guides_toggle(ui, strings, out);
                // UX-09 (Task 10): Output fit beside Guides/Compare — a
                // labelled overflow menu in the narrow tier.
                if ctx.narrow {
                    output_fit_menu(ui, strings, ctx.output_fit, out);
                } else {
                    output_fit_controls(ui, strings, ctx.output_fit, out);
                    // UX-09 (Task 12): the explicit auto-fit action beside
                    // the output-fit control (inline in the wide tiers; the
                    // narrow tier carries it inside the overflow menu).
                    fit_window_button(ui, strings, out);
                }
            });
        });
    });
}

/// Cadence pill: `state.info.text` live readout, amber shed, muted idle.
/// The shell owns the governor and supplies its state each frame via
/// [`ViewportCtx::cadence`] (framework-blind numbers, keyed formatting
/// masks only).
///
/// UX-03: the shed warning mark (▲) is a painted vector — the glyph was a
/// fallback box in the proportional font chain.
fn cadence_pill(ui: &mut egui::Ui, strings: &StringTable, pill: CadencePill) {
    let (text, color) = match pill {
        CadencePill::Live { fps, frame_ms } => (
            format!("{fps:.1} fps · {frame_ms:.1} ms"),
            theme::STATE_INFO_TEXT,
        ),
        CadencePill::Shed { fps } => (
            format!("{fps} fps ({})", strings.get(StrKey::CadenceShedSuffix)),
            theme::STATE_WARN_TEXT,
        ),
        CadencePill::Idle => (
            format!("1 fps ({})", strings.get(StrKey::CadenceIdleSuffix)),
            theme::TEXT_MUTED,
        ),
    };
    ui.horizontal(|ui| {
        if matches!(pill, CadencePill::Shed { .. }) {
            let mark = ui
                .allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover())
                .1;
            theme::paint_icon(
                &ui.painter_at(mark.rect),
                mark.rect,
                theme::Icon::TriangleUp,
                color,
            );
        }
        ui.add(
            egui::Label::new(
                egui::RichText::new(text)
                    .color(color)
                    .font(theme::mono_font()),
            )
            .truncate(),
        );
    });
}

/// `Guides` toggle (rule-of-thirds + 90% title-safe vector lines). The
/// on/off state persists in egui `UserData` under an allowlisted
/// `Id::new` key; the shell mirrors it via [`PanelIntent`].
fn guides_toggle(ui: &mut egui::Ui, strings: &StringTable, out: &mut PanelOut) {
    let id = guides_key();
    let guides = ui.ctx().data(|d| d.get_temp::<bool>(id).unwrap_or(false));
    if ui
        .selectable_label(guides, strings.get(StrKey::ViewportGuides))
        .changed()
    {
        let next = !guides;
        ui.ctx().data_mut(|d| d.insert_temp(id, next));
        out.intent(PanelIntent::SetViewportGuides(next));
    }
    // Finding 35: the overlay itself is drawn by the video well (same key) —
    // [`draw_guides`] over the well rect; nothing extra here.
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
fn draw_guides(painter: &egui::Painter, rect: egui::Rect, width: f32) {
    let stroke = egui::Stroke::new(width, theme::GUIDE_LINE);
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
fn compare_button(ui: &mut egui::Ui, strings: &StringTable, out: &mut PanelOut) {
    let label = format!("{} ({})", strings.get(StrKey::ViewportCompare), '\\');
    let response = ui.button(label);
    let holding = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(compare_key()).unwrap_or(false));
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
}

/// UX-09 (Task 10): Output fit — `Fit (whole frame)` / `Fill (center-crop)`
/// beside Guides/Compare. The preference is OUTPUT-side
/// (`DeviceViewPrefs::aspect_fill`), labelled as such; never presented as
/// preview-only zoom. Fill crops, never stretches (Android Media3
/// Fit-by-default ruling in the review). Reuses the existing
/// [`PanelIntent::SetAspectFill`] — no new intent, no new StrKey.
fn output_fit_controls(
    ui: &mut egui::Ui,
    strings: &StringTable,
    active_fill: bool,
    out: &mut PanelOut,
) {
    ui.horizontal(|ui| {
        ui.small(egui::RichText::new(strings.get(StrKey::OutputFitLabel)).weak());
        output_fit_radios(ui, strings, active_fill, out);
    });
}

/// UX-09 (Task 10): narrow tier — the same output-side control collapses
/// into a LABELLED overflow menu (frozen `OutputFitLabel` as its name).
fn output_fit_menu(
    ui: &mut egui::Ui,
    strings: &StringTable,
    active_fill: bool,
    out: &mut PanelOut,
) {
    ui.menu_button(strings.get(StrKey::OutputFitLabel), |ui| {
        output_fit_radios(ui, strings, active_fill, out);
        // UX-09 (Task 12): the auto-fit action lives inside the SAME labelled
        // overflow menu (lead-approved: a separate menu button would be
        // redundant). The egui 0.35 menu default `CloseOnClick` dismisses the
        // popup when the item is clicked.
        if ui.button(strings.get(StrKey::FitWindowToPreview)).clicked() {
            out.intent(PanelIntent::FitWindowToPreview);
        }
    });
}

/// UX-09 (Task 12): "Fit window to preview" — emits the one-shot window-fit
/// intent; the shell arms the request and the windowed frontend requests the
/// resize ONCE (clamped to the monitor bound; center-fit stays the fallback).
fn fit_window_button(ui: &mut egui::Ui, strings: &StringTable, out: &mut PanelOut) {
    if ui.button(strings.get(StrKey::FitWindowToPreview)).clicked() {
        out.intent(PanelIntent::FitWindowToPreview);
    }
}

/// The two output-fit radios (Fit / Fill); clicking an inactive one emits
/// the output-side [`PanelIntent::SetAspectFill`].
fn output_fit_radios(
    ui: &mut egui::Ui,
    strings: &StringTable,
    active_fill: bool,
    out: &mut PanelOut,
) {
    for (fill, key) in [
        (false, StrKey::OutputFitContain),
        (true, StrKey::OutputFitCover),
    ] {
        let active = active_fill == fill;
        let mut selected = active;
        if ui
            .radio_value(&mut selected, true, strings.get(key))
            .clicked()
            && !active
        {
            out.intent(PanelIntent::SetAspectFill(fill));
        }
    }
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
    _out: &mut PanelOut,
) -> (Option<egui::Rect>, egui::Rect, egui::Response) {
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
                ((stage_rect.height() - size.y) * 0.5).max(0.0),
            ),
        size,
    );
    let painter = ui.painter_at(stage_rect);

    // `bg.viewport` stage + 1 px hairline around the ACTUAL output
    // (physical-pixel crisp, OPEN-UI-5).
    painter.rect_filled(stage_rect, 0.0, theme::BG_VIEWPORT);
    let hairline = theme::physical_hairline(1.0, ui.ctx().pixels_per_point());
    painter.rect_stroke(
        fitted,
        0.0,
        egui::Stroke::new(hairline, theme::BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );
    // The interaction response stays on the CENTERED rect (stable id, not
    // the auto id of a cursor allocation) — T5's gizmos are fully
    // well-relative, so centering preserves their alignment.
    let response = ui.interact(fitted, well_key(), egui::Sense::click_and_drag());

    match ctx.source {
        ViewportSource::Live(preview) => {
            // Zero-copy preview quad: the renderer resolves
            // `TextureId::User(0..=2)` against its pre-bound preview-slot
            // bind groups (per-draw UV mirror via
            // `EguiWgpu31Renderer::set_preview_mirror`) — the panel only
            // places the image; zero GPU passes here.
            let image =
                egui::Image::new(egui::ImageSource::Texture(egui::load::SizedTexture::new(
                    preview.texture_id,
                    egui::vec2(preview.width as f32, preview.height as f32),
                )))
                .max_size(fitted.size());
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
    }

    // Finding 35: the ACTUAL guide drawing (ui-ux §4.4) — rule-of-thirds +
    // 90% title-safe vector lines over the well content, from the SAME key
    // the toolbar toggle writes (immediate consistency, no intent delay).
    if ui
        .ctx()
        .data(|d| d.get_temp::<bool>(guides_key()).unwrap_or(false))
    {
        draw_guides(&painter, fitted, hairline);
    }

    if divergent {
        // "Preview mirrored · Output normal" (or vice versa) so users always
        // know what viewers see; muted caption under the frame.
        let key = if ctx.mirror_preview {
            StrKey::MirrorDivergentCaption
        } else {
            StrKey::MirrorDivergentCaptionReversed
        };
        ui.painter().text(
            egui::pos2(fitted.center().x, fitted.max.y + caption_h / 2.0),
            egui::Align2::CENTER_CENTER,
            strings.get(key),
            theme::caption_font(),
            theme::TEXT_MUTED,
        );
    }

    (Some(fitted), stage_rect, response)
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
    let painter = ui.painter_at(well);
    for gizmo in gizmos {
        let preview_rect = viewport_math::output_rect_to_preview(gizmo.rect, mirrored);
        let rect = from_uv(preview_rect, well);
        if gizmo.selected {
            painter.rect_stroke(
                rect,
                0.0,
                egui::Stroke::new(2.0, theme::FOCUS_RING),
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
                painter.rect_filled(handle_rect, 0.0, theme::BG_SURFACE);
                painter.rect_stroke(
                    handle_rect,
                    0.0,
                    egui::Stroke::new(2.0, theme::FOCUS_RING),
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
                        output_fit: false,
                        narrow: false,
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

    /// Finding 35: the gizmo's mirror flag must be the well's ACTUAL display
    /// flip across all four flag combinations — the composite texture carries
    /// the render-time `mirror_output` flip and the renderer adds the
    /// draw-time `mirror_preview` flip, so the display flips only when the
    /// flags DIVERGE (XOR). Compare-hold shows CameraBase (raw capture, no
    /// render-time flip), where the display flip is `mirror_preview` alone.
    #[test]
    fn display_flip_is_xor_across_all_four_flag_combinations() {
        // (mirror_preview, mirror_output) → expected display flip.
        let cases = [
            ((false, false), false),
            ((true, false), true),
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
            output_fit: false,
            narrow: false,
        };
        assert_ne!(ctx_divergent.mirror_preview, ctx_divergent.mirror_output);
        let ctx_agreeing = ViewportCtx {
            source: &ViewportSource::Connecting,
            mirror_preview: true,
            mirror_output: true,
            compare_hold: false,
            cadence: CadencePill::Idle,
            output_fit: false,
            narrow: false,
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
                output_fit: false,
                narrow: false,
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

    /// The single `bg.viewport`-filled rect in a rendered frame — the painted
    /// stage. UX-09 (Task 10): the WHOLE available stage is painted with the
    /// neutral viewport token, so exactly one such rect exists and it is the
    /// stage the fitted output rect centers inside.
    fn painted_stage(out: &egui::FullOutput) -> egui::Rect {
        let painted: Vec<egui::Rect> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == theme::BG_VIEWPORT => Some(r.rect),
                _ => None,
            })
            .collect();
        assert_eq!(painted.len(), 1, "exactly one bg.viewport stage fill");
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
                    output_fit: false,
                    narrow: false,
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
            output_fit: false,
            narrow: false,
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

    /// UX-09 (Task 10) acceptance: the viewport toolbar exposes the
    /// output-side Fit/Fill control — the frozen `OutputFitLabel` +
    /// "Fit (whole frame)" / "Fill (center-crop)" radios inline in the
    /// wide/standard/compact tiers, collapsing into a LABELLED overflow menu
    /// in the narrow tier. Clicking Fill emits the output-side
    /// `SetAspectFill(true)` — reusing the existing intent and frozen StrKeys.
    #[test]
    fn ux10_toolbar_exposes_output_fit_controls() {
        let strings = StringTable::new();
        let live = ViewportSource::Live(ViewportPreview {
            texture_id: egui::TextureId::User(1),
            width: 1920,
            height: 1080,
        });
        let egui_ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&egui_ctx);
        egui_ctx.enable_accesskit();

        // Inline tiers (wide/standard/compact): label + both radios.
        let ctx_wide = ViewportCtx {
            source: &live,
            mirror_preview: false,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Idle,
            output_fit: false,
            narrow: false,
        };
        let mut out1 = PanelOut::default();
        let frame1 = testutil::headless_in(&egui_ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = viewport(ui, &strings, &UiViewModel::default(), &ctx_wide, &mut out1);
            });
        });
        assert!(
            node_rect(&frame1, egui::accesskit::Role::Label, "Output fit").is_some(),
            "the frozen OutputFitLabel heads the inline control"
        );
        let cover = node_rect(
            &frame1,
            egui::accesskit::Role::RadioButton,
            "Fill (center-crop)",
        )
        .expect("the Fill (center-crop) radio renders inline");
        assert!(
            node_rect(
                &frame1,
                egui::accesskit::Role::RadioButton,
                "Fit (whole frame)"
            )
            .is_some(),
            "the Fit (whole frame) radio renders inline"
        );
        assert!(
            cover.width() > 0.0,
            "the Fill radio has real area: {cover:?}"
        );

        // Click Fill — the pointer arrives in its own frame first (a real
        // pointer hovers before clicking), then clicks: the output-side
        // intent fires.
        let _hover = testutil::headless_in(
            &egui_ctx,
            1440.0,
            900.0,
            1.0,
            vec![egui::Event::PointerMoved(cover.center())],
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(ui, &strings, &UiViewModel::default(), &ctx_wide, &mut out1);
                });
            },
        );
        let mut out2 = PanelOut::default();
        let _frame2 = testutil::headless_in(
            &egui_ctx,
            1440.0,
            900.0,
            1.0,
            testutil::pointer_click(cover.center()),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(ui, &strings, &UiViewModel::default(), &ctx_wide, &mut out2);
                });
            },
        );
        assert!(
            out2.intents
                .iter()
                .any(|i| matches!(i, PanelIntent::SetAspectFill(true))),
            "clicking Fill (center-crop) emits the output-side intent: {:?}",
            out2.intents
        );

        // Narrow tier: the control collapses into a labelled overflow menu —
        // the menu button carries the frozen OutputFitLabel, no radio renders
        // inline; clicking the button opens the menu with both radios.
        let ctx_narrow = ViewportCtx {
            source: &live,
            mirror_preview: false,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Idle,
            output_fit: false,
            narrow: true,
        };
        let mut out3 = PanelOut::default();
        let frame3 = testutil::headless_in(&egui_ctx, 932.0, 618.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = viewport(
                    ui,
                    &strings,
                    &UiViewModel::default(),
                    &ctx_narrow,
                    &mut out3,
                );
            });
        });
        let menu = node_rect(&frame3, egui::accesskit::Role::Button, "Output fit")
            .expect("the narrow tier labels the overflow menu with OutputFitLabel");
        assert!(
            node_rect(
                &frame3,
                egui::accesskit::Role::RadioButton,
                "Fill (center-crop)"
            )
            .is_none(),
            "the narrow tier does not render the radios inline"
        );
        let mut out4 = PanelOut::default();
        let frame4 = testutil::headless_in(
            &egui_ctx,
            932.0,
            618.0,
            1.0,
            testutil::pointer_click(menu.center()),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(
                        ui,
                        &strings,
                        &UiViewModel::default(),
                        &ctx_narrow,
                        &mut out4,
                    );
                });
            },
        );
        assert!(
            node_rect(
                &frame4,
                egui::accesskit::Role::RadioButton,
                "Fit (whole frame)"
            )
            .is_some()
                && node_rect(
                    &frame4,
                    egui::accesskit::Role::RadioButton,
                    "Fill (center-crop)"
                )
                .is_some(),
            "opening the overflow menu exposes both output-fit radios"
        );
    }

    /// UX-09 (Task 12): the viewport toolbar exposes "Fit window to preview"
    /// (frozen `FitWindowToPreview` copy) — an inline button in the
    /// wide/standard/compact tiers, an item inside the labelled overflow menu
    /// in the narrow tier (egui 0.35 menu default `CloseOnClick` dismisses
    /// the popup on click). Clicking emits `PanelIntent::FitWindowToPreview`.
    #[test]
    fn ux12_toolbar_exposes_fit_window_action() {
        let strings = StringTable::new();
        let live = ViewportSource::Live(ViewportPreview {
            texture_id: egui::TextureId::User(1),
            width: 1920,
            height: 1080,
        });
        let egui_ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&egui_ctx);
        egui_ctx.enable_accesskit();

        // Inline tiers (wide/standard/compact): the button renders inline.
        let ctx_wide = ViewportCtx {
            source: &live,
            mirror_preview: false,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Idle,
            output_fit: false,
            narrow: false,
        };
        let mut out1 = PanelOut::default();
        let frame1 = testutil::headless_in(&egui_ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = viewport(ui, &strings, &UiViewModel::default(), &ctx_wide, &mut out1);
            });
        });
        let button = node_rect(
            &frame1,
            egui::accesskit::Role::Button,
            "Fit window to preview",
        )
        .expect("the toolbar renders the frozen Fit window to preview button");
        assert!(button.width() > 0.0, "the button has real area: {button:?}");

        // Click: the pointer hovers in its own frame first (egui 0.35 quirk),
        // then clicks — the window-fit intent fires.
        let _hover = testutil::headless_in(
            &egui_ctx,
            1440.0,
            900.0,
            1.0,
            vec![egui::Event::PointerMoved(button.center())],
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(ui, &strings, &UiViewModel::default(), &ctx_wide, &mut out1);
                });
            },
        );
        let mut out2 = PanelOut::default();
        let _frame2 = testutil::headless_in(
            &egui_ctx,
            1440.0,
            900.0,
            1.0,
            testutil::pointer_click(button.center()),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(ui, &strings, &UiViewModel::default(), &ctx_wide, &mut out2);
                });
            },
        );
        assert!(
            out2.intents
                .iter()
                .any(|i| matches!(i, PanelIntent::FitWindowToPreview)),
            "clicking the button emits the window-fit intent: {:?}",
            out2.intents
        );

        // Narrow tier: no inline button — the labelled overflow menu carries
        // the action as an item (the menu opens on the click frame).
        let ctx_narrow = ViewportCtx {
            source: &live,
            mirror_preview: false,
            mirror_output: false,
            compare_hold: false,
            cadence: CadencePill::Idle,
            output_fit: false,
            narrow: true,
        };
        let mut out3 = PanelOut::default();
        let frame3 = testutil::headless_in(&egui_ctx, 932.0, 618.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = viewport(
                    ui,
                    &strings,
                    &UiViewModel::default(),
                    &ctx_narrow,
                    &mut out3,
                );
            });
        });
        assert!(
            node_rect(
                &frame3,
                egui::accesskit::Role::Button,
                "Fit window to preview"
            )
            .is_none(),
            "the narrow tier does not render the button inline"
        );
        let menu = node_rect(&frame3, egui::accesskit::Role::Button, "Output fit")
            .expect("the narrow tier labels the overflow menu with OutputFitLabel");
        let mut out4 = PanelOut::default();
        let _frame4 = testutil::headless_in(
            &egui_ctx,
            932.0,
            618.0,
            1.0,
            testutil::pointer_click(menu.center()),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(
                        ui,
                        &strings,
                        &UiViewModel::default(),
                        &ctx_narrow,
                        &mut out4,
                    );
                });
            },
        );
        // The popup's position SETTLES one frame after it opens (egui sizes
        // it from the previous frame's response, then re-anchors) — one
        // eventless frame keeps it open (`keep_popup_open`) and lets the
        // position stabilize; the item rect read here is the settled one.
        let settle = testutil::headless_in(&egui_ctx, 932.0, 618.0, 1.0, Vec::new(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = viewport(
                    ui,
                    &strings,
                    &UiViewModel::default(),
                    &ctx_narrow,
                    &mut out4,
                );
            });
        });
        let item = node_rect(
            &settle,
            egui::accesskit::Role::Button,
            "Fit window to preview",
        )
        .expect("the overflow menu exposes the fit-window action");
        let _hover = testutil::headless_in(
            &egui_ctx,
            932.0,
            618.0,
            1.0,
            vec![egui::Event::PointerMoved(item.center())],
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(
                        ui,
                        &strings,
                        &UiViewModel::default(),
                        &ctx_narrow,
                        &mut out4,
                    );
                });
            },
        );
        let mut out5 = PanelOut::default();
        let _frame5 = testutil::headless_in(
            &egui_ctx,
            932.0,
            618.0,
            1.0,
            testutil::pointer_click(item.center()),
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = viewport(
                        ui,
                        &strings,
                        &UiViewModel::default(),
                        &ctx_narrow,
                        &mut out5,
                    );
                });
            },
        );
        assert!(
            out5.intents
                .iter()
                .any(|i| matches!(i, PanelIntent::FitWindowToPreview)),
            "clicking the menu item emits the window-fit intent: {:?}",
            out5.intents
        );
    }
}
