//! M5 Task 13 hardware/windowed suite (`gpu_device_lost_ui_recovery`):
//! simulated `GpuDeviceLost` → `PreviewPresenter` surface reconfigure +
//! `EguiWgpu31Renderer` CPU-shadow atlas re-upload + 3 `PreviewSlot` rebinds +
//! `tint-color` quarantine (`Trapped (TDR)`) + `UnquarantineShader` restore;
//! windowed GPU UI pass + `present()` delta; `v4l2loopback` coexistence; and
//! Wayland `1.25×`/`1.5×` fractional scaling (`OPEN-UI-5`).
//!
//! **Honest split (AGENTS.md hardware rule):** only tests that truly need a
//! display, a GPU window, or a loaded kernel module are `#[ignore]`'d, each
//! with its exact setup command in a comment. Everything headlessly reachable
//! (simulated-TDR quarantine round-trip on a real `RenderEngine`, presenter
//! generation bookkeeping + surface reconfigure, the CPU-shadow re-upload
//! path, the runtime's 3-slot rebind order, and the `OPEN-UI-5` scissor-clamp
//! math) runs as a NORMAL test.
//!
//! Normal tests:
//! `cargo test -p greencam-ui --test gpu_device_lost_ui_recovery -- --test-threads=1`
//! Hardware suite: see each `#[ignore]`'d test's setup comment.
//!
//! NOTE: wgpu tests OOM under parallelism on radv — the workspace gate runs
//! `cargo test --workspace -- --test-threads=1`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use greencam_core::{
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, ParamValue, PassScale,
        PipelineConfig,
    },
    Capture, CaptureReq, FrameFormat, HostPlatform, MockCapture, SinkState,
};
use greencam_gpu::{
    compositor::{LayerFrameInput, PluginShaderDesc, PreviewSlot},
    create_camera_base_texture,
    ingest::{GpuContext, IngestPipeline},
    limits::{GpuLimits, ShaderHealth},
    recovery::{RenderEngine, RenderError},
    texture::TextureManager,
};
use greencam_ui::app::controller::{AppController, GpuBannerPhase};
use greencam_ui::app::effect::AppEffect;
use greencam_ui::app::keys::StrKey;
use greencam_ui::app::persistence::SettingsStore;
use greencam_ui::app::port::{MockPipeline, RenderTickOutcome};
use greencam_ui::surface::{
    AppRuntime, PortHandle, PresenterPort, PresenterSync, PreviewPresenter, PreviewSource,
    SurfaceApi, SurfaceFactory, SurfaceFrameOutcome, UiRendererBackend,
};
use wgpu::{
    CurrentSurfaceTexture, SurfaceCapabilities, SurfaceConfiguration, TextureFormat, TextureUsages,
};

const W: u32 = 640;
const H: u32 = 360;

/// A trivial plugin shader (same shape as greencam-gpu's quarantine gate):
/// fullscreen triangle, 16-byte `vec4` uniform verbatim. Passes the house
/// WGSL lint.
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

const PLUGIN_ID: &str = "tint-color";

/// `PLUGIN_WGSL` reads its uniform as `vec4<f32>`: the payload is the
/// IEEE-754 encoding of (1.0, 0.5, 0.25, 1.0) — raw bytes would land as
/// denormal floats.
fn plugin_uniform() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    for (i, channel) in [1.0f32, 0.5, 0.25, 1.0].iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&channel.to_bits().to_le_bytes());
    }
    bytes
}

/// Builds a `RenderEngine` over a 640×360 `MockCapture` (the same harness as
/// greencam-gpu's device-lost quarantine gate).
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
        })
        .expect("MockCapture::open");
    let ingest = IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len())
        .expect("IngestPipeline::new");
    let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let engine = RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new");
    (engine, capture)
}

/// Config with one enabled `tint-color` filter layer — the quarantine gate
/// keys on enabled layers referencing the plugin.
fn tint_config() -> PipelineConfig {
    PipelineConfig {
        output_preset: OutputPreset::P360,
        layers: vec![LayerInstance {
            instance_id: 1,
            plugin_id: PLUGIN_ID.to_owned(),
            kind: LayerKind::Filter,
            enabled: true,
            scope: LayerScope::default(),
            opacity: 1.0,
            blend: BlendMode::default(),
            scale: PassScale::default(),
            requires: Vec::new(),
            params: vec![("exposure".to_owned(), ParamValue::Slider(1.0))],
        }],
        ..Default::default()
    }
}

