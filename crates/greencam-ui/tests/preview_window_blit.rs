#![cfg(feature = "frontend-egui")]

use std::future::Future as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use greencam_gpu::compositor::PreviewSlot;
use greencam_gpu::GpuContext;
use greencam_ui::frontend::egui::preview_window::PreviewBlitBackend;
use wgpu::util::DeviceExt as _;
use wgpu::{Device, Texture, TextureFormat};

const GREEN: [u8; 4] = [0x16, 0xA3, 0x66, 0xFF];
const AMBER: [u8; 4] = [0xD9, 0x77, 0x06, 0xFF];
const RED: [u8; 4] = [0xFF, 0x00, 0x00, 0xFF];
const BLUE: [u8; 4] = [0x00, 0x00, 0xFF, 0xFF];
const BLACK: [u8; 4] = [0x00, 0x00, 0x00, 0xFF];

fn pop_validation_error(device: &Device, scope: wgpu::ErrorScopeGuard) -> Option<wgpu::Error> {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut future = std::pin::pin!(scope.pop());
    for _ in 0..1000 {
        if let Poll::Ready(error) = future.as_mut().poll(&mut cx) {
            return error;
        }
        let _ = device.poll(wgpu::PollType::Poll);
    }
    panic!("wgpu error-scope future never resolved");
}

fn solid_pixels(color: [u8; 4], count: usize) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(count * 4);
    for _ in 0..count {
        pixels.extend_from_slice(&color);
    }
    pixels
}

fn source_texture(ctx: &GpuContext, label: &str, size: [u32; 2], pixels: &[u8]) -> Texture {
    ctx.device().create_texture_with_data(
        ctx.queue(),
        &wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: None,
            format: TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[TextureFormat::Rgba8Unorm],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        pixels,
    )
}

fn target_texture(ctx: &GpuContext, size: [u32; 2]) -> Texture {
    ctx.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("preview-blittest-target"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        texture_binding_view_dimension: None,
        format: TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[TextureFormat::Rgba8Unorm],
    })
}

fn encode(backend: &mut PreviewBlitBackend, ctx: &GpuContext, target: &Texture) {
    let mut encoder = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("preview-blittest-encode"),
        });
    backend.prepare_and_encode(
        &mut encoder,
        &target.create_view(&wgpu::TextureViewDescriptor::default()),
    );
    ctx.queue().submit([encoder.finish()]);
}

fn readback_rgba8(ctx: &GpuContext, texture: &Texture, size: [u32; 2]) -> Vec<u8> {
    let [width, height] = size;
    let stride = (width as usize * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
    let readback = ctx.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("preview-blittest-readback"),
        size: (stride * height as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("preview-blittest-readback-encoder"),
        });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride as u32),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    ctx.queue().submit([encoder.finish()]);

    let ready = Arc::new(AtomicBool::new(false));
    let ready_cb = Arc::clone(&ready);
    let (tx, rx) = mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            ready_cb.store(true, Ordering::Release);
            let _ = tx.send(result);
        });
    while !ready.load(Ordering::Acquire) {
        let _ = ctx.device().poll(wgpu::PollType::Poll);
    }
    rx.recv().expect("map callback").expect("map ok");

    let mapped = readback.slice(..).get_mapped_range().expect("mapped");
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height as usize {
        pixels.extend_from_slice(&mapped[y * stride..y * stride + width as usize * 4]);
    }
    drop(mapped);
    readback.unmap();
    pixels
}

fn assert_pixel(pixels: &[u8], width: usize, x: usize, y: usize, expected: [u8; 4]) {
    let index = (y * width + x) * 4;
    assert_eq!(&pixels[index..index + 4], &expected, "pixel ({x}, {y})");
}

#[test]
fn preview_blit_wgsl_compiles_cleanly() {
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let scope = ctx.device().push_error_scope(wgpu::ErrorFilter::Validation);
    let _backend = PreviewBlitBackend::new(ctx.device(), ctx.queue(), TextureFormat::Rgba8Unorm);
    let error = pop_validation_error(ctx.device(), scope);
    assert!(
        error.is_none(),
        "preview_blit.wgsl validation error: {error:?}"
    );
}

