//! Render-plane load-time resource ceilings, frame handles, and diagnostic counters
//! (spec §5.1; `04` §1, §5–§6; AM-23, AM-27).

use std::borrow::Cow;

use greencam_core::{FrameLayout, FrameSeq, PipelineError};

/// Render-plane load-time resource ceilings (`04` §5–§6, AM-23, AM-27).
/// `max_uniform_bytes` is FROZEN (AM-27); remaining fields are verified at the M2 gate (CH-6, OPEN-UI-4).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GpuLimits {
    pub max_layers: usize,
    pub max_plugin_shaders: usize,
    pub max_pipelines: usize,
    pub max_array_layers: u32,
    pub max_array_len: u32,
    pub max_loop_trip_bound: u32,
    pub max_texture_bytes_per_plugin: usize,
    pub max_texture_bytes_process: usize,
    pub max_uniform_bytes: usize,
}

impl Default for GpuLimits {
    fn default() -> Self {
        Self {
            max_layers: 32,
            max_plugin_shaders: 8,
            max_pipelines: 192,
            max_array_layers: 64,
            max_array_len: 1024,
            max_loop_trip_bound: 1024,
            max_texture_bytes_per_plugin: 32 * 1024 * 1024,
            max_texture_bytes_process: 256 * 1024 * 1024,
            max_uniform_bytes: greencam_core::budget::MAX_UNIFORM_BYTES,
        }
    }
}

/// OPEN-8 uniform-slot verification report (spec §5.6C): the frozen uniform
/// ceiling plus the derived ring/ceiling sizes [`verify_uniform_limits`]
/// checked against the live adapter. `OPEN-8` settles once a live
/// `wgpu::Limits` passes the check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UniformLimitReport {
    /// Per-layer / per-plugin uniform ceiling — FROZEN (AM-27): 65,536 B.
    pub max_uniform_bytes: usize,
    /// Plugin-shader registration cap (8).
    pub max_plugin_shaders: usize,
    /// Layer-count ceiling (32): one dynamic-offset ring slot per layer.
    pub max_layers: usize,
    /// `device_limits.max_uniform_buffer_binding_size`.
    pub device_max_uniform_binding_size: u64,
    /// `device_limits.min_uniform_buffer_offset_alignment` (power of two).
    pub device_min_uniform_offset_align: u32,
    /// `device_limits.max_buffer_size`.
    pub device_max_buffer_size: u64,
    /// One plugin's dynamic uniform ring: `max_layers * max_uniform_bytes`.
    pub per_plugin_ring_bytes: u64,
    /// All plugins' rings combined: `max_plugin_shaders * max_uniform_bytes`
    /// (524,288 B at default limits).
    pub active_uniform_ceiling_bytes: usize,
}

/// OPEN-8 (spec §5.6C): verify the [`GpuLimits`] uniform ceilings against the
/// live adapter limits **before** any plugin pipeline binds a uniform slot.
/// A hardware adapter that cannot back the frozen 65,536 B binding ceiling, a
/// sane (non-zero, power-of-two) offset alignment dividing it, or the
/// `max_layers`-slot ring size is [`PipelineError::ProviderUnavailable`] —
/// never silently downgraded.
pub fn verify_uniform_limits(
    device_limits: &wgpu::Limits,
    gpu_limits: &GpuLimits,
) -> Result<UniformLimitReport, PipelineError> {
    let unavailable = |msg: &'static str| PipelineError::ProviderUnavailable(Cow::Borrowed(msg));
    if device_limits.max_uniform_buffer_binding_size < gpu_limits.max_uniform_bytes as u64 {
        return Err(unavailable(
            "OPEN-8: adapter max_uniform_buffer_binding_size is below the frozen \
             MAX_UNIFORM_BYTES ceiling",
        ));
    }
    let align = device_limits.min_uniform_buffer_offset_alignment;
    if align == 0 || !align.is_power_of_two() {
        return Err(unavailable(
            "OPEN-8: adapter min_uniform_buffer_offset_alignment is zero or not a \
             power of two",
        ));
    }
    if !gpu_limits.max_uniform_bytes.is_multiple_of(align as usize) {
        return Err(unavailable(
            "OPEN-8: MAX_UNIFORM_BYTES is not a multiple of the adapter's \
             min_uniform_buffer_offset_alignment",
        ));
    }
    if device_limits.max_buffer_size
        < gpu_limits.max_layers as u64 * gpu_limits.max_uniform_bytes as u64
    {
        return Err(unavailable(
            "OPEN-8: adapter max_buffer_size cannot back a max_layers-slot \
             MAX_UNIFORM_BYTES uniform ring",
        ));
    }
    Ok(UniformLimitReport {
        max_uniform_bytes: gpu_limits.max_uniform_bytes,
        max_plugin_shaders: gpu_limits.max_plugin_shaders,
        max_layers: gpu_limits.max_layers,
        device_max_uniform_binding_size: device_limits.max_uniform_buffer_binding_size,
        device_min_uniform_offset_align: align,
        device_max_buffer_size: device_limits.max_buffer_size,
        per_plugin_ring_bytes: gpu_limits.max_layers as u64 * gpu_limits.max_uniform_bytes as u64,
        active_uniform_ceiling_bytes: gpu_limits.max_plugin_shaders * gpu_limits.max_uniform_bytes,
    })
}

