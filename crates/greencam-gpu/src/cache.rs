//! Read-only frame-time pipeline cache with off-hot-path LRU warm insertion
//! (spec §5.6; `04` §6; CH-10).
//!
//! Pipelines are built and warmed **only off the frame loop** — at startup,
//! plugin load, config commit, or preset change — via [`PipelineCache::insert`],
//! which requires `&mut self`, so a frame loop holding a shared `&PipelineCache`
//! structurally cannot insert or evict (`04` §9). The frame-time lookup
//! [`PipelineCache::get`] is strictly `&self` and performs zero mutation:
//! no allocation, no compilation, no eviction, no LRU reordering, and no
//! counter updates. On a miss the frame loop skips that pass and increments
//! `RenderCounters::pipeline_cache_misses`; [`PipelineCache::record_lookup`]
//! records the same outcome into the CH-10 statistics (`cache_hits`,
//! `cache_misses`) — counter-only mutation, never structural.
//!
//! Occupancy is capped at `GpuLimits::max_pipelines` (192); inserts that
//! overflow evict the least-recently-warmed entries, counted in `evictions`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use greencam_core::{BlendMode, LayerScope, MatteEdgeBand, OutputPreset, PassScale};

use crate::limits::GpuLimits;

/// The full set of axes that decide which render pipeline a layer pass needs.
/// Two passes share one cached pipeline iff all eight fields are equal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PipelineCacheKey {
    pub shader_id: u64,
    pub matte_band: MatteEdgeBand,
    pub src_format: wgpu::TextureFormat,
    pub dst_format: wgpu::TextureFormat,
    pub blend: BlendMode,
    pub scale: PassScale,
    pub scope: LayerScope,
    pub preset: OutputPreset,
}

/// CH-10 churn snapshot under preset and layer-stack changes at M2.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PipelineCacheStats {
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub evictions: u64,
    pub occupancy: usize,
}

/// Read-only frame-time pipeline cache with off-hot-path LRU warm insertion.
/// See the module docs for the frame-loop contract (`04` §9).
pub struct PipelineCache {
    max_pipelines: usize,
    /// LRU warm order: front is the oldest warm (evicted first), back the newest.
    order: Vec<PipelineCacheKey>,
    pipelines: HashMap<PipelineCacheKey, wgpu::RenderPipeline>,
    cache_hits: AtomicU64,
    cache_misses: AtomicU64,
    evictions: AtomicU64,
}

impl PipelineCache {
    /// Creates an empty cache capped at `limits.max_pipelines` (192 by default).
    pub fn new(limits: GpuLimits) -> Self {
        Self {
            max_pipelines: limits.max_pipelines,
            order: Vec::new(),
            pipelines: HashMap::new(),
            cache_hits: AtomicU64::new(0),
            cache_misses: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
        }
    }

