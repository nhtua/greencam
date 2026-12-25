//! Diagnostics aggregation (M5 plan Task 5, `OPEN-UI-10`; spec §6.2 & §6.7,
//! ui-ux §4.6): a 300-frame rolling window per [`StageId`] + `TotalActive`,
//! separated `UiCpuDelta` + `UnattributedGpu` windows, folded at ≤ 4 Hz,
//! Raw-YUV (11.5 ms) vs MJPG (22.0 ms) gate evaluation, GPU-timestamp vs
//! pass-weighted CPU-fallback (`~X.X ms`) cost badges, heaviest-layer lookup
//! for the clickable `"Over"` pill, and the 30-frame A/B `Measure Δ` tracker.
//!
//! **Zero allocation in the per-frame path** ([`DiagnosticsAggregator::record_frame`]):
//! every window is a pre-sized fixed ring, layer slots are a fixed
//! `[LayerSlot; MAX_TRACKED_LAYERS]` array scanned linearly (same clean-overflow
//! policy as `greencam_core::StageTimingRing`), and folding (≤ 4 Hz) stays
//! heap-free too — summaries sort a stack scratch buffer.
//!
//! Task 3b's `greencam-gpu` `TimingSource`/`FrameGpuTimings` types land
//! separately; this module keeps a local [`TimingSourceKind`] mirror plus
//! [`LayerCostSample`] inputs so it compiles and unit-tests independently, and
//! the Task 6/7 adapters map GPU readback samples into it.

use std::fmt;
use std::time::{Duration, Instant};

use greencam_core::budget::{SYSTEM_GATE_MJPG_30HZ_P95_NS, SYSTEM_GATE_RAW_YUV_P95_NS};
use greencam_core::{StageId, StageSummary};

/// Rolling-window frame count for every diagnostics histogram (`OPEN-UI-10`).
pub const ROLLING_WINDOW_FRAMES: usize = 300;

/// Minimum spacing between folds: telemetry refreshes at ≤ 4 Hz (spec §6.3).
pub const FOLD_INTERVAL: Duration = Duration::from_millis(250);

/// Cap on concurrently tracked layer instances — matches the pre-allocated
/// `[LayerTimingSample; 32]` GPU readback buffer (spec §6.2).
pub const MAX_TRACKED_LAYERS: usize = 32;

/// A/B frames per phase for the per-layer `Measure Δ` helper (ui-ux §4.3).
pub const MEASURE_DELTA_FRAMES: u32 = 30;

/// p95 at or above this percent of the budget renders `▲ Near budget`
/// (ui-ux §4.6 example: 19.8 of 22.0 ms = 90%).
pub const NEAR_BUDGET_PERCENT: u64 = 90;

/// One layer's per-frame cost sample handed to [`DiagnosticsAggregator`].
///
/// Mirrors the Task 3b `greencam-gpu` `LayerTimingSample` shape; in
/// [`TimingSourceKind::CpuWallClockFallback`] mode `gpu_ns` is ignored and
/// only `passes` (the pass-weight) is used.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayerCostSample {
    pub instance_id: u64,
    /// GPU pass duration for this layer this frame (ns).
    pub gpu_ns: u32,
    /// GPU passes this layer executed this frame (CPU-fallback weight).
    pub passes: u16,
}

/// Origin of this frame's timing numbers — local mirror of the Task 3b
/// `greencam-gpu` `TimingSource` (kept local so the aggregator compiles and
/// tests before that task lands; `OPEN-UI-10`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum TimingSourceKind {
    /// Per-layer durations come from GPU timestamp queries.
    #[default]
    GpuTimestampQuery,
    /// No `TIMESTAMP_QUERY`: the `StageId::Composite` CPU wall-clock median is
    /// distributed across layers by pass weight (dashed `~X.X ms` badges).
    CpuWallClockFallback,
}

/// One frame's worth of inputs for [`DiagnosticsAggregator::record_frame`].
/// All fields are `Copy` views — recording never clones or allocates.
#[derive(Clone, Copy, Debug)]
pub struct FrameSample<'a> {
    /// Per-stage durations for this frame, indexed by [`StageId::index`].
    pub stage_ns: &'a [u32; StageId::COUNT],
    /// Total active frame time (pipeline stages only — never sums `UiCpuDelta`).
    pub total_active_ns: u32,
    /// UI-thread CPU delta for this frame, measured outside the system gate
    /// (`05` §9). `None` until the UI pass has run once.
    pub ui_cpu_delta_ns: Option<u32>,
    /// GPU time not attributable to a layer (base blit + `MatteEdge`, spec §6.2).
    pub unattributed_gpu_ns: u32,
    /// Per-layer samples for this frame (enabled layers only).
    pub layers: &'a [LayerCostSample],
    /// Where this frame's layer timings came from.
    pub timing_source: TimingSourceKind,
}

