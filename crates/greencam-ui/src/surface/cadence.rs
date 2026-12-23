//! Preview cadence governance (M5 plan Task 5; `05` §"Preview drop policy" &
//! "Idle", AM-6/AM-19): the preview targets capture arrival **capped at
//! 60 fps**, **sheds to 30 fps only while the system gate is exceeded**
//! (with 1 s / 90% recovery hysteresis), and **drops to 1 Hz while the
//! window is unfocused or occluded**. The virtual-camera pipeline is never
//! shed by this governor — it only decides which *preview* frames to
//! present; skipped frames are dropped (latest-frame-wins, never queued)
//! and counted monotonically for the diagnostics panel.
//!
//! Framework-blind: no winit types. The frontend (Task 8) maps
//! `WindowEvent::Focused`/`Occluded` onto [`WindowAttention`] and feeds
//! folded gate numbers from [`crate::app::diagnostics`] into
//! [`PreviewCadenceGovernor::note_gate_sample`].
//!
//! Hysteresis reading (documented per plan §Task 5): *enter* shed the moment
//! p95 exceeds 100% of budget; *recover* only after p95 stays under 90% of
//! budget for a full second — the 90–100% band holds the current state.
//! Hysteresis pauses while unfocused (the timer clears on focus loss and
//! restarts on regain), so a backgrounded window never "banks" recovery time.

use std::time::{Duration, Instant};

/// Preview refresh targets. The enum is the diagnostics/viewport-pill state
/// (`59.8 fps · 6.2 ms` / `▲ 30 fps (shed)` / `1 fps (idle)` — strings live
/// in Task 10's StringTable; this module only carries the state).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewCadence {
    /// Capture-arrival cap: present up to 60 fps.
    Hz60,
    /// Gate shed: present up to 30 fps while the system gate is exceeded.
    Hz30,
    /// Idle: 1 Hz while unfocused/occluded (pipeline unaffected).
    Hz1,
}

impl PreviewCadence {
    /// Minimum spacing between presented frames for this cadence.
    #[must_use]
    pub const fn min_interval(self) -> Duration {
        match self {
            Self::Hz60 => Duration::from_nanos(16_666_666),
            Self::Hz30 => Duration::from_nanos(33_333_333),
            Self::Hz1 => Duration::from_secs(1),
        }
    }
}

/// Window attention as the frontend sees it (winit events mapped here).
/// Anything but [`WindowAttention::Focused`] idles the preview to 1 Hz.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum WindowAttention {
    /// Window focused and visible.
    #[default]
    Focused,
    /// Window exists but lost focus.
    Unfocused,
    /// Window fully occluded (nothing of it is visible).
    Occluded,
}

/// Percent-of-budget below which recovery time starts counting (`90%`).
pub const RECOVERY_PRESSURE_PERCENT: u64 = 90;

/// How long p95 must stay under [`RECOVERY_PRESSURE_PERCENT`] of budget
/// before an uns sheds (`1 s`).
pub const RECOVERY_HOLD: Duration = Duration::from_secs(1);

/// Cadence state machine + drop/shed counters (Task 5).
///
/// The active cadence is *derived* — [`Self::cadence`] reads
/// attention × gate-shed state — so no transition can desynchronize. Feed:
/// [`Self::note_gate_sample`] whenever the diagnostics fold updates,
/// [`Self::set_attention`] on window events, and
/// [`Self::on_capture_frame`] per capture arrival.
#[derive(Clone, Debug)]
pub struct PreviewCadenceGovernor {
    attention: WindowAttention,
    /// `true` while the system gate is exceeded (shed state).
    gate_shed: bool,
    /// When p95 last dropped under the 90% recovery band; `None` while the
    /// pressure is ≥ 90% of budget or attention is not [`WindowAttention::Focused`].
    under_budget_since: Option<Instant>,
    last_presented: Option<Instant>,
    preview_frames_dropped: u64,
    preview_shed_events: u64,
}

