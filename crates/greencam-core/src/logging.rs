//! Zero-dependency, lock-free-gated structured logging for GreenCam v2.
//!
//! Design goals:
//! - **Zero runtime overhead when Disabled (default)**: [`is_enabled`] performs
//!   a single `Relaxed` atomic load + bitwise test before evaluating
//!   `format_args!`. When Disabled, zero formatting, zero allocations, zero
//!   locks, and zero buffered entries occur.
//! - **Typed channels and levels**: [`LogChannel`] and [`LogLevel`] pack into a
//!   single `AtomicU32` bitmask for atomic, tear-free runtime toggling from UI
//!   controls.
//! - **Optional terminal output**: silent by default; opt-in via the
//!   `GREENCAM_LOG` environment variable (called once at startup via
//!   [`init_from_env`]).
//! - **Bounded memory**: in-memory UI buffer caps at [`MAX_LOG_ENTRIES`] and
//!   evicts oldest entries; [`set_enabled(false)`](set_enabled) clears all
//!   buffered entries immediately.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Maximum number of log entries retained in the in-app ring buffer.
pub const MAX_LOG_ENTRIES: usize = 1000;

/// Severity level for GreenCam log events.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum LogLevel {
    Error = 0,
    Info = 1,
    Debug = 2,
}

impl LogLevel {
    /// All levels in UI display order.
    pub const ALL: [Self; 3] = [Self::Error, Self::Info, Self::Debug];

    /// Default level mask when UI logging is enabled (`Error | Info`, `Debug` off).
    pub const DEFAULT_MASK: u32 = Self::Error.bit() | Self::Info.bit();

    /// All levels enabled mask.
    pub const ALL_MASK: u32 = Self::Error.bit() | Self::Info.bit() | Self::Debug.bit();

    /// Bit position inside the packed state word (bits 1..=3).
    #[must_use]
    pub const fn bit(self) -> u32 {
        1u32 << (1 + self as u32)
    }

    /// Short uppercase ASCII tag for formatted log lines.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
        }
    }

    /// Cumulative threshold mask (`Error` -> Error; `Info` -> Error|Info; `Debug` -> All).
    #[must_use]
    pub const fn threshold_mask(self) -> u32 {
        match self {
            Self::Error => Self::Error.bit(),
            Self::Info => Self::Error.bit() | Self::Info.bit(),
            Self::Debug => Self::ALL_MASK,
        }
    }

    fn parse_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "error" | "err" => Some(Self::Error),
            "info" | "warn" | "warning" => Some(Self::Info),
            "debug" | "trace" | "verbose" => Some(Self::Debug),
            _ => None,
        }
    }
}

/// Source subsystem channel for GreenCam log events.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum LogChannel {
    Ai = 0,
    Gpu = 1,
    Io = 2,
    Plugin = 3,
    Ui = 4,
    Ort = 5,
    PluginGuest = 6,
}

impl LogChannel {
    /// All channels in UI display order.
    pub const ALL: [Self; 7] = [
        Self::Ai,
        Self::Gpu,
        Self::Io,
        Self::Plugin,
        Self::Ui,
        Self::Ort,
        Self::PluginGuest,
    ];

    /// Default channel mask when UI logging is enabled: all app channels ON,
    /// while noisy/developer-only channels (`Ort`, `PluginGuest`) stay OFF.
    pub const DEFAULT_MASK: u32 =
        Self::Ai.bit() | Self::Gpu.bit() | Self::Io.bit() | Self::Plugin.bit() | Self::Ui.bit();

    /// All channels enabled mask.
    pub const ALL_MASK: u32 = Self::DEFAULT_MASK | Self::Ort.bit() | Self::PluginGuest.bit();

    /// Bit position inside the packed state word (bits 8..=14).
    #[must_use]
    pub const fn bit(self) -> u32 {
        1u32 << (8 + self as u32)
    }

    /// Short lowercase ASCII identifier used in formatted log lines and `GREENCAM_LOG`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ai => "ai",
            Self::Gpu => "gpu",
            Self::Io => "io",
            Self::Plugin => "plugin",
            Self::Ui => "ui",
            Self::Ort => "ort",
            Self::PluginGuest => "plugin-guest",
        }
    }

    fn parse_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "ai" | "greencam-ai" => Some(Self::Ai),
            "gpu" | "greencam-gpu" => Some(Self::Gpu),
            "io" | "greencam-io" => Some(Self::Io),
            "plugin" | "plugins" | "greencam-plugin" => Some(Self::Plugin),
            "ui" | "greencam-ui" => Some(Self::Ui),
            "ort" | "onnxruntime" => Some(Self::Ort),
            "plugin-guest" | "plugin_guest" | "guest" => Some(Self::PluginGuest),
            _ => None,
        }
    }
}