#[test]
fn blit_preserves_color_and_horizontal_orientation() {
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let mut pixels = Vec::new();
    for _ in 0..4 {
        pixels.extend_from_slice(&GREEN);
        pixels.extend_from_slice(&GREEN);
        pixels.extend_from_slice(&AMBER);
        pixels.extend_from_slice(&AMBER);
    }
    let source = source_texture(&ctx, "preview-blittest-color", [4, 4], &pixels);
    let mut backend = PreviewBlitBackend::new(ctx.device(), ctx.queue(), TextureFormat::Rgba8Unorm);
    backend.bind_external_texture(
        PreviewSlot::TargetA,
        &source.create_view(&wgpu::TextureViewDescriptor::default()),
    );
    backend.set_frame(PreviewSlot::TargetA, false, false);
    let target = target_texture(&ctx, [4, 4]);
    encode(&mut backend, &ctx, &target);
    let got = readback_rgba8(&ctx, &target, [4, 4]);
    for y in 0..4 {
        for x in 0..4 {
            assert_pixel(&got, 4, x, y, if x < 2 { GREEN } else { AMBER });
        }
    }

    backend.set_frame(PreviewSlot::TargetA, true, false);
    encode(&mut backend, &ctx, &target);
    let got = readback_rgba8(&ctx, &target, [4, 4]);
    for y in 0..4 {
        for x in 0..4 {
            assert_pixel(&got, 4, x, y, if x < 2 { AMBER } else { GREEN });
        }
    }
}

#[test]
fn blit_flips_vertical_orientation_and_centers_fit_bars() {
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let mut pixels = Vec::new();
    for y in 0..4 {
        for _ in 0..4 {
            pixels.extend_from_slice(if y < 2 { &RED } else { &BLUE });
        }
    }
    let source = source_texture(&ctx, "preview-blittest-vertical", [4, 4], &pixels);
    let mut backend = PreviewBlitBackend::new(ctx.device(), ctx.queue(), TextureFormat::Rgba8Unorm);
    backend.bind_external_texture(
        PreviewSlot::CameraBase,
        &source.create_view(&wgpu::TextureViewDescriptor::default()),
    );
    backend.set_frame(PreviewSlot::CameraBase, false, false);
    let target = target_texture(&ctx, [4, 4]);
    encode(&mut backend, &ctx, &target);
    let got = readback_rgba8(&ctx, &target, [4, 4]);
    for y in 0..4 {
        for x in 0..4 {
            assert_pixel(&got, 4, x, y, if y < 2 { RED } else { BLUE });
        }
    }

    let wide_pixels = solid_pixels(GREEN, 4 * 2);
    let wide = source_texture(&ctx, "preview-blittest-wide", [4, 2], &wide_pixels);
    backend.bind_external_texture(
        PreviewSlot::TargetB,
        &wide.create_view(&wgpu::TextureViewDescriptor::default()),
    );
    backend.set_frame(PreviewSlot::TargetB, false, false);
    encode(&mut backend, &ctx, &target);
    let got = readback_rgba8(&ctx, &target, [4, 4]);
    for y in 0..4 {
        for x in 0..4 {
            assert_pixel(
                &got,
                4,
                x,
                y,
                if (1..3).contains(&y) { GREEN } else { BLACK },
            );
        }
    }
}

#[test]
fn blit_samples_only_the_selected_slot() {
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let red_pixels = solid_pixels(RED, 4 * 4);
    let green_pixels = solid_pixels(GREEN, 4 * 4);
    let blue_pixels = solid_pixels(BLUE, 4 * 4);
    let red = source_texture(&ctx, "preview-blittest-red", [4, 4], &red_pixels);
    let green = source_texture(&ctx, "preview-blittest-green", [4, 4], &green_pixels);
    let blue = source_texture(&ctx, "preview-blittest-blue", [4, 4], &blue_pixels);
    let mut backend = PreviewBlitBackend::new(ctx.device(), ctx.queue(), TextureFormat::Rgba8Unorm);
    for (slot, texture) in [
        (PreviewSlot::CameraBase, &red),
        (PreviewSlot::TargetA, &green),
        (PreviewSlot::TargetB, &blue),
    ] {
        backend.bind_external_texture(
            slot,
            &texture.create_view(&wgpu::TextureViewDescriptor::default()),
        );
    }
    let target = target_texture(&ctx, [4, 4]);
    for (slot, expected) in [
        (PreviewSlot::CameraBase, RED),
        (PreviewSlot::TargetA, GREEN),
        (PreviewSlot::TargetB, BLUE),
    ] {
        backend.set_frame(slot, false, false);
        encode(&mut backend, &ctx, &target);
        let got = readback_rgba8(&ctx, &target, [4, 4]);
        for y in 0..4 {
            for x in 0..4 {
                assert_pixel(&got, 4, x, y, expected);
            }
        }
    }
}
