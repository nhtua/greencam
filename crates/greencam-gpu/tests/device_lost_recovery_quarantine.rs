//! Task 9 integration gate (plan §4 Task 9, spec §5.8, AM-29, CH-8): the
//! single-submitter `RenderEngine` must run the exact seven-step TDR
//! device-lost recovery with third-party shader quarantine on a headless
//! **simulated** `GpuDeviceLost`, proving every acceptance clause below with
//! real GPU pixels:
//!
//! (a) `simulate_device_lost()` while a built-in layer and a third-party
//!     plugin shader are active → `render_frame` returns
//!     `Err(RenderError::DeviceLost(HostError::GpuDeviceLost))`;
//! (b) the third-party shader transitions to `ShaderHealth::Quarantined` and
//!     stays skipped on subsequent frames until an explicit
//!     `unquarantine_shader()` call (built-ins never quarantine);
//! (c) built-in layers continue rendering cleanly and the PNG/GIF overlay
//!     assets are re-decoded from disk onto the rebuilt device;
//! (d) `counters.device_lost_count == 1` and
//!     `counters.quarantined_shader_count == 1`;
//! (e) zero panics across the whole recovery sequence.
//!
//! All tests run on `GpuContext::new_headless()`; no display, no capture
//! hardware, no model weights. The `#[ignore]` hardware variant documents the
//! real AMDGPU TDR trigger.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use greencam_core::{
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, MatteEdge, OutputPreset, PassScale,
        PipelineConfig,
    },
    Capture, CaptureReq, FrameFormat, HostError, MockCapture,
};
use greencam_gpu::{
    compositor::{
        InteractivePluginShaderDesc, LayerFrameInput, OverlayInstanceInput, PluginShaderDesc,
    },
    ingest::{GpuContext, IngestPipeline},
    limits::{GpuLimits, ShaderHealth},
    matte::MASK_SIZE,
    recovery::{RenderEngine, RenderError},
    texture::{AssetSource, TextureHandle, TextureManager},
};

/// P360 output: 640x360 keeps headless readback buffers small and matches the
/// capture dimensions 1:1 (no aspect scaling in the probe path).
const W: u32 = 640;
const H: u32 = 360;

/// A trivial plugin shader: fullscreen triangle whose fragment outputs its
/// 16-byte uniform verbatim. No loops, small const array — passes the house
/// WGSL lint (`lint.rs`, AM-21).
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

const PLUGIN_ID: &str = "quarantine-test-plugin";

fn headless() -> GpuContext {
    GpuContext::new_headless().expect("headless wgpu context")
}

/// `PLUGIN_WGSL` reads its uniform as `vec4<f32>`; the magenta payload is the
/// IEEE-754 little-endian encoding of (255.0, 0.0, 255.0, 255.0) — raw byte
/// values would land as denormal floats and render black. Written to an
/// `Rgba8Unorm` target they clamp to (1, 0, 1, 1) → bytes (255, 0, 255, 255).
fn plugin_magenta_uniform() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    for (i, channel) in [255.0f32, 0.0, 255.0, 255.0].iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&channel.to_bits().to_le_bytes());
    }
    bytes
}

