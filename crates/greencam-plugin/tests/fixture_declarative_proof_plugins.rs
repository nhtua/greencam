//! M4 Task 8 / Checkpoint 3 named exit test (plan.md §4 Task 8, spec.md §7 & §9):
//! the OS-blind headless E2E through the full declarative chain. The two
//! first-party proof bundles under `plugins/` discover, load, and render real
//! pixels through `PluginHost` + `RenderEngine`, with every spec §7 clause
//! asserted here:
//!
//! (a) discovery of `tint-color.gcplug` + `image-sticker.gcplug` from the
//!     workspace `plugins/` dir — `PluginState::Enabled`, host-derived
//!     `trusted == false`, and `PluginHost::wasm_instance_count() == 0`
//!     (0.0 ms Wasm overhead, AM-32);
//! (b) OPEN-8: `verify_uniform_limits` accepts the live headless adapter and
//!     the `UniformLimitReport` carries the frozen ceilings (spec §5.6C);
//! (c) pixel verification: `tint.wgsl` registered via
//!     `register_filter_plugin_shader` renders the manifest tint at `All` /
//!     `BackgroundOnly` / `ForegroundOnly` (mask-driven) and `PassScale::Half`;
//!     `image-sticker` renders badge.png (transparent border preserved, no dark
//!     fringe), frame.jpg (opaque), and pulse.gif (slice 0 @ 0 ms vs slice 1 @
//!     250 ms differ); `PersonCutout` depth ordering (AM-30); two consecutive
//!     sticker instances batch into one pass / zero swaps (AM-28); AM-27
//!     uniform-overrun rejection counted by the compositor;
//! (d) M3 `OutputReadbackRing` (YUYV) delivers valid readback frames with both
//!     plugins active;
//! (e) a simulated device loss quarantines `tint-color` while the sticker
//!     assets re-decode from disk, and `unquarantine_shader` restores it;
//! (f) a 300-frame steady-state loop over `PluginHost::prepare_frame` +
//!     `RenderEngine::render_frame`, measured by a per-frame `countme` probe
//!     protocol: growth is exactly one token per frame, so the measured path
//!     mints zero tracked allocations beyond the probe's own recording.
//!
//! Pixel-probe helpers are minimal local adaptations of the `greencam-gpu`
//! test-suite patterns (they are not exported); `wgpu` is a test-only
//! dev-dependency of this crate — runtime deps stay core/serde/toml/naga per
//! spec §8. No display server, no platform cfgs: OS-blind headless.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use greencam_core::{
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, MatteEdge, OutputPreset, ParamValue,
        PassScale, PipelineConfig,
    },
    Capture, CaptureReq, FrameContext, FrameFormat, FrameLayout, HostError, MockCapture,
    YuvColorSpace, MAX_UNIFORM_BYTES,
};
use greencam_gpu::{
    compositor::{FilterPluginShaderDesc, LayerCompositor, LayerFrameInput, OverlayInstanceInput},
    ingest::{create_camera_base_texture, CaptureIngestWriter, GpuContext, IngestPipeline},
    limits::{GpuLimits, ShaderHealth},
    matte::{MattePipeline, MASK_SIZE},
    output::{OutputReadbackReader, RingConfig},
    recovery::{RenderEngine, RenderError},
    texture::{select_gif_slice, AssetSource, TextureHandle, TextureManager},
    verify_uniform_limits,
};
use greencam_plugin::{state::PluginState, PluginHost, PluginRegistry, PreparedLayer};

/// Workspace-root `plugins/` directory (this crate lives at
/// `<root>/crates/greencam-plugin`), same convention as `proof_plugins_load.rs`.
const PLUGINS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins");

const TINT_ID: &str = "tint-color";
const STICKER_ID: &str = "image-sticker";
const GREEN_BACKDROP_ID: &str = "green-backdrop";
const VIRTUAL_BG_ID: &str = "virtual-background";
const PROOF_PLUGINS: [&str; 4] = [TINT_ID, STICKER_ID, GREEN_BACKDROP_ID, VIRTUAL_BG_ID];

/// P360 output: 640x360 keeps headless readback buffers small and matches the
/// capture dimensions 1:1 (no aspect scaling in the probe path).
const W: u32 = 640;
const H: u32 = 360;

const WARMUP_FRAMES: u64 = 3;
const STEADY_FRAMES: u64 = 300;

/// Manifest-declared tint override used by every pixel probe: `color`
/// `[0.5, 0.5, 1.0, 1.0]` (linear multiplier, `tint.wgsl` applies it directly)
/// with `strength = 1.0` and layer opacity 1.0 → lerp amount 1.0 wherever the
/// scope weight is 1.0.
const TINT_COLOR: [f32; 4] = [0.5, 0.5, 1.0, 1.0];

/// `MockCapture::fixed()` paints 8 vertical 80 px bars: bar3 green
/// `[0,255,0]` spans x∈[240,320), bar5 red `[255,0,0]` spans x∈[400,480).
/// Probe x-coordinates stay safely inside the mask half-boundary under any
/// linear screen→256²-mask mapping: 250 → mask x 100 (<128, person),
/// 440 → mask x 176 (≥128, background).
const PERSON_PX: (u32, u32) = (250, 180); // bar3 green, mask = 255
const BG_PX: (u32, u32) = (440, 180); // bar5 red, mask = 0

/// Expected pixels after the full tint at amount 1.0 (IEC 61966-2-1 sRGB
/// round-trip in `tint.wgsl`): the tint MULTIPLIES the linear source, so
/// green bar3 × linear tint (0.5,0.5,1.0) → (0, 0.5, 0) → srgb(0.5)·255 ≈ 188
/// on green only; red bar5 × tint → (0.5, 0, 0) → 188 on red only.
const PERSON_TINTED: [u8; 4] = [0, 188, 0, 255];
const BG_TINTED: [u8; 4] = [188, 0, 0, 255];
const RAW_PERSON: [u8; 4] = [0, 255, 0, 255]; // bar3 green, untouched
const RAW_BG: [u8; 4] = [255, 0, 0, 255]; // bar5 red, untouched
/// bar0 white × full tint: (1,1,1)·(0.5,0.5,1.0) → srgb(0.5)·255 ≈ 188 on
/// red+green, blue stays 255. Probed through the badge's transparent border.
const WHITE_TINTED: [u8; 4] = [188, 188, 255, 255];

/// badge.png probes (32² asset stretched fullscreen, 20 px/texel in x):
/// the transparent 2×2 block at texel (0,0) and the uniform opaque 2×2 block
/// at texel (2,2) = Tailwind green-500 `(34,197,94)`. Probe screen coordinates
/// sit inside those blocks, so the linear overlay sampler blends only equal
/// texels — the expected value is exact regardless of filtering.
const BADGE_TRANSPARENT_PX: (u32, u32) = (10, 10); // texel (0,0), alpha 0
const BADGE_TRANSPARENT_EXPECTED: [u8; 4] = [255, 255, 255, 255]; // bar0 white shows through
const BADGE_OPAQUE_PX: (u32, u32) = (60, 34); // texel (2,2)-(3,3) block
const BADGE_OPAQUE_EXPECTED: [u8; 4] = [34, 197, 94, 255];

/// frame.jpg probe: near-uniform 2×2 block at texel (22,14) = `(147,75,95)`
/// (JPEG neighbours within ±2/channel; tolerance 6 absorbs the blend).
const JPEG_PX: (u32, u32) = (460, 168);
const JPEG_EXPECTED: [u8; 4] = [147, 75, 95, 255];

/// pulse.gif probe: uniform 2×2 opaque block at texel (7,2); slice 0 is cyan,
/// slice 1 magenta (delays [200, 200] ms → 0 ms selects slice 0, 250 ms slice 1).
const GIF_PX: (u32, u32) = (160, 33);
const GIF_SLICE0_EXPECTED: [u8; 4] = [0, 255, 255, 255];
const GIF_SLICE1_EXPECTED: [u8; 4] = [255, 0, 255, 255];

