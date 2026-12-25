//! Tier-1 uniform layout, zero-alloc packing & overlay evaluation
//! (M4 Task 3, spec.md §5.4, AM-27, AM-32).
//!
//! * [`Tier1UniformHeader`] — the canonical 32-byte `#[repr(C)]` header every
//!   Tier-1 filter uniform buffer starts with (compile-time size/align asserts).
//! * [`compile_param_layout`] — load-time WGSL `std140` layout compiler:
//!   params in manifest `index` order, each aligned to its kind's alignment
//!   (4/8/16), `total_bytes` rounded up to a multiple of 16 (minimum 32), and
//!   `total_bytes <= effective_max_uniform_bytes(manifest)` enforced at load.
//! * [`pack_tier1_uniforms`] — per-frame packer into caller-owned `dst` with
//!   ZERO heap allocation on the success path: header + validated/clamped
//!   `layer.params` (matched by name, written in `index` order), NaN/out-of-range
//!   values clamped/reset to manifest defaults, deterministic zero-fill of
//!   padding. Only the trap (error) branch formats a diagnostic message.
//! * [`eval_overlay_layer`] — zero-alloc evaluation of the standard Tier-1
//!   overlay params (`asset`, `position`, `size`, `opacity`, `visible`).
//!
//! DEVIATION NOTE (spec.md §5.4 references `manifest.effective_max_uniform_bytes()`):
//! `PluginManifest` ships no such helper, and this task must not edit
//! `manifest.rs`, so the ceiling logic lives here as the free function
//! [`effective_max_uniform_bytes`]: the manifest's `limits.max_uniform_bytes`
//! when present, clamped to the host ceiling [`MAX_UNIFORM_BYTES`] (65,536 B,
//! AM-27), defaulting to the host ceiling when unset. `validate_limits` already
//! rejects manifests declaring ceilings above the host ceiling; the `.min()`
//! here is defense in depth.

use std::borrow::Cow;

use greencam_core::{
    FrameContext, LayerInstance, LayerScope, MatteEdge, ParamValue, PipelineError,
    MAX_UNIFORM_BYTES,
};

use crate::manifest::{ParamDescriptor, PluginManifest};
use crate::state::RejectionReason;

/// Canonical 32-byte uniform header prefix for every Tier-1 filter payload
/// (spec.md §5.4). `#[repr(C)]` with compile-time size/align assertions.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Tier1UniformHeader {
    /// Frame delta time in seconds (byte 0..4).
    pub dt_sec: f32,
    /// Absolute pipeline time in seconds (byte 4..8).
    pub time_sec: f32,
    /// Output width in pixels as f32 (byte 8..12).
    pub width: f32,
    /// Output height in pixels as f32 (byte 12..16).
    pub height: f32,
    /// Effective layer opacity, clamped `0.0..=1.0` (byte 16..20).
    pub opacity: f32,
    /// Scope code: 0 = All, 1 = BackgroundOnly, 2 = ForegroundOnly (byte 20..24).
    pub scope: u32,
    /// `PipelineConfig.matte_edge.threshold`, clamped `0.0..=1.0` (byte 24..28).
    pub matte_threshold: f32,
    /// Texture-array slice index for asset-backed Tier-1 filters; `0` for
    /// non-asset filters or static images, animated GIF frame index otherwise
    /// (byte 28..32).
    pub asset_slice: u32,
}

const _: () = assert!(core::mem::size_of::<Tier1UniformHeader>() == 32);
const _: () = assert!(core::mem::align_of::<Tier1UniformHeader>() == 4);
const _: () = assert!(core::mem::offset_of!(Tier1UniformHeader, asset_slice) == 28);

/// WGSL `std140` uniform payload kind for one manifest param (spec.md §5.4).
///
/// Sizes/alignments follow the WGSL uniform-buffer layout rules: scalar
/// `f32`/`i32`/`u32`/bool are 4-byte scalars (align 4), `vec2<f32>` is 8 B
/// (align 8), `vec4<f32>` is 16 B (align 16).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParamKind {
    /// Slider → `f32`.
    Slider,
    /// Toggle → `bool` (4-byte std140 scalar).
    Toggle,
    /// Choice → `i32`.
    Choice,
    /// Color → `vec4<f32>`.
    Color,
    /// Vec2 → `vec2<f32>`.
    Vec2,
}

