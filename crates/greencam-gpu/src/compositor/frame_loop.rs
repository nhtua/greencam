//! Hot per-frame compositor execution only (spec §5.7, plan Task 8).
//!
//! Task 10 source-scan gate: this file performs **no GPU-resource creation**
//! (no buffer, texture, pipeline, bind-group, or sampler construction) and
//! **no host heap allocation** (no growing vectors, no formatted strings, no
//! clone of frame data). Every GPU resource here was pre-allocated in
//! [`crate::compositor`]; the frame only writes pre-sized stack buffers into
//! pre-bound resources and encodes pre-built pipelines.
//!
//! Ping-pong bookkeeping: the base blit always lands on TexA (a fresh frame
//! starts from `camera_base`, never a swap); every full-frame pass
//! (`PersonCutout`, full-scale `Filter`, `Interactive`) writes the opposite
//! target and swaps; a `Background` blur chain or scaled `Filter` (AM-28)
//! runs its grade/resample passes inside the half/quarter scratch pair and
//! lands on the ping-pong chain with a single swap; overlay batches draw in
//! place on the active target through its `Rgba8UnormSrgb` view with
//! `LoadOp::Load` and never swap (AM-28).

use std::time::Instant;

use greencam_core::{
    budget::MAX_UNIFORM_BYTES,
    inference::CapabilityId,
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, MatteEdgeBand, ParamValue, PassScale,
        PipelineConfig,
    },
};

use crate::cache::PipelineCacheKey;
use crate::compositor::{
    background_blur_radius, blur_cache_key, overlay_shader_id, CompositorFrame, LayerCompositor,
    LayerFrameInput, OverlayInstanceInput, PluginShaderKind, PreviewSlot, TsSlotPhase,
    OVERLAY_INSTANCE_STRIDE, OVERLAY_VERTICES_PER_QUAD, SHADER_BLIT, SHADER_CUTOUT, SHADER_FILTER,
};
use crate::targets::compute_aspect_uv_scale_offset;

/// Largest overlay batch: `GpuLimits::max_layers` quads at the 48 B stride.
const MAX_QUADS: usize = 32;

/// Frame-local hot-path state: stack only, zero allocation.
#[derive(Default)]
pub(super) struct FrameState {
    /// Compositor render passes encoded this frame (matte passes excluded).
    passes: u32,
    /// Full-frame ping-pong swaps (overlay batches never swap).
    swaps: u32,
    /// Next timestamp query index; two queries per pass (spec §5.7 step 5).
    /// `pub(super)`: the Task 3b span helpers in `mod.rs` read it when they
    /// record a pass's query pair.
    pub(super) query_idx: u32,
    /// Next overlay instance-buffer slot; one per overlay pass so batched
    /// passes never clobber each other before submit.
    overlay_cursor: u32,
    /// This frame's timestamp readback slot (Task 3b): `None` when the
    /// 2-slot ring is busy — the frame still writes queries but skips the
    /// readback copy. Written by [`LayerCompositor::begin_timestamp_frame`].
    pub(super) ts_slot: Option<usize>,
    /// Spans recorded into the slot's pre-allocated table this frame.
    pub(super) spans_written: u32,
}

/// One pending contiguous overlay run awaiting a batched pass.
#[derive(Clone, Copy)]
struct PendingRun {
    blend: BlendMode,
    /// Registered overlay asset slot.
    slot: u32,
    /// Index of the run's first layer in `config.layers`.
    first: usize,
    /// Quads in the run.
    count: usize,
}

fn find_input<'a, 'b>(
    inputs: &'a [LayerFrameInput<'b>],
    instance_id: u64,
) -> Option<&'a LayerFrameInput<'b>> {
    inputs.iter().find(|input| input.instance_id == instance_id)
}

fn put_f32(dst: &mut [u8], at: usize, value: f32) {
    dst[at..at + 4].copy_from_slice(&value.to_bits().to_le_bytes());
}