/// M5-UX-T3 / UX-02 custom-file sticker probes: a generated 32×18 straight-alpha
/// RGBA PNG stretched fullscreen = exactly 20 px/texel on both axes. Regions:
/// texel cols 0..7 alpha 0, cols 8..15 `(128,64,192)` at alpha 128, cols 16..31
/// opaque Tailwind green-500. Every probe sits at a uniform-region center, so
/// linear filtering samples one exact texel.
/// alpha-0 at screen (10,10) → texel (0,0) over bar0 white: exact passthrough.
const CUSTOM_TRANSPARENT_PX: (u32, u32) = (10, 10);
const CUSTOM_TRANSPARENT_EXPECTED: [u8; 4] = [255, 255, 255, 255];
/// alpha-128 at screen (250,190) → texel col 12 over bar3 green. Chain:
/// premultiply (93,45,141) sRGB bytes → hardware sRGB sample → LINEAR SrcOver
/// onto green → re-encode on the `Rgba8UnormSrgb` target = (93,192,141). An
/// sRGB-space blend (the fringe defect class) would land G≈172 instead — the
/// 20-unit gap is what tol 6 pins.
const CUSTOM_SEMI_PX: (u32, u32) = (250, 190);
const CUSTOM_SEMI_EXPECTED: [u8; 4] = [93, 192, 141, 255];
/// alpha-255 at screen (470,170) → texel (23,8): premultiply skips fully-opaque
/// texels, so the asset color lands exactly.
const CUSTOM_OPAQUE_PX: (u32, u32) = (470, 170);
const CUSTOM_OPAQUE_EXPECTED: [u8; 4] = [34, 197, 94, 255];

fn plugin_asset_path(relative: &str) -> PathBuf {
    Path::new(PLUGINS_DIR).join(relative)
}

fn badge_path() -> PathBuf {
    plugin_asset_path("image-sticker.gcplug/assets/badge.png")
}

fn frame_jpeg_path() -> PathBuf {
    plugin_asset_path("image-sticker.gcplug/assets/frame.jpg")
}

fn pulse_gif_path() -> PathBuf {
    plugin_asset_path("image-sticker.gcplug/assets/pulse.gif")
}

/// Writes the generated 32×18 straight-alpha custom sticker PNG (region layout
/// in [`CUSTOM_TRANSPARENT_PX`]) to a unique temp file and returns its path, so
/// the file-backed `AssetSource::PngFile` decode path runs end to end. Encoding
/// goes through the same `image` crate call greencam-gpu's tests use, so the
/// PNG round-trip is byte-exact (no binary blob in git — generated in-test).
fn write_custom_sticker_png() -> PathBuf {
    use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
    const CW: u32 = 32;
    const CH: u32 = 18;
    let mut rgba = vec![0u8; (CW * CH * 4) as usize];
    for y in 0..CH as usize {
        for x in 0..CW as usize {
            let (r, g, b, a) = match x {
                0..=7 => (255, 0, 0, 0),       // alpha 0; premultiply zeroes the rgb
                8..=15 => (128, 64, 192, 128), // half-alpha fringe region
                _ => (34, 197, 94, 255),       // opaque Tailwind green-500
            };
            let o = (y * CW as usize + x) * 4;
            rgba[o] = r;
            rgba[o + 1] = g;
            rgba[o + 2] = b;
            rgba[o + 3] = a;
        }
    }
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes)
        .write_image(&rgba, CW, CH, ExtendedColorType::Rgba8)
        .expect("encode custom sticker PNG");
    let path =
        std::env::temp_dir().join(format!("greencam-ux-t3-custom-{}.png", std::process::id()));
    std::fs::write(&path, bytes).expect("write custom sticker PNG");
    path
}

fn headless() -> GpuContext {
    GpuContext::new_headless().expect("headless wgpu context")
}

fn registry() -> PluginRegistry {
    PluginRegistry::discover_from_dirs(&[Path::new(PLUGINS_DIR)])
}

/// The verified WGSL source of the first manifest shader of a discovered
/// plugin — the exact bytes `register_filter_plugin_shader` compiles.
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

// ---------------------------------------------------------------------------
// Layer / input builders
// ---------------------------------------------------------------------------

fn base_layer(id: u64, plugin_id: &str, kind: LayerKind) -> LayerInstance {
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

/// A `tint-color` filter layer carrying the explicit manifest-param override
/// (`color`, `strength`) used by every tint probe.
fn tint_layer(id: u64, scope: LayerScope, scale: PassScale) -> LayerInstance {
    let mut layer = base_layer(id, TINT_ID, LayerKind::Filter);
    layer.scope = scope;
    layer.scale = scale;
    layer.blend = BlendMode::Replace;
    layer.params = vec![
        ("color".to_owned(), ParamValue::Color(TINT_COLOR)),
        ("strength".to_owned(), ParamValue::Slider(1.0)),
    ];
    layer
}

/// An `image-sticker` overlay layer placed fullscreen (position [0,0],
/// size [1,1]) or into the given normalized rect, with the manifest `asset`
/// choice selecting the asset index (0 = badge, 1 = frame, 2 = pulse).
fn sticker_layer(id: u64, asset_choice: i32, position: [f32; 2], size: [f32; 2]) -> LayerInstance {
    let mut layer = base_layer(id, STICKER_ID, LayerKind::Overlay);
    layer.blend = BlendMode::SrcOver;
    layer.params = vec![
        ("asset".to_owned(), ParamValue::Choice(asset_choice)),
        ("position".to_owned(), ParamValue::Vec2(position)),
        ("size".to_owned(), ParamValue::Vec2(size)),
        ("opacity".to_owned(), ParamValue::Slider(1.0)),
        ("visible".to_owned(), ParamValue::Toggle(true)),
    ];
    layer
}

fn fullscreen_sticker(id: u64, asset_choice: i32) -> LayerInstance {
    sticker_layer(id, asset_choice, [0.0, 0.0], [1.0, 1.0])
}

fn person_cutout_layer(id: u64) -> LayerInstance {
    let mut layer = base_layer(id, "", LayerKind::PersonCutout);
    layer.scope = LayerScope::default();
    layer
}

fn config(layers: Vec<LayerInstance>) -> PipelineConfig {
    PipelineConfig {
        layers,
        output_preset: OutputPreset::P360,
        // Band-None matte edge: plugin shaders bind the RAW mask view; a
        // Plugin-only stack never triggers the demand-driven feathered matte.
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

fn rt<'a>(id: u64, uniform: &'a [u8]) -> LayerFrameInput<'a> {
    LayerFrameInput {
        instance_id: id,
        active: true,
        uniform_bytes: uniform,
        overlay: None,
        filter_asset: None,
    }
}

fn rt_overlay(id: u64, asset: u32, array_slice: u32) -> LayerFrameInput<'static> {
    LayerFrameInput {
        instance_id: id,
        active: true,
        uniform_bytes: &[],
        overlay: Some(OverlayInstanceInput {
            asset,
            array_slice,
            rect: [0.0, 0.0, 1.0, 1.0],
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            opacity: 1.0,
        }),
        filter_asset: None,
    }
}

// ---------------------------------------------------------------------------
// Engine harness (mirrors the greencam-gpu test patterns)
// ---------------------------------------------------------------------------

/// Builds a `RenderEngine` over a 640x360 `MockCapture` — the same harness as
/// the device-lost quarantine gate.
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

/// Feeds one capture frame through the engine's (possibly rebuilt) ingest
/// ring, retrying while all staging slots are in flight.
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

/// Polls the asset worker until the handle's slot is Ready on the current
/// device. Bounded: panics after ~10 s.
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