impl ParamKind {
    /// std140 size in bytes.
    pub const fn size(self) -> usize {
        match self {
            Self::Slider | Self::Toggle | Self::Choice => 4,
            Self::Color => 16,
            Self::Vec2 => 8,
        }
    }

    /// std140 alignment in bytes.
    pub const fn alignment(self) -> usize {
        match self {
            Self::Slider | Self::Toggle | Self::Choice => 4,
            Self::Color => 16,
            Self::Vec2 => 8,
        }
    }

    /// Uniform payload kind for a descriptor, or `None` for `file` params —
    /// those occupy **0 WGSL uniform bytes** (shaders never see OS paths,
    /// M5 spec §6.1A) and are skipped by [`compile_param_layout`].
    fn of(descriptor: &ParamDescriptor) -> Option<Self> {
        match descriptor {
            ParamDescriptor::Slider { .. } => Some(Self::Slider),
            ParamDescriptor::Toggle { .. } => Some(Self::Toggle),
            ParamDescriptor::Choice { .. } => Some(Self::Choice),
            ParamDescriptor::Color { .. } => Some(Self::Color),
            ParamDescriptor::Vec2 { .. } => Some(Self::Vec2),
            ParamDescriptor::File { .. } => None,
        }
    }
}

/// One packed param slot inside a [`ParamLayout`].
#[derive(Clone, Debug, PartialEq)]
pub struct ParamSlot {
    /// Manifest `index` (contiguous `0..params.len()`).
    pub index: u32,
    /// Param name (matches `layer.params` keys).
    pub name: String,
    /// Byte offset from the start of the uniform buffer.
    pub offset: usize,
    /// Byte size (std140).
    pub size: usize,
    /// Payload kind.
    pub kind: ParamKind,
}

/// Load-time compiled `std140` layout of one manifest's uniform payload:
/// [`Tier1UniformHeader`] (32 B) followed by every param slot in `index`
/// order, `total_bytes` rounded up to a multiple of 16 (minimum 32).
#[derive(Clone, Debug, PartialEq)]
pub struct ParamLayout {
    /// Slots in manifest `index` order.
    pub slots: Vec<ParamSlot>,
    /// Total uniform buffer byte length the packer writes.
    pub total_bytes: usize,
}

impl ParamLayout {
    /// The slot for a manifest `index`, if present.
    pub fn slot_at(&self, index: u32) -> Option<&ParamSlot> {
        self.slots.iter().find(|slot| slot.index == index)
    }
}

/// Effective manifest uniform ceiling in bytes (DEVIATION NOTE in the module
/// docs): `limits.max_uniform_bytes` when declared, clamped to the host
/// ceiling [`MAX_UNIFORM_BYTES`]; the host ceiling when unset.
pub fn effective_max_uniform_bytes(manifest: &PluginManifest) -> usize {
    manifest
        .limits
        .and_then(|limits| limits.max_uniform_bytes)
        .map(|declared| declared.min(MAX_UNIFORM_BYTES as u64))
        .map(|declared| usize::try_from(declared).unwrap_or(MAX_UNIFORM_BYTES))
        .unwrap_or(MAX_UNIFORM_BYTES)
}

/// Compiles the load-time WGSL `std140` [`ParamLayout`] for `manifest`
/// (spec.md §5.4): starts at `size_of::<Tier1UniformHeader>()` (32), aligns
/// each param (in `index` order) to its kind's alignment, and enforces
/// `total_bytes <= effective_max_uniform_bytes(manifest)` (AM-27).
///
/// Load-time schema/budget violations are [`RejectionReason`]s — never
/// `PipelineError` (manifest.rs convention, spec.md §5.2 line 277).
pub fn compile_param_layout(manifest: &PluginManifest) -> Result<ParamLayout, RejectionReason> {
    compile_param_layout_with_ceiling(manifest, effective_max_uniform_bytes(manifest))
}

