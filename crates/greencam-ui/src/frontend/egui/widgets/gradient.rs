//! Zero-extra-pass 2.5D gradient, catchlight, rim, and shadow primitives.
//!
//! `EguiWgpu31Renderer::encode` skips `Primitive::Callback`, so vertical
//! micro-sheen fills are emitted as premultiplied vertex-colored
//! `epaint::Mesh` shapes with a 1-physical-pixel transparent outer
//! anti-aliasing feather skirt.

use egui::epaint::{Mesh, Shadow, Shape, StrokeKind, Vertex};
use egui::{pos2, Color32, Painter, Pos2, Rect, Stroke};

use crate::frontend::egui::theme::{physical_hairline, snap_to_physical, ThemePalette};

/// Tessellation segments per rounded corner (6–8 range per TD-3).
pub const CORNER_SEGMENTS: usize = 7;

/// Tactile elevation level for soft drop shadows (`DESIGN.md` §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Elevation {
    /// Buttons, pills, floating segmented thumbs, toggle/slider knobs.
    Low,
    /// Elevated inspector, layer, and AI model cards.
    Medium,
    /// Floating modal sheets and popovers.
    High,
}

/// Linearly interpolate two premultiplied `Color32` values in gamma space.
#[inline]
#[must_use]
pub fn lerp_premultiplied(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        let xf = f32::from(x);
        let yf = f32::from(y);
        (xf + (yf - xf) * t).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_premultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

/// Scale a premultiplied `Color32` color's opacity by `factor` in `0.0..=2.0`.
#[inline]
#[must_use]
pub(crate) fn scale_alpha(color: Color32, factor: f32) -> Color32 {
    let f = factor.max(0.0);
    let scale = |c: u8| (f32::from(c) * f).round().clamp(0.0, 255.0) as u8;
    let a = scale(color.a());
    let r = scale(color.r()).min(a);
    let g = scale(color.g()).min(a);
    let b = scale(color.b()).min(a);
    Color32::from_rgba_premultiplied(r, g, b, a)
}

/// Darken an opaque/premultiplied color slightly for secondary gradient bottom stops.
#[inline]
#[must_use]
pub(crate) fn shade_color(color: Color32, factor: f32) -> Color32 {
    let f = factor.clamp(0.0, 1.0);
    let s = |c: u8| (f32::from(c) * f).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_premultiplied(s(color.r()), s(color.g()), s(color.b()), color.a())
}

/// Compute a rounded-rect perimeter point and outward unit normal around `rect`.
fn push_rounded_perimeter(rect: Rect, radius: f32, out: &mut Vec<(Pos2, Pos2)>) {
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    if r <= 0.01 {
        let diag = std::f32::consts::FRAC_1_SQRT_2;
        out.push((rect.left_top(), pos2(-diag, -diag)));
        out.push((rect.right_top(), pos2(diag, -diag)));
        out.push((rect.right_bottom(), pos2(diag, diag)));
        out.push((rect.left_bottom(), pos2(-diag, diag)));
        return;
    }

    let corners = [
        (
            pos2(rect.left() + r, rect.top() + r),
            std::f32::consts::PI,
            1.5 * std::f32::consts::PI,
        ),
        (
            pos2(rect.right() - r, rect.top() + r),
            1.5 * std::f32::consts::PI,
            std::f32::consts::TAU,
        ),
        (
            pos2(rect.right() - r, rect.bottom() - r),
            0.0,
            std::f32::consts::FRAC_PI_2,
        ),
        (
            pos2(rect.left() + r, rect.bottom() - r),
            std::f32::consts::FRAC_PI_2,
            std::f32::consts::PI,
        ),
    ];

    let steps = CORNER_SEGMENTS;
    for (center, start_angle, end_angle) in corners {
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let angle = start_angle + (end_angle - start_angle) * t;
            let (sin, cos) = angle.sin_cos();
            let pos = pos2(center.x + cos * r, center.y + sin * r);
            if let Some((prev, _)) = out.last() {
                if (prev.x - pos.x).abs() < 1e-4 && (prev.y - pos.y).abs() < 1e-4 {
                    continue;
                }
            }
            out.push((pos, pos2(cos, sin)));
        }
    }
}