fn plugin_input<'a>(uniform: &'a [u8]) -> LayerFrameInput<'a> {
    LayerFrameInput {
        instance_id: 1,
        active: true,
        uniform_bytes: uniform,
        overlay: None,
    }
}

/// Unique temp store root per test (SettingsStore needs a directory).
fn temp_store_root(tag: &str) -> std::path::PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "greencam-ui-tdr-{}-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        seq
    ))
}

/// Fixture plugin manifest (same pattern as the controller's own tests).
fn fixture_manifest(id: &str) -> greencam_plugin::manifest::PluginManifest {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join(format!("{id}.gcplug"));
    greencam_plugin::manifest::load_plugin_manifest(&path).expect("fixture manifest")
}

// ---------------------------------------------------------------------------
// Headless stub seams (AppRuntime collaborators for the NORMAL tests)
// ---------------------------------------------------------------------------

/// Presenter stub: headless, no surface.
#[derive(Default)]
struct NullPresenter;

impl PresenterPort for NullPresenter {
    fn device_generation(&self) -> u64 {
        0
    }
    fn target_generation(&self) -> u64 {
        0
    }
    fn sync_generations(
        &mut self,
        _device_generation: u64,
        _target_generation: u64,
    ) -> PresenterSync {
        PresenterSync::UpToDate
    }
    fn reconfigure_for_tdr(
        &mut self,
        _device: wgpu::Device,
        _queue: wgpu::Queue,
        _dg: u64,
        _tg: u64,
    ) {
    }
    fn surface_size(&self) -> (u32, u32) {
        (0, 0)
    }
    fn surface_format(&self) -> TextureFormat {
        TextureFormat::Bgra8Unorm
    }
    fn present(&mut self, _backend: &mut dyn UiRendererBackend) -> SurfaceFrameOutcome {
        SurfaceFrameOutcome::Presented
    }
    fn frames_dropped(&self) -> u64 {
        0
    }
}

/// Backend stub that records every `PreviewSlot` bind (rebind observation).
#[derive(Default)]
struct RecordingBackend {
    binds: Arc<Mutex<Vec<PreviewSlot>>>,
    rebuilds: Arc<AtomicUsize>,
}

impl UiRendererBackend for RecordingBackend {
    fn bind_external_texture(&mut self, slot: PreviewSlot, _view: &wgpu::TextureView) {
        self.binds.lock().expect("bind log").push(slot);
    }
    fn prepare_and_encode(
        &mut self,
        _encoder: &mut wgpu::CommandEncoder,
        _target: &wgpu::TextureView,
    ) {
    }
    fn rebuild_on_device_lost(
        &mut self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _format: TextureFormat,
    ) {
        self.rebuilds.fetch_add(1, Ordering::Relaxed);
    }
}

/// Preview source serving three canned views (slot-indexed).
struct ViewSource {
    views: Vec<Option<wgpu::TextureView>>,
}

impl PreviewSource for ViewSource {
    fn preview_view(&mut self, slot: PreviewSlot) -> Option<wgpu::TextureView> {
        self.views.get(slot as usize).cloned().flatten()
    }
}

// ---------------------------------------------------------------------------
// NORMAL 1: simulated TDR quarantine + UnquarantineShader restore (engine)
// ---------------------------------------------------------------------------

/// A real engine + registered `tint-color` shader + simulated `GpuDeviceLost`:
/// the shader quarantines (`Trapped (TDR)`), stays quarantined across frames
/// (AM-29: recovery never auto re-enables), and returns to `Active` only via
/// an explicit `unquarantine_shader` call.
#[test]
fn simulated_device_lost_quarantines_tint_color_and_unquarantine_restores() {
    let (mut engine, _capture) = build_engine();
    engine
        .register_plugin_shader(PluginShaderDesc {
            plugin_id: PLUGIN_ID,
            wgsl: PLUGIN_WGSL,
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
        })
        .expect("register tint-color shader");

    let cfg = tint_config();
    let uniform = plugin_uniform();
    engine
        .render_frame(&cfg, &[plugin_input(&uniform)])
        .expect("pre-TDR frame");
    assert_eq!(engine.shader_health(PLUGIN_ID), ShaderHealth::Active);

    engine.ctx().simulate_device_lost();
    let err = engine
        .render_frame(&cfg, &[plugin_input(&uniform)])
        .unwrap_err();
    assert!(
        matches!(err, RenderError::DeviceLost(_)),
        "expected DeviceLost, got {err:?}"
    );

    assert_eq!(
        engine.shader_health(PLUGIN_ID),
        ShaderHealth::Quarantined,
        "TDR trap must quarantine the third-party shader (Trapped (TDR))"
    );
    let counters = engine.counters();
    assert_eq!(counters.device_lost_count, 1);
    assert_eq!(counters.quarantined_shader_count, 1);

    // Post-recovery frames render cleanly; the quarantine is NOT auto-cleared.
    engine
        .render_frame(&cfg, &[plugin_input(&uniform)])
        .expect("post-recovery frame");
    assert_eq!(
        engine.shader_health(PLUGIN_ID),
        ShaderHealth::Quarantined,
        "recovery must not auto re-enable (AM-29)"
    );

    // Explicit user/UI restore — the only path back to Active.
    engine.unquarantine_shader(PLUGIN_ID).expect("unquarantine");
    assert_eq!(engine.shader_health(PLUGIN_ID), ShaderHealth::Active);
    engine
        .render_frame(&cfg, &[plugin_input(&uniform)])
        .expect("post-unquarantine frame");
}