/// Same as [`compile_param_layout`], checking `total_bytes <= ceiling` instead
/// of `manifest.limits.max_uniform_bytes`. Used for Tier-2 interactive plugins,
/// where `manifest.limits.max_uniform_bytes` caps the Wasm *output* shader
/// uniform block rather than the *input* inspector params block (M7 spec §6.3A).
pub fn compile_param_layout_with_ceiling(
    manifest: &PluginManifest,
    ceiling: usize,
) -> Result<ParamLayout, RejectionReason> {
    // `validate_params` guarantees unique indices in `0..params.len()`
    // (⇒ contiguous `0..len`); sort defensively and re-verify so a
    // hand-constructed manifest cannot produce a gappy layout.
    let mut ordered: Vec<&ParamDescriptor> = manifest.params.iter().collect();
    ordered.sort_by_key(|param| param.index());
    for (position, param) in ordered.iter().enumerate() {
        if param.index() as usize != position {
            return Err(RejectionReason::ManifestInvalid(format!(
                "param \"{}\" index {} is not contiguous at position {position}",
                param.name(),
                param.index()
            )));
        }
    }

    let mut offset = core::mem::size_of::<Tier1UniformHeader>();
    let mut slots = Vec::with_capacity(ordered.len());
    for param in ordered {
        // `file` params occupy 0 WGSL uniform bytes (M5 spec §6.1A): skip
        // them entirely — no slot, no payload, shaders never see OS paths.
        let Some(kind) = ParamKind::of(param) else {
            continue;
        };
        offset = offset.next_multiple_of(kind.alignment());
        slots.push(ParamSlot {
            index: param.index(),
            name: param.name().to_owned(),
            offset,
            size: kind.size(),
            kind,
        });
        offset += kind.size();
    }
    // WGSL uniform struct alignment: multiple of 16 when the payload contains
    // a `vec4` or header multiples; minimum 32 bytes (header size).
    let total_bytes = offset
        .next_multiple_of(16)
        .max(core::mem::size_of::<Tier1UniformHeader>());

    let ceiling = ceiling.min(MAX_UNIFORM_BYTES);
    if total_bytes > ceiling {
        return Err(RejectionReason::AssetBudget(format!(
            "uniform payload {total_bytes} B exceeds manifest ceiling {ceiling} B (AM-27)"
        )));
    }

    Ok(ParamLayout { slots, total_bytes })
}

/// Packs [`Tier1UniformHeader`] + validated/clamped `layer.params` (matched
/// by param name in `layer.params`, written in manifest `index` order) into
/// caller-owned `dst` with ZERO heap allocation on the success path
/// (spec.md §5.4). Missing or type-mismatched params fall back to manifest
/// defaults; out-of-range values are clamped to their declared bounds and
/// NaN values reset to defaults (`03` §4, `05` §3).
///
/// Returns the number of bytes written (`layout.total_bytes`). Returns
/// `Err(PipelineError::PluginTrapped(_))` when the layout exceeds the
/// manifest's effective ceiling or `dst` is smaller than `layout.total_bytes`
/// — the trap branch may format a diagnostic; the pack path itself never
/// allocates (`Vec`, `String`, `format!`, `clone`).
pub fn pack_tier1_uniforms(
    manifest: &PluginManifest,
    layout: &ParamLayout,
    ctx: &FrameContext,
    layer: &LayerInstance,
    matte_threshold: f32,
    dst: &mut [u8],
) -> Result<usize, PipelineError> {
    pack_tier1_uniforms_with_slice(manifest, layout, ctx, layer, matte_threshold, 0, dst)
}

