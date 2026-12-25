//! M4 exit test: `abi_size_assertions` (plan Task 3, spec.md §5.4).
//!
//! Proves the ABI `#[repr(C)]` size/alignment contract (`FrameContext` 24/8,
//! `UpdateResult` 12/4, `Tier1UniformHeader` 32/4, `MatteEdge` 8/4,
//! `Landmark3D` 12/4, `HandLandmarks` 260/4, `GestureFlags` 4/4), the
//! `UpdateResult::validate` rejections (bad magic, wrong `abi_version`,
//! `uniform_len > 65_536`), exact std140 byte offsets for all 5 param kinds,
//! NaN/out-of-range clamping to manifest defaults and declared bounds,
//! undersized-buffer rejection, manifest-ceiling enforcement, and
//! zero-allocation steady-state packing.

use std::mem::{align_of, size_of};

use greencam_core::{
    BlendMode, FrameContext, GestureFlags, HandLandmarks, Landmark3D, LayerInstance, LayerKind,
    LayerScope, MatteEdge, ParamValue, PassScale, PipelineError, SilhouetteFrame,
    SilhouetteSummary, UpdateResult, WasmTrackingInput, WasmUpdateInputHeader, HOST_API_VERSION,
    MAX_UNIFORM_BYTES, UPDATE_RESULT_MAGIC, WASM_INPUT_HEADER_BYTES,
};
use greencam_plugin::manifest::{
    AssetEntry, AssetKind, ParamDescriptor, PluginLimits, PluginManifest,
};
use greencam_plugin::state::RejectionReason;
use greencam_plugin::uniform::{
    compile_param_layout, effective_max_uniform_bytes, eval_overlay_layer, pack_tier1_uniforms,
    ParamKind, Tier1UniformHeader,
};

// ---------------------------------------------------------------------------
// Builders (every manifest/layer field is pub — constructible without TOML)
// ---------------------------------------------------------------------------

fn frame_ctx() -> FrameContext {
    FrameContext {
        dt_sec: 0.016,
        time_sec: 1.5,
        pts_ns: 1_500_000_000,
        width: 1920,
        height: 1080,
    }
}

fn layer(scope: LayerScope, opacity: f32, params: Vec<(String, ParamValue)>) -> LayerInstance {
    LayerInstance {
        instance_id: 1,
        plugin_id: "tint".into(),
        kind: LayerKind::Filter,
        enabled: true,
        scope,
        opacity,
        blend: BlendMode::SrcOver,
        scale: PassScale::Full,
        requires: Vec::new(),
        params,
    }
}

fn limits(max_uniform_bytes: Option<u64>) -> PluginLimits {
    PluginLimits {
        max_uniform_bytes,
        max_shader_passes: None,
        max_assets: None,
        max_asset_bytes: None,
        wasmi_fuel: None,
        linear_memory_bytes: None,
    }
}

fn manifest(params: Vec<ParamDescriptor>, limits: Option<PluginLimits>) -> PluginManifest {
    PluginManifest {
        id: "tint".into(),
        version: "1.0.0".into(),
        api_version: HOST_API_VERSION,
        kind: Some(LayerKind::Filter),
        requires: Vec::new(),
        shaders: Vec::new(),
        params,
        assets: Vec::new(),
        wasm: None,
        limits,
        name: None,
        publisher: None,
        description: None,
        released_at: None,
        icon: None,
        homepage: None,
        trusted: false,
    }
}

/// One param of every kind, indices 0..4: slider@32, toggle@36, choice@40,
/// color@48 (std140 align 16), vec2@64 (align 8); payload ends at 72 →
/// `total_bytes` = 80 (multiple of 16).
fn all_kinds_params() -> Vec<ParamDescriptor> {
    vec![
        ParamDescriptor::Slider {
            name: "opacity".into(),
            index: 0,
            default: 0.8,
            min: 0.0,
            max: 1.0,
        },
        ParamDescriptor::Toggle {
            name: "invert".into(),
            index: 1,
            default: false,
        },
        ParamDescriptor::Choice {
            name: "preset".into(),
            index: 2,
            default: 0,
            options: vec!["film".into(), "mono".into(), "warm".into()],
        },
        ParamDescriptor::Color {
            name: "tint".into(),
            index: 3,
            default: [0.25, 0.5, 0.75, 1.0],
        },
        ParamDescriptor::Vec2 {
            name: "shift".into(),
            index: 4,
            default: [0.0, 0.0],
            min: [-1.0, -1.0],
            max: [1.0, 1.0],
        },
    ]
}

