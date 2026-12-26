//! Task 8 integration gate (plan §4 Task 8, spec §5.7): the free-order
//! `LayerCompositor` must composite `Vec<LayerInstance>` in exact list order
//! on a headless `GpuContext`, proving every acceptance clause below with real
//! GPU pixels:
//!
//! (a) 0 enabled layers → zero-pass passthrough (`render_passes_executed == 0`,
//!     `passthrough == true`);
//! (b) an `Overlay` **below** `PersonCutout` renders behind the foreground
//!     mask; **above** renders in front of it;
//! (c) `BackgroundOnly` / `ForegroundOnly` filters affect only scoped pixels;
//! (d) 4 consecutive `SrcOver` overlays execute in **1 batched** render pass
//!     with zero ping-pong swaps (`Replace` never merges);
//! (e) an `Interactive` layer with `active == false` executes 0 passes;
//! (f) `uniform_bytes.len() > MAX_UNIFORM_BYTES` drops the write and
//!     increments `uniform_overruns`;
//! (g) reordering the layer stack creates zero pipelines;
//! (h) vertical orientation survives every `PassScale` and the `Background`
//!     blur chain (audit DEFECT 1: `fs_blur` must share `fs_main`'s
//!     `1.0 - uv.y` v-flip, or scaled filters come back mirrored);
//! (i) the spec §5.7 step 5 timing fallback: one reused `StageTimingRing`,
//!     empty on the GPU-timestamp path, one CPU wall-clock sample per frame
//!     on adapters without `TIMESTAMP_QUERY`.
//!
//! M4 Tier-1 additions (plan Task 5, spec §5.6B/§5.6C):
//!
//! (j) a Tier-1 `Filter` plugin samples `src_tex` + `mask_tex` + its dynamic
//!     uniform at Full/Half/Quarter; an over-`MAX_UNIFORM_BYTES` payload is
//!     counted and skipped (AM-27);
//! (k) a simulated `GpuDeviceLost` quarantines the filter plugin with NO
//!     `filter_builtin` fallback, and `unquarantine_shader` restores it;
//! (l) the OPEN-8 verifier accepts the live headless adapter's limits;
//! (m) a duplicate `plugin_id` is rejected before the cap on both kinds,
//!     including cross-kind collisions (interactive id == filter id).
//!
//! All tests run on `GpuContext::new_headless()`; no display, no capture
//! hardware, no model weights.

use std::time::Duration;

use greencam_core::{
    budget::MAX_UNIFORM_BYTES,
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, MatteEdge, OutputPreset, ParamValue,
        PassScale, PipelineConfig,
    },
    metrics::{StageHistogram, StageTimingRing},
    Capture, CaptureReq, FrameFormat, HostError, MockCapture,
};
use greencam_gpu::{
    compositor::{
        CompositorError, FilterPluginShaderDesc, InteractivePluginShaderDesc, LayerCompositor,
        LayerFrameInput, OverlayInstanceInput, PluginShaderDesc,
    },
    ingest::{create_camera_base_texture, GpuContext, IngestPipeline},
    limits::{GpuLimits, ShaderHealth},
    matte::MattePipeline,
    recovery::{RenderEngine, RenderError},
    texture::TextureManager,
    verify_uniform_limits,
};

/// P360 output: 640x360 keeps headless readback buffers small.
const W: u32 = 640;
const H: u32 = 360;
/// 256x256 R8Unorm matte mask, exactly `MattePipeline::MASK_BYTES`.
const MASK_SIZE: u32 = 256;

/// A trivial plugin shader for the `Interactive` tests: a fullscreen triangle
/// whose fragment outputs its 16-byte uniform verbatim. No loops, small const
/// array — passes the house WGSL lint (`lint.rs`, AM-21).
const PLUGIN_WGSL: &str = r#"
@group(0) @binding(0) var<uniform> tint: vec4<f32>;

const TRIANGLE_XY: array<vec2<f32>, 3> = array<vec2<f32>, 3>(
    vec2<f32>(0.0, 0.0),
    vec2<f32>(2.0, 0.0),
    vec2<f32>(0.0, 2.0),
);

struct VOut {
    @builtin(position) position: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VOut {
    var out: VOut;
    out.position = vec4<f32>(TRIANGLE_XY[index] * 2.0 - 1.0, 0.0, 1.0);
    return out;
}

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return tint;
}
"#;

fn headless() -> GpuContext {
    GpuContext::new_headless().expect("headless wgpu context")
}

/// `PLUGIN_WGSL` reads its uniform as `vec4<f32>`, so the magenta payload is
/// the IEEE-754 little-endian encoding of (255.0, 0.0, 255.0, 255.0) — raw
/// byte values would land as denormal floats and render black.
fn plugin_magenta_uniform() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    for (i, channel) in [255.0f32, 0.0, 255.0, 255.0].iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&channel.to_bits().to_le_bytes());
    }
    bytes
}

fn compositor<'m>(ctx: &GpuContext, matte: &'m MattePipeline) -> LayerCompositor<'m> {
    LayerCompositor::new(ctx, matte).expect("LayerCompositor::new")
}

fn config(layers: Vec<LayerInstance>) -> PipelineConfig {
    PipelineConfig {
        layers,
        output_preset: OutputPreset::P360,
        ..Default::default()
    }
}

fn layer(id: u64, kind: LayerKind) -> LayerInstance {
    LayerInstance {
        instance_id: id,
        plugin_id: String::new(),
        kind,
        enabled: true,
        scope: LayerScope::default(),
        opacity: 1.0,
        blend: BlendMode::default(),
        scale: PassScale::default(),
        requires: Vec::new(),
        params: Vec::new(),
    }
}

fn filter_layer(id: u64, scope: LayerScope, exposure: f32) -> LayerInstance {
    let mut f = layer(id, LayerKind::Filter);
    f.scope = scope;
    f.params = vec![("exposure".to_owned(), ParamValue::Slider(exposure))];
    f
}

fn overlay_layer(id: u64, blend: BlendMode) -> LayerInstance {
    let mut o = layer(id, LayerKind::Overlay);
    o.blend = blend;
    o
}

fn rt(id: u64) -> LayerFrameInput<'static> {
    LayerFrameInput {
        instance_id: id,
        active: true,
        uniform_bytes: &[],
        overlay: None,
        filter_asset: None,
    }
}

fn rt_overlay(id: u64, overlay: OverlayInstanceInput) -> LayerFrameInput<'static> {
    LayerFrameInput {
        instance_id: id,
        active: true,
        uniform_bytes: &[],
        overlay: Some(overlay),
        filter_asset: None,
    }
}

fn overlay_input(asset: u32) -> OverlayInstanceInput {
    OverlayInstanceInput {
        asset,
        array_slice: 0,
        // Full-screen quad, full-asset UVs, opaque.
        rect: [0.0, 0.0, 1.0, 1.0],
        uv_rect: [0.0, 0.0, 1.0, 1.0],
        opacity: 1.0,
    }
}

fn encoder(device: &wgpu::Device, label: &str) -> wgpu::CommandEncoder {
    device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) })
}

/// Fills `texture` (`COPY_DST`) with a per-pixel RGBA pattern.
fn fill_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    row_pixel: impl Fn(u32, u32) -> [u8; 4],
) {
    let size = texture.size();
    let (w, h) = (size.width, size.height);
    let stride = (w as usize * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
    let mut data = vec![0u8; stride * h as usize];
    for y in 0..h {
        for x in 0..w {
            let px = row_pixel(x, y);
            let o = y as usize * stride + x as usize * 4;
            data[o..o + 4].copy_from_slice(&px);
        }
    }
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-fill-staging"),
        size: data.len() as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    queue.write_buffer(&staging, 0, &data);
    let mut enc = encoder(device, "test-fill");
    enc.copy_buffer_to_texture(
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride as u32),
                rows_per_image: Some(h),
            },
        },
        texture.as_image_copy(),
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
}