fn put_u32(dst: &mut [u8], at: usize, value: u32) {
    dst[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// Saturating wall-clock span in ns for a `StageTimingRing` sample; the u32
/// sample caps at ~4.29 s, far beyond any composite encode.
fn elapsed_ns(start: Instant) -> u32 {
    u32::try_from(start.elapsed().as_nanos()).unwrap_or(u32::MAX)
}

/// Pack the `fs_blur` fields of `FilterUniforms` (`radius`@40 u32, `dir_x`@44,
/// `dir_y`@48, `texel_step`@52; every other field stays zero — `fs_blur`
/// reads only these four). `radius = 0` with a zero dir/step is the identity
/// resample used by the downsample and upsample passes.
fn blur_uniform(radius: u32, dir_x: f32, dir_y: f32, texel_step: f32) -> [u8; 64] {
    let mut uniform = [0u8; 64];
    put_u32(&mut uniform, 40, radius);
    put_f32(&mut uniform, 44, dir_x);
    put_f32(&mut uniform, 48, dir_y);
    put_f32(&mut uniform, 52, texel_step);
    uniform
}

/// Pack one `OverlayQuadInstance` (spec §5.7, 48 B stride) into `scratch`.
/// `blend_mode` (byte 40) and the pad (bytes 44..48) are written for spec
/// conformance but unread by the shader — the blend equation is pipeline state.
fn pack_quad(
    scratch: &mut [u8; MAX_QUADS * OVERLAY_INSTANCE_STRIDE as usize],
    at: usize,
    overlay: &OverlayInstanceInput,
    blend: BlendMode,
) {
    for (i, value) in overlay.rect.iter().enumerate() {
        put_f32(scratch, at + i * 4, *value);
    }
    for (i, value) in overlay.uv_rect.iter().enumerate() {
        put_f32(scratch, at + 16 + i * 4, *value);
    }
    put_f32(scratch, at + 32, overlay.opacity);
    put_u32(scratch, at + 36, overlay.array_slice);
    put_u32(scratch, at + 40, blend as u32);
}

impl<'m> LayerCompositor<'m> {
    /// Encode this frame into the caller's single `CommandEncoder` (spec §5.7).
    /// Never submits, never allocates, never creates a GPU resource.
    pub fn encode_frame<'a>(
        &'a mut self,
        encoder: &mut wgpu::CommandEncoder,
        camera_base: &'a wgpu::Texture,
        config: &'a PipelineConfig,
        inputs: &[LayerFrameInput<'_>],
    ) -> CompositorFrame<'a> {
        self.encode_frame_with_base_hook(encoder, camera_base, config, inputs, |_, _| {})
    }

    /// Variant of [`Self::encode_frame`] that invokes `on_base_ready` with the
    /// clean aspect-corrected, mirrored `TexA` view immediately after the base
    /// blit and before any layer pass overwrites `TexA`.
    pub fn encode_frame_with_base_hook<'a>(
        &'a mut self,
        encoder: &mut wgpu::CommandEncoder,
        camera_base: &'a wgpu::Texture,
        config: &'a PipelineConfig,
        inputs: &[LayerFrameInput<'_>],
        on_base_ready: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::TextureView),
    ) -> CompositorFrame<'a> {
        // spec §5.7 step 5 fallback: when the adapter lacks `TIMESTAMP_QUERY`,
        // record a CPU wall-clock span of this encode into the compositor's
        // `StageTimingRing` (`StageId::Composite`). Stack-only — `Instant` is
        // Copy and `push` is an atomic store — so the hot path stays
        // allocation-free; the GPU timestamp path is untouched when queries
        // exist.
        let cpu_span = self.timestamps.is_none().then(Instant::now);
        self.counters.frames_rendered += 1;
        let mut state = FrameState::default();
        // Task 3b: pick this frame's timestamp readback slot (stack-only;
        // `None` when the 2-slot ring is busy — queries still write, the
        // readback copy skips).
        self.begin_timestamp_frame(&mut state);
        let (pw, ph) = config.output_preset.dimensions();

        // Step 1 — zero-pass passthrough (AM-28).
        let mirror_source = config.mirror_preview || config.mirror_output;
        if config.is_passthrough() {
            self.counters.passthrough_frames += 1;
            let size = camera_base.size();
            if size.width == pw && size.height == ph && !mirror_source {
                let view: &'a wgpu::TextureView = self
                    .camera_view
                    .as_ref()
                    .expect("sync_pipelines must precede encode_frame");
                let frame = CompositorFrame {
                    texture: camera_base,
                    view,
                    preview_slot: PreviewSlot::CameraBase,
                    passthrough: true,
                    render_passes_executed: 0,
                    ping_pong_swaps: 0,
                };
                self.record_cpu_span(cpu_span);
                return frame;
            }
            // Capture aspect/mirror mismatch under passthrough: exactly one
            // `blit_aspect` pass into TexA (spec §5.7 step 1), still
            // passthrough.
            self.encode_blit(encoder, camera_base, config, 0, &mut state);
            self.resolve_timestamps(encoder, &state);
            let target = &self.targets[0];
            let frame = CompositorFrame {
                texture: &target.texture,
                view: &target.view,
                preview_slot: PreviewSlot::TargetA,
                passthrough: true,
                render_passes_executed: state.passes,
                ping_pong_swaps: 0,
            };
            self.record_cpu_span(cpu_span);
            return frame;
        }

        // Step 2 — base fill: `camera_base` -> TexA (AM-28).
        self.encode_blit(encoder, camera_base, config, 0, &mut state);
        // Let demand-driven AI downscale read the clean pre-effects `TexA`
        // before any layer pass can overwrite ping-pong target A.
        on_base_ready(encoder, &self.targets[0].view);

        // Step 3 — demand-driven matte (spec §5.7): the blur passes are
        // encoded by the matte pipeline itself and are never counted as
        // compositor passes; the pre-built mask bindings match its band.
        let needs_matte = config.effective_requires_capability(CapabilityId::Matting);
        if needs_matte {
            self.matte.get().apply(encoder);
        }

        // Step 4 — walk the layer stack in exact list order (AM-30).
        let current = self.execute_layers(encoder, config, inputs, 0, &mut state);

        // Step 5 — timestamps resolve into the pre-allocated staging buffer;
        // Task 3b additionally copies this frame's resolved range into its
        // `MAP_READ` readback slot (when the 2-slot ring has a free slot) and
        // marks the slot `CopyPending` — the pump in
        // [`LayerCompositor::poll_timestamp_readback`] maps/attributes/unmaps
        // it non-blockingly from the next frame's start (spec §6.2 item 3).
        self.resolve_timestamps(encoder, &state);

        // Step 6 — the final active texture.
        let target = &self.targets[current];
        let frame = CompositorFrame {
            texture: &target.texture,
            view: &target.view,
            preview_slot: if current == 0 {
                PreviewSlot::TargetA
            } else {
                PreviewSlot::TargetB
            },
            passthrough: false,
            render_passes_executed: state.passes,
            ping_pong_swaps: state.swaps,
        };
        self.record_cpu_span(cpu_span);
        frame
    }

    /// Records one CPU wall-clock composite sample when the adapter lacks GPU
    /// timestamp queries (spec §5.7 step 5 fallback); a no-op otherwise.
    /// Allocation-free: `push` is an atomic store into the inline ring.
    fn record_cpu_span(&self, start: Option<Instant>) {
        if let Some(start) = start {
            self.timing.push(elapsed_ns(start));
        }
    }

    /// Step 4 walk: free-order execution over `config.layers`. Returns the
    /// final active ping-pong target index.
    fn execute_layers(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        config: &PipelineConfig,
        inputs: &[LayerFrameInput<'_>],
        mut current: usize,
        state: &mut FrameState,
    ) -> usize {
        let mut run: Option<PendingRun> = None;
        for (pos, layer) in config.layers.iter().enumerate() {
            // Beyond the pre-sized ring/instance capacity: out of contract.
            if pos >= self.limits.max_layers {
                self.flush_overlay_run(encoder, config, inputs, run.take(), current, state);
                continue;
            }
            if layer.kind != LayerKind::Overlay || !layer.enabled {
                self.flush_overlay_run(encoder, config, inputs, run.take(), current, state);
                if !layer.enabled {
                    continue;
                }
                let input = match find_input(inputs, layer.instance_id) {
                    Some(input) => input,
                    // No runtime state this frame: skip (AM-32).
                    None => continue,
                };
                if !input.active {
                    self.counters.skipped_inactive_passes += 1;
                    continue;
                }
                match layer.kind {
                    // AM-28: a `Background` with a positive `radius` runs the
                    // quarter-res blur chain; a bare Background stays a
                    // zero-pass no-op (the encoder re-checks the radius).
                    LayerKind::Background => {
                        self.encode_background(encoder, config, layer, pos, current, state);
                    }
                    LayerKind::PersonCutout => {
                        self.encode_cutout(encoder, config, layer, pos, &mut current, state);
                    }
                    LayerKind::Filter => {
                        self.encode_filter(encoder, config, layer, input, pos, &mut current, state);
                    }
                    LayerKind::Interactive => {
                        self.encode_interactive(encoder, layer, input, pos, &mut current, state);
                    }
                    LayerKind::Overlay => unreachable!("overlay layers are accumulated above"),
                }
                continue;
            }

            // Overlay layer: accumulate a contiguous same-blend/same-asset run.
            let input = match find_input(inputs, layer.instance_id) {
                Some(input) => input,
                None => {
                    self.flush_overlay_run(encoder, config, inputs, run.take(), current, state);
                    continue;
                }
            };
            if !input.active {
                self.counters.skipped_inactive_passes += 1;
                self.flush_overlay_run(encoder, config, inputs, run.take(), current, state);
                continue;
            }
            let overlay = match input.overlay {
                Some(overlay) => overlay,
                None => {
                    self.flush_overlay_run(encoder, config, inputs, run.take(), current, state);
                    continue;
                }
            };
            if self
                .overlay_assets
                .get(overlay.asset as usize)
                .and_then(Option::as_ref)
                .is_none()
            {
                self.flush_overlay_run(encoder, config, inputs, run.take(), current, state);
                continue;
            }
            if layer.blend == BlendMode::Replace {
                // Replace never merges: flush any pending run, then its own pass.
                self.flush_overlay_run(encoder, config, inputs, run.take(), current, state);
                let solo = PendingRun {
                    blend: layer.blend,
                    slot: overlay.asset,
                    first: pos,
                    count: 1,
                };
                self.flush_overlay_run(encoder, config, inputs, Some(solo), current, state);
                continue;
            }
            match run {
                Some(mut active)
                    if active.blend == layer.blend
                        && active.slot == overlay.asset
                        && active.count < self.limits.max_layers =>
                {
                    active.count += 1;
                    run = Some(active);
                }
                previous => {
                    self.flush_overlay_run(encoder, config, inputs, previous, current, state);
                    run = Some(PendingRun {
                        blend: layer.blend,
                        slot: overlay.asset,
                        first: pos,
                        count: 1,
                    });
                }
            }
        }
        self.flush_overlay_run(encoder, config, inputs, run.take(), current, state);
        current
    }

    /// Base/passthrough blit: `camera_base` -> `targets[dst]` through
    /// `blit_aspect` with the Fit/Fill UV transform (AM-33 manual sRGB
    /// round-trip). A cache miss skips the pass (never compiles mid-frame).
    fn encode_blit(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        camera_base: &wgpu::Texture,
        config: &PipelineConfig,
        dst: usize,
        state: &mut FrameState,
    ) {
        let (pw, ph) = config.output_preset.dimensions();
        let size = camera_base.size();
        let mirror_source = config.mirror_preview || config.mirror_output;
        let uv = compute_aspect_uv_scale_offset(
            size.width,
            size.height,
            pw,
            ph,
            config.aspect_mode,
            mirror_source,
        );
        let mut aspect = [0u8; 16];
        put_f32(&mut aspect, 0, uv[0]);
        put_f32(&mut aspect, 4, uv[1]);
        put_f32(&mut aspect, 8, uv[2]);
        put_f32(&mut aspect, 12, uv[3]);
        self.queue.write_buffer(&self.aspect_uniform, 0, &aspect);

        let key = PipelineCacheKey {
            shader_id: SHADER_BLIT,
            matte_band: MatteEdgeBand::None,
            src_format: wgpu::TextureFormat::Rgba8Unorm,
            dst_format: wgpu::TextureFormat::Rgba8Unorm,
            blend: BlendMode::SrcOver,
            scale: PassScale::Full,
            scope: LayerScope::All,
            preset: config.output_preset,
        };
        let pipeline = match self.cache.get(&key) {
            Some(pipeline) => {
                self.cache.record_lookup(true);
                pipeline
            }
            None => {
                self.cache.record_lookup(false);
                self.counters.pipeline_cache_misses += 1;
                return;
            }
        };
        let bind_group = self
            .blit_bind_group
            .as_ref()
            .expect("sync_pipelines must precede encode_frame");
        let ts = self.timestamp_writes(state);
        let has_timestamps = ts.is_some();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("greencam-compositor-blit"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.targets[dst].view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: ts,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        state.passes += 1;
        if has_timestamps {
            // Base blit: no instance — accrues to `unattributed_ns` (spec §6.2 item 3).
            self.end_timestamped_pass(state, None);
        }
    }

    /// `PersonCutout` (movable, AM-30): reads the active source + `camera_base`
    /// + the matte mask, writes the opposite target, swaps (AM-33 linear mix).
    fn encode_cutout(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        config: &PipelineConfig,
        layer: &LayerInstance,
        pos: usize,
        current: &mut usize,
        state: &mut FrameState,
    ) {
        let key = PipelineCacheKey {
            shader_id: SHADER_CUTOUT,
            matte_band: config.matte_edge.band(),
            src_format: wgpu::TextureFormat::Rgba8Unorm,
            dst_format: wgpu::TextureFormat::Rgba8Unorm,
            blend: BlendMode::SrcOver,
            scale: layer.scale,
            scope: LayerScope::All,
            preset: config.output_preset,
        };
        let pipeline = match self.cache.get(&key) {
            Some(pipeline) => {
                self.cache.record_lookup(true);
                pipeline
            }
            None => {
                self.cache.record_lookup(false);
                self.counters.pipeline_cache_misses += 1;
                return;
            }
        };
        // CutoutUniforms { opacity, threshold, pad, pad } — 16 B at the
        // layer's ring slot (AM-27 dynamic offset).
        let mut uniform = [0u8; 16];
        put_f32(&mut uniform, 0, layer.opacity);
        put_f32(&mut uniform, 4, config.matte_edge.threshold);
        self.queue.write_buffer(
            &self.layer_uniform_ring,
            pos as u64 * self.ring_stride,
            &uniform,
        );
        let dst = 1 - *current;
        let bind_group = &self
            .cutout_bind_groups
            .as_ref()
            .expect("sync_pipelines must precede encode_frame")[*current];
        let ts = self.timestamp_writes(state);
        let has_timestamps = ts.is_some();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("greencam-compositor-cutout"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.targets[dst].view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: ts,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[pos as u32 * self.ring_stride as u32]);
        pass.draw(0..3, 0..1);
        drop(pass);
        state.passes += 1;
        if has_timestamps {
            self.end_timestamped_pass(state, Some(layer.instance_id));
        }
        *current = dst;
        state.swaps += 1;
    }

    /// `Background` blur chain (AM-28, design §4): only layers with a positive
    /// `radius` param reach a pass — a bare Background stays a zero-pass
    /// no-op. Four `fs_blur` passes entirely inside the quarter-res scratch
    /// pair, **zero ping-pong swaps** (the chain overwrites the active target
    /// in place, so later full-frame passes see the same orientation):
    ///
    /// 1. downsample: `targets[current]` -> quarter A (`radius = 0` — an exact
    ///    box average at integer ratios),
    /// 2. H blur: A -> B (`dir = (1, 0)`, step = 1/quarter width),
    /// 3. V blur: B -> A (`dir = (0, 1)`, step = 1/quarter height),
    /// 4. upsample: A -> `targets[current]` (identity bilinear resample).
    ///
    /// Every pass writes **its own slot** of `blur_uniform_ring` (four per
    /// layer position): all `write_buffer` calls land before the single
    /// submit, so a shared slot would leave the last write visible to all
    /// four passes.
    fn encode_background(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        config: &PipelineConfig,
        layer: &LayerInstance,
        pos: usize,
        current: usize,
        state: &mut FrameState,
    ) {
        let radius = match background_blur_radius(layer) {
            Some(radius) => radius,
            // Bare Background: zero-pass no-op (unchanged from M2 Task 8).
            None => return,
        };
        // One cache entry for the whole chain (shared by every blur pass and
        // every scaled filter's upsample); a miss skips the layer entirely —
        // never compiles mid-frame, ping-pong stays consistent.
        let pipeline = match self.cache.get(&blur_cache_key(config)) {
            Some(pipeline) => {
                self.cache.record_lookup(true);
                pipeline
            }
            None => {
                self.cache.record_lookup(false);
                self.counters.pipeline_cache_misses += 1;
                return;
            }
        };
        let blur = match &self.blur_bind_groups {
            Some(blur) => blur,
            None => return,
        };
        let (quarter_w, quarter_h) = self.scratch_quarter.dims;
        let stride = self.ring_stride;
        let base = pos as u64 * 4 * stride;
        // 1 — downsample: full-res source -> quarter A.
        let down = blur_uniform(0, 0.0, 0.0, 0.0);
        self.encode_blur_pass(
            encoder,
            pipeline,
            &blur.down[current],
            base as u32,
            &self.scratch_quarter.view_a,
            base,
            &down,
            "greencam-compositor-blur-down",
            layer.instance_id,
            state,
        );
        // 2 — horizontal blur: quarter A -> quarter B.
        let h = blur_uniform(radius, 1.0, 0.0, 1.0 / quarter_w as f32);
        self.encode_blur_pass(
            encoder,
            pipeline,
            &blur.quarter_a,
            (base + stride) as u32,
            &self.scratch_quarter.view_b,
            base + stride,
            &h,
            "greencam-compositor-blur-h",
            layer.instance_id,
            state,
        );
        // 3 — vertical blur: quarter B -> quarter A.
        let v = blur_uniform(radius, 0.0, 1.0, 1.0 / quarter_h as f32);
        self.encode_blur_pass(
            encoder,
            pipeline,
            &blur.quarter_b,
            (base + 2 * stride) as u32,
            &self.scratch_quarter.view_a,
            base + 2 * stride,
            &v,
            "greencam-compositor-blur-v",
            layer.instance_id,
            state,
        );
        // 4 — upsample: quarter A -> active target (overwrite, no swap).
        let up = blur_uniform(0, 0.0, 0.0, 0.0);
        self.encode_blur_pass(
            encoder,
            pipeline,
            &blur.quarter_a,
            (base + 3 * stride) as u32,
            &self.targets[current].view,
            base + 3 * stride,
            &up,
            "greencam-compositor-blur-up",
            layer.instance_id,
            state,
        );
    }

    /// One `fs_blur` pass of an AM-28 chain: the 64 B `FilterUniforms` were
    /// already packed by the caller (written into `blur_uniform_ring` at
    /// `ring_slot` bytes), the bind group and attachment view are pre-built.
    /// Read-only on `self` — every GPU resource here was created off the hot
    /// path in `sync_pipelines`, and the Task 3b span write lands in the
    /// frame's pre-sized readback table (`&self`-only via `RefCell`).
    #[allow(clippy::too_many_arguments)]
    fn encode_blur_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        bind_group: &wgpu::BindGroup,
        ring_offset: u32,
        dst_view: &wgpu::TextureView,
        ring_slot: u64,
        uniform: &[u8; 64],
        label: &str,
        instance_id: u64,
        state: &mut FrameState,
    ) {
        self.queue
            .write_buffer(&self.blur_uniform_ring, ring_slot, uniform);
        let ts = self.timestamp_writes(state);
        let has_timestamps = ts.is_some();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: ts,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[ring_offset]);
        pass.draw(0..3, 0..1);
        drop(pass);
        state.passes += 1;
        if has_timestamps {
            self.end_timestamped_pass(state, Some(instance_id));
        }
    }

    /// Built-in pixel-local `Filter` (AM-28): grade params parsed from
    /// `layer.params`, mask-derived scope weight, opposite target + swap.
    /// `scale != Full` (AM-28) grades into the half/quarter scratch instead
    /// of the full-res target — see the scaled branch below. A non-empty
    /// `plugin_id` routes to the external Tier-1 dispatch
    /// ([`Self::encode_filter_plugin`]) instead, never to this built-in path.
    #[allow(clippy::too_many_arguments)]
    fn encode_filter(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        config: &PipelineConfig,
        layer: &LayerInstance,
        input: &LayerFrameInput<'_>,
        pos: usize,
        current: &mut usize,
        state: &mut FrameState,
    ) {
        if !layer.plugin_id.is_empty() {
            self.encode_filter_plugin(encoder, config, layer, input, pos, current, state);
            return;
        }
        let mut exposure = 0.0f32;
        let mut contrast = 1.0f32;
        let mut saturation = 1.0f32;
        let mut tint = [1.0f32; 4];
        for (name, value) in &layer.params {
            match (name.as_str(), value) {
                ("exposure", ParamValue::Slider(v)) => exposure = *v,
                ("contrast", ParamValue::Slider(v)) => contrast = *v,
                ("saturation", ParamValue::Slider(v)) => saturation = *v,
                ("tint", ParamValue::Color(c)) => tint = *c,
                _ => {}
            }
        }
        let scope_u32 = match layer.scope {
            LayerScope::All => 0u32,
            LayerScope::BackgroundOnly => 1,
            LayerScope::ForegroundOnly => 2,
        };
        // FilterUniforms: exposure@0, contrast@4, saturation@8, tint@16,
        // threshold@32, scope@36, radius@40, dir_x@44, dir_y@48, texel_step@52.
        let mut uniform = [0u8; 64];
        put_f32(&mut uniform, 0, exposure);
        put_f32(&mut uniform, 4, contrast);
        put_f32(&mut uniform, 8, saturation);
        for (i, channel) in tint.iter().enumerate() {
            put_f32(&mut uniform, 16 + i * 4, *channel);
        }
        put_f32(&mut uniform, 32, config.matte_edge.threshold);
        put_u32(&mut uniform, 36, scope_u32);
        self.queue.write_buffer(
            &self.layer_uniform_ring,
            pos as u64 * self.ring_stride,
            &uniform,
        );

        let key = PipelineCacheKey {
            shader_id: SHADER_FILTER,
            matte_band: config.matte_edge.band(),
            src_format: wgpu::TextureFormat::Rgba8Unorm,
            dst_format: wgpu::TextureFormat::Rgba8Unorm,
            blend: BlendMode::SrcOver,
            scale: layer.scale,
            scope: layer.scope,
            preset: config.output_preset,
        };
        let pipeline = match self.cache.get(&key) {
            Some(pipeline) => {
                self.cache.record_lookup(true);
                pipeline
            }
            None => {
                self.cache.record_lookup(false);
                self.counters.pipeline_cache_misses += 1;
                return;
            }
        };
        // AM-28 scaled Filter (`scale != Full`): the grade runs `fs_main` at
        // the reduced resolution into the half/quarter scratch (its bind group
        // reads the full-res source and writes a reduced attachment — the
        // bilinear fetch is the downsample), then one `fs_blur` identity pass
        // upsamples the scratch into the opposite target. Two passes, one
        // swap, and the grade never touches a full-res attachment. Both
        // pipelines resolve before any pass is encoded so a cache miss skips
        // the whole layer and the ping-pong chain stays consistent.
        let scaled = layer.scale != PassScale::Full;
        let blur_pipeline = if scaled {
            match self.cache.get(&blur_cache_key(config)) {
                Some(pipeline) => {
                    self.cache.record_lookup(true);
                    Some(pipeline)
                }
                None => {
                    self.cache.record_lookup(false);
                    self.counters.pipeline_cache_misses += 1;
                    None
                }
            }
        } else {
            None
        };
        if scaled && blur_pipeline.is_none() {
            return;
        }
        let dst = 1 - *current;
        if let Some(blur_pipeline) = blur_pipeline {
            let (src_view, up_bind) = match layer.scale {
                PassScale::Half => (
                    &self.scratch_half.view_a,
                    &self
                        .blur_bind_groups
                        .as_ref()
                        .expect("sync_pipelines must precede encode_frame")
                        .half_a,
                ),
                PassScale::Quarter => (
                    &self.scratch_quarter.view_a,
                    &self
                        .blur_bind_groups
                        .as_ref()
                        .expect("sync_pipelines must precede encode_frame")
                        .quarter_a,
                ),
                // `scaled` is false for Full, so this arm is unreachable.
                PassScale::Full => unreachable!("scale == Full takes the full-res path"),
            };
            // Grade into the scratch attachment (same uniform/bind group as
            // the full-res path — only the attachment view differs).
            let bind_group = &self
                .filter_bind_groups
                .as_ref()
                .expect("sync_pipelines must precede encode_frame")[*current];
            let ts = self.timestamp_writes(state);
            let has_timestamps = ts.is_some();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("greencam-compositor-filter-down"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: src_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind_group, &[pos as u32 * self.ring_stride as u32]);
            pass.draw(0..3, 0..1);
            drop(pass);
            state.passes += 1;
            if has_timestamps {
                self.end_timestamped_pass(state, Some(layer.instance_id));
            }
            // Upsample: `fs_blur` resample into the opposite target. `fs_blur`
            // samples with the same `1.0 - uv.y` v-flip as `fs_main`, so both
            // passes are row-preserving and the final target matches the
            // full-res path pixel-for-pixel up to resampling.
            let up = blur_uniform(0, 0.0, 0.0, 0.0);
            let slot = (pos as u64 * 4 + 1) * self.ring_stride;
            self.encode_blur_pass(
                encoder,
                blur_pipeline,
                up_bind,
                slot as u32,
                &self.targets[dst].view,
                slot,
                &up,
                "greencam-compositor-filter-up",
                layer.instance_id,
                state,
            );
            *current = dst;
            state.swaps += 1;
            return;
        }
        let bind_group = &self
            .filter_bind_groups
            .as_ref()
            .expect("sync_pipelines must precede encode_frame")[*current];
        let ts = self.timestamp_writes(state);
        let has_timestamps = ts.is_some();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("greencam-compositor-filter"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.targets[dst].view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: ts,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[pos as u32 * self.ring_stride as u32]);
        pass.draw(0..3, 0..1);
        drop(pass);
        state.passes += 1;
        if has_timestamps {
            self.end_timestamped_pass(state, Some(layer.instance_id));
        }
        *current = dst;
        state.swaps += 1;
    }

    /// Tier-1 filter plugin dispatch (spec §5.6B): external filter plugins run
    /// their registered pipeline over the 5-binding filter layout — dynamic
    /// uniform slot at `pos * MAX_UNIFORM_BYTES`, `src_tex` = the active
    /// ping-pong source, `cam_tex` + `mask_tex` + sampler. AM-27 overruns are
    /// counted and skipped like the `Interactive` path. `scale != Full` (AM-28)
    /// mirrors the built-in scaled branch: grade into the half/quarter scratch
    /// (the bilinear fetch is the downsample), then one `fs_blur` identity pass
    /// (radius 0) upsamples into the opposite target. An unregistered,
    /// Interactive-registered, quarantined (a device rebuild drops it from the
    /// table), or not-yet-synced plugin skips the pass cleanly — there is
    /// **never** a fallback to `filter_builtin.wgsl`.
    #[allow(clippy::too_many_arguments)]
    fn encode_filter_plugin(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        config: &PipelineConfig,
        layer: &LayerInstance,
        input: &LayerFrameInput<'_>,
        pos: usize,
        current: &mut usize,
        state: &mut FrameState,
    ) {
        if input.uniform_bytes.len() > MAX_UNIFORM_BYTES {
            self.counters.uniform_overruns += 1;
            return;
        }
        let plugin = match self
            .plugins
            .iter()
            .find(|entry| entry.plugin_id == layer.plugin_id)
        {
            Some(entry) if entry.kind == PluginShaderKind::Filter => entry,
            // Unregistered, Interactive-registered, or quarantined (rebuilds
            // drop it from the table): skip cleanly, never built-in fallback.
            _ => return,
        };
        let bind_groups = match &plugin.filter_bind_groups {
            Some(groups) => groups,
            // Registered but not synced yet: skip until `sync_pipelines` builds
            // the pair (the engine marks `need_sync` on filter registration).
            None => return,
        };
        let asset_slot = if plugin.has_asset_binding {
            match input.filter_asset {
                Some(slot)
                    if self
                        .overlay_assets
                        .get(slot as usize)
                        .and_then(Option::as_ref)
                        .is_some() =>
                {
                    Some(slot as usize)
                }
                // Asset still decoding or invalid slot: skip cleanly.
                _ => return,
            }
        } else {
            None
        };
        self.queue.write_buffer(
            &plugin.uniform_ring,
            pos as u64 * MAX_UNIFORM_BYTES as u64,
            input.uniform_bytes,
        );
        let offset = pos as u32 * MAX_UNIFORM_BYTES as u32;

        // Scaled plugins resolve the pre-warmed `fs_blur` upsample pipeline
        // before any pass is encoded (a cache miss skips the whole layer, like
        // the built-in scaled branch).
        let scaled = layer.scale != PassScale::Full;
        let blur_pipeline = if scaled {
            match self.cache.get(&blur_cache_key(config)) {
                Some(pipeline) => {
                    self.cache.record_lookup(true);
                    Some(pipeline)
                }
                None => {
                    self.cache.record_lookup(false);
                    self.counters.pipeline_cache_misses += 1;
                    None
                }
            }
        } else {
            None
        };
        if scaled && blur_pipeline.is_none() {
            return;
        }

        let dst = 1 - *current;
        if let Some(blur_pipeline) = blur_pipeline {
            let (src_view, up_bind) = match layer.scale {
                PassScale::Half => (
                    &self.scratch_half.view_a,
                    &self
                        .blur_bind_groups
                        .as_ref()
                        .expect("sync_pipelines must precede encode_frame")
                        .half_a,
                ),
                PassScale::Quarter => (
                    &self.scratch_quarter.view_a,
                    &self
                        .blur_bind_groups
                        .as_ref()
                        .expect("sync_pipelines must precede encode_frame")
                        .quarter_a,
                ),
                // `scaled` is false for Full, so this arm is unreachable.
                PassScale::Full => unreachable!("scale == Full takes the full-res path"),
            };
            // Grade into the scratch attachment over the plugin's bind group.
            let bind_group = &bind_groups[*current];
            let ts = self.timestamp_writes(state);
            let has_timestamps = ts.is_some();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("greencam-compositor-filter-plugin-down"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: src_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&plugin.pipeline);
            pass.set_bind_group(0, bind_group, &[offset]);
            if let Some(slot) = asset_slot {
                if let Some(asset) = self.overlay_assets[slot].as_ref() {
                    pass.set_bind_group(1, &asset.bind_group, &[]);
                }
            }
            pass.draw(0..3, 0..1);
            drop(pass);
            state.passes += 1;
            if has_timestamps {
                self.end_timestamped_pass(state, Some(layer.instance_id));
            }
            // Upsample: `fs_blur` resample into the opposite target (radius 0).
            let up = blur_uniform(0, 0.0, 0.0, 0.0);
            let slot = (pos as u64 * 4 + 1) * self.ring_stride;
            self.encode_blur_pass(
                encoder,
                blur_pipeline,
                up_bind,
                slot as u32,
                &self.targets[dst].view,
                slot,
                &up,
                "greencam-compositor-filter-plugin-up",
                layer.instance_id,
                state,
            );
            *current = dst;
            state.swaps += 1;
            return;
        }

        // Full-res path: one pass into the opposite target + swap (AM-33
        // Replace semantics — `LoadOp::Clear`, `blend: None` in the pipeline).
        let bind_group = &bind_groups[*current];
        let ts = self.timestamp_writes(state);
        let has_timestamps = ts.is_some();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("greencam-compositor-filter-plugin"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.targets[dst].view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: ts,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&plugin.pipeline);
        pass.set_bind_group(0, bind_group, &[offset]);
        if let Some(slot) = asset_slot {
            if let Some(asset) = self.overlay_assets[slot].as_ref() {
                pass.set_bind_group(1, &asset.bind_group, &[]);
            }
        }
        pass.draw(0..3, 0..1);
        drop(pass);
        state.passes += 1;
        if has_timestamps {
            self.end_timestamped_pass(state, Some(layer.instance_id));
        }
        *current = dst;
        state.swaps += 1;
    }

    /// `Interactive` plugin layer (AM-32 skip, AM-27 overrun rejection,
    /// M7 spec §6.4): dispatches strictly on the registered `entry.blend`
    /// (never mutable `layer.blend`). Tier-2 `Additive`/`SrcOver` render in
    /// place onto `targets[*current].srgb_view` (`LoadOp::Load`, 0 swaps);
    /// Tier-2 `Replace` renders onto `targets[1 - *current].view` with swap.
    /// Legacy M2 `PluginShaderDesc` entries (`bind_group: Some(_)`) retain
    /// their exact M2 path.
    fn encode_interactive(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        layer: &LayerInstance,
        input: &LayerFrameInput<'_>,
        pos: usize,
        current: &mut usize,
        state: &mut FrameState,
    ) {
        if input.uniform_bytes.len() > MAX_UNIFORM_BYTES {
            self.counters.uniform_overruns += 1;
            return;
        }
        if input.uniform_bytes.is_empty() || !input.uniform_bytes.len().is_multiple_of(4) {
            return;
        }
        let plugin = match self
            .plugins
            .iter()
            .find(|entry| entry.plugin_id == layer.plugin_id)
        {
            Some(plugin) if plugin.kind == PluginShaderKind::Interactive => plugin,
            // Unregistered plugin or `Filter`-kind plugin reached from an
            // `Interactive` layer: skip cleanly.
            _ => return,
        };
        let offset = pos as u32 * MAX_UNIFORM_BYTES as u32;
        if let Some(bind_group) = plugin.bind_group.as_ref() {
            // Legacy M2 `PluginShaderDesc` entry (single uniform binding).
            self.queue.write_buffer(
                &plugin.uniform_ring,
                pos as u64 * MAX_UNIFORM_BYTES as u64,
                input.uniform_bytes,
            );
            let dst = 1 - *current;
            let ts = self.timestamp_writes(state);
            let has_timestamps = ts.is_some();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("greencam-compositor-interactive"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets[dst].view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: ts,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&plugin.pipeline);
            pass.set_bind_group(0, bind_group, &[offset]);
            pass.draw(0..3, 0..1);
            drop(pass);
            state.passes += 1;
            if has_timestamps {
                self.end_timestamped_pass(state, Some(layer.instance_id));
            }
            *current = dst;
            state.swaps += 1;
            return;
        }

        match plugin.blend {
            BlendMode::Additive | BlendMode::SrcOver => {
                let Some(bind_group) = plugin.interactive_blend_bg.as_ref() else {
                    return;
                };
                self.queue.write_buffer(
                    &plugin.uniform_ring,
                    pos as u64 * MAX_UNIFORM_BYTES as u64,
                    input.uniform_bytes,
                );
                let ts = self.timestamp_writes(state);
                let has_timestamps = ts.is_some();
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("greencam-compositor-interactive-blend"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.targets[*current].srgb_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: ts,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&plugin.pipeline);
                pass.set_bind_group(0, bind_group, &[offset]);
                pass.draw(0..3, 0..1);
                drop(pass);
                state.passes += 1;
                if has_timestamps {
                    self.end_timestamped_pass(state, Some(layer.instance_id));
                }
            }
            BlendMode::Replace => {
                let Some(bind_groups) = plugin.filter_bind_groups.as_ref() else {
                    return;
                };
                self.queue.write_buffer(
                    &plugin.uniform_ring,
                    pos as u64 * MAX_UNIFORM_BYTES as u64,
                    input.uniform_bytes,
                );
                let dst = 1 - *current;
                let ts = self.timestamp_writes(state);
                let has_timestamps = ts.is_some();
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("greencam-compositor-interactive-replace"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.targets[dst].view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: ts,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&plugin.pipeline);
                pass.set_bind_group(0, &bind_groups[*current], &[offset]);
                pass.draw(0..3, 0..1);
                drop(pass);
                state.passes += 1;
                if has_timestamps {
                    self.end_timestamped_pass(state, Some(layer.instance_id));
                }
                *current = dst;
                state.swaps += 1;
            }
        }
    }

    /// One contiguous overlay run -> one `LoadOp::Load` batch pass drawn
    /// directly onto the active target's sRGB view (AM-28, zero swaps).
    fn flush_overlay_run(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        config: &PipelineConfig,
        inputs: &[LayerFrameInput<'_>],
        run: Option<PendingRun>,
        current: usize,
        state: &mut FrameState,
    ) {
        let run = match run {
            Some(run) if run.count > 0 => run,
            _ => return,
        };
        let Some(overlay_asset) = self
            .overlay_assets
            .get(run.slot as usize)
            .and_then(Option::as_ref)
        else {
            return;
        };
        let key = PipelineCacheKey {
            shader_id: overlay_shader_id(run.blend),
            matte_band: MatteEdgeBand::None,
            src_format: wgpu::TextureFormat::Rgba8Unorm,
            dst_format: wgpu::TextureFormat::Rgba8Unorm,
            blend: run.blend,
            scale: PassScale::Full,
            scope: LayerScope::All,
            preset: config.output_preset,
        };
        let pipeline = match self.cache.get(&key) {
            Some(pipeline) => {
                self.cache.record_lookup(true);
                pipeline
            }
            None => {
                self.cache.record_lookup(false);
                self.counters.pipeline_cache_misses += 1;
                return;
            }
        };
        if state.overlay_cursor >= self.instance_buffers.len() as u32 || run.count > MAX_QUADS {
            // Beyond the pre-sized instance capacity: out of contract, skip.
            return;
        }
        let buf = &self.instance_buffers[state.overlay_cursor as usize];
        state.overlay_cursor += 1;
        let mut scratch = [0u8; MAX_QUADS * OVERLAY_INSTANCE_STRIDE as usize];
        for q in 0..run.count {
            let layer = &config.layers[run.first + q];
            let overlay =
                match find_input(inputs, layer.instance_id).and_then(|input| input.overlay) {
                    Some(overlay) => overlay,
                    None => continue,
                };
            pack_quad(
                &mut scratch,
                q * OVERLAY_INSTANCE_STRIDE as usize,
                &overlay,
                run.blend,
            );
        }
        self.queue.write_buffer(
            buf,
            0,
            &scratch[..run.count * OVERLAY_INSTANCE_STRIDE as usize],
        );
        let ts = self.timestamp_writes(state);
        let has_timestamps = ts.is_some();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("greencam-compositor-overlay"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.targets[current].srgb_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: ts,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &overlay_asset.bind_group, &[]);
        pass.set_vertex_buffer(0, buf.slice(0..run.count as u64 * OVERLAY_INSTANCE_STRIDE));
        pass.draw(0..OVERLAY_VERTICES_PER_QUAD, 0..run.count as u32);
        drop(pass);
        state.passes += 1;
        if has_timestamps {
            // Batched overlay pass: one span per batched `instance_id`, all
            // sharing the pass's query pair — attribution splits the measured
            // duration evenly across the batch (spec §6.2 item 3).
            self.record_batch_pass_spans(state, &config.layers[run.first..run.first + run.count]);
        }
    }

    /// `RenderPassDescriptor::timestamp_writes` for the next pass when the
    /// device supports timestamp queries and the query set has room
    /// (spec §5.7 step 5; `Features::TIMESTAMP_QUERY`, never
    /// `RenderPass::write_timestamp`).
    fn timestamp_writes(&self, state: &FrameState) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let ts = match self.timestamps.as_ref() {
            Some(ts) if state.query_idx + 2 <= ts.query_count => ts,
            _ => return None,
        };
        Some(wgpu::RenderPassTimestampWrites {
            query_set: &ts.query_set,
            beginning_of_pass_write_index: Some(state.query_idx),
            end_of_pass_write_index: Some(state.query_idx + 1),
        })
    }

    /// Resolve encoded timestamp queries into the pre-allocated
    /// `QUERY_RESOLVE | COPY_SRC` staging buffer, then (Task 3b) copy the
    /// frame's resolved range into its `MAP_READ` readback slot and mark the
    /// slot `CopyPending` — the single `Queue::submit` below carries the copy,
    /// and the next frame's pump maps/attributes/unmaps it non-blockingly
    /// (spec §6.2 item 3). When the 2-slot ring is busy (`ts_slot` `None`),
    /// the resolve still runs but no copy is encoded: attribution drops for
    /// this frame, the frame never blocks.
    fn resolve_timestamps(&mut self, encoder: &mut wgpu::CommandEncoder, state: &FrameState) {
        let Some(ts) = self.timestamps.as_mut() else {
            return;
        };
        if state.query_idx == 0 {
            return;
        }
        encoder.resolve_query_set(&ts.query_set, 0..state.query_idx, &ts.staging, 0);
        if let Some(slot) = state.ts_slot {
            encoder.copy_buffer_to_buffer(
                &ts.staging,
                0,
                &ts.readback[slot],
                0,
                u64::from(state.query_idx) * 8,
            );
            let data = &mut ts.slots[slot];
            data.spans_written = state.spans_written;
            ts.phases[slot] = TsSlotPhase::CopyPending;
        }
    }
}