// ---------------------------------------------------------------------------
// NORMAL 2: two-phase GpuDeviceLost banner + Trapped (TDR) + re-enable path
// ---------------------------------------------------------------------------

#[test]
fn gpu_banner_two_phase_trap_count_and_re_enable_all_effects() {
    let port = PortHandle::new(MockPipeline::default());
    let mut ctrl = AppController::new(
        Box::new(port.clone()),
        SettingsStore::with_root(temp_store_root("banner")),
        HostPlatform::Linux,
    );
    ctrl.register_manifest(fixture_manifest(PLUGIN_ID));
    ctrl.instantiate_layer(PLUGIN_ID).expect("tint-color layer");

    // Phase 1: entering GpuDeviceLost → "Recovering GPU…".
    port.with(|m| m.status.sink_state = SinkState::GpuDeviceLost);
    ctrl.build_view_model(0);
    assert_eq!(ctrl.gpu_banner_phase(), GpuBannerPhase::Recovering);

    // Phase 2: recovered → shaders paused until re-enabled.
    port.with(|m| m.status.sink_state = SinkState::Ready);
    ctrl.build_view_model(16);
    assert_eq!(ctrl.gpu_banner_phase(), GpuBannerPhase::Recovered);

    // "Trapped (TDR)": ≥ 2 traps → "may crash again" copy.
    assert_eq!(ctrl.record_shader_trap(PLUGIN_ID), 1);
    assert_eq!(ctrl.record_shader_trap(PLUGIN_ID), 2);
    assert_eq!(ctrl.gpu_trap_count(PLUGIN_ID), 2);
    assert_eq!(
        ctrl.re_enable_key(PLUGIN_ID),
        StrKey::ActionReEnableMayCrashAgain
    );

    // "Re-enable all": one UnquarantineShader per paused plugin, banner hidden,
    // trap counts cleared (incident-scoped).
    let effects = ctrl.re_enable_all();
    assert_eq!(effects.len(), 1);
    match &effects[0] {
        AppEffect::UnquarantineShader(id) => assert_eq!(id, PLUGIN_ID),
        other => panic!("expected UnquarantineShader, got {other:?}"),
    }
    assert_eq!(ctrl.gpu_banner_phase(), GpuBannerPhase::Hidden);
    assert_eq!(ctrl.gpu_trap_count(PLUGIN_ID), 0);

    // The effect reaches the pipeline through the runtime dispatch seam.
    let mut runtime = AppRuntime::new(
        ctrl,
        port.clone(),
        Box::new(ViewSource { views: Vec::new() }),
        Box::new(NullPresenter),
        Box::new(RecordingBackend::default()),
        None,
    );
    runtime.dispatch_effects(effects);
    assert_eq!(
        *port.with(|m| m.unquarantine_calls.clone()),
        vec![PLUGIN_ID.to_owned()]
    );
}

// ---------------------------------------------------------------------------
// NORMAL 3: runtime TDR order — surface reconfigure + backend rebuild + 3 rebinds
// ---------------------------------------------------------------------------