/// Reads back one pixel of `texture` (whole-texture copy, 256-aligned stride).
fn pixel(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    x: u32,
    y: u32,
) -> [u8; 4] {
    let size = texture.size();
    let (w, h) = (size.width, size.height);
    let stride = (w as usize * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-pixel-readback"),
        size: (stride * h as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = encoder(device, "test-pixel");
    enc.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride as u32),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);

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
    let o = y as usize * stride + x as usize * 4;
    let px = [mapped[o], mapped[o + 1], mapped[o + 2], mapped[o + 3]];
    drop(mapped);
    readback.unmap();
    px
}

/// 256x256 mask: `left` for x < 128 (person region), 0 elsewhere.
fn half_mask(left: u8) -> [u8; (MASK_SIZE * MASK_SIZE) as usize] {
    let mut mask = [0u8; (MASK_SIZE * MASK_SIZE) as usize];
    for y in 0..MASK_SIZE as usize {
        for x in 0..(MASK_SIZE / 2) as usize {
            mask[y * MASK_SIZE as usize + x] = left;
        }
    }
    mask
}

/// One 64x64 `Rgba8UnormSrgb` premultiplied array texture. The view is an
/// explicit `D2Array` view (and the texture declares
/// `texture_binding_view_dimension: D2Array`) so single-layer PNGs share the
/// one `texture_2d_array` binding contract of `overlay_batch.wgsl`.
fn solid_asset(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    color: [u8; 4],
    layers: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test-overlay-asset"),
        size: wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2Array),
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let stride = (64usize * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
    let mut data = vec![0u8; stride * 64 * layers as usize];
    for l in 0..layers as usize {
        for y in 0..64usize {
            for x in 0..64usize {
                let o = l * stride * 64 + y * stride + x * 4;
                data[o..o + 4].copy_from_slice(&color);
            }
        }
    }
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-asset-staging"),
        size: data.len() as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    queue.write_buffer(&staging, 0, &data);
    let mut enc = encoder(device, "test-asset");
    enc.copy_buffer_to_texture(
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride as u32),
                rows_per_image: Some(64 * layers),
            },
        },
        texture.as_image_copy(),
        wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: layers,
        },
    );
    queue.submit([enc.finish()]);
    (texture, view)
}

// Exact IEC 61966-2-1 transforms — the same math `filter_builtin.wgsl` uses,
// so expected graded bytes are computed, not guessed.
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// One `filter_builtin` exposure op (`rgb *= 2^exposure`) on an sRGB byte.
fn graded_exposure_byte(v: u8, exposure: f32) -> u8 {
    let lin = srgb_to_linear(v as f32 / 255.0) * 2f32.powf(exposure);
    (linear_to_srgb(lin.clamp(0.0, 1.0)) * 255.0).round() as u8
}

fn assert_gray(actual: [u8; 4], expected: u8, tol: u8, what: &str) {
    for c in 0..3 {
        assert!(
            actual[c].abs_diff(expected) <= tol,
            "{what}: channel {c} of {actual:?} not within {tol} of {expected}"
        );
    }
    assert_eq!(actual[3], 255, "{what}: alpha must stay opaque");
}

fn assert_solid(actual: [u8; 4], expected: [u8; 4], tol: u8, what: &str) {
    for c in 0..4 {
        assert!(
            actual[c].abs_diff(expected[c]) <= tol,
            "{what}: channel {c} of {actual:?} not within {tol} of {expected:?}"
        );
    }
}

/// (a) Zero enabled layers → zero-pass passthrough; a capture aspect differing
/// from the output preset under passthrough still blits exactly once
/// (spec §5.7 step 1).
#[test]
fn a_zero_enabled_layers_take_zero_pass_passthrough() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    let mut comp = compositor(&ctx, &matte);

    let cam = create_camera_base_texture(ctx.device(), W, H);
    let cfg = config(Vec::new());
    comp.sync_pipelines(&cam, &cfg);

    let mut enc = encoder(ctx.device(), "test-a");
    let frame = comp.encode_frame(&mut enc, &cam, &cfg, &[]);
    assert!(frame.passthrough, "0 enabled layers must be passthrough");
    assert_eq!(frame.render_passes_executed, 0, "zero-pass passthrough");
    assert_eq!(frame.ping_pong_swaps, 0);
    assert!(
        std::ptr::eq(frame.texture, &cam),
        "passthrough returns camera_base itself"
    );

    // Capture aspect differs from the P360 preset (1280x720 → 640x360): the
    // passthrough path runs exactly one `blit_aspect` pass (spec §5.7 step 1).
    let cam_hd = create_camera_base_texture(ctx.device(), 1280, 720);
    comp.sync_pipelines(&cam_hd, &cfg);
    let mut enc = encoder(ctx.device(), "test-a-hd");
    let frame = comp.encode_frame(&mut enc, &cam_hd, &cfg, &[]);
    assert!(frame.passthrough);
    assert_eq!(
        frame.render_passes_executed, 1,
        "aspect-mismatch blit is one pass"
    );
    assert_eq!(comp.counters().passthrough_frames, 2);
}

/// (b) `Overlay` below `PersonCutout` renders behind the foreground mask;
/// above renders in front of it (AM-30 movable layer).
#[test]
fn b_overlay_below_vs_above_person_cutout() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    matte.upload_mask_r8(ctx.queue(), &half_mask(255));
    let mut comp = compositor(&ctx, &matte);

    // Camera: solid red. Overlay asset: solid green, full screen, opaque.
    let cam = create_camera_base_texture(ctx.device(), W, H);
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, _| [255, 0, 0, 255]);
    let (_asset_tex, asset_view) = solid_asset(ctx.device(), ctx.queue(), [0, 255, 0, 255], 1);
    let slot = comp.register_overlay_asset(&asset_view);
    let input = overlay_input(slot);

    let left = (160u32, 180u32); // mask = 255 → person region
    let right = (480, 180); // mask = 0 → background region

    // Overlay BELOW cutout: the cutout (alpha 1 in the mask region) replaces
    // the overlay with the camera there; outside the mask the overlay stays.
    let cfg = config(vec![
        layer(1, LayerKind::Overlay),
        layer(2, LayerKind::PersonCutout),
    ]);
    comp.sync_pipelines(&cam, &cfg);
    let mut enc = encoder(ctx.device(), "test-b-below");
    let frame = comp.encode_frame(&mut enc, &cam, &cfg, &[rt_overlay(1, input), rt(2)]);
    ctx.queue().submit([enc.finish()]);
    assert_eq!(
        frame.render_passes_executed, 3,
        "base blit + 1 overlay batch + cutout"
    );
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, left.0, left.1),
        [255, 0, 0, 255],
        8,
        "overlay below cutout: mask region shows the camera",
    );
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, right.0, right.1),
        [0, 255, 0, 255],
        8,
        "overlay below cutout: background region shows the overlay",
    );

    // Overlay ABOVE cutout: drawn last, it covers the cutout everywhere.
    let cfg = config(vec![
        layer(1, LayerKind::PersonCutout),
        layer(2, LayerKind::Overlay),
    ]);
    comp.sync_pipelines(&cam, &cfg);
    let mut enc = encoder(ctx.device(), "test-b-above");
    let frame = comp.encode_frame(&mut enc, &cam, &cfg, &[rt(1), rt_overlay(2, input)]);
    ctx.queue().submit([enc.finish()]);
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, left.0, left.1),
        [0, 255, 0, 255],
        8,
        "overlay above cutout: mask region shows the overlay",
    );
}