/// Runs the declarative chain (`PluginRegistry` → `PluginHost::prepare_frame`)
/// for a single-layer config and returns the packed uniform bytes for the
/// filter layer — the exact bytes `render_frame` binds, produced by the host,
/// never hand-built.
fn packed_filter_uniform(
    host: &mut PluginHost,
    reg: &PluginRegistry,
    layer: &LayerInstance,
    fctx: &FrameContext,
) -> Vec<u8> {
    let cfg = config(vec![layer.clone()]);
    let mut out = vec![PreparedLayer::default(); 1];
    let written = host.prepare_frame(reg, fctx, &cfg, &mut out);
    assert_eq!(written, 1, "prepare_frame must write one layer");
    let prepared = out[0];
    assert!(prepared.active, "prepared filter layer must be active");
    let slot = prepared
        .uniform_slot
        .expect("filter layer packs a uniform slot");
    host.uniform_slice(slot, prepared.uniform_len).to_vec()
}

/// Same chain for an overlay layer: returns the host-evaluated
/// [`OverlayEval`] (asset index, rect, uv_rect, opacity, active).
fn prepared_overlay_eval(
    host: &mut PluginHost,
    reg: &PluginRegistry,
    layer: &LayerInstance,
    fctx: &FrameContext,
) -> greencam_plugin::uniform::OverlayEval {
    let cfg = config(vec![layer.clone()]);
    let mut out = vec![PreparedLayer::default(); 1];
    let written = host.prepare_frame(reg, fctx, &cfg, &mut out);
    assert_eq!(written, 1, "prepare_frame must write one layer");
    let prepared = out[0];
    assert!(prepared.active, "prepared overlay layer must be active");
    prepared
        .overlay
        .expect("overlay layer evaluates an OverlayEval")
}

// ---------------------------------------------------------------------------
// Pixel probes (local adaptations of the greencam-gpu test helpers)
// ---------------------------------------------------------------------------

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

fn assert_solid(actual: [u8; 4], expected: [u8; 4], tol: u8, what: &str) {
    for c in 0..4 {
        assert!(
            actual[c].abs_diff(expected[c]) <= tol,
            "{what}: channel {c} of {actual:?} not within {tol} of {expected:?}"
        );
    }
}

/// 256x256 mask: `left` for x < 128 (person region), 0 elsewhere — the same
/// matte the greencam-gpu engine tests use.
fn half_mask(left: u8) -> [u8; (MASK_SIZE * MASK_SIZE) as usize] {
    let mut mask = [0u8; (MASK_SIZE * MASK_SIZE) as usize];
    for y in 0..MASK_SIZE as usize {
        for x in 0..(MASK_SIZE / 2) as usize {
            mask[y * MASK_SIZE as usize + x] = left;
        }
    }
    mask
}

/// One tracked probe token per measured frame for the steady-state loop (the
/// `PackProbe` shape in `abi_size_assertions.rs`): `countme` 3.0.1 counts
/// `Count<Self>` token instances per TypeId — NOT arbitrary heap allocations.
/// The (f) loop mints exactly one token per frame and drops it at iteration
/// end, so `total` growth equals the frame count; any per-frame tracked
/// allocation inside the measured region inflates it and reddens the test.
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

// ---------------------------------------------------------------------------
// (a) Discovery + zero-Wasm
// ---------------------------------------------------------------------------