/// Bit 0 of [`UI_STATE`] marks whether UI log collection is enabled.
const UI_ENABLED_BIT: u32 = 1u32 << 0;

/// Packed UI collector state:
/// - Bit 0: enabled (0 = disabled by default)
/// - Bits 1..=3: active [`LogLevel`] bitmask (default: `Error | Info`)
/// - Bits 8..=13: active [`LogChannel`] bitmask (default: app channels, `Ort` off)
static UI_STATE: AtomicU32 = AtomicU32::new(LogLevel::DEFAULT_MASK | LogChannel::DEFAULT_MASK);

/// Packed per-channel stderr mirror bitmask (`0` = completely silent by default).
/// Each channel occupies 3 bits (Error/Info/Debug) starting at `channel as u32 * 3`.
/// 6 channels × 3 bits = 18 bits, fitting inside one `AtomicU32`.
static STDERR_STATE: AtomicU32 = AtomicU32::new(0);

/// Monotonic generation bumped on every log append, clear, or disable-clear.
/// Allows the UI to skip rebuilding display strings on quiet frames with one atomic load.
static LOG_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Monotonic entry sequence counter.
static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Process-local monotonic epoch for relative log timestamps.
static START_TIME: OnceLock<Instant> = OnceLock::new();

/// Bounded in-app log ring buffer. Never allocated or touched while disabled.
static LOG_RING: OnceLock<Mutex<VecDeque<LogEntry>>> = OnceLock::new();

/// One collected log entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogEntry {
    pub seq: u64,
    pub elapsed_ms: u64,
    pub level: LogLevel,
    pub channel: LogChannel,
    pub message: String,
}

impl LogEntry {
    /// Formats this entry as a single human-readable ASCII line.
    #[must_use]
    pub fn format_line(&self) -> String {
        let secs = self.elapsed_ms / 1000;
        let ms = self.elapsed_ms % 1000;
        format!(
            "[{secs:>4}.{ms:03}s] [{:<5}] [{}] {}",
            self.level.tag(),
            self.channel.as_str(),
            self.message
        )
    }
}

/// Current snapshot of UI log collector controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LogConfigSnapshot {
    pub enabled: bool,
    pub level_mask: u32,
    pub channel_mask: u32,
}

impl LogConfigSnapshot {
    #[must_use]
    pub const fn level_enabled(self, level: LogLevel) -> bool {
        (self.level_mask & level.bit()) != 0
    }

    #[must_use]
    pub const fn channel_enabled(self, channel: LogChannel) -> bool {
        (self.channel_mask & channel.bit()) != 0
    }
}

#[inline]
const fn stderr_bit(channel: LogChannel, level: LogLevel) -> u32 {
    1u32 << ((channel as u32) * 3 + (level as u32))
}

#[inline]
const fn stderr_channel_threshold_bits(channel: LogChannel, max_level: LogLevel) -> u32 {
    let base = (channel as u32) * 3;
    match max_level {
        LogLevel::Error => 0b001u32 << base,
        LogLevel::Info => 0b011u32 << base,
        LogLevel::Debug => 0b111u32 << base,
    }
}