impl PreviewCadenceGovernor {
    /// Fresh governor: focused, no shed, everything presents.
    #[must_use]
    pub fn new() -> Self {
        Self {
            attention: WindowAttention::Focused,
            gate_shed: false,
            under_budget_since: None,
            last_presented: None,
            preview_frames_dropped: 0,
            preview_shed_events: 0,
        }
    }

    /// The cadence to run *now* (derived from attention × gate state).
    #[must_use]
    pub const fn cadence(&self) -> PreviewCadence {
        match self.attention {
            WindowAttention::Focused => {
                if self.gate_shed {
                    PreviewCadence::Hz30
                } else {
                    PreviewCadence::Hz60
                }
            }
            WindowAttention::Unfocused | WindowAttention::Occluded => PreviewCadence::Hz1,
        }
    }

    /// Window focus/occlusion update from the frontend. Leaving focus pauses
    /// (clears) the recovery hysteresis; regaining focus re-derives the
    /// cadence immediately — a still-exceeded gate keeps the 30 fps shed.
    pub fn set_attention(&mut self, attention: WindowAttention) {
        if self.attention == WindowAttention::Focused && attention != WindowAttention::Focused {
            self.under_budget_since = None;
        }
        self.attention = attention;
    }

    /// One folded gate sample: `total_active_p95_ns` vs the capture-class
    /// `budget_ns` (from [`crate::app::diagnostics::GateEvaluation`]).
    ///
    /// * p95 **> 100%** budget → enter/hold shed (60→30 counts one shed
    ///   event; 30→30 counts none).
    /// * p95 **< 90%** budget → start/continue the 1 s recovery hold.
    /// * 90–100% band → hold current state and reset the hold timer.
    pub fn note_gate_sample(&mut self, now: Instant, total_active_p95_ns: u64, budget_ns: u64) {
        if budget_ns == 0 {
            return;
        }
        let over = total_active_p95_ns > budget_ns;
        let under_recovery = total_active_p95_ns * 100 < budget_ns * RECOVERY_PRESSURE_PERCENT;
        if over {
            if !self.gate_shed {
                self.gate_shed = true;
                self.preview_shed_events = self.preview_shed_events.saturating_add(1);
            }
            self.under_budget_since = None;
            return;
        }
        if under_recovery && self.attention == WindowAttention::Focused {
            let since = self.under_budget_since.get_or_insert(now);
            if now.saturating_duration_since(*since) >= RECOVERY_HOLD && self.gate_shed {
                self.gate_shed = false;
            }
        } else {
            // Hysteresis band or unfocused: no recovery time accrues.
            self.under_budget_since = None;
        }
    }

    /// Capture frame arrived at `now`: `true` → present it, `false` → drop
    /// it (latest-frame-wins; counted in [`Self::frames_dropped`]). The
    /// first frame of a session always presents.
    pub fn on_capture_frame(&mut self, now: Instant) -> bool {
        let interval = self.cadence().min_interval();
        let present = self
            .last_presented
            .is_none_or(|t| now.saturating_duration_since(t) >= interval);
        if present {
            self.last_presented = Some(now);
        } else {
            self.preview_frames_dropped = self.preview_frames_dropped.saturating_add(1);
        }
        present
    }

    /// Minimum interval between *presented* frames right now — the frontend
    /// uses it for `ControlFlow::WaitUntil(min(cadence, repaint_after))`.
    #[must_use]
    pub const fn target_interval(&self) -> Duration {
        self.cadence().min_interval()
    }

    /// Monotonic count of preview frames the governor skipped (cap, shed,
    /// or idle drops alike — `05` §"Preview drop policy").
    #[must_use]
    pub const fn frames_dropped(&self) -> u64 {
        self.preview_frames_dropped
    }