/// (a) Both proof bundles discover from the workspace `plugins/` dir as
/// `Enabled` with host-derived `trusted == false`, instantiate default layers,
/// and the host holds zero Wasm instances (AM-32: 0.0 ms Wasm overhead).
#[test]
fn a_proof_plugins_discover_enabled_untrusted_zero_wasm() {
    let reg = registry();

    assert!(
        reg.plugins().len() >= PROOF_PLUGINS.len(),
        "expected at least the four Tier-1 proof plugins, got {:?}",
        reg.plugins()
            .iter()
            .map(|d| &d.plugin_id)
            .collect::<Vec<_>>()
    );

    let host = PluginHost::new(8);
    assert_eq!(
        host.wasm_instance_count(),
        0,
        "M4 ships zero Wasm instances"
    );

    for plugin_id in PROOF_PLUGINS {
        assert!(reg.is_enabled(plugin_id), "{plugin_id} must be Enabled");
        let diagnostics = reg
            .plugins()
            .iter()
            .find(|d| d.plugin_id == plugin_id)
            .unwrap_or_else(|| panic!("{plugin_id} missing from diagnostics"));
        assert_eq!(diagnostics.state, PluginState::Enabled);
        assert!(
            !diagnostics.trusted,
            "{plugin_id}: trust is host-derived, never author-asserted (AM-4)"
        );
        let loaded = reg
            .get(plugin_id)
            .unwrap_or_else(|| panic!("{plugin_id} did not load"));
        assert!(!loaded.manifest.trusted);
        assert!(
            reg.instantiate_layer(plugin_id, 1).is_some(),
            "{plugin_id} should instantiate a default layer"
        );
        if loaded.kind == LayerKind::Filter {
            let source = plugin_shader_source(&reg, plugin_id);
            assert!(
                !source.is_empty(),
                "{plugin_id}: filter plugins must ship lint-clean WGSL"
            );
        } else {
            assert!(
                loaded.shaders.is_empty(),
                "{plugin_id}: Overlay plugins ship no shaders"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// (b) OPEN-8 uniform limits
// ---------------------------------------------------------------------------

/// (b) OPEN-8 (spec §5.6C): the frozen 65,536 B / 8-shader / 32-layer ceilings
/// verify against the live headless adapter's limits; the report is printed
/// for the PR record.
#[test]
fn open8_verifier_accepts_the_live_headless_adapter() {
    let ctx = headless();
    let report = verify_uniform_limits(&ctx.device().limits(), &GpuLimits::default())
        .expect("OPEN-8 must accept the live headless adapter");

    assert_eq!(report.max_uniform_bytes, MAX_UNIFORM_BYTES);
    assert_eq!(report.max_plugin_shaders, 8);
    assert_eq!(report.max_layers, 32);
    assert!(
        report.device_max_uniform_binding_size >= MAX_UNIFORM_BYTES as u64,
        "adapter binding ceiling must back the frozen uniform ceiling"
    );
    assert!(
        report.device_min_uniform_offset_align.is_power_of_two()
            && MAX_UNIFORM_BYTES.is_multiple_of(report.device_min_uniform_offset_align as usize),
        "frozen ceiling must divide the adapter offset alignment"
    );
    println!("OPEN-8 UniformLimitReport: {report:?}");
}

// ---------------------------------------------------------------------------
// (c) Pixel verification — tint filter through the declarative chain
// ---------------------------------------------------------------------------

/// (c) `tint.wgsl` registered from the discovered bundle renders the manifest
/// tint at `All` / `BackgroundOnly` / `ForegroundOnly` (mask-driven scoping)
/// and at `PassScale::Half`, with uniforms packed by `PluginHost` — the full
/// registry → host → engine chain, no hand-built uniform bytes.
#[test]
fn c_tint_filter_renders_all_scopes_and_half_scale() {
    let (mut engine, mut capture) = build_engine();
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    let reg = registry();
    let mut host = PluginHost::new(8);
    engine.upload_matte_mask(&half_mask(255));
    engine
        .register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: TINT_ID,
            wgsl: &plugin_shader_source(&reg, TINT_ID),
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            has_asset_binding: false,
        })
        .expect("register tint-color from the discovered bundle");
    let mut writer = engine.ingest_mut().writer();
    feed_with(&mut engine, &mut writer, &mut capture);

    let fctx = frame_context(1);

    // Scope All: every pixel carries the tint (weight 1, mask fetch skipped).
    {
        let uniform = packed_filter_uniform(
            &mut host,
            &reg,
            &tint_layer(1, LayerScope::All, PassScale::Full),
            &fctx,
        );
        let cfg = config(vec![tint_layer(1, LayerScope::All, PassScale::Full)]);
        let frame = engine
            .render_frame(&cfg, &[rt(1, &uniform)])
            .expect("All-scope tint frame");
        assert_eq!(
            frame.render_passes_executed, 2,
            "blit + full-res plugin pass"
        );
        assert_eq!(frame.ping_pong_swaps, 1);
        assert_solid(
            pixel(&device, &queue, frame.texture, PERSON_PX.0, PERSON_PX.1),
            PERSON_TINTED,
            4,
            "All scope tints the person-region bar",
        );
        assert_solid(
            pixel(&device, &queue, frame.texture, BG_PX.0, BG_PX.1),
            BG_TINTED,
            4,
            "All scope tints the background-region bar",
        );
    }

    // Scope BackgroundOnly: weight = 1 - person → person region untouched.
    {
        let layer = tint_layer(1, LayerScope::BackgroundOnly, PassScale::Full);
        let uniform = packed_filter_uniform(&mut host, &reg, &layer, &fctx);
        let cfg = config(vec![layer]);
        let frame = engine
            .render_frame(&cfg, &[rt(1, &uniform)])
            .expect("BackgroundOnly tint frame");
        assert_solid(
            pixel(&device, &queue, frame.texture, PERSON_PX.0, PERSON_PX.1),
            RAW_PERSON,
            4,
            "BackgroundOnly must leave the person region raw",
        );
        assert_solid(
            pixel(&device, &queue, frame.texture, BG_PX.0, BG_PX.1),
            BG_TINTED,
            4,
            "BackgroundOnly tints the background region",
        );
    }

    // Scope ForegroundOnly: weight = person → background region untouched.
    {
        let layer = tint_layer(1, LayerScope::ForegroundOnly, PassScale::Full);
        let uniform = packed_filter_uniform(&mut host, &reg, &layer, &fctx);
        let cfg = config(vec![layer]);
        let frame = engine
            .render_frame(&cfg, &[rt(1, &uniform)])
            .expect("ForegroundOnly tint frame");
        assert_solid(
            pixel(&device, &queue, frame.texture, PERSON_PX.0, PERSON_PX.1),
            PERSON_TINTED,
            4,
            "ForegroundOnly tints the person region",
        );
        assert_solid(
            pixel(&device, &queue, frame.texture, BG_PX.0, BG_PX.1),
            RAW_BG,
            4,
            "ForegroundOnly must leave the background region raw",
        );
    }

    // PassScale::Half: the scaled pass runs the scratch down + upsample pair
    // (3 passes, 1 swap) and still lands the tint on solid bars.
    {
        let layer = tint_layer(1, LayerScope::All, PassScale::Half);
        let uniform = packed_filter_uniform(&mut host, &reg, &layer, &fctx);
        let cfg = config(vec![layer]);
        let frame = engine
            .render_frame(&cfg, &[rt(1, &uniform)])
            .expect("Half-scale tint frame");
        assert_eq!(frame.render_passes_executed, 3, "blit + Half down/up pair");
        assert_eq!(frame.ping_pong_swaps, 1);
        assert_solid(
            pixel(&device, &queue, frame.texture, PERSON_PX.0, PERSON_PX.1),
            PERSON_TINTED,
            6,
            "Half-scale pass tints the person region",
        );
        assert_solid(
            pixel(&device, &queue, frame.texture, BG_PX.0, BG_PX.1),
            BG_TINTED,
            6,
            "Half-scale pass tints the background region",
        );
    }
}

// ---------------------------------------------------------------------------
// (c) Pixel verification — sticker overlay assets
// ---------------------------------------------------------------------------

/// (c) `image-sticker` renders all three asset kinds from disk through the
/// declarative chain: badge.png keeps its transparent border (no dark fringe,
/// camera shows through), frame.jpg lands opaque, and pulse.gif slice 0 @ 0 ms
/// differs from slice 1 @ 250 ms (slice chosen via `select_gif_slice` with the
/// asset's decoded delays).
#[test]
fn c_sticker_assets_render_png_jpeg_gif_pixels() {
    let (mut engine, mut capture) = build_engine();
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    let reg = registry();
    let mut host = PluginHost::new(8);

    // Request the three fixture assets from disk (file-backed sources re-decode
    // from disk after a device loss — clause (e) relies on the same requests).
    let badge_handle = engine
        .textures_mut()
        .request_asset(2, AssetSource::PngFile(badge_path()));
    let jpeg_handle = engine
        .textures_mut()
        .request_asset(2, AssetSource::JpegFile(frame_jpeg_path()));
    let gif_handle = engine
        .textures_mut()
        .request_asset(2, AssetSource::GifFile(pulse_gif_path()));
    let badge_ready = wait_asset_ready(&mut engine, &badge_handle);
    let jpeg_ready = wait_asset_ready(&mut engine, &jpeg_handle);
    let gif_ready = wait_asset_ready(&mut engine, &gif_handle);
    let badge_slot = engine
        .register_overlay_asset(&badge_ready)
        .expect("badge overlay registered");
    let jpeg_slot = engine
        .register_overlay_asset(&jpeg_ready)
        .expect("frame overlay registered");
    let gif_slot = engine
        .register_overlay_asset(&gif_ready)
        .expect("pulse overlay registered");

    let mut writer = engine.ingest_mut().writer();
    feed_with(&mut engine, &mut writer, &mut capture);
    let fctx = frame_context(1);

    // badge.png fullscreen: transparent border shows the camera bar through
    // (SrcOver with src alpha 0 is an exact passthrough — no dark fringe),
    // and the opaque block lands the asset color.
    {
        let eval = prepared_overlay_eval(&mut host, &reg, &fullscreen_sticker(1, 0), &fctx);
        assert_eq!(eval.asset_index, 0, "choice 0 resolves to the badge asset");
        let cfg = config(vec![sticker_layer(1, 0, [0.0, 0.0], [1.0, 1.0])]);
        let frame = engine
            .render_frame(
                &cfg,
                &[LayerFrameInput {
                    instance_id: 1,
                    active: true,
                    uniform_bytes: &[],
                    overlay: Some(OverlayInstanceInput {
                        asset: badge_slot,
                        array_slice: 0,
                        rect: eval.rect,
                        uv_rect: eval.uv_rect,
                        opacity: eval.opacity,
                    }),
                    filter_asset: None,
                }],
            )
            .expect("badge frame");
        assert_solid(
            pixel(
                &device,
                &queue,
                frame.texture,
                BADGE_TRANSPARENT_PX.0,
                BADGE_TRANSPARENT_PX.1,
            ),
            BADGE_TRANSPARENT_EXPECTED,
            4,
            "badge transparent border must pass the camera through untouched",
        );
        assert_solid(
            pixel(
                &device,
                &queue,
                frame.texture,
                BADGE_OPAQUE_PX.0,
                BADGE_OPAQUE_PX.1,
            ),
            BADGE_OPAQUE_EXPECTED,
            4,
            "badge opaque block must land the asset color",
        );
    }

    // frame.jpg fullscreen: opaque JPEG lands its decoded texel.
    {
        let eval = prepared_overlay_eval(&mut host, &reg, &fullscreen_sticker(1, 1), &fctx);
        assert_eq!(eval.asset_index, 1, "choice 1 resolves to the frame asset");
        let cfg = config(vec![sticker_layer(1, 1, [0.0, 0.0], [1.0, 1.0])]);
        let frame = engine
            .render_frame(
                &cfg,
                &[LayerFrameInput {
                    instance_id: 1,
                    active: true,
                    uniform_bytes: &[],
                    overlay: Some(OverlayInstanceInput {
                        asset: jpeg_slot,
                        array_slice: 0,
                        rect: eval.rect,
                        uv_rect: eval.uv_rect,
                        opacity: eval.opacity,
                    }),
                    filter_asset: None,
                }],
            )
            .expect("frame.jpg frame");
        assert_solid(
            pixel(&device, &queue, frame.texture, JPEG_PX.0, JPEG_PX.1),
            JPEG_EXPECTED,
            6,
            "opaque JPEG must land its decoded texel",
        );
    }

    // pulse.gif: slice selection from the decoded delays — 0 ms → slice 0
    // (cyan), 250 ms → slice 1 (magenta); the two slices must differ.
    {
        let gif_now = engine
            .textures()
            .current_handle(gif_ready.index)
            .expect("pulse still Ready");
        let delays = engine
            .textures()
            .resolve(&gif_now)
            .map(|view| view.delays_ms.to_vec())
            .expect("pulse resolves");
        assert_eq!(delays, vec![200, 200], "fixture GIF delays");
        let slice_at_zero = select_gif_slice(0, &delays);
        let slice_at_250 = select_gif_slice(250, &delays);
        assert_eq!(slice_at_zero, 0);
        assert_eq!(slice_at_250, 1);
        assert_ne!(slice_at_zero, slice_at_250, "GIF slices must differ");

        for (slice, expected) in [
            (slice_at_zero, GIF_SLICE0_EXPECTED),
            (slice_at_250, GIF_SLICE1_EXPECTED),
        ] {
            let eval = prepared_overlay_eval(&mut host, &reg, &fullscreen_sticker(1, 2), &fctx);
            assert_eq!(eval.asset_index, 2, "choice 2 resolves to the pulse asset");
            let cfg = config(vec![sticker_layer(1, 2, [0.0, 0.0], [1.0, 1.0])]);
            let frame = engine
                .render_frame(
                    &cfg,
                    &[LayerFrameInput {
                        instance_id: 1,
                        active: true,
                        uniform_bytes: &[],
                        overlay: Some(OverlayInstanceInput {
                            asset: gif_slot,
                            array_slice: slice,
                            rect: eval.rect,
                            uv_rect: eval.uv_rect,
                            opacity: eval.opacity,
                        }),
                        filter_asset: None,
                    }],
                )
                .expect("pulse frame");
            assert_solid(
                pixel(&device, &queue, frame.texture, GIF_PX.0, GIF_PX.1),
                expected,
                4,
                "GIF slice {slice} must land its texel",
            );
        }
    }
}

/// (c) AM-30: sticker layer ordering against `PersonCutout` — declared after
/// it, it renders in front of the cutout (the person region shows the sticker,
/// not the cut-out camera); declared before it, it renders behind (the person
/// region shows the raw camera over the sticker). (c) AM-28: two consecutive
/// SrcOver sticker instances batch into ONE overlay pass with zero ping-pong
/// swaps, and both assets land (badge top-left, frame bottom-right quadrant).
#[test]
fn c_sticker_depth_ordering_and_batching() {
    let (mut engine, mut capture) = build_engine();
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();

    let badge_handle = engine
        .textures_mut()
        .request_asset(2, AssetSource::PngFile(badge_path()));
    let badge_ready = wait_asset_ready(&mut engine, &badge_handle);
    let badge_slot = engine
        .register_overlay_asset(&badge_ready)
        .expect("badge overlay registered");

    engine.upload_matte_mask(&half_mask(255));
    let mut writer = engine.ingest_mut().writer();
    feed_with(&mut engine, &mut writer, &mut capture);

    // AM-30 baseline: PersonCutout alone.
    let cutout_only = config(vec![person_cutout_layer(1)]);
    let passes_without = {
        let frame = engine
            .render_frame(&cutout_only, &[rt(1, &[])])
            .expect("cutout-only frame");
        frame.render_passes_executed
    };

    // AM-30: sticker declared after the cutout draws on top of it. Probe sits
    // in the person region (mask = 255): the cutout would keep the raw camera
    // bar there, so the badge color proves the sticker drew last.
    {
        let cfg = config(vec![person_cutout_layer(1), fullscreen_sticker(2, 0)]);
        let frame = engine
            .render_frame(&cfg, &[rt(1, &[]), rt_overlay(2, badge_slot, 0)])
            .expect("cutout + sticker frame");
        assert_eq!(
            frame.render_passes_executed,
            passes_without + 1,
            "the sticker adds exactly one batched overlay pass (AM-30)"
        );
        assert_solid(
            pixel(
                &device,
                &queue,
                frame.texture,
                BADGE_OPAQUE_PX.0,
                BADGE_OPAQUE_PX.1,
            ),
            BADGE_OPAQUE_EXPECTED,
            4,
            "a sticker declared after PersonCutout must render in front (AM-30)",
        );
    }

    // AM-30 reverse: a sticker declared BEFORE the cutout renders behind it.
    // The cutout walks last, and its shader mixes the raw camera into the
    // person region (mask = 255 → alpha 1), so the same probe must show the
    // raw bar0 white — not the badge — proving the sticker lost the ordering.
    {
        let cfg = config(vec![fullscreen_sticker(2, 0), person_cutout_layer(1)]);
        let frame = engine
            .render_frame(&cfg, &[rt_overlay(2, badge_slot, 0), rt(1, &[])])
            .expect("sticker + cutout frame");
        assert_eq!(
            frame.render_passes_executed,
            passes_without + 1,
            "the sticker adds exactly one batched overlay pass regardless of position (AM-30)"
        );
        assert_solid(
            pixel(
                &device,
                &queue,
                frame.texture,
                BADGE_OPAQUE_PX.0,
                BADGE_OPAQUE_PX.1,
            ),
            [255, 255, 255, 255], // raw bar0 white: the cutout overwrote the badge
            4,
            "a sticker declared before PersonCutout must render behind it (AM-30)",
        );
    }

    // AM-28: two consecutive SrcOver sticker instances of the SAME asset merge
    // into ONE batched pass with zero swaps (runs split on blend or asset, not
    // on instance count). Instance 1 covers the top-left quadrant, instance 2
    // the bottom-right; the top-right gap must show the raw camera — proving
    // both per-instance rects landed inside the single batch.
    {
        let cfg = config(vec![
            sticker_layer(1, 0, [0.0, 0.0], [0.5, 0.5]),
            sticker_layer(2, 0, [0.5, 0.5], [0.5, 0.5]),
        ]);
        let frame = engine
            .render_frame(
                &cfg,
                &[
                    LayerFrameInput {
                        instance_id: 1,
                        active: true,
                        uniform_bytes: &[],
                        overlay: Some(OverlayInstanceInput {
                            asset: badge_slot,
                            array_slice: 0,
                            rect: [0.0, 0.0, 0.5, 0.5],
                            uv_rect: [0.0, 0.0, 1.0, 1.0],
                            opacity: 1.0,
                        }),
                        filter_asset: None,
                    },
                    LayerFrameInput {
                        instance_id: 2,
                        active: true,
                        uniform_bytes: &[],
                        overlay: Some(OverlayInstanceInput {
                            asset: badge_slot,
                            array_slice: 0,
                            rect: [0.5, 0.5, 0.5, 0.5],
                            uv_rect: [0.0, 0.0, 1.0, 1.0],
                            opacity: 1.0,
                        }),
                        filter_asset: None,
                    },
                ],
            )
            .expect("batched sticker frame");
        assert_eq!(
            frame.render_passes_executed, 2,
            "base blit + ONE batched pass for two consecutive same-asset SrcOver stickers (AM-28)"
        );
        assert_eq!(frame.ping_pong_swaps, 0, "overlay batching must not swap");
        // Instance 1 (top-left quadrant): the badge block (2,2)-(4,4) is
        // uniform, so the bilinear probe at screen (30,17) lands the exact
        // asset color.
        assert_solid(
            pixel(&device, &queue, frame.texture, 30, 17),
            BADGE_OPAQUE_EXPECTED,
            4,
            "batched instance 1 must render in its quadrant",
        );
        // Instance 2 (bottom-right quadrant): the same asset block maps to
        // screen (350,197) under rect [0.5,0.5,0.5,0.5].
        assert_solid(
            pixel(&device, &queue, frame.texture, 350, 197),
            BADGE_OPAQUE_EXPECTED,
            4,
            "batched instance 2 must render in its quadrant",
        );
        // The top-right gap belongs to neither instance: raw camera bar6 blue.
        assert_solid(
            pixel(&device, &queue, frame.texture, 550, 50),
            [0, 0, 255, 255],
            4,
            "the un-covered gap must show the raw camera (per-instance rects)",
        );
    }
}

/// (c) AM-27: a filter-plugin payload over `MAX_UNIFORM_BYTES` is counted by
/// the compositor and the layer is skipped — base blit only, camera pixels
/// untouched, no silent clamp. Uses the real `tint.wgsl` from the discovered
/// bundle over a standalone `LayerCompositor` (the engine does not forward the
/// `uniform_overruns` counter; `LayerCompositor::counters()` owns it).
#[test]
fn c_uniform_overrun_is_counted_and_layer_skipped() {
    let ctx = headless();
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    let mut comp = LayerCompositor::new(&ctx, &matte).expect("LayerCompositor::new");
    let reg = registry();
    comp.register_filter_plugin_shader(FilterPluginShaderDesc {
        plugin_id: TINT_ID,
        wgsl: &plugin_shader_source(&reg, TINT_ID),
        vertex_entry: "vs_main",
        fragment_entry: "fs_main",
        has_asset_binding: false,
    })
    .expect("register tint-color from the discovered bundle");

    let cam = create_camera_base_texture(ctx.device(), W, H);
    // Solid red camera so "untouched" is sharp against any tint output.
    let mut data = vec![0u8; (W as usize * 4) * H as usize];
    for px in data.chunks_mut(4) {
        px.copy_from_slice(&[255, 0, 0, 255]);
    }
    ctx.queue().write_texture(
        cam.as_image_copy(),
        &data,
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

    let cfg = config(vec![tint_layer(1, LayerScope::All, PassScale::Full)]);
    comp.sync_pipelines(&cam, &cfg);

    let oversized = [7u8; MAX_UNIFORM_BYTES + 1];
    let mut enc = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-am27-overrun"),
        });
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
    // Copy the frame's facts before the pixel probe: `frame` holds the
    // mutable borrow of `comp` until its last use.
    let passes = frame.render_passes_executed;
    let swaps = frame.ping_pong_swaps;
    let px = pixel(ctx.device(), ctx.queue(), frame.texture, 320, 180);
    // `frame`'s last use above ends the mutable borrow of `comp`, so the
    // counter probe can follow (same ordering the gpu AM-27 test uses).
    let overruns = comp.counters().uniform_overruns;
    assert_eq!(
        passes, 1,
        "the overrunning plugin layer must be skipped (base blit only)"
    );
    assert_eq!(swaps, 0);
    assert_eq!(
        overruns, 1,
        "an over-ceiling payload must increment uniform_overruns (AM-27)"
    );
    assert_solid(
        px,
        [255, 0, 0, 255],
        2,
        "a skipped plugin layer must leave camera pixels untouched",
    );
}

/// (c) M5-UX-T3 / UX-02 on the CUSTOM-FILE path: the Image Sticker
/// `custom_file` param (`ParamValue::File`) resolves to
/// `OverlayAssetRef::CustomFileParam`, the file decodes through
/// `AssetSource::PngFile`, and the overlay composite keeps premultiplied-linear
/// SrcOver correctness across all three alpha regions — alpha-0 passes the
/// camera through exactly (no black box / dark fringe), alpha-128 blends as
/// LINEAR OVER (an sRGB-space blend would fringe the green bar), alpha-255 stays
/// exact. Mirrors what `pipeline.rs` `request_custom` drives at the session
/// level; this file pins the render-side half of the chain with real pixels.
#[test]
fn c_custom_file_sticker_alpha_regions_render_correctly() {
    let (mut engine, mut capture) = build_engine();
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    let reg = registry();
    let mut host = PluginHost::new(8);

    let custom_path = write_custom_sticker_png();
    let custom_handle = engine
        .textures_mut()
        .request_asset(2, AssetSource::PngFile(custom_path.clone()));
    let custom_ready = wait_asset_ready(&mut engine, &custom_handle);
    let custom_slot = engine
        .register_overlay_asset(&custom_ready)
        .expect("custom-file overlay registered");

    let mut writer = engine.ingest_mut().writer();
    feed_with(&mut engine, &mut writer, &mut capture);
    let fctx = frame_context(1);

    // File param resolution half of the chain: the picked file wins over the
    // bundled `asset` choice exactly as the UI pipeline expects.
    let mut layer = fullscreen_sticker(1, 0);
    layer.params.push((
        "custom_file".to_owned(),
        ParamValue::File(Some(custom_path.clone())),
    ));
    let eval = prepared_overlay_eval(&mut host, &reg, &layer, &fctx);
    assert_eq!(
        eval.asset_source,
        greencam_plugin::uniform::OverlayAssetRef::CustomFileParam(5),
        "the file param must resolve to CustomFileParam(5), not the bundled asset"
    );

    let cfg = config(vec![layer]);
    let frame = engine
        .render_frame(
            &cfg,
            &[LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: &[],
                overlay: Some(OverlayInstanceInput {
                    asset: custom_slot,
                    array_slice: 0,
                    rect: eval.rect,
                    uv_rect: eval.uv_rect,
                    opacity: eval.opacity,
                }),
                filter_asset: None,
            }],
        )
        .expect("custom-file sticker frame");

    // alpha-0: bar0 white passes through EXACTLY — a black box or any fringe
    // at alpha 0 fails this (the UX-02 defect class).
    assert_solid(
        pixel(
            &device,
            &queue,
            frame.texture,
            CUSTOM_TRANSPARENT_PX.0,
            CUSTOM_TRANSPARENT_PX.1,
        ),
        CUSTOM_TRANSPARENT_EXPECTED,
        4,
        "custom-file alpha-0 region must pass the camera through untouched",
    );
    // alpha-128 over bar3 green: linear OVER without fringing (see the probe
    // constants for the derivation and the sRGB-blend discriminator).
    assert_solid(
        pixel(
            &device,
            &queue,
            frame.texture,
            CUSTOM_SEMI_PX.0,
            CUSTOM_SEMI_PX.1,
        ),
        CUSTOM_SEMI_EXPECTED,
        6,
        "custom-file alpha-128 region must blend as linear OVER without fringing",
    );
    // alpha-255: fully-opaque texels skip premultiply — exact asset color.
    assert_solid(
        pixel(
            &device,
            &queue,
            frame.texture,
            CUSTOM_OPAQUE_PX.0,
            CUSTOM_OPAQUE_PX.1,
        ),
        CUSTOM_OPAQUE_EXPECTED,
        4,
        "custom-file alpha-255 region must stay opaque and exact",
    );

    let _ = std::fs::remove_file(&custom_path);
}

