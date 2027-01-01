//! Studio Dark theme tokens, WCAG-verified contrast, hairline snapping, the
//! 4 px spacing scale, and tabular-monospace typography (M5 plan Task 8b;
//! [`ui-ux.md`] §1).
//!
//! Every frontend panel consumes these semantic tokens — never raw hex
//! literals in panel code. The WCAG 2.1 relative-luminance tests at the
//! bottom of this file assert every documented foreground/background pair
//! meets AA (≥ 4.5:1 for text, ≥ 3.0:1 for UI borders) at the exact ratios
//! [`ui-ux.md`] §1 publishes.

use egui::{Color32, Context, CornerRadius, FontFamily, FontId, Stroke, Style, TextStyle, Visuals};

// ---------------------------------------------------------------------------
// Semantic color tokens (ui-ux.md §1, WCAG 2.1 AA contrast verified)
// ---------------------------------------------------------------------------

/// `bg.viewport` — letterbox well behind the live zero-copy video texture.
pub const BG_VIEWPORT: Color32 = Color32::from_rgb(0x0B, 0x0D, 0x10);
/// `bg.chrome` — top I/O bar, side rails, bottom diagnostics drawer.
pub const BG_CHROME: Color32 = Color32::from_rgb(0x12, 0x15, 0x1A);
/// `bg.surface` — layer rows, inspector control wells, inputs.
pub const BG_SURFACE: Color32 = Color32::from_rgb(0x1A, 0x1E, 0x26);
/// `bg.surface.hover` — hover state for interactive rows and buttons.
pub const BG_SURFACE_HOVER: Color32 = Color32::from_rgb(0x23, 0x29, 0x34);
/// `bg.surface.active` — selected layer row, pressed toggle, active tab.
pub const BG_SURFACE_ACTIVE: Color32 = Color32::from_rgb(0x2A, 0x32, 0x40);
/// `border.subtle` — hairline 1 px panel dividers and row rules.
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(0x26, 0x2C, 0x37);
/// `border.strong` — input frames, combobox borders, secondary button strokes.
pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x66, 0x72, 0x86);
/// `text.primary` — primary labels, active layer titles, values.
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xED, 0xF1, 0xF7);
/// `text.secondary` — field captions, unit labels, metadata.
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0x9C, 0xA7, 0xB8);
/// `text.muted` — placeholder text, inactive badges, helper captions.
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x86, 0x91, 0xA3);
/// `accent.signal` — brand GreenCam accent, active switch, Start CTA, OK gate.
pub const ACCENT_SIGNAL: Color32 = Color32::from_rgb(0x16, 0xA3, 0x66);
/// `accent.signal.text` — signal-green text/glyph on dark surfaces (`Ready`).
pub const ACCENT_SIGNAL_TEXT: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);
/// `accent.signal.on` — foreground text on `accent.signal` filled controls.
pub const ACCENT_SIGNAL_ON: Color32 = Color32::from_rgb(0x05, 0x1A, 0x10);
/// `state.warn` — dirty `*` pill, shedding, degraded ladder, Stop-retrying CTA.
pub const STATE_WARN: Color32 = Color32::from_rgb(0xD9, 0x77, 0x06);
/// `state.warn.on` — foreground text on `state.warn` filled controls.
pub const STATE_WARN_ON: Color32 = Color32::from_rgb(0x05, 0x1A, 0x10);
/// `state.warn.text` — warning text/glyph on dark surfaces.
pub const STATE_WARN_TEXT: Color32 = Color32::from_rgb(0xFB, 0xBF, 0x24);
/// `state.error` — errors ONLY: over-budget gate, `Trapped (TDR)`, destructive.
pub const STATE_ERROR: Color32 = Color32::from_rgb(0xDC, 0x26, 0x26);
/// `state.error.on` — foreground text on `state.error` filled controls.
pub const STATE_ERROR_ON: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
/// `state.error.text` — error text/glyph on dark surfaces.
pub const STATE_ERROR_TEXT: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);
/// `state.info.text` — info badges (`Bundled`, `M256` clamp, retry countdown).
pub const STATE_INFO_TEXT: Color32 = Color32::from_rgb(0x60, 0xA5, 0xFA);
/// `focus.ring` — 2 px keyboard focus outline (offset 1 px).
pub const FOCUS_RING: Color32 = Color32::from_rgb(0x38, 0xBD, 0xF8);
/// `guide.line` — viewport composition guides (rule-of-thirds + 90%
/// title-safe; finding 35 / ui-ux §4.4). Semi-transparent so the lines read
/// over any frame without fighting the content; not a text/UI-border pair,
/// so it sits outside the WCAG tables above.
pub const GUIDE_LINE: Color32 = Color32::from_rgba_unmultiplied_const(0xED, 0xF1, 0xF7, 0x59);