/// One frame's production totals for [`DiagnosticsAggregator::record_frame_totals`]
/// (finding F14): the shape the windowed handler can actually fill, because
/// `greencam-gpu` exposes no per-stage samples to the UI thread (only the
/// CPU-fallback composite ring and GPU-timestamp per-layer timings). The
/// per-stage windows stay empty — the drawer renders `—` rather than a
/// fabricated zero. All fields are `Copy` views; recording never allocates.
#[derive(Clone, Copy, Debug)]
pub struct FrameTotals<'a> {
    /// Total active frame time for this frame (the system-gate input).
    pub total_active_ns: u32,
    /// UI-thread CPU delta for this frame, measured outside the system gate
    /// (`05` §9). `None` until the UI pass has run once.
    pub ui_cpu_delta_ns: Option<u32>,
    /// GPU time not attributable to a layer (base blit + `MatteEdge`, spec §6.2).
    pub unattributed_gpu_ns: u32,
    /// Per-layer samples for this frame (GPU-timestamp mode only).
    pub layers: &'a [LayerCostSample],
    /// Where this frame's layer timings came from.
    pub timing_source: TimingSourceKind,
}
/// Nearest-rank percentile index (matches `StageHistogram`'s rank semantics
/// but returns exact sample values, not bucket upper bounds).
fn nearest_rank_index(count: usize, pct: u64) -> usize {
    let rank = (count as u64 * pct).div_ceil(100).max(1);
    rank as usize - 1
}

/// Fixed-capacity rolling window of frame durations in ns (`OPEN-UI-10`:
/// 300 frames). Pushing past capacity evicts the oldest sample; the whole
/// window lives in one pre-sized array, so `push` is zero-allocation.
#[derive(Clone)]
pub struct RollingWindow {
    samples: [u32; ROLLING_WINDOW_FRAMES],
    count: u32,
    next: usize,
}

impl RollingWindow {
    /// Creates an empty window with zero heap allocation.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            samples: [0; ROLLING_WINDOW_FRAMES],
            count: 0,
            next: 0,
        }
    }

    /// Records one sample, evicting the oldest once the window is full
    /// (zero allocation).
    pub fn push(&mut self, ns: u32) {
        self.samples[self.next] = ns;
        self.next = (self.next + 1) % ROLLING_WINDOW_FRAMES;
        if self.count < ROLLING_WINDOW_FRAMES as u32 {
            self.count += 1;
        }
    }

    /// Number of samples currently in the window.
    #[must_use]
    pub const fn len(&self) -> u32 {
        self.count
    }

    /// `true` when no samples have been recorded.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Exact nearest-rank median/p95 over the window. Sorting uses a stack
    /// scratch buffer, so this is also allocation-free (called at ≤ 4 Hz).
    #[must_use]
    pub fn summary(&self) -> Option<StageSummary> {
        if self.count == 0 {
            return None;
        }
        let n = self.count as usize;
        let mut sorted = [0u32; ROLLING_WINDOW_FRAMES];
        sorted[..n].copy_from_slice(&self.samples[..n]);
        sorted[..n].sort_unstable();
        Some(StageSummary {
            count: u64::from(self.count),
            median_ns: sorted[nearest_rank_index(n, 50)],
            p95_ns: sorted[nearest_rank_index(n, 95)],
        })
    }
}

impl Default for RollingWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for RollingWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RollingWindow")
            .field("count", &self.count)
            .finish_non_exhaustive()
    }
}

/// One tracked layer instance: GPU-duration window + last-frame pass count.
/// `instance_id == 0` marks a free slot (Task 6 instance ids start at 1).
#[derive(Clone)]
struct LayerSlot {
    instance_id: u64,
    gpu_window: RollingWindow,
    passes: u16,
    seen_last_frame: bool,
}

impl LayerSlot {
    const fn empty() -> Self {
        Self {
            instance_id: 0,
            gpu_window: RollingWindow::new(),
            passes: 0,
            seen_last_frame: false,
        }
    }
}

impl fmt::Debug for LayerSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LayerSlot")
            .field("instance_id", &self.instance_id)
            .field("passes", &self.passes)
            .finish_non_exhaustive()
    }
}

/// Capture class that decides the system-gate budget (AM-25: the gate is
/// ruled per capture class, never quoted without naming it).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureClass {
    /// Raw NV12/YUYV (USB3-class): p95 ≤ 11.5 ms.
    RawYuv,
    /// MJPG 1080p60 ruled a 30 Hz output path: p95 ≤ 22.0 ms of 33.3 ms.
    Mjpg30Hz,
}

impl CaptureClass {
    /// The frozen system-gate p95 budget for this capture class.
    #[must_use]
    pub const fn budget_ns(self) -> u64 {
        match self {
            Self::RawYuv => SYSTEM_GATE_RAW_YUV_P95_NS,
            Self::Mjpg30Hz => SYSTEM_GATE_MJPG_30HZ_P95_NS,
        }
    }
}

/// Performance gate pill state (ui-ux §4.6): `● Performance OK` /
/// `▲ Near budget` / `✕ Over budget` (the last is the clickable one that
/// jumps to [`FoldedDiagnostics::heaviest_layer`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GateStatus {
    /// p95 below [`NEAR_BUDGET_PERCENT`] of the budget.
    Ok,
    /// p95 within [`NEAR_BUDGET_PERCENT`]..=100% of the budget.
    NearBudget,
    /// p95 exceeds the budget — the gate is exceeded.
    OverBudget,
}

/// Evaluates the folded `TotalActive` p95 against a capture-class budget.
#[must_use]
pub fn evaluate_gate(total_active_p95_ns: u32, class: CaptureClass) -> GateStatus {
    let budget = class.budget_ns();
    let p95 = u64::from(total_active_p95_ns);
    if p95 > budget {
        GateStatus::OverBudget
    } else if p95 * 100 >= budget * NEAR_BUDGET_PERCENT {
        GateStatus::NearBudget
    } else {
        GateStatus::Ok
    }
}