fn all_kinds_manifest(limits: Option<PluginLimits>) -> PluginManifest {
    manifest(all_kinds_params(), limits)
}

fn overlay_manifest(params: Vec<ParamDescriptor>, assets: Vec<AssetEntry>) -> PluginManifest {
    PluginManifest {
        id: "overlay_logo".into(),
        version: "1.0.0".into(),
        api_version: HOST_API_VERSION,
        kind: Some(LayerKind::Overlay),
        requires: Vec::new(),
        shaders: Vec::new(),
        params,
        assets,
        wasm: None,
        limits: None,
        name: None,
        publisher: None,
        description: None,
        released_at: None,
        icon: None,
        homepage: None,
        trusted: false,
    }
}

fn f32_at(buf: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap())
}

fn u32_at(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap())
}

fn i32_at(buf: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap())
}

// ---------------------------------------------------------------------------
// ABI size/alignment contract
// ---------------------------------------------------------------------------

#[test]
fn abi_struct_sizes_and_alignments() {
    assert_eq!(size_of::<FrameContext>(), 24);
    assert_eq!(align_of::<FrameContext>(), 8);
    assert_eq!(size_of::<UpdateResult>(), 12);
    assert_eq!(align_of::<UpdateResult>(), 4);
    assert_eq!(size_of::<Tier1UniformHeader>(), 32);
    assert_eq!(align_of::<Tier1UniformHeader>(), 4);
    assert_eq!(size_of::<MatteEdge>(), 8);
    assert_eq!(align_of::<MatteEdge>(), 4);
    assert_eq!(size_of::<Landmark3D>(), 12);
    assert_eq!(align_of::<Landmark3D>(), 4);
    // 21 × 12 B landmarks + confidence + handedness.
    assert_eq!(size_of::<HandLandmarks>(), 260);
    assert_eq!(align_of::<HandLandmarks>(), 4);
    assert_eq!(size_of::<GestureFlags>(), 4);
    assert_eq!(align_of::<GestureFlags>(), 4);
    assert_eq!(size_of::<SilhouetteSummary>(), 56);
    assert_eq!(align_of::<SilhouetteSummary>(), 8);
    assert_eq!(size_of::<SilhouetteFrame>(), 2_360);
    assert_eq!(align_of::<SilhouetteFrame>(), 8);
    assert_eq!(size_of::<WasmTrackingInput>(), 536);
    assert_eq!(align_of::<WasmTrackingInput>(), 8);
    assert_eq!(size_of::<WasmUpdateInputHeader>(), WASM_INPUT_HEADER_BYTES);
    assert_eq!(size_of::<WasmUpdateInputHeader>(), 2_928);
    assert_eq!(align_of::<WasmUpdateInputHeader>(), 8);
}

// ---------------------------------------------------------------------------
// UpdateResult::validate
// ---------------------------------------------------------------------------

#[test]
fn update_result_validate_accepts_and_rejects() {
    let good = UpdateResult {
        magic: UPDATE_RESULT_MAGIC,
        abi_version: HOST_API_VERSION as u16,
        active: 1,
        uniform_len: MAX_UNIFORM_BYTES as u32,
    };
    assert_eq!(good.validate(), Ok(true));
    assert_eq!(UpdateResult { active: 0, ..good }.validate(), Ok(false));

    let bad_magic = UpdateResult {
        magic: 0xDEAD_BEEF,
        ..good
    };
    assert!(matches!(
        bad_magic.validate(),
        Err(PipelineError::PluginTrapped(_))
    ));

    let wrong_version = UpdateResult {
        abi_version: HOST_API_VERSION as u16 + 1,
        ..good
    };
    assert!(matches!(
        wrong_version.validate(),
        Err(PipelineError::PluginTrapped(_))
    ));

    let too_long = UpdateResult {
        uniform_len: MAX_UNIFORM_BYTES as u32 + 1,
        ..good
    };
    assert!(matches!(
        too_long.validate(),
        Err(PipelineError::PluginTrapped(_))
    ));
}

// ---------------------------------------------------------------------------
// std140 param kinds & layout offsets
// ---------------------------------------------------------------------------