/// Internal GPU-resident composited frame handle (`00` §2, `04` §1, AM-1, AM-29).
/// Never crosses into `greencam-core`; exposed to `io` only behind optional `hal-interop` (M9/M10).
pub struct GpuFrame<'a> {
    pub texture: &'a wgpu::Texture,
    pub view: &'a wgpu::TextureView,
    pub layout: FrameLayout,
    pub seq: FrameSeq,
    pub pts_ns: u64,
    pub passthrough: bool,
}

/// Third-party plugin shader health on the render plane (spec §5.8, CH-8).
/// Built-in shaders are never quarantined; a `Quarantined` shader stays disabled
/// until an explicit `unquarantine_shader(shader_id)` call by user/UI.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ShaderHealth {
    #[default]
    Active,
    Quarantined,
}

/// Render-plane monotonic diagnostic counters surfaced to UI diagnostics (`05` §4).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RenderCounters {
    pub frames_rendered: u64,
    pub passthrough_frames: u64,
    pub pipeline_cache_misses: u64,
    pub skipped_inactive_passes: u64,
    pub uniform_overruns: u64,
    pub device_lost_count: u64,
    pub quarantined_shader_count: u64,
    /// `sync_pipelines` invocations (finding 27): one per structural change,
    /// one per device rebuild, plus the first frame. Steady 60 Hz frames never
    /// bump it — tests observe the structural-sync trigger through this.
    pub sync_runs: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_limits_default_matches_spec_5_1() {
        let limits = GpuLimits::default();
        assert_eq!(limits.max_layers, 32);
        assert_eq!(limits.max_plugin_shaders, 8);
        assert_eq!(limits.max_pipelines, 192);
        assert_eq!(limits.max_array_layers, 64);
        assert_eq!(limits.max_array_len, 1024);
        assert_eq!(limits.max_loop_trip_bound, 1024);
        assert_eq!(limits.max_texture_bytes_per_plugin, 32 * 1024 * 1024);
        assert_eq!(limits.max_texture_bytes_process, 256 * 1024 * 1024);
        assert_eq!(
            limits.max_uniform_bytes,
            greencam_core::budget::MAX_UNIFORM_BYTES
        );
        assert_eq!(limits.max_uniform_bytes, 65_536);
    }

    #[test]
    fn shader_health_defaults_to_active() {
        assert_eq!(ShaderHealth::default(), ShaderHealth::Active);
        assert_ne!(ShaderHealth::Active, ShaderHealth::Quarantined);
    }

    #[test]
    fn render_counters_default_is_all_zero() {
        let counters = RenderCounters::default();
        assert_eq!(
            counters,
            RenderCounters {
                frames_rendered: 0,
                passthrough_frames: 0,
                pipeline_cache_misses: 0,
                skipped_inactive_passes: 0,
                uniform_overruns: 0,
                device_lost_count: 0,
                quarantined_shader_count: 0,
                sync_runs: 0,
            }
        );
    }

    /// OPEN-8 (spec §5.6C): a conforming adapter verifies with the frozen
    /// ceilings and derived ring/ceiling sizes; every violation class is
    /// `PipelineError::ProviderUnavailable`.
    #[test]
    fn verify_uniform_limits_accepts_conforming_and_rejects_violating_adapters() {
        let limits = GpuLimits::default();
        let good = wgpu::Limits {
            max_uniform_buffer_binding_size: 65_536,
            min_uniform_buffer_offset_alignment: 256,
            max_buffer_size: 1 << 30,
            ..wgpu::Limits::downlevel_defaults()
        };
        let report = verify_uniform_limits(&good, &limits).expect("conforming adapter");
        assert_eq!(report.max_uniform_bytes, 65_536);
        assert_eq!(report.max_plugin_shaders, 8);
        assert_eq!(report.max_layers, 32);
        assert_eq!(report.per_plugin_ring_bytes, 32 * 65_536);
        assert_eq!(report.active_uniform_ceiling_bytes, 8 * 65_536);
        assert_eq!(report.device_min_uniform_offset_align, 256);

        // Binding-size ceiling below the frozen 65,536 B.
        let small_binding = wgpu::Limits {
            max_uniform_buffer_binding_size: 65_535,
            ..good
        };
        assert!(matches!(
            verify_uniform_limits(&small_binding, &limits),
            Err(PipelineError::ProviderUnavailable(_))
        ));

        // Zero / non-power-of-two offset alignment.
        let misaligned = wgpu::Limits {
            min_uniform_buffer_offset_alignment: 3,
            ..good
        };
        assert!(matches!(
            verify_uniform_limits(&misaligned, &limits),
            Err(PipelineError::ProviderUnavailable(_))
        ));
        let zero_align = wgpu::Limits {
            min_uniform_buffer_offset_alignment: 0,
            ..good
        };
        assert!(matches!(
            verify_uniform_limits(&zero_align, &limits),
            Err(PipelineError::ProviderUnavailable(_))
        ));

        // Heap too small for one max_layers-slot MAX_UNIFORM_BYTES ring.
        let tiny_heap = wgpu::Limits {
            max_buffer_size: 31 * 65_536,
            ..good
        };
        assert!(matches!(
            verify_uniform_limits(&tiny_heap, &limits),
            Err(PipelineError::ProviderUnavailable(_))
        ));
    }
}