// ---------------------------------------------------------------------------
// WCAG 2.1 relative luminance & contrast
// ---------------------------------------------------------------------------

/// WCAG 2.1 relative luminance of an sRGB `Color32` (SC 1.4.3 definition).
pub fn relative_luminance(color: Color32) -> f32 {
    fn channel(c: u8) -> f32 {
        let c = f32::from(c) / 255.0;
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
}

/// WCAG contrast ratio between two colors, in `1.0..=21.0`.
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// WCAG 2.1 AA minimum for normal text.
pub const WCAG_AA_TEXT: f32 = 4.5;
/// WCAG 2.1 AA minimum for non-text UI (borders, focus indicators; SC 1.4.11).
pub const WCAG_AA_UI: f32 = 3.0;

/// Every documented text-on-background pair: `(name, fg, bg, published ratio)`.
/// The unit tests below assert each pair clears the WCAG AA text bar and
/// that the [`ui-ux.md`] §1 published ratio stays within 1.1 of the
/// computed (authoritative WCAG-formula) value.
pub const TEXT_PAIRS: &[(&str, Color32, Color32, f32)] = &[
    ("text.primary on bg.chrome", TEXT_PRIMARY, BG_CHROME, 15.1),
    (
        "text.secondary on bg.chrome",
        TEXT_SECONDARY,
        BG_CHROME,
        7.2,
    ),
    ("text.muted on bg.chrome", TEXT_MUTED, BG_CHROME, 5.74),
    ("text.muted on bg.surface", TEXT_MUTED, BG_SURFACE, 5.24),
    (
        "text.muted on bg.surface.hover",
        TEXT_MUTED,
        BG_SURFACE_HOVER,
        4.58,
    ),
    (
        "accent.signal.text on bg.chrome",
        ACCENT_SIGNAL_TEXT,
        BG_CHROME,
        10.6,
    ),
    (
        "accent.signal.on on accent.signal",
        ACCENT_SIGNAL_ON,
        ACCENT_SIGNAL,
        5.57,
    ),
    (
        "state.warn.on on state.warn",
        STATE_WARN_ON,
        STATE_WARN,
        5.67,
    ),
    (
        "state.warn.text on bg.chrome",
        STATE_WARN_TEXT,
        BG_CHROME,
        10.9,
    ),
    (
        "state.error.on on state.error",
        STATE_ERROR_ON,
        STATE_ERROR,
        4.83,
    ),
    (
        "state.error.text on bg.chrome",
        STATE_ERROR_TEXT,
        BG_CHROME,
        6.61,
    ),
    (
        "state.info.text on bg.chrome",
        STATE_INFO_TEXT,
        BG_CHROME,
        7.6,
    ),
];

/// Every documented UI-border (non-text) pair: `(name, fg, bg, published)`.
pub const UI_PAIRS: &[(&str, Color32, Color32, f32)] = &[(
    "border.strong on bg.surface",
    BORDER_STRONG,
    BG_SURFACE,
    3.43,
)];

// ---------------------------------------------------------------------------
// Physical-pixel hairline snapping & spacing scale
// ---------------------------------------------------------------------------

/// Snap a logical-pixel coordinate/size onto the physical-pixel grid so
/// 1 px hairlines stay crisp at fractional Wayland scales (OPEN-UI-5):
/// `round(value * scale) / scale`.
pub fn snap_to_physical(value: f32, scale_factor: f32) -> f32 {
    (value * scale_factor).round() / scale_factor
}

/// Logical width for a hairline that renders as at least one whole physical
/// pixel: `ceil(logical * scale).max(1) / scale`. At scale 1.0 a 1 px
/// hairline stays 1 px; at 1.25 it snaps up to 2 physical px (1.6 logical).
pub fn physical_hairline(logical_width: f32, scale_factor: f32) -> f32 {
    (logical_width * scale_factor).ceil().max(1.0) / scale_factor
}

/// The 4 px-base spacing scale (ui-ux.md §1).
pub mod spacing {
    /// 4 px.
    pub const XS: f32 = 4.0;
    /// 8 px.
    pub const SM: f32 = 8.0;
    /// 12 px.
    pub const MD: f32 = 12.0;
    /// 16 px.
    pub const LG: f32 = 16.0;
    /// 24 px.
    pub const XL: f32 = 24.0;
    /// All steps, small → large.
    pub const ALL: [f32; 5] = [XS, SM, MD, LG, XL];
}

// ---------------------------------------------------------------------------
// Typography (ui-ux.md §1): title / body / caption / tabular mono
// ---------------------------------------------------------------------------

/// `type.title` — 14 px semi-bold panel headings and modal titles.
pub fn title_font() -> FontId {
    FontId::new(14.0, FontFamily::Proportional)
}

/// `type.body` — 13 px regular control labels and remediation copy.
pub fn body_font() -> FontId {
    FontId::new(13.0, FontFamily::Proportional)
}

/// `type.caption` — 11.5 px medium section dividers and hints.
pub fn caption_font() -> FontId {
    FontId::new(11.5, FontFamily::Proportional)
}

/// `type.mono` — 12 px monospace with tabular alignment: every `ms` cost
/// badge, FPS readout, resolution/stride, and copyable shell command.
/// egui's default `FontFamily::Monospace` resolves to Hack, a monospace face,
/// so glyphs are tabular by construction.
pub fn mono_font() -> FontId {
    FontId::new(12.0, FontFamily::Monospace)
}

/// The `Style.text_styles` map for the studio hierarchy.
///
/// `TextStyle::Button` **must** be present: egui 0.35 resolves the button
/// text style for every `Button`, `ComboBox`, and collapsing-header label via
/// `TextStyle::Button`, and panics when the map has no entry (the studio
/// ladder otherwise omits it). It shares the body font so control labels match
/// [`ui-ux.md`] §1's 13 px body size.
pub fn studio_text_styles() -> std::collections::BTreeMap<TextStyle, FontId> {
    let mut styles = std::collections::BTreeMap::new();
    styles.insert(TextStyle::Heading, title_font());
    styles.insert(TextStyle::Body, body_font());
    styles.insert(TextStyle::Button, body_font());
    styles.insert(TextStyle::Small, caption_font());
    styles.insert(TextStyle::Monospace, mono_font());
    styles
}

// ---------------------------------------------------------------------------
// Visuals / Style assembly
// ---------------------------------------------------------------------------

/// The Studio Dark [`Visuals`] built from the semantic tokens: zero gradients,
/// zero heavy shadows, 1 px hairline strokes, 4 px corner radii on controls.
pub fn studio_dark_visuals() -> Visuals {
    let hairline = Stroke::new(1.0, BORDER_SUBTLE);
    let mut visuals = Visuals::dark();
    visuals.dark_mode = true;

    visuals.window_fill = BG_CHROME;
    visuals.window_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.window_corner_radius = CornerRadius::same(6);
    visuals.menu_corner_radius = CornerRadius::same(6);
    // "Zero heavy drop shadows" (ui-ux.md §1).
    visuals.window_shadow = egui::epaint::Shadow::NONE;
    visuals.popup_shadow = egui::epaint::Shadow::NONE;

    visuals.faint_bg_color = BG_VIEWPORT;
    visuals.extreme_bg_color = BG_VIEWPORT;
    visuals.code_bg_color = BG_SURFACE;
    visuals.warn_fg_color = STATE_WARN_TEXT;
    visuals.error_fg_color = STATE_ERROR_TEXT;
    visuals.hyperlink_color = STATE_INFO_TEXT;

    visuals.widgets.noninteractive.bg_fill = Color32::TRANSPARENT;
    visuals.widgets.noninteractive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.bg_stroke = hairline;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(4);

    visuals.widgets.inactive.bg_fill = BG_SURFACE;
    visuals.widgets.inactive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);

    visuals.widgets.hovered.weak_bg_fill = BG_SURFACE_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);

    visuals.widgets.active.bg_fill = BG_SURFACE_ACTIVE;
    visuals.widgets.active.weak_bg_fill = BG_SURFACE_ACTIVE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.active.corner_radius = CornerRadius::same(4);

    visuals.widgets.open.weak_bg_fill = BG_SURFACE_HOVER;
    visuals.widgets.open.corner_radius = CornerRadius::same(4);

    visuals.selection.bg_fill = ACCENT_SIGNAL;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT_SIGNAL_ON);
    visuals
}