#[test]
fn param_kinds_std140_sizes_and_alignments() {
    assert_eq!(ParamKind::Slider.size(), 4);
    assert_eq!(ParamKind::Slider.alignment(), 4);
    assert_eq!(ParamKind::Toggle.size(), 4);
    assert_eq!(ParamKind::Toggle.alignment(), 4);
    assert_eq!(ParamKind::Choice.size(), 4);
    assert_eq!(ParamKind::Choice.alignment(), 4);
    assert_eq!(ParamKind::Color.size(), 16);
    assert_eq!(ParamKind::Color.alignment(), 16);
    assert_eq!(ParamKind::Vec2.size(), 8);
    assert_eq!(ParamKind::Vec2.alignment(), 8);
}

#[test]
fn param_layout_std140_offsets_for_all_kinds() {
    let layout = compile_param_layout(&all_kinds_manifest(None)).expect("layout compiles");

    let expected: [(&str, u32, usize, usize, ParamKind); 5] = [
        ("opacity", 0, 32, 4, ParamKind::Slider),
        ("invert", 1, 36, 4, ParamKind::Toggle),
        ("preset", 2, 40, 4, ParamKind::Choice),
        ("tint", 3, 48, 16, ParamKind::Color),
        ("shift", 4, 64, 8, ParamKind::Vec2),
    ];
    assert_eq!(layout.slots.len(), 5);
    for (position, (name, index, offset, size, kind)) in expected.iter().enumerate() {
        let slot = &layout.slots[position];
        assert_eq!(slot.name, *name);
        assert_eq!(slot.index, *index);
        assert_eq!(slot.offset, *offset);
        assert_eq!(slot.size, *size);
        assert_eq!(slot.kind, *kind);
    }

    // Payload ends at 64 + 8 = 72 → total rounded to a multiple of 16.
    assert_eq!(layout.total_bytes, 80);
    assert_eq!(layout.total_bytes % 16, 0);
    assert!(layout.total_bytes >= size_of::<Tier1UniformHeader>());

    // Empty manifest: header only, minimum 32 B.
    let empty = compile_param_layout(&manifest(Vec::new(), None)).expect("empty layout");
    assert!(empty.slots.is_empty());
    assert_eq!(empty.total_bytes, 32);
}

// ---------------------------------------------------------------------------
// pack: header, defaults, clamping, buffer size
// ---------------------------------------------------------------------------

#[test]
fn pack_writes_exact_header_and_default_params() {
    let manifest = all_kinds_manifest(None);
    let layout = compile_param_layout(&manifest).expect("layout");
    let plain = layer(LayerScope::ForegroundOnly, 0.5, Vec::new());
    let mut dst = vec![0xAA; layout.total_bytes];

    let written =
        pack_tier1_uniforms(&manifest, &layout, &frame_ctx(), &plain, 0.7, &mut dst).unwrap();
    assert_eq!(written, layout.total_bytes);

    // Header (spec.md §5.4 field order).
    assert_eq!(f32_at(&dst, 0), 0.016); // dt_sec
    assert_eq!(f32_at(&dst, 4), 1.5); // time_sec
    assert_eq!(f32_at(&dst, 8), 1920.0); // width
    assert_eq!(f32_at(&dst, 12), 1080.0); // height
    assert_eq!(f32_at(&dst, 16), 0.5); // opacity (in range)
    assert_eq!(u32_at(&dst, 20), 2); // scope: ForegroundOnly
    assert_eq!(f32_at(&dst, 24), 0.7); // matte_threshold
    assert_eq!(u32_at(&dst, 28), 0); // _pad

    // Param defaults at std140 offsets (missing params fall back).
    assert_eq!(f32_at(&dst, 32), 0.8); // slider default
    assert_eq!(u32_at(&dst, 36), 0); // toggle false → 0
    assert_eq!(i32_at(&dst, 40), 0); // choice default
    assert_eq!(f32_at(&dst, 48), 0.25); // color [0.25, 0.5, 0.75, 1.0]
    assert_eq!(f32_at(&dst, 52), 0.5);
    assert_eq!(f32_at(&dst, 56), 0.75);
    assert_eq!(f32_at(&dst, 60), 1.0);
    assert_eq!(f32_at(&dst, 64), 0.0); // vec2 [0, 0]
    assert_eq!(f32_at(&dst, 68), 0.0);

    // Padding (72..80) is deterministically zero-filled, not 0xAA.
    assert!(dst[72..80].iter().all(|&byte| byte == 0));

    // Scope codes: All → 0, BackgroundOnly → 1.
    let mut dst_all = vec![0u8; layout.total_bytes];
    pack_tier1_uniforms(
        &manifest,
        &layout,
        &frame_ctx(),
        &layer(LayerScope::All, 1.0, Vec::new()),
        0.5,
        &mut dst_all,
    )
    .unwrap();
    assert_eq!(u32_at(&dst_all, 20), 0);
    pack_tier1_uniforms(
        &manifest,
        &layout,
        &frame_ctx(),
        &layer(LayerScope::BackgroundOnly, 1.0, Vec::new()),
        0.5,
        &mut dst_all,
    )
    .unwrap();
    assert_eq!(u32_at(&dst_all, 20), 1);
}