#[test]
fn runtime_tdr_rebinds_three_preview_slots_on_generation_bump() {
    let ctx = GpuContext::new_headless().expect("headless GPU context");
    let views: Vec<wgpu::TextureView> = (0..3)
        .map(|_| {
            create_camera_base_texture(ctx.device(), 1, 1)
                .create_view(&wgpu::TextureViewDescriptor::default())
        })
        .collect();

    let port = PortHandle::new(MockPipeline::default());
    let binds = Arc::new(Mutex::new(Vec::new()));
    let rebuilds = Arc::new(AtomicUsize::new(0));
    let presenter = PreviewPresenter::new(ctx.device().clone(), ctx.queue().clone(), None);
    let mut runtime = AppRuntime::new(
        AppController::new(
            Box::new(port.clone()),
            SettingsStore::with_root(temp_store_root("rebind")),
            HostPlatform::Linux,
        ),
        port.clone(),
        Box::new(ViewSource {
            views: views.into_iter().map(Some).collect(),
        }),
        Box::new(presenter),
        Box::new(RecordingBackend {
            binds: Arc::clone(&binds),
            rebuilds: Arc::clone(&rebuilds),
        }),
        None,
    );

    // Baseline tick: generations (1, 1) adopted, nothing rebound yet.
    let baseline = runtime.tick();
    assert_eq!(baseline.outcome, SurfaceFrameOutcome::NoSurface);
    assert!(binds.lock().expect("binds").is_empty());

    // Mid-session TDR: the engine rebuilds and bumps device_generation to 2.
    port.with(|m| {
        m.tick_outcome = Ok(RenderTickOutcome {
            device_generation: 2,
            ..RenderTickOutcome {
                preview_slot: 0,
                width: 640,
                height: 360,
                passthrough: true,
                render_passes_executed: 0,
                ping_pong_swaps: 0,
                device_generation: 1,
                target_generation: 1,
            }
        })
    });
    let report = runtime.tick();
    assert_eq!(report.outcome, SurfaceFrameOutcome::DeviceLost);
    assert!(!report.ui_ran, "TDR ticks skip the UI pass entirely");
    assert!(runtime.tdr_pending());

    // Shell handover: fresh post-recovery handles.
    let fresh = GpuContext::new_headless().expect("fresh post-recovery context");
    runtime.recover_tdr(fresh.device().clone(), fresh.queue().clone());

    assert_eq!(
        *binds.lock().expect("binds"),
        vec![
            PreviewSlot::CameraBase,
            PreviewSlot::TargetA,
            PreviewSlot::TargetB,
        ],
        "all 3 PreviewSlots rebind on TDR recovery"
    );
    assert_eq!(
        rebuilds.load(Ordering::Relaxed),
        1,
        "backend rebuilt exactly once"
    );
    assert!(!runtime.tdr_pending());
}

// ---------------------------------------------------------------------------
// NORMAL 4: PreviewPresenter surface reconfigure on a device-generation bump
// ---------------------------------------------------------------------------

/// Counting mock surface (the presenter tests' pattern): records every
/// `configure`, never yields a payload acquisition.
#[derive(Default)]
struct CountingSurface {
    configures: Mutex<Vec<SurfaceConfiguration>>,
}

impl SurfaceApi for CountingSurface {
    fn configure(&self, _device: &wgpu::Device, config: &SurfaceConfiguration) {
        self.configures
            .lock()
            .expect("surface log")
            .push(config.clone());
    }
    fn get_current_texture(&self) -> CurrentSurfaceTexture {
        CurrentSurfaceTexture::Timeout
    }
}

/// Clone-backed shim so the test keeps an `Arc` handle to the mock.
struct Shim(Arc<CountingSurface>);

impl SurfaceApi for Shim {
    fn configure(&self, device: &wgpu::Device, config: &SurfaceConfiguration) {
        self.0.configure(device, config);
    }
    fn get_current_texture(&self) -> CurrentSurfaceTexture {
        self.0.get_current_texture()
    }
}

