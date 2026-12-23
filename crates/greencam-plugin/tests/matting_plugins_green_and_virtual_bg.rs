//! Named M6 exit test (`06-roadmap.md` §3, `spec.md` §6.5 & §8):
//! Discovers, loads, lints, and pixel-verifies both first-party matting plugins
//! (`plugins/green-backdrop.gcplug` and `plugins/virtual-background.gcplug`) headlessly
//! through `PluginRegistry`, `PluginHost`, `MattePipeline`, and `LayerCompositor`/`RenderEngine`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use greencam_core::{
    BlendMode, CapabilityId, Capture, CaptureReq, EpName, FrameContext, FrameFormat, FrameSeq,
    LayerInstance, LayerKind, LayerScope, LetterboxUv, MaskFormat, MatteChannelFrame, MatteEdge,
    MockCapture, OutputPreset, ParamValue, PassScale, PipelineConfig,
};
use greencam_gpu::{
    compositor::{FilterPluginShaderDesc, LayerCompositor, LayerFrameInput, OverlayInstanceInput},
    ingest::{create_camera_base_texture, CaptureIngestWriter, GpuContext, IngestPipeline},
    limits::GpuLimits,
    matte::{MattePipeline, MASK_SIZE},
    recovery::RenderEngine,
    texture::{AssetSource, TextureHandle, TextureManager},
};
use greencam_plugin::state::PluginState;
use greencam_plugin::uniform::OverlayAssetRef;
use greencam_plugin::{PluginHost, PluginRegistry, PreparedLayer};

const PLUGINS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins");

const GREEN_ID: &str = "green-backdrop";
const VBG_ID: &str = "virtual-background";
const STICKER_ID: &str = "image-sticker";

const W: u32 = 640;
const H: u32 = 360;

// `MockCapture::fixed()` paints 8 vertical 80 px bars:
// bar3 green [0,255,0] at x∈[240,320), bar5 red [255,0,0] at x∈[400,480).
const PERSON_PX: (u32, u32) = (250, 180);
const BG_PX: (u32, u32) = (440, 180);

const RAW_PERSON: [u8; 4] = [0, 255, 0, 255];
const RAW_BG: [u8; 4] = [255, 0, 0, 255];

fn headless() -> GpuContext {
    GpuContext::new_headless().expect("headless wgpu context")
}

fn registry() -> PluginRegistry {
    PluginRegistry::discover_from_dirs(&[Path::new(PLUGINS_DIR)])
}

fn plugin_shader_source(reg: &PluginRegistry, plugin_id: &str) -> String {
    reg.get(plugin_id)
        .unwrap_or_else(|| panic!("{plugin_id} did not load"))
        .shaders[0]
        .source()
        .to_owned()
}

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