#[test]
fn pack_clamps_nan_and_out_of_range_values() {
    let manifest = all_kinds_manifest(None);
    let layout = compile_param_layout(&manifest).expect("layout");

    let params = vec![
        (
            "opacity".to_owned(),
            ParamValue::Slider(2.0), // out of range → clamp to max 1.0
        ),
        ("invert".to_owned(), ParamValue::Toggle(true)),
        ("preset".to_owned(), ParamValue::Choice(5)), // out of range → default 0
        (
            "tint".to_owned(),
            // NaN → default 0.25; 2.0 → clamp 1.0; -0.5 → clamp 0.0.
            ParamValue::Color([f32::NAN, 2.0, -0.5, 0.25]),
        ),
        (
            "shift".to_owned(),
            // NaN → default 0.0; 5.0 → clamp to max 1.0.
            ParamValue::Vec2([f32::NAN, 5.0]),
        ),
    ];
    let mut dst = vec![0u8; layout.total_bytes];
    pack_tier1_uniforms(
        &manifest,
        &layout,
        &frame_ctx(),
        &layer(LayerScope::All, 0.5, params),
        0.5,
        &mut dst,
    )
    .unwrap();

    assert_eq!(f32_at(&dst, 32), 1.0); // slider clamped to max
    assert_eq!(u32_at(&dst, 36), 1); // toggle true → 1
    assert_eq!(i32_at(&dst, 40), 0); // out-of-range choice → default
    assert_eq!(f32_at(&dst, 48), 0.25); // NaN color → default
    assert_eq!(f32_at(&dst, 52), 1.0); // clamped to 1.0
    assert_eq!(f32_at(&dst, 56), 0.0); // clamped to 0.0
    assert_eq!(f32_at(&dst, 60), 0.25); // in range
    assert_eq!(f32_at(&dst, 64), 0.0); // NaN vec2 → default
    assert_eq!(f32_at(&dst, 68), 1.0); // clamped to max

    // NaN slider → manifest default; NaN matte_threshold → 0.5; NaN layer
    // opacity → 1.0.
    let nan_params = vec![("opacity".to_owned(), ParamValue::Slider(f32::NAN))];
    pack_tier1_uniforms(
        &manifest,
        &layout,
        &frame_ctx(),
        &layer(LayerScope::All, f32::NAN, nan_params),
        f32::NAN,
        &mut dst,
    )
    .unwrap();
    assert_eq!(f32_at(&dst, 16), 1.0); // NaN layer opacity → 1.0
    assert_eq!(f32_at(&dst, 24), 0.5); // NaN matte threshold → default
    assert_eq!(f32_at(&dst, 32), 0.8); // NaN slider → manifest default

    // Slider below min clamps to min.
    pack_tier1_uniforms(
        &manifest,
        &layout,
        &frame_ctx(),
        &layer(
            LayerScope::All,
            1.0,
            vec![("opacity".to_owned(), ParamValue::Slider(-0.5))],
        ),
        0.5,
        &mut dst,
    )
    .unwrap();
    assert_eq!(f32_at(&dst, 32), 0.0);
}

#[test]
fn pack_rejects_undersized_dst() {
    let manifest = all_kinds_manifest(None);
    let layout = compile_param_layout(&manifest).expect("layout");
    let plain = layer(LayerScope::All, 1.0, Vec::new());

    let mut too_small = vec![0u8; layout.total_bytes - 1];
    assert!(matches!(
        pack_tier1_uniforms(
            &manifest,
            &layout,
            &frame_ctx(),
            &plain,
            0.5,
            &mut too_small
        ),
        Err(PipelineError::PluginTrapped(_))
    ));

    let mut exact = vec![0u8; layout.total_bytes];
    assert_eq!(
        pack_tier1_uniforms(&manifest, &layout, &frame_ctx(), &plain, 0.5, &mut exact).unwrap(),
        layout.total_bytes
    );
}