/// The gate as folded for display: status + the p95 and budget behind it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GateEvaluation {
    pub status: GateStatus,
    pub p95_ns: u32,
    pub budget_ns: u64,
}

/// Origin of a per-layer cost badge (ui-ux §4.3): solid monospace `0.4 ms`
/// for GPU timestamps vs dashed pill `~0.4 ms` for the CPU-fallback split.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BadgeSource {
    GpuTimestamp,
    CpuFallbackApprox,
}

/// One layer's folded cost badge for the Layers & Look rail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayerBadge {
    pub instance_id: u64,
    /// Median cost in ns: exact GPU-timestamp median, or — under
    /// [`TimingSourceKind::CpuWallClockFallback`] — the `StageId::Composite`
    /// CPU wall-clock median distributed by this layer's pass weight.
    pub median_ns: u32,
    pub source: BadgeSource,
    /// Pass count from the most recent frame (badge weight, 0 when idle).
    pub passes: u16,
}

/// AI inference stage sample folded separately from GPU compositing when CPU-EP is active (`AM-28`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AiStageSample {
    pub preprocess_ns: u32,
    pub inference_ns: u32,
    pub postprocess_ns: u32,
    pub cpu_ep_fallback: bool,
}

/// Folded diagnostics snapshot, refreshed at ≤ 4 Hz and read by the
/// diagnostics/layer-stack panels (Task 10) and the gate pill (Task 9).
#[derive(Clone, Debug)]
pub struct FoldedDiagnostics {
    stage_summaries: [Option<StageSummary>; StageId::COUNT],
    postprocess: Option<StageSummary>,
    total_active: Option<StageSummary>,
    ui_cpu_delta: Option<StageSummary>,
    unattributed_gpu: Option<StageSummary>,
    layer_badges: [Option<LayerBadge>; MAX_TRACKED_LAYERS],
    gate: GateEvaluation,
    ai_cpu_ep_fallback: bool,
}

impl FoldedDiagnostics {
    const fn empty() -> Self {
        Self {
            stage_summaries: [None; StageId::COUNT],
            postprocess: None,
            total_active: None,
            ui_cpu_delta: None,
            unattributed_gpu: None,
            layer_badges: [None; MAX_TRACKED_LAYERS],
            gate: GateEvaluation {
                status: GateStatus::Ok,
                p95_ns: 0,
                budget_ns: SYSTEM_GATE_RAW_YUV_P95_NS,
            },
            ai_cpu_ep_fallback: false,
        }
    }

    /// Folded AI postprocess summary (`write_texture` + EMA), if samples exist.
    #[must_use]
    pub const fn postprocess(&self) -> Option<StageSummary> {
        self.postprocess
    }

    /// `true` when AI inference is running on CPU-EP fallback (`M-C1`), kept
    /// strictly separate from the `11.5 ms` GPU gate (`AM-28`).
    #[must_use]
    pub const fn ai_cpu_ep_fallback(&self) -> bool {
        self.ai_cpu_ep_fallback
    }

    /// `true` when the `11.5 ms` / `22.0 ms` GPU-EP system gate applies.
    #[must_use]
    pub const fn gpu_gate_applicable(&self) -> bool {
        !self.ai_cpu_ep_fallback
    }

    /// Folded summary for one pipeline stage, if samples exist.
    #[must_use]
    pub fn stage(&self, stage: StageId) -> Option<StageSummary> {
        self.stage_summaries[stage.index()]
    }

    /// Folded `TotalActive` summary (the system-gate input; never includes
    /// `UiCpuDelta`).
    #[must_use]
    pub const fn total_active(&self) -> Option<StageSummary> {
        self.total_active
    }

    /// Folded UI-thread CPU delta summary — a strictly separate cell, never
    /// summed into the pipeline total (`05` §9).
    #[must_use]
    pub const fn ui_cpu_delta(&self) -> Option<StageSummary> {
        self.ui_cpu_delta
    }

    /// Folded unattributed-GPU summary (base blit + `MatteEdge`, spec §6.2).
    #[must_use]
    pub const fn unattributed_gpu(&self) -> Option<StageSummary> {
        self.unattributed_gpu
    }

    /// The cost badge for one layer instance, if it ran in the last frame.
    #[must_use]
    pub fn layer(&self, instance_id: u64) -> Option<&LayerBadge> {
        self.layer_badges
            .iter()
            .flatten()
            .find(|badge| badge.instance_id == instance_id)
    }

    /// Heaviest enabled layer for the clickable `"Over"` pill (ui-ux §4.6):
    /// `"Heaviest: <label> (<ms>) [Disable]"`. Returns `None` when no listed
    /// instance has a badge (empty selection, or no layers ran).
    #[must_use]
    pub fn heaviest_layer(&self, enabled: &[u64]) -> Option<&LayerBadge> {
        enabled
            .iter()
            .filter_map(|id| self.layer(*id))
            .max_by_key(|b| b.median_ns)
    }

    /// The folded gate evaluation for the capture class passed to
    /// [`DiagnosticsAggregator::fold`].
    #[must_use]
    pub const fn gate(&self) -> &GateEvaluation {
        &self.gate
    }
}