fn ring() -> &'static Mutex<VecDeque<LogEntry>> {
    LOG_RING.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn elapsed_ms() -> u64 {
    let start = START_TIME.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Parses a `GREENCAM_LOG` specification into the packed `STDERR_STATE` mask.
///
/// Supported forms (comma-separated, case-insensitive):
/// - Global threshold: `"error"`, `"info"`, `"debug"` (applies to all app channels; excludes `ort`).
/// - `"all"` / `"all=debug"`: applies to all channels including `ort`.
/// - Per-channel threshold: `"ai=debug,gpu=info,ort=error"`.
/// - `"off"` / `"none"` / `""`: completely silent (`0`).
#[must_use]
pub fn parse_env_filter(spec: &str) -> u32 {
    let trimmed = spec.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("off")
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed == "0"
    {
        return 0;
    }

    let mut mask = 0u32;
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            continue;
        }
        if let Some((lhs, rhs)) = token.split_once('=') {
            let lhs = lhs.trim();
            let rhs = rhs.trim();
            if rhs.eq_ignore_ascii_case("off") || rhs.eq_ignore_ascii_case("none") {
                if lhs.eq_ignore_ascii_case("all") || lhs == "*" {
                    mask = 0;
                } else if let Some(ch) = LogChannel::parse_token(lhs) {
                    mask &= !(0b111u32 << ((ch as u32) * 3));
                }
                continue;
            }
            let Some(level) = LogLevel::parse_token(rhs) else {
                continue;
            };
            if lhs.eq_ignore_ascii_case("all") || lhs == "*" {
                for ch in LogChannel::ALL {
                    mask &= !(0b111u32 << ((ch as u32) * 3));
                    mask |= stderr_channel_threshold_bits(ch, level);
                }
            } else if let Some(ch) = LogChannel::parse_token(lhs) {
                mask &= !(0b111u32 << ((ch as u32) * 3));
                mask |= stderr_channel_threshold_bits(ch, level);
            }
        } else if token.eq_ignore_ascii_case("all") || token == "*" {
            for ch in LogChannel::ALL {
                mask |= stderr_channel_threshold_bits(ch, LogLevel::Debug);
            }
        } else if let Some(level) = LogLevel::parse_token(token) {
            for ch in LogChannel::ALL {
                if !matches!(ch, LogChannel::Ort | LogChannel::PluginGuest) {
                    mask |= stderr_channel_threshold_bits(ch, level);
                }
            }
        } else if let Some(ch) = LogChannel::parse_token(token) {
            mask |= stderr_channel_threshold_bits(ch, LogLevel::Info);
        }
    }
    mask
}

/// Initializes optional terminal `stderr` logging from `GREENCAM_LOG` (and
/// legacy `GREENCAM_ORT_LOG` for the `Ort` channel).
///
/// Safe to call once at startup; if neither env var is set, `stderr` remains
/// completely silent.
pub fn init_from_env() {
    let mut mask = std::env::var("GREENCAM_LOG")
        .ok()
        .map(|v| parse_env_filter(&v))
        .unwrap_or(0);
    if let Ok(ort_val) = std::env::var("GREENCAM_ORT_LOG") {
        if let Some(level) = parse_ort_env_level(&ort_val) {
            mask |= stderr_channel_threshold_bits(LogChannel::Ort, level);
        }
    }
    STDERR_STATE.store(mask, Ordering::Release);
}

fn parse_ort_env_level(val: &str) -> Option<LogLevel> {
    match val.trim().to_ascii_lowercase().as_str() {
        "verbose" | "debug" | "0" => Some(LogLevel::Debug),
        "info" | "warning" | "warn" | "1" | "2" => Some(LogLevel::Info),
        "error" | "3" => Some(LogLevel::Error),
        _ => None,
    }
}

/// Fast-path gate checked by [`gc_log!`], [`gc_error!`], [`gc_info!`], and [`gc_debug!`].
///
/// Returns `true` if either the UI collector or the opt-in `GREENCAM_LOG`
/// stderr sink will accept `(channel, level)`.
#[inline]
#[must_use]
pub fn is_enabled(channel: LogChannel, level: LogLevel) -> bool {
    is_ui_enabled(channel, level) || is_stderr_enabled(channel, level)
}

/// Returns `true` when the in-app UI log collector will record `(channel, level)`.
#[inline]
#[must_use]
pub fn is_ui_enabled(channel: LogChannel, level: LogLevel) -> bool {
    let bits = UI_STATE.load(Ordering::Relaxed);
    let required = UI_ENABLED_BIT | level.bit() | channel.bit();
    (bits & required) == required
}

/// Returns `true` when the opt-in `GREENCAM_LOG` stderr sink will print `(channel, level)`.
#[inline]
#[must_use]
pub fn is_stderr_enabled(channel: LogChannel, level: LogLevel) -> bool {
    let bits = STDERR_STATE.load(Ordering::Relaxed);
    (bits & stderr_bit(channel, level)) != 0
}

/// Returns whether UI log collection is currently enabled.
#[inline]
#[must_use]
pub fn ui_enabled() -> bool {
    (UI_STATE.load(Ordering::Relaxed) & UI_ENABLED_BIT) != 0
}

