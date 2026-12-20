//! `PipelineSession` (M5 plan Task 7): the live [`crate::app::port::PipelinePort`]
//! implementation driving `greencam-gpu` (render ticks), `greencam-io`
//! capture/output backends, and the status mailbox, per M5 spec §6.5.
//!
//! # Threading model (spec §6.5)
//!
//! * **Capture Thread** — owns the [`greencam_core::Capture`] and feeds captured
//!   frames into the Render-owned [`CaptureIngestWriter`] (latest-frame-wins,
//!   never blocks). [`PipelinePort::reconfigure_capture`] rebuilds ingest on the
//!   UI thread and hands the fresh writer to this thread over a channel; every
//!   arriving frame fires the injected wake closure (`EventLoopProxy` in
//!   windowed mode, no-op headless). Shutdown is an explicit command plus a join
//!   on drop: the OS-blind host facade does not expose the Linux-only
//!   `CancelHandle`, and `Capture::poll` never blocks by contract, so the
//!   `recv_timeout` loop observes shutdown within one poll interval.
//! * **UI/Render thread (main, single GPU submitter, AM-29)** —
//!   [`PipelinePort::tick_render`] runs `PluginHost::prepare_frame` into
//!   **stack-local** `[PreparedLayer; 32]` / `[LayerFrameInput<'_>; 32]` arrays
//!   (never stored as struct fields), resolves overlay assets strictly through
//!   the pre-built cache, and calls `RenderEngine::render_frame` once.
//! * **Output Thread** — handles [`OutputCmd`]::{Start, Stop, Retry} off the UI
//!   thread: builds a fresh `create_output_sink` + `OutputRouter` on Start/Retry,
//!   drains the readback ring into it, and publishes [`StatusSnapshot`] sink
//!   state over a channel (no mutex).
//!
//! # Preview-only readback skip (spec §6.5)
//!
//! While no output sink has been started, the engine **never** attaches the
//! `OutputReadbackRing`: Preview-only mode pays zero WGSL pack passes and zero
//! PCIe readback. Attach happens on the `OutputCmd::Start` transition — the
//! Output Thread requests it over a channel and the UI thread applies it at the
//! next `tick_render` boundary (the engine is UI-thread owned). `OutputCmd::Stop`
//! tears the session down to Preview-only: the Output Thread drops the sink and
//! router, stops draining, and requests an engine detach at the next tick
//! boundary — `RenderEngine::detach_output()` clears the ring, so Preview-only
//! mode literally pays zero GPU pack + PCIe readback cost.
//!
//! `RenderEngine::detach_output()` clears the ring, reader, and output config
//! (greencam-gpu `recovery.rs`), so a later `OutputCmd::Start` re-attach
//! rebuilds from the current preset; a device-loss rebuild re-attaches on the
//! next explicit Start. Stale reader handles consume gracefully (`None`).
//!
//! # Status mailbox
//!
//! The Output Thread publishes sink-state-only snapshots; asset warnings are
//! produced on the UI thread. [`PipelinePort::poll_status`] merges the latest of
//! both and **drains** pending warnings (inline, one-shot UI reporting).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use greencam_core::{
    Capture, CaptureReq, FrameContext, FrameLayout, HostError, LayerKind, ParamValue,
    PipelineConfig, SinkState, YuvColorSpace,
};
use greencam_gpu::compositor::{CompositorError, LayerFrameInput, OverlayInstanceInput};
use greencam_gpu::limits::GpuLimits;
use greencam_gpu::output::{OutputReadbackReader, RingConfig};
use greencam_gpu::recovery::RenderEngine;
use greencam_gpu::texture::{select_gif_slice, AssetSource, TextureManager};
use greencam_gpu::{
    CaptureIngestWriter, FilterPluginShaderDesc, GpuContext, GpuInitError, IngestError,
    IngestPipeline,
};
use greencam_io::preview::OutputRouter;
use greencam_io::{create_output_sink, open_capture};
use greencam_plugin::host::{PluginHost, PluginRegistry, PreparedLayer};
use greencam_plugin::uniform::{eval_overlay_layer, OverlayAssetRef, OverlayEval};

use crate::app::port::{
    LayerAssetWarning, OutputCmd, PipelinePort, RenderError, RenderTickOutcome, StatusSnapshot,
};

/// Stack-local layer stack capacity — [`GpuLimits::max_layers`] (spec §6.5).
const MAX_LAYERS: usize = 32;