/// (c) `BackgroundOnly` / `ForegroundOnly` filters affect only scoped pixels
/// (mask semantics: person = left half; matte never ran would mean an all-zero
/// mask, so `BackgroundOnly` grades everything and `ForegroundOnly` nothing).
#[test]
fn c_scoped_filters_affect_only_their_pixels() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    matte.upload_mask_r8(ctx.queue(), &half_mask(255));
    let mut comp = compositor(&ctx, &matte);

    // Camera: gray 100 on the person (left) half, gray 32 on the background.
    let cam = create_camera_base_texture(ctx.device(), W, H);
    fill_texture(ctx.device(), ctx.queue(), &cam, |x, _| {
        if x < W / 2 {
            [100, 100, 100, 255]
        } else {
            [32, 32, 32, 255]
        }
    });

    // BackgroundOnly: weight = 1 - person → person (left) untouched,
    // background (right) graded by 2^1 in linear space.
    let cfg_bg = config(vec![
        layer(0, LayerKind::Background),
        filter_layer(1, LayerScope::BackgroundOnly, 1.0),
    ]);
    comp.sync_pipelines(&cam, &cfg_bg);
    let mut enc = encoder(ctx.device(), "test-c-bg");
    let frame_bg = comp.encode_frame(&mut enc, &cam, &cfg_bg, &[rt(0), rt(1)]);
    ctx.queue().submit([enc.finish()]);
    let bg_left = pixel(ctx.device(), ctx.queue(), frame_bg.texture, 160, 180);
    let bg_right = pixel(ctx.device(), ctx.queue(), frame_bg.texture, 480, 180);
    // `CompositorFrame` is Copy: the borrow of `comp` ends at the last field
    // use above, so `sync_pipelines` below may re-borrow mutably.

    // ForegroundOnly: weight = person → left graded, right untouched.
    let cfg_fg = config(vec![
        layer(0, LayerKind::Background),
        filter_layer(1, LayerScope::ForegroundOnly, 1.0),
    ]);
    comp.sync_pipelines(&cam, &cfg_fg);
    let mut enc = encoder(ctx.device(), "test-c-fg");
    let frame_fg = comp.encode_frame(&mut enc, &cam, &cfg_fg, &[rt(0), rt(1)]);
    ctx.queue().submit([enc.finish()]);
    let fg_left = pixel(ctx.device(), ctx.queue(), frame_fg.texture, 160, 180);
    let fg_right = pixel(ctx.device(), ctx.queue(), frame_fg.texture, 480, 180);

    let graded_32 = graded_exposure_byte(32, 1.0);
    let graded_100 = graded_exposure_byte(100, 1.0);
    assert!(
        graded_32 > 32 && graded_100 > 100,
        "exposure must lift both grays"
    );

    assert_gray(
        bg_left,
        100,
        4,
        "BackgroundOnly must not touch the person region",
    );
    assert_gray(
        bg_right,
        graded_32,
        4,
        "BackgroundOnly must grade the background region",
    );
    assert_gray(
        fg_left,
        graded_100,
        4,
        "ForegroundOnly must grade the person region",
    );
    assert_gray(
        fg_right,
        32,
        4,
        "ForegroundOnly must not touch the background region",
    );
}

/// (d) 4 consecutive `SrcOver` overlays → 1 batched pass, 0 ping-pong swaps;
/// `Replace` never merges; mixed blends split into one pass per contiguous run.
#[test]
fn d_consecutive_overlays_batch_into_one_pass() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    let mut comp = compositor(&ctx, &matte);

    let cam = create_camera_base_texture(ctx.device(), W, H);
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, _| [255, 0, 0, 255]);
    let (_asset_tex, asset_view) = solid_asset(ctx.device(), ctx.queue(), [0, 255, 0, 255], 1);
    let slot = comp.register_overlay_asset(&asset_view);
    let input = overlay_input(slot);

    // 4 consecutive SrcOver overlays: base blit + ONE batched overlay pass.
    let cfg = config(
        (0..4u64)
            .map(|i| overlay_layer(i + 1, BlendMode::SrcOver))
            .collect(),
    );
    let runtime: Vec<LayerFrameInput<'static>> =
        (0..4u64).map(|i| rt_overlay(i + 1, input)).collect();
    comp.sync_pipelines(&cam, &cfg);
    let mut enc = encoder(ctx.device(), "test-d-batch");
    let frame = comp.encode_frame(&mut enc, &cam, &cfg, &runtime);
    ctx.queue().submit([enc.finish()]);
    assert_eq!(
        frame.render_passes_executed, 2,
        "base blit + 1 batched overlay pass for 4 SrcOver overlays"
    );
    assert_eq!(
        frame.ping_pong_swaps, 0,
        "overlay batching must not swap ping-pong targets"
    );
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, 320, 180),
        [0, 255, 0, 255],
        8,
        "batched overlay must paint the asset",
    );

    // 4 consecutive Replace overlays: each runs as its own pass (1 + 4 = 5).
    let cfg_replace = config(
        (0..4u64)
            .map(|i| overlay_layer(i + 1, BlendMode::Replace))
            .collect(),
    );
    comp.sync_pipelines(&cam, &cfg_replace);
    let mut enc = encoder(ctx.device(), "test-d-replace");
    let frame = comp.encode_frame(&mut enc, &cam, &cfg_replace, &runtime);
    ctx.queue().submit([enc.finish()]);
    assert_eq!(
        frame.render_passes_executed, 5,
        "Replace overlays must never merge into a batch"
    );

    // Mixed runs [SrcOver, SrcOver, Additive] → 2 batches (1 + 2 = 3 passes).
    let cfg_mixed = config(vec![
        overlay_layer(1, BlendMode::SrcOver),
        overlay_layer(2, BlendMode::SrcOver),
        overlay_layer(3, BlendMode::Additive),
    ]);
    let runtime_mixed: Vec<LayerFrameInput<'static>> =
        (0..3u64).map(|i| rt_overlay(i + 1, input)).collect();
    comp.sync_pipelines(&cam, &cfg_mixed);
    let mut enc = encoder(ctx.device(), "test-d-mixed");
    let frame = comp.encode_frame(&mut enc, &cam, &cfg_mixed, &runtime_mixed);
    ctx.queue().submit([enc.finish()]);
    assert_eq!(
        frame.render_passes_executed, 3,
        "one batched pass per contiguous same-blend run"
    );
}

/// (e) `Interactive` layer with `active == false` executes 0 GPU passes
/// (AM-32); `active == true` runs its plugin pass and reads its uniform.
#[test]
fn e_inactive_interactive_layer_runs_zero_passes() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    let mut comp = compositor(&ctx, &matte);
    comp.register_plugin_shader(PluginShaderDesc {
        plugin_id: "test.magenta",
        wgsl: PLUGIN_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
    })
    .expect("register test plugin");

    let cam = create_camera_base_texture(ctx.device(), W, H);
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, _| [255, 0, 0, 255]);

    let mut interactive = layer(1, LayerKind::Interactive);
    interactive.plugin_id = "test.magenta".to_owned();
    let cfg = config(vec![layer(0, LayerKind::Background), interactive]);
    comp.sync_pipelines(&cam, &cfg);

    // active == false → the layer contributes 0 passes: only the base blit
    // runs, 0 ping-pong swaps, and the skip is counted (AM-32).
    let mut enc = encoder(ctx.device(), "test-e-inactive");
    let frame = comp.encode_frame(
        &mut enc,
        &cam,
        &cfg,
        &[
            rt(0),
            LayerFrameInput {
                instance_id: 1,
                active: false,
                uniform_bytes: &[255, 0, 255, 255],
                overlay: None,
                filter_asset: None,
            },
        ],
    );
    ctx.queue().submit([enc.finish()]);
    assert_eq!(
        frame.render_passes_executed, 1,
        "an inactive Interactive layer must contribute 0 passes (only the base blit runs)"
    );
    assert_eq!(frame.ping_pong_swaps, 0);
    assert_eq!(comp.counters().skipped_inactive_passes, 1);

    // active == true → base blit + plugin pass (1 swap), uniform colors it.
    let mut enc = encoder(ctx.device(), "test-e-active");
    let frame = comp.encode_frame(
        &mut enc,
        &cam,
        &cfg,
        &[
            rt(0),
            LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: &plugin_magenta_uniform(),
                overlay: None,
                filter_asset: None,
            },
        ],
    );
    ctx.queue().submit([enc.finish()]);
    assert_eq!(frame.render_passes_executed, 2);
    assert_eq!(frame.ping_pong_swaps, 1);
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, 320, 180),
        [255, 0, 255, 255],
        4,
        "active plugin pass must output its uniform",
    );
}