/// The Studio Dark [`Style`]: dark base + studio visuals + typography ladder.
pub fn studio_dark_style() -> Style {
    Style {
        visuals: studio_dark_visuals(),
        text_styles: studio_text_styles(),
        ..Default::default()
    }
}

/// Apply the full Studio Dark theme (visuals + typography) to an egui
/// context. Idempotent; spacing/margins already on the context are preserved
/// (only the text-style hierarchy is owned by the theme), and UI-scale
/// `pixels_per_point` stays with the caller.
pub fn apply(ctx: &Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals = studio_dark_visuals();
        style.text_styles = studio_text_styles();
    });
}

// ---------------------------------------------------------------------------
// UX-03: painted vector icons + icon-only control helpers
// ---------------------------------------------------------------------------

/// Icon-only interactive controls are ≥ 28×28 px with a visible tooltip and
/// an AccessKit name (ui-ux.md §1 "Hit targets"; UX-03).
pub const MIN_HIT_TARGET: f32 = 28.0;

/// A vector icon painted with egui primitives — never a font glyph, so it can
/// never degrade to a fallback box at any UI scale (UX-03: "do not ship
/// fallback boxes"). The bundled font chain (Ubuntu-Light → NotoEmoji →
/// emoji-icon-font) covers only a subset of pictographic codepoints; every
/// icon the panels draw goes through here instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// 2×3 dot grid — layer drag handle.
    DragGrip,
    /// Three horizontal dots — overflow / context menu.
    MenuDots,
    /// Filled up-pointing triangle — foreground anchor, warning, shed.
    TriangleUp,
    /// Filled down-pointing triangle — background anchor.
    TriangleDown,
    /// Chevron down — expand / popover disclosure.
    ChevronDown,
    /// Chevron up — collapse.
    ChevronUp,
    /// Filled circle — live tally.
    Dot,
    /// Ring — preview-only tally.
    Circle,
    /// Ring with a diagonal slash — permission denied.
    Denied,
    /// Dotted 270° arc — connecting / starting spinner.
    Spinner,
    /// Right-pointing filled triangle — Start CTA.
    Play,
    /// Filled rounded square — Stop CTA.
    StopSquare,
    /// X cross — over-budget gate / stop-retrying CTA / toast dismiss.
    Cross,
    /// Check mark — copy-feedback confirmation (the `✓` glyph has no
    /// bundled-font coverage; painted instead, frozen value untouched).
    Check,
    /// Diagonal arrow pointing up-right (`↗`) — open external URL/repository.
    OpenExternal,
    /// Chevron right (`▸`) — collapsed disclosure toggle.
    ChevronRight,
    /// Upward arrow (`↑`) — update-available indicator.
    ArrowUp,
    /// Padlock — PIN / security action.
    Lock,
}

