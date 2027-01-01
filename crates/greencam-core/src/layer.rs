//! Composable layer stack and immutable pipeline configuration snapshots (AM-3, AM-22, AM-28, AM-30, AM-33, AM-35).

use crate::budget::{MODEL_INPUT_RGB8_256_BYTES, MODEL_INPUT_RGB8_512_BYTES};
use crate::inference::CapabilityId;

/// v2.0 output resolution presets (FROZEN, AM-22; P1440/P2160 are post-1.0).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum OutputPreset {
    P360,
    P720,
    #[default]
    P1080,
}

/// Output frame orientation for an [`OutputPreset`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum OutputOrientation {
    #[default]
    Landscape,
    Portrait,
}

impl OutputPreset {
    /// Returns `(width, height)` in pixels for this preset in landscape orientation.
    pub const fn dimensions(self) -> (u32, u32) {
        self.dimensions_for(OutputOrientation::Landscape)
    }

    /// Returns `(width, height)` in pixels for this preset in the given `orientation`.
    pub const fn dimensions_for(self, orientation: OutputOrientation) -> (u32, u32) {
        let (w, h) = match self {
            Self::P360 => (640, 360),
            Self::P720 => (1280, 720),
            Self::P1080 => (1920, 1080),
        };
        match orientation {
            OutputOrientation::Landscape => (w, h),
            OutputOrientation::Portrait => (h, w),
        }
    }
}

/// Model input resolution presets (02/04/05 OPEN-UI-9; CPU-EP clamps to M256 per AM-6).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ModelInputPreset {
    #[default]
    M256,
    M512,
}

impl ModelInputPreset {
    /// Returns the square side length in pixels (`256` or `512`).
    pub const fn side_px(self) -> u32 {
        match self {
            Self::M256 => 256,
            Self::M512 => 512,
        }
    }

    /// Returns the canonical RGB8 byte length for one model-input readback slot.
    pub const fn rgb8_byte_len(self) -> usize {
        match self {
            Self::M256 => MODEL_INPUT_RGB8_256_BYTES,
            Self::M512 => MODEL_INPUT_RGB8_512_BYTES,
        }
    }
}

/// Aspect-ratio mapping when capture aspect differs from output preset (AM-33).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum AspectMode {
    #[default]
    Fit,
    Fill,
}

/// Mask scoping for filter/effect passes (FROZEN, AM-30).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum LayerScope {
    #[default]
    All,
    BackgroundOnly,
    ForegroundOnly,
}

/// Blending mode applied when compositing a layer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum BlendMode {
    #[default]
    SrcOver,
    Additive,
    Replace,
}

/// Intermediate render scale for low-tier GPU blur/glow passes (AM-28).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum PassScale {
    Quarter, // 0.25
    Half,    // 0.50
    #[default]
    Full, // 1.00
}

impl PassScale {
    /// Returns the linear scale multiplier (`0.25`, `0.5`, or `1.0`).
    pub const fn factor(self) -> f32 {
        match self {
            Self::Quarter => 0.25,
            Self::Half => 0.5,
            Self::Full => 1.0,
        }
    }
}

/// Mask-resolution feather & threshold parameters (FROZEN, AM-3, AM-28).
/// Semantics owned by `greencam-gpu`; NEVER triggers an ONNX model reload (AM-31).
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct MatteEdge {
    pub feather_px: u32, // clamped 0..=32, default 2
    pub threshold: f32,  // clamped 0.0..=1.0, default 0.5
}

const _: () = assert!(core::mem::size_of::<MatteEdge>() == 8);
const _: () = assert!(core::mem::align_of::<MatteEdge>() == 4);

impl Default for MatteEdge {
    fn default() -> Self {
        Self {
            feather_px: 2,
            threshold: 0.5,
        }
    }
}

impl MatteEdge {
    /// Constructs a [`MatteEdge`] clamped to `feather_px <= 32` and `threshold` in `0.0..=1.0`.
    /// A `NaN` threshold falls back to the default `0.5`.
    pub fn clamped(feather_px: u32, threshold: f32) -> Self {
        let feather_px = feather_px.min(32);
        let threshold = if threshold.is_nan() {
            0.5
        } else {
            threshold.clamp(0.0, 1.0)
        };
        Self {
            feather_px,
            threshold,
        }
    }

    /// Classifies `feather_px` into its discrete edge band.
    pub const fn band(&self) -> MatteEdgeBand {
        match self.feather_px {
            0 => MatteEdgeBand::None,
            1..=4 => MatteEdgeBand::Small,
            5..=12 => MatteEdgeBand::Medium,
            13.. => MatteEdgeBand::Wide,
        }
    }
}

