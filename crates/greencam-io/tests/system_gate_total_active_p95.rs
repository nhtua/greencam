//! M6 `#[ignore]` system gate test (`06-roadmap.md` §3, `spec.md` §8):
//! Measures full active pipeline p95 with live AI matting + `green-backdrop` /
//! `virtual-background` against frozen §5 gates:
//! - raw YUV capture: total active p95 <= 11.5 ms (`SYSTEM_GATE_RAW_YUV_P95_NS`)
//! - MJPG 30 Hz capture: total active p95 <= 22.0 ms (`SYSTEM_GATE_MJPG_30HZ_P95_NS`)
//!
//! Setup before running:
//!   camera attached; user in video group;
//!   sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1;
//!   model downloaded via Model Manager or ORT_DYLIB_PATH + GREENCAM_MODEL_PATH set
//!
//! Run:
//!   cargo test -p greencam-io --test system_gate_total_active_p95 -- --ignored --nocapture

use std::path::Path;
use std::time::Instant;

use greencam_ai::channel::{ai_channel_bus, capability_bit};
use greencam_ai::engine::{InferenceEngine, ModelReloadKey};
use greencam_core::budget::{SYSTEM_GATE_MJPG_30HZ_P95_NS, SYSTEM_GATE_RAW_YUV_P95_NS};
use greencam_core::{
    triple_mailbox_with, CapabilityId, CaptureReq, FrameFormat, ModelInputFrame, ModelInputPreset,
    OutputPreset, PipelineConfig, StageHistogram,
};
use greencam_gpu::{
    compositor::FilterPluginShaderDesc,
    ingest::{GpuContext, IngestPipeline},
    limits::GpuLimits,
    recovery::RenderEngine,
    texture::TextureManager,
};
use greencam_io::{open_capture, RawCaptureFormat};
use greencam_plugin::PluginRegistry;

const PLUGINS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins");

#[test]
#[ignore = "requires camera, video group, sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1, and downloaded .onnx model"]
fn system_gate_total_active_p95() {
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
    .expect("open camera");
    let is_mjpg = matches!(opened.wire_format, Some(RawCaptureFormat::Mjpg));
    let gate_ns = if is_mjpg {
        SYSTEM_GATE_MJPG_30HZ_P95_NS
    } else {
        SYSTEM_GATE_RAW_YUV_P95_NS
    };

    let mut capture = opened.capture;
    let layout = opened.layout;
    let ctx = GpuContext::new_headless().expect("headless gpu");
    let ingest =
        IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len()).expect("ingest");
    let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let mut engine = RenderEngine::new(ctx, ingest, textures).expect("render engine");

    let registry = PluginRegistry::discover_from_dirs(&[Path::new(PLUGINS_DIR)]);
    let green_plugin = registry.get("green-backdrop").expect("green-backdrop");
    engine
        .register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: &green_plugin.manifest.id,
            wgsl: green_plugin.shaders[0].source(),
            vertex_entry: &green_plugin.manifest.shaders[0].vertex_entry,
            fragment_entry: &green_plugin.manifest.shaders[0].entry,
            has_asset_binding: false,
        })
        .expect("register green-backdrop");

    let (input_tx, input_rx) = triple_mailbox_with(|_| ModelInputFrame {
        rgb8: Vec::with_capacity(ModelInputPreset::M512.rgb8_byte_len()),
        ..ModelInputFrame::default()
    });
    let (producers, bus) = ai_channel_bus(ModelInputPreset::M512.rgb8_byte_len() * 4);
    let models_dir = Path::new(&model_path)
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let ai_engine = InferenceEngine::spawn(input_rx, producers, models_dir);
    engine.attach_ai_channels(
        input_tx,
        bus.matting,
        ModelInputPreset::M256,
        Box::new(|| {}),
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
    let cfg = PipelineConfig {
        layers: vec![green],
        output_preset: OutputPreset::P1080,
        ..PipelineConfig::default()
    };

    let mut writer = engine.ingest_mut().writer();
    let mut total_hist = StageHistogram::new();

    for _ in 0..300 {
        let t0 = Instant::now();
        let _ = writer.fill_from_capture(&mut *capture);
        let _ = engine.render_frame(&cfg, &[]);
        total_hist.record_ns(t0.elapsed().as_nanos() as u32);
    }

    let summary = total_hist.summary().expect("300 samples");
    println!(
        "system_gate_total_active_p95 (mjpg={is_mjpg}, gate={:.2} ms): median={:.2} ms, p95={:.2} ms",
        gate_ns as f64 / 1_000_000.0,
        summary.median_ns as f64 / 1_000_000.0,
        summary.p95_ns as f64 / 1_000_000.0
    );
    assert!(
        u64::from(summary.p95_ns) <= gate_ns,
        "total active p95 ({} ns) exceeded gate ({gate_ns} ns)",
        summary.p95_ns
    );

    engine.detach_ai_channels();
    ai_engine.shutdown();
}
