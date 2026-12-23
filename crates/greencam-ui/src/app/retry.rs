//! Sink retry backoff state machine (M5 plan Task 4, spec §6.4, `05` §5).
//!
//! One shared timer per output sink, driven by wall-clock milliseconds the
//! caller injects (`now_ms`) so every cadence rule is unit-testable without
//! sleeping:
//!
//! * macOS `ProducerNotConnected` and Linux `NeedsSystemInstall` auto-reprobe
//!   on a **fixed 2 s cadence** (plus immediate re-probe on window-focus
//!   regain or `"Check again"`, which the caller models by feeding a fresh
//!   state).
//! * `DeviceBusy` / `DeviceLost` back off **2 s → 5 s → 15 s, capped** —
//!   never a hot loop.
//! * `UiCommand::StopRetrying` → [`SinkRetryTimer::stop`]; `SinkState::Ready`
//!   resets everything.
//!
//! Framework-blind: zero egui imports (`tests/ui_boundary_scan.rs`).

use greencam_core::SinkState;

/// Which retry policy the timer currently runs (or why it is idle).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TimerMode {
    /// No automatic retry armed.
    Idle,
    /// Fixed 2 s cadence (`ProducerNotConnected` / `NeedsSystemInstall`).
    Fixed,
    /// Capped exponential-ish backoff (`DeviceBusy` / `DeviceLost`).
    Backoff,
    /// Cancelled by [`SinkRetryTimer::stop`] (`StopRetrying`); re-arms only
    /// when the sink state *changes* to a retryable one.
    Stopped,
}

/// Coarse state class used for duplicate-suppression: the controller feeds
/// `on_sink_state` on every status poll, and re-feeding the *same* state must
/// never reset an in-flight backoff.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StateKind {
    Ready,
    FixedRetry,
    BackoffRetry,
    NoRetry,
}

fn state_kind(state: &SinkState) -> StateKind {
    match state {
        SinkState::Ready => StateKind::Ready,
        SinkState::ProducerNotConnected | SinkState::NeedsSystemInstall { .. } => {
            StateKind::FixedRetry
        }
        SinkState::DeviceBusy | SinkState::DeviceLost => StateKind::BackoffRetry,
        // PermissionDenied retries only on an explicit Start after the user
        // grants access; GpuDeviceLost rebuilds itself — neither auto-retries.
        SinkState::PermissionDenied { .. } | SinkState::GpuDeviceLost => StateKind::NoRetry,
    }
}

/// The shared per-sink retry timer (spec §6.4). All times are injected
/// milliseconds on one monotonic clock owned by the caller (Task 7's
/// `PipelineSession` supplies it); the timer never reads a real clock.
#[derive(Clone, Debug)]
pub struct SinkRetryTimer {
    mode: TimerMode,
    /// Steps consumed so far in the backoff ladder (capped at
    /// [`BACKOFF_STEPS_MS`](Self::BACKOFF_STEPS_MS) length - 1).
    attempts: usize,
    /// Deadline of the next retry on the caller's clock, if armed.
    next_retry_at_ms: Option<u64>,
    /// Last state class fed in, for duplicate suppression.
    last_kind: Option<StateKind>,
}

impl Default for SinkRetryTimer {
    fn default() -> Self {
        Self::new()
    }
}

impl SinkRetryTimer {
    /// Fixed cadence for `ProducerNotConnected` / `NeedsSystemInstall`
    /// auto-reprobe: 2 s (`05` §5).
    pub const FIXED_CADENCE_MS: u64 = 2_000;
    /// Capped backoff ladder for `DeviceBusy` / `DeviceLost`: 2 s → 5 s →
    /// 15 s, then capped at 15 s (`05` §5, `01` §6 "no hot-loop retry").
    pub const BACKOFF_STEPS_MS: [u64; 3] = [2_000, 5_000, 15_000];

    /// An idle timer (nothing armed, nothing pending).
    #[must_use]
    pub fn new() -> Self {
        Self {
            mode: TimerMode::Idle,
            attempts: 0,
            next_retry_at_ms: None,
            last_kind: None,
        }
    }