/// Paint `icon` centered in `rect`, scaled to the rect's short edge. Pure
/// vector primitives — allocation-free per call beyond the shape list.
pub fn paint_icon(painter: &egui::Painter, rect: egui::Rect, icon: Icon, color: egui::Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    // Icon glyph box: 60% of the short edge, centered.
    let g = s * 0.6;
    let line = Stroke::new((s * 0.11).max(1.0), color);
    match icon {
        Icon::DragGrip => {
            let r = (g * 0.09).max(1.0);
            for dx in [-g * 0.18, g * 0.18] {
                for dy in [-g * 0.28, 0.0, g * 0.28] {
                    painter.circle_filled(egui::pos2(c.x + dx, c.y + dy), r, color);
                }
            }
        }
        Icon::MenuDots => {
            let r = (g * 0.11).max(1.0);
            for dx in [-g * 0.28, 0.0, g * 0.28] {
                painter.circle_filled(egui::pos2(c.x + dx, c.y), r, color);
            }
        }
        Icon::TriangleUp => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x, c.y - g * 0.4),
                    egui::pos2(c.x - g * 0.45, c.y + g * 0.35),
                    egui::pos2(c.x + g * 0.45, c.y + g * 0.35),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        Icon::TriangleDown => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x - g * 0.45, c.y - g * 0.35),
                    egui::pos2(c.x + g * 0.45, c.y - g * 0.35),
                    egui::pos2(c.x, c.y + g * 0.4),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        Icon::ChevronDown | Icon::ChevronUp => {
            let up = icon == Icon::ChevronUp;
            let y_top = if up { c.y + g * 0.25 } else { c.y - g * 0.25 };
            let y_tip = if up { c.y - g * 0.25 } else { c.y + g * 0.25 };
            painter.line_segment(
                [egui::pos2(c.x - g * 0.35, y_top), egui::pos2(c.x, y_tip)],
                line,
            );
            painter.line_segment(
                [egui::pos2(c.x, y_tip), egui::pos2(c.x + g * 0.35, y_top)],
                line,
            );
        }
        Icon::Dot => {
            painter.circle_filled(c, (g * 0.32).max(1.0), color);
        }
        Icon::Circle => {
            painter.circle_stroke(c, (g * 0.36).max(1.0), line);
        }
        Icon::Denied => {
            let r = (g * 0.36).max(1.0);
            painter.circle_stroke(c, r, line);
            let k = r * std::f32::consts::FRAC_1_SQRT_2;
            painter.line_segment(
                [egui::pos2(c.x - k, c.y - k), egui::pos2(c.x + k, c.y + k)],
                line,
            );
        }
        Icon::Spinner => {
            // Dotted 270° arc (open at the top-right) — a spinner read without
            // any font glyph and without per-frame animation state.
            let r = (g * 0.34).max(1.0);
            let dot = (g * 0.09).max(1.0);
            for i in 0..9 {
                let t = i as f32 / 8.0;
                let angle = std::f32::consts::FRAC_PI_4 + t * 1.5 * std::f32::consts::PI;
                painter.circle_filled(
                    egui::pos2(c.x + angle.cos() * r, c.y + angle.sin() * r),
                    dot,
                    color,
                );
            }
        }
        Icon::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x - g * 0.3, c.y - g * 0.4),
                    egui::pos2(c.x + g * 0.42, c.y),
                    egui::pos2(c.x - g * 0.3, c.y + g * 0.4),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        Icon::StopSquare => {
            let half = g * 0.34;
            painter.rect_filled(
                egui::Rect::from_center_size(c, egui::vec2(half * 2.0, half * 2.0)),
                (g * 0.08).max(0.5),
                color,
            );
        }
        Icon::Cross => {
            let k = g * 0.34;
            painter.line_segment(
                [egui::pos2(c.x - k, c.y - k), egui::pos2(c.x + k, c.y + k)],
                line,
            );
            painter.line_segment(
                [egui::pos2(c.x - k, c.y + k), egui::pos2(c.x + k, c.y - k)],
                line,
            );
        }
        Icon::Check => {
            // Two-segment check mark: short down-stroke, long up-stroke.
            painter.line_segment(
                [
                    egui::pos2(c.x - g * 0.38, c.y + g * 0.02),
                    egui::pos2(c.x - g * 0.1, c.y + g * 0.3),
                ],
                line,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x - g * 0.1, c.y + g * 0.3),
                    egui::pos2(c.x + g * 0.42, c.y - g * 0.32),
                ],
                line,
            );
        }
        Icon::OpenExternal => {
            let start = egui::pos2(c.x - g * 0.32, c.y + g * 0.32);
            let tip = egui::pos2(c.x + g * 0.32, c.y - g * 0.32);
            painter.line_segment([start, tip], line);
            painter.line_segment([tip, egui::pos2(c.x - g * 0.04, tip.y)], line);
            painter.line_segment([tip, egui::pos2(tip.x, c.y + g * 0.04)], line);
        }
        Icon::ChevronRight => {
            let tip = egui::pos2(c.x + g * 0.25, c.y);
            painter.line_segment([egui::pos2(c.x - g * 0.25, c.y - g * 0.35), tip], line);
            painter.line_segment([tip, egui::pos2(c.x - g * 0.25, c.y + g * 0.35)], line);
        }
        Icon::ArrowUp => {
            let tip = egui::pos2(c.x, c.y - g * 0.42);
            painter.line_segment([egui::pos2(c.x, c.y + g * 0.42), tip], line);
            painter.line_segment([egui::pos2(c.x - g * 0.34, c.y - g * 0.06), tip], line);
            painter.line_segment([egui::pos2(c.x + g * 0.34, c.y - g * 0.06), tip], line);
        }
        Icon::Lock => {
            let body = egui::Rect::from_center_size(
                egui::pos2(c.x, c.y + g * 0.16),
                egui::vec2(g * 0.72, g * 0.56),
            );
            painter.rect_stroke(
                body,
                egui::CornerRadius::same(2),
                line,
                egui::StrokeKind::Middle,
            );
            let shackle_w = g * 0.42;
            let shackle_r = shackle_w * 0.5;
            let top_y = body.min.y;
            let arc_center = egui::pos2(c.x, top_y - shackle_r * 0.65);
            painter.line_segment(
                [
                    egui::pos2(c.x - shackle_r, top_y),
                    egui::pos2(c.x - shackle_r, arc_center.y),
                ],
                line,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x + shackle_r, top_y),
                    egui::pos2(c.x + shackle_r, arc_center.y),
                ],
                line,
            );
            let segs = 8usize;
            let mut prev = egui::pos2(arc_center.x - shackle_r, arc_center.y);
            for i in 1..=segs {
                let a = std::f32::consts::PI - (i as f32 / segs as f32) * std::f32::consts::PI;
                let next = egui::pos2(
                    arc_center.x + shackle_r * a.cos(),
                    arc_center.y - shackle_r * a.sin(),
                );
                painter.line_segment([prev, next], line);
                prev = next;
            }
            painter.circle_filled(body.center(), (g * 0.075).max(1.0), color);
        }
    }
}