/// Phase of a per-layer `Measure Δ` A/B measurement (ui-ux §4.3: ~30 frames
/// with the layer off vs on, so low-tier GPU users can pinpoint exact
/// per-layer cost without GPU timestamps).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MeasureDeltaPhase {
    /// No measurement running.
    Idle,
    /// Collecting the layer-off baseline (up to [`MEASURE_DELTA_FRAMES`]).
    Baseline,
    /// Collecting the layer-on phase (up to [`MEASURE_DELTA_FRAMES`]).
    Active,
    /// Both phases collected; [`MeasureDeltaState::delta_ns`] is final.
    Complete,
}

/// Snapshot of one `Measure Δ` measurement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MeasureDeltaState {
    pub instance_id: Option<u64>,
    pub phase: MeasureDeltaPhase,
    pub baseline_frames: u32,
    pub active_frames: u32,
    /// mean(layer-on total) − mean(layer-off total), signed; `None` until
    /// [`MeasureDeltaPhase::Complete`].
    pub delta_ns: Option<i64>,
}

/// What [`MeasureDeltaTracker::record`] told the caller this frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MeasureDeltaEvent {
    /// Not measuring.
    Idle,
    /// More layer-off baseline frames needed.
    NeedBaseline,
    /// Baseline complete — re-enable the layer to start the on phase.
    BaselineComplete,
    /// More layer-on frames needed.
    NeedActive,
    /// 30 off frames vs 30 on frames done.
    Complete { delta_ns: i64 },
}

/// 30-frame A/B `Measure Δ` state tracker (M5 plan Task 5).
///
/// Semantics: `start(id)` begins the layer-off baseline; each `record` feeds
/// one frame's `total_active_ns` plus the layer's current enabled state.
/// Flipping the layer back off during the on phase (or on during the baseline)
/// resets that phase's accumulation, so the mean always describes a clean
/// 30-frame window. Zero allocation throughout.
#[derive(Clone, Debug)]
pub struct MeasureDeltaTracker {
    state: MeasureDeltaState,
    baseline_sum: u64,
    active_sum: u64,
}

impl MeasureDeltaTracker {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: MeasureDeltaState {
                instance_id: None,
                phase: MeasureDeltaPhase::Idle,
                baseline_frames: 0,
                active_frames: 0,
                delta_ns: None,
            },
            baseline_sum: 0,
            active_sum: 0,
        }
    }

    /// Start (or restart) an A/B measurement for `instance_id`.
    pub fn start(&mut self, instance_id: u64) {
        *self = Self::new();
        self.state.instance_id = Some(instance_id);
        self.state.phase = MeasureDeltaPhase::Baseline;
    }

    /// Abandon the running measurement.
    pub fn cancel(&mut self) {
        *self = Self::new();
    }

    /// Feed one frame. `layer_enabled` must reflect the measured layer's
    /// current enabled state (the UI knows it; the pipeline does not need to).
    pub fn record(&mut self, total_active_ns: u32, layer_enabled: bool) -> MeasureDeltaEvent {
        match self.state.phase {
            MeasureDeltaPhase::Idle => MeasureDeltaEvent::Idle,
            MeasureDeltaPhase::Complete => MeasureDeltaEvent::Complete {
                delta_ns: self.state.delta_ns.unwrap_or(0),
            },
            MeasureDeltaPhase::Baseline => {
                if layer_enabled {
                    // Re-enabled before baseline finished: start the on phase.
                    self.state.phase = MeasureDeltaPhase::Active;
                    self.active_sum = u64::from(total_active_ns);
                    self.state.active_frames = 1;
                    return MeasureDeltaEvent::NeedActive;
                }
                self.baseline_sum += u64::from(total_active_ns);
                self.state.baseline_frames = self.state.baseline_frames.saturating_add(1);
                if self.state.baseline_frames >= MEASURE_DELTA_FRAMES {
                    MeasureDeltaEvent::BaselineComplete
                } else {
                    MeasureDeltaEvent::NeedBaseline
                }
            }
            MeasureDeltaPhase::Active => {
                if !layer_enabled {
                    // Turned back off mid-measurement: redo a clean baseline.
                    self.state.phase = MeasureDeltaPhase::Baseline;
                    self.baseline_sum = u64::from(total_active_ns);
                    self.state.baseline_frames = 1;
                    return MeasureDeltaEvent::NeedBaseline;
                }
                self.active_sum += u64::from(total_active_ns);
                self.state.active_frames = self.state.active_frames.saturating_add(1);
                if self.state.active_frames >= MEASURE_DELTA_FRAMES
                    && self.state.baseline_frames >= MEASURE_DELTA_FRAMES
                {
                    let mean_off = self.baseline_sum / u64::from(self.state.baseline_frames);
                    let mean_on = self.active_sum / u64::from(self.state.active_frames);
                    self.state.delta_ns = Some(
                        i64::try_from(mean_on).unwrap_or(i64::MAX)
                            - i64::try_from(mean_off).unwrap_or(i64::MIN),
                    );
                    self.state.phase = MeasureDeltaPhase::Complete;
                    MeasureDeltaEvent::Complete {
                        delta_ns: self.state.delta_ns.unwrap_or(0),
                    }
                } else {
                    MeasureDeltaEvent::NeedActive
                }
            }
        }
    }

    /// Current measurement snapshot.
    #[must_use]
    pub const fn state(&self) -> &MeasureDeltaState {
        &self.state
    }
}

