//! Sink retry backoff state machine (M5 plan Task 4/8): exponential backoff
//! with jitter for `DeviceBusy`/`DeviceLost` sink states, `StopRetrying`
//! cancellation, and the `Retry` output command cadence (spec §6.4/§6.5).
//!
//! Task 1 stub: intentionally empty (YAGNI).