/// Same as [`pack_tier1_uniforms`], setting [`Tier1UniformHeader::asset_slice`]
/// at byte offset `28..32` for asset-backed Tier-1 filters (M6 spec §6.4).
pub fn pack_tier1_uniforms_with_slice(
    manifest: &PluginManifest,
    layout: &ParamLayout,
    ctx: &FrameContext,
    layer: &LayerInstance,
    matte_threshold: f32,
    asset_slice: u32,
    dst: &mut [u8],
) -> Result<usize, PipelineError> {
    let ceiling = effective_max_uniform_bytes(manifest);
    pack_header_and_params(
        manifest,
        layout,
        ctx,
        layer,
        matte_threshold,
        asset_slice,
        ceiling,
        dst,
    )
}

/// Packs [`Tier1UniformHeader`] (32 B) + validated/clamped `std140` manifest
/// params for a Tier-2 interactive Wasm guest input buffer (M7 spec §6.3A).
///
/// Validates `layout.total_bytes <= MAX_UNIFORM_BYTES` (decoupled from
/// `manifest.limits.max_uniform_bytes`, which caps the Wasm *output* shader
/// uniform block). Zero heap allocation on the success path.
pub fn pack_tier2_params(
    manifest: &PluginManifest,
    layout: &ParamLayout,
    ctx: &FrameContext,
    layer: &LayerInstance,
    matte_threshold: f32,
    dst: &mut [u8],
) -> Result<usize, PipelineError> {
    pack_header_and_params(
        manifest,
        layout,
        ctx,
        layer,
        matte_threshold,
        0,
        MAX_UNIFORM_BYTES,
        dst,
    )
}

#[allow(clippy::too_many_arguments)]
fn pack_header_and_params(
    manifest: &PluginManifest,
    layout: &ParamLayout,
    ctx: &FrameContext,
    layer: &LayerInstance,
    matte_threshold: f32,
    asset_slice: u32,
    ceiling: usize,
    dst: &mut [u8],
) -> Result<usize, PipelineError> {
    if layout.total_bytes > ceiling || dst.len() < layout.total_bytes {
        // Trap path only: a diagnostic format! here is off the hot path.
        return Err(PipelineError::PluginTrapped(Cow::Owned(format!(
            "uniform pack needs {} B (manifest ceiling {} B, dst {} B)",
            layout.total_bytes,
            ceiling,
            dst.len()
        ))));
    }

    // Zero-fill so padding bytes are deterministic.
    dst[..layout.total_bytes].fill(0);

    let header = Tier1UniformHeader {
        dt_sec: ctx.dt_sec,
        time_sec: ctx.time_sec,
        width: ctx.width as f32,
        height: ctx.height as f32,
        opacity: clamp_unit(layer.opacity),
        scope: scope_code(layer.scope),
        matte_threshold: MatteEdge::clamped(0, matte_threshold).threshold,
        asset_slice,
    };
    write_f32(dst, 0, header.dt_sec);
    write_f32(dst, 4, header.time_sec);
    write_f32(dst, 8, header.width);
    write_f32(dst, 12, header.height);
    write_f32(dst, 16, header.opacity);
    write_u32(dst, 20, header.scope);
    write_f32(dst, 24, header.matte_threshold);
    write_u32(dst, 28, header.asset_slice);

    for slot in &layout.slots {
        let descriptor = manifest
            .params
            .iter()
            .find(|param| param.name() == slot.name.as_str());
        let Some(descriptor) = descriptor else {
            // Layout compiled from this manifest ⇒ always found; keep zeros.
            continue;
        };
        let value = layer
            .params
            .iter()
            .find(|(name, _)| name == slot.name.as_str())
            .map(|(_, value)| value);
        write_param(dst, slot, descriptor, value);
    }

    Ok(layout.total_bytes)
}