const MAGENTA: [u8; 4] = [255, 0, 255, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

fn assert_solid(actual: [u8; 4], expected: [u8; 4], tol: u8, what: &str) {
    for c in 0..4 {
        assert!(
            actual[c].abs_diff(expected[c]) <= tol,
            "{what}: channel {c} of {actual:?} not within {tol} of {expected:?}"
        );
    }
}

fn assert_not_solid(actual: [u8; 4], forbidden: [u8; 4], tol: u8, what: &str) {
    let all_match = (0..4).all(|c| actual[c].abs_diff(forbidden[c]) <= tol);
    assert!(
        !all_match,
        "{what}: pixel {actual:?} should NOT be {forbidden:?} (within {tol})"
    );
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
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("test-pixel"),
    });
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

    let ready = Arc::new(AtomicBool::new(false));
    let ready_cb = Arc::clone(&ready);
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |res| {
            ready_cb.store(true, Ordering::Release);
            let _ = tx.send(res);
        });
    while !ready.load(Ordering::Acquire) {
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

/// 256x256 mask: left half = 255 (person/foreground region), 0 elsewhere.
fn half_mask(left: u8) -> [u8; (MASK_SIZE * MASK_SIZE) as usize] {
    let mut mask = [0u8; (MASK_SIZE * MASK_SIZE) as usize];
    for y in 0..MASK_SIZE as usize {
        for x in 0..(MASK_SIZE / 2) as usize {
            mask[y * MASK_SIZE as usize + x] = left;
        }
    }
    mask
}

/// Encodes straight-alpha RGBA pixels as PNG bytes via the `image` crate.
fn png_bytes(width: u32, height: u32, pixels: &[[u8; 4]]) -> Vec<u8> {
    use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
    let flat: Vec<u8> = pixels.iter().flat_map(|p| p.iter().copied()).collect();
    let mut buf = Vec::new();
    PngEncoder::new(&mut buf)
        .write_image(&flat, width, height, ExtendedColorType::Rgba8)
        .expect("png encode");
    buf
}

/// Solid-color 64x64 PNG fixture.
fn solid_png(color: [u8; 4]) -> Vec<u8> {
    let pixels = vec![color; 64 * 64];
    png_bytes(64, 64, &pixels)
}

/// One fully-opaque GIF frame of a single color.
fn rgba_frame(width: u16, height: u16, color: [u8; 4]) -> gif::Frame<'static> {
    let mut pixels = vec![0u8; usize::from(width) * usize::from(height) * 4];
    for chunk in pixels.as_chunks_mut::<4>().0 {
        chunk.copy_from_slice(&color);
    }
    let mut frame = gif::Frame::from_rgba(width, height, &mut pixels);
    frame.delay = 2; // 20 ms
    frame.dispose = gif::DisposalMethod::Any;
    frame.left = 0;
    frame.top = 0;
    frame
}

/// Two-frame solid-color GIF fixture.
fn solid_gif(color: [u8; 4]) -> Vec<u8> {
    let frames = [rgba_frame(64, 64, color), rgba_frame(64, 64, color)];
    let mut buf = Vec::new();
    {
        let mut encoder = gif::Encoder::new(&mut buf, 64, 64, &[]).expect("gif encoder");
        for frame in &frames {
            encoder.write_frame(frame).expect("gif frame write");
        }
    }
    buf
}

fn layer(id: u64, kind: LayerKind, plugin_id: &str) -> LayerInstance {
    LayerInstance {
        instance_id: id,
        plugin_id: plugin_id.to_owned(),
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

fn overlay_layer(id: u64) -> LayerInstance {
    let mut o = layer(id, LayerKind::Overlay, "");
    o.blend = BlendMode::SrcOver;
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

fn rt_overlay(id: u64, asset: u32) -> LayerFrameInput<'static> {
    LayerFrameInput {
        instance_id: id,
        active: true,
        uniform_bytes: &[],
        overlay: Some(OverlayInstanceInput {
            asset,
            array_slice: 0,
            rect: [0.0, 0.0, 1.0, 1.0],
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            opacity: 1.0,
        }),
        filter_asset: None,
    }
}

fn rt_plugin<'a>(id: u64, uniform: &'a [u8]) -> LayerFrameInput<'a> {
    LayerFrameInput {
        instance_id: id,
        active: true,
        uniform_bytes: uniform,
        overlay: None,
        filter_asset: None,
    }
}

fn config(layers: Vec<LayerInstance>) -> PipelineConfig {
    PipelineConfig {
        layers,
        output_preset: OutputPreset::P360,
        ..Default::default()
    }
}

/// Builds a `RenderEngine` over a 640x360 `MockCapture` with default limits.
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

