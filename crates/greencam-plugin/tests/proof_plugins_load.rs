//! Acceptance proof for M4 Task 7 / Checkpoint 3 (plan.md §4, spec.md §5.7):
//! the two first-party Tier-1 proof bundles under `plugins/` discover, load,
//! and lint cleanly headlessly with zero Wasm instances. Heavy pixel-level E2E
//! (decode, compositing, GIF slices) is Task 8's `fixture_declarative_proof_plugins`,
//! not this test.

use std::path::Path;

use greencam_gpu::limits::GpuLimits;
use greencam_gpu::lint::validate_plugin_wgsl;
use greencam_gpu::texture::{decode_asset, AssetSource};
use greencam_plugin::state::PluginState;
use greencam_plugin::{PluginHost, PluginRegistry};
// `naga` is a direct dependency of `greencam-plugin`, so integration tests
// link it (same convention as `shader_lint_rejects_unbounded.rs`).
use naga::ShaderStage;

/// Workspace-root `plugins/` directory (this crate lives at `<root>/crates/greencam-plugin`).
const PLUGINS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins");

const PROOF_PLUGINS: [&str; 4] = [
    "tint-color",
    "image-sticker",
    "green-backdrop",
    "virtual-background",
];

/// (a) All four bundled packages discover from the workspace `plugins/` dir and land in
/// `PluginState::Enabled` with host-derived `trusted == false` (AM-4).
#[test]
fn both_proof_plugins_discover_enabled_and_untrusted() {
    let registry = PluginRegistry::discover_from_dirs(&[Path::new(PLUGINS_DIR)]);

    assert_eq!(
        registry.plugins().len(),
        PROOF_PLUGINS.len(),
        "exactly the four bundled plugins should be discovered, got {:?}",
        registry
            .plugins()
            .iter()
            .map(|d| &d.plugin_id)
            .collect::<Vec<_>>()
    );
    for plugin_id in PROOF_PLUGINS {
        assert!(
            registry.is_enabled(plugin_id),
            "{plugin_id} must be Enabled"
        );
        let diagnostics = registry
            .plugins()
            .iter()
            .find(|d| d.plugin_id == plugin_id)
            .unwrap_or_else(|| panic!("{plugin_id} missing from diagnostics"));
        assert_eq!(diagnostics.state, PluginState::Enabled);
        assert!(
            !diagnostics.trusted,
            "{plugin_id}: trust is host-derived, never author-asserted"
        );
        let loaded = registry
            .get(plugin_id)
            .unwrap_or_else(|| panic!("{plugin_id} did not load"));
        assert!(!loaded.manifest.trusted);
    }
}

/// (b) Zero Wasm instances: no `wasmi` anywhere in the load path (AM-32).
#[test]
fn proof_plugins_instantiate_zero_wasm_instances() {
    let host = PluginHost::new(8);
    let registry = PluginRegistry::discover_from_dirs(&[Path::new(PLUGINS_DIR)]);
    for plugin_id in PROOF_PLUGINS {
        assert!(
            registry.instantiate_layer(plugin_id, 1).is_some(),
            "{plugin_id} should instantiate a default layer"
        );
    }
    assert_eq!(host.wasm_instance_count(), 0);
}

/// (c) `tint.wgsl` survives the full load pipeline: the registry load runs
/// strict manifest validation, `compile_param_layout`, and
/// `lint::validate_tier1_filter_wgsl` (5-binding Tier-1 contract) in one pass.
/// Pinned here: the 64 B std140 span (header 32 + color 16 + strength 4,
/// rounded to 64), the param slot offsets, and both entry points on their
/// declared stages.
#[test]
fn tint_shader_loads_through_full_pipeline() {
    let registry = PluginRegistry::discover_from_dirs(&[Path::new(PLUGINS_DIR)]);
    let tint = registry.get("tint-color").expect("tint-color loads");

    // Lint passed (the pipeline returns Ok only post-lint): one shader, both
    // entry points at the manifest-declared stages.
    assert_eq!(tint.shaders.len(), 1);
    let entry_points = &tint.shaders[0].entry_points();
    assert!(entry_points
        .iter()
        .any(|e| e.name == "vs_main" && e.stage == ShaderStage::Vertex));
    assert!(entry_points
        .iter()
        .any(|e| e.name == "fs_main" && e.stage == ShaderStage::Fragment));

    // Layout matches the WGSL struct span exactly (spec.md §5.7: 64 B total).
    assert_eq!(tint.layout.total_bytes, 64);
    assert_eq!(tint.layout.slots.len(), 2);
    assert_eq!(tint.layout.slots[0].name, "color");
    assert_eq!(tint.layout.slots[0].offset, 32);
    assert_eq!(tint.layout.slots[1].name, "strength");
    assert_eq!(tint.layout.slots[1].offset, 48);

    // The lint-passed source is the packaged tint.wgsl.
    assert_eq!(tint.manifest.shaders[0].path, "shaders/tint.wgsl");
    assert!(tint.shaders[0].source().contains("fn fs_main"));

    // Render-plane defense in depth: the same source also passes
    // `greencam-gpu::lint::validate_plugin_wgsl` (independent Stage A/B lint;
    // not a re-export of the plugin lint).
    let gpu_linted = validate_plugin_wgsl(tint.shaders[0].source(), &GpuLimits::default())
        .expect("tint.wgsl must pass greencam-gpu lint too");
    assert_eq!(gpu_linted.source(), tint.shaders[0].source());
}

/// Decode sanity: all three sticker assets decode cleanly through
/// `greencam-gpu::texture::decode_asset` at the declared shapes (PNG still,
/// JPEG still, 2-slice GIF with 200 ms delays and differing slices).
#[test]
fn sticker_assets_decode_cleanly() {
    let registry = PluginRegistry::discover_from_dirs(&[Path::new(PLUGINS_DIR)]);
    let sticker = registry.get("image-sticker").expect("image-sticker loads");
    assert_eq!(sticker.asset_paths.len(), 3);
    let limits = GpuLimits::default();

    let png = decode_asset(
        &AssetSource::PngFile(sticker.asset_paths[0].clone()),
        &limits,
    )
    .expect("badge.png decodes");
    assert_eq!((png.width, png.height, png.layers), (32, 32, 1));

    let jpeg = decode_asset(
        &AssetSource::JpegFile(sticker.asset_paths[1].clone()),
        &limits,
    )
    .expect("frame.jpg decodes");
    assert_eq!((jpeg.width, jpeg.height, jpeg.layers), (32, 32, 1));

    let gif = decode_asset(
        &AssetSource::GifFile(sticker.asset_paths[2].clone()),
        &limits,
    )
    .expect("pulse.gif decodes");
    assert_eq!((gif.width, gif.height, gif.layers), (32, 32, 2));
    assert_eq!(gif.delays_ms, vec![200, 200]);
    let stride = (gif.width * gif.height * 4) as usize;
    assert_ne!(
        &gif.pixels[..stride],
        &gif.pixels[stride..2 * stride],
        "GIF slices must visibly differ"
    );
}
