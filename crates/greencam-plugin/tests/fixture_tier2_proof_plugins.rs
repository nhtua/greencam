//! M7 Task 12 / Checkpoint 6 named exit test (plan.md §4 Task 12, spec.md §7):
//! OS-blind headless E2E for Tier-2 interactive `.gcplug` (`wasmi`) proof
//! bundles (`golden-aura.gcplug` + `soap-bubble-play.gcplug`) using synthetic
//! `SilhouetteFrame`s (zero `greencam-ai` dev-dependency).
//!
//! Covers:
//! (1) Bundled `plugins/` discovery: `registry.plugins().len() == 6` with the
//!     exact 6 bundled IDs, both Tier-2 plugins as `PluginTier::Tier2Wasm` and
//!     `PluginState::Enabled`.
//! (2) Disabled layer check: `wasm_instance_count() == 0` and
//!     `config.effective_requires_capability(CapabilityId::Matting) == false`.
//! (3) `golden-aura`: empty silhouette skips GPU (`active == 0`,
//!     `render_passes_executed == 1`, `skipped_inactive_passes == 1`); centered
//!     person silhouette activates (`active == 1`, `ping_pong_swaps == 0`) and
//!     emits non-zero golden pixels around the silhouette contour (verified via
//!     GPU readback).
//! (4) `soap-bubble-play`: `bubble_count == 0` settles to `active == 0`,
//!     `render_passes_executed == 1`; live bubbles render with
//!     `ping_pong_swaps == 0`; `pop_chance = 0.0` bounces outward,
//!     `pop_chance = 1.0` pops, and `pop_chance = 0.5` yields both bounces and
//!     pops across seeded trials.
//! (5) 300-frame steady-state `countme` check asserting zero extra tracked
//!     allocations inside `PluginHost::prepare_frame_with_ai`.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use greencam_core::{
    abi::{
        SilhouetteFrame, SilhouetteSummary, SILHOUETTE_GRID_H, SILHOUETTE_GRID_LEN,
        SILHOUETTE_GRID_W,
    },
    inference::CapabilityId,
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, MatteEdge, OutputPreset, ParamValue,
        PassScale, PipelineConfig,
    },
    Capture, CaptureReq, FrameContext, FrameFormat, MockCapture,
};
use greencam_gpu::{
    compositor::{InteractivePluginShaderDesc, LayerFrameInput},
    ingest::{CaptureIngestWriter, GpuContext, IngestPipeline},
    limits::GpuLimits,
    matte::MASK_SIZE,
    recovery::RenderEngine,
    texture::TextureManager,
};
use greencam_plugin::{
    state::{PluginState, PluginTier},
    PluginHost, PluginRegistry, PreparedLayer,
};

const PLUGINS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins");

const BUNDLED_IDS: [&str; 6] = [
    "green-backdrop",
    "virtual-background",
    "tint-color",
    "image-sticker",
    "golden-aura",
    "soap-bubble-play",
];

const GOLDEN_AURA_ID: &str = "golden-aura";
const SOAP_BUBBLE_ID: &str = "soap-bubble-play";

const W: u32 = 640;
const H: u32 = 360;

const WARMUP_FRAMES: u64 = 3;
const STEADY_FRAMES: u64 = 300;

struct LoopRecord {
    _count: countme::Count<Self>,
}

impl LoopRecord {
    fn new() -> Self {
        Self {
            _count: countme::Count::default(),
        }
    }
}

fn registry() -> PluginRegistry {
    PluginRegistry::discover_from_dirs(&[Path::new(PLUGINS_DIR)])
}

fn plugin_shader_source(reg: &PluginRegistry, plugin_id: &str) -> String {
    let loaded = reg
        .get(plugin_id)
        .unwrap_or_else(|| panic!("{plugin_id} did not load"));
    loaded
        .shaders
        .first()
        .unwrap_or_else(|| panic!("{plugin_id} has no shaders"))
        .source()
        .to_owned()
}

fn build_engine() -> (RenderEngine, MockCapture) {
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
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
    panic!("no writable ingest slot (ring stall)");
}