// ---------------------------------------------------------------------------
// (d) M3 output readback ring (YUYV) with both plugins active
// ---------------------------------------------------------------------------

/// Pumps the ring until `target_seq` is consumed; asserts the frozen layout,
/// exact byte length, sequence, and the 60 Hz pts stamp. Uses a wall-clock
/// deadline so software GPU CI runners (lavapipe on Linux, WARP on Windows)
/// and Windows timer granularity (15.6 ms) share the same 15 s bound.
fn pump_consume(
    engine: &mut RenderEngine,
    reader: &OutputReadbackReader,
    layout: FrameLayout,
    target_seq: u64,
) -> Vec<u8> {
    let device = engine.ctx().device().clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(ring) = engine.output_ring_mut() {
            ring.poll_and_publish(&device);
        }
        if let Some(consumed) = reader.try_consume(|frame| {
            assert_eq!(frame.layout, layout, "consumed layout");
            assert_eq!(frame.bytes.len(), layout.byte_len(), "consumed byte length");
            (frame.seq.0, frame.pts_ns, frame.bytes.to_vec())
        }) {
            let (seq, pts, bytes) = consumed;
            assert_eq!(seq, target_seq, "consumed sequence");
            // MockCapture stamps pts = seq * (1e9 / fps); the ring must carry
            // the capture pts through untouched.
            assert_eq!(
                pts,
                target_seq * (1_000_000_000 / 60),
                "consumed pts follows the 60 Hz capture period"
            );
            return bytes;
        }
        if Instant::now() >= deadline {
            panic!("readback for seq {target_seq} never published within 15s");
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// (d) The M3 `OutputReadbackRing` delivers valid YUYV readback frames while
/// BOTH plugins are active (tint filter + sticker overlay): layout, byte
/// length, sequence, and pts all carry through, luma is non-zero, and the
/// tinted frame's bytes differ from the passthrough frame's.
#[test]
fn d_output_ring_delivers_yuyv_with_plugins_active() {
    let (mut engine, mut capture) = build_engine();
    let reg = registry();
    let mut host = PluginHost::new(8);

    let badge_handle = engine
        .textures_mut()
        .request_asset(2, AssetSource::PngFile(badge_path()));
    let badge_ready = wait_asset_ready(&mut engine, &badge_handle);
    let badge_slot = engine
        .register_overlay_asset(&badge_ready)
        .expect("badge overlay registered");

    engine.upload_matte_mask(&half_mask(255));
    engine
        .register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: TINT_ID,
            wgsl: &plugin_shader_source(&reg, TINT_ID),
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            has_asset_binding: false,
        })
        .expect("register tint-color");

    let layout = FrameLayout {
        width: W,
        height: H,
        stride_bytes: W * 2, // YUYV: 2 bytes per pixel
        format: FrameFormat::Yuyv,
    };
    let color = YuvColorSpace::for_raw_yuv(H); // 360 rows -> Bt601 Limited
    let reader = engine
        .attach_output(&RingConfig::new(layout, color))
        .expect("attach_output");

    let mut writer = engine.ingest_mut().writer();
    let fctx = frame_context(1);
    let tint_uniform = packed_filter_uniform(
        &mut host,
        &reg,
        &tint_layer(1, LayerScope::All, PassScale::Full),
        &fctx,
    );
    let plugin_cfg = config(vec![
        tint_layer(1, LayerScope::All, PassScale::Full),
        fullscreen_sticker(2, 0),
    ]);

    // Frames 1..=3: both plugins active; every readback must be valid.
    let mut previous: Option<Vec<u8>> = None;
    for seq in 1..=3u64 {
        feed_with(&mut engine, &mut writer, &mut capture);
        {
            let frame = engine
                .render_frame(
                    &plugin_cfg,
                    &[rt(1, &tint_uniform), rt_overlay(2, badge_slot, 0)],
                )
                .expect("plugin frame");
            assert!(!frame.passthrough, "active plugins must not pass through");
        }
        let bytes = pump_consume(&mut engine, &reader, layout, seq);
        assert!(
            bytes.iter().any(|&b| b != 0),
            "seq {seq}: YUYV payload must not be all-zero"
        );
        previous = Some(bytes);
    }

    // Frame 4: passthrough (zero layers) — valid readback too, and its bytes
    // must differ from the tinted frame (the tint actually changed pixels).
    feed_with(&mut engine, &mut writer, &mut capture);
    let passthrough_cfg = config(Vec::new());
    {
        let frame = engine
            .render_frame(&passthrough_cfg, &[])
            .expect("passthrough frame");
        assert!(frame.passthrough, "zero layers must be passthrough");
    }
    let passthrough_bytes = pump_consume(&mut engine, &reader, layout, 4);
    assert_ne!(
        passthrough_bytes,
        previous.expect("previous tinted readback"),
        "tinted and passthrough readbacks must differ"
    );
}