    /// Feed the current sink state (call on every status poll; duplicates of
    /// the same state class are suppressed so an in-flight backoff survives).
    /// `now_ms` anchors the first retry deadline on the caller's clock.
    pub fn on_sink_state(&mut self, state: &SinkState, now_ms: u64) {
        let kind = state_kind(state);
        if self.last_kind == Some(kind) {
            // Same state class as the previous feed (status poll): never
            // re-arm, even after `stop()` — only a *changed* state re-arms.
            return;
        }
        // A *changed* state clears a previous stop(): a new failure after the
        // user reconnected (or after Ready) is a new situation.
        self.last_kind = Some(kind);
        match kind {
            StateKind::Ready => {
                self.mode = TimerMode::Idle;
                self.attempts = 0;
                self.next_retry_at_ms = None;
            }
            StateKind::FixedRetry => {
                self.mode = TimerMode::Fixed;
                self.attempts = 0;
                self.next_retry_at_ms = Some(now_ms.saturating_add(Self::FIXED_CADENCE_MS));
            }
            StateKind::BackoffRetry => {
                self.mode = TimerMode::Backoff;
                self.attempts = 0;
                self.next_retry_at_ms = Some(now_ms.saturating_add(Self::BACKOFF_STEPS_MS[0]));
            }
            StateKind::NoRetry => {
                self.mode = TimerMode::Idle;
                self.attempts = 0;
                self.next_retry_at_ms = None;
            }
        }
    }

    /// `UiCommand::StopRetrying`: cancel every pending retry until the sink
    /// state changes to a retryable one again.
    pub fn stop(&mut self) {
        self.mode = TimerMode::Stopped;
        self.attempts = 0;
        self.next_retry_at_ms = None;
    }