/// Build a vertex-colored rounded-rectangle vertical-gradient `Mesh` with a
/// 1-physical-pixel `Color32::TRANSPARENT` outer anti-aliasing feather skirt.
#[must_use]
pub fn build_rounded_vertical_gradient_mesh(
    rect: Rect,
    radius: f32,
    top: Color32,
    bottom: Color32,
    pixels_per_point: f32,
) -> Mesh {
    let mut mesh = Mesh::default();
    let h = rect.height();
    let w = rect.width();
    if w <= 0.0 || h <= 0.0 {
        return mesh;
    }

    let feather = 1.0 / pixels_per_point.max(0.25);
    let mut ring = Vec::with_capacity((CORNER_SEGMENTS + 1) * 4);
    push_rounded_perimeter(rect, radius, &mut ring);
    let n = ring.len();
    if n < 3 {
        return mesh;
    }

    mesh.reserve_vertices(1 + n * 2);
    mesh.reserve_triangles(n * 3);

    let inv_h = 1.0 / h;
    let color_at_y = |y: f32| -> Color32 {
        let t = ((y - rect.top()) * inv_h).clamp(0.0, 1.0);
        lerp_premultiplied(top, bottom, t)
    };

    // Vertex 0: convex fan center. Because the gradient is linear in y,
    // barycentric interpolation across any triangle fan is exact.
    let center = rect.center();
    mesh.vertices
        .push(Vertex::untextured(center, color_at_y(center.y)));

    // Vertices 1..=n: inner perimeter ring.
    for &(pos, _) in &ring {
        mesh.vertices
            .push(Vertex::untextured(pos, color_at_y(pos.y)));
    }

    // Vertices (n+1)..=(2*n): 1-physical-px transparent outer AA feather ring.
    for &(pos, normal) in &ring {
        let outer = pos2(pos.x + normal.x * feather, pos.y + normal.y * feather);
        mesh.vertices
            .push(Vertex::untextured(outer, Color32::TRANSPARENT));
    }

    for i in 0..n {
        let next = (i + 1) % n;
        let i_in = 1 + i as u32;
        let n_in = 1 + next as u32;
        let i_out = 1 + (n + i) as u32;
        let n_out = 1 + (n + next) as u32;

        // Interior fan triangle.
        mesh.add_triangle(0, i_in, n_in);
        // AA feather skirt quad (2 triangles).
        mesh.add_triangle(i_in, i_out, n_in);
        mesh.add_triangle(n_in, i_out, n_out);
    }

    debug_assert!(mesh.is_valid());
    mesh
}

/// Build the fill [`Shape`] for a rounded vertical gradient (fast-pathing
/// `top == bottom` to a solid `RectShape`).
pub(crate) fn rounded_vertical_gradient_shape(
    rect: Rect,
    radius: f32,
    top: Color32,
    bottom: Color32,
    pixels_per_point: f32,
) -> Shape {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return Shape::Noop;
    }
    if top == bottom {
        return Shape::Rect(egui::epaint::RectShape::filled(
            rect,
            radius.clamp(0.0, rect.width().min(rect.height()) * 0.5),
            top,
        ));
    }
    Shape::mesh(build_rounded_vertical_gradient_mesh(
        rect,
        radius,
        top,
        bottom,
        pixels_per_point,
    ))
}

/// Paint a rounded rectangle with a vertical premultiplied gradient.
///
/// Fast-paths `top == bottom` directly to [`Painter::rect_filled`]; otherwise
/// emits a vertex-colored `epaint::Mesh` with a 1-physical-px transparent
/// outer anti-aliasing feather skirt.
pub fn paint_rounded_vertical_gradient(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    top: Color32,
    bottom: Color32,
) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    if top == bottom {
        painter.rect_filled(
            rect,
            radius.clamp(0.0, rect.width().min(rect.height()) * 0.5),
            top,
        );
        return;
    }
    let ppp = painter.ctx().pixels_per_point();
    let mesh = build_rounded_vertical_gradient_mesh(rect, radius, top, bottom, ppp);
    painter.add(Shape::mesh(mesh));
}