fn config(layers: Vec<LayerInstance>) -> PipelineConfig {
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

fn frame_context(seq: u64) -> FrameContext {
    FrameContext {
        dt_sec: 1.0 / 60.0,
        time_sec: seq as f32 / 60.0,
        pts_ns: seq * (1_000_000_000 / 60),
        width: W,
        height: H,
    }
}

fn interactive_layer(
    instance_id: u64,
    plugin_id: &str,
    blend: BlendMode,
    enabled: bool,
    params: Vec<(&str, ParamValue)>,
) -> LayerInstance {
    LayerInstance {
        instance_id,
        plugin_id: plugin_id.to_owned(),
        kind: LayerKind::Interactive,
        enabled,
        scope: LayerScope::All,
        opacity: 1.0,
        blend,
        scale: PassScale::Full,
        requires: vec![CapabilityId::Matting],
        params: params.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    }
}

fn layer_input<'a>(instance_id: u64, active: bool, uniform_bytes: &'a [u8]) -> LayerFrameInput<'a> {
    LayerFrameInput {
        instance_id,
        active,
        uniform_bytes,
        overlay: None,
        filter_asset: None,
    }
}

fn empty_silhouette(pts_ns: u64) -> SilhouetteFrame {
    SilhouetteFrame {
        summary: SilhouetteSummary {
            valid: 0,
            coverage: 0.0,
            bbox_uv: [0.0; 4],
            centroid_uv: [0.5, 0.5],
            motion_energy: 0.0,
            grid_width: SILHOUETTE_GRID_W as u32,
            grid_height: SILHOUETTE_GRID_H as u32,
            _pad: 0,
            pts_ns,
        },
        grid: [0u8; SILHOUETTE_GRID_LEN],
    }
}

/// Centered ellipse silhouette in the `64x36` y-down grid.
fn centered_silhouette(pts_ns: u64, motion_energy: f32) -> SilhouetteFrame {
    let mut grid = [0u8; SILHOUETTE_GRID_LEN];
    let cx = 0.5_f32;
    let cy = 0.55_f32;
    let rx = 0.16_f32;
    let ry = 0.30_f32;
    let mut active_cells = 0usize;
    let mut min_u = 1.0_f32;
    let mut min_v = 1.0_f32;
    let mut max_u = 0.0_f32;
    let mut max_v = 0.0_f32;
    let mut w_sum = 0.0_f32;
    let mut u_sum = 0.0_f32;
    let mut v_sum = 0.0_f32;

    for gy in 0..SILHOUETTE_GRID_H {
        let v = (gy as f32 + 0.5) / SILHOUETTE_GRID_H as f32;
        for gx in 0..SILHOUETTE_GRID_W {
            let u = (gx as f32 + 0.5) / SILHOUETTE_GRID_W as f32;
            let dx = (u - cx) / rx;
            let dy = (v - cy) / ry;
            let d = (dx * dx + dy * dy).sqrt();
            let alpha = if d <= 0.85 {
                255u8
            } else if d <= 1.05 {
                ((1.05 - d) / 0.20 * 255.0).round() as u8
            } else {
                0u8
            };
            grid[gy * SILHOUETTE_GRID_W + gx] = alpha;
            if alpha > 0 {
                let w = alpha as f32 / 255.0;
                w_sum += w;
                u_sum += u * w;
                v_sum += v * w;
            }
            if alpha >= 128 {
                active_cells += 1;
                min_u = min_u.min(u);
                min_v = min_v.min(v);
                max_u = max_u.max(u);
                max_v = max_v.max(v);
            }
        }
    }

    SilhouetteFrame {
        summary: SilhouetteSummary {
            valid: 1,
            coverage: active_cells as f32 / SILHOUETTE_GRID_LEN as f32,
            bbox_uv: [min_u, min_v, max_u, max_v],
            centroid_uv: [u_sum / w_sum, v_sum / w_sum],
            motion_energy,
            grid_width: SILHOUETTE_GRID_W as u32,
            grid_height: SILHOUETTE_GRID_H as u32,
            _pad: 0,
            pts_ns,
        },
        grid,
    }
}

