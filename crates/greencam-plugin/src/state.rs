//! Frozen 4-variant plugin lifecycle state and diagnostics (spec.md §5.1, `03` §7, AM-4).
//!
//! `DeniedBy` is NEVER used here — it is reserved strictly for OS permission
//! policies (AM-2). No serde derives: this is host-internal telemetry, not wire format.

use std::fmt;

use greencam_core::CapabilityId;

/// Frozen 4-variant plugin lifecycle state surfaced to the UI (`03` §7, AM-4).
/// `DeniedBy` is NEVER used here (reserved strictly for OS permission policies, AM-2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PluginState {
    Enabled,
    Disabled,
    Trapped,
    Rejected(RejectionReason),
}

/// Why a plugin was rejected at load time. Every variant renders a concise
/// machine-stable `Display` prefix (`api_version`, `shader_lint`,
/// `capability_unavailable`, `asset_budget`, `manifest_invalid`,
/// `tier2_unavailable`, `wasm_invalid`) so UI and tests match `03` §2/§6–§7 cleanly.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RejectionReason {
    /// Exact `api_version != HOST_API_VERSION` mismatch (`03` §2, AM-4 — no conversion).
    ApiVersion { found: u32, expected: u32 },
    /// Load-time `naga` parse, validation, loop-lint, or binding violation (`AM-21`).
    ShaderLint(String),
    /// Unknown or unavailable capability in `requires[]`.
    CapabilityUnavailable(String),
    /// Exceeded trust-tier asset count, shader pass count, or byte ceiling (`03` §6, `AM-6`).
    AssetBudget(String),
    /// Malformed TOML, unknown key, invalid `id`, out-of-range default, duplicate `id`, or path traversal (`03` §2).
    ManifestInvalid(String),
    /// Package declares `wasm = "..."` (Tier 2 interactive `wasmi`), which lands in M7 (v2.1).
    Tier2Unavailable,
    /// Invalid Tier-2 `.wasm` binary, forbidden import, missing/mismatched export, or cap violation.
    WasmInvalid(String),
}

impl fmt::Display for RejectionReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApiVersion { found, expected } => {
                write!(f, "api_version: found {found}, expected {expected}")
            }
            Self::ShaderLint(msg) => write!(f, "shader_lint: {msg}"),
            Self::CapabilityUnavailable(cap) => {
                write!(f, "capability_unavailable: {cap}")
            }
            Self::AssetBudget(msg) => write!(f, "asset_budget: {msg}"),
            Self::ManifestInvalid(msg) => write!(f, "manifest_invalid: {msg}"),
            Self::Tier2Unavailable => write!(f, "tier2_unavailable"),
            Self::WasmInvalid(msg) => write!(f, "wasm_invalid: {msg}"),
        }
    }
}

/// Plugin execution tier (`03` §2). M4 loads only `Tier1Declarative`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PluginTier {
    Tier1Declarative,
    Tier2Wasm,
}

/// Read-only telemetry for the M5 UI Diagnostics panel (`05` §4).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PluginDiagnostics {
    pub plugin_id: String,
    pub state: PluginState,
    pub tier: PluginTier,
    pub trusted: bool,
    pub trapped_count: u64,
    pub uniform_overrun_count: u64,
    pub last_trap_reason: Option<String>,
}

/// Frozen capability table for `requires[]` strings (spec.md §5.2, line 287).
/// Unknown names map to `RejectionReason::CapabilityUnavailable`.
pub fn capability_from_name(name: &str) -> Option<CapabilityId> {
    match name {
        "matting" => Some(CapabilityId::Matting),
        "hands" => Some(CapabilityId::Hands),
        "face" => Some(CapabilityId::Face),
        "pose" => Some(CapabilityId::Pose),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_state_has_exactly_four_variants() {
        // Exhaustive match: adding a 5th variant fails to compile.
        fn classify(state: &PluginState) -> &'static str {
            match state {
                PluginState::Enabled => "enabled",
                PluginState::Disabled => "disabled",
                PluginState::Trapped => "trapped",
                PluginState::Rejected(_) => "rejected",
            }
        }
        assert_eq!(classify(&PluginState::Enabled), "enabled");
        assert_eq!(classify(&PluginState::Disabled), "disabled");
        assert_eq!(classify(&PluginState::Trapped), "trapped");
        assert_eq!(
            classify(&PluginState::Rejected(RejectionReason::Tier2Unavailable)),
            "rejected"
        );
    }

    #[test]
    fn rejection_reason_display_prefixes_are_machine_stable() {
        assert_eq!(
            RejectionReason::ApiVersion {
                found: 2,
                expected: 1
            }
            .to_string(),
            "api_version: found 2, expected 1"
        );
        assert_eq!(
            RejectionReason::ShaderLint("WHILE_NOT_ALLOWED".into()).to_string(),
            "shader_lint: WHILE_NOT_ALLOWED"
        );
        assert_eq!(
            RejectionReason::CapabilityUnavailable("oracles".into()).to_string(),
            "capability_unavailable: oracles"
        );
        assert_eq!(
            RejectionReason::AssetBudget("assets > 16".into()).to_string(),
            "asset_budget: assets > 16"
        );
        assert_eq!(
            RejectionReason::ManifestInvalid("bad id".into()).to_string(),
            "manifest_invalid: bad id"
        );
        assert_eq!(
            RejectionReason::Tier2Unavailable.to_string(),
            "tier2_unavailable"
        );
        assert_eq!(
            RejectionReason::WasmInvalid("host import forbidden".into()).to_string(),
            "wasm_invalid: host import forbidden"
        );
    }

    #[test]
    fn capability_table_resolves_frozen_names() {
        assert_eq!(capability_from_name("matting"), Some(CapabilityId::Matting));
        assert_eq!(capability_from_name("hands"), Some(CapabilityId::Hands));
        assert_eq!(capability_from_name("face"), Some(CapabilityId::Face));
        assert_eq!(capability_from_name("pose"), Some(CapabilityId::Pose));
        assert_eq!(capability_from_name("oracles"), None);
    }
}