/// (f) `uniform_bytes.len() > MAX_UNIFORM_BYTES` drops the write and
/// increments `uniform_overruns` (AM-27); the exact limit is still accepted.
#[test]
fn f_oversized_uniform_drops_write_and_counts_overrun() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    let mut comp = compositor(&ctx, &matte);
    comp.register_plugin_shader(PluginShaderDesc {
        plugin_id: "test.magenta",
        wgsl: PLUGIN_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
    })
    .expect("register test plugin");

    let cam = create_camera_base_texture(ctx.device(), W, H);
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, _| [255, 0, 0, 255]);

    let mut interactive = layer(1, LayerKind::Interactive);
    interactive.plugin_id = "test.magenta".to_owned();
    let cfg = config(vec![layer(0, LayerKind::Background), interactive]);
    comp.sync_pipelines(&cam, &cfg);

    // Over the limit: write dropped, pass skipped, overrun counted.
    let oversized = vec![7u8; MAX_UNIFORM_BYTES + 1];
    let mut enc = encoder(ctx.device(), "test-f-over");
    let frame = comp.encode_frame(
        &mut enc,
        &cam,
        &cfg,
        &[
            rt(0),
            LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: &oversized,
                overlay: None,
                filter_asset: None,
            },
        ],
    );
    ctx.queue().submit([enc.finish()]);
    assert_eq!(
        frame.render_passes_executed, 1,
        "overrun layer must not render"
    );
    assert_eq!(comp.counters().uniform_overruns, 1);

    // Exactly at the limit: accepted (`>` not `>=`), pass runs, uniform lands.
    let mut at_limit = vec![0u8; MAX_UNIFORM_BYTES];
    at_limit[..16].copy_from_slice(&plugin_magenta_uniform());
    let mut enc = encoder(ctx.device(), "test-f-limit");
    let frame = comp.encode_frame(
        &mut enc,
        &cam,
        &cfg,
        &[
            rt(0),
            LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: &at_limit,
                overlay: None,
                filter_asset: None,
            },
        ],
    );
    ctx.queue().submit([enc.finish()]);
    assert_eq!(
        frame.render_passes_executed, 2,
        "at-limit uniform must render"
    );
    // Probe before reading counters: `frame` borrows `comp`, so the pixel
    // read ends that borrow and `comp.counters()` may follow.
    let observed = pixel(ctx.device(), ctx.queue(), frame.texture, 320, 180);
    assert_eq!(
        comp.counters().uniform_overruns,
        1,
        "the at-limit write is not an overrun"
    );
    assert_solid(
        observed,
        [255, 0, 255, 255],
        4,
        "at-limit plugin pass must output its uniform",
    );
}

/// (g) Reordering the layer stack creates zero pipelines: the frame-time
/// `PipelineCache` is keyed by shader state, not by list position (AM-30).
#[test]
fn g_layer_reordering_creates_zero_pipelines() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    matte.upload_mask_r8(ctx.queue(), &half_mask(255));
    let mut comp = compositor(&ctx, &matte);

    let cam = create_camera_base_texture(ctx.device(), W, H);
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, _| [255, 0, 0, 255]);
    let (_asset_tex, asset_view) = solid_asset(ctx.device(), ctx.queue(), [0, 255, 0, 255], 1);
    let slot = comp.register_overlay_asset(&asset_view);

    let ordered = config(vec![
        layer(1, LayerKind::Background),
        filter_layer(2, LayerScope::All, 0.5),
        overlay_layer(3, BlendMode::SrcOver),
        layer(4, LayerKind::PersonCutout),
    ]);
    comp.sync_pipelines(&cam, &ordered);
    let stats_1 = comp.cache_stats();
    let misses_1 = comp.counters().pipeline_cache_misses;
    assert!(stats_1.cache_misses > 0, "first sync must create pipelines");

    // Same layers, different order: every pipeline key already exists.
    let reordered = config(vec![
        overlay_layer(3, BlendMode::SrcOver),
        layer(4, LayerKind::PersonCutout),
        filter_layer(2, LayerScope::All, 0.5),
        layer(1, LayerKind::Background),
    ]);
    comp.sync_pipelines(&cam, &reordered);
    let stats_2 = comp.cache_stats();
    let misses_2 = comp.counters().pipeline_cache_misses;

    assert_eq!(
        stats_2.cache_misses, stats_1.cache_misses,
        "reordering must create zero pipelines"
    );
    assert_eq!(stats_2.occupancy, stats_1.occupancy);
    assert_eq!(misses_2, misses_1);
    assert!(
        stats_2.cache_hits > stats_1.cache_hits,
        "re-sync must hit the warm cache"
    );

    // The reordered stack still renders in free order: base blit + overlay
    // batch + filter + cutout = 4 passes, 2 swaps, and the overlay drawn
    // first is still visible outside the mask while the cutout wins inside.
    let mut enc = encoder(ctx.device(), "test-g-render");
    let frame = comp.encode_frame(
        &mut enc,
        &cam,
        &reordered,
        &[rt_overlay(3, overlay_input(slot)), rt(4), rt(2), rt(1)],
    );
    ctx.queue().submit([enc.finish()]);
    assert_eq!(frame.render_passes_executed, 4);
    assert_eq!(frame.ping_pong_swaps, 2);
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, 160, 180),
        [255, 0, 0, 255],
        8,
        "free order: cutout still wins inside the mask region",
    );
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, 480, 180),
        [0, 255, 0, 255],
        8,
        "free order: overlay drawn first still visible outside the mask",
    );
}

/// (h) Orientation regression (audit DEFECT 1): the v-flip convention must be
/// unified across every built-in pass. Camera: top half gray 64, bottom half
/// gray 160. A `Filter` at exposure 1.0 grades them to ~90 / ~218 at *every*
/// `PassScale` — Half/Quarter came back vertically mirrored before the fix
/// (`fs_blur` sampled identity uv while `fs_main` samples `1.0 - uv.y`, so the
/// scaled upsample left one net mirror). The `Background` blur chain
/// (radius 16) must preserve the raw grays: four row-preserving passes, not
/// four accidentally-cancelling mirrors.
#[test]
fn h_filter_scale_and_blur_chain_preserve_orientation() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    let mut comp = compositor(&ctx, &matte);

    let cam = create_camera_base_texture(ctx.device(), W, H);
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, y| {
        let gray = if y < H / 2 { 64 } else { 160 };
        [gray, gray, gray, 255]
    });

    let graded_64 = graded_exposure_byte(64, 1.0);
    let graded_160 = graded_exposure_byte(160, 1.0);
    assert!(
        graded_64 > 64 && graded_160 > 160,
        "exposure 1.0 must lift both grays (got {graded_64}/{graded_160})"
    );

    // Sample well inside each half so resampling taps never straddle the
    // 64/160 boundary at any scale.
    let (top_y, bottom_y) = (H / 4, 3 * H / 4);
    // Collect every mismatch so one red run shows all flipped scales.
    let mut failures: Vec<String> = Vec::new();

    for (scale, name) in [
        (PassScale::Full, "full"),
        (PassScale::Half, "half"),
        (PassScale::Quarter, "quarter"),
    ] {
        let mut filter = filter_layer(1, LayerScope::All, 1.0);
        filter.scale = scale;
        let cfg = config(vec![filter]);
        comp.sync_pipelines(&cam, &cfg);
        let mut enc = encoder(ctx.device(), "test-h-filter");
        let frame = comp.encode_frame(&mut enc, &cam, &cfg, &[rt(1)]);
        ctx.queue().submit([enc.finish()]);
        let top = pixel(ctx.device(), ctx.queue(), frame.texture, W / 2, top_y);
        let bottom = pixel(ctx.device(), ctx.queue(), frame.texture, W / 2, bottom_y);
        for (what, actual, expected) in [("top", top, graded_64), ("bottom", bottom, graded_160)] {
            for (channel, &value) in actual.iter().enumerate().take(3) {
                if value.abs_diff(expected) > 4 {
                    failures.push(format!(
                        "filter {name}: {what} channel {channel} is {value}, expected ~{expected}"
                    ));
                }
            }
            assert_eq!(
                actual[3], 255,
                "filter {name}: {what} alpha must stay opaque"
            );
        }
    }

    // Background blur radius 16: the quarter-res chain must keep orientation
    // (and the raw grays — a blur of a constant half-plane is that constant).
    let mut background = layer(0, LayerKind::Background);
    background.params = vec![("radius".to_owned(), ParamValue::Slider(16.0))];
    let cfg_blur = config(vec![background]);
    comp.sync_pipelines(&cam, &cfg_blur);
    let mut enc = encoder(ctx.device(), "test-h-blur");
    let frame = comp.encode_frame(&mut enc, &cam, &cfg_blur, &[rt(0)]);
    ctx.queue().submit([enc.finish()]);
    let top = pixel(ctx.device(), ctx.queue(), frame.texture, W / 2, top_y);
    let bottom = pixel(ctx.device(), ctx.queue(), frame.texture, W / 2, bottom_y);
    for (what, actual, expected) in [("top", top, 64u8), ("bottom", bottom, 160)] {
        for (channel, &value) in actual.iter().enumerate().take(3) {
            if value.abs_diff(expected) > 4 {
                failures.push(format!(
                    "background blur: {what} channel {channel} is {value}, expected ~{expected}"
                ));
            }
        }
        assert_eq!(
            actual[3], 255,
            "background blur: {what} alpha must stay opaque"
        );
    }

    assert!(
        failures.is_empty(),
        "orientation must survive every scale and the blur chain:\n{}",
        failures.join("\n")
    );
}