/// Polls the asset worker until `handle`'s slot is Ready again, returning the
/// current (possibly regenerated) handle. Bounded: panics with a clear message
/// after ~10 s (a decode stall is a real failure, not a hang).
fn wait_asset_ready(engine: &mut RenderEngine, handle: &TextureHandle) -> TextureHandle {
    for _ in 0..2000 {
        engine.textures_mut().poll_decoded().expect("poll_decoded");
        if let Some(current) = engine.textures().current_handle(handle.index) {
            return current;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!(
        "asset slot {} never became Ready (decode stall)",
        handle.index
    );
}

/// The full seven-step recovery flow, parameterized over the GPU context so the
/// headless-simulated and hardware-`#[ignore]` variants share one body.
fn run_seven_step_recovery() {
    let (mut engine, mut capture) = build_engine();
    // Clone device/queue handles once: pixel probes must not borrow the engine
    // while a returned `CompositorFrame` holds its frame borrow.
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();

    // Matte mask for the built-in PersonCutout layer (re-uploaded post-recovery).
    let mask = half_mask(255);
    engine.upload_matte_mask(&mask);

    // Request the PNG + GIF overlay assets; wait for the first decode.
    let png_handle = engine.textures_mut().request_asset(
        0,
        AssetSource::EncodedPngBytes(Arc::from(solid_png(GREEN).as_slice())),
    );
    let gif_handle = engine.textures_mut().request_asset(
        0,
        AssetSource::EncodedGifBytes(Arc::from(solid_gif(BLUE).as_slice())),
    );
    let png_ready = wait_asset_ready(&mut engine, &png_handle);
    let gif_ready = wait_asset_ready(&mut engine, &gif_handle);

    // Register overlay assets + the third-party plugin shader.
    let png_slot = engine
        .register_overlay_asset(&png_ready)
        .expect("PNG overlay registered");
    let gif_slot = engine
        .register_overlay_asset(&gif_ready)
        .expect("GIF overlay registered");
    engine
        .register_plugin_shader(PluginShaderDesc {
            plugin_id: PLUGIN_ID,
            wgsl: PLUGIN_WGSL,
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
        })
        .expect("plugin shader registered");

    // Feed one capture frame so camera_base holds real pixels.
    feed(&mut engine, &mut capture);

    // Config A: PersonCutout (built-in, matte) + PNG overlay + GIF overlay +
    // Interactive plugin (topmost, fullscreen magenta).
    let config_a = config(vec![
        layer(1, LayerKind::PersonCutout, ""),
        overlay_layer(2),
        overlay_layer(3),
        layer(4, LayerKind::Interactive, PLUGIN_ID),
    ]);
    let magenta = plugin_magenta_uniform();
    let inputs_a = [
        rt(1),
        rt_overlay(2, png_slot),
        rt_overlay(3, gif_slot),
        rt_plugin(4, &magenta),
    ];

    // Pre-loss frame: the plugin renders last → fullscreen magenta. The frame
    // borrows the engine, so probe + assert live in a block that ends the borrow.
    {
        let frame = engine
            .render_frame(&config_a, &inputs_a)
            .expect("pre-loss frame");
        let px = pixel(&device, &queue, frame.texture, W / 2, H / 2);
        assert_solid(px, MAGENTA, 2, "pre-loss plugin renders magenta");
    }

    // (a) Simulate device loss; the next frame must run recovery and report it.
    engine.ctx().simulate_device_lost();
    let err = engine.render_frame(&config_a, &inputs_a).unwrap_err();
    assert!(
        matches!(err, RenderError::DeviceLost(HostError::GpuDeviceLost)),
        "expected DeviceLost(GpuDeviceLost), got {err:?}"
    );

    // Pixel probes after recovery must target the REBUILT device, not the
    // lost one cloned above.
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();

    // (b) Third-party shader quarantined; built-ins never quarantine.
    assert_eq!(
        engine.shader_health(PLUGIN_ID),
        ShaderHealth::Quarantined,
        "plugin shader must quarantine on device loss"
    );
    // (d) Counters.
    assert_eq!(
        engine.counters().device_lost_count,
        1,
        "device_lost_count == 1"
    );
    assert_eq!(
        engine.counters().quarantined_shader_count,
        1,
        "quarantined_shader_count == 1"
    );

    // (c) Assets re-decode from disk onto the rebuilt device (new generations).
    let png_now = wait_asset_ready(&mut engine, &png_handle);
    let gif_now = wait_asset_ready(&mut engine, &gif_handle);
    assert!(
        png_now.generation > png_ready.generation,
        "PNG must re-decode to a new generation"
    );
    assert!(
        gif_now.generation > gif_ready.generation,
        "GIF must re-decode to a new generation"
    );

    // Re-upload the matte mask (inference re-publishes it after recovery) and
    // feed a fresh capture frame through the rebuilt ingest pipeline.
    engine.upload_matte_mask(&mask);
    feed(&mut engine, &mut capture);

    // (b) Plugin stays skipped (quarantined, not re-registered) even though its
    // layer input is still active: the GIF overlay (topmost active) renders blue.
    {
        let frame = engine
            .render_frame(&config_a, &inputs_a)
            .expect("post-recovery frame renders built-ins");
        let px = pixel(&device, &queue, frame.texture, W / 2, H / 2);
        assert_not_solid(px, MAGENTA, 2, "quarantined plugin must NOT render magenta");
        assert_solid(px, BLUE, 4, "restored GIF overlay renders on top");
    }

    // (c) PNG overlay restored and drawn (PNG-only config → green).
    let config_b = config(vec![
        layer(1, LayerKind::PersonCutout, ""),
        overlay_layer(2),
    ]);
    let inputs_b = [rt(1), rt_overlay(2, png_slot)];
    {
        let frame = engine
            .render_frame(&config_b, &inputs_b)
            .expect("PNG-only frame renders");
        let px = pixel(&device, &queue, frame.texture, W / 2, H / 2);
        assert_solid(px, GREEN, 4, "restored PNG overlay renders");
    }

    // Explicit un-quarantine re-enables the third-party shader.
    engine
        .unquarantine_shader(PLUGIN_ID)
        .expect("unquarantine_shader");
    assert_eq!(
        engine.shader_health(PLUGIN_ID),
        ShaderHealth::Active,
        "unquarantine re-enables the shader"
    );

    // (step 7) Built-ins and the re-enabled plugin render cleanly: magenta again.
    {
        let frame = engine
            .render_frame(&config_a, &inputs_a)
            .expect("post-unquarantine frame renders");
        let px = pixel(&device, &queue, frame.texture, W / 2, H / 2);
        assert_solid(
            px,
            MAGENTA,
            2,
            "un-quarantined plugin renders magenta again",
        );
    }

    // (d) The second recovery path did not double-count.
    assert_eq!(
        engine.counters().device_lost_count,
        1,
        "device_lost_count stays 1"
    );
    assert_eq!(
        engine.counters().quarantined_shader_count,
        1,
        "quarantined_shader_count stays 1"
    );
}

/// Feeds one capture frame through the engine's (possibly rebuilt) ingest ring.
fn feed(engine: &mut RenderEngine, capture: &mut MockCapture) {
    let mut writer = engine.ingest_mut().writer();
    // Retry until a writable staging slot is free (latest-frame-wins ring).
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

#[test]
fn simulated_device_lost_runs_seven_step_recovery_with_quarantine() {
    run_seven_step_recovery();
}

// Review finding (spec §5.8): un-quarantine must never mark a shader Active
// without a pipeline. Recovery leaves the compositor empty for quarantined
// shaders; filling it to the registration cap makes the re-registration fail,
// so health must stay Quarantined and the error surfaces. The absent-compositor
// path (failed rebuild → `CompositorError::DeviceLost`, health untouched) is
// the same guarantee by construction — it is not reachable through the public
// API in headless CI because `rebuild_headless` always succeeds here.

#[test]
fn unquarantine_failure_keeps_shader_quarantined() {
    let (mut engine, _capture) = build_engine();

    engine
        .register_plugin_shader(PluginShaderDesc {
            plugin_id: PLUGIN_ID,
            wgsl: PLUGIN_WGSL,
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
        })
        .expect("plugin shader registered");

    // Simulated device loss. No frame was ever synced, so recovery treats every
    // registered shader as referenced and quarantines it; the rebuild
    // re-registers only Active shaders — none — leaving the compositor empty.
    engine.ctx().simulate_device_lost();
    let err = engine.recover_from_device_lost().unwrap_err();
    assert!(matches!(err, HostError::GpuDeviceLost), "{err}");
    assert_eq!(engine.shader_health(PLUGIN_ID), ShaderHealth::Quarantined);

    // Fill the compositor to the registration cap (GpuLimits::max_plugin_shaders
    // = 8) so the re-registration cannot succeed.
    for i in 0..8 {
        let id = format!("filler-{i}");
        engine
            .register_plugin_shader(PluginShaderDesc {
                plugin_id: &id,
                wgsl: PLUGIN_WGSL,
                vertex_entry: "vs_main",
                fragment_entry: "fs_main",
            })
            .expect("filler plugin registered");
    }

    // Un-quarantine: registration fails at the cap → the error surfaces and
    // health stays Quarantined — never Active without a pipeline.
    assert!(engine.unquarantine_shader(PLUGIN_ID).is_err());
    assert_eq!(
        engine.shader_health(PLUGIN_ID),
        ShaderHealth::Quarantined,
        "failed re-registration must never mark the shader Active"
    );
}

// Setup (real AMDGPU TDR): on a kernel with amdgpu debugfs exposed, trigger a
// GPU reset from another root shell while this test runs:
//   sudo cat /sys/kernel/debug/dri/0/amdgpu_gpu_recover   # write 1 to recover
// then run:
//   cargo test -p greencam-gpu --test device_lost_recovery_quarantine -- --ignored --nocapture
// The headless-simulated path above is the CI gate; this hardware variant
// exercises the same seven steps against a real device and must compile cleanly
// under `--all-targets --all-features`.
#[ignore]
#[test]
fn hardware_device_lost_recovery_amdgpu_gpu_recover() {
    run_seven_step_recovery();
}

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

/// M7 §6.4: TDR quarantines a Tier-2 interactive shader and
/// `unquarantine_shader` re-registers it via `register_interactive_plugin_shader`
/// with its exact baked `BlendMode` and triggers `need_sync` to rebuild its
/// bind group.
#[test]
fn interactive_tier2_tdr_quarantines_and_unquarantine_restores_blend_and_bg() {
    const ID: &str = "interactive-blend-tdr";
    let (mut engine, mut capture) = build_engine();
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    let mask = half_mask(255);
    engine.upload_matte_mask(&mask);
    feed(&mut engine, &mut capture);

    // Deliberately set mutable layer.blend = Replace; baked mode is Additive.
    let mut interactive = layer(1, LayerKind::Interactive, ID);
    interactive.blend = BlendMode::Replace;
    let mut cfg = config(vec![interactive]);
    cfg.matte_edge = MatteEdge {
        feather_px: 0,
        threshold: 0.5,
    };
    let red_boost = vec4_uniform([0.5, 0.0, 0.0, 0.5]);
    let inputs = [rt_plugin(1, &red_boost)];

    // Baseline frame before registration establishes the raw capture pixel and
    // clears need_sync so registration must set it itself.
    let base_left = {
        let frame = engine.render_frame(&cfg, &inputs).expect("baseline frame");
        assert_eq!(frame.render_passes_executed, 1);
        pixel(&device, &queue, frame.texture, 160, 180)
    };

    engine
        .register_interactive_plugin_shader(InteractivePluginShaderDesc {
            plugin_id: ID,
            wgsl: INTERACTIVE_BLEND_WGSL,
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            blend: BlendMode::Additive,
        })
        .expect("register interactive shader");

    // Pre-loss frame: Additive in place (0 swaps), red lifted on mask half.
    {
        let frame = engine.render_frame(&cfg, &inputs).expect("pre-loss frame");
        assert_eq!(frame.render_passes_executed, 2);
        assert_eq!(frame.ping_pong_swaps, 0);
        let px = pixel(&device, &queue, frame.texture, 160, 180);
        assert!(
            px[0] > base_left[0],
            "pre-loss additive pass must lift red: base={base_left:?}, got={px:?}"
        );
    }

    // Trigger TDR recovery: shader quarantines.
    engine.ctx().simulate_device_lost();
    let err = engine.render_frame(&cfg, &inputs).unwrap_err();
    assert!(matches!(
        err,
        RenderError::DeviceLost(HostError::GpuDeviceLost)
    ));
    assert_eq!(engine.shader_health(ID), ShaderHealth::Quarantined);

    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    engine.upload_matte_mask(&mask);
    feed(&mut engine, &mut capture);

    // Quarantined: skipped cleanly (1 pass, 0 swaps).
    {
        let frame = engine
            .render_frame(&cfg, &inputs)
            .expect("quarantined frame");
        assert_eq!(frame.render_passes_executed, 1);
        assert_eq!(frame.ping_pong_swaps, 0);
    }

    // Unquarantine: restores exact Additive blend mode and rebuilds bind group.
    engine.unquarantine_shader(ID).expect("unquarantine");
    assert_eq!(engine.shader_health(ID), ShaderHealth::Active);
    {
        let frame = engine
            .render_frame(&cfg, &inputs)
            .expect("restored interactive frame");
        assert_eq!(frame.render_passes_executed, 2);
        assert_eq!(
            frame.ping_pong_swaps, 0,
            "restored interactive shader must keep baked Additive mode (0 swaps)"
        );
        let px = pixel(&device, &queue, frame.texture, 160, 180);
        let right = pixel(&device, &queue, frame.texture, 480, 180);
        assert!(
            px[0] > right[0],
            "restored bind group must sample mask_tex: left={px:?}, right={right:?}"
        );
    }
}