/// Build a 1-physical-px inner top specular catchlight segment shape.
pub(crate) fn top_catchlight_shape(
    rect: Rect,
    radius: f32,
    color: Color32,
    pixels_per_point: f32,
) -> Shape {
    if rect.width() <= 4.0 || rect.height() <= 4.0 || color.a() == 0 {
        return Shape::Noop;
    }
    let hair = physical_hairline(1.0, pixels_per_point);
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    let inset = (r * 0.85).clamp(2.0, rect.width() * 0.45);
    let x0 = rect.left() + inset;
    let x1 = rect.right() - inset;
    if x1 <= x0 + 1.0 {
        return Shape::Noop;
    }
    let y = snap_to_physical(rect.top() + hair, pixels_per_point);
    Shape::line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(hair, color))
}

/// Paint a crisp 1-physical-px inner specular line along the top edge of `rect`.
pub fn paint_top_catchlight(painter: &Painter, rect: Rect, radius: f32, color: Color32) {
    let shape = top_catchlight_shape(rect, radius, color, painter.ctx().pixels_per_point());
    if !matches!(shape, Shape::Noop) {
        painter.add(shape);
    }
}

/// Build a 1-physical-px translucent outer rim stroke shape.
pub(crate) fn outer_rim_shape(
    rect: Rect,
    radius: f32,
    color: Color32,
    pixels_per_point: f32,
) -> Shape {
    if rect.width() <= 0.0 || rect.height() <= 0.0 || color.a() == 0 {
        return Shape::Noop;
    }
    let hair = physical_hairline(1.0, pixels_per_point);
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    Shape::Rect(egui::epaint::RectShape::stroke(
        rect,
        r,
        Stroke::new(hair, color),
        StrokeKind::Inside,
    ))
}

/// Paint a 1-physical-px translucent outer rim around `rect`.
pub fn paint_outer_rim(painter: &Painter, rect: Rect, radius: f32, color: Color32) {
    let shape = outer_rim_shape(rect, radius, color, painter.ctx().pixels_per_point());
    if !matches!(shape, Shape::Noop) {
        painter.add(shape);
    }
}

/// Build a subtle inner top shadow line for sunken tracks and wells.
pub(crate) fn inner_top_shadow_shape(
    rect: Rect,
    radius: f32,
    color: Color32,
    pixels_per_point: f32,
) -> Shape {
    top_catchlight_shape(rect, radius, color, pixels_per_point)
}

/// Paint a subtle inner top shadow inside a sunken track or well.
pub fn paint_inner_top_shadow(painter: &Painter, rect: Rect, radius: f32, color: Color32) {
    let shape = inner_top_shadow_shape(rect, radius, color, painter.ctx().pixels_per_point());
    if !matches!(shape, Shape::Noop) {
        painter.add(shape);
    }
}

/// Soft elevation shadow scaled from the active [`ThemePalette`].
#[must_use]
pub fn soft_shadow(palette: &ThemePalette, elevation: Elevation) -> Shadow {
    match elevation {
        Elevation::Low => Shadow {
            offset: [0, 1],
            blur: 4,
            spread: 0,
            color: scale_alpha(palette.shadow_color, 0.85),
        },
        Elevation::Medium => Shadow {
            offset: [0, 3],
            blur: 10,
            spread: 0,
            color: palette.shadow_color,
        },
        Elevation::High => Shadow {
            offset: [0, 10],
            blur: 28,
            spread: 0,
            color: scale_alpha(palette.shadow_color, 1.45),
        },
    }
}