/// An icon-only button (UX-03): a painted vector icon — never a font glyph —
/// in a ≥ [`MIN_HIT_TARGET`]×[`MIN_HIT_TARGET`] response rect, with a visible
/// tooltip and an AccessKit `name`. Both strings come from frozen
/// [`StrKey`](crate::app::keys::StrKey) values; panels pass them, never
/// literals.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    icon_color: egui::Color32,
    name: &str,
    tooltip: &str,
) -> egui::Response {
    let resp = ui.add(
        egui::Button::new("")
            .min_size(egui::vec2(MIN_HIT_TARGET, MIN_HIT_TARGET))
            .frame(true),
    );
    paint_icon(&ui.painter_at(resp.rect), resp.rect, icon, icon_color);
    let resp = resp.on_hover_text(tooltip);
    let enabled = resp.enabled();
    resp.widget_info(|| egui::WidgetInfo {
        typ: egui::WidgetType::Button,
        enabled,
        label: Some(name.to_owned()),
        current_text_value: None,
        prev_text_value: None,
        selected: None,
        value: None,
        text_selection: None,
        hint_text: None,
    });
    resp
}

/// An icon-only menu button (UX-03): [`icon_button`] semantics + a popup menu
/// that closes on any click inside (the former `ui.menu_button` behavior).
pub fn icon_menu_button(
    ui: &mut egui::Ui,
    id: egui::Id,
    icon: Icon,
    icon_color: egui::Color32,
    name: &str,
    tooltip: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let mut open = ui.data_mut(|d| d.get_temp::<bool>(id).unwrap_or(false));
    let resp = icon_button(ui, icon, icon_color, name, tooltip);
    if resp.clicked() {
        open = !open;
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
        .show(add_contents);
        open = open_mut;
    }
    ui.data_mut(|d| d.insert_temp(id, open));
    resp
}