/// Discrete feather-radius band derived from [`MatteEdge::feather_px`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MatteEdgeBand {
    None,   // 0
    Small,  // 1..=4
    Medium, // 5..=12
    Wide,   // 13..=32
}

/// Parameter values matching `03-control-plane.md` §4 parameter kinds.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamValue {
    Slider(f32),
    Toggle(bool),
    Choice(i32),
    Color([f32; 4]),
    Vec2([f32; 2]),
    /// User-chosen overlay asset file (M5 `file` param kind): `Some(path)` when a
    /// custom file is picked, `None` to fall back to the manifest's bundled asset.
    /// Zero WGSL uniform cost — shaders never see OS paths (`03` §4 extension).
    File(Option<std::path::PathBuf>),
}

/// Layer category in the composable render stack.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum LayerKind {
    Background,
    Filter,
    PersonCutout,
    Overlay,
    Interactive,
}

/// One placed layer in the composable free-order stack (FROZEN shape, AM-30, AM-35).
#[derive(Clone, Debug, PartialEq)]
pub struct LayerInstance {
    pub instance_id: u64,
    pub plugin_id: String,
    pub kind: LayerKind,
    pub enabled: bool,
    pub scope: LayerScope,
    pub opacity: f32,
    pub blend: BlendMode,
    pub scale: PassScale,
    pub requires: Vec<CapabilityId>,
    pub params: Vec<(String, ParamValue)>,
}

/// Immutable pipeline configuration snapshot published via `Arc<PipelineConfig>` (AM-6, AM-35).
/// Exact field set beyond `layers` remains OPEN for M5 refinement (OPEN-UI-2).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PipelineConfig {
    pub layers: Vec<LayerInstance>,
    pub output_preset: OutputPreset,
    pub output_orientation: OutputOrientation,
    pub model_input: ModelInputPreset,
    pub aspect_mode: AspectMode,
    pub matte_edge: MatteEdge,
    pub mirror_preview: bool,
    pub mirror_output: bool,
    pub model_id: String,
}

impl PipelineConfig {
    /// Returns `(width, height)` in pixels for the configured preset and orientation.
    pub const fn output_dimensions(&self) -> (u32, u32) {
        self.output_preset.dimensions_for(self.output_orientation)
    }

    /// Returns `true` when zero layers are enabled (AM-28 zero-pass passthrough).
    pub fn is_passthrough(&self) -> bool {
        !self.layers.iter().any(|layer| layer.enabled)
    }

    /// Returns `true` iff at least one enabled layer declares `cap` in `requires` (AM-31).
    pub fn requires_capability(&self, cap: CapabilityId) -> bool {
        self.layers
            .iter()
            .any(|layer| layer.enabled && layer.requires.contains(&cap))
    }

    /// Returns `true` if `cap` is explicitly required by an enabled layer OR implicitly
    /// required (`CapabilityId::Matting` when an enabled layer has `kind == PersonCutout`
    /// or `scope != LayerScope::All`).
    pub fn effective_requires_capability(&self, cap: CapabilityId) -> bool {
        if self.requires_capability(cap) {
            return true;
        }
        cap == CapabilityId::Matting
            && self.layers.iter().any(|layer| {
                layer.enabled
                    && (layer.kind == LayerKind::PersonCutout || layer.scope != LayerScope::All)
            })
    }