/// Returns a consistent snapshot of the current UI log configuration.
#[must_use]
pub fn config_snapshot() -> LogConfigSnapshot {
    let bits = UI_STATE.load(Ordering::Relaxed);
    LogConfigSnapshot {
        enabled: (bits & UI_ENABLED_BIT) != 0,
        level_mask: bits & LogLevel::ALL_MASK,
        channel_mask: bits & LogChannel::ALL_MASK,
    }
}

/// Enables or disables in-app UI log collection.
///
/// Disabling clears all buffered entries immediately so Disabled mode retains
/// zero collected logs and performs zero collection.
pub fn set_enabled(enabled: bool) {
    if enabled {
        UI_STATE.fetch_or(UI_ENABLED_BIT, Ordering::AcqRel);
    } else {
        UI_STATE.fetch_and(!UI_ENABLED_BIT, Ordering::AcqRel);
        clear();
    }
}

/// Toggles one severity level filter for in-app UI log collection.
pub fn set_level_enabled(level: LogLevel, enabled: bool) {
    if enabled {
        UI_STATE.fetch_or(level.bit(), Ordering::AcqRel);
    } else {
        UI_STATE.fetch_and(!level.bit(), Ordering::AcqRel);
    }
}

/// Toggles one source channel filter for in-app UI log collection.
pub fn set_channel_enabled(channel: LogChannel, enabled: bool) {
    if enabled {
        UI_STATE.fetch_or(channel.bit(), Ordering::AcqRel);
    } else {
        UI_STATE.fetch_and(!channel.bit(), Ordering::AcqRel);
    }
}

/// Clears all buffered entries in the in-app log ring and releases capacity.
pub fn clear() {
    if let Some(lock) = LOG_RING.get() {
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
        guard.shrink_to_fit();
    }
    LOG_GENERATION.fetch_add(1, Ordering::Release);
}

/// Monotonic generation counter for the in-app log ring.
#[inline]
#[must_use]
pub fn generation() -> u64 {
    LOG_GENERATION.load(Ordering::Acquire)
}

/// Returns the most verbose active level for `channel` across both UI and stderr sinks,
/// or `None` when `channel` is completely disabled. Used by native bridges like ORT to
/// set their C++ verbosity floor dynamically.
#[must_use]
pub fn max_active_level_for(channel: LogChannel) -> Option<LogLevel> {
    if is_enabled(channel, LogLevel::Debug) {
        Some(LogLevel::Debug)
    } else if is_enabled(channel, LogLevel::Info) {
        Some(LogLevel::Info)
    } else if is_enabled(channel, LogLevel::Error) {
        Some(LogLevel::Error)
    } else {
        None
    }
}

/// Emits one formatted log record. Callers should prefer [`gc_error!`],
/// [`gc_info!`], [`gc_debug!`], or [`gc_log!`] so formatting arguments are
/// skipped when disabled.
pub fn emit(channel: LogChannel, level: LogLevel, args: fmt::Arguments<'_>) {
    let ui_on = is_ui_enabled(channel, level);
    let stderr_on = is_stderr_enabled(channel, level);
    if !ui_on && !stderr_on {
        return;
    }

    // Format outside any lock to keep critical sections minimal.
    let message = fmt::format(args);
    let ms = elapsed_ms();

    if stderr_on {
        let secs = ms / 1000;
        let rem = ms % 1000;
        eprintln!(
            "[{secs:>4}.{rem:03}s] [{:<5}] [{}] {message}",
            level.tag(),
            channel.as_str()
        );
    }

    if ui_on {
        let entry = LogEntry {
            seq: NEXT_SEQ.fetch_add(1, Ordering::Relaxed),
            elapsed_ms: ms,
            level,
            channel,
            message,
        };
        let mut guard = ring().lock().unwrap_or_else(|e| e.into_inner());
        // Re-check UI enabled under lock in case `set_enabled(false)` raced in.
        if (UI_STATE.load(Ordering::Acquire) & UI_ENABLED_BIT) == 0 {
            return;
        }
        if guard.len() >= MAX_LOG_ENTRIES {
            guard.pop_front();
        }
        guard.push_back(entry);
        drop(guard);
        LOG_GENERATION.fetch_add(1, Ordering::Release);
    }
}

/// Returns `(generation, entries)` for inspection/testing.
#[must_use]
pub fn snapshot_entries() -> (u64, Vec<LogEntry>) {
    let gen = generation();
    let Some(lock) = LOG_RING.get() else {
        return (gen, Vec::new());
    };
    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    (gen, guard.iter().cloned().collect())
}

