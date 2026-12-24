//! Review fix A regression gate (defect 2, AM-29 single submitter): asset upload
//! must never submit outside `RenderEngine::render_frame`.
//!
//! `TextureManager::poll_decoded` queues `Queue::write_texture` with **no submit of
//! its own**; the engine's one per-frame submit flushes it. This test uploads a PNG
//! asset through `poll_decoded` alone (no render frame in between), registers the
//! overlay from the Ready slot, and renders: the first engine frame's single submit
//! must flush the queued write ahead of the overlay draw that samples it. Real green
//! pixels on the very first frame prove the ordering — an unflushed (zeroed) texture
//! would render black — with no wgpu validation errors and no device loss.
//!
//! Runs on `GpuContext::new_headless()`; no display, no capture hardware.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use greencam_core::{
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, PassScale, PipelineConfig,
    },
    Capture, CaptureReq, FrameFormat, MockCapture,
};
use greencam_gpu::{
    compositor::{LayerFrameInput, OverlayInstanceInput},
    ingest::{GpuContext, IngestPipeline},
    limits::GpuLimits,
    recovery::RenderEngine,
    texture::{AssetSource, TextureHandle, TextureManager},
};

/// P360 output: 640x360 keeps headless readback buffers small and matches the
/// capture dimensions 1:1 (no aspect scaling in the probe path).
const W: u32 = 640;
const H: u32 = 360;

const GREEN: [u8; 4] = [0, 255, 0, 255];

fn headless() -> GpuContext {
    GpuContext::new_headless().expect("headless wgpu context")
}

fn assert_solid(actual: [u8; 4], expected: [u8; 4], tol: u8, what: &str) {
    for c in 0..4 {
        assert!(
            actual[c].abs_diff(expected[c]) <= tol,
            "{what}: channel {c} of {actual:?} not within {tol} of {expected:?}"
        );
    }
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

fn overlay_layer(id: u64) -> LayerInstance {
    LayerInstance {
        instance_id: id,
        plugin_id: String::new(),
        kind: LayerKind::Overlay,
        enabled: true,
        scope: LayerScope::default(),
        opacity: 1.0,
        blend: BlendMode::SrcOver,
        scale: PassScale::default(),
        requires: Vec::new(),
        params: Vec::new(),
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

/// Polls the asset worker until `handle`'s slot is Ready, returning the current
/// handle. Bounded: panics with a clear message after ~10 s.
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

/// Feeds one capture frame through the engine's ingest ring.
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
fn asset_upload_renders_overlay_on_engine_submit_without_extra_submit() {
    let (mut engine, mut capture) = build_engine();
    // Clone device/queue handles once: pixel probes must not borrow the engine
    // while a returned `CompositorFrame` holds its frame borrow.
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();

    // The upload happens through poll_decoded alone — the queued write_texture
    // sits unflushed until render_frame submits (no bare submit in upload).
    let png = solid_png(GREEN);
    let handle = engine
        .textures_mut()
        .request_asset(0, AssetSource::EncodedPngBytes(Arc::from(png.as_slice())));
    let ready = wait_asset_ready(&mut engine, &handle);
    assert_eq!(
        engine.textures().resident_decoded_bytes(),
        0,
        "decoded bytes dropped after upload"
    );

    let slot = engine
        .register_overlay_asset(&ready)
        .expect("overlay registered from the Ready slot");
    feed(&mut engine, &mut capture);

    let cfg = config(vec![overlay_layer(1)]);
    let inputs = [rt_overlay(1, slot)];

    // First engine frame: the frame's single submit flushes the queued asset write
    // ahead of the overlay draw — the fullscreen quad must show real green pixels,
    // not an unflushed (zeroed) texture.
    {
        let frame = engine
            .render_frame(&cfg, &inputs)
            .expect("first engine frame");
        let px = pixel(&device, &queue, frame.texture, W / 2, H / 2);
        assert_solid(px, GREEN, 4, "overlay renders on the first engine frame");
    }

    // Second frame: stable output, device alive (no wgpu validation errors lost
    // it), and the single-submitter counters advance once per frame.
    feed(&mut engine, &mut capture);
    {
        let frame = engine
            .render_frame(&cfg, &inputs)
            .expect("second engine frame");
        let px = pixel(&device, &queue, frame.texture, W / 2, H / 2);
        assert_solid(px, GREEN, 4, "overlay renders on the second engine frame");
    }
    assert!(
        !engine.ctx().is_device_lost(),
        "no wgpu validation errors: the device must stay alive"
    );
    assert_eq!(engine.counters().frames_rendered, 2, "one submit per frame");
}