/// Writes one param slot's std140 bytes, clamping NaN/out-of-range values to
/// declared bounds and falling back to the manifest default on missing or
/// type-mismatched values.
fn write_param(
    dst: &mut [u8],
    slot: &ParamSlot,
    descriptor: &ParamDescriptor,
    value: Option<&ParamValue>,
) {
    match (descriptor, value) {
        (
            ParamDescriptor::Slider {
                default, min, max, ..
            },
            Some(ParamValue::Slider(given)),
        ) => {
            let packed = if given.is_nan() {
                *default
            } else {
                given.clamp(*min, *max)
            };
            write_f32(dst, slot.offset, packed);
        }
        (ParamDescriptor::Slider { default, .. }, _) => write_f32(dst, slot.offset, *default),
        (ParamDescriptor::Toggle { .. }, Some(ParamValue::Toggle(given))) => {
            write_u32(dst, slot.offset, u32::from(*given))
        }
        (ParamDescriptor::Toggle { default, .. }, _) => {
            write_u32(dst, slot.offset, u32::from(*default))
        }
        (
            ParamDescriptor::Choice {
                default, options, ..
            },
            Some(ParamValue::Choice(given)),
        ) => {
            // Out-of-range choice indices have no sensible clamp (they would
            // silently select another option) — fall back to the default.
            let packed = if (0..options.len() as i32).contains(given) {
                *given
            } else {
                *default
            };
            write_i32(dst, slot.offset, packed);
        }
        (ParamDescriptor::Choice { default, .. }, _) => write_i32(dst, slot.offset, *default),
        (ParamDescriptor::Color { default, .. }, Some(ParamValue::Color(given))) => {
            for channel in 0..4 {
                let packed = if given[channel].is_nan() {
                    default[channel]
                } else {
                    given[channel].clamp(0.0, 1.0)
                };
                write_f32(dst, slot.offset + channel * 4, packed);
            }
        }
        (ParamDescriptor::Color { default, .. }, _) => {
            for (channel, value) in default.iter().enumerate() {
                write_f32(dst, slot.offset + channel * 4, *value);
            }
        }
        (
            ParamDescriptor::Vec2 {
                default, min, max, ..
            },
            Some(ParamValue::Vec2(given)),
        ) => {
            for component in 0..2 {
                let packed = if given[component].is_nan() {
                    default[component]
                } else {
                    given[component].clamp(min[component], max[component])
                };
                write_f32(dst, slot.offset + component * 4, packed);
            }
        }
        (ParamDescriptor::Vec2 { default, .. }, _) => {
            for (component, value) in default.iter().enumerate() {
                write_f32(dst, slot.offset + component * 4, *value);
            }
        }
        // `file` params never get a slot (`ParamKind::of` returns `None`), so
        // this arm is unreachable — present only to keep the match total.
        (ParamDescriptor::File { .. }, _) => {}
    }
}

/// Zero-allocation overlay asset source discriminator (M5 spec §6.1A):
/// keeps [`eval_overlay_layer`] `Copy` and allocation-free while letting the
/// host resolve a user-picked `file` param off the hot path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OverlayAssetRef {
    /// Bundled manifest asset — index into `PluginManifest::assets`
    /// (mirrors [`OverlayEval::asset_index`]).
    Bundled(usize),
    /// The manifest `file` param at this `index` holds a `ParamValue::File(Some(_))`
    /// custom path; the host resolves it via its off-hot-path asset cache.
    CustomFileParam(u32),
}

/// Zero-allocation evaluation of the standard Tier-1 overlay params
/// (`asset`, `position`, `size`, `opacity`, `visible`) matched by name from
/// `layer.params` with manifest-default fallback and range clamping
/// (spec.md §5.4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayEval {
    /// Index into `PluginManifest::assets`.
    pub asset_index: usize,
    /// Asset source for this evaluation (M5 spec §6.1A): bundled asset index
    /// or the `file` param index holding a custom path.
    pub asset_source: OverlayAssetRef,
    /// Normalized `[x, y, w, h]` in target space, y-down (matches
    /// `overlay_batch.wgsl`).
    pub rect: [f32; 4],
    /// Normalized `[u0, v0, du, dv]` sub-rect in asset texture space
    /// (default `[0, 0, 1, 1]`).
    pub uv_rect: [f32; 4],
    /// Effective opacity (`layer.opacity * param_opacity`, clamped
    /// `0.0..=1.0`).
    pub opacity: f32,
    /// `false` if a `visible` toggle param is `false` or effective opacity
    /// <= 0.0 → skip the GPU pass.
    pub active: bool,
}