fn feed_with(
    engine: &mut RenderEngine,
    writer: &mut CaptureIngestWriter,
    capture: &mut MockCapture,
) {
    for _ in 0..1000 {
        if writer
            .fill_from_capture(capture)
            .expect("fill_from_capture")
            .is_some()
        {
            return;
        }
        let device = engine.ctx().device().clone();
        engine
            .ingest_mut()
            .ring_mut()
            .render_prepare_slots(&device)
            .expect("render_prepare_slots");
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no writable ingest slot");
}

fn wait_asset_ready(engine: &mut RenderEngine, handle: &TextureHandle) -> TextureHandle {
    for _ in 0..2000 {
        engine.textures_mut().poll_decoded().expect("poll_decoded");
        if let Some(current) = engine.textures().current_handle(handle.index) {
            return current;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("asset decode stall for slot {}", handle.index);
}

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
        label: Some("matting-plugin-readback"),
        size: (stride * h as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("matting-plugin-readback"),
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

    let ready = std::sync::Arc::new(AtomicBool::new(false));
    let ready_cb = std::sync::Arc::clone(&ready);
    let (tx, rx) = mpsc::channel();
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

fn assert_rgba(actual: [u8; 4], expected: [u8; 4], tol: u8, what: &str) {
    for c in 0..4 {
        assert!(
            actual[c].abs_diff(expected[c]) <= tol,
            "{what}: channel {c} of {actual:?} not within {tol} of {expected:?}"
        );
    }
}

fn half_mask(left: u8) -> Vec<u8> {
    let mut mask = vec![0u8; (MASK_SIZE * MASK_SIZE) as usize];
    for y in 0..MASK_SIZE as usize {
        for x in 0..(MASK_SIZE / 2) as usize {
            mask[y * MASK_SIZE as usize + x] = left;
        }
    }
    mask
}

fn frame_context() -> FrameContext {
    FrameContext {
        dt_sec: 1.0 / 60.0,
        time_sec: 0.5,
        pts_ns: 500_000_000,
        width: W,
        height: H,
    }
}

fn base_config(layers: Vec<LayerInstance>) -> PipelineConfig {
    PipelineConfig {
        layers,
        output_preset: OutputPreset::P360,
        matte_edge: MatteEdge {
            feather_px: 0,
            threshold: 0.5,
        },
        ..Default::default()
    }
}

fn green_layer(id: u64, preset_color: i32, custom_color: [f32; 4], invert: bool) -> LayerInstance {
    LayerInstance {
        instance_id: id,
        plugin_id: GREEN_ID.to_owned(),
        kind: LayerKind::Filter,
        enabled: true,
        scope: LayerScope::All,
        opacity: 1.0,
        blend: BlendMode::Replace,
        scale: PassScale::Full,
        requires: vec![CapabilityId::Matting],
        params: vec![
            ("preset_color".to_owned(), ParamValue::Choice(preset_color)),
            ("color".to_owned(), ParamValue::Color(custom_color)),
            ("strength".to_owned(), ParamValue::Slider(1.0)),
            ("spill".to_owned(), ParamValue::Slider(0.0)),
            ("invert".to_owned(), ParamValue::Toggle(invert)),
        ],
    }
}

fn virtual_bg_layer(
    id: u64,
    asset: i32,
    fit_mode: i32,
    dim: f32,
    custom_path: Option<PathBuf>,
) -> LayerInstance {
    let mut params = vec![
        ("asset".to_owned(), ParamValue::Choice(asset)),
        ("fit_mode".to_owned(), ParamValue::Choice(fit_mode)),
        ("strength".to_owned(), ParamValue::Slider(1.0)),
        ("dim".to_owned(), ParamValue::Slider(dim)),
    ];
    if let Some(p) = custom_path {
        params.push(("custom_background".to_owned(), ParamValue::File(Some(p))));
    }
    LayerInstance {
        instance_id: id,
        plugin_id: VBG_ID.to_owned(),
        kind: LayerKind::Filter,
        enabled: true,
        scope: LayerScope::All,
        opacity: 1.0,
        blend: BlendMode::Replace,
        scale: PassScale::Full,
        requires: vec![CapabilityId::Matting],
        params,
    }
}

fn prepare_one(
    host: &mut PluginHost,
    reg: &PluginRegistry,
    layer: &LayerInstance,
    fctx: &FrameContext,
) -> (PreparedLayer, Vec<u8>) {
    let cfg = base_config(vec![layer.clone()]);
    let mut out = vec![PreparedLayer::default(); 1];
    assert_eq!(host.prepare_frame(reg, fctx, &cfg, &mut out), 1);
    let prepared = out[0];
    assert!(prepared.active);
    let slot = prepared.uniform_slot.expect("filter uniform slot");
    let bytes = host.uniform_slice(slot, prepared.uniform_len).to_vec();
    (prepared, bytes)
}

fn write_solid_png(name: &str, w: u32, h: u32, rgba: [u8; 4]) -> PathBuf {
    use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        pixels.extend_from_slice(&rgba);
    }
    let mut encoded = Vec::new();
    PngEncoder::new(&mut encoded)
        .write_image(&pixels, w, h, ExtendedColorType::Rgba8)
        .expect("encode solid png");
    let path = std::env::temp_dir().join(format!("greencam-m6-{name}-{}.png", std::process::id()));
    std::fs::write(&path, encoded).expect("write solid png");
    path
}

#[test]
fn matting_plugins_discover_with_matting_requirement_and_zero_wasm() {
    let reg = registry();
    let host = PluginHost::new(8);

    assert_eq!(reg.plugins().len(), 4);
    for id in [GREEN_ID, VBG_ID] {
        let diag = reg
            .plugins()
            .iter()
            .find(|p| p.plugin_id == id)
            .unwrap_or_else(|| panic!("{id} missing"));
        assert_eq!(diag.state, PluginState::Enabled);
        assert!(!diag.trusted);

        let loaded = reg.get(id).expect("loaded");
        assert_eq!(loaded.manifest.requires, vec!["matting".to_owned()]);
        let layer = reg.instantiate_layer(id, 1).expect("instantiate");
        assert_eq!(layer.requires, vec![CapabilityId::Matting]);
    }
    assert_eq!(host.wasm_instance_count(), 0);
}

#[test]
fn green_backdrop_presets_custom_color_and_invert_render_exact_pixels() {
    let (mut engine, mut capture) = build_engine();
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    let reg = registry();
    let mut host = PluginHost::new(8);

    engine.upload_matte_mask(&half_mask(255));
    engine
        .register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: GREEN_ID,
            wgsl: &plugin_shader_source(&reg, GREEN_ID),
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            has_asset_binding: false,
        })
        .expect("register green-backdrop");

    let mut writer = engine.ingest_mut().writer();
    feed_with(&mut engine, &mut writer, &mut capture);
    let fctx = frame_context();

    let cases = [
        (0, [0.0, 0.0, 0.0, 1.0], false, [0, 177, 64, 255], "green"),
        (1, [0.0, 0.0, 0.0, 1.0], false, [0, 71, 187, 255], "blue"),
        (
            2,
            [0.0, 0.0, 0.0, 1.0],
            false,
            [255, 255, 255, 255],
            "white",
        ),
        (3, [1.0, 0.0, 0.5, 1.0], false, [255, 0, 128, 255], "custom"),
    ];

    for (preset, custom, invert, expected_bg, label) in cases {
        let layer = green_layer(1, preset, custom, invert);
        let (_, uniform) = prepare_one(&mut host, &reg, &layer, &fctx);
        let cfg = base_config(vec![layer]);
        let frame = engine
            .render_frame(
                &cfg,
                &[LayerFrameInput {
                    instance_id: 1,
                    active: true,
                    uniform_bytes: &uniform,
                    overlay: None,
                    filter_asset: None,
                }],
            )
            .expect("green-backdrop frame");
        assert_rgba(
            pixel(&device, &queue, frame.texture, PERSON_PX.0, PERSON_PX.1),
            RAW_PERSON,
            4,
            &format!("{label}: person untouched"),
        );
        assert_rgba(
            pixel(&device, &queue, frame.texture, BG_PX.0, BG_PX.1),
            expected_bg,
            4,
            &format!("{label}: bg replaced"),
        );
    }

    // Invert swaps foreground and background.
    let inv_layer = green_layer(1, 0, [0.0, 0.0, 0.0, 1.0], true);
    let (_, inv_uniform) = prepare_one(&mut host, &reg, &inv_layer, &fctx);
    let inv_cfg = base_config(vec![inv_layer]);
    let frame = engine
        .render_frame(
            &inv_cfg,
            &[LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: &inv_uniform,
                overlay: None,
                filter_asset: None,
            }],
        )
        .expect("inverted green-backdrop frame");
    assert_rgba(
        pixel(&device, &queue, frame.texture, PERSON_PX.0, PERSON_PX.1),
        [0, 177, 64, 255],
        4,
        "invert: person replaced by chroma green",
    );
    assert_rgba(
        pixel(&device, &queue, frame.texture, BG_PX.0, BG_PX.1),
        RAW_BG,
        4,
        "invert: bg left untouched",
    );
}