/// Returns `(generation, joined_text)` formatted for the UI log view.
#[must_use]
pub fn snapshot_text() -> (u64, String) {
    let gen = generation();
    let Some(lock) = LOG_RING.get() else {
        return (gen, String::new());
    };
    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = String::with_capacity(guard.len().saturating_mul(72));
    for (idx, entry) in guard.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&entry.format_line());
    }
    (gen, out)
}

/// Emits a log record if `(channel, level)` is enabled; skips evaluating arguments otherwise.
#[macro_export]
macro_rules! gc_log {
    ($channel:expr, $level:expr, $($arg:tt)+) => {{
        let __gc_ch: $crate::logging::LogChannel = $channel;
        let __gc_lvl: $crate::logging::LogLevel = $level;
        if $crate::logging::is_enabled(__gc_ch, __gc_lvl) {
            $crate::logging::emit(__gc_ch, __gc_lvl, format_args!($($arg)+));
        }
    }};
}

/// Emits an `Error`-level log record on `channel`.
#[macro_export]
macro_rules! gc_error {
    ($channel:expr, $($arg:tt)+) => {
        $crate::gc_log!($channel, $crate::logging::LogLevel::Error, $($arg)+)
    };
}

/// Emits an `Info`-level log record on `channel`.
#[macro_export]
macro_rules! gc_info {
    ($channel:expr, $($arg:tt)+) => {
        $crate::gc_log!($channel, $crate::logging::LogLevel::Info, $($arg)+)
    };
}