    /// `true` while a retry is armed (drives the `Stop retrying` CTA and the
    /// `"retrying in Ns"` countdown, ui-ux §4.1/§4.2).
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(self.mode, TimerMode::Fixed | TimerMode::Backoff)
            && self.next_retry_at_ms.is_some()
    }

    /// Next retry deadline on the caller's clock, if armed.
    #[must_use]
    pub fn next_retry_at_ms(&self) -> Option<u64> {
        self.next_retry_at_ms
    }

    /// Poll for a due retry. Returns `true` exactly once per deadline and
    /// advances the ladder: fixed cadence re-arms at `now + 2 s`; backoff
    /// advances 2 s → 5 s → 15 s and stays capped at 15 s.
    pub fn retry_due(&mut self, now_ms: u64) -> bool {
        let Some(due) = self.next_retry_at_ms else {
            return false;
        };
        if !matches!(self.mode, TimerMode::Fixed | TimerMode::Backoff) || now_ms < due {
            return false;
        }
        let delay = match self.mode {
            TimerMode::Fixed => Self::FIXED_CADENCE_MS,
            TimerMode::Backoff => {
                // `attempts` counts steps already *scheduled* (arming used
                // step 0), so advance first and take the next rung's delay.
                self.attempts = (self.attempts + 1).min(Self::BACKOFF_STEPS_MS.len() - 1);
                Self::BACKOFF_STEPS_MS[self.attempts]
            }
            TimerMode::Idle | TimerMode::Stopped => return false,
        };
        self.next_retry_at_ms = Some(now_ms.saturating_add(delay));
        true
    }

    /// Whole seconds until the next retry (ceil), for the `"retrying in Ns"`
    /// countdown — `None` when idle or stopped.
    #[must_use]
    pub fn seconds_until_retry(&self, now_ms: u64) -> Option<u32> {
        let due = self.next_retry_at_ms?;
        if !self.is_active() {
            return None;
        }
        Some(due.saturating_sub(now_ms).div_ceil(1_000) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy() -> SinkState {
        SinkState::DeviceBusy
    }

    #[test]
    fn backoff_ladder_is_2s_5s_15s_capped_and_never_below_2s() {
        let mut timer = SinkRetryTimer::new();
        timer.on_sink_state(&busy(), 0);
        assert!(timer.is_active());
        assert_eq!(timer.next_retry_at_ms(), Some(2_000));
        assert!(!timer.retry_due(1_999), "not due a millisecond early");
        assert!(timer.retry_due(2_000), "first retry at +2 s");
        assert_eq!(timer.next_retry_at_ms(), Some(7_000), "then +5 s");
        assert!(timer.retry_due(7_000), "second retry");
        assert_eq!(timer.next_retry_at_ms(), Some(22_000), "then +15 s");
        assert!(timer.retry_due(22_000), "third retry");
        assert_eq!(timer.next_retry_at_ms(), Some(37_000), "capped at +15 s");
        // Every gap between successive due-times is >= 2 s (no hot loop).
        let gaps = [2_000, 5_000, 15_000, 15_000];
        let mut prev = 0;
        for (i, due) in [2_000, 7_000, 22_000, 37_000].into_iter().enumerate() {
            assert!(due - prev >= SinkRetryTimer::FIXED_CADENCE_MS);
            assert_eq!(due - prev, gaps[i]);
            prev = due;
        }
        assert_eq!(timer.seconds_until_retry(35_000), Some(2));
    }

    #[test]
    fn device_lost_uses_the_same_backoff_as_device_busy() {
        let mut timer = SinkRetryTimer::new();
        timer.on_sink_state(&SinkState::DeviceLost, 100);
        assert_eq!(timer.next_retry_at_ms(), Some(2_100));
        assert!(timer.retry_due(2_100));
        assert_eq!(timer.next_retry_at_ms(), Some(7_100));
    }

    #[test]
    fn fixed_2s_cadence_for_producer_not_connected_and_needs_system_install() {
        for state in [
            SinkState::ProducerNotConnected,
            SinkState::NeedsSystemInstall {
                remediation: std::borrow::Cow::Borrowed(""),
            },
        ] {
            let mut timer = SinkRetryTimer::new();
            timer.on_sink_state(&state, 0);
            assert!(timer.is_active());
            assert_eq!(timer.next_retry_at_ms(), Some(2_000));
            assert!(timer.retry_due(2_000));
            assert_eq!(timer.next_retry_at_ms(), Some(4_000), "fixed, not backoff");
            assert!(timer.retry_due(4_000));
            assert_eq!(timer.next_retry_at_ms(), Some(6_000));
        }
    }

    #[test]
    fn repeated_same_state_does_not_reset_an_inflight_backoff() {
        let mut timer = SinkRetryTimer::new();
        timer.on_sink_state(&busy(), 0);
        assert!(timer.retry_due(2_000));
        // Status polls keep reporting DeviceBusy — deadline must survive.
        for _ in 0..5 {
            timer.on_sink_state(&busy(), 2_500);
        }
        assert_eq!(timer.next_retry_at_ms(), Some(7_000));
    }

    #[test]
    fn stop_cancels_until_the_state_changes() {
        let mut timer = SinkRetryTimer::new();
        timer.on_sink_state(&busy(), 0);
        timer.stop();
        assert!(!timer.is_active());
        assert_eq!(timer.next_retry_at_ms(), None);
        assert_eq!(timer.seconds_until_retry(0), None);
        for now in [2_000, 10_000, 60_000] {
            assert!(!timer.retry_due(now));
        }
        // Same state after stop stays stopped…
        timer.on_sink_state(&busy(), 60_000);
        assert!(!timer.is_active());
        // …but a state change re-arms (reconnect → busy again).
        timer.on_sink_state(&SinkState::Ready, 60_000);
        timer.on_sink_state(&busy(), 61_000);
        assert!(timer.is_active());
        assert_eq!(timer.next_retry_at_ms(), Some(63_000));
    }

    #[test]
    fn ready_resets_the_ladder() {
        let mut timer = SinkRetryTimer::new();
        timer.on_sink_state(&busy(), 0);
        assert!(timer.retry_due(2_000));
        assert!(timer.retry_due(7_000));
        timer.on_sink_state(&SinkState::Ready, 8_000);
        assert!(!timer.is_active());
        assert_eq!(timer.next_retry_at_ms(), None);
        // A fresh failure starts the ladder over at 2 s.
        timer.on_sink_state(&busy(), 9_000);
        assert_eq!(timer.next_retry_at_ms(), Some(11_000));
        assert!(timer.retry_due(11_000));
        assert_eq!(
            timer.next_retry_at_ms(),
            Some(16_000),
            "back at +5 s, not +15 s"
        );
    }

    #[test]
    fn permission_denied_and_gpu_device_lost_never_auto_retry() {
        for state in [
            SinkState::PermissionDenied {
                denied_by: greencam_core::DeniedBy::Consent,
                remediation: std::borrow::Cow::Borrowed(""),
            },
            SinkState::GpuDeviceLost,
        ] {
            let mut timer = SinkRetryTimer::new();
            timer.on_sink_state(&state, 0);
            assert!(!timer.is_active());
            assert!(!timer.retry_due(10_000_000));
        }
    }

    #[test]
    fn countdown_seconds_round_up() {
        let mut timer = SinkRetryTimer::new();
        timer.on_sink_state(&busy(), 0);
        assert_eq!(timer.seconds_until_retry(0), Some(2));
        assert_eq!(timer.seconds_until_retry(1_400), Some(1));
        assert_eq!(timer.seconds_until_retry(2_000), Some(0));
    }
}