/// (i) spec §5.7 step 5 timing fallback: the compositor exposes **one reused**
/// `StageTimingRing` (same instance every frame, never per-frame). Adapters
/// with `TIMESTAMP_QUERY` keep the GPU query path and record nothing on the
/// CPU ring; adapters without it push exactly one CPU wall-clock sample per
/// encoded frame.
#[test]
fn i_timing_ring_is_reused_and_gated_on_timestamp_support() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    let mut comp = compositor(&ctx, &matte);

    let cam = create_camera_base_texture(ctx.device(), W, H);
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, _| [64, 64, 64, 255]);
    let cfg = config(vec![filter_layer(1, LayerScope::All, 1.0)]);
    comp.sync_pipelines(&cam, &cfg);

    // Address identity proves reuse without holding a borrow across frames
    // (the workspace forbids `unsafe`; the cast itself is safe).
    let ring_addr = comp.timing_ring() as *const StageTimingRing;
    let mut total = 0usize;
    for _ in 0..3 {
        let mut enc = encoder(ctx.device(), "test-i");
        // The frame handle is not needed here; dropping it ends the borrow.
        comp.encode_frame(&mut enc, &cam, &cfg, &[rt(1)]);
        ctx.queue().submit([enc.finish()]);
        assert_eq!(
            comp.timing_ring() as *const StageTimingRing,
            ring_addr,
            "the timing ring must be reused, never recreated per frame"
        );
        let mut hist = StageHistogram::new();
        total += comp.timing_ring().drain_into(&mut hist);
    }

    if ctx.supports_timestamp_queries() {
        eprintln!("timing branch: GPU timestamps supported (CPU ring must stay empty)");
        assert_eq!(
            total, 0,
            "the GPU timestamp path must not pollute the CPU ring"
        );
    } else {
        eprintln!("timing branch: CPU wall-clock fallback");
        assert_eq!(
            total, 3,
            "the CPU fallback must record one sample per frame"
        );
    }
}

// ---------------------------------------------------------------------------
// M4 Tier-1 filter plugins (plan Task 5, spec §5.6B/§5.6C)
// ---------------------------------------------------------------------------

const FILTER_PLUGIN_ID: &str = "test.tier1.filter";

/// A Tier-1 filter plugin (spec §5.6B): fullscreen triangle sampling `src_tex`
/// and `mask_tex` through the linear sampler; where the mask marks the person
/// region (r >= 0.5) it outputs the dynamic uniform `tint`, otherwise the source
/// pixel. Same `1.0 - uv.y` v-flip as `filter_builtin.wgsl` so the scaled
/// down/up pair stays row-preserving (DEFECT 1). No loops, small const array —
/// passes the house WGSL lint (`lint.rs`, AM-21). `cam_tex` is bound per the
/// layout contract but unused by this minimal proof shader.
const FILTER_PLUGIN_WGSL: &str = r#"
@group(0) @binding(0) var<uniform> tint: vec4<f32>;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var lin_sampler: sampler;

const TRIANGLE_XY: array<vec2<f32>, 3> = array<vec2<f32>, 3>(
    vec2<f32>(0.0, 0.0),
    vec2<f32>(2.0, 0.0),
    vec2<f32>(0.0, 2.0),
);

struct VOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VOut {
    let xy = TRIANGLE_XY[index];
    var out: VOut;
    out.position = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = xy;
    return out;
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
    let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    let src = textureSample(src_tex, lin_sampler, uv);
    let person = textureSample(mask_tex, lin_sampler, uv).r;
    return select(src, tint, person >= 0.5);
}
"#;

/// A `Filter` layer routed to the Tier-1 plugin (non-empty `plugin_id`).
fn tier1_filter_layer(id: u64, scale: PassScale) -> LayerInstance {
    let mut f = layer(id, LayerKind::Filter);
    f.plugin_id = FILTER_PLUGIN_ID.to_owned();
    f.scale = scale;
    f
}

fn tier1_input<'a>(id: u64, uniform: &'a [u8]) -> LayerFrameInput<'a> {
    LayerFrameInput {
        instance_id: id,
        active: true,
        uniform_bytes: uniform,
        overlay: None,
        filter_asset: None,
    }
}

/// (j) Full/Half/Quarter: the plugin pass replaces the mask region with its
/// dynamic uniform tint and keeps the source elsewhere; scaled passes run the
/// scratch down + `fs_blur` upsample pair (3 passes, 1 swap), Full runs one
/// full-res pass (2 passes, 1 swap).
#[test]
fn tier1_filter_plugin_samples_src_mask_uniform_at_every_scale() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    matte.upload_mask_r8(ctx.queue(), &half_mask(255));
    let mut comp = compositor(&ctx, &matte);
    comp.register_filter_plugin_shader(FilterPluginShaderDesc {
        plugin_id: FILTER_PLUGIN_ID,
        wgsl: FILTER_PLUGIN_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
        has_asset_binding: false,
    })
    .expect("register Tier-1 filter plugin");

    let cam = create_camera_base_texture(ctx.device(), W, H);
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, _| [255, 0, 0, 255]);

    let magenta = plugin_magenta_uniform();
    let person_px = (160u32, 180u32); // mask = 255 → tint region
    let bg_px = (480, 180); // mask = 0   → source region

    for scale in [PassScale::Full, PassScale::Half, PassScale::Quarter] {
        let mut cfg = config(vec![tier1_filter_layer(1, scale)]);
        // Band-None matte edge: the plugin binds the RAW mask view (populated
        // by `upload_mask_r8`). A Plugin-only stack with scope `All` never
        // triggers the demand-driven matte (`matte.apply`), so the feathered
        // view would stay unpopulated.
        cfg.matte_edge = MatteEdge {
            feather_px: 0,
            threshold: 0.5,
        };
        comp.sync_pipelines(&cam, &cfg);
        let mut enc = encoder(ctx.device(), "test-tier1-scale");
        let frame = comp.encode_frame(&mut enc, &cam, &cfg, &[tier1_input(1, &magenta)]);
        ctx.queue().submit([enc.finish()]);
        let expected = if scale == PassScale::Full { 2 } else { 3 };
        assert_eq!(
            frame.render_passes_executed, expected,
            "{scale:?}: base blit + {scale:?} plugin pass(es)"
        );
        assert_eq!(frame.ping_pong_swaps, 1, "{scale:?}: one full-frame swap");
        assert_solid(
            pixel(
                ctx.device(),
                ctx.queue(),
                frame.texture,
                person_px.0,
                person_px.1,
            ),
            [255, 0, 255, 255],
            2,
            "{scale:?}: mask region must render the uniform tint",
        );
        assert_solid(
            pixel(ctx.device(), ctx.queue(), frame.texture, bg_px.0, bg_px.1),
            [255, 0, 0, 255],
            2,
            "{scale:?}: outside the mask the source passes through",
        );
    }
}