/// Evaluates [`OverlayEval`] for one overlay layer (spec.md §5.4).
///
/// `asset` `Choice` resolution: the `choice_idx` is defaulted when missing or
/// out of range, and `options[choice_idx]` is resolved by name against
/// `manifest.assets` (guaranteed valid by load-time manifest validation).
/// Without an `asset` param, `asset_index` defaults to `0` when
/// `!manifest.assets.is_empty()`; an overlay with no assets at all traps.
///
/// `asset_source` (M5 spec §6.1A) resolves to `CustomFileParam(index)` when a
/// manifest `file` param holds `ParamValue::File(Some(_))`, falling back to
/// `Bundled(asset_index)` when the param is absent or holds `File(None)`.
/// Zero heap allocation on every path.
pub fn eval_overlay_layer(
    manifest: &PluginManifest,
    layer: &LayerInstance,
) -> Result<OverlayEval, PipelineError> {
    let asset_index = resolve_asset_index(manifest, layer)?;
    let asset_source = resolve_asset_source(manifest, layer, asset_index);

    let position = resolve_vec2_param(manifest, layer, "position", [0.0, 0.0]);
    let size = resolve_vec2_param(manifest, layer, "size", [1.0, 1.0]);

    let param_opacity = match (
        find_descriptor(manifest, "opacity"),
        find_value(layer, "opacity"),
    ) {
        (
            Some(ParamDescriptor::Slider {
                default, min, max, ..
            }),
            Some(ParamValue::Slider(given)),
        ) => {
            if given.is_nan() {
                *default
            } else {
                given.clamp(*min, *max)
            }
        }
        (Some(ParamDescriptor::Slider { default, .. }), _) => *default,
        _ => 1.0,
    };
    let layer_opacity = clamp_unit(layer.opacity);
    let opacity = (layer_opacity * param_opacity).clamp(0.0, 1.0);

    let visible = match (
        find_descriptor(manifest, "visible"),
        find_value(layer, "visible"),
    ) {
        (Some(ParamDescriptor::Toggle { .. }), Some(ParamValue::Toggle(given))) => *given,
        (Some(ParamDescriptor::Toggle { default, .. }), _) => *default,
        _ => true,
    };

    Ok(OverlayEval {
        asset_index,
        asset_source,
        rect: [position[0], position[1], size[0], size[1]],
        uv_rect: [0.0, 0.0, 1.0, 1.0],
        opacity,
        active: visible && opacity > 0.0,
    })
}

/// Zero-allocation asset resolution for asset-backed Tier-1 `Filter` layers
/// (M6 spec §6.4).
///
/// Returns `None` when `manifest.assets` is empty. Otherwise resolves the
/// bundled `"asset"` choice index (defaulting to `0` when no `"asset"` choice
/// param is declared) and optional active `ParamValue::File(Some(_))` param
/// index, mirroring [`eval_overlay_layer`] with zero heap allocation.
pub fn eval_filter_asset(
    manifest: &PluginManifest,
    layer: &LayerInstance,
) -> Option<(usize, OverlayAssetRef)> {
    if manifest.assets.is_empty() {
        return None;
    }
    let asset_index = resolve_asset_index(manifest, layer).ok()?;
    let asset_source = resolve_asset_source(manifest, layer, asset_index);
    Some((asset_index, asset_source))
}

/// Resolves the [`OverlayAssetRef`] for one overlay or asset-backed filter layer (M5 spec §6.1A):
/// the first manifest `file` param whose layer value is `ParamValue::File(Some(_))`
/// wins as `CustomFileParam(index)`; otherwise the bundled `asset_index`.
/// Zero heap allocation.
fn resolve_asset_source(
    manifest: &PluginManifest,
    layer: &LayerInstance,
    asset_index: usize,
) -> OverlayAssetRef {
    for param in &manifest.params {
        let ParamDescriptor::File { index, .. } = param else {
            continue;
        };
        if matches!(
            find_value(layer, param.name()),
            Some(ParamValue::File(Some(_)))
        ) {
            return OverlayAssetRef::CustomFileParam(*index);
        }
    }
    OverlayAssetRef::Bundled(asset_index)
}