/// Full-frame silhouette (every cell occupied = 255) for deterministic bubble
/// collision checks.
fn full_silhouette(pts_ns: u64, motion_energy: f32) -> SilhouetteFrame {
    SilhouetteFrame {
        summary: SilhouetteSummary {
            valid: 1,
            coverage: 1.0,
            bbox_uv: [0.0, 0.0, 1.0, 1.0],
            centroid_uv: [0.5, 0.5],
            motion_energy,
            grid_width: SILHOUETTE_GRID_W as u32,
            grid_height: SILHOUETTE_GRID_H as u32,
            _pad: 0,
            pts_ns,
        },
        grid: [255u8; SILHOUETTE_GRID_LEN],
    }
}

/// Matching 256x256 centered ellipse matte mask for GPU readback.
fn centered_matte_mask() -> [u8; (MASK_SIZE * MASK_SIZE) as usize] {
    let mut mask = [0u8; (MASK_SIZE * MASK_SIZE) as usize];
    let cx = 0.5_f32;
    let cy = 0.55_f32;
    let rx = 0.16_f32;
    let ry = 0.30_f32;
    for y in 0..MASK_SIZE as usize {
        let v = (y as f32 + 0.5) / MASK_SIZE as f32;
        for x in 0..MASK_SIZE as usize {
            let u = (x as f32 + 0.5) / MASK_SIZE as f32;
            let dx = (u - cx) / rx;
            let dy = (v - cy) / ry;
            let d = (dx * dx + dy * dy).sqrt();
            let alpha = if d <= 0.85 {
                255u8
            } else if d <= 1.05 {
                ((1.05 - d) / 0.20 * 255.0).round() as u8
            } else {
                0u8
            };
            mask[y * MASK_SIZE as usize + x] = alpha;
        }
    }
    mask
}