/// (j) AM-27: a filter-plugin payload over `MAX_UNIFORM_BYTES` is counted and
/// the layer is skipped — base blit only, camera pixels untouched.
#[test]
fn tier1_filter_plugin_overuniform_payload_is_counted_and_skipped() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    let mut comp = compositor(&ctx, &matte);
    comp.register_filter_plugin_shader(FilterPluginShaderDesc {
        plugin_id: FILTER_PLUGIN_ID,
        wgsl: FILTER_PLUGIN_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
        has_asset_binding: false,
    })
    .expect("register Tier-1 filter plugin");

    let cam = create_camera_base_texture(ctx.device(), W, H);
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, _| [255, 0, 0, 255]);

    let cfg = config(vec![tier1_filter_layer(1, PassScale::Full)]);
    comp.sync_pipelines(&cam, &cfg);

    let oversized = [7u8; MAX_UNIFORM_BYTES + 1];
    let mut enc = encoder(ctx.device(), "test-tier1-overrun");
    let frame = comp.encode_frame(
        &mut enc,
        &cam,
        &cfg,
        &[LayerFrameInput {
            instance_id: 1,
            active: true,
            uniform_bytes: &oversized,
            overlay: None,
            filter_asset: None,
        }],
    );
    ctx.queue().submit([enc.finish()]);
    // Copy the frame's facts and probe its pixels first: `frame` holds the
    // mutable borrow of `comp` until its last use, so the counter probe comes
    // after (the same ordering the AM-32 test uses).
    let passes = frame.render_passes_executed;
    let swaps = frame.ping_pong_swaps;
    let px = pixel(ctx.device(), ctx.queue(), frame.texture, 320, 180);
    assert_eq!(
        passes, 1,
        "the overrunning plugin layer must be skipped (base blit only)"
    );
    assert_eq!(swaps, 0);
    assert_eq!(
        comp.counters().uniform_overruns,
        1,
        "an over-ceiling payload must increment uniform_overruns (AM-27)"
    );
    assert_solid(
        px,
        [255, 0, 0, 255],
        2,
        "a skipped plugin layer must leave camera pixels untouched",
    );
}

/// Builds a `RenderEngine` over a 640x360 `MockCapture` — the same harness as
/// the device-lost quarantine gate, reused for the Tier-1 quarantine clause.
fn build_engine() -> (RenderEngine, MockCapture) {
    let ctx = headless();
    let mut capture = MockCapture::fixed();
    let layout = capture
        .open(CaptureReq {
            device_id: None,
            width: W,
            height: H,
            fps: 60,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        })
        .expect("MockCapture::open");
    let ingest = IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len())
        .expect("IngestPipeline::new");
    let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let engine = RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new");
    (engine, capture)
}

/// Feeds one capture frame through the engine's (possibly rebuilt) ingest ring.
fn feed(engine: &mut RenderEngine, capture: &mut MockCapture) {
    let mut writer = engine.ingest_mut().writer();
    for _ in 0..1000 {
        if writer
            .fill_from_capture(capture)
            .expect("fill_from_capture")
            .is_some()
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no writable ingest slot (ring stall)");
}

/// (k) A simulated `GpuDeviceLost` quarantines the referenced Tier-1 filter
/// plugin; the layer is then skipped with NO `filter_builtin` fallback (the
/// layer declares a strong exposure param that a silent fallback would grade),
/// and an explicit `unquarantine_shader` restores it.
#[test]
fn tier1_filter_plugin_quarantines_on_device_lost_without_builtin_fallback() {
    let (mut engine, mut capture) = build_engine();
    engine.upload_matte_mask(&half_mask(255));
    engine
        .register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: FILTER_PLUGIN_ID,
            wgsl: FILTER_PLUGIN_WGSL,
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            has_asset_binding: false,
        })
        .expect("register Tier-1 filter plugin");
    feed(&mut engine, &mut capture);

    let magenta = plugin_magenta_uniform();
    let mut f = tier1_filter_layer(1, PassScale::Full);
    // Strong built-in params: a silent `filter_builtin` fallback would visibly
    // grade the frame, so the post-recovery skip assertions below are sharp.
    f.params = vec![("exposure".to_owned(), ParamValue::Slider(2.0))];
    let mut cfg = config(vec![f]);
    // Band-None matte edge: the plugin binds the RAW mask view (populated by
    // `upload_matte_mask`); a Plugin-only stack never triggers the
    // demand-driven matte, so the feathered view would stay unpopulated.
    cfg.matte_edge = MatteEdge {
        feather_px: 0,
        threshold: 0.5,
    };
    let inputs = [tier1_input(1, &magenta)];

    // Pre-loss: blit + plugin pass; the mask region renders the tint.
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    {
        let frame = engine.render_frame(&cfg, &inputs).expect("pre-loss frame");
        assert_eq!(
            frame.render_passes_executed, 2,
            "pre-loss: blit + plugin pass"
        );
        assert_eq!(frame.ping_pong_swaps, 1);
        assert_solid(
            pixel(&device, &queue, frame.texture, 160, 180),
            [255, 0, 255, 255],
            2,
            "pre-loss plugin paints the mask region",
        );
    }

    // (a) Simulate device loss; recovery quarantines the referenced plugin.
    engine.ctx().simulate_device_lost();
    let err = engine.render_frame(&cfg, &inputs).unwrap_err();
    assert!(
        matches!(err, RenderError::DeviceLost(HostError::GpuDeviceLost)),
        "expected DeviceLost(GpuDeviceLost), got {err:?}"
    );
    assert_eq!(
        engine.shader_health(FILTER_PLUGIN_ID),
        ShaderHealth::Quarantined,
        "Tier-1 filter plugin must quarantine on device loss"
    );
    assert_eq!(engine.counters().device_lost_count, 1);
    assert_eq!(engine.counters().quarantined_shader_count, 1);

    // Pixel probes after recovery target the REBUILT device.
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    engine.upload_matte_mask(&half_mask(255));
    feed(&mut engine, &mut capture);

    // (b) The plugin stays out (quarantined, not re-registered): the layer is
    // skipped entirely — passes stay at the base blit and the raw capture shows
    // through, proving there is no `filter_builtin` fallback.
    {
        let frame = engine
            .render_frame(&cfg, &inputs)
            .expect("post-recovery frame renders built-ins");
        assert_eq!(
            frame.render_passes_executed, 1,
            "a quarantined filter plugin must skip the layer, never fall back to filter_builtin"
        );
        assert_eq!(frame.ping_pong_swaps, 0);
        let px = pixel(&device, &queue, frame.texture, 160, 180);
        assert!(
            px[0].abs_diff(255) > 2 || px[2].abs_diff(255) > 2,
            "quarantined plugin must NOT paint magenta, got {px:?}"
        );
    }

    // (c) Explicit un-quarantine re-enables the filter plugin (kind-aware path).
    engine
        .unquarantine_shader(FILTER_PLUGIN_ID)
        .expect("unquarantine_shader");
    assert_eq!(
        engine.shader_health(FILTER_PLUGIN_ID),
        ShaderHealth::Active,
        "unquarantine re-enables the shader"
    );
    {
        let frame = engine
            .render_frame(&cfg, &inputs)
            .expect("post-unquarantine frame renders");
        assert_eq!(
            frame.render_passes_executed, 2,
            "blit + restored plugin pass"
        );
        assert_solid(
            pixel(&device, &queue, frame.texture, 160, 180),
            [255, 0, 255, 255],
            2,
            "un-quarantined filter plugin paints the mask region again",
        );
    }
    assert_eq!(
        engine.counters().device_lost_count,
        1,
        "recovery must not double-count"
    );
}