impl Default for MeasureDeltaTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// 300-frame rolling-window diagnostics aggregator (`OPEN-UI-10`, spec §6.2).
///
/// Feed one [`FrameSample`] per rendered frame with [`Self::record_frame`]
/// (zero allocation), then pull the folded snapshot with [`Self::fold`] at the
/// UI's ≤ 4 Hz telemetry cadence. Throttled folds return the cached snapshot;
/// only the gate re-evaluation (a comparison) runs every call.
#[derive(Clone, Debug)]
pub struct DiagnosticsAggregator {
    stages: [RollingWindow; StageId::COUNT],
    postprocess: RollingWindow,
    total_active: RollingWindow,
    ui_cpu_delta: RollingWindow,
    unattributed_gpu: RollingWindow,
    layers: [LayerSlot; MAX_TRACKED_LAYERS],
    last_timing_source: TimingSourceKind,
    ai_cpu_ep_fallback: bool,
    fold_interval: Duration,
    last_fold: Option<Instant>,
    frames_recorded: u64,
    folded: FoldedDiagnostics,
}

impl DiagnosticsAggregator {
    #[must_use]
    pub fn new() -> Self {
        Self {
            stages: [const { RollingWindow::new() }; StageId::COUNT],
            postprocess: RollingWindow::new(),
            total_active: RollingWindow::new(),
            ui_cpu_delta: RollingWindow::new(),
            unattributed_gpu: RollingWindow::new(),
            layers: [const { LayerSlot::empty() }; MAX_TRACKED_LAYERS],
            last_timing_source: TimingSourceKind::GpuTimestampQuery,
            ai_cpu_ep_fallback: false,
            fold_interval: FOLD_INTERVAL,
            last_fold: None,
            frames_recorded: 0,
            folded: FoldedDiagnostics::empty(),
        }
    }

    /// Records one AI inference sample into the 300-frame rolling windows
    /// (`Preprocess`, `Inference`, `Postprocess`), tracking CPU-EP fallback
    /// separately from the GPU-EP system gate (`AM-28`). Zero allocation.
    pub fn record_ai_stages(&mut self, sample: AiStageSample) {
        self.stages[StageId::Preprocess.index()].push(sample.preprocess_ns);
        self.stages[StageId::Inference.index()].push(sample.inference_ns);
        self.postprocess.push(sample.postprocess_ns);
        self.ai_cpu_ep_fallback = sample.cpu_ep_fallback;
    }

    /// Records one Tier-2 `Control` (`wasmi`) stage duration (ns) into the
    /// 300-frame rolling window. Zero allocation.
    pub fn record_control_stage(&mut self, control_ns: u32) {
        self.stages[StageId::Control.index()].push(control_ns);
    }

    /// Records one frame (zero allocation: fixed rings + linear slot scan).
    ///
    /// Clean-overflow policy (matches `greencam_core::StageTimingRing`): when
    /// all [`MAX_TRACKED_LAYERS`] layer slots are busy, the extra per-layer
    /// samples of this frame are dropped rather than evicting running layers.
    pub fn record_frame(&mut self, sample: FrameSample<'_>) {
        for (i, stage) in StageId::ALL.iter().enumerate() {
            self.stages[stage.index()].push(sample.stage_ns[i]);
        }
        self.record_totals(FrameTotals {
            total_active_ns: sample.total_active_ns,
            ui_cpu_delta_ns: sample.ui_cpu_delta_ns,
            unattributed_gpu_ns: sample.unattributed_gpu_ns,
            layers: sample.layers,
            timing_source: sample.timing_source,
        });
    }

    /// Records one frame WITHOUT per-stage samples (finding F14 — the
    /// production path): the engine exposes no per-stage samples to the UI
    /// thread, so the stage windows stay empty (the drawer renders `—`
    /// instead of a fabricated zero). Everything else records exactly as in
    /// [`Self::record_frame`]; zero allocation.
    pub fn record_frame_totals(&mut self, sample: FrameTotals<'_>) {
        self.record_totals(sample);
    }

    /// Shared recording body for both frame shapes (zero allocation: fixed
    /// rings + linear slot scan).
    fn record_totals(&mut self, sample: FrameTotals<'_>) {
        self.total_active.push(sample.total_active_ns);
        if let Some(ns) = sample.ui_cpu_delta_ns {
            self.ui_cpu_delta.push(ns);
        }
        self.unattributed_gpu.push(sample.unattributed_gpu_ns);
        self.last_timing_source = sample.timing_source;
        for slot in &mut self.layers {
            slot.seen_last_frame = false;
        }
        for cost in sample.layers {
            if let Some(slot) = self.layer_slot_mut(cost.instance_id) {
                slot.gpu_window.push(cost.gpu_ns);
                slot.passes = cost.passes;
                slot.seen_last_frame = true;
            }
        }
        self.frames_recorded = self.frames_recorded.saturating_add(1);
    }