/// Poll interval for both worker threads' command `recv_timeout` loops: short
/// enough to observe shutdown/commands within milliseconds, long enough to keep
/// idle CPU cost negligible.
const THREAD_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Construction failure for [`PipelineSession::new`] /
/// [`PipelineSession::new_headless_mock`] (spec §6.6 startup ladder).
#[derive(Debug)]
pub enum SessionError {
    /// `greencam_io::open_capture` failed (permission, busy device, …).
    Capture(HostError),
    /// Headless `wgpu` context creation failed.
    Gpu(GpuInitError),
    /// Ingest pipeline allocation failed.
    Ingest(IngestError),
    /// Compositor/engine allocation failed.
    Compositor(CompositorError),
    /// A worker thread could not be spawned.
    Spawn(std::io::Error),
    /// The named plugin is not loaded or ships no usable shader.
    Plugin(String),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SessionError {}

/// UI thread → Capture Thread control messages.
enum CaptureThreadCmd {
    /// Hand off the fresh writer after [`PipelinePort::reconfigure_capture`].
    NewWriter(CaptureIngestWriter),
    /// Session drop: exit and join.
    Shutdown,
}

/// UI thread → Output Thread control messages.
enum OutputThreadCmd {
    /// A frozen [`OutputCmd`] from the UI.
    Cmd(OutputCmd),
    /// Session drop: exit and join.
    Shutdown,
}

/// Output Thread → UI thread render-plane control (the engine is UI-thread
/// owned; applied at the next `tick_render` boundary).
enum OutputCtl {
    /// Attach the readback ring for this config (`OutputCmd::Start`).
    Attach(RingConfig),
    /// Detach the readback ring (`OutputCmd::Stop`) — Preview-only skip.
    Detach,
}

/// One decoded + registered overlay asset, cached OFF the hot path (spec §6.5).
struct CachedAsset {
    /// Compositor overlay slot from [`RenderEngine::register_overlay_asset`].
    slot: u32,
    /// Clamped per-slice GIF delays (empty for still assets).
    delays_ms: Vec<u32>,
    /// `true` for multi-layer GIFs; drives [`select_gif_slice`] animation.
    animated: bool,
}

/// A requested-but-not-yet-registered asset, keyed by its texture slot index.
#[derive(Clone)]
enum PendingKind {
    /// The manifest's bundled asset for this layer instance.
    Bundled { instance_id: u64 },
    /// A user-picked custom file for this layer instance.
    Custom { instance_id: u64 },
}

/// The live [`PipelinePort`]: Capture Thread, Output Thread, UI-thread render
/// ticks, the off-hot-path overlay asset cache, and the Preview-only readback
/// skip (M5 spec §6.5).
pub struct PipelineSession {
    // --- UI-thread-owned render plane (single GPU submitter, AM-29) ---
    engine: RenderEngine,
    host: PluginHost,
    registry: PluginRegistry,
    /// Latest published config snapshot (AM-6). `tick_render` reads it by ref.
    config: Arc<PipelineConfig>,
    /// Negotiated capture dimensions — `CompositorFrame` carries no size, so the
    /// outcome's `width`/`height` come from here (TDR rebuild preserves them).
    capture_dims: (u32, u32),

    // --- Capture Thread ---
    capture_cmd_tx: Sender<CaptureThreadCmd>,
    capture_thread: Option<JoinHandle<()>>,
    /// Set `false` when the Capture Thread exits (test observability).
    capture_alive: Arc<AtomicBool>,

    // --- Output Thread ---
    output_cmd_tx: Sender<OutputThreadCmd>,
    output_thread: Option<JoinHandle<()>>,
    /// Set `false` when the Output Thread exits (test observability).
    output_alive: Arc<AtomicBool>,
    /// `true` between a successful `OutputCmd::Start` and `Stop` (test
    /// observability for the attach/detach transition).
    output_active: Arc<AtomicBool>,

    // --- Render <-> Output Thread channels (no mutex, spec §6.5) ---
    /// Output Thread → UI thread: ring attach/detach requests at the
    /// `OutputCmd::{Start,Stop}` transitions.
    output_ctl_rx: Receiver<OutputCtl>,
    /// UI thread → Output Thread: the fresh reader after each attach.
    reader_tx: Sender<OutputReadbackReader>,

    // --- Status mailbox (no mutex) ---
    status_rx: Receiver<StatusSnapshot>,
    /// Latest sink state reported by the Output Thread.
    sink_state: SinkState,
    /// Inline asset warnings awaiting the next `poll_status` (drained on poll).
    pending_warnings: Vec<LayerAssetWarning>,
    /// Warning dedup keys: `(instance_id, path)` — one warning per file.
    warned: BTreeSet<(u64, String)>,

    // --- Off-hot-path overlay asset cache (spec §6.5) ---
    /// `instance_id` → registered BUNDLED asset slot.
    bundled_slot: BTreeMap<u64, CachedAsset>,
    /// `instance_id` → registered CUSTOM-file asset slot.
    custom_slot: BTreeMap<u64, CachedAsset>,
    /// Requested assets awaiting async decode (texture slot index + kind).
    pending_assets: Vec<(u32, PendingKind)>,

    // --- Frame timing (non-allocating `FrameContext` source) ---
    session_start: Instant,
    last_tick: Instant,
}

impl PipelineSession {
    /// Headless E2E constructor (plan Task 7): mock capture via
    /// [`greencam_io::open_capture`] with [`greencam_io::MOCK_DEVICE_ID`], a
    /// headless wgpu context, and a no-op wake closure. Plugin discovery runs
    /// over `plugin_dirs` (pass the repo `plugins/` dir in tests).
    pub fn new_headless_mock(plugin_dirs: &[&Path], req: CaptureReq) -> Result<Self, SessionError> {
        Self::new(plugin_dirs, req, None)
    }