#[test]
fn presenter_surface_reconfigured_on_new_device_after_generation_bump() {
    let mut ctx = GpuContext::new_headless().expect("headless GPU context");
    let surface = Arc::new(CountingSurface::default());
    let recreations = Arc::new(AtomicUsize::new(0));

    let recreations_for_factory = Arc::clone(&recreations);
    let surface_for_factory = Arc::clone(&surface);
    let factory: SurfaceFactory = Box::new(move || {
        recreations_for_factory.fetch_add(1, Ordering::Relaxed);
        Ok(Box::new(Shim(Arc::clone(&surface_for_factory))) as Box<dyn SurfaceApi>)
    });

    let mut presenter =
        PreviewPresenter::new(ctx.device().clone(), ctx.queue().clone(), Some(factory));
    let caps = SurfaceCapabilities {
        formats: vec![TextureFormat::Bgra8Unorm],
        format_capabilities: Vec::new(),
        present_modes: Vec::new(),
        alpha_modes: Vec::new(),
        usages: TextureUsages::RENDER_ATTACHMENT,
    };
    presenter
        .attach_surface(Box::new(Shim(Arc::clone(&surface))), &caps, (1280, 720))
        .expect("surface configure");
    assert_eq!(surface.configures.lock().expect("surface log").len(), 1);

    // First sync adopts the engine baseline.
    assert_eq!(presenter.sync_generations(1, 1), PresenterSync::UpToDate);

    // Engine recovery bumps the device generation.
    ctx.simulate_device_lost();
    ctx.rebuild_headless().expect("headless rebuild");
    assert_eq!(ctx.generation(), 2);
    assert_eq!(
        presenter.sync_generations(2, 2),
        PresenterSync::DeviceRebuild
    );

    // Surface reconfigured on the NEW device — reconfigure, never recreate
    // (recreation is the surface-`Lost` branch only).
    presenter.reconfigure_for_tdr(ctx.device().clone(), ctx.queue().clone(), 2, 2);
    assert_eq!(
        surface.configures.lock().expect("surface log").len(),
        2,
        "exactly one further configure, on the post-recovery device"
    );
    assert_eq!(
        recreations.load(Ordering::Relaxed),
        0,
        "reconfigure_for_tdr must not recreate the surface"
    );
}

// ---------------------------------------------------------------------------
// NORMAL 5: OPEN-UI-5 fractional-scale scissor clamp (pure math, headless)
// ---------------------------------------------------------------------------

#[cfg(feature = "frontend-egui")]
#[test]
fn fractional_scale_scissor_clamp_stays_in_bounds() {
    use egui::{pos2, vec2, Rect};
    use greencam_ui::frontend::egui::renderer::clamp_scissor;

    // Scales 1.25× and 1.5× over the odd physical sizes OPEN-UI-5 names.
    for scale in [1.25f32, 1.5] {
        for size in [[1281u32, 721u32], [1024u32, 768u32]] {
            let rects = [
                Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 50.0)),
                Rect::from_min_size(pos2(10.4, 20.8), vec2(33.7, 17.3)),
                // Overhangs the surface edge — must clamp, never overflow.
                Rect::from_min_size(pos2(1023.9, 767.9), vec2(5.0, 5.0)),
            ];
            for rect in &rects {
                if let Some([x, y, w, h]) = clamp_scissor(rect, scale, size) {
                    assert!(w > 0 && h > 0, "zero-area results must be None, not Some");
                    assert!(
                        u64::from(x) + u64::from(w) <= u64::from(size[0])
                            && u64::from(y) + u64::from(h) <= u64::from(size[1]),
                        "scissor {x},{y},{w},{h} out of bounds at scale {scale} on {size:?}"
                    );
                }
            }
        }
    }
    // Zero-area clip → None (callers skip the draw).
    assert!(clamp_scissor(&Rect::ZERO, 1.5, [1024, 768]).is_none());
}

// ---------------------------------------------------------------------------
// NORMAL 6 (frontend-egui): CPU-shadow atlas re-upload after device loss
// ---------------------------------------------------------------------------

#[cfg(feature = "frontend-egui")]
#[test]
fn egui_cpu_shadow_atlas_reuploads_on_new_device_after_device_lost() {
    use egui::{Context, RawInput, Rect};
    use greencam_ui::frontend::egui::{renderer::EguiWgpu31Renderer, theme};

    let ctx1 = GpuContext::new_headless().expect("headless GPU context (device 1)");
    let mut renderer =
        EguiWgpu31Renderer::new(ctx1.device(), ctx1.queue(), TextureFormat::Bgra8Unorm);

    // One real UI pass → font-atlas texture delta → CPU shadow populated.
    let egui_ctx = Context::default();
    theme::apply(&egui_ctx);
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1024.0, 768.0),
        )),
        ..Default::default()
    };
    let output = egui_ctx.run_ui(input, |ui| {
        ui.label("GreenCam");
        let _ = ui.button("Studio");
    });
    renderer.prepare(&output.textures_delta).expect("prepare");

    let shadowed = renderer.shadowed_texture_ids();
    assert!(
        !shadowed.is_empty(),
        "the egui pass produced no atlas textures"
    );

    // Simulated TDR: rebuild onto a fresh device.
    let ctx2 = GpuContext::new_headless().expect("headless GPU context (device 2)");
    renderer.rebuild_on_device_lost(ctx2.device(), ctx2.queue(), TextureFormat::Bgra8Unorm);

    for id in &shadowed {
        assert!(
            renderer.gpu_texture(*id).is_some(),
            "shadowed texture {id:?} was not re-uploaded onto the new device"
        );
        assert!(
            renderer.gpu_texture_size(*id).is_some(),
            "re-uploaded texture {id:?} has no size"
        );
        assert!(
            renderer.shadow_pixels(*id).is_some(),
            "CPU shadow for {id:?} must survive the rebuild"
        );
    }
}