    /// Folds the windows into a [`FoldedDiagnostics`] snapshot at ≤ 4 Hz:
    /// calls closer together than [`FOLD_INTERVAL`] return the cached
    /// snapshot with only the gate re-evaluated for `class`.
    pub fn fold(&mut self, now: Instant, class: CaptureClass) -> &FoldedDiagnostics {
        let due = self
            .last_fold
            .is_none_or(|t| now.saturating_duration_since(t) >= self.fold_interval);
        if due {
            self.last_fold = Some(now);
            for (i, stage) in StageId::ALL.iter().enumerate() {
                self.folded.stage_summaries[i] = self.stages[stage.index()].summary();
            }
            self.folded.postprocess = self.postprocess.summary();
            self.folded.ai_cpu_ep_fallback = self.ai_cpu_ep_fallback;
            self.folded.total_active = self.total_active.summary();
            self.folded.ui_cpu_delta = self.ui_cpu_delta.summary();
            self.folded.unattributed_gpu = self.unattributed_gpu.summary();
            self.rebuild_layer_badges();
        }
        let p95_ns = self.folded.total_active.map_or(0, |s| s.p95_ns);
        self.folded.gate = GateEvaluation {
            status: evaluate_gate(p95_ns, class),
            p95_ns,
            budget_ns: class.budget_ns(),
        };
        &self.folded
    }

    /// Total frames recorded so far (monotonic).
    #[must_use]
    pub const fn frames_recorded(&self) -> u64 {
        self.frames_recorded
    }

    /// Finds (or claims a free) slot for `instance_id`; `None` when all slots
    /// are busy (clean overflow, see [`Self::record_frame`]).
    fn layer_slot_mut(&mut self, instance_id: u64) -> Option<&mut LayerSlot> {
        if let Some(idx) = self
            .layers
            .iter()
            .position(|slot| slot.instance_id == instance_id)
        {
            return Some(&mut self.layers[idx]);
        }
        // Instance ids start at 1 (Task 6: `next_instance_id = max + 1`), so
        // id 0 safely marks the free slots.
        let idx = self.layers.iter().position(|slot| slot.instance_id == 0)?;
        let slot = &mut self.layers[idx];
        slot.instance_id = instance_id;
        Some(slot)
    }

    /// Rebuilds per-layer cost badges from the folded state. Under CPU
    /// fallback the `StageId::Composite` median is distributed by pass weight
    /// (spec §6.2, `OPEN-UI-10`).
    fn rebuild_layer_badges(&mut self) {
        let composite_median_ns =
            self.folded.stage_summaries[StageId::Composite.index()].map_or(0, |s| s.median_ns);
        let total_passes: u64 = self
            .layers
            .iter()
            .filter(|slot| slot.seen_last_frame)
            .map(|slot| u64::from(slot.passes))
            .sum();
        for (i, slot) in self.layers.iter_mut().enumerate() {
            self.folded.layer_badges[i] = if slot.seen_last_frame {
                let median_ns = match self.last_timing_source {
                    TimingSourceKind::GpuTimestampQuery => {
                        slot.gpu_window.summary().map_or(0, |s| s.median_ns)
                    }
                    TimingSourceKind::CpuWallClockFallback => {
                        // Pass-weighted share of the Composite median; the
                        // checked ops make the zero-passes case a clean 0.
                        // The share can never exceed the composite median
                        // (a `u32`), so the conversion cannot overflow.
                        u32::try_from(
                            u64::from(composite_median_ns)
                                .checked_mul(u64::from(slot.passes))
                                .and_then(|prod| prod.checked_div(total_passes))
                                .unwrap_or(0),
                        )
                        .unwrap_or(u32::MAX)
                    }
                };
                let source = match self.last_timing_source {
                    TimingSourceKind::GpuTimestampQuery => BadgeSource::GpuTimestamp,
                    TimingSourceKind::CpuWallClockFallback => BadgeSource::CpuFallbackApprox,
                };
                Some(LayerBadge {
                    instance_id: slot.instance_id,
                    median_ns,
                    source,
                    passes: slot.passes,
                })
            } else {
                None
            };
        }
    }
}