// ---------------------------------------------------------------------------
// (e) Device loss: quarantine + asset re-decode + restore
// ---------------------------------------------------------------------------

/// (e) A simulated `GpuDeviceLost` quarantines the `tint-color` shader while
/// the file-backed sticker assets re-decode from disk onto the rebuilt device
/// (new generations); the quarantined filter is skipped with NO built-in
/// fallback while the sticker keeps rendering, and `unquarantine_shader`
/// restores the tint.
#[test]
fn e_device_lost_quarantines_tint_and_sticker_assets_redecode() {
    let (mut engine, mut capture) = build_engine();
    let reg = registry();
    let mut host = PluginHost::new(8);

    let badge_handle = engine
        .textures_mut()
        .request_asset(2, AssetSource::PngFile(badge_path()));
    let badge_ready = wait_asset_ready(&mut engine, &badge_handle);
    let badge_slot = engine
        .register_overlay_asset(&badge_ready)
        .expect("badge overlay registered");

    engine.upload_matte_mask(&half_mask(255));
    engine
        .register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: TINT_ID,
            wgsl: &plugin_shader_source(&reg, TINT_ID),
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            has_asset_binding: false,
        })
        .expect("register tint-color");

    let mut writer = engine.ingest_mut().writer();
    feed_with(&mut engine, &mut writer, &mut capture);

    let fctx = frame_context(1);
    let tint_uniform = packed_filter_uniform(
        &mut host,
        &reg,
        &tint_layer(1, LayerScope::All, PassScale::Full),
        &fctx,
    );
    let cfg = config(vec![
        tint_layer(1, LayerScope::All, PassScale::Full),
        fullscreen_sticker(2, 0),
    ]);
    let inputs = [rt(1, &tint_uniform), rt_overlay(2, badge_slot, 0)];

    // Pre-loss: blit + tint pass + overlay batch; the person bar carries the
    // tint and the sticker draws on top.
    {
        let device = engine.ctx().device().clone();
        let queue = engine.ctx().queue().clone();
        let frame = engine.render_frame(&cfg, &inputs).expect("pre-loss frame");
        assert_eq!(
            frame.render_passes_executed, 3,
            "blit + tint + overlay batch"
        );
        assert_eq!(frame.ping_pong_swaps, 1);
        // Probe through the badge's transparent border: the sticker is
        // fullscreen, so the tinted pixel is only visible where the badge is
        // alpha 0 (bar0 white tinted = [188,188,255]).
        assert_solid(
            pixel(
                &device,
                &queue,
                frame.texture,
                BADGE_TRANSPARENT_PX.0,
                BADGE_TRANSPARENT_PX.1,
            ),
            WHITE_TINTED,
            4,
            "pre-loss: tint paints through the badge's transparent border",
        );
        assert_solid(
            pixel(
                &device,
                &queue,
                frame.texture,
                BADGE_OPAQUE_PX.0,
                BADGE_OPAQUE_PX.1,
            ),
            BADGE_OPAQUE_EXPECTED,
            4,
            "pre-loss: sticker draws on top",
        );
    }

    // (a) Simulate device loss; the next frame must run recovery and report it.
    engine.ctx().simulate_device_lost();
    let err = engine.render_frame(&cfg, &inputs).unwrap_err();
    assert!(
        matches!(err, RenderError::DeviceLost(HostError::GpuDeviceLost)),
        "expected DeviceLost(GpuDeviceLost), got {err:?}"
    );

    // (b) The tint shader quarantines; built-ins and overlays never do.
    assert_eq!(
        engine.shader_health(TINT_ID),
        ShaderHealth::Quarantined,
        "tint-color must quarantine on device loss"
    );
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

    // (c) The file-backed sticker asset re-decodes from disk onto the rebuilt
    // device (new generation).
    let badge_now = wait_asset_ready(&mut engine, &badge_handle);
    assert!(
        badge_now.generation > badge_ready.generation,
        "badge must re-decode to a new generation after device loss"
    );

    // Pixel probes after recovery must target the REBUILT device.
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    engine.upload_matte_mask(&half_mask(255));
    // Stale writers point at the dropped ring: take a fresh one post-recovery.
    let mut writer = engine.ingest_mut().writer();
    feed_with(&mut engine, &mut writer, &mut capture);

    // (d) The quarantined filter is skipped entirely — no `filter_builtin`
    // fallback — while the sticker keeps rendering: blit + overlay batch only.
    {
        let frame = engine
            .render_frame(&cfg, &inputs)
            .expect("post-recovery frame renders built-ins + sticker");
        assert_eq!(
            frame.render_passes_executed, 2,
            "quarantined filter must skip the layer (blit + overlay batch only)"
        );
        assert_eq!(frame.ping_pong_swaps, 0);
        assert_solid(
            pixel(
                &device,
                &queue,
                frame.texture,
                BADGE_TRANSPARENT_PX.0,
                BADGE_TRANSPARENT_PX.1,
            ),
            BADGE_TRANSPARENT_EXPECTED,
            4,
            "quarantined tint must NOT paint through the badge border (no fallback)",
        );
        assert_solid(
            pixel(
                &device,
                &queue,
                frame.texture,
                BADGE_OPAQUE_PX.0,
                BADGE_OPAQUE_PX.1,
            ),
            BADGE_OPAQUE_EXPECTED,
            4,
            "the re-decoded sticker must keep rendering after recovery",
        );
    }

    // (e) Explicit un-quarantine restores the tint shader.
    engine
        .unquarantine_shader(TINT_ID)
        .expect("unquarantine_shader");
    assert_eq!(
        engine.shader_health(TINT_ID),
        ShaderHealth::Active,
        "unquarantine re-enables the shader"
    );
    {
        let frame = engine
            .render_frame(&cfg, &inputs)
            .expect("post-unquarantine frame renders");
        assert_eq!(
            frame.render_passes_executed, 3,
            "blit + restored tint + overlay batch"
        );
        assert_eq!(frame.ping_pong_swaps, 1);
        assert_solid(
            pixel(
                &device,
                &queue,
                frame.texture,
                BADGE_TRANSPARENT_PX.0,
                BADGE_TRANSPARENT_PX.1,
            ),
            WHITE_TINTED,
            4,
            "un-quarantined tint paints through the badge border again",
        );
    }
    assert_eq!(
        engine.counters().device_lost_count,
        1,
        "recovery must not double-count"
    );
}