    /// Returns `true` if any capability (`Matting`, `Hands`, `Face`, `Pose`) is effectively
    /// required by the enabled layer stack.
    pub fn effective_requires_any_capability(&self) -> bool {
        [
            CapabilityId::Matting,
            CapabilityId::Hands,
            CapabilityId::Face,
            CapabilityId::Pose,
        ]
        .into_iter()
        .any(|cap| self.effective_requires_capability(cap))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_layer(
        instance_id: u64,
        plugin_id: &str,
        enabled: bool,
        requires: Vec<CapabilityId>,
    ) -> LayerInstance {
        LayerInstance {
            instance_id,
            plugin_id: plugin_id.to_owned(),
            kind: LayerKind::Filter,
            enabled,
            scope: LayerScope::default(),
            opacity: 1.0,
            blend: BlendMode::default(),
            scale: PassScale::default(),
            requires,
            params: Vec::new(),
        }
    }

    #[test]
    fn output_preset_dimensions() {
        assert_eq!(OutputPreset::default(), OutputPreset::P1080);
        assert_eq!(OutputOrientation::default(), OutputOrientation::Landscape);
        assert_eq!(OutputPreset::P360.dimensions(), (640, 360));
        assert_eq!(OutputPreset::P720.dimensions(), (1280, 720));
        assert_eq!(OutputPreset::P1080.dimensions(), (1920, 1080));
        assert_eq!(
            OutputPreset::P360.dimensions_for(OutputOrientation::Portrait),
            (360, 640)
        );
        assert_eq!(
            OutputPreset::P720.dimensions_for(OutputOrientation::Portrait),
            (720, 1280)
        );
        assert_eq!(
            OutputPreset::P1080.dimensions_for(OutputOrientation::Portrait),
            (1080, 1920)
        );
    }

    #[test]
    fn pipeline_config_output_dimensions() {
        let mut cfg = PipelineConfig::default();
        assert_eq!(cfg.output_dimensions(), (1920, 1080));
        cfg.output_preset = OutputPreset::P720;
        assert_eq!(cfg.output_dimensions(), (1280, 720));
        cfg.output_orientation = OutputOrientation::Portrait;
        assert_eq!(cfg.output_dimensions(), (720, 1280));
    }

    #[test]
    fn model_input_preset_dimensions_and_bytes() {
        assert_eq!(ModelInputPreset::default(), ModelInputPreset::M256);
        assert_eq!(ModelInputPreset::M256.side_px(), 256);
        assert_eq!(
            ModelInputPreset::M256.rgb8_byte_len(),
            MODEL_INPUT_RGB8_256_BYTES
        );
        assert_eq!(ModelInputPreset::M256.rgb8_byte_len(), 196_608);
        assert_eq!(ModelInputPreset::M512.side_px(), 512);
        assert_eq!(
            ModelInputPreset::M512.rgb8_byte_len(),
            MODEL_INPUT_RGB8_512_BYTES
        );
        assert_eq!(ModelInputPreset::M512.rgb8_byte_len(), 786_432);
    }

    #[test]
    fn pass_scale_factors_and_defaults() {
        assert_eq!(AspectMode::default(), AspectMode::Fit);
        assert_eq!(LayerScope::default(), LayerScope::All);
        assert_eq!(BlendMode::default(), BlendMode::SrcOver);
        assert_eq!(PassScale::default(), PassScale::Full);
        assert_eq!(PassScale::Quarter.factor(), 0.25);
        assert_eq!(PassScale::Half.factor(), 0.5);
        assert_eq!(PassScale::Full.factor(), 1.0);
    }

    #[test]
    fn matte_edge_clamped_handles_bounds_and_nan() {
        assert_eq!(
            MatteEdge::default(),
            MatteEdge {
                feather_px: 2,
                threshold: 0.5,
            }
        );

        let over = MatteEdge::clamped(64, 1.75);
        assert_eq!(over.feather_px, 32);
        assert_eq!(over.threshold, 1.0);

        let under = MatteEdge::clamped(0, -0.25);
        assert_eq!(under.feather_px, 0);
        assert_eq!(under.threshold, 0.0);

        let nan = MatteEdge::clamped(10, f32::NAN);
        assert_eq!(nan.feather_px, 10);
        assert_eq!(nan.threshold, 0.5);

        let inf = MatteEdge::clamped(33, f32::INFINITY);
        assert_eq!(inf.feather_px, 32);
        assert_eq!(inf.threshold, 1.0);

        let neg_inf = MatteEdge::clamped(5, f32::NEG_INFINITY);
        assert_eq!(neg_inf.feather_px, 5);
        assert_eq!(neg_inf.threshold, 0.0);
    }

    #[test]
    fn matte_edge_band_covers_all_four_ranges() {
        assert_eq!(MatteEdge::clamped(0, 0.5).band(), MatteEdgeBand::None);
        for px in 1..=4 {
            assert_eq!(MatteEdge::clamped(px, 0.5).band(), MatteEdgeBand::Small);
        }
        for px in 5..=12 {
            assert_eq!(MatteEdge::clamped(px, 0.5).band(), MatteEdgeBand::Medium);
        }
        for px in 13..=32 {
            assert_eq!(MatteEdge::clamped(px, 0.5).band(), MatteEdgeBand::Wide);
        }
        assert_eq!(MatteEdge::clamped(99, 0.5).band(), MatteEdgeBand::Wide);
    }

    #[test]
    fn pipeline_config_is_passthrough_checks_enabled_layers() {
        let mut cfg = PipelineConfig::default();
        assert!(cfg.is_passthrough());

        cfg.layers.push(sample_layer(1, "blur", false, vec![]));
        cfg.layers
            .push(sample_layer(2, "vignette", false, vec![CapabilityId::Face]));
        assert!(cfg.is_passthrough());

        cfg.layers[1].enabled = true;
        assert!(!cfg.is_passthrough());
    }

    #[test]
    fn pipeline_config_requires_capability_ignores_disabled_layers() {
        let cfg = PipelineConfig {
            layers: vec![
                sample_layer(
                    1,
                    "disabled-matting",
                    false,
                    vec![CapabilityId::Matting, CapabilityId::Pose],
                ),
                sample_layer(2, "active-hands", true, vec![CapabilityId::Hands]),
            ],
            ..PipelineConfig::default()
        };

        assert!(!cfg.requires_capability(CapabilityId::Matting));
        assert!(!cfg.requires_capability(CapabilityId::Pose));
        assert!(!cfg.requires_capability(CapabilityId::Face));
        assert!(cfg.requires_capability(CapabilityId::Hands));
    }

    #[test]
    fn multiple_layer_instances_can_share_plugin_id_with_distinct_instance_ids() {
        let mut first = sample_layer(101, "com.greencam.blur", true, vec![CapabilityId::Matting]);
        first.scope = LayerScope::BackgroundOnly;
        first.params = vec![
            ("radius".to_owned(), ParamValue::Slider(12.0)),
            ("active".to_owned(), ParamValue::Toggle(true)),
            ("mode".to_owned(), ParamValue::Choice(1)),
            ("tint".to_owned(), ParamValue::Color([0.1, 0.2, 0.3, 1.0])),
            ("offset".to_owned(), ParamValue::Vec2([0.5, -0.5])),
        ];

        let mut second = sample_layer(202, "com.greencam.blur", true, vec![]);
        second.scope = LayerScope::ForegroundOnly;
        second.blend = BlendMode::Additive;
        second.scale = PassScale::Half;

        let cfg = PipelineConfig {
            layers: vec![first, second],
            ..PipelineConfig::default()
        };

        assert_eq!(cfg.layers.len(), 2);
        assert_eq!(cfg.layers[0].plugin_id, cfg.layers[1].plugin_id);
        assert_ne!(cfg.layers[0].instance_id, cfg.layers[1].instance_id);
        assert!(cfg.requires_capability(CapabilityId::Matting));
        assert!(!cfg.is_passthrough());
    }

    #[test]
    fn effective_requires_capability_includes_person_cutout_and_scoped_layers() {
        let empty = PipelineConfig::default();
        assert!(!empty.effective_requires_capability(CapabilityId::Matting));
        assert!(!empty.effective_requires_any_capability());

        let mut disabled_cutout = sample_layer(1, "cutout", false, vec![]);
        disabled_cutout.kind = LayerKind::PersonCutout;
        let mut disabled_scoped = sample_layer(2, "blur", false, vec![]);
        disabled_scoped.scope = LayerScope::BackgroundOnly;
        let disabled_cfg = PipelineConfig {
            layers: vec![disabled_cutout.clone(), disabled_scoped.clone()],
            ..PipelineConfig::default()
        };
        assert!(!disabled_cfg.effective_requires_capability(CapabilityId::Matting));
        assert!(!disabled_cfg.effective_requires_any_capability());

        disabled_cutout.enabled = true;
        let cutout_cfg = PipelineConfig {
            layers: vec![disabled_cutout],
            ..PipelineConfig::default()
        };
        assert!(!cutout_cfg.requires_capability(CapabilityId::Matting));
        assert!(cutout_cfg.effective_requires_capability(CapabilityId::Matting));
        assert!(!cutout_cfg.effective_requires_capability(CapabilityId::Hands));
        assert!(cutout_cfg.effective_requires_any_capability());

        disabled_scoped.enabled = true;
        let bg_cfg = PipelineConfig {
            layers: vec![disabled_scoped],
            ..PipelineConfig::default()
        };
        assert!(bg_cfg.effective_requires_capability(CapabilityId::Matting));
        assert!(bg_cfg.effective_requires_any_capability());

        let mut fg_layer = sample_layer(3, "tint", true, vec![]);
        fg_layer.scope = LayerScope::ForegroundOnly;
        let fg_cfg = PipelineConfig {
            layers: vec![fg_layer],
            ..PipelineConfig::default()
        };
        assert!(fg_cfg.effective_requires_capability(CapabilityId::Matting));
        assert!(fg_cfg.effective_requires_any_capability());

        let hands_cfg = PipelineConfig {
            layers: vec![sample_layer(4, "orb", true, vec![CapabilityId::Hands])],
            ..PipelineConfig::default()
        };
        assert!(!hands_cfg.effective_requires_capability(CapabilityId::Matting));
        assert!(hands_cfg.effective_requires_capability(CapabilityId::Hands));
        assert!(hands_cfg.effective_requires_any_capability());
    }
}
