use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use greencam_core::layer::{LayerInstance, ParamValue};
use greencam_core::{CaptureReq, FrameFormat, OutputPreset, PipelineConfig};
use greencam_io::MOCK_DEVICE_ID;
use greencam_plugin::PluginRegistry;
use greencam_ui::app::pipeline::PipelineSession;
use greencam_ui::app::PipelinePort;
use image::{codecs::jpeg::JpegEncoder, codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};

fn plugins_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

fn mock_req() -> CaptureReq {
    CaptureReq {
        device_id: Some(MOCK_DEVICE_ID.to_owned()),
        width: 160,
        height: 120,
        fps: 60,
        preferred_formats: vec![FrameFormat::Rgba8Unorm],
        prefer_mjpg: false,
    }
}

fn write_high_resolution_png(path: &Path) {
    let width = 3200;
    let height = 3200;
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.copy_from_slice(&[10, 20, 30, 255]);
    }
    let mut encoded = Vec::new();
    PngEncoder::new(&mut encoded)
        .write_image(&pixels, width, height, ExtendedColorType::Rgba8)
        .expect("encode high-resolution PNG");
    std::fs::write(path, encoded).expect("write high-resolution PNG");
}

fn write_high_resolution_jpeg(path: &Path) {
    let width = 3200;
    let height = 3200;
    let mut pixels = vec![0u8; (width * height * 3) as usize];
    for pixel in pixels.as_chunks_mut::<3>().0 {
        pixel.copy_from_slice(&[10, 20, 30]);
    }
    let mut encoded = Vec::new();
    JpegEncoder::new(&mut encoded)
        .write_image(&pixels, width, height, ExtendedColorType::Rgb8)
        .expect("encode high-resolution JPEG");
    std::fs::write(path, encoded).expect("write high-resolution JPEG");
}

fn custom_layer(
    registry: &PluginRegistry,
    plugin_id: &str,
    instance_id: u64,
    path: &Path,
) -> LayerInstance {
    let mut layer = registry
        .instantiate_layer(plugin_id, instance_id)
        .expect("custom layer instantiates");
    let mut picked = false;
    for (_, value) in layer.params.iter_mut() {
        if matches!(value, ParamValue::File(_)) {
            *value = ParamValue::File(Some(path.to_path_buf()));
            picked = true;
        }
    }
    assert!(picked, "{plugin_id} must declare a custom file param");
    layer
}

fn tick_until(session: &mut PipelineSession, pred: impl Fn(&mut PipelineSession) -> bool) -> bool {
    for _ in 0..6000 {
        session.tick_render().expect("tick_render");
        if pred(session) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

#[test]
fn high_resolution_custom_images_register_for_both_plugins() {
    let png = std::env::temp_dir().join(format!(
        "greencam-custom-auto-scale-{}.png",
        std::process::id()
    ));
    let jpeg = std::env::temp_dir().join(format!(
        "greencam-custom-auto-scale-{}.jpg",
        std::process::id()
    ));
    write_high_resolution_png(&png);
    write_high_resolution_jpeg(&jpeg);

    let dir = plugins_dir();
    let registry = PluginRegistry::discover_from_dirs(&[dir.as_path()]);
    let sticker = custom_layer(&registry, "image-sticker", 2, &png);
    let background = custom_layer(&registry, "virtual-background", 11, &jpeg);
    let mut session =
        PipelineSession::new_headless_mock(&[dir.as_path()], mock_req()).expect("session builds");
    session.publish_config(Arc::new(PipelineConfig {
        layers: vec![sticker, background],
        output_preset: OutputPreset::P360,
        ..PipelineConfig::default()
    }));

    assert!(
        tick_until(&mut session, |s: &mut PipelineSession| s
            .overlay_cache_len()
            >= 4),
        "both bundled and scaled custom assets must register for both plugins"
    );
    assert!(
        session.poll_status().asset_warnings.is_empty(),
        "high-resolution custom images must not fall back"
    );

    let missing = std::env::temp_dir().join(format!(
        "greencam-custom-auto-scale-missing-{}.png",
        std::process::id()
    ));
    let invalid = custom_layer(&registry, "virtual-background", 12, &missing);
    session.publish_config(Arc::new(PipelineConfig {
        layers: vec![invalid],
        output_preset: OutputPreset::P360,
        ..PipelineConfig::default()
    }));
    assert!(
        tick_until(&mut session, |s: &mut PipelineSession| {
            !s.poll_status().asset_warnings.is_empty() && s.overlay_cache_len() >= 1
        }),
        "an invalid background file must warn and retain its bundled fallback"
    );
    assert!(
        session
            .poll_status()
            .asset_warnings
            .iter()
            .any(|warning| warning.instance_id == 12 && warning.detail.contains("falling back")),
        "the invalid background warning must name the fallback"
    );

    let _ = std::fs::remove_file(png);
    let _ = std::fs::remove_file(jpeg);
}

#[test]
fn custom_gif_registers_for_both_plugins() {
    let dir = plugins_dir();
    let gif = dir.join("image-sticker.gcplug/assets/pulse.gif");
    let registry = PluginRegistry::discover_from_dirs(&[dir.as_path()]);
    let sticker = custom_layer(&registry, "image-sticker", 2, &gif);
    let background = custom_layer(&registry, "virtual-background", 11, &gif);
    let mut session =
        PipelineSession::new_headless_mock(&[dir.as_path()], mock_req()).expect("session builds");
    session.publish_config(Arc::new(PipelineConfig {
        layers: vec![sticker, background],
        output_preset: OutputPreset::P360,
        ..PipelineConfig::default()
    }));

    assert!(
        tick_until(&mut session, |s: &mut PipelineSession| s
            .overlay_cache_len()
            >= 4),
        "bundled and custom GIF assets must register for both plugins"
    );
    assert!(
        session.poll_status().asset_warnings.is_empty(),
        "custom GIF must not fall back"
    );
}