    /// Warms (or re-warms) one pipeline **off the frame loop** — startup,
    /// plugin load, config commit, or preset change only. Requiring `&mut self`
    /// keeps a shared-reference frame loop from inserting or evicting mid-frame.
    ///
    /// Re-warming an existing key replaces the pipeline and refreshes recency
    /// without evicting; a new key that overflows `max_pipelines` evicts the
    /// least-recently-warmed entries, counting each removal in `evictions`.
    pub fn insert(&mut self, key: PipelineCacheKey, pipeline: wgpu::RenderPipeline) {
        if let Some(pos) = self.order.iter().position(|warm| *warm == key) {
            self.pipelines.insert(key, pipeline);
            if pos + 1 < self.order.len() {
                let refreshed = self.order.remove(pos);
                self.order.push(refreshed);
            }
            return;
        }
        self.order.push(key);
        self.pipelines.insert(key, pipeline);
        while self.order.len() > self.max_pipelines {
            let evicted = self.order.remove(0);
            self.pipelines.remove(&evicted);
            self.evictions.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Strictly read-only frame-time lookup: `&self`, zero mutation — no
    /// allocation, compilation, eviction, LRU refresh, or counter update.
    /// On `None` the frame loop skips the pass and increments
    /// `RenderCounters::pipeline_cache_misses`.
    pub fn get(&self, key: &PipelineCacheKey) -> Option<&wgpu::RenderPipeline> {
        self.pipelines.get(key)
    }

    /// Records the outcome of a frame-time [`Self::get`] for the CH-10 stats.
    /// Counter-only (`Relaxed` atomics) — never structural, never mid-frame
    /// compilation. The frame loop pairs every `get` with one `record_lookup`.
    pub fn record_lookup(&self, hit: bool) {
        if hit {
            self.cache_hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.cache_misses.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Current CH-10 churn snapshot.
    pub fn stats(&self) -> PipelineCacheStats {
        PipelineCacheStats {
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            cache_misses: self.cache_misses.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
            occupancy: self.pipelines.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use greencam_core::{BlendMode, LayerScope, MatteEdgeBand, OutputPreset, PassScale};

    use crate::ingest::GpuContext;
    use crate::limits::GpuLimits;

    use super::{PipelineCache, PipelineCacheKey, PipelineCacheStats};

    const DUMMY_WGSL: &str = r#"
        @vertex
        fn vs_main() -> @builtin(position) vec4f {
            return vec4f(0.0, 0.0, 0.0, 1.0);
        }

        @fragment
        fn fs_main() -> @location(0) vec4f {
            return vec4f(0.0, 0.0, 0.0, 1.0);
        }
    "#;

    /// Minimal headless render pipeline; reused across cache entries so the
    /// capacity tests never pay for hundreds of shader compilations.
    fn dummy_pipeline(device: &wgpu::Device) -> wgpu::RenderPipeline {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("greencam-cache-test-module"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(DUMMY_WGSL)),
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("greencam-cache-test-pipeline"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Baseline key over the default axes; each test mutates one field only.
    fn key(shader_id: u64) -> PipelineCacheKey {
        PipelineCacheKey {
            shader_id,
            matte_band: MatteEdgeBand::None,
            src_format: wgpu::TextureFormat::Bgra8UnormSrgb,
            dst_format: wgpu::TextureFormat::Rgba8Unorm,
            blend: BlendMode::SrcOver,
            scale: PassScale::Full,
            scope: LayerScope::All,
            preset: OutputPreset::P1080,
        }
    }

    /// Simulates the spec §5.6 frame-loop accounting: read-only `get`, record
    /// the outcome for the CH-10 stats, and mirror `RenderCounters` misses.
    fn frame_lookup(cache: &PipelineCache, key: PipelineCacheKey, frame_misses: &mut u64) -> bool {
        let hit = cache.get(&key).is_some();
        cache.record_lookup(hit);
        if !hit {
            *frame_misses += 1;
        }
        hit
    }

    #[test]
    fn fresh_cache_stats_are_zero() {
        let cache = PipelineCache::new(GpuLimits::default());
        assert_eq!(cache.stats(), PipelineCacheStats::default());
        assert_eq!(cache.stats().occupancy, 0);
        assert!(cache.get(&key(0)).is_none());
    }

    #[test]
    fn key_is_unique_across_all_eight_fields() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let pipeline = dummy_pipeline(ctx.device());

        let base = key(1);
        let variants = [
            key(2), // shader_id
            PipelineCacheKey {
                matte_band: MatteEdgeBand::Small,
                ..base
            },
            PipelineCacheKey {
                src_format: wgpu::TextureFormat::Rgba8UnormSrgb,
                ..base
            },
            PipelineCacheKey {
                dst_format: wgpu::TextureFormat::Bgra8UnormSrgb,
                ..base
            },
            PipelineCacheKey {
                blend: BlendMode::Additive,
                ..base
            },
            PipelineCacheKey {
                scale: PassScale::Half,
                ..base
            },
            PipelineCacheKey {
                scope: LayerScope::ForegroundOnly,
                ..base
            },
            PipelineCacheKey {
                preset: OutputPreset::P720,
                ..base
            },
        ];
        for variant in &variants {
            assert_ne!(*variant, base);
        }

        let mut cache = PipelineCache::new(GpuLimits::default());
        cache.insert(base, pipeline.clone());
        for variant in &variants {
            cache.insert(*variant, pipeline.clone());
        }

        // Every single-field change is a distinct entry resolving to its own pipeline.
        assert_eq!(cache.stats().occupancy, 9);
        assert_eq!(cache.get(&base), Some(&pipeline));
        for variant in &variants {
            assert_eq!(cache.get(variant), Some(&pipeline));
        }
    }

    #[test]
    fn lru_evicts_oldest_exactly_at_capacity() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let pipeline = dummy_pipeline(ctx.device());
        let limits = GpuLimits {
            max_pipelines: 3,
            ..GpuLimits::default()
        };
        let mut cache = PipelineCache::new(limits);

        cache.insert(key(0), pipeline.clone());
        cache.insert(key(1), pipeline.clone());
        cache.insert(key(2), pipeline.clone());
        assert_eq!(cache.stats().occupancy, 3);
        assert_eq!(cache.stats().evictions, 0);

        // The 4th insert overflows the capacity: oldest key(0) is evicted and
        // occupancy stays pinned at max_pipelines.
        cache.insert(key(3), pipeline.clone());
        assert_eq!(cache.stats().occupancy, 3);
        assert_eq!(cache.stats().evictions, 1);
        assert!(cache.get(&key(0)).is_none());
        assert!(cache.get(&key(1)).is_some());
        assert!(cache.get(&key(3)).is_some());

        // One more overflow evicts the next-oldest, key(1).
        cache.insert(key(4), pipeline.clone());
        assert_eq!(cache.stats().evictions, 2);
        assert!(cache.get(&key(1)).is_none());
        assert!(cache.get(&key(4)).is_some());
    }

    #[test]
    fn eviction_caps_at_default_max_pipelines_192() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let pipeline = dummy_pipeline(ctx.device());
        let limits = GpuLimits::default();
        let mut cache = PipelineCache::new(limits);

        for shader_id in 0..limits.max_pipelines {
            cache.insert(
                key(u64::try_from(shader_id).expect("index fits u64")),
                pipeline.clone(),
            );
        }
        assert_eq!(cache.stats().occupancy, limits.max_pipelines);
        assert_eq!(cache.stats().evictions, 0);
        assert!(cache.get(&key(0)).is_some());

        // First overflow: key(0) (oldest warm) is evicted at exactly 192.
        cache.insert(
            key(u64::try_from(limits.max_pipelines).expect("capacity fits u64")),
            pipeline.clone(),
        );
        assert_eq!(cache.stats().occupancy, limits.max_pipelines);
        assert_eq!(cache.stats().evictions, 1);
        assert!(cache.get(&key(0)).is_none());
        assert!(cache.get(&key(191)).is_some());
        assert!(cache.get(&key(192)).is_some());
    }

    #[test]
    fn rewarming_existing_key_refreshes_recency_without_eviction() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let pipeline = dummy_pipeline(ctx.device());
        let limits = GpuLimits {
            max_pipelines: 2,
            ..GpuLimits::default()
        };
        let mut cache = PipelineCache::new(limits);

        cache.insert(key(0), pipeline.clone());
        cache.insert(key(1), pipeline.clone());

        // Config commit re-warms an existing key: the pipeline is replaced and
        // recency refreshed, with no eviction (occupancy unchanged).
        let rebuilt = dummy_pipeline(ctx.device());
        cache.insert(key(0), rebuilt.clone());
        assert_eq!(cache.stats().occupancy, 2);
        assert_eq!(cache.stats().evictions, 0);
        assert_eq!(cache.get(&key(0)), Some(&rebuilt));

        // The overflow insert now evicts key(1) (oldest), not the re-warmed key(0).
        cache.insert(key(2), pipeline.clone());
        assert_eq!(cache.stats().evictions, 1);
        assert!(cache.get(&key(1)).is_none());
        assert_eq!(cache.get(&key(0)), Some(&rebuilt));
        assert!(cache.get(&key(2)).is_some());
    }

    #[test]
    fn frame_time_get_is_strictly_read_only() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let pipeline = dummy_pipeline(ctx.device());
        let limits = GpuLimits {
            max_pipelines: 2,
            ..GpuLimits::default()
        };
        let mut cache = PipelineCache::new(limits);
        cache.insert(key(0), pipeline.clone());
        cache.insert(key(1), pipeline.clone());

        let before = cache.stats();
        // The frame loop holds only a shared reference — `get` is strictly `&self`.
        let shared: &PipelineCache = &cache;
        for _ in 0..16 {
            assert!(shared.get(&key(0)).is_some());
            assert!(shared.get(&key(1)).is_some());
            // A miss neither inserts nor compiles: it stays a miss.
            assert!(shared.get(&key(2)).is_none());
        }
        // Zero mutation: hits, misses, evictions, and occupancy are untouched.
        assert_eq!(cache.stats(), before);

        // `get` also never refreshed recency: key(0) is still the oldest warm,
        // so the next overflow insert evicts it, not key(1).
        cache.insert(key(2), pipeline.clone());
        assert_eq!(cache.stats().evictions, 1);
        assert!(cache.get(&key(0)).is_none());
        assert!(cache.get(&key(1)).is_some());
    }

    #[test]
    fn hit_miss_and_eviction_counters_track_preset_and_layer_churn() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let pipeline = dummy_pipeline(ctx.device());
        let limits = GpuLimits {
            max_pipelines: 2,
            ..GpuLimits::default()
        };
        let mut cache = PipelineCache::new(limits);
        let mut frame_misses = 0_u64;

        // Warm the P1080 layer stack off the hot path (capacity 2).
        let layer_a = key(10);
        let layer_b = PipelineCacheKey {
            blend: BlendMode::Additive,
            ..layer_a
        };
        cache.insert(layer_a, pipeline.clone());
        cache.insert(layer_b, pipeline.clone());

        // Frame 1: walk the layers in order — all hits.
        assert!(frame_lookup(&cache, layer_a, &mut frame_misses));
        assert!(frame_lookup(&cache, layer_b, &mut frame_misses));
        // Frame 2: layer reorder — same key set, still all hits, zero evictions.
        assert!(frame_lookup(&cache, layer_b, &mut frame_misses));
        assert!(frame_lookup(&cache, layer_a, &mut frame_misses));

        // Preset change to P720: the new key misses once, then warms off the
        // hot path, evicting the oldest warm (layer_a).
        let p720_a = PipelineCacheKey {
            preset: OutputPreset::P720,
            ..layer_a
        };
        assert!(!frame_lookup(&cache, p720_a, &mut frame_misses));
        cache.insert(p720_a, pipeline.clone());

        // Next frame: the stale key misses once more; the warmed key hits.
        assert!(!frame_lookup(&cache, layer_a, &mut frame_misses));
        assert!(frame_lookup(&cache, p720_a, &mut frame_misses));

        // Re-warm layer_a for the new preset: evicts layer_b (oldest).
        cache.insert(layer_a, pipeline.clone());

        // Steady state: all hits again.
        assert!(frame_lookup(&cache, layer_a, &mut frame_misses));
        assert!(frame_lookup(&cache, p720_a, &mut frame_misses));

        // 9 lookups: 7 hits, 2 misses; 2 overflow inserts evicted 2 entries;
        // occupancy pinned at max_pipelines the whole time.
        assert_eq!(
            cache.stats(),
            PipelineCacheStats {
                cache_hits: 7,
                cache_misses: 2,
                evictions: 2,
                occupancy: 2,
            }
        );
        assert_eq!(frame_misses, 2);
    }
}