impl Default for DiagnosticsAggregator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame<'a>(
        stage_ns: &'a [u32; StageId::COUNT],
        total_active_ns: u32,
        layers: &'a [LayerCostSample],
    ) -> FrameSample<'a> {
        FrameSample {
            stage_ns,
            total_active_ns,
            ui_cpu_delta_ns: None,
            unattributed_gpu_ns: 0,
            layers,
            timing_source: TimingSourceKind::GpuTimestampQuery,
        }
    }

    #[test]
    fn rolling_window_evicts_oldest_beyond_300_frames() {
        let mut agg = DiagnosticsAggregator::new();
        let stages = [0u32; StageId::COUNT];
        for i in 1u32..=301 {
            agg.record_frame(frame(&stages, i * 1_000, &[]));
        }
        assert_eq!(agg.frames_recorded(), 301);
        let folded = agg.fold(Instant::now(), CaptureClass::RawYuv);
        let total = folded.total_active().expect("total active summary");
        // Frame 301 evicted frame 1: the window holds 2_000..=301_000 ns.
        assert_eq!(total.count, 300);
        assert_eq!(total.median_ns, 151_000); // nearest-rank 150
        assert_eq!(total.p95_ns, 286_000); // nearest-rank 285
    }

    #[test]
    fn folds_are_throttled_to_4hz() {
        let mut agg = DiagnosticsAggregator::new();
        let stages = [0u32; StageId::COUNT];
        let base = Instant::now();
        agg.record_frame(frame(&stages, 1_000, &[]));
        // The very first fold always runs (nothing cached yet).
        assert_eq!(
            agg.fold(base, CaptureClass::RawYuv)
                .total_active()
                .expect("summary")
                .count,
            1
        );
        agg.record_frame(frame(&stages, 2_000, &[]));
        // 100 ms later: inside the 250 ms fold interval → cached snapshot.
        let t1 = base
            .checked_add(Duration::from_millis(100))
            .expect("instant");
        assert_eq!(
            agg.fold(t1, CaptureClass::RawYuv)
                .total_active()
                .expect("summary")
                .count,
            1,
            "fold inside the interval must return the cached snapshot"
        );
        // 250 ms after the last fold: due again → refolded with both frames.
        let t2 = base
            .checked_add(Duration::from_millis(250))
            .expect("instant");
        assert_eq!(
            agg.fold(t2, CaptureClass::RawYuv)
                .total_active()
                .expect("summary")
                .count,
            2
        );
    }

    #[test]
    fn gpu_vs_cpu_fallback_badge_resolution() {
        let mut agg = DiagnosticsAggregator::new();
        // Composite median 4_000_000 ns; layers 7 and 9 with 2 vs 6 passes.
        let mut stages = [0u32; StageId::COUNT];
        stages[StageId::Composite.index()] = 4_000_000;
        let gpu_layers = [
            LayerCostSample {
                instance_id: 7,
                gpu_ns: 1_200_000,
                passes: 2,
            },
            LayerCostSample {
                instance_id: 9,
                gpu_ns: 3_400_000,
                passes: 6,
            },
        ];
        agg.record_frame(FrameSample {
            stage_ns: &stages,
            total_active_ns: 8_000_000,
            ui_cpu_delta_ns: None,
            unattributed_gpu_ns: 300_000,
            layers: &gpu_layers,
            timing_source: TimingSourceKind::GpuTimestampQuery,
        });
        let folded = agg.fold(Instant::now(), CaptureClass::RawYuv);
        assert_eq!(
            folded.layer(7).expect("badge 7").median_ns,
            1_200_000,
            "GPU timestamps are exact"
        );
        assert_eq!(
            folded.layer(7).expect("badge 7").source,
            BadgeSource::GpuTimestamp
        );

        // Flip to CPU fallback: composite median split by pass weight (2:6 of 8).
        agg.record_frame(FrameSample {
            stage_ns: &stages,
            total_active_ns: 8_000_000,
            ui_cpu_delta_ns: None,
            unattributed_gpu_ns: 300_000,
            layers: &gpu_layers,
            timing_source: TimingSourceKind::CpuWallClockFallback,
        });
        let base = Instant::now() + FOLD_INTERVAL * 2;
        let folded = agg.fold(base, CaptureClass::RawYuv);
        assert_eq!(
            folded.layer(7).expect("badge 7").source,
            BadgeSource::CpuFallbackApprox
        );
        assert_eq!(folded.layer(7).expect("badge 7").median_ns, 1_000_000); // 4M * 2/8
        assert_eq!(folded.layer(9).expect("badge 9").median_ns, 3_000_000); // 4M * 6/8
    }

    #[test]
    fn heaviest_layer_picks_max_over_enabled_list() {
        let mut agg = DiagnosticsAggregator::new();
        let stages = [0u32; StageId::COUNT];
        let layers = [
            LayerCostSample {
                instance_id: 7,
                gpu_ns: 1_200_000,
                passes: 1,
            },
            LayerCostSample {
                instance_id: 9,
                gpu_ns: 3_400_000,
                passes: 1,
            },
        ];
        agg.record_frame(frame(&stages, 8_000_000, &layers));
        let folded = agg.fold(Instant::now(), CaptureClass::RawYuv);
        // Heaviest overall is 9; when 9 is disabled, falls to 7.
        assert_eq!(
            folded
                .heaviest_layer(&[7, 9])
                .expect("heaviest")
                .instance_id,
            9
        );
        assert_eq!(
            folded.heaviest_layer(&[7]).expect("heaviest").instance_id,
            7
        );
        assert!(folded.heaviest_layer(&[]).is_none());
        assert!(
            folded.heaviest_layer(&[123]).is_none(),
            "unknown id has no badge"
        );
    }

    #[test]
    fn gate_uses_raw_yuv_and_mjpg_thresholds() {
        // Raw-YUV: 11.5 ms. p95 11_499_999 ok, 11_500_000 near (90% = 10.35M),
        // 11_500_001 over.
        assert_eq!(
            evaluate_gate(10_000_000, CaptureClass::RawYuv),
            GateStatus::Ok
        );
        assert_eq!(
            evaluate_gate(10_350_000, CaptureClass::RawYuv),
            GateStatus::NearBudget
        );
        assert_eq!(
            evaluate_gate(11_500_000, CaptureClass::RawYuv),
            GateStatus::NearBudget
        );
        assert_eq!(
            evaluate_gate(11_500_001, CaptureClass::RawYuv),
            GateStatus::OverBudget
        );
        // MJPG 30Hz: 22.0 ms — the same 11.6 ms p95 is fine here.
        assert_eq!(
            evaluate_gate(11_600_000, CaptureClass::Mjpg30Hz),
            GateStatus::Ok
        );
        assert_eq!(
            evaluate_gate(19_800_000, CaptureClass::Mjpg30Hz),
            GateStatus::NearBudget
        );
        assert_eq!(
            evaluate_gate(22_000_001, CaptureClass::Mjpg30Hz),
            GateStatus::OverBudget
        );
    }

    #[test]
    fn ui_cpu_delta_and_unattributed_gpu_stay_separate() {
        let mut agg = DiagnosticsAggregator::new();
        let stages = [0u32; StageId::COUNT];
        agg.record_frame(FrameSample {
            stage_ns: &stages,
            total_active_ns: 8_000_000,
            ui_cpu_delta_ns: Some(2_500_000),
            unattributed_gpu_ns: 300_000,
            layers: &[],
            timing_source: TimingSourceKind::GpuTimestampQuery,
        });
        let folded = agg.fold(Instant::now(), CaptureClass::RawYuv);
        assert_eq!(folded.total_active().expect("t").p95_ns, 8_000_000);
        assert_eq!(folded.ui_cpu_delta().expect("ui").median_ns, 2_500_000);
        assert_eq!(folded.unattributed_gpu().expect("gpu").median_ns, 300_000);
        // Gate reads TotalActive only — a huge UI delta must not trip it.
        assert_eq!(folded.gate().status, GateStatus::Ok);
    }

    #[test]
    fn measure_delta_runs_30_off_frames_vs_30_on_frames() {
        let mut tracker = MeasureDeltaTracker::new();
        assert_eq!(tracker.record(1_000, false), MeasureDeltaEvent::Idle);
        tracker.start(7);
        assert_eq!(tracker.state().phase, MeasureDeltaPhase::Baseline);
        for _ in 0..29 {
            assert!(matches!(
                tracker.record(1_000_000, false),
                MeasureDeltaEvent::NeedBaseline
            ));
        }
        assert_eq!(
            tracker.record(1_000_000, false),
            MeasureDeltaEvent::BaselineComplete
        );
        // On phase: first frame with the layer enabled switches to Active.
        assert_eq!(
            tracker.record(3_000_000, true),
            MeasureDeltaEvent::NeedActive
        );
        for _ in 0..28 {
            assert!(matches!(
                tracker.record(3_000_000, true),
                MeasureDeltaEvent::NeedActive
            ));
        }
        let MeasureDeltaEvent::Complete { delta_ns } = tracker.record(3_000_000, true) else {
            panic!("expected Complete");
        };
        // Baseline mean 1_000_000 vs on mean 3_000_000 → delta +2_000_000.
        assert_eq!(delta_ns, 2_000_000);
        assert_eq!(tracker.state().phase, MeasureDeltaPhase::Complete);
        assert_eq!(tracker.state().active_frames, MEASURE_DELTA_FRAMES);
    }

    #[test]
    fn measure_delta_re_enabling_mid_run_restarts_clean_phases() {
        let mut tracker = MeasureDeltaTracker::new();
        tracker.start(7);
        for _ in 0..10 {
            tracker.record(1_000_000, false);
        }
        // Accidentally re-enabled before 30 baseline frames: on phase begins.
        assert_eq!(
            tracker.record(1_000_000, true),
            MeasureDeltaEvent::NeedActive
        );
        assert_eq!(tracker.state().phase, MeasureDeltaPhase::Active);
        // Turned back off: baseline resets to 1 frame, clean 30-frame window.
        assert_eq!(
            tracker.record(1_000_000, false),
            MeasureDeltaEvent::NeedBaseline
        );
        assert_eq!(tracker.state().baseline_frames, 1);
    }

    #[test]
    fn ai_stages_fold_and_cpu_ep_separates_from_gpu_gate() {
        let mut agg = DiagnosticsAggregator::new();
        agg.record_ai_stages(AiStageSample {
            preprocess_ns: 200_000,
            inference_ns: 4_100_000,
            postprocess_ns: 150_000,
            cpu_ep_fallback: false,
        });
        let t0 = Instant::now();
        let folded = agg.fold(t0, CaptureClass::RawYuv);
        assert_eq!(
            folded.stage(StageId::Preprocess).expect("pre").median_ns,
            200_000
        );
        assert_eq!(
            folded.stage(StageId::Inference).expect("inf").median_ns,
            4_100_000
        );
        assert_eq!(folded.postprocess().expect("post").median_ns, 150_000);
        assert!(!folded.ai_cpu_ep_fallback());
        assert!(folded.gpu_gate_applicable());

        agg.record_ai_stages(AiStageSample {
            preprocess_ns: 3_000_000,
            inference_ns: 28_000_000,
            postprocess_ns: 1_500_000,
            cpu_ep_fallback: true,
        });
        let folded = agg.fold(t0 + FOLD_INTERVAL, CaptureClass::RawYuv);
        assert!(folded.ai_cpu_ep_fallback());
        assert!(!folded.gpu_gate_applicable());
    }

    #[test]
    fn control_stage_records_and_folds_median_and_p95() {
        let mut agg = DiagnosticsAggregator::new();
        for i in 1u32..=20 {
            agg.record_control_stage(i * 10_000);
        }
        let folded = agg.fold(Instant::now(), CaptureClass::RawYuv);
        let control = folded.stage(StageId::Control).expect("control stage");
        assert_eq!(control.count, 20);
        assert_eq!(control.median_ns, 100_000);
        assert_eq!(control.p95_ns, 190_000);
    }
}