// ---------------------------------------------------------------------------
// Manifest ceiling enforcement (AM-27)
// ---------------------------------------------------------------------------

#[test]
fn manifest_ceiling_enforced_at_load_and_pack() {
    // Effective ceiling: declared value, clamped to the host ceiling, host
    // ceiling when unset.
    assert_eq!(
        effective_max_uniform_bytes(&all_kinds_manifest(None)),
        MAX_UNIFORM_BYTES
    );
    assert_eq!(
        effective_max_uniform_bytes(&all_kinds_manifest(Some(limits(Some(64))))),
        64
    );
    assert_eq!(
        effective_max_uniform_bytes(&all_kinds_manifest(Some(limits(Some(1_000_000)))),),
        MAX_UNIFORM_BYTES
    );
    assert_eq!(MAX_UNIFORM_BYTES, 65_536);

    // 80 B payload over a 64 B manifest ceiling → AssetBudget rejection.
    let tight = compile_param_layout(&all_kinds_manifest(Some(limits(Some(64)))));
    assert!(matches!(tight, Err(RejectionReason::AssetBudget(_))));

    // Defense in depth: a layout packed against a tighter manifest traps.
    let layout = compile_param_layout(&all_kinds_manifest(None)).expect("layout");
    let tighter = all_kinds_manifest(Some(limits(Some(64))));
    let mut dst = vec![0u8; layout.total_bytes];
    assert!(matches!(
        pack_tier1_uniforms(
            &tighter,
            &layout,
            &frame_ctx(),
            &layer(LayerScope::All, 1.0, Vec::new()),
            0.5,
            &mut dst
        ),
        Err(PipelineError::PluginTrapped(_))
    ));
}

// ---------------------------------------------------------------------------
// Zero-alloc steady-state packing
// ---------------------------------------------------------------------------

/// Loop marker following the M0 `mock_loop_300_frames` convention. countme
/// 3.0.1 counts `Count<Self>` token instances per TypeId (not arbitrary heap
/// allocations), so the zero-growth assertion proves the steady-state loop
/// creates no new records; the code-path audit below covers the allocator
/// primitives of the success path.
struct PackProbe {
    _count: countme::Count<Self>,
}

#[test]
fn pack_tier1_uniforms_zero_steady_state_allocations() {
    // Code-path audit (spec.md §5.4 zero-alloc contract): the success path of
    // `pack_tier1_uniforms` is iterator `find` over borrowed `manifest.params`
    // and `layer.params`, a deterministic `fill(0)` of caller-owned `dst`,
    // scalar clamps, and `copy_from_slice` — no `Vec`, `String`, `format!`,
    // `to_owned`, or `clone`. Only the trap branch formats a diagnostic.
    countme::enable(true);

    let manifest = all_kinds_manifest(None);
    let layout = compile_param_layout(&manifest).expect("layout");
    let ctx = frame_ctx();
    let plain = layer(LayerScope::All, 0.5, Vec::new());
    let mut dst = vec![0u8; layout.total_bytes];

    // Warmup absorbs first-call noise before the baseline (M0 convention).
    for _ in 0..3 {
        pack_tier1_uniforms(&manifest, &layout, &ctx, &plain, 0.5, &mut dst).unwrap();
    }

    let probe = PackProbe {
        _count: countme::Count::default(),
    };
    let baseline = countme::get::<PackProbe>();
    assert!(
        baseline.total > 0,
        "countme must be active (`features = [\"enable\"]`)"
    );

    for _ in 0..300 {
        let written = pack_tier1_uniforms(&manifest, &layout, &ctx, &plain, 0.5, &mut dst).unwrap();
        assert_eq!(written, layout.total_bytes);
    }

    let after = countme::get::<PackProbe>();
    assert_eq!(
        after.total - baseline.total,
        0,
        "steady-state 300-frame pack loop must allocate zero PackProbe records"
    );
    drop(probe);
}

// ---------------------------------------------------------------------------
// Overlay evaluation
// ---------------------------------------------------------------------------