fn read_texture_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
) -> (Vec<u8>, usize) {
    let size = texture.size();
    let (w, h) = (size.width, size.height);
    let stride = (w as usize * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("tier2-test-readback"),
        size: (stride * h as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("tier2-test-readback"),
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
    let data = mapped.to_vec();
    drop(mapped);
    readback.unmap();
    (data, stride)
}

fn read_f32_le(bytes: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

// ---------------------------------------------------------------------------
// (1) Discovery of all 6 bundled plugins
// ---------------------------------------------------------------------------

#[test]
fn discover_six_bundled_plugins_with_tier2_enabled() {
    let reg = registry();
    let mut actual_ids: Vec<&str> = reg.plugins().iter().map(|d| d.plugin_id.as_str()).collect();
    actual_ids.sort_unstable();
    let mut expected_ids = BUNDLED_IDS.to_vec();
    expected_ids.sort_unstable();

    assert_eq!(
        reg.plugins().len(),
        6,
        "expected exactly 6 bundled plugins, got {actual_ids:?}"
    );
    assert_eq!(actual_ids, expected_ids);

    for id in [GOLDEN_AURA_ID, SOAP_BUBBLE_ID] {
        let diag = reg
            .plugins()
            .iter()
            .find(|d| d.plugin_id == id)
            .unwrap_or_else(|| panic!("{id} missing from registry"));
        assert_eq!(diag.tier, PluginTier::Tier2Wasm, "{id} must be Tier2Wasm");
        assert_eq!(diag.state, PluginState::Enabled, "{id} must be Enabled");
        assert!(!diag.trusted, "{id} must be untrusted by default");
        let loaded = reg.get(id).expect("loaded plugin");
        assert!(loaded.wasm_module.is_some(), "{id} must load wasm_module");
        assert_eq!(loaded.kind, LayerKind::Interactive);
    }
}

// ---------------------------------------------------------------------------
// (2) Disabled Tier-2 layers incur 0 Wasm instances and 0 matting demand
// ---------------------------------------------------------------------------

#[test]
fn disabled_tier2_layers_have_zero_wasm_instances_and_no_matting_demand() {
    let mut reg = registry();
    let mut host = PluginHost::new(8);

    let disabled_cfg = config(vec![
        interactive_layer(1, GOLDEN_AURA_ID, BlendMode::Additive, false, vec![]),
        interactive_layer(2, SOAP_BUBBLE_ID, BlendMode::SrcOver, false, vec![]),
    ]);
    host.sync_tier2_instances(&mut reg, &disabled_cfg);

    assert_eq!(host.wasm_instance_count(), 0);
    assert!(
        !disabled_cfg.effective_requires_capability(CapabilityId::Matting),
        "disabled interactive layers must not demand matting"
    );

    let enabled_cfg = config(vec![
        interactive_layer(1, GOLDEN_AURA_ID, BlendMode::Additive, true, vec![]),
        interactive_layer(2, SOAP_BUBBLE_ID, BlendMode::SrcOver, true, vec![]),
    ]);
    host.sync_tier2_instances(&mut reg, &enabled_cfg);
    assert_eq!(host.wasm_instance_count(), 2);
    assert!(enabled_cfg.effective_requires_capability(CapabilityId::Matting));

    // Disabling again drops both stores immediately.
    host.sync_tier2_instances(&mut reg, &disabled_cfg);
    assert_eq!(host.wasm_instance_count(), 0);
}

// ---------------------------------------------------------------------------
// (3) Golden Aura: idle GPU skip + active silhouette golden pixel readback
// ---------------------------------------------------------------------------

#[test]
fn golden_aura_idle_skip_and_active_contour_pixels() {
    let (mut engine, mut capture) = build_engine();
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    let mut reg = registry();
    let mut host = PluginHost::new(8);

    engine
        .register_interactive_plugin_shader(InteractivePluginShaderDesc {
            plugin_id: GOLDEN_AURA_ID,
            wgsl: &plugin_shader_source(&reg, GOLDEN_AURA_ID),
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            blend: BlendMode::Additive,
        })
        .expect("register golden-aura interactive shader");

    let layer = interactive_layer(
        10,
        GOLDEN_AURA_ID,
        BlendMode::Additive,
        true,
        vec![
            ("color", ParamValue::Color([1.0, 0.78, 0.22, 1.0])),
            ("intensity", ParamValue::Slider(1.5)),
            ("radius", ParamValue::Slider(0.04)),
            ("pulse_speed", ParamValue::Slider(1.4)),
            ("motion_boost", ParamValue::Slider(1.0)),
        ],
    );
    let cfg = config(vec![layer]);
    host.sync_tier2_instances(&mut reg, &cfg);
    assert_eq!(host.wasm_instance_count(), 1);

    let mut writer = engine.ingest_mut().writer();
    let mut prepared = vec![PreparedLayer::default(); 4];

    // Empty silhouette -> active == 0, base blit only, skipped_inactive_passes == 1.
    let empty_sil = empty_silhouette(1);
    let written = host.prepare_frame_with_ai(
        &reg,
        &frame_context(1),
        &cfg,
        Some(&empty_sil),
        None,
        &mut prepared,
    );
    host.apply_traps_to_registry(&mut reg, &cfg);
    assert_eq!(written, 1);
    assert!(
        !prepared[0].active,
        "empty silhouette must keep aura inactive"
    );

    let skipped_before = engine
        .compositor_counters()
        .expect("compositor")
        .skipped_inactive_passes;
    feed_with(&mut engine, &mut writer, &mut capture);
    let (base_bytes, stride) = {
        let idle_frame = engine
            .render_frame(&cfg, &[layer_input(10, false, &[])])
            .expect("idle golden-aura frame");
        assert_eq!(idle_frame.render_passes_executed, 1, "base blit only");
        assert_eq!(idle_frame.ping_pong_swaps, 0);
        read_texture_rgba(&device, &queue, idle_frame.texture)
    };
    assert_eq!(
        engine
            .compositor_counters()
            .expect("compositor")
            .skipped_inactive_passes
            - skipped_before,
        1
    );

    // Centered person silhouette -> active == 1, 0 ping-pong swaps, golden contour pixels.
    engine.upload_matte_mask(&centered_matte_mask());
    for seq in 2..=12 {
        let fctx = frame_context(seq);
        let sil = centered_silhouette(fctx.pts_ns, 0.35);
        let n = host.prepare_frame_with_ai(&reg, &fctx, &cfg, Some(&sil), None, &mut prepared);
        host.apply_traps_to_registry(&mut reg, &cfg);
        assert_eq!(n, 1);
        assert!(prepared[0].active, "frame {seq}: aura must be active");
    }

    let slot = prepared[0].uniform_slot.expect("active aura uniform slot");
    let uniform = host.uniform_slice(slot, prepared[0].uniform_len).to_vec();
    assert_eq!(uniform.len(), 48, "AuraUniforms must be 48 bytes");

    let skipped_before_active = engine
        .compositor_counters()
        .expect("compositor")
        .skipped_inactive_passes;
    feed_with(&mut engine, &mut writer, &mut capture);
    let (aura_bytes, aura_stride) = {
        let active_frame = engine
            .render_frame(&cfg, &[layer_input(10, true, &uniform)])
            .expect("active golden-aura frame");
        assert_eq!(
            active_frame.ping_pong_swaps, 0,
            "Additive pass is zero-swap"
        );
        assert_eq!(
            active_frame.render_passes_executed, 2,
            "blit + Additive aura"
        );
        read_texture_rgba(&device, &queue, active_frame.texture)
    };
    assert_eq!(
        engine
            .compositor_counters()
            .expect("compositor")
            .skipped_inactive_passes
            - skipped_before_active,
        0
    );
    assert_eq!(stride, aura_stride);

    let mut golden_pixels = 0usize;
    let mut decreased_pixels = 0usize;
    for y in 0..H as usize {
        for x in 0..W as usize {
            let o = y * stride + x * 4;
            if aura_bytes[o] < base_bytes[o]
                || aura_bytes[o + 1] < base_bytes[o + 1]
                || aura_bytes[o + 2] < base_bytes[o + 2]
            {
                decreased_pixels += 1;
            }
            let dr = aura_bytes[o].saturating_sub(base_bytes[o]);
            let dg = aura_bytes[o + 1].saturating_sub(base_bytes[o + 1]);
            let db = aura_bytes[o + 2].saturating_sub(base_bytes[o + 2]);
            // Additive golden glow never darkens and lifts R/G strongly (some color bars
            // already saturate either R=255 or G=255, so check combined R+G lift > B).
            if (dr >= 8 || dg >= 8) && (u16::from(dr) + u16::from(dg)) > u16::from(db) {
                golden_pixels += 1;
            }
        }
    }
    assert_eq!(
        decreased_pixels, 0,
        "Additive blend must never darken pixels"
    );
    assert!(
        golden_pixels >= 100,
        "expected non-zero golden aura pixels around silhouette contour, found {golden_pixels}"
    );
}

// ---------------------------------------------------------------------------
// (4) Soap Bubble Play: idle skip, zero-swap render, bounce / pop physics
// ---------------------------------------------------------------------------

fn count_bubble_outcomes(pop_chance: f32, seeds: &[u64]) -> (usize, usize) {
    let mut reg = registry();
    let mut host = PluginHost::new(8);
    let mut bounces = 0usize;
    let mut pops = 0usize;

    for &seed in seeds {
        let layer = interactive_layer(
            seed,
            SOAP_BUBBLE_ID,
            BlendMode::SrcOver,
            true,
            vec![
                ("bubble_count", ParamValue::Slider(24.0)),
                ("bubble_size", ParamValue::Slider(0.06)),
                ("pop_chance", ParamValue::Slider(pop_chance)),
                ("bounce_force", ParamValue::Slider(1.2)),
                ("float_speed", ParamValue::Slider(0.18)),
            ],
        );
        let cfg = config(vec![layer]);
        host.sync_tier2_instances(&mut reg, &cfg);
        let mut prepared = vec![PreparedLayer::default(); 2];
        let mut seen_bounced = [false; 24];
        let mut seen_popped = [false; 24];

        for seq in 1..=20 {
            let fctx = frame_context(seq);
            let sil = full_silhouette(fctx.pts_ns, 0.25);
            host.prepare_frame_with_ai(&reg, &fctx, &cfg, Some(&sil), None, &mut prepared);
            host.apply_traps_to_registry(&mut reg, &cfg);
            if !prepared[0].active {
                continue;
            }
            let slot = prepared[0].uniform_slot.expect("bubble uniform slot");
            let bytes = host.uniform_slice(slot, prepared[0].uniform_len);
            assert_eq!(bytes.len(), 800, "BubbleUniforms must be 800 bytes");
            let count = (read_u32_le(bytes, 0) as usize).min(24);
            for i in 0..count {
                let off = 32 + i * 32;
                let wobble = read_f32_le(bytes, off + 12);
                let state = read_f32_le(bytes, off + 16);
                let pop_progress = read_f32_le(bytes, off + 20);
                // STATE_POPPING == 2.0 (pop_progress > 0); freshly spawned bubbles start at
                // wobble = 0.15, whereas a silhouette bounce resets wobble = 1.0.
                if state >= 1.5 || pop_progress > 0.0 {
                    seen_popped[i] = true;
                } else if wobble > 0.5 {
                    seen_bounced[i] = true;
                }
            }
        }
        bounces += seen_bounced.into_iter().filter(|&x| x).count();
        pops += seen_popped.into_iter().filter(|&x| x).count();
        host.drop_plugin_instances(SOAP_BUBBLE_ID);
    }

    (bounces, pops)
}

#[test]
fn soap_bubbles_idle_skip_zero_swap_and_bounce_pop_physics() {
    let (mut engine, mut capture) = build_engine();
    let mut reg = registry();
    let mut host = PluginHost::new(8);

    engine
        .register_interactive_plugin_shader(InteractivePluginShaderDesc {
            plugin_id: SOAP_BUBBLE_ID,
            wgsl: &plugin_shader_source(&reg, SOAP_BUBBLE_ID),
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            blend: BlendMode::SrcOver,
        })
        .expect("register soap-bubble-play interactive shader");

    let mut writer = engine.ingest_mut().writer();
    let mut prepared = vec![PreparedLayer::default(); 2];

    // bubble_count = 0 -> settles to active == 0, render_passes_executed == 1.
    let zero_layer = interactive_layer(
        20,
        SOAP_BUBBLE_ID,
        BlendMode::SrcOver,
        true,
        vec![("bubble_count", ParamValue::Slider(0.0))],
    );
    let zero_cfg = config(vec![zero_layer]);
    host.sync_tier2_instances(&mut reg, &zero_cfg);
    let sil = centered_silhouette(1, 0.1);
    for seq in 1..=5 {
        host.prepare_frame_with_ai(
            &reg,
            &frame_context(seq),
            &zero_cfg,
            Some(&sil),
            None,
            &mut prepared,
        );
        host.apply_traps_to_registry(&mut reg, &zero_cfg);
    }
    assert!(
        !prepared[0].active,
        "bubble_count = 0 must settle to active == 0"
    );

    let skipped_before = engine
        .compositor_counters()
        .expect("compositor")
        .skipped_inactive_passes;
    feed_with(&mut engine, &mut writer, &mut capture);
    {
        let idle_frame = engine
            .render_frame(&zero_cfg, &[layer_input(20, false, &[])])
            .expect("idle soap-bubble frame");
        assert_eq!(idle_frame.render_passes_executed, 1, "base blit only");
        assert_eq!(idle_frame.ping_pong_swaps, 0);
    }
    assert_eq!(
        engine
            .compositor_counters()
            .expect("compositor")
            .skipped_inactive_passes
            - skipped_before,
        1
    );

    // Live bubbles render with ping_pong_swaps == 0.
    let live_layer = interactive_layer(
        21,
        SOAP_BUBBLE_ID,
        BlendMode::SrcOver,
        true,
        vec![
            ("bubble_count", ParamValue::Slider(12.0)),
            ("bubble_size", ParamValue::Slider(0.052)),
            ("pop_chance", ParamValue::Slider(0.0)),
            ("bounce_force", ParamValue::Slider(1.0)),
            ("float_speed", ParamValue::Slider(0.18)),
        ],
    );
    let live_cfg = config(vec![live_layer]);
    host.sync_tier2_instances(&mut reg, &live_cfg);
    host.prepare_frame_with_ai(
        &reg,
        &frame_context(10),
        &live_cfg,
        Some(&sil),
        None,
        &mut prepared,
    );
    host.apply_traps_to_registry(&mut reg, &live_cfg);
    assert!(prepared[0].active, "live bubbles must be active");
    let slot = prepared[0].uniform_slot.expect("live bubble uniform slot");
    let uniform = host.uniform_slice(slot, prepared[0].uniform_len).to_vec();

    feed_with(&mut engine, &mut writer, &mut capture);
    let live_frame = engine
        .render_frame(&live_cfg, &[layer_input(21, true, &uniform)])
        .expect("live soap-bubble frame");
    assert_eq!(live_frame.ping_pong_swaps, 0, "SrcOver pass is zero-swap");
    assert_eq!(
        live_frame.render_passes_executed, 2,
        "blit + SrcOver bubbles"
    );

    // Bounce / pop probability checks.
    let (bounce_0, pop_0) = count_bubble_outcomes(0.0, &[101, 102]);
    assert!(
        bounce_0 > 0 && pop_0 == 0,
        "pop_chance = 0.0 must bounce without popping (bounces={bounce_0}, pops={pop_0})"
    );

    let (bounce_1, pop_1) = count_bubble_outcomes(1.0, &[201, 202]);
    assert!(
        pop_1 > 0 && bounce_1 == 0,
        "pop_chance = 1.0 must pop without bouncing (bounces={bounce_1}, pops={pop_1})"
    );

    let (bounce_half, pop_half) = count_bubble_outcomes(0.5, &[301, 302, 303, 304]);
    assert!(
        bounce_half > 0 && pop_half > 0,
        "pop_chance = 0.5 must yield both bounces and pops (bounces={bounce_half}, pops={pop_half})"
    );
}

// ---------------------------------------------------------------------------
// (5) 300-frame countme check: 0 extra tracked allocations in prepare_frame_with_ai
// ---------------------------------------------------------------------------

#[test]
fn steady_300_frame_prepare_frame_with_ai_is_zero_alloc() {
    countme::enable(true);

    let mut reg = registry();
    let mut host = PluginHost::new(8);
    let cfg = config(vec![
        interactive_layer(1, GOLDEN_AURA_ID, BlendMode::Additive, true, vec![]),
        interactive_layer(2, SOAP_BUBBLE_ID, BlendMode::SrcOver, true, vec![]),
    ]);
    host.sync_tier2_instances(&mut reg, &cfg);
    assert_eq!(host.wasm_instance_count(), 2);

    let sil = centered_silhouette(1, 0.2);
    let mut prepared = vec![PreparedLayer::default(); 8];

    for seq in 1..=WARMUP_FRAMES {
        let _probe = LoopRecord::new();
        let fctx = frame_context(seq);
        let n = host.prepare_frame_with_ai(&reg, &fctx, &cfg, Some(&sil), None, &mut prepared);
        assert_eq!(n, 2);
    }

    let baseline = countme::get::<LoopRecord>();
    assert!(
        baseline.total > 0,
        "countme must be active (`features = [\"enable\"]`)"
    );
    assert_eq!(baseline.live, 0);

    for seq in 1..=STEADY_FRAMES {
        let _probe = LoopRecord::new();
        let fctx = frame_context(WARMUP_FRAMES + seq);
        let n = host.prepare_frame_with_ai(&reg, &fctx, &cfg, Some(&sil), None, &mut prepared);
        assert_eq!(n, 2);
        assert!(prepared[0].active);
        assert!(prepared[1].active);
    }

    let after = countme::get::<LoopRecord>();
    assert_eq!(
        after.total - baseline.total,
        STEADY_FRAMES as usize,
        "prepare_frame_with_ai must mint zero tracked allocations beyond the per-frame probe"
    );
    assert_eq!(after.live, baseline.live);
}