    /// Full constructor (spec §6.6): opens the capture, builds the headless GPU
    /// plane, discovers plugins, and spawns both worker threads. `wake` is the
    /// injected frame-arrival closure — `EventLoopProxy::send_event` in windowed
    /// mode, `None` headless.
    pub fn new(
        plugin_dirs: &[&Path],
        req: CaptureReq,
        wake: Option<Box<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, SessionError> {
        let (capture, layout) = open_capture(req).map_err(SessionError::Capture)?;
        let ctx = GpuContext::new_headless().map_err(SessionError::Gpu)?;
        let ingest = IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len())
            .map_err(SessionError::Ingest)?;
        let limits = GpuLimits::default();
        let textures = TextureManager::new(ctx.device(), ctx.queue(), limits);
        let mut engine =
            RenderEngine::new(ctx, ingest, textures).map_err(SessionError::Compositor)?;
        let registry = PluginRegistry::discover_from_dirs(plugin_dirs);
        let host = PluginHost::new(limits.max_layers);
        let capture_dims = (layout.width, layout.height);

        let (capture_cmd_tx, capture_cmd_rx) = mpsc::channel();
        let (output_cmd_tx, output_cmd_rx) = mpsc::channel();
        let (output_ctl_tx, output_ctl_rx) = mpsc::channel();
        let (reader_tx, reader_rx) = mpsc::channel();
        let (status_tx, status_rx) = mpsc::channel();

        let writer = engine.ingest_mut().writer();
        let capture_alive = Arc::new(AtomicBool::new(true));
        let capture_thread = spawn_capture(
            capture_cmd_rx,
            writer,
            capture,
            wake,
            Arc::clone(&capture_alive),
        )?;
        let output_alive = Arc::new(AtomicBool::new(true));
        let output_active = Arc::new(AtomicBool::new(false));
        let output_thread = spawn_output(
            output_cmd_rx,
            output_ctl_tx,
            reader_rx,
            status_tx.clone(),
            Arc::clone(&output_alive),
            Arc::clone(&output_active),
        )?;

        Ok(Self {
            engine,
            host,
            registry,
            config: Arc::new(PipelineConfig::default()),
            capture_dims,
            capture_cmd_tx,
            capture_thread: Some(capture_thread),
            capture_alive,
            output_cmd_tx,
            output_thread: Some(output_thread),
            output_alive,
            output_active,
            output_ctl_rx,
            reader_tx,
            status_rx,
            sink_state: SinkState::Ready,
            pending_warnings: Vec::new(),
            warned: BTreeSet::new(),
            bundled_slot: BTreeMap::new(),
            custom_slot: BTreeMap::new(),
            pending_assets: Vec::new(),
            session_start: Instant::now(),
            last_tick: Instant::now(),
        })
    }
}

/// Spawns the Capture Thread: polls `capture` into the writer's cached-RAM
/// scratch, fires `wake` on every arriving frame, and swaps in fresh writers on
/// `reconfigure_capture`.
fn spawn_capture(
    cmd_rx: Receiver<CaptureThreadCmd>,
    mut writer: CaptureIngestWriter,
    mut capture: Box<dyn Capture>,
    wake: Option<Box<dyn Fn() + Send + Sync>>,
    alive: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, SessionError> {
    thread::Builder::new()
        .name("greencam-capture".to_owned())
        .spawn(move || {
            loop {
                // `Ok(None)`: no writable slot or no frame ready —
                // latest-frame-wins. `Err`: stale writer mid-rebuild or a
                // transient capture error; keep polling — shutdown is still
                // observed within one interval.
                if let Ok(Some(_)) = writer.fill_from_capture(&mut *capture) {
                    if let Some(wake) = &wake {
                        wake();
                    }
                }
                match cmd_rx.recv_timeout(THREAD_POLL_INTERVAL) {
                    Ok(CaptureThreadCmd::NewWriter(next)) => writer = next,
                    Ok(CaptureThreadCmd::Shutdown) => break,
                    // Timeout (or sender gone — Shutdown always precedes any
                    // sender drop, so breaking here is unreachable in practice).
                    Err(_) => {}
                }
            }
            alive.store(false, Ordering::Relaxed);
        })
        .map_err(SessionError::Spawn)
}

/// Spawns the Output Thread: builds `create_output_sink` + `OutputRouter` on
/// Start/Retry, requests the readback ring attach from the UI thread, drains the
/// reader into the router, and publishes sink-state changes.
fn spawn_output(
    cmd_rx: Receiver<OutputThreadCmd>,
    ctl_tx: Sender<OutputCtl>,
    reader_rx: Receiver<OutputReadbackReader>,
    status_tx: Sender<StatusSnapshot>,
    alive: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, SessionError> {
    thread::Builder::new()
        .name("greencam-output".to_owned())
        .spawn(move || {
            let mut router: Option<OutputRouter> = None;
            let mut reader: Option<OutputReadbackReader> = None;
            let mut last_start: Option<(String, FrameLayout)> = None;
            let mut last_published: Option<SinkState> = None;

            loop {
                // Pick up fresh readers produced by UI-thread attaches.
                while let Ok(next) = reader_rx.try_recv() {
                    reader = Some(next);
                }

                match cmd_rx.recv_timeout(THREAD_POLL_INTERVAL) {
                    Ok(OutputThreadCmd::Cmd(OutputCmd::Start { sink_id, layout })) => {
                        match create_output_sink(&sink_id) {
                            Ok(sink) => {
                                let mut fresh = OutputRouter::with_primary(sink, sink_id.clone());
                                // AM-33: the sink starts first; the ring is sized
                                // from the negotiated layout it echoes back.
                                fresh.start(layout);
                                router = Some(fresh);
                                last_start = Some((sink_id, layout));
                                reader = None;
                                let _ = ctl_tx.send(OutputCtl::Attach(RingConfig::new(
                                    layout,
                                    YuvColorSpace::for_raw_yuv(layout.height),
                                )));
                                active.store(true, Ordering::Relaxed);
                            }
                            Err(err) => {
                                let state = SinkState::from(err);
                                publish_status(&status_tx, state.clone());
                                last_published = Some(state);
                            }
                        }
                    }
                    Ok(OutputThreadCmd::Cmd(OutputCmd::Stop)) => {
                        // Preview-only teardown: drop the sink/router and
                        // request the engine detach at the next tick boundary
                        // (spec §6.5 literal readback skip).
                        router = None;
                        reader = None;
                        last_start = None;
                        let _ = ctl_tx.send(OutputCtl::Detach);
                        active.store(false, Ordering::Relaxed);
                        publish_status(&status_tx, SinkState::Ready);
                        last_published = Some(SinkState::Ready);
                    }
                    Ok(OutputThreadCmd::Cmd(OutputCmd::Retry)) => {
                        // Rebuild a degraded sink after a backoff step (05 §5);
                        // the attached ring and its reader are unchanged.
                        if let Some((sink_id, layout)) = last_start.clone() {
                            match create_output_sink(&sink_id) {
                                Ok(sink) => {
                                    let mut fresh = OutputRouter::with_primary(sink, sink_id);
                                    fresh.start(layout);
                                    router = Some(fresh);
                                    active.store(true, Ordering::Relaxed);
                                }
                                Err(err) => publish_status(&status_tx, SinkState::from(err)),
                            }
                        }
                    }
                    Ok(OutputThreadCmd::Shutdown) => break,
                    Err(_) => {}
                }

                // Drain the readback ring into the router (Output Thread only).
                if let Some(reader_ref) = reader.as_mut() {
                    reader_ref.try_consume(|frame| {
                        if let Some(rt) = router.as_mut() {
                            let _ = rt.submit(*frame);
                        }
                    });
                }
                if let Some(rt) = router.as_ref() {
                    let current = router_state(rt);
                    if Some(current.clone()) != last_published {
                        last_published = Some(current.clone());
                        publish_status(&status_tx, current);
                    }
                }
            }
            active.store(false, Ordering::Relaxed);
            alive.store(false, Ordering::Relaxed);
        })
        .map_err(SessionError::Spawn)
}

impl PipelinePort for PipelineSession {
    fn publish_config(&mut self, cfg: Arc<PipelineConfig>) {
        self.config = Arc::clone(&cfg);
        // Off-hot-path asset requests (spec §6.5): bundled + custom files are
        // requested here; async decode + registration happens in `refresh_assets`.
        for layer in cfg.layers.iter().filter(|layer| layer.enabled) {
            if layer.kind != LayerKind::Overlay {
                continue;
            }
            let bundled_path = self
                .registry
                .get(&layer.plugin_id)
                .and_then(|plugin| {
                    let index = eval_overlay_layer(&plugin.manifest, layer)
                        .map_or(0, |eval| eval.asset_index);
                    plugin.asset_paths.get(index)
                })
                .cloned();
            self.request_bundled(layer.instance_id, bundled_path.as_deref());
            for (_, value) in &layer.params {
                if let ParamValue::File(Some(path)) = value {
                    self.request_custom(layer.instance_id, path);
                }
            }
        }
    }

    fn reconfigure_capture(&mut self, req: CaptureReq) {
        // RGBA worst case (4 B/px) bounds any YUYV/NV12 frame the device
        // negotiates; the mock path matches `layout.byte_len()` exactly.
        let max_frame_bytes = usize::try_from(req.width)
            .ok()
            .and_then(|width| {
                usize::try_from(req.height)
                    .ok()
                    .and_then(|height| width.checked_mul(height))
            })
            .and_then(|pixels| pixels.checked_mul(4));
        let Some(max_frame_bytes) = max_frame_bytes else {
            return;
        };
        // Rebuild failed: keep the previous ingest; the UI re-probe path
        // (05 §5) re-issues `reconfigure_capture`.
        if let Ok(writer) = self
            .engine
            .reconfigure_capture(req.width, req.height, max_frame_bytes)
        {
            self.capture_dims = (req.width, req.height);
            let _ = self
                .capture_cmd_tx
                .send(CaptureThreadCmd::NewWriter(writer));
        }
    }

    fn send_output_cmd(&mut self, cmd: OutputCmd) {
        let _ = self.output_cmd_tx.send(OutputThreadCmd::Cmd(cmd));
    }

    fn unquarantine_shader(&mut self, plugin_id: &str) {
        // Best-effort: an unknown or quarantine-free shader is a no-op (05 §4).
        let _ = self.engine.unquarantine_shader(plugin_id);
    }

    fn poll_status(&mut self) -> StatusSnapshot {
        while let Ok(update) = self.status_rx.try_recv() {
            self.sink_state = update.sink_state;
        }
        StatusSnapshot {
            sink_state: self.sink_state.clone(),
            // Inline warnings drain on poll (one-shot UI reporting).
            asset_warnings: std::mem::take(&mut self.pending_warnings),
        }
    }

    fn tick_render(&mut self) -> Result<RenderTickOutcome, RenderError> {
        // 1 — apply Output Thread attach/detach requests at the tick boundary
        // (the engine is UI-thread owned; single GPU submitter, AM-29).
        while let Ok(ctl) = self.output_ctl_rx.try_recv() {
            match ctl {
                OutputCtl::Attach(config) => {
                    if let Ok(reader) = self.engine.attach_output(&config) {
                        let _ = self.reader_tx.send(reader);
                    }
                }
                OutputCtl::Detach => self.engine.detach_output(),
            }
        }
        // 2 — promote decoded assets into the cache (off the steady-state path).
        self.refresh_assets();

        // 3 — prepare the layer stack into STACK-LOCAL arrays (spec §6.5:
        // never struct fields, zero heap on the frame loop).
        let mut prepared = [PreparedLayer::default(); MAX_LAYERS];
        let written = self.host.prepare_frame(
            &self.registry,
            &self.frame_context(),
            &self.config,
            &mut prepared,
        );
        debug_assert!(written <= MAX_LAYERS);

        let mut inputs = empty_inputs();
        let elapsed_ms =
            u64::try_from(self.session_start.elapsed().as_millis()).unwrap_or(u64::MAX);
        for (index, layer) in prepared.iter().enumerate().take(written) {
            let uniform_bytes = match layer.uniform_slot {
                Some(slot) => self.host.uniform_slice(slot, layer.uniform_len),
                None => &[],
            };
            let overlay = match layer.overlay {
                Some(eval) => self
                    .resolve_overlay(layer.instance_id, eval, elapsed_ms)
                    .map(|(slot, array_slice)| OverlayInstanceInput {
                        asset: slot,
                        array_slice,
                        rect: eval.rect,
                        uv_rect: eval.uv_rect,
                        opacity: eval.opacity,
                    }),
                None => None,
            };
            let active = match layer.overlay {
                // An overlay whose asset is not decoded yet skips its GPU pass
                // (AM-32) instead of trapping the layer.
                Some(_) => layer.active && overlay.is_some(),
                None => layer.active,
            };
            inputs[index] = LayerFrameInput {
                instance_id: layer.instance_id,
                active,
                uniform_bytes,
                overlay,
            };
        }

        // 4 — one encoder, one submit (AM-29); generations sampled BEFORE the
        // frame borrow so the outcome stays fully owned (zero borrow lock).
        let device_generation = self.engine.ctx().generation();
        let target_generation = self.engine.target_generation();
        let frame = self
            .engine
            .render_frame(&self.config, &inputs[..written])
            .map_err(|err| {
                // The frozen port carries ONE error variant: engine Ingest/Asset
                // failures surface as DeviceLost diagnostics too (residual risk —
                // AppRuntime's TDR path rebuilds and recovers either way).
                RenderError::DeviceLost(err.to_string())
            })?;
        let outcome = RenderTickOutcome {
            preview_slot: frame.preview_slot as u32,
            width: self.capture_dims.0,
            height: self.capture_dims.1,
            passthrough: frame.passthrough,
            render_passes_executed: frame.render_passes_executed,
            ping_pong_swaps: frame.ping_pong_swaps,
            device_generation,
            target_generation,
        };
        self.last_tick = Instant::now();
        Ok(outcome)
    }
}

impl PipelineSession {
    /// Read-only engine access for the surface presenter (Task 8a): preview
    /// views, timing rings, and counters.
    #[must_use]
    pub fn engine(&self) -> &RenderEngine {
        &self.engine
    }

    /// Mutable engine access (Task 8a TDR wiring).
    pub fn engine_mut(&mut self) -> &mut RenderEngine {
        &mut self.engine
    }

    /// `true` while an `OutputReadbackRing` is attached (spec §6.5 Preview-only
    /// skip: `false` before the first `OutputCmd::Start` and again after
    /// `Stop` detaches it).
    #[must_use]
    pub fn has_output_ring(&self) -> bool {
        self.engine.output_reader().is_some()
    }

    /// `true` while both worker threads are alive (diagnostics / test gate).
    #[must_use]
    pub fn workers_alive(&self) -> bool {
        self.capture_alive.load(Ordering::Relaxed) && self.output_alive.load(Ordering::Relaxed)
    }

    /// `true` between a successful `OutputCmd::Start` and `Stop` — the Output
    /// Thread's attach/detach transition state (test observability).
    #[must_use]
    pub fn output_active(&self) -> bool {
        self.output_active.load(Ordering::Relaxed)
    }

    /// Number of decoded + registered overlay assets (bundled + custom) — lets
    /// tests wait for the async decode without poking engine internals.
    #[must_use]
    pub fn overlay_cache_len(&self) -> usize {
        self.bundled_slot.len() + self.custom_slot.len()
    }

    /// Registers a loaded plugin's lint-passed WGSL as a Tier-1 filter shader
    /// (spec §5.6B). The source comes from the registry's loaded plugin — never
    /// a retyped copy (m4 QA pattern).
    pub fn register_filter_shader(&mut self, plugin_id: &str) -> Result<(), SessionError> {
        let plugin = self
            .registry
            .get(plugin_id)
            .ok_or_else(|| SessionError::Plugin(format!("{plugin_id} is not loaded")))?;
        let entry = plugin
            .manifest
            .shaders
            .first()
            .ok_or_else(|| SessionError::Plugin(format!("{plugin_id} declares no shader")))?;
        let source = plugin
            .shaders
            .first()
            .ok_or_else(|| SessionError::Plugin(format!("{plugin_id} has no lint-passed WGSL")))?;
        self.engine
            .register_filter_plugin_shader(FilterPluginShaderDesc {
                plugin_id: &plugin.manifest.id,
                wgsl: source.source(),
                vertex_entry: &entry.vertex_entry,
                fragment_entry: &entry.entry,
            })
            .map_err(SessionError::Compositor)
    }

    /// Requests the bundled manifest asset for one overlay layer instance.
    fn request_bundled(&mut self, instance_id: u64, path: Option<&Path>) {
        if self.bundled_slot.contains_key(&instance_id) || self.has_pending(instance_id, false) {
            return;
        }
        let Some(source) = path.and_then(asset_source_for) else {
            return;
        };
        let handle = self
            .engine
            .textures_mut()
            .request_asset(instance_hint(instance_id), source);
        self.pending_assets
            .push((handle.index, PendingKind::Bundled { instance_id }));
    }

    /// Validates + requests a user-picked custom file (spec §6.5). Missing or
    /// unsupported files warn inline and fall back to the bundled asset.
    fn request_custom(&mut self, instance_id: u64, path: &Path) {
        if self.custom_slot.contains_key(&instance_id) || self.has_pending(instance_id, true) {
            return;
        }
        let invalid = if !path.is_file() {
            Some("file not found")
        } else {
            match asset_source_for(path) {
                Some(_) => None,
                None => Some("unsupported extension"),
            }
        };
        if let Some(reason) = invalid {
            self.warn_asset(instance_id, path, reason);
            return;
        }
        let source = asset_source_for(path).expect("validated above");
        let handle = self
            .engine
            .textures_mut()
            .request_asset(instance_hint(instance_id), source);
        self.pending_assets
            .push((handle.index, PendingKind::Custom { instance_id }));
    }

    /// Queues one deduplicated inline warning (spec §6.5).
    fn warn_asset(&mut self, instance_id: u64, path: &Path, reason: &str) {
        let key = (instance_id, path.to_string_lossy().into_owned());
        if !self.warned.insert(key) {
            return; // one inline warning per (instance, file)
        }
        self.pending_warnings.push(LayerAssetWarning {
            instance_id,
            detail: format!(
                "custom sticker {reason}: {}; falling back to the bundled asset",
                path.display()
            ),
        });
    }

    fn has_pending(&self, instance_id: u64, custom: bool) -> bool {
        self.pending_assets.iter().any(|(_, kind)| match kind {
            PendingKind::Bundled { instance_id: id } => *id == instance_id && !custom,
            PendingKind::Custom { instance_id: id } => *id == instance_id && custom,
        })
    }

    /// Promotes assets whose async decode finished into the cache (zero disk I/O
    /// and zero allocations on the steady-state hot path).
    fn refresh_assets(&mut self) {
        if self.pending_assets.is_empty() {
            return;
        }
        if self.engine.textures_mut().poll_decoded().is_err() {
            // Budget/decode failure: assets stay inactive; drop the pending set
            // so the next `publish_config` re-requests (spec §6.5 warn path).
            self.pending_assets.clear();
            return;
        }
        let mut ready: Vec<(u32, PendingKind)> = Vec::new();
        self.pending_assets.retain(|entry| {
            if self.engine.textures().current_handle(entry.0).is_some() {
                ready.push((entry.0, entry.1.clone()));
                false
            } else {
                true
            }
        });
        for (index, kind) in ready {
            let Some(handle) = self.engine.textures().current_handle(index) else {
                continue;
            };
            let Some(slot) = self.engine.register_overlay_asset(&handle) else {
                continue;
            };
            let (delays_ms, animated) = self
                .engine
                .textures()
                .resolve(&handle)
                .map(|view| (view.delays_ms.to_vec(), view.layers > 1))
                .unwrap_or_default();
            let asset = CachedAsset {
                slot,
                delays_ms,
                animated,
            };
            match kind {
                PendingKind::Bundled { instance_id } => {
                    self.bundled_slot.insert(instance_id, asset);
                }
                PendingKind::Custom { instance_id } => {
                    self.custom_slot.insert(instance_id, asset);
                }
            }
        }
    }

    /// Resolves one overlay layer's registered slot + GIF slice off the cache.
    /// Custom files fall back to the bundled asset while unavailable (spec §6.5).
    fn resolve_overlay(
        &self,
        instance_id: u64,
        eval: OverlayEval,
        elapsed_ms: u64,
    ) -> Option<(u32, u32)> {
        let asset = match eval.asset_source {
            OverlayAssetRef::Bundled(_) => self.bundled_slot.get(&instance_id),
            OverlayAssetRef::CustomFileParam(_) => self
                .custom_slot
                .get(&instance_id)
                .or_else(|| self.bundled_slot.get(&instance_id)),
        }?;
        let array_slice = if asset.animated && !asset.delays_ms.is_empty() {
            select_gif_slice(elapsed_ms, &asset.delays_ms)
        } else {
            0
        };
        Some((asset.slot, array_slice))
    }

    fn frame_context(&self) -> FrameContext {
        let elapsed = self.session_start.elapsed();
        FrameContext {
            dt_sec: self.last_tick.elapsed().as_secs_f32(),
            time_sec: elapsed.as_secs_f32(),
            pts_ns: u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX),
            width: self.capture_dims.0,
            height: self.capture_dims.1,
        }
    }
}

impl Drop for PipelineSession {
    fn drop(&mut self) {
        // Both workers poll their command channel within THREAD_POLL_INTERVAL,
        // so shutdown + join are bounded (acceptance: clean join on drop).
        let _ = self.output_cmd_tx.send(OutputThreadCmd::Shutdown);
        let _ = self.capture_cmd_tx.send(CaptureThreadCmd::Shutdown);
        if let Some(handle) = self.capture_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.output_thread.take() {
            let _ = handle.join();
        }
    }
}

fn instance_hint(instance_id: u64) -> u32 {
    u32::try_from(instance_id).unwrap_or(0)
}

fn asset_source_for(path: &Path) -> Option<AssetSource> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some(AssetSource::PngFile(path.to_path_buf())),
        "jpg" | "jpeg" => Some(AssetSource::JpegFile(path.to_path_buf())),
        "gif" => Some(AssetSource::GifFile(path.to_path_buf())),
        _ => None,
    }
}