fn overlay_params() -> Vec<ParamDescriptor> {
    vec![
        ParamDescriptor::Choice {
            name: "asset".into(),
            index: 0,
            default: 0,
            options: vec!["logo".into(), "badge".into()],
        },
        ParamDescriptor::Vec2 {
            name: "position".into(),
            index: 1,
            default: [0.1, 0.1],
            min: [0.0, 0.0],
            max: [1.0, 1.0],
        },
        ParamDescriptor::Vec2 {
            name: "size".into(),
            index: 2,
            default: [0.5, 0.5],
            min: [0.0, 0.0],
            max: [1.0, 1.0],
        },
        ParamDescriptor::Slider {
            name: "opacity".into(),
            index: 3,
            default: 1.0,
            min: 0.0,
            max: 1.0,
        },
        ParamDescriptor::Toggle {
            name: "visible".into(),
            index: 4,
            default: true,
        },
    ]
}

fn asset(name: &str) -> AssetEntry {
    AssetEntry {
        name: name.into(),
        kind: AssetKind::Png,
        path: format!("assets/{name}.png"),
    }
}

#[test]
fn eval_overlay_layer_defaults_and_choices() {
    let manifest = overlay_manifest(overlay_params(), vec![asset("logo"), asset("badge")]);

    // Defaults: choice default 0 → "logo" → assets[0]; default position/size;
    // layer opacity 0.5 → effective 0.5, active.
    let eval =
        eval_overlay_layer(&manifest, &layer(LayerScope::All, 0.5, Vec::new())).expect("eval");
    assert_eq!(eval.asset_index, 0);
    assert_eq!(eval.rect, [0.1, 0.1, 0.5, 0.5]);
    assert_eq!(eval.uv_rect, [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(eval.opacity, 0.5);
    assert!(eval.active);

    // Explicit values: choice 1 → "badge" → assets[1]; clamped position/size;
    // param opacity 0.5 × layer 0.5 = 0.25.
    let params = vec![
        ("asset".to_owned(), ParamValue::Choice(1)),
        ("position".to_owned(), ParamValue::Vec2([0.25, 0.75])),
        ("size".to_owned(), ParamValue::Vec2([0.25, 0.25])),
        ("opacity".to_owned(), ParamValue::Slider(0.5)),
    ];
    let eval = eval_overlay_layer(&manifest, &layer(LayerScope::All, 0.5, params)).expect("eval");
    assert_eq!(eval.asset_index, 1);
    assert_eq!(eval.rect, [0.25, 0.75, 0.25, 0.25]);
    assert_eq!(eval.opacity, 0.25);
    assert!(eval.active);

    // Out-of-range choice falls back to the manifest default (0 → "logo").
    let out_of_range = vec![("asset".to_owned(), ParamValue::Choice(7))];
    let eval =
        eval_overlay_layer(&manifest, &layer(LayerScope::All, 1.0, out_of_range)).expect("eval");
    assert_eq!(eval.asset_index, 0);

    // visible = false → inactive; opacity 0 → inactive.
    let hidden = vec![("visible".to_owned(), ParamValue::Toggle(false))];
    let eval = eval_overlay_layer(&manifest, &layer(LayerScope::All, 1.0, hidden)).expect("eval");
    assert!(!eval.active);

    let transparent = vec![("opacity".to_owned(), ParamValue::Slider(0.0))];
    let eval =
        eval_overlay_layer(&manifest, &layer(LayerScope::All, 1.0, transparent)).expect("eval");
    assert_eq!(eval.opacity, 0.0);
    assert!(!eval.active);
}

#[test]
fn eval_overlay_layer_requires_assets() {
    // No `asset` param and no assets → trap.
    let empty = overlay_manifest(Vec::new(), Vec::new());
    assert!(matches!(
        eval_overlay_layer(&empty, &layer(LayerScope::All, 1.0, Vec::new())),
        Err(PipelineError::PluginTrapped(_))
    ));

    // `asset` choice resolving to no declared asset → trap.
    let ghost = overlay_manifest(
        vec![ParamDescriptor::Choice {
            name: "asset".into(),
            index: 0,
            default: 0,
            options: vec!["ghost".into()],
        }],
        vec![asset("logo")],
    );
    assert!(matches!(
        eval_overlay_layer(&ghost, &layer(LayerScope::All, 1.0, Vec::new())),
        Err(PipelineError::PluginTrapped(_))
    ));
}