#[test]
fn virtual_background_bundled_fill_fit_dim_custom_and_multilayer() {
    let (mut engine, mut capture) = build_engine();
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    let reg = registry();
    let mut host = PluginHost::new(8);

    engine.upload_matte_mask(&half_mask(255));
    engine
        .register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: VBG_ID,
            wgsl: &plugin_shader_source(&reg, VBG_ID),
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            has_asset_binding: true,
        })
        .expect("register virtual-background");

    let dark_path = Path::new(PLUGINS_DIR).join("virtual-background.gcplug/assets/studio_dark.png");
    let bokeh_path = Path::new(PLUGINS_DIR).join("virtual-background.gcplug/assets/warm_bokeh.png");
    let badge_path = Path::new(PLUGINS_DIR).join("image-sticker.gcplug/assets/badge.png");
    let cyan_square = write_solid_png("cyan-square", 64, 64, [0, 220, 255, 255]);

    let dark_h = engine
        .textures_mut()
        .request_asset(1, AssetSource::PngFile(dark_path));
    let bokeh_h = engine
        .textures_mut()
        .request_asset(1, AssetSource::PngFile(bokeh_path));
    let cyan_h = engine
        .textures_mut()
        .request_asset(1, AssetSource::PngFile(cyan_square.clone()));
    let badge_h = engine
        .textures_mut()
        .request_asset(2, AssetSource::PngFile(badge_path));

    let dark_ready = wait_asset_ready(&mut engine, &dark_h);
    let bokeh_ready = wait_asset_ready(&mut engine, &bokeh_h);
    let cyan_ready = wait_asset_ready(&mut engine, &cyan_h);
    let badge_ready = wait_asset_ready(&mut engine, &badge_h);

    let dark_slot = engine.register_overlay_asset(&dark_ready).unwrap();
    let bokeh_slot = engine.register_overlay_asset(&bokeh_ready).unwrap();
    let cyan_slot = engine.register_overlay_asset(&cyan_ready).unwrap();
    let badge_slot = engine.register_overlay_asset(&badge_ready).unwrap();

    let mut writer = engine.ingest_mut().writer();
    feed_with(&mut engine, &mut writer, &mut capture);
    let fctx = frame_context();

    // 1. Bundled studio-dark vs warm-bokeh differ on background while keeping person intact.
    let dark_bg_px = {
        let layer = virtual_bg_layer(1, 0, 0, 0.0, None);
        let (_, uniform) = prepare_one(&mut host, &reg, &layer, &fctx);
        let cfg = base_config(vec![layer]);
        let frame = engine
            .render_frame(
                &cfg,
                &[LayerFrameInput {
                    instance_id: 1,
                    active: true,
                    uniform_bytes: &uniform,
                    overlay: None,
                    filter_asset: Some(dark_slot),
                }],
            )
            .expect("studio-dark frame");
        assert_rgba(
            pixel(&device, &queue, frame.texture, PERSON_PX.0, PERSON_PX.1),
            RAW_PERSON,
            4,
            "studio-dark keeps person",
        );
        pixel(&device, &queue, frame.texture, BG_PX.0, BG_PX.1)
    };
    let bokeh_bg_px = {
        let layer = virtual_bg_layer(1, 1, 0, 0.0, None);
        let (_, uniform) = prepare_one(&mut host, &reg, &layer, &fctx);
        let cfg = base_config(vec![layer]);
        let frame = engine
            .render_frame(
                &cfg,
                &[LayerFrameInput {
                    instance_id: 1,
                    active: true,
                    uniform_bytes: &uniform,
                    overlay: None,
                    filter_asset: Some(bokeh_slot),
                }],
            )
            .expect("warm-bokeh frame");
        pixel(&device, &queue, frame.texture, BG_PX.0, BG_PX.1)
    };
    assert_ne!(
        dark_bg_px, bokeh_bg_px,
        "studio-dark and warm-bokeh must produce distinct backgrounds"
    );

    // 2. Custom file override resolves CustomFileParam(1) and Fill vs Fit aspect mapping works.
    let fill_layer = virtual_bg_layer(1, 0, 0, 0.0, Some(cyan_square.clone()));
    let (fill_prep, fill_uniform) = prepare_one(&mut host, &reg, &fill_layer, &fctx);
    assert_eq!(
        fill_prep.filter_asset,
        Some((0, OverlayAssetRef::CustomFileParam(1)))
    );
    let fill_cfg = base_config(vec![fill_layer]);
    let fill_frame = engine
        .render_frame(
            &fill_cfg,
            &[LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: &fill_uniform,
                overlay: None,
                filter_asset: Some(cyan_slot),
            }],
        )
        .expect("fill custom frame");
    // Right edge (x = 620) is covered by cyan in Fill mode.
    assert_rgba(
        pixel(&device, &queue, fill_frame.texture, 620, 180),
        [0, 220, 255, 255],
        4,
        "Fill mode covers right edge without black bars",
    );

    let fit_layer = virtual_bg_layer(1, 0, 1, 0.0, Some(cyan_square.clone()));
    let (_, fit_uniform) = prepare_one(&mut host, &reg, &fit_layer, &fctx);
    let fit_cfg = base_config(vec![fit_layer]);
    let fit_frame = engine
        .render_frame(
            &fit_cfg,
            &[LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: &fit_uniform,
                overlay: None,
                filter_asset: Some(cyan_slot),
            }],
        )
        .expect("fit custom frame");
    // In Fit mode, 1:1 square centered in 640x360 spans x∈[140, 500): x=620 is black bar, x=440 is cyan.
    assert_rgba(
        pixel(&device, &queue, fit_frame.texture, 620, 180),
        [0, 0, 0, 255],
        4,
        "Fit mode letterboxes right edge to black",
    );
    assert_rgba(
        pixel(&device, &queue, fit_frame.texture, BG_PX.0, BG_PX.1),
        [0, 220, 255, 255],
        4,
        "Fit mode renders cyan inside square bounds",
    );

    // 3. Dimming lowers background brightness.
    let dim_layer = virtual_bg_layer(1, 0, 0, 1.0, Some(cyan_square.clone()));
    let (_, dim_uniform) = prepare_one(&mut host, &reg, &dim_layer, &fctx);
    let dim_cfg = base_config(vec![dim_layer]);
    let dim_frame = engine
        .render_frame(
            &dim_cfg,
            &[LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: &dim_uniform,
                overlay: None,
                filter_asset: Some(cyan_slot),
            }],
        )
        .expect("dim custom frame");
    let dimmed_bg = pixel(&device, &queue, dim_frame.texture, BG_PX.0, BG_PX.1);
    assert!(
        dimmed_bg[1] < 160 && dimmed_bg[2] < 180,
        "expected dim=1.0 to darken cyan background, got {dimmed_bg:?}"
    );

    // 4. Composable stack: virtual-background + PersonCutout + image-sticker.
    let vbg = virtual_bg_layer(1, 0, 0, 0.0, Some(cyan_square.clone()));
    let cutout = LayerInstance {
        instance_id: 2,
        plugin_id: String::new(),
        kind: LayerKind::PersonCutout,
        enabled: true,
        scope: LayerScope::All,
        opacity: 1.0,
        blend: BlendMode::SrcOver,
        scale: PassScale::Full,
        requires: Vec::new(),
        params: Vec::new(),
    };
    let sticker = LayerInstance {
        instance_id: 3,
        plugin_id: STICKER_ID.to_owned(),
        kind: LayerKind::Overlay,
        enabled: true,
        scope: LayerScope::All,
        opacity: 1.0,
        blend: BlendMode::SrcOver,
        scale: PassScale::Full,
        requires: Vec::new(),
        params: vec![
            ("asset".to_owned(), ParamValue::Choice(0)),
            ("position".to_owned(), ParamValue::Vec2([0.0, 0.0])),
            ("size".to_owned(), ParamValue::Vec2([0.25, 0.25])),
            ("opacity".to_owned(), ParamValue::Slider(1.0)),
            ("visible".to_owned(), ParamValue::Toggle(true)),
        ],
    };
    let (_, vbg_uniform) = prepare_one(&mut host, &reg, &vbg, &fctx);
    let multi_cfg = base_config(vec![vbg, cutout, sticker]);
    let multi_frame = engine
        .render_frame(
            &multi_cfg,
            &[
                LayerFrameInput {
                    instance_id: 1,
                    active: true,
                    uniform_bytes: &vbg_uniform,
                    overlay: None,
                    filter_asset: Some(cyan_slot),
                },
                LayerFrameInput {
                    instance_id: 2,
                    active: true,
                    uniform_bytes: &[],
                    overlay: None,
                    filter_asset: None,
                },
                LayerFrameInput {
                    instance_id: 3,
                    active: true,
                    uniform_bytes: &[],
                    overlay: Some(OverlayInstanceInput {
                        asset: badge_slot,
                        array_slice: 0,
                        rect: [0.0, 0.0, 0.25, 0.25],
                        uv_rect: [0.0, 0.0, 1.0, 1.0],
                        opacity: 1.0,
                    }),
                    filter_asset: None,
                },
            ],
        )
        .expect("multi-layer stack frame");
    assert_rgba(
        pixel(&device, &queue, multi_frame.texture, 15, 9),
        [34, 197, 94, 255],
        4,
        "multi-layer renders badge sticker on top in corner",
    );
    assert_rgba(
        pixel(
            &device,
            &queue,
            multi_frame.texture,
            PERSON_PX.0,
            PERSON_PX.1,
        ),
        RAW_PERSON,
        4,
        "multi-layer preserves person cutout",
    );
    assert_rgba(
        pixel(&device, &queue, multi_frame.texture, BG_PX.0, BG_PX.1),
        [0, 220, 255, 255],
        4,
        "multi-layer preserves virtual background",
    );

    let _ = std::fs::remove_file(&cyan_square);
}

