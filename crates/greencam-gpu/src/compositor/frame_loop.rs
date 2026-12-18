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
//! (`PersonCutout`, `Filter`, `Interactive`) writes the opposite target and
//! swaps; overlay batches draw in place on the active target through its
//! `Rgba8UnormSrgb` view with `LoadOp::Load` and never swap (AM-28).

use greencam_core::{
    budget::MAX_UNIFORM_BYTES,
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, MatteEdgeBand, ParamValue, PassScale,
        PipelineConfig,
    },
};

use crate::cache::PipelineCacheKey;
use crate::compositor::{
    overlay_shader_id, CompositorFrame, LayerCompositor, LayerFrameInput, OverlayInstanceInput,
    OVERLAY_INSTANCE_STRIDE, OVERLAY_VERTICES_PER_QUAD, SHADER_BLIT, SHADER_CUTOUT, SHADER_FILTER,
};
use crate::targets::compute_aspect_uv_scale_offset;

/// Largest overlay batch: `GpuLimits::max_layers` quads at the 48 B stride.
const MAX_QUADS: usize = 32;

/// Frame-local hot-path state: stack only, zero allocation.
#[derive(Default)]
struct FrameState {
    /// Compositor render passes encoded this frame (matte passes excluded).
    passes: u32,
    /// Full-frame ping-pong swaps (overlay batches never swap).
    swaps: u32,
    /// Next timestamp query index; two queries per pass (spec §5.7 step 5).
    query_idx: u32,
    /// Next overlay instance-buffer slot; one per overlay pass so batched
    /// passes never clobber each other before submit.
    overlay_cursor: u32,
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
        self.counters.frames_rendered += 1;
        let mut state = FrameState::default();
        let (pw, ph) = config.output_preset.dimensions();

        // Step 1 — zero-pass passthrough (AM-28).
        if config.is_passthrough() {
            self.counters.passthrough_frames += 1;
            let size = camera_base.size();
            if size.width == pw && size.height == ph && !config.mirror_output {
                let view: &'a wgpu::TextureView = self
                    .camera_view
                    .as_ref()
                    .expect("sync_pipelines must precede encode_frame");
                return CompositorFrame {
                    texture: camera_base,
                    view,
                    passthrough: true,
                    render_passes_executed: 0,
                    ping_pong_swaps: 0,
                };
            }
            // Capture aspect/mirror mismatch under passthrough: exactly one
            // `blit_aspect` pass into TexA (spec §5.7 step 1), still
            // passthrough.
            self.encode_blit(encoder, camera_base, config, 0, &mut state);
            self.resolve_timestamps(encoder, &state);
            let target = &self.targets[0];
            return CompositorFrame {
                texture: &target.texture,
                view: &target.view,
                passthrough: true,
                render_passes_executed: state.passes,
                ping_pong_swaps: 0,
            };
        }

        // Step 2 — base fill: `camera_base` -> TexA (AM-28).
        self.encode_blit(encoder, camera_base, config, 0, &mut state);

        // Step 3 — demand-driven matte (spec §5.7): the blur passes are
        // encoded by the matte pipeline itself and are never counted as
        // compositor passes; the pre-built mask bindings match its band.
        let needs_matte = config.layers.iter().any(|layer| {
            layer.enabled
                && (layer.kind == LayerKind::PersonCutout || layer.scope != LayerScope::All)
        });
        if needs_matte {
            self.matte.apply(encoder);
        }

        // Step 4 — walk the layer stack in exact list order (AM-30).
        let current = self.execute_layers(encoder, config, inputs, 0, &mut state);

        // Step 5 — timestamps resolve into the pre-allocated staging buffer;
        // the non-blocking readback poll belongs to the submitting render loop
        // (Task 9), which cannot complete before the caller's `submit`.
        self.resolve_timestamps(encoder, &state);

        // Step 6 — the final active texture.
        let target = &self.targets[current];
        CompositorFrame {
            texture: &target.texture,
            view: &target.view,
            passthrough: false,
            render_passes_executed: state.passes,
            ping_pong_swaps: state.swaps,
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
                    // M2 Task 8: no Background blur chain (AM-28 deferred).
                    LayerKind::Background => {}
                    LayerKind::PersonCutout => {
                        self.encode_cutout(encoder, config, layer, pos, &mut current, state);
                    }
                    LayerKind::Filter => {
                        self.encode_filter(encoder, config, layer, pos, &mut current, state);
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
            if overlay.asset as usize >= self.overlay_assets.len() {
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
        let uv = compute_aspect_uv_scale_offset(
            size.width,
            size.height,
            pw,
            ph,
            config.aspect_mode,
            config.mirror_output,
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
            state.query_idx += 2;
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
            state.query_idx += 2;
        }
        *current = dst;
        state.swaps += 1;
    }

    /// Built-in pixel-local `Filter` (AM-28): grade params parsed from
    /// `layer.params`, mask-derived scope weight, opposite target + swap.
    fn encode_filter(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        config: &PipelineConfig,
        layer: &LayerInstance,
        pos: usize,
        current: &mut usize,
        state: &mut FrameState,
    ) {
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
        let dst = 1 - *current;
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
            state.query_idx += 2;
        }
        *current = dst;
        state.swaps += 1;
    }

    /// `Interactive` plugin layer (AM-32 skip, AM-27 overrun rejection):
    /// writes the validated uniform into the plugin's ring slot, then its own
    /// fullscreen-triangle pass on the opposite target + swap.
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
        let plugin = match self
            .plugins
            .iter()
            .find(|entry| entry.plugin_id == layer.plugin_id)
        {
            Some(plugin) => plugin,
            // Unregistered plugin: skip (quarantine is Task 9).
            None => return,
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
        pass.set_bind_group(
            0,
            &plugin.bind_group,
            &[pos as u32 * MAX_UNIFORM_BYTES as u32],
        );
        pass.draw(0..3, 0..1);
        drop(pass);
        state.passes += 1;
        if has_timestamps {
            state.query_idx += 2;
        }
        *current = dst;
        state.swaps += 1;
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
        pass.set_bind_group(0, &self.overlay_assets[run.slot as usize].bind_group, &[]);
        pass.set_vertex_buffer(0, buf.slice(0..run.count as u64 * OVERLAY_INSTANCE_STRIDE));
        pass.draw(0..OVERLAY_VERTICES_PER_QUAD, 0..run.count as u32);
        drop(pass);
        state.passes += 1;
        if has_timestamps {
            state.query_idx += 2;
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
    /// `QUERY_RESOLVE | COPY_SRC` staging buffer. The copy into a `MAP_READ`
    /// ring and the strict `PollType::Poll` readback belong to Task 9's
    /// single-submitter render loop.
    fn resolve_timestamps(&self, encoder: &mut wgpu::CommandEncoder, state: &FrameState) {
        let ts = match self.timestamps.as_ref() {
            Some(ts) if state.query_idx > 0 => ts,
            _ => return,
        };
        encoder.resolve_query_set(&ts.query_set, 0..state.query_idx, &ts.staging, 0);
    }
}