/// Paint a [`Shadow`] behind `rect`.
pub fn paint_soft_shadow(painter: &Painter, rect: Rect, radius: f32, shadow: Shadow) {
    if shadow == Shadow::NONE || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    painter.add(shadow.as_shape(rect, r));
}

/// Paint a 2 px keyboard focus ring offset 1 px outside `rect` (SC 1.4.11).
pub fn paint_focus_ring(painter: &Painter, rect: Rect, radius: f32, color: Color32) {
    let ring_rect = rect.expand(1.5);
    let r = (radius + 1.5).clamp(0.0, ring_rect.width().min(ring_rect.height()) * 0.5);
    painter.rect_stroke(ring_rect, r, Stroke::new(2.0, color), StrokeKind::Outside);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{vec2, Context, RawInput};

    #[test]
    fn gradient_fast_path_uses_rect_filled_when_top_equals_bottom() {
        let ctx = Context::default();
        let rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(120.0, 32.0));
        let color = Color32::from_rgb(0x21, 0x92, 0x6A);
        let out = ctx.run_ui(RawInput::default(), |ui| {
            paint_rounded_vertical_gradient(ui.painter(), rect, 8.0, color, color);
        });
        assert!(
            out.shapes.iter().any(|s| matches!(s.shape, Shape::Rect(_))),
            "equal top/bottom must fast-path to Shape::Rect"
        );
        assert!(
            !out.shapes.iter().any(|s| matches!(s.shape, Shape::Mesh(_))),
            "equal top/bottom must not emit a tessellated Mesh"
        );
    }

    #[test]
    fn gradient_mesh_has_valid_indices_and_1px_transparent_aa_skirt() {
        let rect = Rect::from_min_size(pos2(20.0, 30.0), vec2(100.0, 36.0));
        let top = Color32::from_rgb(0x21, 0x92, 0x6A);
        let bottom = Color32::from_rgb(0x16, 0x6E, 0x4F);

        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let mesh = build_rounded_vertical_gradient_mesh(rect, 10.0, top, bottom, scale);
            assert!(mesh.is_valid(), "scale {scale}: mesh indices invalid");
            assert!(!mesh.vertices.is_empty());
            assert_eq!(mesh.indices.len() % 3, 0);

            let transparent_count = mesh
                .vertices
                .iter()
                .filter(|v| v.color == Color32::TRANSPARENT)
                .count();
            let ring_len = (mesh.vertices.len() - 1) / 2;
            assert_eq!(
                transparent_count, ring_len,
                "scale {scale}: outer AA skirt must match perimeter ring vertex count"
            );

            // Outer AA skirt extends by exactly 1 physical px (= 1.0 / scale logical).
            let expected_feather = 1.0 / scale;
            let bounds = mesh.calc_bounds();
            assert!((bounds.left() - (rect.left() - expected_feather)).abs() < 1e-3);
            assert!((bounds.right() - (rect.right() + expected_feather)).abs() < 1e-3);
            assert!((bounds.top() - (rect.top() - expected_feather)).abs() < 1e-3);
            assert!((bounds.bottom() - (rect.bottom() + expected_feather)).abs() < 1e-3);

            // Top and bottom interior vertices match exact endpoint colors.
            let has_top = mesh.vertices[1..=ring_len]
                .iter()
                .any(|v| (v.pos.y - rect.top()).abs() < 1e-3 && v.color == top);
            let has_bottom = mesh.vertices[1..=ring_len]
                .iter()
                .any(|v| (v.pos.y - rect.bottom()).abs() < 1e-3 && v.color == bottom);
            assert!(has_top, "scale {scale}: missing top gradient stop vertex");
            assert!(
                has_bottom,
                "scale {scale}: missing bottom gradient stop vertex"
            );
        }
    }

    #[test]
    fn gradient_handles_empty_rect_without_panic() {
        let mesh = build_rounded_vertical_gradient_mesh(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(0.0, 10.0)),
            4.0,
            Color32::WHITE,
            Color32::BLACK,
            1.0,
        );
        assert!(mesh.is_empty());
    }
}
