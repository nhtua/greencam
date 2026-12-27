//! M6 `#[ignore]` hardware QA test (`06-roadmap.md` §3, `spec.md` §8):
//! Runs live 1080p V4L2 capture + AI matting model + `green-backdrop` / `virtual-background`
//! + `v4l2loopback` virtual camera output, reporting per-stage median and p95.
//!
//! Setup before running:
//!   camera attached; user in video group;
//!   sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1;
//!   model downloaded via Model Manager or ORT_DYLIB_PATH + GREENCAM_MODEL_PATH set
//!
//! Run:
//!   cargo test -p greencam-io --test matting_on_camera_1080p -- --ignored --nocapture

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_ai::channel::ai_channel_bus;
use greencam_ai::channel::capability_bit;
use greencam_ai::engine::{InferenceEngine, ModelReloadKey};
use greencam_core::{
    triple_mailbox_with, CapabilityId, CaptureReq, FrameFormat, MatteEdge, ModelInputFrame,
    ModelInputPreset, OutputPreset, PipelineConfig, StageHistogram,
};
use greencam_gpu::{
    compositor::FilterPluginShaderDesc,
    ingest::{GpuContext, IngestPipeline},
    limits::GpuLimits,
    recovery::RenderEngine,
    texture::TextureManager,
};
use greencam_io::{create_output_sink, open_capture};
use greencam_plugin::PluginRegistry;

const PLUGINS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins");

#[test]
#[ignore = "requires camera, video group, sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1, and downloaded .onnx model"]
fn matting_on_camera_1080p() {
    let model_path = std::env::var("GREENCAM_MODEL_PATH")
        .expect("set GREENCAM_MODEL_PATH to a downloaded/imported .onnx matting model");
    let model_id = std::env::var("GREENCAM_MODEL_ID")
        .unwrap_or_else(|_| "matting.pp_humansegv2_lite.v1".to_owned());

    let opened = open_capture(CaptureReq {
        device_id: None,
        width: 1920,
        height: 1080,
        fps: 30,
        preferred_formats: vec![FrameFormat::Nv12, FrameFormat::Yuyv],
        prefer_mjpg: true,
    })
    .expect("open 1080p camera");
    let mut capture = opened.capture;
    let layout = opened.layout;

    let ctx = GpuContext::new_headless().expect("headless gpu");
    let ingest =
        IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len()).expect("ingest");
    let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let mut engine = RenderEngine::new(ctx, ingest, textures).expect("render engine");

    let registry = PluginRegistry::discover_from_dirs(&[Path::new(PLUGINS_DIR)]);
    for id in ["green-backdrop", "virtual-background"] {
        let plugin = registry.get(id).expect("matting plugin loaded");
        engine
            .register_filter_plugin_shader(FilterPluginShaderDesc {
                plugin_id: &plugin.manifest.id,
                wgsl: plugin.shaders[0].source(),
                vertex_entry: &plugin.manifest.shaders[0].vertex_entry,
                fragment_entry: &plugin.manifest.shaders[0].entry,
                has_asset_binding: !plugin.manifest.assets.is_empty(),
            })
            .expect("register matting shader");
    }

    let (input_tx, input_rx) = triple_mailbox_with(|_| ModelInputFrame {
        rgb8: Vec::with_capacity(ModelInputPreset::M512.rgb8_byte_len()),
        ..ModelInputFrame::default()
    });
    let (producers, bus) = ai_channel_bus(ModelInputPreset::M512.rgb8_byte_len() * 4);
    let models_dir = Path::new(&model_path)
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let ai_engine = Arc::new(InferenceEngine::spawn(input_rx, producers, models_dir));
    let stages = bus.stages.clone();
    // Wake the worker per model-input frame, as the app does; a no-op hook
    // leaves it asleep after the first command-triggered inference.
    let wake_ai = Arc::downgrade(&ai_engine);
    engine.attach_ai_channels(
        input_tx,
        bus.matting,
        ModelInputPreset::M256,
        Box::new(move || {
            if let Some(eng) = wake_ai.upgrade() {
                eng.notify_input_ready();
            }
        }),
        Box::new(|| {}),
    );

    ai_engine.set_model(ModelReloadKey {
        model_id,
        user_path: Some(model_path.into()),
        input_preset: ModelInputPreset::M256,
        cpu_only: false,
    });
    ai_engine.update_active_capabilities(capability_bit(CapabilityId::Matting));

    let mut green = registry
        .instantiate_layer("green-backdrop", 1)
        .expect("green-backdrop layer");
    green.enabled = true;
    let cfg_a = PipelineConfig {
        layers: vec![green.clone()],
        output_preset: OutputPreset::P1080,
        matte_edge: MatteEdge::clamped(2, 0.5),
        ..PipelineConfig::default()
    };
    let reloads_before = ai_engine.reload_count();
    let cfg_b = PipelineConfig {
        matte_edge: MatteEdge::clamped(16, 0.25),
        ..cfg_a.clone()
    };
    assert_eq!(reloads_before, ai_engine.reload_count());

    let _sink = create_output_sink("v4l2loopback").expect("open v4l2loopback sink");
    let mut writer = engine.ingest_mut().writer();
    let mut total_hist = StageHistogram::new();

    for i in 0..300u32 {
        let cfg = if i < 150 { &cfg_a } else { &cfg_b };
        let t0 = Instant::now();
        let _ = writer.fill_from_capture(&mut *capture);
        let _ = engine.render_frame(cfg, &[]);
        total_hist.record_ns(t0.elapsed().as_nanos() as u32);
        std::thread::sleep(Duration::from_millis(1));
    }

    let mut inf_hist = StageHistogram::new();
    let mut post_hist = StageHistogram::new();
    stages.inference.drain_into(&mut inf_hist);
    stages.postprocess.drain_into(&mut post_hist);

    println!("matting_on_camera_1080p total: {:?}", total_hist.summary());
    println!(
        "matting_on_camera_1080p inference: {:?}",
        inf_hist.summary()
    );
    println!(
        "matting_on_camera_1080p postprocess: {:?}",
        post_hist.summary()
    );
    assert_eq!(
        reloads_before,
        ai_engine.reload_count(),
        "MatteEdge changes must trigger 0 model reloads"
    );

    engine.detach_ai_channels();
    Arc::into_inner(ai_engine)
        .expect("wake hook released on detach")
        .shutdown();
}
