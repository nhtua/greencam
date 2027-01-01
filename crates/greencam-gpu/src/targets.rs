//! Ping-pong render targets, scaled scratch pairs, and the aspect UV transform
//! (spec §5.3; `04` §3; AM-22, AM-28, AM-33).

use greencam_core::{AspectMode, OutputOrientation, OutputPreset};

/// One cached target texture with its view created at allocation time, so frame
/// execution creates zero `TextureView`s.
struct CachedTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

/// A scaled scratch pair used by `PassScale::Half` / `PassScale::Quarter` passes.
pub struct ScratchPair {
    a: CachedTarget,
    b: CachedTarget,
}

impl ScratchPair {
    pub fn texture_a(&self) -> &wgpu::Texture {
        &self.a.texture
    }

    pub fn texture_b(&self) -> &wgpu::Texture {
        &self.b.texture
    }

    pub fn view_a(&self) -> &wgpu::TextureView {
        &self.a.view
    }

    pub fn view_b(&self) -> &wgpu::TextureView {
        &self.b.view
    }
}

/// Pre-allocated render targets for one [`OutputPreset`]: the full-resolution
/// ping-pong pair plus 0.5x and 0.25x scratch pairs. Allocated once at startup,
/// on preset change, or on `GpuDeviceLost` rebuild — never in the frame loop.
pub struct TargetPool {
    preset: OutputPreset,
    orientation: OutputOrientation,
    full_a: CachedTarget,
    full_b: CachedTarget,
    half: ScratchPair,
    quarter: ScratchPair,
}

impl TargetPool {
    /// Allocates the full-resolution ping-pong pair plus the 0.5x and 0.25x scratch
    /// pairs for `preset` in landscape orientation. Call only at startup, on
    /// `OutputPreset` change, or on a `GpuDeviceLost` rebuild — never in the frame
    /// loop (spec §5.3).
    pub fn new(device: &wgpu::Device, preset: OutputPreset) -> Self {
        Self::new_with_orientation(device, preset, OutputOrientation::Landscape)
    }

    /// Allocates the full-resolution ping-pong pair plus the 0.5x and 0.25x scratch
    /// pairs for `preset` and `orientation`. Call only at startup, on preset or
    /// orientation change, or on a `GpuDeviceLost` rebuild — never in the frame
    /// loop (spec §5.3).
    pub fn new_with_orientation(
        device: &wgpu::Device,
        preset: OutputPreset,
        orientation: OutputOrientation,
    ) -> Self {
        let (width, height) = preset.dimensions_for(orientation);
        let full_usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST;
        let scratch_usage =
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;

        Self {
            preset,
            orientation,
            full_a: cached_target(device, "greencam-target-full-a", width, height, full_usage),
            full_b: cached_target(device, "greencam-target-full-b", width, height, full_usage),
            half: ScratchPair {
                a: cached_target(
                    device,
                    "greencam-target-half-a",
                    width / 2,
                    height / 2,
                    scratch_usage,
                ),
                b: cached_target(
                    device,
                    "greencam-target-half-b",
                    width / 2,
                    height / 2,
                    scratch_usage,
                ),
            },
            quarter: ScratchPair {
                a: cached_target(
                    device,
                    "greencam-target-quarter-a",
                    width / 4,
                    height / 4,
                    scratch_usage,
                ),
                b: cached_target(
                    device,
                    "greencam-target-quarter-b",
                    width / 4,
                    height / 4,
                    scratch_usage,
                ),
            },
        }
    }

    pub fn preset(&self) -> OutputPreset {
        self.preset
    }

    pub fn orientation(&self) -> OutputOrientation {
        self.orientation
    }

    pub fn dimensions(&self) -> (u32, u32) {
        self.preset.dimensions_for(self.orientation)
    }

    pub fn tex_a(&self) -> &wgpu::Texture {
        &self.full_a.texture
    }

    pub fn tex_b(&self) -> &wgpu::Texture {
        &self.full_b.texture
    }