/// Resolves the overlay `asset` choice to a `manifest.assets` index.
fn resolve_asset_index(
    manifest: &PluginManifest,
    layer: &LayerInstance,
) -> Result<usize, PipelineError> {
    match (
        find_descriptor(manifest, "asset"),
        find_value(layer, "asset"),
    ) {
        (
            Some(ParamDescriptor::Choice {
                default, options, ..
            }),
            _,
        ) => {
            let choice_idx = match find_value(layer, "asset") {
                Some(ParamValue::Choice(given)) if (0..options.len() as i32).contains(given) => {
                    *given
                }
                _ => *default,
            };
            let option_name = options[choice_idx as usize].as_str();
            manifest
                .assets
                .iter()
                .position(|asset| asset.name == option_name)
                .ok_or(PipelineError::PluginTrapped(Cow::Borrowed(
                    "overlay asset choice resolves to no declared asset",
                )))
        }
        _ => {
            // No `asset` param declared: default to the first asset when any
            // exist; an overlay with no assets cannot resolve.
            if manifest.assets.is_empty() {
                return Err(PipelineError::PluginTrapped(Cow::Borrowed(
                    "overlay layer has no assets to resolve",
                )));
            }
            Ok(0)
        }
    }
}

/// Resolves a `Vec2` param (`position`/`size`) with clamping and a fallback
/// when the descriptor or value is absent/mismatched.
fn resolve_vec2_param(
    manifest: &PluginManifest,
    layer: &LayerInstance,
    name: &str,
    fallback: [f32; 2],
) -> [f32; 2] {
    match (find_descriptor(manifest, name), find_value(layer, name)) {
        (
            Some(ParamDescriptor::Vec2 {
                default, min, max, ..
            }),
            Some(ParamValue::Vec2(given)),
        ) => {
            let mut out = [0.0f32; 2];
            for component in 0..2 {
                out[component] = if given[component].is_nan() {
                    default[component]
                } else {
                    given[component].clamp(min[component], max[component])
                };
            }
            out
        }
        (Some(ParamDescriptor::Vec2 { default, .. }), _) => *default,
        _ => fallback,
    }
}

fn find_descriptor<'a>(manifest: &'a PluginManifest, name: &str) -> Option<&'a ParamDescriptor> {
    manifest.params.iter().find(|param| param.name() == name)
}

fn find_value<'a>(layer: &'a LayerInstance, name: &str) -> Option<&'a ParamValue> {
    layer
        .params
        .iter()
        .find(|(param_name, _)| param_name == name)
        .map(|(_, value)| value)
}