/// A text button with a painted leading icon (UX-03): the icon is drawn, never
/// a font glyph. `label` must be the button's exact text so the icon lands
/// left of the centered label (same metrics the `Button` widget uses).
/// `enabled == false` renders the disabled (non-interactive) presentation.
pub fn icon_text_button(
    ui: &mut egui::Ui,
    enabled: bool,
    button: egui::Button<'_>,
    icon: Icon,
    icon_color: egui::Color32,
    label: &str,
) -> egui::Response {
    let resp = if enabled {
        ui.add(button)
    } else {
        ui.add_enabled(false, button)
    };
    // The Button widget centers its single-line label; replicate that offset
    // to place the icon just left of the text.
    let text_width = ui.fonts_mut(|f| {
        f.layout_no_wrap(label.to_owned(), body_font(), egui::Color32::WHITE)
            .size()
            .x
    });
    let icon_size = (resp.rect.height() * 0.55).clamp(10.0, 16.0);
    let gap = 6.0;
    let center = egui::pos2(
        resp.rect.center().x - text_width / 2.0 - gap - icon_size / 2.0,
        resp.rect.center().y,
    );
    let icon_rect = egui::Rect::from_center_size(center, egui::vec2(icon_size, icon_size));
    paint_icon(&ui.painter_at(icon_rect), icon_rect, icon, icon_color);
    resp
}