    /// Monotonic count of 60→30 fps shed *entries* (recovery does not count).
    #[must_use]
    pub const fn shed_events(&self) -> u64 {
        self.preview_shed_events
    }
}

impl Default for PreviewCadenceGovernor {
    fn default() -> Self {
        Self::new()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET: u64 = 11_500_000; // Raw-YUV p95 gate.
    fn at(base: Instant, ms: u64) -> Instant {
        base.checked_add(Duration::from_millis(ms))
            .expect("instant")
    }

    #[test]
    fn full_rate_presents_every_frame_until_shed() {
        let mut gov = PreviewCadenceGovernor::new();
        let base = Instant::now();
        assert_eq!(gov.cadence(), PreviewCadence::Hz60);
        // 20 ms spacing (50 fps capture): everything presents, nothing drops.
        for i in 0..10 {
            assert!(gov.on_capture_frame(at(base, i * 20)), "frame {i} dropped");
        }
        assert_eq!(gov.frames_dropped(), 0);
        assert_eq!(gov.shed_events(), 0);
    }

    #[test]
    fn caps_capture_arrival_at_60fps() {
        let mut gov = PreviewCadenceGovernor::new();
        let base = Instant::now();
        // 120 fps arrival (8_333_334 ns spacing) over 2 s: the 60 fps cap
        // presents every 2nd frame → 120 presents, 120 drops.
        let mut presented = 0;
        for i in 0..240u64 {
            let t = base
                .checked_add(Duration::from_nanos(i * 8_333_334))
                .expect("instant");
            if gov.on_capture_frame(t) {
                presented += 1;
            }
        }
        assert_eq!(presented, 120, "60 fps cap over 2 s");
        assert_eq!(gov.frames_dropped(), 120);
        assert_eq!(gov.cadence(), PreviewCadence::Hz60, "cap is not a shed");
        assert_eq!(gov.shed_events(), 0);
    }

    #[test]
    fn sheds_to_30_and_recovers_with_1s_90pct_hysteresis() {
        let mut gov = PreviewCadenceGovernor::new();
        let base = Instant::now();
        // Over budget → shed immediately, one shed event.
        gov.note_gate_sample(base, BUDGET + 1, BUDGET);
        assert_eq!(gov.cadence(), PreviewCadence::Hz30);
        assert_eq!(gov.shed_events(), 1);
        // Re-asserting over budget does not re-count.
        gov.note_gate_sample(at(base, 100), BUDGET + 9_000_000, BUDGET);
        assert_eq!(gov.cadence(), PreviewCadence::Hz30);
        assert_eq!(gov.shed_events(), 1);
        // 95% band: hold, no recovery accrues.
        let band = BUDGET * 95 / 100;
        gov.note_gate_sample(at(base, 200), band, BUDGET);
        assert_eq!(gov.cadence(), PreviewCadence::Hz30);
        // 85%: recovery hold starts now.
        gov.note_gate_sample(at(base, 300), BUDGET * 85 / 100, BUDGET);
        gov.note_gate_sample(at(base, 800), BUDGET * 85 / 100, BUDGET);
        assert_eq!(gov.cadence(), PreviewCadence::Hz30, "0.5 s is not 1 s");
        // A spike back into the band resets the hold.
        gov.note_gate_sample(at(base, 900), band, BUDGET);
        assert_eq!(gov.cadence(), PreviewCadence::Hz30);
        // Fresh 1 s under 90% → recover to 60 (no shed event for recovery).
        gov.note_gate_sample(at(base, 1_000), BUDGET * 85 / 100, BUDGET);
        assert_eq!(
            gov.cadence(),
            PreviewCadence::Hz30,
            "hold restarted at 900 ms"
        );
        gov.note_gate_sample(at(base, 1_901), BUDGET * 85 / 100, BUDGET);
        assert_eq!(gov.cadence(), PreviewCadence::Hz30, "901 ms is not 1 s");
        gov.note_gate_sample(at(base, 2_001), BUDGET * 85 / 100, BUDGET);
        assert_eq!(gov.cadence(), PreviewCadence::Hz60);
        assert_eq!(gov.shed_events(), 1);
        // Shedding again counts a second event.
        gov.note_gate_sample(at(base, 2_500), BUDGET + 1, BUDGET);
        assert_eq!(gov.cadence(), PreviewCadence::Hz30);
        assert_eq!(gov.shed_events(), 2);
    }

    #[test]
    fn idle_1hz_when_unfocused_or_occluded() {
        let mut gov = PreviewCadenceGovernor::new();
        let base = Instant::now();
        gov.set_attention(WindowAttention::Unfocused);
        assert_eq!(gov.cadence(), PreviewCadence::Hz1);
        // 60 fps arrival while idle: only the 1 Hz ticks present.
        let mut presented = 0;
        for i in 0..60 {
            if gov.on_capture_frame(at(base, i * 16)) {
                presented += 1;
            }
        }
        assert!(presented <= 2, "idle presented {presented} frames in 1 s");
        gov.set_attention(WindowAttention::Occluded);
        assert_eq!(gov.cadence(), PreviewCadence::Hz1);
        // Back to focused → straight to 60 (gate was never exceeded).
        gov.set_attention(WindowAttention::Focused);
        assert_eq!(gov.cadence(), PreviewCadence::Hz60);
        assert!(gov.on_capture_frame(at(base, 2_000)));
    }

    #[test]
    fn shed_state_survives_idle_and_hysteresis_pauses_while_unfocused() {
        let mut gov = PreviewCadenceGovernor::new();
        let base = Instant::now();
        gov.note_gate_sample(base, BUDGET + 1, BUDGET);
        assert_eq!(gov.cadence(), PreviewCadence::Hz30);
        // Idle for 5 s — no recovery accrues while unfocused.
        gov.set_attention(WindowAttention::Unfocused);
        assert_eq!(gov.cadence(), PreviewCadence::Hz1);
        for s in 1..=5 {
            gov.note_gate_sample(at(base, 1_000 * s), BUDGET * 50 / 100, BUDGET);
        }
        // Regain focus: the shed is still active → 30 fps, not 60.
        gov.set_attention(WindowAttention::Focused);
        assert_eq!(gov.cadence(), PreviewCadence::Hz30);
        // A 50%-pressure sample starts a fresh hold; 1 s later → 60.
        gov.note_gate_sample(at(base, 6_000), BUDGET * 50 / 100, BUDGET);
        gov.note_gate_sample(at(base, 7_001), BUDGET * 50 / 100, BUDGET);
        assert_eq!(gov.cadence(), PreviewCadence::Hz60);
    }

    #[test]
    fn shed_mode_throttles_to_30fps_and_counters_are_monotonic() {
        let mut gov = PreviewCadenceGovernor::new();
        let base = Instant::now();
        gov.note_gate_sample(base, BUDGET + 1, BUDGET);
        // Realistic 60 fps arrival (16_666_667 ns) in shed mode over 1 s:
        // every 2nd frame presents → 30 presents, 30 drops.
        let mut presented = 0;
        for i in 0..60u64 {
            let t = base
                .checked_add(Duration::from_nanos(i * 16_666_667))
                .expect("instant");
            if gov.on_capture_frame(t) {
                presented += 1;
            }
        }
        assert_eq!(presented, 30, "30 fps shed over 1 s of 60 fps capture");
        assert_eq!(gov.frames_dropped(), 30);
        assert_eq!(gov.target_interval(), PreviewCadence::Hz30.min_interval());
        // Counters never decrease.
        let d = gov.frames_dropped();
        let t = base.checked_add(Duration::from_secs(2)).expect("instant");
        gov.on_capture_frame(t);
        assert!(gov.frames_dropped() >= d);
        assert_eq!(gov.shed_events(), 1);
    }
}