/// (l) OPEN-8 (spec §5.6C): the verifier accepts the live headless adapter's
/// limits with the frozen ceilings and derived ring/ceiling sizes.
#[test]
fn open8_verifier_accepts_the_live_headless_adapter() {
    let ctx = headless();
    let report = verify_uniform_limits(&ctx.device().limits(), &GpuLimits::default())
        .expect("live adapter must back the frozen uniform ceilings");
    assert_eq!(report.max_uniform_bytes, MAX_UNIFORM_BYTES);
    assert_eq!(report.max_plugin_shaders, 8);
    assert_eq!(report.max_layers, 32);
    assert_eq!(report.per_plugin_ring_bytes, 32 * 65_536);
    assert_eq!(report.active_uniform_ceiling_bytes, 8 * 65_536);
    assert!(report.device_max_uniform_binding_size >= MAX_UNIFORM_BYTES as u64);
    assert!(report.device_min_uniform_offset_align.is_power_of_two());
}

/// Asserts a registration result is the duplicate-id contract rejection.
fn assert_duplicate_rejection(result: Result<(), CompositorError>) {
    match result {
        Ok(()) => panic!("expected duplicate plugin_id rejection"),
        Err(CompositorError::ShaderRejected(msg)) => assert_eq!(
            msg, "duplicate plugin_id",
            "duplicate registration must report the duplicate id"
        ),
        Err(other) => panic!("expected ShaderRejected, got: {other:?}"),
    }
}

/// (m) A duplicate `plugin_id` is rejected before the cap on BOTH kinds: a
/// second interactive registration under a live id, a cross-kind collision
/// (interactive id == filter id) in both directions, and a filter re-register
/// of a live interactive id. Lookup dispatch must never see two entries under
/// one id.
#[test]
fn m_duplicate_plugin_ids_rejected_before_cap_on_both_kinds() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    let mut comp = compositor(&ctx, &matte);
    comp.register_filter_plugin_shader(FilterPluginShaderDesc {
        plugin_id: FILTER_PLUGIN_ID,
        wgsl: FILTER_PLUGIN_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
        has_asset_binding: false,
    })
    .expect("register Tier-1 filter plugin");

    // Cross-kind collision: the interactive registration must see the filter
    // entry and reject the duplicate id (the scan runs before the cap check).
    assert_duplicate_rejection(comp.register_plugin_shader(PluginShaderDesc {
        plugin_id: FILTER_PLUGIN_ID,
        wgsl: PLUGIN_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
    }));

    // Same-kind duplicate: re-registering a live interactive id is rejected.
    comp.register_plugin_shader(PluginShaderDesc {
        plugin_id: "test.magenta",
        wgsl: PLUGIN_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
    })
    .expect("first interactive registration");
    assert_duplicate_rejection(comp.register_plugin_shader(PluginShaderDesc {
        plugin_id: "test.magenta",
        wgsl: PLUGIN_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
    }));

    // The filter path's own scan rejects a filter id colliding with the now
    // live interactive id.
    assert_duplicate_rejection(comp.register_filter_plugin_shader(FilterPluginShaderDesc {
        plugin_id: "test.magenta",
        wgsl: FILTER_PLUGIN_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
        has_asset_binding: false,
    }));
}

// ---------------------------------------------------------------------------
// M7 Tier-2 interactive blend plugins (spec §6.4, plan Task 5)
// ---------------------------------------------------------------------------

const INTERACTIVE_BLEND_WGSL: &str = r#"
@group(0) @binding(0) var<uniform> tint: vec4<f32>;
@group(0) @binding(1) var cam_tex: texture_2d<f32>;
@group(0) @binding(2) var mask_tex: texture_2d<f32>;
@group(0) @binding(3) var lin_sampler: sampler;

const TRIANGLE_XY: array<vec2<f32>, 3> = array<vec2<f32>, 3>(
    vec2<f32>(0.0, 0.0),
    vec2<f32>(2.0, 0.0),
    vec2<f32>(0.0, 2.0),
);

struct VOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VOut {
    let xy = TRIANGLE_XY[index];
    var out: VOut;
    out.position = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = xy;
    return out;
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
    let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    let m = textureSample(mask_tex, lin_sampler, uv).r;
    return tint * m;
}
"#;

fn vec4_uniform(values: [f32; 4]) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    for (i, v) in values.iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_bits().to_le_bytes());
    }
    bytes
}