#[test]
fn letterbox_unpad_aligns_green_backdrop_mask_to_output() {
    let ctx = headless();
    let mut matte = MattePipeline::new(ctx.device(), ctx.queue());

    // Simulate a 16:9 frame letterboxed inside a 256x256 model output:
    // active rect spans v ∈ [0.21875, 0.78125). Fill active left half = 255, right half = 0, bars = 0.
    let uv_rect = LetterboxUv::fit(W, H, MASK_SIZE, MASK_SIZE);
    let mut raw = vec![0u8; (MASK_SIZE * MASK_SIZE) as usize];
    for y in 0..MASK_SIZE as usize {
        let v = (y as f32 + 0.5) / MASK_SIZE as f32;
        if v >= uv_rect.v0 && v < uv_rect.v0 + uv_rect.dv {
            for x in 0..(MASK_SIZE / 2) as usize {
                raw[y * MASK_SIZE as usize + x] = 255;
            }
        }
    }
    let matte_frame = MatteChannelFrame {
        data: raw,
        width: MASK_SIZE,
        height: MASK_SIZE,
        format: MaskFormat::AlphaR8,
        uv_rect,
        seq: FrameSeq(1),
        pts_ns: 0,
        provider: EpName::Cpu,
    };
    matte.upload_mask_from_frame(ctx.device(), ctx.queue(), &matte_frame);
    matte.set_matte_edge(ctx.queue(), MatteEdge::clamped(0, 0.5), H);

    let mut comp = LayerCompositor::new(&ctx, &matte).expect("LayerCompositor::new");
    let reg = registry();
    comp.register_filter_plugin_shader(FilterPluginShaderDesc {
        plugin_id: GREEN_ID,
        wgsl: &plugin_shader_source(&reg, GREEN_ID),
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
        has_asset_binding: false,
    })
    .expect("register green-backdrop");

    let cam = create_camera_base_texture(ctx.device(), W, H);
    let mut cam_bytes = vec![0u8; (W * H * 4) as usize];
    for px in cam_bytes.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[255, 0, 0, 255]);
    }
    ctx.queue().write_texture(
        cam.as_image_copy(),
        &cam_bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(W * 4),
            rows_per_image: Some(H),
        },
        wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
    );

    let mut host = PluginHost::new(8);
    let layer = green_layer(1, 0, [0.0, 0.0, 0.0, 1.0], false);
    let (_, uniform) = prepare_one(&mut host, &reg, &layer, &frame_context());
    let cfg = base_config(vec![layer]);
    comp.sync_pipelines(&cam, &cfg);

    let mut enc = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("letterbox-unpad-test"),
        });
    let _ = matte.apply(&mut enc);
    let out = comp.encode_frame(
        &mut enc,
        &cam,
        &cfg,
        &[LayerFrameInput {
            instance_id: 1,
            active: true,
            uniform_bytes: &uniform,
            overlay: None,
            filter_asset: None,
        }],
    );
    ctx.queue().submit([enc.finish()]);

    // Top-left (y=20) would sit inside the black letterbox bar WITHOUT un-padding,
    // turning chroma green instead of preserving the red camera person!
    assert_rgba(
        pixel(ctx.device(), ctx.queue(), out.texture, 100, 20),
        [255, 0, 0, 255],
        4,
        "un-padded mask preserves top-left person pixel",
    );
    assert_rgba(
        pixel(ctx.device(), ctx.queue(), out.texture, 540, 20),
        [0, 177, 64, 255],
        4,
        "un-padded mask replaces top-right background with chroma green",
    );
}
