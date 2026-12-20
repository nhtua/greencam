//! [`StrKey`] — string keys for the `StringTable` (M5 spec §6.3/§6.4).
//!
//! Defined here (M5 Task 1) to break the `view_model.rs` ↔ `i18n.rs` DAG
//! circularity: both modules may depend on this leaf, never on each other.
//!
//! Task 4 (`app/i18n.rs`) completes the vocabulary with the 7 × 3
//! `(SinkState, DeniedBy, HostPlatform)` remediation keys and every
//! panel/widget label (byte-for-byte strings from `01` §6 / `05` §5). The
//! variants below are the ones already named verbatim in the M5 spec; keep
//! additions additive.

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StrKey {
    /// Linux `"Command failed?"` troubleshooting disclosure (spec §6.4).
    CommandFailedTroubleshooting,
    /// One-time dismissible browser-cache advisory toast (spec §6.4).
    BrowserCacheAdvisory,
}