    pub fn view_a(&self) -> &wgpu::TextureView {
        &self.full_a.view
    }

    pub fn view_b(&self) -> &wgpu::TextureView {
        &self.full_b.view
    }

    pub fn half(&self) -> &ScratchPair {
        &self.half
    }

    pub fn quarter(&self) -> &ScratchPair {
        &self.quarter
    }
}

/// Computes the UV transform mapping destination fragment UVs to source texture UVs
/// without stretching (`src_uv = dst_uv * scale + offset`), per AM-33. Returns
/// `[scale_x, scale_y, offset_x, offset_y]`.
///
/// * [`AspectMode::Fit`] (letterbox) draws the full source into a centered destination
///   sub-rectangle; UVs outside `[0, 1]` are the bars, which `blit_aspect.wgsl` outputs
///   as opaque black.
/// * [`AspectMode::Fill`] (center-crop) crops the source centered so it covers the whole
///   destination.
/// * `mirror_x` reflects the horizontal axis: `scale_x` negates and `offset_x` becomes
///   `1 - offset_x` (the shader applies the transform as-is).
/// * When `src == dst` and `!mirror_x`, the transform is the identity `[1, 1, 0, 0]`.
pub fn compute_aspect_uv_scale_offset(
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    mode: AspectMode,
    mirror_x: bool,
) -> [f32; 4] {
    debug_assert!(src_w > 0 && src_h > 0 && dst_w > 0 && dst_h > 0);

    let src_aspect = src_w as f32 / src_h as f32;
    let dst_aspect = dst_w as f32 / dst_h as f32;
    let ratio = src_aspect / dst_aspect;

    // Both modes map a centered content rectangle of aspect `src_aspect` between source
    // texels and destination pixels; Fit fits it inside dst (bars outside), Fill crops
    // src so it covers dst. `ratio >= 1` means the source is relatively wider.
    let (scale_x, scale_y, offset_x, offset_y) = if ratio >= 1.0 {
        match mode {
            // Fit: full dst width, letterbox bars top and bottom.
            AspectMode::Fit => (1.0, ratio, 0.0, (1.0 - ratio) / 2.0),
            // Fill: crop the source's left and right edges, keep the full dst height.
            AspectMode::Fill => (1.0 / ratio, 1.0, (1.0 - 1.0 / ratio) / 2.0, 0.0),
        }
    } else {
        match mode {
            // Fit: full dst height, pillarbox bars left and right.
            AspectMode::Fit => (1.0 / ratio, 1.0, (1.0 - 1.0 / ratio) / 2.0, 0.0),
            // Fill: crop the source's top and bottom edges, keep the full dst width.
            AspectMode::Fill => (1.0, ratio, 0.0, (1.0 - ratio) / 2.0),
        }
    };

    if mirror_x {
        [-scale_x, scale_y, 1.0 - offset_x, offset_y]
    } else {
        [scale_x, scale_y, offset_x, offset_y]
    }
}