/// Emits a `Debug`-level log record on `channel`.
#[macro_export]
macro_rules! gc_debug {
    ($channel:expr, $($arg:tt)+) => {
        $crate::gc_log!($channel, $crate::logging::LogLevel::Debug, $($arg)+)
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Serializes tests that touch the process-global logging state.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_defaults() {
        STDERR_STATE.store(0, Ordering::SeqCst);
        UI_STATE.store(
            LogLevel::DEFAULT_MASK | LogChannel::DEFAULT_MASK,
            Ordering::SeqCst,
        );
        clear();
    }

    #[test]
    fn disabled_by_default_skips_argument_evaluation_and_collects_nothing() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_defaults();

        assert!(!ui_enabled());
        assert!(!is_enabled(LogChannel::Ai, LogLevel::Error));
        assert!(!is_enabled(LogChannel::Ui, LogLevel::Info));

        let evals = AtomicUsize::new(0);
        let expensive = || {
            evals.fetch_add(1, Ordering::SeqCst);
            "expensive"
        };
        crate::gc_error!(LogChannel::Ai, "boom: {}", expensive());
        crate::gc_info!(LogChannel::Ui, "hello: {}", expensive());
        crate::gc_debug!(LogChannel::Gpu, "dbg: {}", expensive());

        assert_eq!(evals.load(Ordering::SeqCst), 0);
        assert!(snapshot_entries().1.is_empty());
    }

    #[test]
    fn default_enabled_filters_match_spec_and_disable_clears_buffer() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_defaults();

        set_enabled(true);
        let cfg = config_snapshot();
        assert!(cfg.enabled);
        assert!(cfg.level_enabled(LogLevel::Error));
        assert!(cfg.level_enabled(LogLevel::Info));
        assert!(!cfg.level_enabled(LogLevel::Debug));
        for ch in [
            LogChannel::Ai,
            LogChannel::Gpu,
            LogChannel::Io,
            LogChannel::Plugin,
            LogChannel::Ui,
        ] {
            assert!(cfg.channel_enabled(ch));
        }
        assert!(!cfg.channel_enabled(LogChannel::Ort));
        assert!(!cfg.channel_enabled(LogChannel::PluginGuest));

        crate::gc_error!(LogChannel::Ai, "err-ai");
        crate::gc_info!(LogChannel::Gpu, "info-gpu");
        crate::gc_debug!(LogChannel::Ui, "debug-ui-filtered");
        crate::gc_error!(LogChannel::Ort, "ort-filtered");

        let (_, entries) = snapshot_entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].channel, LogChannel::Ai);
        assert_eq!(entries[0].level, LogLevel::Error);
        assert_eq!(entries[0].message, "err-ai");
        assert_eq!(entries[1].channel, LogChannel::Gpu);
        assert_eq!(entries[1].level, LogLevel::Info);
        assert_eq!(entries[1].message, "info-gpu");

        // Toggling Debug and Ort on starts collecting them live.
        set_level_enabled(LogLevel::Debug, true);
        set_channel_enabled(LogChannel::Ort, true);
        crate::gc_debug!(LogChannel::Ort, "ort-verbose");
        let (gen_before, entries) = snapshot_entries();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[2].channel, LogChannel::Ort);
        assert_eq!(entries[2].level, LogLevel::Debug);

        // Disabling clears all buffered logs and stops collection immediately.
        set_enabled(false);
        let (gen_after, entries_after) = snapshot_entries();
        assert!(gen_after > gen_before);
        assert!(entries_after.is_empty());
        crate::gc_error!(LogChannel::Ai, "ignored-after-disable");
        assert!(snapshot_entries().1.is_empty());
    }

    #[test]
    fn ring_buffer_evicts_oldest_past_capacity() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_defaults();
        set_enabled(true);

        for i in 0..(MAX_LOG_ENTRIES + 5) {
            crate::gc_info!(LogChannel::Ui, "line-{i}");
        }
        let (_, entries) = snapshot_entries();
        assert_eq!(entries.len(), MAX_LOG_ENTRIES);
        assert_eq!(entries[0].message, "line-5");
        assert_eq!(
            entries[MAX_LOG_ENTRIES - 1].message,
            format!("line-{}", MAX_LOG_ENTRIES + 4)
        );
        reset_defaults();
    }

    #[test]
    fn parse_env_filter_supports_global_per_channel_and_off() {
        assert_eq!(parse_env_filter(""), 0);
        assert_eq!(parse_env_filter("off"), 0);
        assert_eq!(parse_env_filter("none"), 0);

        let info_mask = parse_env_filter("info");
        assert_ne!(info_mask & stderr_bit(LogChannel::Ai, LogLevel::Error), 0);
        assert_ne!(info_mask & stderr_bit(LogChannel::Ai, LogLevel::Info), 0);
        assert_eq!(info_mask & stderr_bit(LogChannel::Ai, LogLevel::Debug), 0);
        assert_eq!(info_mask & stderr_bit(LogChannel::Ort, LogLevel::Error), 0);
        assert_eq!(
            info_mask & stderr_bit(LogChannel::PluginGuest, LogLevel::Error),
            0
        );

        let scoped = parse_env_filter("ai=debug,gpu=error,ort=info,plugin-guest=debug");
        assert_ne!(scoped & stderr_bit(LogChannel::Ai, LogLevel::Debug), 0);
        assert_ne!(scoped & stderr_bit(LogChannel::Gpu, LogLevel::Error), 0);
        assert_eq!(scoped & stderr_bit(LogChannel::Gpu, LogLevel::Info), 0);
        assert_ne!(scoped & stderr_bit(LogChannel::Ort, LogLevel::Info), 0);
        assert_eq!(scoped & stderr_bit(LogChannel::Ort, LogLevel::Debug), 0);
        assert_ne!(
            scoped & stderr_bit(LogChannel::PluginGuest, LogLevel::Debug),
            0
        );
        assert_eq!(scoped & stderr_bit(LogChannel::Ui, LogLevel::Error), 0);

        let all_debug = parse_env_filter("all=debug");
        for ch in LogChannel::ALL {
            for lvl in LogLevel::ALL {
                assert_ne!(all_debug & stderr_bit(ch, lvl), 0);
            }
        }
    }

    #[test]
    fn max_active_level_reflects_ui_and_stderr_sinks() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_defaults();

        assert_eq!(max_active_level_for(LogChannel::Ort), None);
        set_enabled(true);
        assert_eq!(max_active_level_for(LogChannel::Ort), None);
        set_channel_enabled(LogChannel::Ort, true);
        assert_eq!(max_active_level_for(LogChannel::Ort), Some(LogLevel::Info));
        set_level_enabled(LogLevel::Debug, true);
        assert_eq!(max_active_level_for(LogChannel::Ort), Some(LogLevel::Debug));
        set_enabled(false);
        assert_eq!(max_active_level_for(LogChannel::Ort), None);
    }

    #[test]
    fn snapshot_text_formats_lines_and_clear_empties() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_defaults();
        set_enabled(true);

        crate::gc_info!(LogChannel::Plugin, "loaded tint-color");
        let (g1, text) = snapshot_text();
        assert!(text.contains("[INFO ] [plugin] loaded tint-color"));
        clear();
        let (g2, empty) = snapshot_text();
        assert!(g2 > g1);
        assert!(empty.is_empty());
        reset_defaults();
    }
}