fn empty_inputs<'a>() -> [LayerFrameInput<'a>; MAX_LAYERS] {
    [LayerFrameInput {
        instance_id: 0,
        active: false,
        uniform_bytes: &[],
        overlay: None,
    }; MAX_LAYERS]
}

fn router_state(router: &OutputRouter) -> SinkState {
    router
        .degraded_state()
        .cloned()
        .or_else(|| router.primary_state())
        .unwrap_or(SinkState::Ready)
}

fn publish_status(status_tx: &Sender<StatusSnapshot>, sink_state: SinkState) {
    // Asset warnings are UI-thread-owned; the mailbox carries sink state only.
    let _ = status_tx.send(StatusSnapshot {
        sink_state,
        asset_warnings: Vec::new(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use greencam_core::FrameFormat;
    use greencam_io::MOCK_DEVICE_ID;
    use std::path::PathBuf;

    /// Repo `plugins/` dir (first-party tint-color + image-sticker fixtures).
    fn plugins_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
    }

    fn mock_req(width: u32, height: u32, fps: u32) -> CaptureReq {
        CaptureReq {
            device_id: Some(MOCK_DEVICE_ID.to_owned()),
            width,
            height,
            fps,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
        }
    }

    fn mock_session() -> PipelineSession {
        let dir = plugins_dir();
        let mut session =
            PipelineSession::new_headless_mock(&[dir.as_path()], mock_req(160, 120, 60))
                .expect("headless mock session builds");
        session
            .register_filter_shader("tint-color")
            .expect("tint-color shader registers");
        session
    }

    fn registry() -> PluginRegistry {
        let dir = plugins_dir();
        PluginRegistry::discover_from_dirs(&[dir.as_path()])
    }

    /// tint-color filter (instance 1) + image-sticker overlay (instance 2),
    /// manifest defaults, optionally with a picked custom file.
    fn layered_config(custom_file: Option<PathBuf>) -> Arc<PipelineConfig> {
        let registry = registry();
        let mut tint = registry
            .instantiate_layer("tint-color", 1)
            .expect("tint-color layer");
        let mut sticker = registry
            .instantiate_layer("image-sticker", 2)
            .expect("image-sticker layer");
        tint.enabled = true;
        sticker.enabled = true;
        if let Some(path) = custom_file {
            for (_, value) in sticker.params.iter_mut() {
                if matches!(value, ParamValue::File(_)) {
                    *value = ParamValue::File(Some(path.clone()));
                }
            }
        }
        Arc::new(PipelineConfig {
            layers: vec![tint, sticker],
            ..PipelineConfig::default()
        })
    }

    fn output_layout() -> FrameLayout {
        FrameLayout {
            width: 160,
            height: 120,
            stride_bytes: 320,
            format: FrameFormat::Yuyv,
        }
    }

    fn start_output(session: &mut PipelineSession) {
        session.send_output_cmd(OutputCmd::Start {
            sink_id: "preview".to_owned(),
            layout: output_layout(),
        });
    }

    fn tick_n(session: &mut PipelineSession, count: usize) {
        for _ in 0..count {
            session.tick_render().expect("tick_render");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Ticks until the bundled sticker asset decodes + registers (async worker).
    fn wait_overlay_ready(session: &mut PipelineSession) {
        for _ in 0..400 {
            session.tick_render().expect("tick_render");
            if session.overlay_cache_len() >= 1 {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("bundled sticker asset never became Ready");
    }

    #[test]
    fn preview_only_attaches_zero_readback_ring() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));
        tick_n(&mut session, 5);

        // Spec §6.5: no sink started → the engine never attaches the ring.
        assert!(!session.has_output_ring());
        assert!(!session.output_active());
        assert!(session.engine().counters().frames_rendered >= 5);
    }

    #[test]
    fn output_cmd_start_and_stop_drive_the_attach_transition() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));
        tick_n(&mut session, 3);
        assert!(!session.has_output_ring());

        start_output(&mut session);
        tick_n(&mut session, 8);
        // Start attaches the ring at the next tick boundary and drains it.
        assert!(session.has_output_ring());
        assert!(session.output_active());
        assert_eq!(session.poll_status().sink_state, SinkState::Ready);

        session.send_output_cmd(OutputCmd::Stop);
        std::thread::sleep(Duration::from_millis(20));
        tick_n(&mut session, 3);
        // Stop detaches the readback ring at the next tick boundary, so
        // Preview-only mode literally pays zero pack + readback cost.
        assert!(!session.output_active());
        assert!(!session.has_output_ring());
        assert_eq!(session.poll_status().sink_state, SinkState::Ready);
    }

    #[test]
    fn reconfigure_and_layer_reorder_reuse_cached_pipelines() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));
        wait_overlay_ready(&mut session);
        tick_n(&mut session, 5);

        let misses_before = session.engine().counters().pipeline_cache_misses;

        session.reconfigure_capture(mock_req(160, 120, 60));
        tick_n(&mut session, 5);

        // Structural reorder (sticker first): `sync_pipelines` re-runs, but the
        // per-layer pipeline cache must hit — zero new misses (acceptance gate).
        let registry = registry();
        let mut tint = registry
            .instantiate_layer("tint-color", 1)
            .expect("tint layer");
        let mut sticker = registry
            .instantiate_layer("image-sticker", 2)
            .expect("sticker layer");
        tint.enabled = true;
        sticker.enabled = true;
        session.publish_config(Arc::new(PipelineConfig {
            layers: vec![sticker, tint],
            ..PipelineConfig::default()
        }));
        tick_n(&mut session, 8);

        assert_eq!(
            session.engine().counters().pipeline_cache_misses,
            misses_before,
            "reconfigure + layer reorder must reuse cached pipelines"
        );
    }

    #[test]
    fn capture_and_output_threads_join_cleanly_on_drop() {
        let mut session = mock_session();
        let capture_alive = Arc::clone(&session.capture_alive);
        let output_alive = Arc::clone(&session.output_alive);
        session.publish_config(layered_config(None));
        tick_n(&mut session, 3);

        // Drop must signal + join both workers within milliseconds.
        drop(session);
        assert!(!capture_alive.load(Ordering::Relaxed));
        assert!(!output_alive.load(Ordering::Relaxed));
    }

    #[test]
    fn missing_custom_file_warns_and_falls_back_to_bundled() {
        let mut session = mock_session();
        let missing = std::env::temp_dir().join("greencam-t7-missing-sticker.png");
        let _ = std::fs::remove_file(&missing);

        session.publish_config(layered_config(Some(missing.clone())));
        tick_n(&mut session, 2);

        let status = session.poll_status();
        assert_eq!(status.asset_warnings.len(), 1);
        assert_eq!(status.asset_warnings[0].instance_id, 2);
        assert!(status.asset_warnings[0].detail.contains("falling back"));

        // The layer stays renderable: the bundled badge decodes and the ticks
        // keep succeeding through the fallback (AM-32, never traps).
        wait_overlay_ready(&mut session);
        tick_n(&mut session, 3);
        assert!(session.engine().counters().frames_rendered >= 5);
    }

    #[test]
    fn headless_mock_runs_sixty_frames_preview_then_output() {
        let mut session = mock_session();

        // Preview-only: zero readback ring before any Start (acceptance gate).
        assert!(!session.has_output_ring());
        session.publish_config(layered_config(None));

        // AM-33: the sink starts first; the ring is sized from its layout.
        start_output(&mut session);

        let mut last: Option<RenderTickOutcome> = None;
        for _ in 0..60 {
            last = Some(session.tick_render().expect("tick_render"));
            std::thread::sleep(Duration::from_millis(2));
        }
        let outcome = last.expect("60 ticks ran");

        assert!(!outcome.passthrough, "tint + sticker layers must composite");
        assert_ne!(
            outcome.preview_slot, 0,
            "composited frames land on a target"
        );
        assert!(outcome.render_passes_executed >= 1);
        assert!(session.engine().counters().frames_rendered >= 60);
        assert!(session.has_output_ring());
        assert_eq!(session.poll_status().sink_state, SinkState::Ready);
        // Drop joins both threads cleanly (covered by the join test above).
    }
}
