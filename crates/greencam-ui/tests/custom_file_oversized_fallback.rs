//! M5-UX-T3 deliverable 3 / Review Focus #5 / spec §6.5: a custom sticker
//! file OVER the compressed cap (> 64 MiB, `texture.rs`
//! `MAX_ASSET_COMPRESSED_BYTES`) must fall back to the bundled asset (never a
//! black box, AM-32) AND report an inline `LayerAssetWarning` — the same amber
//! notice the missing-file path emits at request time (`pipeline.rs`
//! `request_custom`).
//!
//! Investigation status (Task 3): the FALLBACK half passes today —
//! `resolve_overlay` falls back to the bundled slot while the custom decode
//! never lands. The WARNING half does NOT: an oversized file passes
//! `request_custom` validation (regular file + supported extension) and fails
//! at async DECODE time, where `refresh_assets` latches the budget-exceeded
//! diagnostics strip and clears `pending_assets` WITHOUT calling `warn_asset`
//! (the only call site is request-time validation). Reported to the lead.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use greencam_core::layer::ParamValue;
use greencam_core::{CaptureReq, FrameFormat, PipelineConfig};
use greencam_io::MOCK_DEVICE_ID;
use greencam_plugin::PluginRegistry;
use greencam_ui::app::pipeline::PipelineSession;
use greencam_ui::app::PipelinePort;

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

/// Sparse file over the 64 MiB compressed cap. `set_len` allocates zero disk
/// blocks, and `read_asset_file` caps on metadata BEFORE reading, so the test
/// never touches 65 MiB of real storage (tmpfs-safe).
fn oversized_sticker_path() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "greencam-ux-t3-oversized-{}.png",
        std::process::id()
    ));
    let file = std::fs::File::create(&path).expect("create oversized stub");
    file.set_len(65 * 1024 * 1024)
        .expect("set oversized length");
    drop(file);
    path
}

fn sticker_config(custom_file: PathBuf) -> Arc<PipelineConfig> {
    let dir = plugins_dir();
    let registry = PluginRegistry::discover_from_dirs(&[dir.as_path()]);
    let mut sticker = registry
        .instantiate_layer("image-sticker", 2)
        .expect("image-sticker layer");
    let mut picked = false;
    for (_, value) in sticker.params.iter_mut() {
        if matches!(value, ParamValue::File(_)) {
            *value = ParamValue::File(Some(custom_file.clone()));
            picked = true;
        }
    }
    assert!(picked, "the manifest must declare the custom_file param");
    Arc::new(PipelineConfig {
        layers: vec![sticker],
        output_preset: greencam_core::OutputPreset::P360,
        ..PipelineConfig::default()
    })
}

/// Ticks until `pred` holds; bounded (~2 s) so a hang fails instead of hanging.
fn tick_until(session: &mut PipelineSession, pred: impl Fn(&mut PipelineSession) -> bool) -> bool {
    for _ in 0..400 {
        session.tick_render().expect("tick_render");
        if pred(session) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

#[test]
fn oversized_custom_file_falls_back_to_bundled_and_warns() {
    let dir = plugins_dir();
    let mut session =
        PipelineSession::new_headless_mock(&[dir.as_path()], mock_req()).expect("session builds");
    let oversized = oversized_sticker_path();

    session.publish_config(sticker_config(oversized.clone()));

    // The async decode fails against the compressed cap and latches the
    // budget-exceeded strip (Finding F14).
    assert!(
        tick_until(&mut session, |s: &mut PipelineSession| s
            .asset_budget_exceeded()),
        "the oversized decode must latch the budget-exceeded strip"
    );

    // Fallback half (AM-32, never a black box): the bundled badge still decodes
    // and registers, and frames keep rendering through the fallback.
    assert!(
        tick_until(&mut session, |s: &mut PipelineSession| s
            .overlay_cache_len()
            >= 1),
        "the bundled fallback asset must register after the custom decode fails"
    );
    assert!(session.engine().counters().frames_rendered >= 1);

    // Warning half (spec §6.5 / Review Focus #5): the same inline amber notice
    // the missing-file path emits — the user must learn WHY the sticker fell
    // back, not just see a global budget cell.
    let status = session.poll_status();
    assert!(
        !status.asset_warnings.is_empty(),
        "an oversized custom file must report an inline LayerAssetWarning, \
         not only the global budget-exceeded strip"
    );
    assert_eq!(status.asset_warnings[0].instance_id, 2);
    assert!(
        status.asset_warnings[0].detail.contains("falling back"),
        "the warning must name the fallback: {:?}",
        status.asset_warnings[0].detail
    );

    let _ = std::fs::remove_file(&oversized);
}