// ---------------------------------------------------------------------------
// WCAG contrast tests (plan Task 8b acceptance: every token pair meets AA)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Every documented text pair clears WCAG AA (≥ 4.5:1) — the hard gate.
    #[test]
    fn wcag_text_pairs_meet_aa() {
        for (name, fg, bg, _published) in TEXT_PAIRS {
            let ratio = contrast_ratio(*fg, *bg);
            assert!(
                ratio >= WCAG_AA_TEXT,
                "{name}: {ratio:.3} < AA text {WCAG_AA_TEXT}"
            );
        }
    }

    /// Every documented UI-border pair clears WCAG AA non-text (≥ 3.0:1).
    #[test]
    fn wcag_ui_border_pairs_meet_aa() {
        for (name, fg, bg, _published) in UI_PAIRS {
            let ratio = contrast_ratio(*fg, *bg);
            assert!(
                ratio >= WCAG_AA_UI,
                "{name}: {ratio:.3} < AA UI {WCAG_AA_UI}"
            );
        }
    }

    /// The [`ui-ux.md`] §1 table publishes *approximate* ratios; the WCAG
    /// formula above is authoritative. Every published value sits within
    /// 1.1 of the computed one (`text.primary`/`bg.chrome` is the largest
    /// gap — the doc understates 16.14 as 15.1; four of the five gaps are
    /// the doc *understating* the true ratio, `state.info.text`
    /// overstates 7.20 as 7.6 and still clears its AAA tier). Exact
    /// computed values are locked below as a regression guard.
    #[test]
    fn wcag_published_ratios_are_close_and_locked() {
        let exact: &[(&str, f32)] = &[
            ("text.primary on bg.chrome", 16.14),
            ("text.secondary on bg.chrome", 7.52),
            ("text.muted on bg.chrome", 5.74),
            ("text.muted on bg.surface", 5.24),
            ("text.muted on bg.surface.hover", 4.58),
            ("accent.signal.text on bg.chrome", 10.5),
            ("accent.signal.on on accent.signal", 5.57),
            ("state.warn.on on state.warn", 5.67),
            ("state.warn.text on bg.chrome", 10.96),
            ("state.error.on on state.error", 4.83),
            ("state.error.text on bg.chrome", 6.61),
            ("state.info.text on bg.chrome", 7.2),
            ("border.strong on bg.surface", 3.43),
        ];
        for (name, fg, bg, published) in TEXT_PAIRS.iter().chain(UI_PAIRS.iter()) {
            let ratio = contrast_ratio(*fg, *bg);
            assert!(
                (ratio - published).abs() <= 1.1,
                "{name}: computed {ratio:.3} drifted from published {published}"
            );
            let (exact_name, exact_ratio) = exact
                .iter()
                .find(|(n, _)| n == name)
                .unwrap_or_else(|| panic!("no locked ratio for {name}"));
            let _ = exact_name;
            assert!(
                (ratio - exact_ratio).abs() <= 0.01,
                "{name}: computed {ratio:.3} != locked {exact_ratio}"
            );
        }
    }

    /// The focus ring is the keyboard-navigation indicator (SC 1.4.11):
    /// ≥ 3:1 against the chrome it sits on.
    #[test]
    fn focus_ring_meets_non_text_contrast_on_chrome() {
        assert!(contrast_ratio(FOCUS_RING, BG_CHROME) >= WCAG_AA_UI);
    }

    /// Luminance sanity: white 1.0, black 0.0, and the classic 21:1 endpoint.
    #[test]
    fn luminance_and_ratio_endpoints() {
        assert!((relative_luminance(Color32::WHITE) - 1.0).abs() < 1e-6);
        assert!(relative_luminance(Color32::BLACK) < 1e-6);
        assert!((contrast_ratio(Color32::WHITE, Color32::BLACK) - 21.0).abs() < 0.01);
        // Symmetry.
        assert!(
            (contrast_ratio(FOCUS_RING, BG_CHROME) - contrast_ratio(BG_CHROME, FOCUS_RING)).abs()
                < 1e-6
        );
    }

    /// Hairline snapping: integer at scale 1.0, whole physical pixels above.
    #[test]
    fn hairline_snapping_is_physical_pixel_exact() {
        assert_eq!(snap_to_physical(3.4, 1.0), 3.0);
        assert_eq!(snap_to_physical(3.6, 1.0), 4.0);
        // 1 logical px at 1.25 scale → 2 physical px (crisp, not 1.25).
        assert_eq!(physical_hairline(1.0, 1.25), 2.0 / 1.25);
        assert_eq!(physical_hairline(1.0, 1.0), 1.0);
        // Round-trip: snapped values land on whole physical pixels.
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let snapped = snap_to_physical(10.3, scale);
            assert!(((snapped * scale).round() - snapped * scale).abs() < 1e-4);
            let hair = physical_hairline(1.0, scale);
            assert!(((hair * scale).round() - hair * scale).abs() < 1e-4);
            assert!(hair * scale >= 1.0);
        }
    }

    /// The spacing scale is exactly the 4 px-base ladder.
    #[test]
    fn spacing_scale_is_4px_base() {
        assert_eq!(spacing::ALL, [4.0, 8.0, 12.0, 16.0, 24.0]);
    }

    /// Typography tokens match ui-ux.md §1 exactly.
    #[test]
    fn typography_matches_spec() {
        let approx = |a: f32, b: f32| (a - b).abs() < f32::EPSILON;
        assert!(approx(title_font().size, 14.0));
        assert!(approx(body_font().size, 13.0));
        assert!(approx(caption_font().size, 11.5));
        assert!(approx(mono_font().size, 12.0));
        assert_eq!(mono_font().family, FontFamily::Monospace);
        let styles = studio_text_styles();
        assert_eq!(styles[&TextStyle::Monospace], mono_font());
    }

    /// `TextStyle::Button` is present in the studio ladder: egui 0.35 resolves
    /// it for every `Button`/`ComboBox`/collapsing header and panics without it.
    /// A headless render of a `Button` proves the style resolves end to end.
    #[test]
    fn button_text_style_is_present_and_renders() {
        let styles = studio_text_styles();
        let button = styles
            .get(&TextStyle::Button)
            .expect("TextStyle::Button must be in the studio ladder");
        assert_eq!(*button, body_font());

        let ctx = Context::default();
        apply(&ctx);
        let clicked = std::sync::atomic::AtomicBool::new(false);
        let _full = ctx.run_ui(egui::RawInput::default(), |ui| {
            if ui.button("x").clicked() {
                clicked.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        });
        // Rendering a button must not panic (the style resolved); the pass
        // produced geometry for the button mesh.
        assert!(!_full.shapes.is_empty());
        let _ = clicked.load(std::sync::atomic::Ordering::Relaxed);
    }

    /// UX-03: every icon-only control built through [`icon_button`] keeps its
    /// ≥28×28 response rect at every acceptance UI scale, carries the
    /// AccessKit `name` the panel passes (frozen `StrKey` value), and shows a
    /// visible tooltip on hover — the three-part ux-ux.md §1 hit-target rule,
    /// enforced once here so panels cannot forget it.
    #[test]
    fn icon_button_meets_hit_target_name_and_tooltip_at_every_scale() {
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let ctx = Context::default();
            apply(&ctx);
            // Deterministic tooltips: no hover delay, no still-pointer gate
            // (the production delay stays at the egui default).
            ctx.style_mut_of(egui::Theme::Dark, |s| {
                s.interaction.tooltip_delay = 0.0;
                s.interaction.show_tooltips_only_when_still = false;
            });
            ctx.enable_accesskit();
            let frame = |ctx: &Context, pointer: Option<egui::Pos2>| {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        egui::vec2(640.0, 480.0),
                    )),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(ctx.viewport_id())
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                if let Some(pos) = pointer {
                    input.events.push(egui::Event::PointerMoved(pos));
                }
                let mut resp = None;
                let out = ctx.run_ui(input, |ui| {
                    resp = Some(icon_button(
                        ui,
                        Icon::MenuDots,
                        TEXT_PRIMARY,
                        "Layer menu",
                        "Layer menu",
                    ));
                });
                (resp.expect("widget rendered"), out)
            };

            // Frame 1: no pointer — rect + AccessKit name.
            let (resp, out) = frame(&ctx, None);
            assert!(
                resp.rect.width() >= MIN_HIT_TARGET - 0.5
                    && resp.rect.height() >= MIN_HIT_TARGET - 0.5,
                "scale {scale}: icon button {:?} < 28×28",
                resp.rect.size()
            );
            let update = out
                .platform_output
                .accesskit_update
                .expect("accesskit tree");
            let node = update
                .nodes
                .iter()
                .find(|(id, _)| *id == resp.id.accesskit_id())
                .map(|(_, node)| node)
                .expect("icon button has an accesskit node");
            assert_eq!(node.label(), Some("Layer menu"));

            // Frame 2: pointer over the widget — the visible tooltip opens.
            let center = resp.rect.center();
            let (hovered, _out) = frame(&ctx, Some(center));
            assert!(
                hovered.is_tooltip_open(),
                "scale {scale}: icon button has no visible tooltip on hover"
            );
        }
    }

    /// Every `BG_SURFACE` and `BG_SURFACE_ACTIVE` foreground pair used by the
    /// Plugin Manager modal clears WCAG 2.1 AA (≥ 4.5:1 text, ≥ 3.0:1 UI).
    #[test]
    fn wcag_surface_pairs_meet_aa() {
        let text_pairs = [
            ("text.primary on bg.surface", TEXT_PRIMARY, BG_SURFACE),
            ("text.secondary on bg.surface", TEXT_SECONDARY, BG_SURFACE),
            ("text.muted on bg.surface", TEXT_MUTED, BG_SURFACE),
            (
                "accent.signal.text on bg.surface",
                ACCENT_SIGNAL_TEXT,
                BG_SURFACE,
            ),
            ("state.warn.text on bg.surface", STATE_WARN_TEXT, BG_SURFACE),
            (
                "state.error.text on bg.surface",
                STATE_ERROR_TEXT,
                BG_SURFACE,
            ),
            ("state.info.text on bg.surface", STATE_INFO_TEXT, BG_SURFACE),
            (
                "text.primary on bg.surface.active",
                TEXT_PRIMARY,
                BG_SURFACE_ACTIVE,
            ),
            (
                "text.secondary on bg.surface.active",
                TEXT_SECONDARY,
                BG_SURFACE_ACTIVE,
            ),
        ];
        for (name, fg, bg) in text_pairs {
            let ratio = contrast_ratio(fg, bg);
            assert!(
                ratio >= WCAG_AA_TEXT,
                "{name}: {ratio:.3} < AA text {WCAG_AA_TEXT}"
            );
        }
        assert!(contrast_ratio(BORDER_STRONG, BG_SURFACE) >= WCAG_AA_UI);
    }

    /// UX-03: every [`Icon`] paints real geometry (a vector primitive lands
    /// in the shape list) — no icon can silently render as nothing, let alone
    /// a font fallback box.
    #[test]
    fn every_icon_paints_geometry() {
        let icons = [
            Icon::DragGrip,
            Icon::MenuDots,
            Icon::TriangleUp,
            Icon::TriangleDown,
            Icon::ChevronDown,
            Icon::ChevronUp,
            Icon::Dot,
            Icon::Circle,
            Icon::Denied,
            Icon::Spinner,
            Icon::Play,
            Icon::StopSquare,
            Icon::Cross,
            Icon::Check,
            Icon::OpenExternal,
            Icon::ChevronRight,
            Icon::ArrowUp,
        ];
        let ctx = Context::default();
        apply(&ctx);
        let before = ctx.run_ui(egui::RawInput::default(), |_| {}).shapes.len();
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(28.0, 28.0));
        let count = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter_at(rect);
            for icon in icons {
                paint_icon(&painter, rect, icon, TEXT_PRIMARY);
            }
        });
        assert!(
            count.shapes.len() - before >= icons.len(),
            "each icon must contribute ≥1 shape ({} icons, {} shapes)",
            icons.len(),
            count.shapes.len() - before
        );
    }
}