// ---------------------------------------------------------------------------
// #[ignore] HARDWARE: v4l2loopback coexistence
// ---------------------------------------------------------------------------

#[test]
#[ignore]
fn v4l2loopback_coexistence_with_ui_preview() {
    // SETUP (exact, AGENTS.md hardware rule):
    //   sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
    // RUN:
    //   cargo test -p greencam-ui --test gpu_device_lost_ui_recovery \
    //       v4l2loopback_coexistence_with_ui_preview -- --ignored --nocapture
    //
    // With the module loaded: the loopback node must be filtered out of
    // capture enumeration (self-capture feedback loop, Task 2), and the
    // v4l2loopback output sink must be Ready — while the preview sink stays
    // first. Pure enumeration filtering is covered headlessly by
    // `host_state_and_boundary_gates`; this test proves coexistence with the
    // module ACTUALLY loaded.
    use greencam_io::host::{
        enumerate_capture_devices, enumerate_output_sinks, PREVIEW_SINK_ID, V4L2LOOPBACK_SINK_ID,
    };

    let devices = enumerate_capture_devices();
    assert!(
        devices.iter().all(|d| {
            !d.label.to_lowercase().contains("loopback")
                && !d.device_id.to_lowercase().contains("loopback")
        }),
        "self-capture filter must exclude the v4l2 loopback node: {devices:?}"
    );

    let sinks = enumerate_output_sinks();
    assert_eq!(sinks.first().map(|s| s.sink_id), Some(PREVIEW_SINK_ID));
    let vcam = sinks
        .iter()
        .find(|s| s.sink_id == V4L2LOOPBACK_SINK_ID)
        .expect("v4l2loopback sink must be listed");
    assert_eq!(
        vcam.state,
        SinkState::Ready,
        "with the module loaded (video_nr=10) the sink must be Ready, got {:?}",
        vcam.state
    );
}

// ---------------------------------------------------------------------------
// #[ignore] HARDWARE: windowed GPU UI pass + present() delta, Wayland scaling
// ---------------------------------------------------------------------------

#[cfg(feature = "frontend-egui")]
mod windowed {
    use std::sync::Arc;
    use std::time::Instant;

    use egui::{epaint::ClippedPrimitive, Context, RawInput, Rect};
    use greencam_core::HostPlatform;
    use greencam_gpu::compositor::PreviewSlot;
    use greencam_gpu::{create_camera_base_texture, ingest::GpuContext};
    use greencam_ui::app::controller::AppController;
    use greencam_ui::app::persistence::SettingsStore;
    use greencam_ui::app::port::MockPipeline;
    use greencam_ui::frontend::egui::{
        renderer::{EguiWgpu31Renderer, ScreenDescriptor},
        theme,
    };
    use greencam_ui::surface::{
        PresenterPort, PreviewPresenter, SurfaceFrameOutcome, UiRendererBackend, WgpuSurfaceApi,
        PREVIEW_SLOTS,
    };
    use wgpu::{CommandEncoder, TextureFormat, TextureView};
    use winit::window::{Window, WindowAttributes};

    /// Backend over the real `EguiWgpu31Renderer` with a per-frame paint pass
    /// the test feeds (the shell's `EguiBackend` keeps its pass state private).
    struct WindowBackend {
        renderer: EguiWgpu31Renderer,
        paint_jobs: Vec<ClippedPrimitive>,
        screen: ScreenDescriptor,
        textures_delta: Option<egui::epaint::textures::TexturesDelta>,
    }

    impl WindowBackend {
        fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: TextureFormat) -> Self {
            Self {
                renderer: EguiWgpu31Renderer::new(device, queue, format),
                paint_jobs: Vec::new(),
                screen: ScreenDescriptor {
                    size_in_pixels: [0, 0],
                    pixels_per_point: 1.0,
                },
                textures_delta: None,
            }
        }

