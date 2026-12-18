//! Render-plane load-time resource ceilings, frame handles, and diagnostic counters
//! (spec §5.1; `04` §1, §5–§6; AM-23, AM-27).

use greencam_core::{FrameLayout, FrameSeq};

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
            }
        );
    }
}