// ---------------------------------------------------------------------------
// (f) 300-frame steady-state loop: per-frame countme probe, zero extra growth
// ---------------------------------------------------------------------------

/// (f) A 300-frame steady-state loop over the full declarative chain —
/// `PluginHost::prepare_frame` (registry → packed uniforms → overlay eval) +
/// `RenderEngine::render_frame` (tint filter + badge overlay) — measured by a
/// per-frame tracked probe: `total` growth is exactly one token per frame (the
/// probe's own recording), so the measured path mints zero tracked allocations
/// beyond it; plus zero pipeline-cache misses and stable per-frame
/// pass/swap counts.
#[test]
fn f_steady_300_frame_loop_is_zero_alloc() {
    countme::enable(true);

    let (mut engine, mut capture) = build_engine();
    let reg = registry();
    let mut host = PluginHost::new(8);

    let badge_handle = engine
        .textures_mut()
        .request_asset(2, AssetSource::PngFile(badge_path()));
    let badge_ready = wait_asset_ready(&mut engine, &badge_handle);
    let badge_slot = engine
        .register_overlay_asset(&badge_ready)
        .expect("badge overlay registered");

    engine.upload_matte_mask(&half_mask(255));
    engine
        .register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: TINT_ID,
            wgsl: &plugin_shader_source(&reg, TINT_ID),
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            has_asset_binding: false,
        })
        .expect("register tint-color");

    let tint = tint_layer(1, LayerScope::All, PassScale::Full);
    let sticker = fullscreen_sticker(2, 0);
    // Pack the static tint uniform once through the host chain and pre-build
    // the render inputs — the same pre-built-input discipline as the gpu
    // render-loop tests (the tint params are static, so the packed bytes are
    // frame-invariant). The per-frame `prepare_frame` below still exercises
    // the host path on every frame.
    let tint_uniform = packed_filter_uniform(&mut host, &reg, &tint, &frame_context(1));
    let inputs = vec![rt(1, &tint_uniform), rt_overlay(2, badge_slot, 0)];
    let cfg = config(vec![tint, sticker]);

    // Pre-size every CPU-side structure the loop touches. The ingest writer
    // lives across the whole loop; its scratch is the only per-frame CPU write
    // target and must never reallocate.
    let mut writer = engine.ingest_mut().writer();
    let mut prepared = vec![PreparedLayer::default(); 8];

    // One full declarative iteration: feed → host.prepare_frame (registry →
    // packed uniforms → overlay eval) → render_frame. Each iteration mints
    // exactly one LoopRecord probe token and drops it at iteration end — the
    // per-frame recording the steady loop is measured against below.
    macro_rules! run_frame {
        ($seq:expr) => {{
            let _probe = LoopRecord::new();
            feed_with(&mut engine, &mut writer, &mut capture);
            let fctx = frame_context($seq);
            let written = host.prepare_frame(&reg, &fctx, &cfg, &mut prepared);
            assert_eq!(
                written,
                cfg.layers.len(),
                "prepare_frame covers every layer"
            );
            assert!(
                prepared[0].active && prepared[1].active,
                "both plugin layers must stay active"
            );
            assert!(
                prepared[0].uniform_slot.is_some() && prepared[1].uniform_slot.is_none(),
                "only the filter layer packs a uniform slot"
            );
            let eval = prepared[1]
                .overlay
                .expect("overlay layer evaluates an OverlayEval");
            assert_eq!(eval.asset_index, 0, "sticker resolves to the badge asset");
            let frame = engine.render_frame(&cfg, &inputs).expect("steady frame");
            assert_eq!(
                frame.render_passes_executed, 3,
                "blit + tint pass + overlay batch"
            );
            assert_eq!(
                frame.ping_pong_swaps, 1,
                "one full-frame swap (the filter pass)"
            );
            assert!(!frame.passthrough, "active plugins must not pass through");
        }};
    }

    // Warmup: first-config sync + pipeline compilation + first decodes happen
    // here, never in the steady-state window.
    for seq in 1..=WARMUP_FRAMES {
        run_frame!(seq);
    }

    let baseline = countme::get::<LoopRecord>();
    assert!(
        baseline.total > 0,
        "countme must be active (`features = [\"enable\"]`)"
    );
    assert_eq!(
        baseline.live, 0,
        "all warmup probe tokens dropped before the steady window"
    );
    let misses_before = engine.counters().pipeline_cache_misses;
    let frames_before = engine.counters().frames_rendered;

    let steady: u64 = if engine.ctx().adapter_info().device_type != wgpu::DeviceType::Cpu
        || std::env::var_os("GREENCAM_TEST_FULL").is_some()
    {
        STEADY_FRAMES
    } else {
        30
    };
    if steady < STEADY_FRAMES {
        eprintln!("fixture_declarative_proof_plugins: CPU software adapter detected; running {steady} steady frames (set GREENCAM_TEST_FULL=1 for {STEADY_FRAMES})");
    }
    for seq in 1..=steady {
        run_frame!(WARMUP_FRAMES + seq);
    }

    let after = countme::get::<LoopRecord>();
    assert_eq!(
        after.total - baseline.total,
        steady as usize,
        "exactly one probe token per steady frame: the probe records every frame, \
         and the measured prepare_frame + render_frame path minted zero tracked \
         tokens beyond it (any per-frame tracked allocation would inflate this)"
    );
    assert_eq!(
        after.live, baseline.live,
        "no live probe token accumulation"
    );
    assert_eq!(
        engine.counters().frames_rendered - frames_before,
        steady,
        "every steady frame must render"
    );
    assert_eq!(
        engine.counters().pipeline_cache_misses,
        misses_before,
        "steady-state loop must not build pipelines (cache-only)"
    );
    assert_eq!(
        engine.counters().device_lost_count,
        0,
        "no device loss in the loop"
    );
}