/// Clamps to `0.0..=1.0`; NaN falls back to the default `1.0`.
fn clamp_unit(value: f32) -> f32 {
    if value.is_nan() {
        1.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// `LayerScope` → header scope code (0 = All, 1 = BackgroundOnly,
/// 2 = ForegroundOnly).
fn scope_code(scope: LayerScope) -> u32 {
    match scope {
        LayerScope::All => 0,
        LayerScope::BackgroundOnly => 1,
        LayerScope::ForegroundOnly => 2,
    }
}

fn write_f32(dst: &mut [u8], offset: usize, value: f32) {
    dst[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u32(dst: &mut [u8], offset: usize, value: u32) {
    dst[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_i32(dst: &mut [u8], offset: usize, value: i32) {
    dst[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{AssetEntry, AssetKind, ShaderEntry};
    use greencam_core::{BlendMode, LayerKind, PassScale, HOST_API_VERSION};

    fn asset_filter_manifest() -> PluginManifest {
        PluginManifest {
            id: "vbg".into(),
            version: "1.0.0".into(),
            api_version: HOST_API_VERSION,
            kind: Some(LayerKind::Filter),
            requires: vec![],
            shaders: vec![ShaderEntry {
                name: "vbg".into(),
                path: "shaders/vbg.wgsl".into(),
                entry: "fs_main".into(),
                vertex_entry: "vs_main".into(),
                scale: 1.0,
                scope: LayerScope::All,
                blend: Some(BlendMode::Replace),
            }],
            params: vec![
                ParamDescriptor::Choice {
                    name: "asset".into(),
                    index: 0,
                    default: 0,
                    options: vec!["dark".into(), "warm".into()],
                },
                ParamDescriptor::File {
                    name: "custom_bg".into(),
                    index: 1,
                    extensions: vec!["png".into()],
                },
            ],
            assets: vec![
                AssetEntry {
                    name: "dark".into(),
                    kind: AssetKind::Png,
                    path: "assets/dark.png".into(),
                },
                AssetEntry {
                    name: "warm".into(),
                    kind: AssetKind::Png,
                    path: "assets/warm.png".into(),
                },
            ],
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

    fn base_layer(params: Vec<(String, ParamValue)>) -> LayerInstance {
        LayerInstance {
            instance_id: 1,
            plugin_id: "vbg".into(),
            kind: LayerKind::Filter,
            enabled: true,
            scope: LayerScope::All,
            opacity: 1.0,
            blend: BlendMode::Replace,
            scale: PassScale::Full,
            requires: vec![],
            params,
        }
    }

    #[test]
    fn pack_tier1_uniforms_writes_asset_slice_at_offset_28() {
        let manifest = asset_filter_manifest();
        let layout = compile_param_layout(&manifest).unwrap();
        let layer = base_layer(vec![]);
        let mut dst = vec![0xAAu8; layout.total_bytes];

        pack_tier1_uniforms_with_slice(
            &manifest,
            &layout,
            &FrameContext::default(),
            &layer,
            0.5,
            7,
            &mut dst,
        )
        .unwrap();
        assert_eq!(u32::from_le_bytes(dst[28..32].try_into().unwrap()), 7);

        pack_tier1_uniforms(
            &manifest,
            &layout,
            &FrameContext::default(),
            &layer,
            0.5,
            &mut dst,
        )
        .unwrap();
        assert_eq!(u32::from_le_bytes(dst[28..32].try_into().unwrap()), 0);
    }

    #[test]
    fn eval_filter_asset_handles_empty_bundled_and_custom_file() {
        let mut empty = asset_filter_manifest();
        empty.assets.clear();
        assert_eq!(eval_filter_asset(&empty, &base_layer(vec![])), None);

        let manifest = asset_filter_manifest();
        // Default bundled choice (0).
        assert_eq!(
            eval_filter_asset(&manifest, &base_layer(vec![])),
            Some((0, OverlayAssetRef::Bundled(0)))
        );
        // Explicit bundled choice (1).
        assert_eq!(
            eval_filter_asset(
                &manifest,
                &base_layer(vec![("asset".into(), ParamValue::Choice(1))])
            ),
            Some((1, OverlayAssetRef::Bundled(1)))
        );
        // Out-of-range choice falls back to default (0).
        assert_eq!(
            eval_filter_asset(
                &manifest,
                &base_layer(vec![("asset".into(), ParamValue::Choice(99))])
            ),
            Some((0, OverlayAssetRef::Bundled(0)))
        );
        // Active custom file param overrides source while preserving bundled index.
        assert_eq!(
            eval_filter_asset(
                &manifest,
                &base_layer(vec![
                    ("asset".into(), ParamValue::Choice(1)),
                    (
                        "custom_bg".into(),
                        ParamValue::File(Some("/tmp/bg.png".into()))
                    ),
                ])
            ),
            Some((1, OverlayAssetRef::CustomFileParam(1)))
        );
        // Cleared custom file param falls back to bundled.
        assert_eq!(
            eval_filter_asset(
                &manifest,
                &base_layer(vec![
                    ("asset".into(), ParamValue::Choice(1)),
                    ("custom_bg".into(), ParamValue::File(None)),
                ])
            ),
            Some((1, OverlayAssetRef::Bundled(1)))
        );
    }
}