fn linear_byte(v: f32) -> u8 {
    (linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as u8
}

/// (n) M7 §6.4: `Additive` and `SrcOver` interactive shaders render in place on
/// `targets[*current].srgb_view` with 0 ping-pong swaps, sample `mask_tex`
/// without hazard, dispatch on baked `entry.blend` (ignoring mutable
/// `layer.blend`), and skip cleanly when inactive or when `uniform_bytes` is
/// empty or not 4-byte aligned. `Replace` interactive shaders swap once.
#[test]
fn n_interactive_blend_in_place_zero_swaps_and_baked_dispatch() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    matte.upload_mask_r8(ctx.queue(), &half_mask(255));
    let mut comp = compositor(&ctx, &matte);

    comp.register_interactive_plugin_shader(InteractivePluginShaderDesc {
        plugin_id: "test.interactive.add",
        wgsl: INTERACTIVE_BLEND_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
        blend: BlendMode::Additive,
    })
    .expect("register additive interactive plugin");
    comp.register_interactive_plugin_shader(InteractivePluginShaderDesc {
        plugin_id: "test.interactive.over",
        wgsl: INTERACTIVE_BLEND_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
        blend: BlendMode::SrcOver,
    })
    .expect("register src_over interactive plugin");
    comp.register_interactive_plugin_shader(InteractivePluginShaderDesc {
        plugin_id: "test.interactive.replace",
        wgsl: FILTER_PLUGIN_WGSL,
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
        blend: BlendMode::Replace,
    })
    .expect("register replace interactive plugin");

    let cam = create_camera_base_texture(ctx.device(), W, H);
    let green_half = vec4_uniform([0.0, 0.5, 0.0, 0.5]);
    let expected_half_srgb = linear_byte(0.5);

    // Additive: deliberately set mutable layer.blend = Replace to prove dispatch
    // uses the registered baked BlendMode::Additive (0 swaps).
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, _| [128, 0, 0, 255]);
    let mut add_layer = layer(1, LayerKind::Interactive);
    add_layer.plugin_id = "test.interactive.add".to_owned();
    add_layer.blend = BlendMode::Replace;
    let mut cfg_add = config(vec![add_layer]);
    cfg_add.matte_edge = MatteEdge {
        feather_px: 0,
        threshold: 0.5,
    };
    comp.sync_pipelines(&cam, &cfg_add);

    // Inactive skip: 1 pass (base blit only), skipped_inactive_passes == 1.
    let mut enc = encoder(ctx.device(), "test-n-inactive");
    let frame = comp.encode_frame(
        &mut enc,
        &cam,
        &cfg_add,
        &[LayerFrameInput {
            instance_id: 1,
            active: false,
            uniform_bytes: &green_half,
            overlay: None,
            filter_asset: None,
        }],
    );
    ctx.queue().submit([enc.finish()]);
    assert_eq!(frame.render_passes_executed, 1);
    assert_eq!(frame.ping_pong_swaps, 0);
    assert_eq!(comp.counters().skipped_inactive_passes, 1);

    // Empty and non-multiple-of-4 uniform payloads skip cleanly.
    for bad in [&[][..], &[1u8, 2, 3][..]] {
        let mut enc = encoder(ctx.device(), "test-n-bad-uniform");
        let frame = comp.encode_frame(
            &mut enc,
            &cam,
            &cfg_add,
            &[LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: bad,
                overlay: None,
                filter_asset: None,
            }],
        );
        ctx.queue().submit([enc.finish()]);
        assert_eq!(frame.render_passes_executed, 1);
        assert_eq!(frame.ping_pong_swaps, 0);
    }

    // Active Additive: 2 passes, 0 swaps, left half adds green, right untouched.
    let mut enc = encoder(ctx.device(), "test-n-add");
    let frame = comp.encode_frame(&mut enc, &cam, &cfg_add, &[tier1_input(1, &green_half)]);
    ctx.queue().submit([enc.finish()]);
    assert_eq!(frame.render_passes_executed, 2);
    assert_eq!(frame.ping_pong_swaps, 0);
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, 160, 180),
        [128, expected_half_srgb, 0, 255],
        3,
        "Additive mask half adds green and preserves red + alpha",
    );
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, 480, 180),
        [128, 0, 0, 255],
        2,
        "Additive outside mask leaves camera untouched",
    );

    // Active SrcOver (premultiplied): deliberately set mutable layer.blend =
    // Replace; baked SrcOver blends in place with 0 swaps.
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, _| [255, 0, 0, 255]);
    let mut over_layer = layer(2, LayerKind::Interactive);
    over_layer.plugin_id = "test.interactive.over".to_owned();
    over_layer.blend = BlendMode::Replace;
    let mut cfg_over = config(vec![over_layer]);
    cfg_over.matte_edge = MatteEdge {
        feather_px: 0,
        threshold: 0.5,
    };
    comp.sync_pipelines(&cam, &cfg_over);
    let mut enc = encoder(ctx.device(), "test-n-over");
    let frame = comp.encode_frame(&mut enc, &cam, &cfg_over, &[tier1_input(2, &green_half)]);
    ctx.queue().submit([enc.finish()]);
    assert_eq!(frame.render_passes_executed, 2);
    assert_eq!(frame.ping_pong_swaps, 0);
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, 160, 180),
        [expected_half_srgb, expected_half_srgb, 0, 255],
        3,
        "SrcOver mask half premultiplied-blends green over red in linear space",
    );
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, 480, 180),
        [255, 0, 0, 255],
        2,
        "SrcOver outside mask leaves camera untouched",
    );

    // Active Replace: deliberately set mutable layer.blend = Additive; baked
    // Replace reuses filter_plugin_bgl and swaps once.
    let magenta = plugin_magenta_uniform();
    let mut rep_layer = layer(3, LayerKind::Interactive);
    rep_layer.plugin_id = "test.interactive.replace".to_owned();
    rep_layer.blend = BlendMode::Additive;
    let mut cfg_rep = config(vec![rep_layer]);
    cfg_rep.matte_edge = MatteEdge {
        feather_px: 0,
        threshold: 0.5,
    };
    comp.sync_pipelines(&cam, &cfg_rep);
    let mut enc = encoder(ctx.device(), "test-n-replace");
    let frame = comp.encode_frame(&mut enc, &cam, &cfg_rep, &[tier1_input(3, &magenta)]);
    ctx.queue().submit([enc.finish()]);
    assert_eq!(frame.render_passes_executed, 2);
    assert_eq!(frame.ping_pong_swaps, 1);
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, 160, 180),
        [255, 0, 255, 255],
        2,
        "Replace mask half writes magenta",
    );
    assert_solid(
        pixel(ctx.device(), ctx.queue(), frame.texture, 480, 180),
        [255, 0, 0, 255],
        2,
        "Replace outside mask keeps source",
    );
}

/// (o) M7 §6.4: `RenderEngine::register_interactive_plugin_shader` sets
/// `need_sync = true`, so a plugin registered after the initial sync renders
/// immediately without an unrelated `PipelineConfig` mutation.
#[test]
fn o_register_interactive_plugin_sets_need_sync_without_config_mutation() {
    let (mut engine, mut capture) = build_engine();
    engine.upload_matte_mask(&half_mask(255));
    feed(&mut engine, &mut capture);

    let mut interactive = layer(1, LayerKind::Interactive);
    interactive.plugin_id = "test.interactive.sync".to_owned();
    let mut cfg = config(vec![interactive]);
    cfg.matte_edge = MatteEdge {
        feather_px: 0,
        threshold: 0.5,
    };
    let green_half = vec4_uniform([0.0, 0.5, 0.0, 0.5]);
    let inputs = [tier1_input(1, &green_half)];

    // Initial render before registration populates structure_key and clears
    // need_sync (only the base blit runs).
    {
        let frame = engine
            .render_frame(&cfg, &inputs)
            .expect("pre-register frame");
        assert_eq!(frame.render_passes_executed, 1);
        assert_eq!(frame.ping_pong_swaps, 0);
    }

    // Register without mutating `cfg`.
    engine
        .register_interactive_plugin_shader(InteractivePluginShaderDesc {
            plugin_id: "test.interactive.sync",
            wgsl: INTERACTIVE_BLEND_WGSL,
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            blend: BlendMode::Additive,
        })
        .expect("register interactive plugin");

    // Same `cfg`: must sync automatically, build interactive_blend_bg, and run
    // the in-place pass with 0 swaps.
    {
        let frame = engine
            .render_frame(&cfg, &inputs)
            .expect("post-register frame");
        assert_eq!(frame.render_passes_executed, 2);
        assert_eq!(frame.ping_pong_swaps, 0);
    }
}

#[test]
fn p_person_cutout_smoothstep_gate_suppresses_low_bleed_and_preserves_passthrough() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    let mut comp = compositor(&ctx, &matte);

    // Camera: white (linear 1.0). Background: solid black via opaque overlay below cutout.
    let cam = create_camera_base_texture(ctx.device(), W, H);
    fill_texture(ctx.device(), ctx.queue(), &cam, |_, _| [255, 255, 255, 255]);
    let (_bg_tex, bg_view) = solid_asset(ctx.device(), ctx.queue(), [0, 0, 0, 255], 1);
    let slot = comp.register_overlay_asset(&bg_view);
    let input = overlay_input(slot);

    let cases = [
        // (mask_u8, threshold, expected_linear_alpha)
        // m=153/255=0.60, threshold=0.5 -> u=0.20 -> smoothstep=0.104 (linear would be 0.200)
        (153u8, 0.5f32, 0.104f32),
        // m=230/255≈0.902, threshold=0.5 -> u=0.804 -> smoothstep≈0.900 (linear would be 0.804)
        (230u8, 0.5f32, 0.900f32),
        // threshold=0.0 passes raw alpha through linearly: 128/255≈0.502
        (128u8, 0.0f32, 128.0 / 255.0),
    ];

    for (mask_val, threshold, expected_lin) in cases {
        matte.upload_mask_r8(
            ctx.queue(),
            &vec![mask_val; (MASK_SIZE * MASK_SIZE) as usize],
        );
        let mut cfg = config(vec![
            layer(1, LayerKind::Overlay),
            layer(2, LayerKind::PersonCutout),
        ]);
        cfg.matte_edge = MatteEdge {
            feather_px: 0,
            threshold,
        };
        comp.sync_pipelines(&cam, &cfg);
        let mut enc = encoder(ctx.device(), "test-smoothstep-gate");
        let frame = comp.encode_frame(&mut enc, &cam, &cfg, &[rt_overlay(1, input), rt(2)]);
        ctx.queue().submit([enc.finish()]);
        let px = pixel(ctx.device(), ctx.queue(), frame.texture, W / 2, H / 2);
        let expected_srgb = (linear_to_srgb_channel(expected_lin) * 255.0).round() as i32;
        let diff = (px[0] as i32 - expected_srgb).abs();
        assert!(
            diff <= 3,
            "mask={mask_val} threshold={threshold}: got srgb {} expected ~{expected_srgb} (lin {expected_lin:.3})",
            px[0]
        );
    }
}

fn linear_to_srgb_channel(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        c.max(0.0).powf(1.0 / 2.4) * 1.055 - 0.055
    }
}