        fn set_pass(
            &mut self,
            delta: egui::epaint::textures::TexturesDelta,
            jobs: Vec<ClippedPrimitive>,
            screen: ScreenDescriptor,
        ) {
            self.textures_delta = Some(delta);
            self.paint_jobs = jobs;
            self.screen = screen;
        }
    }

    impl UiRendererBackend for WindowBackend {
        fn bind_external_texture(&mut self, slot: PreviewSlot, view: &TextureView) {
            self.renderer.bind_external_texture(slot, view);
        }
        fn prepare_and_encode(&mut self, encoder: &mut CommandEncoder, target: &TextureView) {
            if let Some(delta) = self.textures_delta.take() {
                self.renderer.prepare(&delta).expect("texture prepare");
            }
            self.renderer
                .encode(
                    encoder,
                    target,
                    &self.paint_jobs,
                    &self.screen,
                    wgpu::Color::BLACK,
                )
                .expect("egui encode");
        }
        fn rebuild_on_device_lost(
            &mut self,
            device: &wgpu::Device,
            queue: &wgpu::Queue,
            format: TextureFormat,
        ) {
            self.renderer.rebuild_on_device_lost(device, queue, format);
        }
    }

    /// The windowed stack: hidden→visible window, display-handle instance,
    /// surface-compatible `GpuContext`, presenter + backend + egui context.
    struct Stack {
        window: Arc<Window>,
        ctx: GpuContext,
        presenter: PreviewPresenter,
        backend: WindowBackend,
        egui: Context,
        ctrl: AppController,
        _store_root: std::path::PathBuf,
    }

    impl Stack {
        // winit 0.30: `EventLoop::create_window` is deprecated in favour of
        // `ActiveEventLoop::create_window`, which only exists inside a running
        // event-loop callback. This hardware test builds the window stack
        // before any loop runs, so the deprecated entry point is deliberate.
        #[allow(deprecated)]
        fn new() -> Self {
            let event_loop = winit::event_loop::EventLoop::<()>::with_user_event()
                .build()
                .expect("event loop — requires a display session");
            let window: Arc<Window> = Arc::new(
                event_loop
                    .create_window(
                        WindowAttributes::default()
                            .with_title("greencam-tdr-suite")
                            .with_visible(true)
                            .with_inner_size(winit::dpi::LogicalSize::new(800.0, 600.0)),
                    )
                    .expect("window creation"),
            );

            let display = event_loop.owned_display_handle();
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
                Box::new(display),
            ));
            let surface = instance
                .create_surface(Arc::clone(&window))
                .expect("surface creation");
            let ctx = GpuContext::new_with_instance_and_surface(instance, &surface)
                .expect("surface-compatible GPU context");

            let caps = surface.get_capabilities(ctx.adapter());
            let size = window.inner_size();
            let mut presenter =
                PreviewPresenter::new(ctx.device().clone(), ctx.queue().clone(), None);
            presenter
                .attach_surface(
                    Box::new(WgpuSurfaceApi::new(surface)),
                    &caps,
                    (size.width.max(1), size.height.max(1)),
                )
                .expect("surface configure");

            let mut backend =
                WindowBackend::new(ctx.device(), ctx.queue(), presenter.surface_format());
            // Three pre-bound preview slots (off hot path, spec §6.6).
            for slot in PREVIEW_SLOTS {
                let view = create_camera_base_texture(ctx.device(), 1, 1)
                    .create_view(&wgpu::TextureViewDescriptor::default());
                backend.bind_external_texture(slot, &view);
            }

            let egui = Context::default();
            theme::apply(&egui);
            let store_root = std::env::temp_dir().join(format!(
                "greencam-ui-windowed-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            std::fs::create_dir_all(&store_root).expect("temp store");
            let ctrl = AppController::new(
                Box::new(MockPipeline::default()),
                SettingsStore::with_root(store_root.clone()),
                HostPlatform::Linux,
            );

            Self {
                window,
                ctx,
                presenter,
                backend,
                egui,
                ctrl,
                _store_root: store_root,
            }
        }

        /// One windowed UI frame: egui pass at the window's physical scale +
        /// presenter present(). Returns the CPU delta in ms.
        fn present_frame(&mut self, label: &str) -> f64 {
            let ppp = self.window.scale_factor() as f32;
            let size = self.window.inner_size();
            let vm = self.ctrl.build_view_model(0);
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(size.width as f32 / ppp, size.height as f32 / ppp),
                )),
                ..Default::default()
            };
            let output = self.egui.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.label(label);
                    for row in &vm.layers {
                        ui.label(&row.plugin_id);
                    }
                });
            });
            let jobs = self.egui.tessellate(output.shapes, ppp);
            self.backend.set_pass(
                output.textures_delta,
                jobs,
                ScreenDescriptor {
                    size_in_pixels: [size.width, size.height],
                    pixels_per_point: ppp,
                },
            );

            let t0 = Instant::now();
            let outcome = self.presenter.present(&mut self.backend);
            let delta = t0.elapsed().as_secs_f64() * 1_000.0;
            // Block until the submitted work completes so the delta is honest.
            self.ctx
                .device()
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("device poll");
            assert_eq!(
                outcome,
                SurfaceFrameOutcome::Presented,
                "windowed frame did not present"
            );
            delta
        }
    }

    fn percentile(sorted_ms: &[f64], q: f64) -> f64 {
        let idx = ((sorted_ms.len() - 1) as f64 * q).round() as usize;
        sorted_ms[idx.min(sorted_ms.len() - 1)]
    }

    /// Full windowed GPU UI pass + `present()` delta (median & p95).
    #[test]
    #[ignore]
    fn windowed_gpu_ui_pass_and_present_delta() {
        // SETUP: a real desktop session (X11 or Wayland) with a GPU. No
        // headless substitute exists (surfaces need a window).
        // RUN:
        //   cargo test -p greencam-ui --test gpu_device_lost_ui_recovery \
        //       windowed_gpu_ui_pass_and_present_delta -- --ignored --nocapture
        const FRAMES: usize = 30;
        let mut stack = Stack::new();
        let mut deltas: Vec<f64> = Vec::with_capacity(FRAMES);
        for i in 0..FRAMES {
            deltas.push(stack.present_frame(&format!("frame {i}")));
        }
        deltas.sort_by(f64::total_cmp);
        let median = percentile(&deltas, 0.5);
        let p95 = percentile(&deltas, 0.95);
        println!(
            "windowed GPU UI pass + present() delta: median {median:.3} ms · p95 {p95:.3} ms \
             ({FRAMES} frames @ {}x{}, scale {:.2})",
            stack.window.inner_size().width,
            stack.window.inner_size().height,
            stack.window.scale_factor()
        );
        assert!(!deltas.is_empty());
        assert!(median > 0.0);
        assert!(p95 >= median);
    }

    /// Wayland fractional scaling (`OPEN-UI-5`): the window must report a
    /// 1.25× or 1.5× scale factor, and the UI pass + present must stay clean
    /// at that scale (scissor clamps are unit-tested headlessly above).
    #[test]
    #[ignore]
    fn wayland_fractional_scaling_1_25_and_1_5_present_delta() {
        // SETUP: a Wayland session with fractional scaling ACTIVE, e.g.
        //   GNOME:  Settings → Displays → Scale = 125% or 150%
        //   wlroots: `weston --shell=kiosk` with a scaled output, or the
        //            compositor's per-output `scale` set to 1.25 / 1.5.
        // Requires WAYLAND_DISPLAY. RUN:
        //   cargo test -p greencam-ui --test gpu_device_lost_ui_recovery \
        //       wayland_fractional_scaling_1_25_and_1_5_present_delta \
        //       -- --ignored --nocapture
        const FRAMES: usize = 10;
        let mut stack = Stack::new();
        let scale = stack.window.scale_factor();
        assert!(
            (scale - 1.25).abs() < 1e-6 || (scale - 1.5).abs() < 1e-6,
            "OPEN-UI-5 needs fractional scaling active: got scale {scale}, expected 1.25 or 1.5"
        );
        let mut deltas: Vec<f64> = Vec::with_capacity(FRAMES);
        for i in 0..FRAMES {
            deltas.push(stack.present_frame(&format!("scaled frame {i}")));
        }
        deltas.sort_by(f64::total_cmp);
        println!(
            "Wayland fractional scaling present() delta: median {:.3} ms · p95 {:.3} ms \
             (scale {scale:.2}, {}x{})",
            percentile(&deltas, 0.5),
            percentile(&deltas, 0.95),
            stack.window.inner_size().width,
            stack.window.inner_size().height
        );
        assert!(deltas.iter().all(|d| *d > 0.0));
    }
}