/// Creates one `Rgba8Unorm` target and its view at allocation time, so frame execution
/// creates zero `TextureView`s (spec §5.3).
fn cached_target(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    usage: wgpu::TextureUsages,
) -> CachedTarget {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    CachedTarget { texture, view }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::{create_camera_base_texture, GpuContext};
    use greencam_core::OutputPreset;

    fn assert_close(actual: f32, expected: f32, eps: f32, what: &str) {
        assert!(
            (actual - expected).abs() <= eps,
            "{what}: expected {expected}, got {actual}"
        );
    }

    // ------------------------------------------------------------------
    // Unit tests: compute_aspect_uv_scale_offset (spec §5.3, AM-33)
    // ------------------------------------------------------------------

    #[test]
    fn aspect_fit_16x10_to_16x9_letterboxes_with_zero_stretch() {
        // 1920x1200 (16:10) inside 1920x1080 (16:9): 1728x1080 content, 96 px bars.
        let t = compute_aspect_uv_scale_offset(1920, 1200, 1920, 1080, AspectMode::Fit, false);
        assert_close(t[0], 1920.0 / 1728.0, 1e-6, "scale_x");
        assert_close(t[1], 1.0, 1e-6, "scale_y");
        assert_close(t[2], -1.0 / 18.0, 1e-6, "offset_x");
        assert_close(t[3], 0.0, 1e-6, "offset_y");

        // Content rectangle inside dst keeps the exact source aspect: zero stretch.
        let c_w = 1920.0 / t[0];
        let c_h = 1080.0 / t[1];
        assert_close(c_w, 1728.0, 1e-3, "content width");
        assert_close(c_h, 1080.0, 1e-3, "content height");
        assert_close(
            c_w / c_h,
            1920.0 / 1200.0,
            1e-6,
            "content aspect == source aspect",
        );
        assert!(
            c_w <= 1920.0 + 1e-4 && c_h <= 1080.0 + 1e-4,
            "content fits inside dst"
        );
        // Bars are symmetric: 96 px on each side.
        assert_close(
            -t[2] * c_w,
            (1920.0 - c_w) / 2.0,
            1e-3,
            "left bar == right bar",
        );
        assert_close((1920.0 - c_w) / 2.0, 96.0, 1e-3, "bar width");
    }

    #[test]
    fn aspect_fill_16x10_to_16x9_center_crops_with_zero_stretch() {
        // 1920x1200 covering 1920x1080: 1920x1080 crop window, 60 px top + bottom.
        let t = compute_aspect_uv_scale_offset(1920, 1200, 1920, 1080, AspectMode::Fill, false);
        assert_close(t[0], 1.0, 1e-6, "scale_x");
        assert_close(t[1], 0.9, 1e-6, "scale_y");
        assert_close(t[2], 0.0, 1e-6, "offset_x");
        assert_close(t[3], 0.05, 1e-6, "offset_y");

        // Crop window keeps the exact destination aspect: zero stretch.
        let w_c = t[0] * 1920.0;
        let h_c = t[1] * 1200.0;
        assert_close(w_c, 1920.0, 1e-3, "crop width");
        assert_close(h_c, 1080.0, 1e-3, "crop height");
        assert_close(
            w_c / h_c,
            1920.0 / 1080.0,
            1e-6,
            "crop aspect == dst aspect",
        );
        assert!(
            w_c <= 1920.0 + 1e-4 && h_c <= 1200.0 + 1e-4,
            "crop inside src"
        );
        // Centered: 60 px cropped from top and bottom.
        assert_close(
            t[3] * 1200.0,
            (1200.0 - h_c) / 2.0,
            1e-3,
            "top crop == bottom crop",
        );
        assert_close((1200.0 - h_c) / 2.0, 60.0, 1e-3, "crop offset");
    }

    #[test]
    fn aspect_fit_4x3_to_16x9_letterboxes_with_zero_stretch() {
        // 640x480 (4:3) inside 1280x720 (16:9): 960x720 content, 160 px bars.
        let t = compute_aspect_uv_scale_offset(640, 480, 1280, 720, AspectMode::Fit, false);
        assert_close(t[0], 4.0 / 3.0, 1e-6, "scale_x");
        assert_close(t[1], 1.0, 1e-6, "scale_y");
        assert_close(t[2], -1.0 / 6.0, 1e-6, "offset_x");
        assert_close(t[3], 0.0, 1e-6, "offset_y");

        let c_w = 1280.0 / t[0];
        let c_h = 720.0 / t[1];
        assert_close(c_w, 960.0, 1e-3, "content width");
        assert_close(c_h, 720.0, 1e-3, "content height");
        assert_close(
            c_w / c_h,
            4.0 / 3.0,
            1e-6,
            "content aspect == source aspect",
        );
        assert_close(-t[2] * c_w, (1280.0 - c_w) / 2.0, 1e-3, "bars symmetric");
        assert_close((1280.0 - c_w) / 2.0, 160.0, 1e-3, "bar width");
    }

    #[test]
    fn aspect_fill_4x3_to_16x9_center_crops_with_zero_stretch() {
        // 640x480 covering 1280x720: 640x360 crop window centered vertically.
        let t = compute_aspect_uv_scale_offset(640, 480, 1280, 720, AspectMode::Fill, false);
        assert_close(t[0], 1.0, 1e-6, "scale_x");
        assert_close(t[1], 0.75, 1e-6, "scale_y");
        assert_close(t[2], 0.0, 1e-6, "offset_x");
        assert_close(t[3], 0.125, 1e-6, "offset_y");

        let w_c = t[0] * 640.0;
        let h_c = t[1] * 480.0;
        assert_close(w_c, 640.0, 1e-3, "crop width");
        assert_close(h_c, 360.0, 1e-3, "crop height");
        assert_close(w_c / h_c, 1280.0 / 720.0, 1e-6, "crop aspect == dst aspect");
        assert_close(t[3] * 480.0, (480.0 - h_c) / 2.0, 1e-3, "crop centered");
        assert_close((480.0 - h_c) / 2.0, 60.0, 1e-3, "crop offset");
    }

    #[test]
    fn aspect_transform_is_identity_for_matching_dimensions() {
        for mode in [AspectMode::Fit, AspectMode::Fill] {
            let t = compute_aspect_uv_scale_offset(1280, 720, 1280, 720, mode, false);
            assert_eq!(t, [1.0, 1.0, 0.0, 0.0], "identity for {mode:?}");
        }
    }

    #[test]
    fn aspect_mirror_x_reflects_the_u_axis() {
        for mode in [AspectMode::Fit, AspectMode::Fill] {
            let plain = compute_aspect_uv_scale_offset(640, 480, 1280, 720, mode, false);
            let mirrored = compute_aspect_uv_scale_offset(640, 480, 1280, 720, mode, true);
            assert_close(mirrored[0], -plain[0], 1e-6, "scale_x negated");
            assert_eq!(mirrored[1], plain[1], "scale_y unchanged");
            assert_close(mirrored[2], 1.0 - plain[2], 1e-6, "offset_x reflected");
            assert_eq!(mirrored[3], plain[3], "offset_y unchanged");
            // u'(uv) == 1 - u(uv) for every sample uv.
            for &uv in &[0.0f32, 0.25, 0.5, 0.75, 1.0] {
                let u_plain = uv * plain[0] + plain[2];
                let u_mirrored = uv * mirrored[0] + mirrored[2];
                assert_close(u_mirrored, 1.0 - u_plain, 1e-5, "u reflection");
            }
        }
    }

    // ------------------------------------------------------------------
    // Headless wgpu tests (spec §5.3 acceptance)
    // ------------------------------------------------------------------

    #[test]
    fn target_pool_allocates_exact_dimensions_for_every_preset() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        for preset in [OutputPreset::P360, OutputPreset::P720, OutputPreset::P1080] {
            let pool = TargetPool::new(ctx.device(), preset);
            let (w, h) = preset.dimensions();
            assert_eq!(pool.preset(), preset);
            assert_eq!(pool.dimensions(), (w, h));

            for tex in [pool.tex_a(), pool.tex_b()] {
                assert_eq!(
                    (tex.size().width, tex.size().height),
                    (w, h),
                    "full pair size"
                );
                assert_eq!(
                    tex.format(),
                    wgpu::TextureFormat::Rgba8Unorm,
                    "full pair format"
                );
            }

            let half = pool.half();
            for tex in [half.texture_a(), half.texture_b()] {
                assert_eq!(
                    (tex.size().width, tex.size().height),
                    (w / 2, h / 2),
                    "0.5x scratch size"
                );
                assert_eq!(
                    tex.format(),
                    wgpu::TextureFormat::Rgba8Unorm,
                    "0.5x scratch format"
                );
            }

            let quarter = pool.quarter();
            for tex in [quarter.texture_a(), quarter.texture_b()] {
                assert_eq!(
                    (tex.size().width, tex.size().height),
                    (w / 4, h / 4),
                    "0.25x scratch size"
                );
                assert_eq!(
                    tex.format(),
                    wgpu::TextureFormat::Rgba8Unorm,
                    "0.25x scratch format"
                );
            }
        }
    }

    #[test]
    fn target_pool_portrait_dimensions_p720() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let pool = TargetPool::new_with_orientation(
            ctx.device(),
            OutputPreset::P720,
            OutputOrientation::Portrait,
        );
        assert_eq!(pool.preset(), OutputPreset::P720);
        assert_eq!(pool.orientation(), OutputOrientation::Portrait);
        assert_eq!(pool.dimensions(), (720, 1280));

        for tex in [pool.tex_a(), pool.tex_b()] {
            assert_eq!((tex.size().width, tex.size().height), (720, 1280));
        }
        for tex in [pool.half().texture_a(), pool.half().texture_b()] {
            assert_eq!((tex.size().width, tex.size().height), (360, 640));
        }
        for tex in [pool.quarter().texture_a(), pool.quarter().texture_b()] {
            assert_eq!((tex.size().width, tex.size().height), (180, 320));
        }
    }

    /// Deterministic source pattern: never black (b channel >= 1), varies on both axes
    /// so any stretch or misalignment changes the sampled bytes.
    fn pattern(width: u32, height: u32) -> Vec<[u8; 4]> {
        let mut pixels = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                pixels.push([
                    (x % 251) as u8,
                    (y % 251) as u8,
                    ((x + y) % 251 + 1) as u8,
                    255,
                ]);
            }
        }
        pixels
    }

    fn srgb_to_linear_f32(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn linear_to_srgb_f32(c: f32) -> f32 {
        if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.max(0.0).powf(1.0 / 2.4) - 0.055
        }
    }

    /// Source geometry + UV transform for the CPU reference blit.
    struct BlitGeometry {
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        t: [f32; 4],
    }

    /// CPU reference for `blit_aspect.wgsl`: pixel-center UV -> transform -> clamp-to-edge
    /// bilinear sample of the sRGB bytes -> sRGB->linear->sRGB roundtrip -> 8-bit store.
    fn cpu_blit_pixel(src: &[[u8; 4]], g: &BlitGeometry, px: u32, py: u32) -> [u8; 4] {
        let u = (px as f32 + 0.5) / g.dst_w as f32;
        let v = (py as f32 + 0.5) / g.dst_h as f32;
        let su = u * g.t[0] + g.t[2];
        // The shader flips uv.y (framebuffer row 0 is NDC +1, texture row 0 is uv 0),
        // so the effective mapping at pixel centers is exactly v * scale + offset.
        let sv = v * g.t[1] + g.t[3];
        if su < 0.0 || su > 1.0 || sv < 0.0 || sv > 1.0 {
            return [0, 0, 0, 255];
        }

        let tx = su * g.src_w as f32 - 0.5;
        let ty = sv * g.src_h as f32 - 0.5;
        let fx = tx - tx.floor();
        let fy = ty - ty.floor();
        let x0 = tx.floor().clamp(0.0, g.src_w as f32 - 1.0) as i32;
        let y0 = ty.floor().clamp(0.0, g.src_h as f32 - 1.0) as i32;
        let x1 = (tx.floor() + 1.0).clamp(0.0, g.src_w as f32 - 1.0) as i32;
        let y1 = (ty.floor() + 1.0).clamp(0.0, g.src_h as f32 - 1.0) as i32;

        let fetch = |x: i32, y: i32, c: usize| f32::from(src[(y * g.src_w as i32 + x) as usize][c]);
        let lerp = |a: f32, b: f32, f: f32| a + (b - a) * f;

        let mut out = [0u8; 4];
        for (c, slot) in out.iter_mut().enumerate().take(3) {
            let value = lerp(
                lerp(fetch(x0, y0, c), fetch(x1, y0, c), fx),
                lerp(fetch(x0, y1, c), fetch(x1, y1, c), fx),
                fy,
            ) / 255.0;
            *slot = (linear_to_srgb_f32(srgb_to_linear_f32(value)) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
        let a = lerp(
            lerp(fetch(x0, y0, 3), fetch(x1, y0, 3), fx),
            lerp(fetch(x0, y1, 3), fetch(x1, y1, 3), fx),
            fy,
        );
        out[3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        out
    }

    /// Builds the headless `blit_aspect.wgsl` render pipeline once per test.
    struct BlitRig {
        #[allow(dead_code)]
        ctx: GpuContext,
        #[allow(dead_code)]
        pipeline_layout: wgpu::PipelineLayout,
        bind_group_layout: wgpu::BindGroupLayout,
        pipeline: wgpu::RenderPipeline,
    }

    fn blit_rig() -> BlitRig {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let device = ctx.device();
        let module = device.create_shader_module(wgpu::include_wgsl!("shaders/blit_aspect.wgsl"));

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("test-blit-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: std::num::NonZeroU64::new(16),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("test-blit-pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("test-blit-aspect"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        BlitRig {
            ctx,
            pipeline_layout,
            bind_group_layout,
            pipeline,
        }
    }

    /// Renders `src` through `blit_aspect.wgsl` into a [`TargetPool`] full target for
    /// `preset` and reads the result back.
    fn run_blit(
        rig: &BlitRig,
        preset: OutputPreset,
        src_w: u32,
        src_h: u32,
        src: &[[u8; 4]],
        t: [f32; 4],
    ) -> Vec<[u8; 4]> {
        let device = rig.ctx.device();
        let queue = rig.ctx.queue();
        let (dst_w, dst_h) = preset.dimensions();

        let src_tex = create_camera_base_texture(device, src_w, src_h);
        let flat: Vec<u8> = src.iter().flat_map(|p| p.iter().copied()).collect();
        queue.write_texture(
            src_tex.as_image_copy(),
            &flat,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(src_w * 4),
                rows_per_image: Some(src_h),
            },
            wgpu::Extent3d {
                width: src_w,
                height: src_h,
                depth_or_array_layers: 1,
            },
        );

        let src_view = src_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let pool = TargetPool::new(device, preset);

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-blit-uniforms"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut uniform_bytes = [0u8; 16];
        for (i, value) in t.iter().enumerate() {
            uniform_bytes[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        queue.write_buffer(&uniform_buf, 0, &uniform_bytes);

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("test-blit-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("test-blit-bg"),
            layout: &rig.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let stride =
            (dst_w as usize * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-blit-readback"),
            size: (stride * dst_h as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-blit-encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("test-blit-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: pool.view_a(),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&rig.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            pool.tex_a().as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride as u32),
                    rows_per_image: Some(dst_h),
                },
            },
            wgpu::Extent3d {
                width: dst_w,
                height: dst_h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);

        let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ready_cb = std::sync::Arc::clone(&ready);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                ready_cb.store(true, std::sync::atomic::Ordering::Release);
                let _ = tx.send(res);
            });
        while !ready.load(std::sync::atomic::Ordering::Acquire) {
            let _ = device.poll(wgpu::PollType::Poll);
        }
        rx.recv().unwrap().unwrap();

        let mapped = readback.slice(..).get_mapped_range().unwrap();
        let mut pixels = Vec::with_capacity((dst_w * dst_h) as usize);
        for y in 0..dst_h as usize {
            let row = &mapped[y * stride..y * stride + dst_w as usize * 4];
            for x in 0..dst_w as usize {
                pixels.push([row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]]);
            }
        }
        drop(mapped);
        readback.unmap();
        pixels
    }

    fn assert_pixel_close(actual: [u8; 4], expected: [u8; 4], tol: u8, x: u32, y: u32) {
        for c in 0..4 {
            let diff = actual[c].abs_diff(expected[c]);
            assert!(
                diff <= tol,
                "pixel ({x},{y}) channel {c}: actual {actual:?}, expected {expected:?}"
            );
        }
    }

    #[test]
    fn blit_aspect_fit_letterboxes_pixel_accurately_without_stretch() {
        let rig = blit_rig();
        let src_w = 1920u32;
        let src_h = 1200u32;
        let src = pattern(src_w, src_h);
        let t = compute_aspect_uv_scale_offset(src_w, src_h, 1920, 1080, AspectMode::Fit, false);
        let out = run_blit(&rig, OutputPreset::P1080, src_w, src_h, &src, t);

        // Exact pillarbox bars: columns [0, 96) and [1824, 1920) are opaque black.
        for &y in &[0u32, 1, 540, 1078, 1079] {
            for x in 0..96u32 {
                assert_eq!(
                    out[(y * 1920 + x) as usize],
                    [0, 0, 0, 255],
                    "left bar pixel ({x},{y})"
                );
            }
            for x in 1824..1920u32 {
                assert_eq!(
                    out[(y * 1920 + x) as usize],
                    [0, 0, 0, 255],
                    "right bar pixel ({x},{y})"
                );
            }
            assert_ne!(
                out[(y * 1920 + 96) as usize],
                [0, 0, 0, 255],
                "content at x=96"
            );
            assert_ne!(
                out[(y * 1920 + 1823) as usize],
                [0, 0, 0, 255],
                "content at x=1823"
            );
        }

        // Exact bar edges on the middle row: first/last non-black columns are 96 / 1823.
        let row = &out[540 * 1920..541 * 1920];
        assert_eq!(row.iter().position(|p| *p != [0, 0, 0, 255]), Some(96));
        assert_eq!(row.iter().rposition(|p| *p != [0, 0, 0, 255]), Some(1823));

        // No stretch + correct mapping: sampled pixels match the CPU reference blit.
        let g = BlitGeometry {
            src_w,
            src_h,
            dst_w: 1920,
            dst_h: 1080,
            t,
        };
        for &y in &[0u32, 271, 540, 809, 1079] {
            for x in 0..1920u32 {
                let expected = cpu_blit_pixel(&src, &g, x, y);
                assert_pixel_close(out[(y * 1920 + x) as usize], expected, 2, x, y);
            }
        }
    }

    #[test]
    fn blit_aspect_fill_center_crops_pixel_accurately_without_stretch() {
        let rig = blit_rig();
        let src_w = 640u32;
        let src_h = 480u32;
        let src = pattern(src_w, src_h);
        let t = compute_aspect_uv_scale_offset(src_w, src_h, 1280, 720, AspectMode::Fill, false);
        let out = run_blit(&rig, OutputPreset::P720, src_w, src_h, &src, t);

        // No bars anywhere, and every sampled pixel matches the CPU reference blit.
        let g = BlitGeometry {
            src_w,
            src_h,
            dst_w: 1280,
            dst_h: 720,
            t,
        };
        for &y in &[0u32, 180, 360, 540, 719] {
            for x in 0..1280u32 {
                let actual = out[(y * 1280 + x) as usize];
                assert_ne!(actual, [0, 0, 0, 255], "no black bar at ({x},{y})");
                let expected = cpu_blit_pixel(&src, &g, x, y);
                assert_pixel_close(actual, expected, 2, x, y);
            }
        }

        // Centered crop proof: dst row 0 samples src row ~60 (not src row 0), and the
        // bottom row samples src row ~419 (not src row 479). Pattern g channel = y % 251.
        let top = out[0];
        assert!(
            (i32::from(top[1]) - 60).abs() <= 3,
            "top crop samples src row ~60, got g={}",
            top[1]
        );
        let bottom = out[(719 * 1280 + 640) as usize];
        assert!(
            (i32::from(bottom[1]) - 168).abs() <= 3,
            "bottom crop samples src row ~419 (g=168), got g={}",
            bottom[1]
        );
    }
}
