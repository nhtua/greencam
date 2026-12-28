//! Strict `PluginManifest` schema and load-time validation (spec.md §5.2, `03` §2/§4/§6).
//!
//! Every deserialized struct carries `#[serde(deny_unknown_fields)]`; author-asserted
//! `trusted = true` is rejected because `trusted` is host-derived (`#[serde(skip)]`,
//! always `false` in v2.0). Rejections are `RejectionReason`s — never `PipelineError`
//! (spec.md §5.2 line 277).

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use greencam_core::{BlendMode, LayerKind, LayerScope, HOST_API_VERSION, MAX_UNIFORM_BYTES};
use serde::de::{self, Deserializer};
use serde::Deserialize;

use crate::state::{capability_from_name, RejectionReason};

/// Maximum allowed file size for an optional manifest `icon` asset (`64 KiB`).
pub const MAX_ICON_BYTES: u64 = 64 * 1024;

/// Maximum length of a plugin `id`. Raised 64 → 128 by M5b so the GitHub
/// namespaced composite `<owner>-<repo>-<internal_id>` fits (spec.md §6.3B).
pub const MAX_PLUGIN_ID_LEN: usize = 128;
/// Display metadata character caps (M5b spec.md §6.1).
const MAX_DISPLAY_NAME_CHARS: usize = 64;
const MAX_PUBLISHER_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 280;
const MAX_HOMEPAGE_CHARS: usize = 256;
/// Compressed asset size ceiling (spec.md §5.2 line 286): 32 MiB.
pub const MAX_ASSET_BYTES: u64 = 32 * 1024 * 1024;
/// Schema ceiling on `shaders[]` entries (spec.md §5.2 line 285).
pub const SHADER_SCHEMA_LIMIT: usize = 16;
/// Schema ceiling on `assets[]` entries (spec.md §5.2 line 286).
pub const ASSET_SCHEMA_LIMIT: usize = 64;
/// Schema ceiling on `params[]` entries (spec.md §5.2 line 284).
pub const PARAM_SCHEMA_LIMIT: usize = 64;
/// Untrusted trust-tier ceilings (`03` §6); every v2.0 package is untrusted.
pub const UNTRUSTED_SHADER_LIMIT: usize = 2;
pub const UNTRUSTED_ASSET_LIMIT: usize = 16;
/// Untrusted and trusted Tier-2 `wasmi` fuel ceilings (`03` §6, M7 spec §6.3A).
pub const UNTRUSTED_WASMI_FUEL: u64 = 150_000;
pub const TRUSTED_WASMI_FUEL: u64 = 500_000;
/// Untrusted and trusted Tier-2 linear memory ceilings (`03` §6, M7 spec §6.3A).
pub const UNTRUSTED_LINEAR_MEMORY_BYTES: u64 = 4 * 1024 * 1024;
pub const TRUSTED_LINEAR_MEMORY_BYTES: u64 = 8 * 1024 * 1024;
/// Minimum Tier-2 linear memory size (1 Wasm page = 64 KiB).
const MIN_LINEAR_MEMORY_BYTES: u64 = 65_536;
/// Minimum declared `limits.max_uniform_bytes` (std140 alignment unit).
const MIN_UNIFORM_BYTES: u64 = 16;
/// Tier-2 `.wasm` binary size ceiling (M7 spec §6.3A): 4 MiB.
pub const MAX_WASM_BYTES: u64 = 4 * 1024 * 1024;

/// Frozen plugin manifest (`plugins/<id>.gcplug/manifest.toml`).
///
/// `kind`, `scope`, and `blend` deserialize from TOML strings into the frozen
/// `greencam-core` enums via local `deserialize_with` helpers (core stays
/// zero-dependency, so no serde derives live on the core types).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    /// `1..=64` ASCII bytes in `[a-z0-9_.-]`; no leading/trailing `.`; no `..`; unique per loaded set.
    pub id: String,
    /// Non-empty minimal SemVer display string (`digits.digits.digits`,
    /// optional `-prerelease`/`+build`), `1..=64` chars.
    pub version: String,
    /// Must equal `greencam_core::HOST_API_VERSION` (`1`) verbatim — no conversion (AM-4).
    pub api_version: u32,
    /// Optional explicit kind; inferred when omitted (spec.md §5.2 line 283).
    #[serde(default, deserialize_with = "deserialize_layer_kind")]
    pub kind: Option<LayerKind>,
    /// Capability names resolved against the frozen table (`matting|hands|face|pose`).
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub shaders: Vec<ShaderEntry>,
    #[serde(default)]
    pub params: Vec<ParamDescriptor>,
    #[serde(default)]
    pub assets: Vec<AssetEntry>,
    /// Optional package-relative lowercase `.wasm` path for Tier-2 interactive plugins (M7 spec §6.3A).
    #[serde(default)]
    pub wasm: Option<String>,
    #[serde(default)]
    pub limits: Option<PluginLimits>,
    /// Optional human-readable display name (`1..=64` visible UTF-8 chars, no control chars).
    #[serde(default)]
    pub name: Option<String>,
    /// Optional publisher or developer name (`1..=64` visible UTF-8 chars, no control chars).
    #[serde(default)]
    pub publisher: Option<String>,
    /// Optional short description (`1..=280` visible UTF-8 chars, no control chars).
    #[serde(default)]
    pub description: Option<String>,
    /// Optional release date in exact ASCII `"YYYY-MM-DD"` (Gregorian calendar validated).
    #[serde(default)]
    pub released_at: Option<String>,
    /// Optional package-relative icon path (lowercase `.png`/`.jpg`/`.jpeg`).
    #[serde(default)]
    pub icon: Option<String>,
    /// Optional HTTPS homepage URL (`1..=256` chars, no whitespace/control chars).
    #[serde(default)]
    pub homepage: Option<String>,
    /// Host-derived, never trusted from TOML (`03` §6, AM-4): always `false` in v2.0.
    /// `deny_unknown_fields` rejects author-asserted `trusted = true` at parse time.
    #[serde(skip)]
    pub trusted: bool,
}

/// One WGSL shader pass declared by the manifest (spec.md §5.2 TOML schema).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderEntry {
    pub name: String,
    pub path: String,
    /// Fragment entry point (`fs_main` per `03` §2).
    pub entry: String,
    #[serde(default = "default_vertex_entry")]
    pub vertex_entry: String,
    /// Must be one of `{0.25, 0.5, 1.0}` → `greencam_core::PassScale` at load.
    #[serde(default = "default_scale")]
    pub scale: f32,
    #[serde(
        default = "default_scope",
        deserialize_with = "deserialize_layer_scope"
    )]
    pub scope: LayerScope,
    /// Default is kind-dependent: `Replace` for `Filter`, `SrcOver` for `Overlay`
    /// and `Interactive` (resolved in [`validate_manifest`]; `None` means "use the kind default").
    #[serde(default, deserialize_with = "deserialize_blend_mode")]
    pub blend: Option<BlendMode>,
}

/// One packaged asset (spec.md §5.2 line 286).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetEntry {
    pub name: String,
    pub kind: AssetKind,
    pub path: String,
}

/// Asset kind, lowercase in TOML (`png|jpeg|gif|lut`); `lut` is rejected in M4.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    Png,
    Jpeg,
    Gif,
    Lut,
}

/// Optional per-plugin host ceilings (spec.md §5.2 line 288). Absent = host
/// default. Declared `max_shader_passes` / `max_assets` also cap the ACTUAL
/// counts at validation (effective ceiling = min(declared, host ceiling)).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginLimits {
    #[serde(default)]
    pub max_uniform_bytes: Option<u64>,
    #[serde(default)]
    pub max_shader_passes: Option<u64>,
    #[serde(default)]
    pub max_assets: Option<u64>,
    #[serde(default)]
    pub max_asset_bytes: Option<u64>,
    #[serde(default)]
    pub wasmi_fuel: Option<u64>,
    #[serde(default)]
    pub linear_memory_bytes: Option<u64>,
}

/// Uniform-plane parameter descriptor (spec.md §5.2 §4 table).
///
/// Internally tagged on `kind`, lowercase variant names, `deny_unknown_fields` per
/// variant so e.g. `toggle` cannot accept `min`/`max`/`options`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum ParamDescriptor {
    Slider {
        name: String,
        index: u32,
        default: f32,
        min: f32,
        max: f32,
    },
    Toggle {
        name: String,
        index: u32,
        default: bool,
    },
    Choice {
        name: String,
        index: u32,
        default: i32,
        options: Vec<String>,
    },
    Color {
        name: String,
        index: u32,
        default: [f32; 4],
    },
    Vec2 {
        name: String,
        index: u32,
        default: [f32; 2],
        min: [f32; 2],
        max: [f32; 2],
    },
    /// User-selectable overlay asset file (M5 `file` kind): 0 WGSL uniform bytes
    /// — shaders never see OS paths (M5 spec §6.1A). `extensions` lists the
    /// accepted lowercase ASCII suffixes (no dots), validated at load.
    File {
        name: String,
        index: u32,
        #[serde(default = "default_image_extensions")]
        extensions: Vec<String>,
    },
}

/// Default accepted extensions for a `file` param (M5 spec §6.1A):
/// `["png", "jpg", "jpeg", "gif"]`.
fn default_image_extensions() -> Vec<String> {
    ["png", "jpg", "jpeg", "gif"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
}

impl ParamDescriptor {
    pub fn name(&self) -> &str {
        match self {
            Self::Slider { name, .. } => name,
            Self::Toggle { name, .. } => name,
            Self::Choice { name, .. } => name,
            Self::Color { name, .. } => name,
            Self::Vec2 { name, .. } => name,
            Self::File { name, .. } => name,
        }
    }

    pub fn index(&self) -> u32 {
        match self {
            Self::Slider { index, .. }
            | Self::Toggle { index, .. }
            | Self::Choice { index, .. }
            | Self::Color { index, .. }
            | Self::Vec2 { index, .. }
            | Self::File { index, .. } => *index,
        }
    }
}

fn default_vertex_entry() -> String {
    "vs_main".into()
}

fn default_scale() -> f32 {
    1.0
}

fn default_scope() -> LayerScope {
    LayerScope::All
}

fn deserialize_layer_kind<'de, D>(deserializer: D) -> Result<Option<LayerKind>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    match raw.as_deref() {
        None => Ok(None),
        Some("filter") => Ok(Some(LayerKind::Filter)),
        Some("overlay") => Ok(Some(LayerKind::Overlay)),
        Some("background") => Ok(Some(LayerKind::Background)),
        Some("interactive") => Ok(Some(LayerKind::Interactive)),
        Some(other) => Err(de::Error::custom(format!("unknown kind \"{other}\""))),
    }
}

fn deserialize_blend_mode<'de, D>(deserializer: D) -> Result<Option<BlendMode>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    match raw.as_deref() {
        None => Ok(None),
        Some("SrcOver") => Ok(Some(BlendMode::SrcOver)),
        Some("Additive") => Ok(Some(BlendMode::Additive)),
        Some("Replace") => Ok(Some(BlendMode::Replace)),
        Some(other) => Err(de::Error::custom(format!("unknown blend \"{other}\""))),
    }
}

fn deserialize_layer_scope<'de, D>(deserializer: D) -> Result<LayerScope, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    match raw.as_str() {
        "All" => Ok(LayerScope::All),
        "BackgroundOnly" => Ok(LayerScope::BackgroundOnly),
        "ForegroundOnly" => Ok(LayerScope::ForegroundOnly),
        other => Err(de::Error::custom(format!("unknown scope \"{other}\""))),
    }
}

/// Parse manifest TOML. Any syntax error, unknown key, or schema violation becomes
/// [`RejectionReason::ManifestInvalid`] — never `PipelineError` (line 277).
pub fn parse_manifest_toml(raw: &str) -> Result<PluginManifest, RejectionReason> {
    toml::from_str::<PluginManifest>(raw)
        .map_err(|e| RejectionReason::ManifestInvalid(e.to_string()))
}

/// Validate a parsed manifest against its package directory. `package_root` is the
/// `.gcplug` directory (basename must equal `id` or `"{id}.gcplug"`).
///
/// Ordered per spec.md §5.5 so the first violated reason is the first in the
/// mandated sequence: `api_version` (checked immediately after the path-safe
/// manifest read, BEFORE the id/dir/version schema rules) → id/dir-name/version
/// schema → wasm Tier-2 gate → `requires[]` capability resolution → trust
/// ceilings → kind/shader/asset/param schema rules (with shader path
/// containment). Asset file presence/size is deliberately NOT checked here: the
/// host load pipeline (`host::run_load_pipeline`) checks it as its final stage,
/// after `ParamLayout` and lint.
pub fn validate_manifest(
    manifest: &PluginManifest,
    package_root: &Path,
) -> Result<(), RejectionReason> {
    // spec.md §5.5: `api_version` is checked immediately after the path-safe
    // manifest read — before id/dir/version/schema rules — so a package with
    // both a bad id and a wrong `api_version` reports ApiVersion first.
    if manifest.api_version != HOST_API_VERSION {
        return Err(RejectionReason::ApiVersion {
            found: manifest.api_version,
            expected: HOST_API_VERSION,
        });
    }
    validate_id(&manifest.id)?;
    validate_directory_name(package_root, &manifest.id)?;
    validate_version(&manifest.version)?;
    // M7 spec §6.3A: validate package containment and lowercase `.wasm` extension.
    if let Some(wasm) = &manifest.wasm {
        validate_wasm_path(wasm, package_root)?;
    }
    // spec.md §5.5: `requires[]` resolution and the trust ceilings run before
    // any schema-presence/layout/lint/asset-presence stage — a manifest that
    // violates both a ceiling and a later stage rejects with the ceiling.
    validate_requires(manifest)?;
    validate_limits(manifest)?;
    // Shader count ceilings before kind rules so over-cap manifests reject as AssetBudget.
    validate_shader_count(manifest)?;
    let kind = resolve_kind(manifest)?;
    validate_shaders(manifest, package_root, kind)?;
    let asset_names = validate_assets(manifest)?;
    validate_params(manifest, kind, &asset_names)?;
    validate_metadata(manifest, package_root)?;
    Ok(())
}

/// Read `<package_root>/manifest.toml` (path-containment checked), parse, and validate.
pub fn load_plugin_manifest(package_root: &Path) -> Result<PluginManifest, RejectionReason> {
    let manifest_path = resolve_package_path(package_root, "manifest.toml")?;
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| RejectionReason::ManifestInvalid(format!("read manifest.toml: {e}")))?;
    let manifest = parse_manifest_toml(&raw)?;
    validate_manifest(&manifest, package_root)?;
    Ok(manifest)
}

/// Duplicate `id` across a loaded set is `ManifestInvalid` (`03` §2: unique per loaded set).
pub fn reject_duplicate_ids(ids: &[&str]) -> Result<(), RejectionReason> {
    let mut seen = HashSet::with_capacity(ids.len());
    for id in ids {
        if !seen.insert(*id) {
            return Err(RejectionReason::ManifestInvalid(format!(
                "duplicate plugin id \"{id}\""
            )));
        }
    }
    Ok(())
}

/// Path-containment helper (spec.md §5.2 lines 300-304): applied to `manifest.toml`,
/// every `shaders[].path`, `assets[].path`, and `wasm` path before any `std::fs::read`.
/// Rejects empty, absolute, `..`, NUL-containing, and Windows drive/UNC/backslash
/// path forms (OS-blind, on every host); canonicalizes and requires the
/// result to live inside `pkg_root` and be a regular file, so symlinks pointing outside
/// the package and special files are unconditionally rejected.
pub fn resolve_package_path(pkg_root: &Path, rel_path: &str) -> Result<PathBuf, RejectionReason> {
    if rel_path.is_empty() {
        return Err(RejectionReason::ManifestInvalid("empty path".into()));
    }
    if rel_path.contains('\0') {
        return Err(RejectionReason::ManifestInvalid(
            "path contains NUL byte".into(),
        ));
    }
    // spec.md §5.2: reject Windows drive/prefix path components explicitly —
    // on non-Windows hosts `Path::is_absolute()` is false for "C:\\evil.png"
    // and "\\\\server\\share", so the component walk below never sees them.
    // OS-blind (no host-OS conditional compilation): backslash-separated and
    // drive-letter forms are rejected on every host.
    if rel_path.contains('\\') {
        return Err(RejectionReason::ManifestInvalid(format!(
            "path \"{rel_path}\" contains a backslash (Windows-style path); package paths are '/'-separated"
        )));
    }
    if rel_path.len() >= 2
        && rel_path.as_bytes()[0].is_ascii_alphabetic()
        && rel_path.as_bytes()[1] == b':'
    {
        return Err(RejectionReason::ManifestInvalid(format!(
            "path \"{rel_path}\" starts with a Windows drive prefix; not allowed inside package"
        )));
    }
    let candidate = Path::new(rel_path);
    if candidate.is_absolute() {
        return Err(RejectionReason::ManifestInvalid(format!(
            "absolute path \"{rel_path}\" not allowed inside package"
        )));
    }
    for component in candidate.components() {
        match component {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(RejectionReason::ManifestInvalid(format!(
                    "path \"{rel_path}\" escapes the package root"
                )));
            }
            Component::Normal(_) | Component::CurDir => {}
        }
    }
    let canonical_root = fs::canonicalize(pkg_root).map_err(|e| {
        RejectionReason::ManifestInvalid(format!("package root {}: {e}", pkg_root.display()))
    })?;
    let canonical_file = fs::canonicalize(pkg_root.join(rel_path)).map_err(|_| {
        RejectionReason::ManifestInvalid(format!("path \"{rel_path}\" not found inside package"))
    })?;
    if !canonical_file.starts_with(&canonical_root) {
        return Err(RejectionReason::ManifestInvalid(format!(
            "path \"{rel_path}\" resolves outside the package root"
        )));
    }
    let metadata = fs::metadata(&canonical_file).map_err(|e| {
        RejectionReason::ManifestInvalid(format!("stat \"{rel_path}\" failed: {e}"))
    })?;
    if !metadata.is_file() {
        return Err(RejectionReason::ManifestInvalid(format!(
            "\"{rel_path}\" is not a regular file"
        )));
    }
    Ok(canonical_file)
}

fn validate_id(id: &str) -> Result<(), RejectionReason> {
    let ok = !id.is_empty()
        && id.len() <= MAX_PLUGIN_ID_LEN
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'))
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.contains("..");
    if ok {
        Ok(())
    } else {
        Err(RejectionReason::ManifestInvalid(format!(
            "invalid plugin id \"{id}\": 1..={MAX_PLUGIN_ID_LEN} chars in [a-z0-9_.-], no leading/trailing '.', no \"..\""
        )))
    }
}

fn validate_directory_name(package_root: &Path, id: &str) -> Result<(), RejectionReason> {
    let dir = package_root.file_name().and_then(|n| n.to_str());
    if dir == Some(id) || dir == Some(&format!("{id}.gcplug")) {
        Ok(())
    } else {
        Err(RejectionReason::ManifestInvalid(format!(
            "package directory {} does not match id \"{id}\" (must be \"{id}\" or \"{id}.gcplug\")",
            package_root.display()
        )))
    }
}

fn validate_version(version: &str) -> Result<(), RejectionReason> {
    if version.is_empty() || version.len() > 64 {
        return Err(RejectionReason::ManifestInvalid(format!(
            "invalid version \"{version}\": non-empty, 1..=64 chars"
        )));
    }
    if !is_minimal_semver(version) {
        return Err(RejectionReason::ManifestInvalid(format!(
            "invalid version \"{version}\": minimal SemVer form is digits.digits.digits with optional \
             \"-prerelease\" and/or \"+build\""
        )));
    }
    Ok(())
}

/// Minimal hand-rolled SemVer syntax check (spec.md §5.2: "Non-empty SemVer
/// display string"): `digits.digits.digits` with optional `-prerelease` and/or
/// `+build`; prerelease/build identifiers are dot-separated alphanumerics and
/// hyphens. No semver crate — deliberately small.
fn is_minimal_semver(version: &str) -> bool {
    // Strip optional "+build" first, then optional "-prerelease" (SemVer order).
    let (core, build) = match version.split_once('+') {
        Some((core, build)) => (core, Some(build)),
        None => (version, None),
    };
    let (core, prerelease) = match core.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (core, None),
    };
    for suffix in [prerelease, build].into_iter().flatten() {
        if !dot_separated_identifiers(suffix) {
            return false;
        }
    }
    let mut parts = core.split('.');
    parts.next().is_some_and(is_digit_run)
        && parts.next().is_some_and(is_digit_run)
        && parts.next().is_some_and(is_digit_run)
        && parts.next().is_none()
}

fn is_digit_run(part: &str) -> bool {
    !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
}

fn dot_separated_identifiers(identifiers: &str) -> bool {
    !identifiers.is_empty()
        && identifiers
            .split('.')
            .all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

fn validate_shader_count(manifest: &PluginManifest) -> Result<(), RejectionReason> {
    let count = manifest.shaders.len();
    if count > SHADER_SCHEMA_LIMIT {
        return Err(RejectionReason::AssetBudget(format!(
            "shader count {count} exceeds schema ceiling {SHADER_SCHEMA_LIMIT}"
        )));
    }
    if !manifest.trusted && count > UNTRUSTED_SHADER_LIMIT {
        return Err(RejectionReason::AssetBudget(format!(
            "untrusted shader ceiling is {UNTRUSTED_SHADER_LIMIT}, found {count}"
        )));
    }
    // spec.md §5.2 line 288: a declared `limits.max_shader_passes` caps the
    // ACTUAL shader count too (effective ceiling = min(declared, host ceiling);
    // `validate_limits` already guarantees declared <= host ceiling).
    if let Some(declared) = manifest.limits.and_then(|limits| limits.max_shader_passes) {
        if count > declared as usize {
            return Err(RejectionReason::AssetBudget(format!(
                "shader count {count} exceeds declared limits.max_shader_passes {declared}"
            )));
        }
    }
    Ok(())
}

/// Explicit kind consistency + inference (spec.md §5.2 line 283, M7 spec §6.3A).
fn resolve_kind(manifest: &PluginManifest) -> Result<LayerKind, RejectionReason> {
    match manifest.kind {
        Some(LayerKind::Interactive) => {
            validate_interactive_shape(manifest)?;
            Ok(LayerKind::Interactive)
        }
        Some(LayerKind::Background) => Err(RejectionReason::ManifestInvalid(
            "background plugins are not supported in M4".into(),
        )),
        Some(LayerKind::PersonCutout) => Err(RejectionReason::ManifestInvalid(
            "kind = \"person-cutout\" is not a manifest kind".into(),
        )),
        Some(LayerKind::Filter) => {
            if manifest.wasm.is_some() {
                return Err(RejectionReason::ManifestInvalid(
                    "wasm requires kind = \"interactive\"".into(),
                ));
            }
            if manifest.shaders.len() != 1 {
                return Err(RejectionReason::ManifestInvalid(format!(
                    "filter kind requires exactly 1 shader in M4 (single-pass Tier-1), found {}",
                    manifest.shaders.len()
                )));
            }
            Ok(LayerKind::Filter)
        }
        Some(LayerKind::Overlay) => {
            if manifest.wasm.is_some() {
                return Err(RejectionReason::ManifestInvalid(
                    "wasm requires kind = \"interactive\"".into(),
                ));
            }
            if manifest.assets.is_empty() || !manifest.shaders.is_empty() {
                return Err(RejectionReason::ManifestInvalid(
                    "overlay kind requires >= 1 asset and no shaders".into(),
                ));
            }
            Ok(LayerKind::Overlay)
        }
        None => {
            if manifest.wasm.is_some() {
                validate_interactive_shape(manifest)?;
                Ok(LayerKind::Interactive)
            } else if !manifest.shaders.is_empty() {
                if manifest.shaders.len() != 1 {
                    return Err(RejectionReason::ManifestInvalid(format!(
                        "inferred filter kind requires exactly 1 shader in M4, found {}",
                        manifest.shaders.len()
                    )));
                }
                Ok(LayerKind::Filter)
            } else if !manifest.assets.is_empty() {
                Ok(LayerKind::Overlay)
            } else {
                Err(RejectionReason::ManifestInvalid(
                    "manifest declares neither shaders nor assets".into(),
                ))
            }
        }
    }
}

fn validate_interactive_shape(manifest: &PluginManifest) -> Result<(), RejectionReason> {
    if manifest.wasm.is_none() {
        return Err(RejectionReason::ManifestInvalid(
            "kind = \"interactive\" requires wasm = \"...\"".into(),
        ));
    }
    if manifest.shaders.len() != 1 {
        return Err(RejectionReason::ManifestInvalid(format!(
            "interactive kind requires exactly 1 shader, found {}",
            manifest.shaders.len()
        )));
    }
    if !manifest.assets.is_empty() {
        return Err(RejectionReason::ManifestInvalid(
            "interactive kind does not support assets[] in M7 (@group(0)-only scope)".into(),
        ));
    }
    Ok(())
}

fn validate_shaders(
    manifest: &PluginManifest,
    package_root: &Path,
    kind: LayerKind,
) -> Result<(), RejectionReason> {
    for entry in &manifest.shaders {
        resolve_package_path(package_root, &entry.path)?;
        if !(entry.scale == 0.25 || entry.scale == 0.5 || entry.scale == 1.0) {
            return Err(RejectionReason::ManifestInvalid(format!(
                "shader \"{}\" scale {} not in {{0.25, 0.5, 1.0}}",
                entry.name, entry.scale
            )));
        }
        // M4 Tier-1 Filter shaders require Replace (AM-33 Rgba8Unorm targets);
        // Interactive shaders allow {Additive, SrcOver, Replace} (default SrcOver);
        // overlay default is SrcOver.
        match kind {
            LayerKind::Filter => {
                if let Some(blend) = entry.blend {
                    if blend != BlendMode::Replace {
                        return Err(RejectionReason::ManifestInvalid(format!(
                            "filter shader \"{}\" must use blend = \"Replace\", found {blend:?}",
                            entry.name
                        )));
                    }
                }
            }
            LayerKind::Interactive => {
                if let Some(blend) = entry.blend {
                    if !matches!(
                        blend,
                        BlendMode::Additive | BlendMode::SrcOver | BlendMode::Replace
                    ) {
                        return Err(RejectionReason::ManifestInvalid(format!(
                            "interactive shader \"{}\" blend {blend:?} not in {{Additive, SrcOver, Replace}}",
                            entry.name
                        )));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Returns the declared asset names (needed by the overlay `choice` param rule).
/// Schema-only: count ceilings, kind rejection, and name uniqueness. File
/// presence and size are checked by the host load pipeline AFTER lint
/// (spec.md §5.5 mandated order), not here.
fn validate_assets(manifest: &PluginManifest) -> Result<HashSet<String>, RejectionReason> {
    let count = manifest.assets.len();
    if count > ASSET_SCHEMA_LIMIT {
        return Err(RejectionReason::AssetBudget(format!(
            "asset count {count} exceeds schema ceiling {ASSET_SCHEMA_LIMIT}"
        )));
    }
    if !manifest.trusted && count > UNTRUSTED_ASSET_LIMIT {
        return Err(RejectionReason::AssetBudget(format!(
            "untrusted asset ceiling is {UNTRUSTED_ASSET_LIMIT}, found {count}"
        )));
    }
    // spec.md §5.2 line 288: a declared `limits.max_assets` caps the ACTUAL
    // asset count too (effective ceiling = min(declared, host ceiling);
    // `validate_limits` already guarantees declared <= host ceiling).
    if let Some(declared) = manifest.limits.and_then(|limits| limits.max_assets) {
        if count > declared as usize {
            return Err(RejectionReason::AssetBudget(format!(
                "asset count {count} exceeds declared limits.max_assets {declared}"
            )));
        }
    }
    let mut names = HashSet::with_capacity(count);
    for asset in &manifest.assets {
        if asset.kind == AssetKind::Lut {
            return Err(RejectionReason::ManifestInvalid(
                "lut assets not yet supported in M4".into(),
            ));
        }
        if !names.insert(asset.name.clone()) {
            return Err(RejectionReason::ManifestInvalid(format!(
                "duplicate asset name \"{}\"",
                asset.name
            )));
        }
    }
    Ok(names)
}

fn validate_params(
    manifest: &PluginManifest,
    kind: LayerKind,
    asset_names: &HashSet<String>,
) -> Result<(), RejectionReason> {
    let count = manifest.params.len();
    if count > PARAM_SCHEMA_LIMIT {
        return Err(RejectionReason::ManifestInvalid(format!(
            "params count {count} exceeds ceiling {PARAM_SCHEMA_LIMIT}"
        )));
    }
    let mut names = HashSet::with_capacity(count);
    let mut indices = HashSet::with_capacity(count);
    for param in &manifest.params {
        let name = param.name();
        if name.is_empty()
            || name.len() > 64
            || !name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
        {
            return Err(RejectionReason::ManifestInvalid(format!(
                "invalid param name \"{name}\": 1..=64 chars in [a-z0-9_-]"
            )));
        }
        if !names.insert(name.to_string()) {
            return Err(RejectionReason::ManifestInvalid(format!(
                "duplicate param name \"{name}\""
            )));
        }
        let index = param.index();
        if index as usize >= count {
            return Err(RejectionReason::ManifestInvalid(format!(
                "param \"{name}\" index {index} out of range 0..{count}"
            )));
        }
        if !indices.insert(index) {
            return Err(RejectionReason::ManifestInvalid(format!(
                "duplicate param index {index}"
            )));
        }
        validate_param_bounds(param, kind, asset_names)?;
    }
    // `file` params are supported on Overlay layers and asset-backed Filter
    // layers (non-empty `assets[]`), and at most ONE: asset resolution uses a
    // single selected file param, so additional file params would be silently
    // ignored. Reject unsupported shapes at load instead of honoring
    // configurations the host cannot.
    let file_params: Vec<&str> = manifest
        .params
        .iter()
        .filter_map(|param| match param {
            ParamDescriptor::File { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    let file_allowed =
        kind == LayerKind::Overlay || (kind == LayerKind::Filter && !manifest.assets.is_empty());
    if !file_params.is_empty() && !file_allowed {
        return Err(RejectionReason::ManifestInvalid(format!(
            "file param \"{}\" requires kind = \"overlay\" or an asset-backed kind = \"filter\" (with non-empty assets[])",
            file_params[0]
        )));
    }
    if file_params.len() > 1 {
        return Err(RejectionReason::ManifestInvalid(format!(
            "at most one file param is supported (found {}): asset resolution uses a single selected file",
            file_params.len()
        )));
    }
    // Unique indices, each < count, with exactly `count` entries ⇒ contiguous 0..count.
    Ok(())
}

fn validate_param_bounds(
    param: &ParamDescriptor,
    kind: LayerKind,
    asset_names: &HashSet<String>,
) -> Result<(), RejectionReason> {
    match param {
        ParamDescriptor::Slider {
            name,
            default,
            min,
            max,
            ..
        } => {
            if !default.is_finite() || !min.is_finite() || !max.is_finite() {
                return Err(RejectionReason::ManifestInvalid(format!(
                    "slider \"{name}\" values must be finite"
                )));
            }
            if *min > *default || *default > *max {
                return Err(RejectionReason::ManifestInvalid(format!(
                    "slider \"{name}\" violates min ({min}) <= default ({default}) <= max ({max})"
                )));
            }
        }
        ParamDescriptor::Toggle { .. } => {}
        ParamDescriptor::Choice {
            name,
            default,
            options,
            ..
        } => {
            // spec.md §5.2: `1..=64` non-empty options.
            if options.is_empty() || options.len() > 64 || options.iter().any(|o| o.is_empty()) {
                return Err(RejectionReason::ManifestInvalid(format!(
                    "choice \"{name}\" needs 1..=64 non-empty options, found {}",
                    options.len()
                )));
            }
            if *default < 0 || *default >= options.len() as i32 {
                return Err(RejectionReason::ManifestInvalid(format!(
                    "choice \"{name}\" default {default} out of range 0..{}",
                    options.len() - 1
                )));
            }
            // Overlay and asset-backed Filter manifests with a choice param
            // named "asset": every option must match a declared assets[].name
            // (spec.md §5.2 line 284, M6 spec §6.4).
            let check_asset_choice = (kind == LayerKind::Overlay
                || (kind == LayerKind::Filter && !asset_names.is_empty()))
                && name == "asset";
            if check_asset_choice {
                for option in options {
                    if !asset_names.contains(option) {
                        return Err(RejectionReason::ManifestInvalid(format!(
                            "choice \"{name}\" option \"{option}\" matches no declared asset"
                        )));
                    }
                }
            }
        }
        ParamDescriptor::Color { name, default, .. } => {
            for (i, channel) in default.iter().enumerate() {
                if !channel.is_finite() || !(0.0..=1.0).contains(channel) {
                    return Err(RejectionReason::ManifestInvalid(format!(
                        "color \"{name}\" channel {i} = {channel} out of range 0.0..=1.0"
                    )));
                }
            }
        }
        ParamDescriptor::Vec2 {
            name,
            default,
            min,
            max,
            ..
        } => {
            for i in 0..2 {
                if !default[i].is_finite() || !min[i].is_finite() || !max[i].is_finite() {
                    return Err(RejectionReason::ManifestInvalid(format!(
                        "vec2 \"{name}\" values must be finite"
                    )));
                }
                if min[i] > default[i] || default[i] > max[i] {
                    return Err(RejectionReason::ManifestInvalid(format!(
                        "vec2 \"{name}\" component {i} violates min <= default <= max"
                    )));
                }
            }
        }
        ParamDescriptor::File {
            name, extensions, ..
        } => {
            // M5 spec §6.1A: `1..=16` extensions, each `1..=8` lowercase ASCII
            // alphanumeric chars (no dots — suffixes only, e.g. "png").
            if extensions.is_empty() || extensions.len() > 16 {
                return Err(RejectionReason::ManifestInvalid(format!(
                    "file \"{name}\" needs 1..=16 extensions, found {}",
                    extensions.len()
                )));
            }
            for extension in extensions {
                if extension.is_empty()
                    || extension.len() > 8
                    || !extension
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                {
                    return Err(RejectionReason::ManifestInvalid(format!(
                        "file \"{name}\" extension \"{extension}\" invalid: 1..=8 lowercase ASCII alphanumeric chars"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn validate_requires(manifest: &PluginManifest) -> Result<(), RejectionReason> {
    for requirement in &manifest.requires {
        if capability_from_name(requirement).is_none() {
            return Err(RejectionReason::CapabilityUnavailable(requirement.clone()));
        }
    }
    Ok(())
}

fn validate_limits(manifest: &PluginManifest) -> Result<(), RejectionReason> {
    if let Some(limits) = &manifest.limits {
        if let Some(max_uniform_bytes) = limits.max_uniform_bytes {
            if max_uniform_bytes > MAX_UNIFORM_BYTES as u64 {
                return Err(RejectionReason::AssetBudget(format!(
                    "limits.max_uniform_bytes {max_uniform_bytes} exceeds host ceiling {MAX_UNIFORM_BYTES}"
                )));
            }
            if max_uniform_bytes < MIN_UNIFORM_BYTES
                || !max_uniform_bytes.is_multiple_of(MIN_UNIFORM_BYTES)
            {
                return Err(RejectionReason::ManifestInvalid(format!(
                    "limits.max_uniform_bytes {max_uniform_bytes} must be {MIN_UNIFORM_BYTES}..={MAX_UNIFORM_BYTES} and a multiple of {MIN_UNIFORM_BYTES}"
                )));
            }
        }
        // Untrusted trust-tier ceilings (`03` §6): every v2.0/v2.1 package is untrusted.
        if let Some(max_shader_passes) = limits.max_shader_passes {
            if max_shader_passes > UNTRUSTED_SHADER_LIMIT as u64 {
                return Err(RejectionReason::AssetBudget(format!(
                    "limits.max_shader_passes {max_shader_passes} exceeds host ceiling {UNTRUSTED_SHADER_LIMIT}"
                )));
            }
        }
        if let Some(max_assets) = limits.max_assets {
            if max_assets > UNTRUSTED_ASSET_LIMIT as u64 {
                return Err(RejectionReason::AssetBudget(format!(
                    "limits.max_assets {max_assets} exceeds host ceiling {UNTRUSTED_ASSET_LIMIT}"
                )));
            }
        }
        if let Some(max_asset_bytes) = limits.max_asset_bytes {
            if max_asset_bytes > MAX_ASSET_BYTES {
                return Err(RejectionReason::AssetBudget(format!(
                    "limits.max_asset_bytes {max_asset_bytes} exceeds host ceiling {MAX_ASSET_BYTES}"
                )));
            }
        }
        if let Some(wasmi_fuel) = limits.wasmi_fuel {
            if wasmi_fuel > UNTRUSTED_WASMI_FUEL {
                return Err(RejectionReason::AssetBudget(format!(
                    "limits.wasmi_fuel {wasmi_fuel} exceeds host ceiling {UNTRUSTED_WASMI_FUEL}"
                )));
            }
            if wasmi_fuel == 0 {
                return Err(RejectionReason::ManifestInvalid(
                    "limits.wasmi_fuel must be >= 1".into(),
                ));
            }
        }
        if let Some(linear_memory_bytes) = limits.linear_memory_bytes {
            if linear_memory_bytes > UNTRUSTED_LINEAR_MEMORY_BYTES {
                return Err(RejectionReason::AssetBudget(format!(
                    "limits.linear_memory_bytes {linear_memory_bytes} exceeds host ceiling {UNTRUSTED_LINEAR_MEMORY_BYTES}"
                )));
            }
            if linear_memory_bytes < MIN_LINEAR_MEMORY_BYTES {
                return Err(RejectionReason::ManifestInvalid(format!(
                    "limits.linear_memory_bytes {linear_memory_bytes} must be >= {MIN_LINEAR_MEMORY_BYTES}"
                )));
            }
        }
    }
    Ok(())
}

fn validate_metadata(
    manifest: &PluginManifest,
    package_root: &Path,
) -> Result<(), RejectionReason> {
    if let Some(name) = &manifest.name {
        validate_display_text("name", name, MAX_DISPLAY_NAME_CHARS)?;
    }
    if let Some(publisher) = &manifest.publisher {
        validate_display_text("publisher", publisher, MAX_PUBLISHER_CHARS)?;
    }
    if let Some(description) = &manifest.description {
        validate_display_text("description", description, MAX_DESCRIPTION_CHARS)?;
    }
    if let Some(released_at) = &manifest.released_at {
        validate_released_at(released_at)?;
    }
    if let Some(icon) = &manifest.icon {
        validate_icon_path(icon, package_root)?;
    }
    if let Some(homepage) = &manifest.homepage {
        validate_homepage(homepage)?;
    }
    Ok(())
}

fn validate_display_text(
    field: &str,
    value: &str,
    max_chars: usize,
) -> Result<(), RejectionReason> {
    if value.trim().is_empty() {
        return Err(RejectionReason::ManifestInvalid(format!(
            "invalid {field}: must not be empty or whitespace-only"
        )));
    }
    if value.chars().count() > max_chars {
        return Err(RejectionReason::ManifestInvalid(format!(
            "invalid {field}: exceeds {max_chars} chars"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(RejectionReason::ManifestInvalid(format!(
            "invalid {field}: must not contain control characters"
        )));
    }
    Ok(())
}

fn validate_released_at(value: &str) -> Result<(), RejectionReason> {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        return Err(RejectionReason::ManifestInvalid(format!(
            "invalid released_at \"{value}\": expected exact ASCII YYYY-MM-DD"
        )));
    }
    let year: u32 = value[0..4].parse().expect("verified ASCII digits");
    let month: u32 = value[5..7].parse().expect("verified ASCII digits");
    let day: u32 = value[8..10].parse().expect("verified ASCII digits");
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => {
            return Err(RejectionReason::ManifestInvalid(format!(
                "invalid released_at \"{value}\": month {month:02} out of range 01..=12"
            )));
        }
    };
    if year == 0 || day == 0 || day > max_day {
        return Err(RejectionReason::ManifestInvalid(format!(
            "invalid released_at \"{value}\": invalid Gregorian calendar date"
        )));
    }
    Ok(())
}

fn validate_wasm_path(rel: &str, package_root: &Path) -> Result<(), RejectionReason> {
    let has_valid_ext = Path::new(rel)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext == "wasm");
    if !has_valid_ext {
        return Err(RejectionReason::ManifestInvalid(format!(
            "invalid wasm path \"{rel}\": must use lowercase .wasm extension"
        )));
    }
    resolve_package_path(package_root, rel)?;
    Ok(())
}

fn validate_icon_path(rel: &str, package_root: &Path) -> Result<(), RejectionReason> {
    let has_valid_ext = Path::new(rel)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext, "png" | "jpg" | "jpeg"));
    if !has_valid_ext {
        return Err(RejectionReason::ManifestInvalid(format!(
            "invalid icon \"{rel}\": must use lowercase .png, .jpg, or .jpeg extension"
        )));
    }
    resolve_package_path(package_root, rel)?;
    Ok(())
}

fn validate_homepage(url: &str) -> Result<(), RejectionReason> {
    if !url.starts_with("https://")
        || url.len() <= "https://".len()
        || url.chars().count() > MAX_HOMEPAGE_CHARS
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(RejectionReason::ManifestInvalid(format!(
            "invalid homepage \"{url}\": must start with \"https://\", be 1..={MAX_HOMEPAGE_CHARS} chars, and contain no whitespace or control characters"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use greencam_core::PipelineError;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Temporary package directory whose basename is exactly `id` (or `{id}.gcplug`),
    /// removed on drop.
    struct TempPackage {
        root: PathBuf,
        dir: PathBuf,
    }

    impl TempPackage {
        fn new(id: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "greencam-plugin-test-{}-{n}-{}",
                std::process::id(),
                id.replace('.', "_")
            ));
            let dir = root.join(id);
            fs::create_dir_all(&dir).unwrap();
            Self { root, dir }
        }

        fn with_suffix(id: &str, suffix: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "greencam-plugin-test-{}-{n}-{}",
                std::process::id(),
                id.replace('.', "_")
            ));
            let dir = root.join(format!("{id}{suffix}"));
            fs::create_dir_all(&dir).unwrap();
            Self { root, dir }
        }

        fn path(&self) -> &Path {
            &self.dir
        }

        fn write(&self, rel: &str, contents: &[u8]) -> PathBuf {
            let path = self.dir.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for TempPackage {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn filter_toml(id: &str) -> String {
        format!(
            r#"
id = "{id}"
version = "1.0.0"
api_version = 1
kind = "filter"

[[shaders]]
name = "tint"
path = "shaders/tint.wgsl"
entry = "fs_main"

[[params]]
name = "strength"
kind = "slider"
index = 0
default = 0.5
min = 0.0
max = 1.0
"#
        )
    }

    fn overlay_toml(id: &str) -> String {
        format!(
            r#"
id = "{id}"
version = "1.0.0"
api_version = 1
kind = "overlay"

[[assets]]
name = "orb"
kind = "png"
path = "assets/orb.png"

[[params]]
name = "asset"
kind = "choice"
index = 0
default = 0
options = ["orb"]
"#
        )
    }

    /// Insert a root-level key before the first array-of-tables section (bare keys
    /// appended at the end would land inside the last `[[...]]` table instead).
    fn add_root_key(raw: &str, line: &str) -> String {
        raw.replacen("api_version = 1", &format!("api_version = 1\n{line}"), 1)
    }

    #[test]
    fn valid_filter_manifest_passes_and_is_untrusted() {
        let pkg = TempPackage::new("tint-color");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let manifest = parse_manifest_toml(&filter_toml("tint-color")).unwrap();
        assert!(
            !manifest.trusted,
            "trusted is host-derived, never true in v2.0"
        );
        assert_eq!(manifest.kind, Some(LayerKind::Filter));
        assert_eq!(manifest.shaders[0].vertex_entry, "vs_main");
        assert_eq!(manifest.shaders[0].scale, 1.0);
        assert_eq!(manifest.shaders[0].scope, LayerScope::All);
        assert_eq!(manifest.shaders[0].blend, None);
        assert_eq!(manifest.params[0].index(), 0);
        validate_manifest(&manifest, pkg.path()).unwrap();
    }

    #[test]
    fn valid_overlay_manifest_passes() {
        let pkg = TempPackage::new("energy-orb");
        pkg.write("assets/orb.png", b"\x89PNG");
        let manifest = parse_manifest_toml(&overlay_toml("energy-orb")).unwrap();
        assert_eq!(manifest.kind, Some(LayerKind::Overlay));
        validate_manifest(&manifest, pkg.path()).unwrap();
    }

    #[test]
    fn gcplug_suffix_directory_name_is_accepted() {
        let pkg = TempPackage::with_suffix("tint-color", ".gcplug");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let manifest = parse_manifest_toml(&filter_toml("tint-color")).unwrap();
        validate_manifest(&manifest, pkg.path()).unwrap();
    }

    #[test]
    fn directory_id_mismatch_is_rejected() {
        let pkg = TempPackage::with_suffix("other-plugin", "");
        let manifest = parse_manifest_toml(&filter_toml("tint-color")).unwrap();
        let err = validate_manifest(&manifest, pkg.path()).unwrap_err();
        assert!(matches!(err, RejectionReason::ManifestInvalid(_)), "{err}");
    }

    #[test]
    fn unknown_toml_keys_are_rejected() {
        let pkg = TempPackage::new("tint-color");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let raw = add_root_key(&filter_toml("tint-color"), "sneaky = true");
        assert!(matches!(
            parse_manifest_toml(&raw).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        // Nested unknown key inside a shader entry.
        let mut raw = filter_toml("tint-color");
        raw.push_str("\n[[shaders]]\nname = \"x\"\npath = \"shaders/tint.wgsl\"\nentry = \"fs_main\"\nbogus = 1\n");
        assert!(matches!(
            parse_manifest_toml(&raw).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        // Toggle variant must not accept slider fields.
        let raw = r#"
id = "t"
version = "1.0.0"
api_version = 1

[[params]]
name = "invert"
kind = "toggle"
index = 0
default = true
min = 0.0
"#;
        assert!(matches!(
            parse_manifest_toml(raw).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
    }

    #[test]
    fn author_asserted_trusted_is_rejected() {
        let raw = add_root_key(&filter_toml("tint-color"), "trusted = true");
        let err = parse_manifest_toml(&raw).unwrap_err();
        assert!(matches!(err, RejectionReason::ManifestInvalid(_)), "{err}");
    }

    #[test]
    fn invalid_ids_are_rejected() {
        let long = "a".repeat(129);
        for bad in [
            "",
            "Tint",
            ".hidden",
            "trail.",
            "do..t",
            long.as_str(),
            "sp ace",
        ] {
            let err = validate_id(bad).unwrap_err();
            assert!(
                matches!(err, RejectionReason::ManifestInvalid(_)),
                "id {bad:?}: {err}"
            );
        }
        // A well-formed id passes, and a full manifest with a mismatching directory rejects.
        validate_id("tint-color").unwrap();
        // 128 chars is the namespaced-composite ceiling (M5b spec.md §6.3B).
        validate_id(&"a".repeat(128)).unwrap();
        let pkg = TempPackage::with_suffix("other", "");
        let manifest = parse_manifest_toml(&filter_toml("tint-color")).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
    }

    #[test]
    fn duplicate_ids_across_loaded_set_are_rejected() {
        assert!(reject_duplicate_ids(&["tint", "tint-x"]).is_ok());
        let err = reject_duplicate_ids(&["tint", "tint"]).unwrap_err();
        assert!(matches!(err, RejectionReason::ManifestInvalid(_)), "{err}");
    }

    #[test]
    fn api_version_mismatch_is_rejected_without_conversion() {
        let pkg = TempPackage::new("tint-color");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let raw = filter_toml("tint-color").replace("api_version = 1", "api_version = 2");
        let manifest = parse_manifest_toml(&raw).unwrap();
        let err = validate_manifest(&manifest, pkg.path()).unwrap_err();
        assert_eq!(
            err,
            RejectionReason::ApiVersion {
                found: 2,
                expected: HOST_API_VERSION
            }
        );
    }

    fn interactive_toml(id: &str) -> String {
        format!(
            r#"
id = "{id}"
version = "1.0.0"
api_version = 1
kind = "interactive"
wasm = "plugin.wasm"

[[shaders]]
name = "fx"
path = "shaders/fx.wgsl"
entry = "fs_main"

[[params]]
name = "intensity"
kind = "slider"
index = 0
default = 0.5
min = 0.0
max = 1.0
"#
        )
    }

    #[test]
    fn valid_tier2_interactive_manifest_passes_explicit_and_inferred() {
        let pkg = TempPackage::new("spark");
        pkg.write("plugin.wasm", b"\0asm\x01\0\0\0");
        pkg.write("shaders/fx.wgsl", b"// fx");

        // Explicit kind = "interactive", default blend omitted (SrcOver at load).
        let manifest = parse_manifest_toml(&interactive_toml("spark")).unwrap();
        assert_eq!(manifest.kind, Some(LayerKind::Interactive));
        assert_eq!(manifest.shaders[0].blend, None);
        validate_manifest(&manifest, pkg.path()).unwrap();

        // Explicit blend modes in {Additive, SrcOver, Replace}.
        for blend in ["Additive", "SrcOver", "Replace"] {
            let raw = interactive_toml("spark").replace(
                "entry = \"fs_main\"",
                &format!("entry = \"fs_main\"\nblend = \"{blend}\""),
            );
            let manifest = parse_manifest_toml(&raw).unwrap();
            validate_manifest(&manifest, pkg.path())
                .unwrap_or_else(|e| panic!("blend {blend} must pass: {e}"));
        }

        // Inferred kind when `kind` is omitted and `wasm` is Some.
        let inferred_raw = interactive_toml("spark").replace("kind = \"interactive\"\n", "");
        let inferred = parse_manifest_toml(&inferred_raw).unwrap();
        assert_eq!(inferred.kind, None);
        validate_manifest(&inferred, pkg.path()).unwrap();
        assert_eq!(resolve_kind(&inferred).unwrap(), LayerKind::Interactive);

        // Exact boundary limits pass.
        let limits_raw = format!(
            "{}\n[limits]\nwasmi_fuel = {UNTRUSTED_WASMI_FUEL}\nlinear_memory_bytes = {UNTRUSTED_LINEAR_MEMORY_BYTES}\nmax_uniform_bytes = {MAX_UNIFORM_BYTES}\n",
            interactive_toml("spark")
        );
        validate_manifest(&parse_manifest_toml(&limits_raw).unwrap(), pkg.path()).unwrap();

        let min_limits_raw = format!(
            "{}\n[limits]\nwasmi_fuel = 1\nlinear_memory_bytes = 65536\nmax_uniform_bytes = 16\n",
            interactive_toml("spark")
        );
        validate_manifest(&parse_manifest_toml(&min_limits_raw).unwrap(), pkg.path()).unwrap();
    }

    #[test]
    fn wasm_with_filter_or_overlay_kind_is_rejected() {
        let pkg = TempPackage::new("tint-color");
        pkg.write("shaders/tint.wgsl", b"// tint");
        pkg.write("assets/orb.png", b"\x89PNG");
        pkg.write("plugin.wasm", b"\0asm\x01\0\0\0");

        let raw = add_root_key(&filter_toml("tint-color"), "wasm = \"plugin.wasm\"");
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert_eq!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid("wasm requires kind = \"interactive\"".into())
        );

        let raw = add_root_key(&overlay_toml("tint-color"), "wasm = \"plugin.wasm\"");
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert_eq!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid("wasm requires kind = \"interactive\"".into())
        );
    }

    #[test]
    fn wasm_path_traversal_and_non_wasm_extensions_are_rejected() {
        let pkg = TempPackage::new("spark");
        pkg.write("shaders/fx.wgsl", b"// fx");
        pkg.write("plugin.wasm", b"\0asm\x01\0\0\0");
        pkg.write("plugin.WASM", b"\0asm\x01\0\0\0");
        pkg.write("plugin.bin", b"\0asm\x01\0\0\0");

        for bad in [
            "../escape.wasm",
            "/abs/plugin.wasm",
            "plugin.WASM",
            "plugin.bin",
            ".wasm",
            "sub\\plugin.wasm",
        ] {
            let raw = interactive_toml("spark").replace(
                "wasm = \"plugin.wasm\"",
                &format!("wasm = {}", toml::Value::String(bad.into())),
            );
            let manifest = parse_manifest_toml(&raw).unwrap();
            let err = validate_manifest(&manifest, pkg.path()).unwrap_err();
            assert!(
                matches!(err, RejectionReason::ManifestInvalid(_)),
                "wasm path {bad:?} must reject: {err}"
            );
        }
    }

    #[test]
    fn interactive_manifest_rejects_assets_and_wrong_shader_count() {
        let pkg = TempPackage::new("spark");
        pkg.write("plugin.wasm", b"\0asm\x01\0\0\0");
        pkg.write("shaders/fx.wgsl", b"// fx");
        pkg.write("shaders/fx2.wgsl", b"// fx2");
        pkg.write("assets/tex.png", b"\x89PNG");

        // assets[] forbidden on interactive in M7.
        let with_asset = format!(
            "{}\n[[assets]]\nname = \"tex\"\nkind = \"png\"\npath = \"assets/tex.png\"\n",
            interactive_toml("spark")
        );
        let err =
            validate_manifest(&parse_manifest_toml(&with_asset).unwrap(), pkg.path()).unwrap_err();
        assert!(matches!(err, RejectionReason::ManifestInvalid(_)), "{err}");

        // Inferred interactive also rejects assets[].
        let inferred_with_asset = with_asset.replace("kind = \"interactive\"\n", "");
        let err = validate_manifest(
            &parse_manifest_toml(&inferred_with_asset).unwrap(),
            pkg.path(),
        )
        .unwrap_err();
        assert!(matches!(err, RejectionReason::ManifestInvalid(_)), "{err}");

        // 2 shaders rejected on interactive.
        let two_shaders = format!(
            "{}\n[[shaders]]\nname = \"fx2\"\npath = \"shaders/fx2.wgsl\"\nentry = \"fs_main\"\n",
            interactive_toml("spark")
        );
        let err =
            validate_manifest(&parse_manifest_toml(&two_shaders).unwrap(), pkg.path()).unwrap_err();
        assert!(matches!(err, RejectionReason::ManifestInvalid(_)), "{err}");

        // 0 shaders rejected on interactive.
        let zero_shaders = "id = \"spark\"\nversion = \"1.0.0\"\napi_version = 1\nkind = \"interactive\"\nwasm = \"plugin.wasm\"\n";
        let err =
            validate_manifest(&parse_manifest_toml(zero_shaders).unwrap(), pkg.path()).unwrap_err();
        assert!(matches!(err, RejectionReason::ManifestInvalid(_)), "{err}");
    }

    #[test]
    fn tier2_limits_bounds_and_alignment_are_enforced() {
        let pkg = TempPackage::new("spark");
        pkg.write("plugin.wasm", b"\0asm\x01\0\0\0");
        pkg.write("shaders/fx.wgsl", b"// fx");

        // wasmi_fuel == 0
        let raw = format!("{}\n[limits]\nwasmi_fuel = 0\n", interactive_toml("spark"));
        assert!(matches!(
            validate_manifest(&parse_manifest_toml(&raw).unwrap(), pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        // wasmi_fuel > UNTRUSTED_WASMI_FUEL
        let raw = format!(
            "{}\n[limits]\nwasmi_fuel = {}\n",
            interactive_toml("spark"),
            UNTRUSTED_WASMI_FUEL + 1
        );
        assert!(matches!(
            validate_manifest(&parse_manifest_toml(&raw).unwrap(), pkg.path()).unwrap_err(),
            RejectionReason::AssetBudget(_)
        ));

        // linear_memory_bytes < 65_536
        let raw = format!(
            "{}\n[limits]\nlinear_memory_bytes = 65535\n",
            interactive_toml("spark")
        );
        assert!(matches!(
            validate_manifest(&parse_manifest_toml(&raw).unwrap(), pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        // linear_memory_bytes > UNTRUSTED_LINEAR_MEMORY_BYTES (4 MiB)
        let raw = format!(
            "{}\n[limits]\nlinear_memory_bytes = {}\n",
            interactive_toml("spark"),
            UNTRUSTED_LINEAR_MEMORY_BYTES + 1
        );
        assert!(matches!(
            validate_manifest(&parse_manifest_toml(&raw).unwrap(), pkg.path()).unwrap_err(),
            RejectionReason::AssetBudget(_)
        ));

        // max_uniform_bytes < 16 or not a multiple of 16
        for bad in [0u64, 8, 24, 30, 65_520 + 4] {
            let raw = format!(
                "{}\n[limits]\nmax_uniform_bytes = {bad}\n",
                interactive_toml("spark")
            );
            assert!(
                matches!(
                    validate_manifest(&parse_manifest_toml(&raw).unwrap(), pkg.path()).unwrap_err(),
                    RejectionReason::ManifestInvalid(_)
                ),
                "max_uniform_bytes = {bad} must reject as ManifestInvalid"
            );
        }
    }

    #[test]
    fn unknown_capability_is_rejected() {
        let pkg = TempPackage::new("tint-color");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let raw = add_root_key(
            &filter_toml("tint-color"),
            "requires = [\"matting\", \"oracles\"]",
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert_eq!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::CapabilityUnavailable("oracles".into())
        );
        // Known capabilities (deduplicated downstream) pass validation.
        let raw = add_root_key(
            &filter_toml("tint-color"),
            "requires = [\"matting\", \"hands\", \"matting\"]",
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        validate_manifest(&manifest, pkg.path()).unwrap();
    }

    #[test]
    fn untrusted_shader_ceiling_is_enforced() {
        let pkg = TempPackage::new("multi");
        for i in 0..3 {
            pkg.write(&format!("shaders/s{i}.wgsl"), b"// s");
        }
        let raw = r#"
id = "multi"
version = "1.0.0"
api_version = 1

[[shaders]]
name = "s0"
path = "shaders/s0.wgsl"
entry = "fs_main"

[[shaders]]
name = "s1"
path = "shaders/s1.wgsl"
entry = "fs_main"

[[shaders]]
name = "s2"
path = "shaders/s2.wgsl"
entry = "fs_main"
"#;
        let manifest = parse_manifest_toml(raw).unwrap();
        assert_eq!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::AssetBudget(format!(
                "untrusted shader ceiling is {UNTRUSTED_SHADER_LIMIT}, found 3"
            ))
        );
    }

    #[test]
    fn untrusted_asset_ceiling_is_enforced() {
        let pkg = TempPackage::new("many-assets");
        let mut raw = String::from("id = \"many-assets\"\nversion = \"1.0.0\"\napi_version = 1\n");
        for i in 0..17 {
            pkg.write(&format!("assets/a{i}.png"), b"\x89PNG");
            raw.push_str(&format!(
                "\n[[assets]]\nname = \"a{i}\"\nkind = \"png\"\npath = \"assets/a{i}.png\"\n"
            ));
        }
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::AssetBudget(_)
        ));
    }

    #[test]
    fn lut_assets_are_rejected_in_m4() {
        let pkg = TempPackage::new("lut-pack");
        pkg.write("assets/grade.lut", b"lut");
        let raw = r#"
id = "lut-pack"
version = "1.0.0"
api_version = 1

[[assets]]
name = "grade"
kind = "lut"
path = "assets/grade.lut"
"#;
        let manifest = parse_manifest_toml(raw).unwrap();
        assert_eq!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid("lut assets not yet supported in M4".into())
        );
    }

    #[test]
    fn oversized_asset_is_rejected() {
        let pkg = TempPackage::new("big");
        let path = pkg.write("assets/big.png", b"\x89PNG");
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(MAX_ASSET_BYTES + 1).unwrap();
        drop(file);
        let raw = r#"
id = "big"
version = "1.0.0"
api_version = 1

[[assets]]
name = "big"
kind = "png"
path = "assets/big.png"
"#;
        // Order adjustment (spec.md §5.5): asset presence/size moved OUT of
        // `validate_manifest` into the host load pipeline's final stage (after
        // lint), so this test now pins the size ceiling via `load_package`
        // instead of `validate_manifest` — the old assertion called
        // `validate_manifest` and expected `AssetBudget` from it directly.
        pkg.write("manifest.toml", raw.as_bytes());
        let err = crate::host::PluginRegistry::load_package(pkg.path()).unwrap_err();
        assert!(
            matches!(err, PipelineError::AssetBudgetExceeded(_)),
            "{err}"
        );
    }

    #[test]
    fn slider_bounds_and_nan_are_rejected() {
        let pkg = TempPackage::new("p");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let mut raw = filter_toml("p");
        raw.push_str("\n[[params]]\nname = \"inverted\"\nkind = \"slider\"\nindex = 1\ndefault = 0.5\nmin = 0.8\nmax = 1.0\n");
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        // NaN cannot be expressed in TOML: construct the descriptor directly.
        let nan_manifest = PluginManifest {
            id: "p".into(),
            version: "1.0.0".into(),
            api_version: HOST_API_VERSION,
            kind: Some(LayerKind::Filter),
            requires: vec![],
            shaders: vec![ShaderEntry {
                name: "tint".into(),
                path: "shaders/tint.wgsl".into(),
                entry: "fs_main".into(),
                vertex_entry: "vs_main".into(),
                scale: 1.0,
                scope: LayerScope::All,
                blend: None,
            }],
            params: vec![ParamDescriptor::Slider {
                name: "nan".into(),
                index: 0,
                default: f32::NAN,
                min: 0.0,
                max: 1.0,
            }],
            assets: vec![],
            wasm: None,
            limits: None,
            name: None,
            publisher: None,
            description: None,
            released_at: None,
            icon: None,
            homepage: None,
            trusted: false,
        };
        assert!(matches!(
            validate_manifest(&nan_manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
    }

    #[test]
    fn choice_bounds_are_rejected() {
        let pkg = TempPackage::new("p");
        pkg.write("shaders/tint.wgsl", b"// tint");
        // Empty options.
        let raw = format!(
            "{}\n[[params]]\nname = \"pick\"\nkind = \"choice\"\nindex = 1\ndefault = 0\noptions = []\n",
            filter_toml("p")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        // Default beyond options.
        let raw = format!(
            "{}\n[[params]]\nname = \"pick\"\nkind = \"choice\"\nindex = 1\ndefault = 3\noptions = [\"a\", \"b\"]\n",
            filter_toml("p")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        // Empty option string (spec.md §5.2: options must be non-empty).
        let raw = format!(
            "{}\n[[params]]\nname = \"pick\"\nkind = \"choice\"\nindex = 1\ndefault = 0\noptions = [\"\", \"b\"]\n",
            filter_toml("p")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
    }

    #[test]
    fn color_bounds_and_nan_are_rejected() {
        let pkg = TempPackage::new("p");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let raw = format!(
            "{}\n[[params]]\nname = \"tint\"\nkind = \"color\"\nindex = 1\ndefault = [1.2, 0.0, 0.0, 1.0]\n",
            filter_toml("p")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        let mut nan_manifest = manifest;
        nan_manifest.params[1] = ParamDescriptor::Color {
            name: "tint".into(),
            index: 1,
            default: [f32::NAN, 0.0, 0.0, 1.0],
        };
        assert!(matches!(
            validate_manifest(&nan_manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
    }

    #[test]
    fn vec2_bounds_are_rejected() {
        let pkg = TempPackage::new("p");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let raw = format!(
            "{}\n[[params]]\nname = \"offset\"\nkind = \"vec2\"\nindex = 1\ndefault = [0.5, 0.5]\nmin = [0.9, 0.0]\nmax = [1.0, 1.0]\n",
            filter_toml("p")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        // NaN cannot be expressed in TOML: construct the descriptor directly.
        let mut nan_manifest = manifest;
        nan_manifest.params[1] = ParamDescriptor::Vec2 {
            name: "offset".into(),
            index: 1,
            default: [f32::NAN, 0.5],
            min: [0.0, 0.0],
            max: [1.0, 1.0],
        };
        assert!(matches!(
            validate_manifest(&nan_manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
    }

    #[test]
    fn param_index_must_be_contiguous_and_unique() {
        let pkg = TempPackage::new("p");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let raw = format!(
            "{}\n[[params]]\nname = \"skip\"\nkind = \"toggle\"\nindex = 3\ndefault = true\n",
            filter_toml("p")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
    }

    #[test]
    fn overlay_choice_asset_options_must_match_declared_assets() {
        let pkg = TempPackage::new("orb");
        pkg.write("assets/orb.png", b"\x89PNG");
        let raw =
            overlay_toml("orb").replace("options = [\"orb\"]", "options = [\"orb\", \"moon\"]");
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
    }

    #[test]
    fn kind_consistency_rules_are_enforced() {
        let pkg = TempPackage::new("k");
        pkg.write("shaders/tint.wgsl", b"// tint");
        pkg.write("shaders/extra.wgsl", b"// extra");
        pkg.write("assets/orb.png", b"\x89PNG");
        // Filter with two shaders (multi-pass rejected in M4).
        let raw = format!(
            "{}\n[[shaders]]\nname = \"extra\"\npath = \"shaders/extra.wgsl\"\nentry = \"fs_main\"\n",
            filter_toml("k")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        // Overlay with shaders.
        let raw = format!(
            "{}\n[[shaders]]\nname = \"tint\"\npath = \"shaders/tint.wgsl\"\nentry = \"fs_main\"\n",
            overlay_toml("k")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        // Interactive without wasm.
        let raw = filter_toml("k").replace("kind = \"filter\"", "kind = \"interactive\"");
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
        // Background is unsupported in M4.
        let raw = filter_toml("k").replace("kind = \"filter\"", "kind = \"background\"");
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
    }

    #[test]
    fn parent_dir_and_absolute_paths_are_rejected() {
        let pkg = TempPackage::new("p");
        pkg.write("shaders/tint.wgsl", b"// tint");
        for bad in [
            "../escape.wgsl",
            "shaders/../../escape.wgsl",
            "/etc/passwd",
            "",
        ] {
            let err = resolve_package_path(pkg.path(), bad).unwrap_err();
            assert!(
                matches!(err, RejectionReason::ManifestInvalid(_)),
                "{bad}: {err}"
            );
        }
        // A contained, existing path resolves.
        assert!(resolve_package_path(pkg.path(), "shaders/tint.wgsl").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_is_rejected() {
        let pkg = TempPackage::new("p");
        fs::create_dir_all(pkg.dir.join("shaders")).unwrap();
        // Target outside the package root.
        let outside = pkg.root.join("secret.wgsl");
        fs::write(&outside, b"// secret").unwrap();
        std::os::unix::fs::symlink(&outside, pkg.dir.join("shaders/evil.wgsl")).unwrap();
        let err = resolve_package_path(pkg.path(), "shaders/evil.wgsl").unwrap_err();
        assert!(matches!(err, RejectionReason::ManifestInvalid(_)), "{err}");
    }

    #[test]
    fn directory_as_file_is_rejected() {
        let pkg = TempPackage::new("p");
        fs::create_dir_all(pkg.dir.join("shaders/dir.wgsl")).unwrap();
        let err = resolve_package_path(pkg.path(), "shaders/dir.wgsl").unwrap_err();
        assert!(matches!(err, RejectionReason::ManifestInvalid(_)), "{err}");
    }

    #[test]
    fn load_plugin_manifest_reads_and_validates_end_to_end() {
        let pkg = TempPackage::new("tint-color");
        pkg.write("shaders/tint.wgsl", b"// tint");
        pkg.write("manifest.toml", filter_toml("tint-color").as_bytes());
        let manifest = load_plugin_manifest(pkg.path()).unwrap();
        assert_eq!(manifest.id, "tint-color");
        assert!(!manifest.trusted);
    }

    #[test]
    fn invalid_version_is_rejected() {
        let pkg = TempPackage::new("p");
        let raw = filter_toml("p").replace("version = \"1.0.0\"", "version = \"\"");
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ManifestInvalid(_)
        ));
    }

    // Review finding 43: `file` params are configurations the host cannot
    // honor — the UI requests custom assets only for Overlay layers, and
    // overlay resolution uses a SINGLE selected file param (extra ones are
    // silently ignored). Reject both shapes at load instead.

    #[test]
    fn file_param_on_filter_kind_is_rejected() {
        let pkg = TempPackage::new("p");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let raw = format!(
            "{}\n[[params]]\nname = \"custom\"\nkind = \"file\"\nindex = 1\nextensions = [\"png\"]\n",
            filter_toml("p")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(
            matches!(
                validate_manifest(&manifest, pkg.path()).unwrap_err(),
                RejectionReason::ManifestInvalid(_)
            ),
            "file param on a Filter manifest must be rejected at load"
        );
    }

    #[test]
    fn single_file_param_on_overlay_kind_is_accepted() {
        let pkg = TempPackage::new("p");
        pkg.write("assets/orb.png", b"");
        let raw = format!(
            "{}\n[[params]]\nname = \"custom\"\nkind = \"file\"\nindex = 1\nextensions = [\"png\"]\n",
            overlay_toml("p")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        validate_manifest(&manifest, pkg.path()).unwrap();
    }

    #[test]
    fn multiple_file_params_are_rejected() {
        let pkg = TempPackage::new("p");
        pkg.write("assets/orb.png", b"");
        let raw = format!(
            "{}\n[[params]]\nname = \"custom_a\"\nkind = \"file\"\nindex = 1\nextensions = [\"png\"]\n\n[[params]]\nname = \"custom_b\"\nkind = \"file\"\nindex = 2\nextensions = [\"png\"]\n",
            overlay_toml("p")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(
            matches!(
                validate_manifest(&manifest, pkg.path()).unwrap_err(),
                RejectionReason::ManifestInvalid(_)
            ),
            "multiple file params must be rejected (only one asset is resolvable)"
        );
    }

    #[test]
    fn limits_over_host_ceiling_is_rejected() {
        let pkg = TempPackage::new("p");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let raw = format!(
            "{}\n[limits]\nmax_uniform_bytes = {}\n",
            filter_toml("p"),
            MAX_UNIFORM_BYTES as u64 + 1
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::AssetBudget(_)
        ));
    }

    #[test]
    fn remaining_limits_fields_over_host_ceiling_are_rejected() {
        let pkg = TempPackage::new("p");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let cases = [
            ("max_shader_passes", UNTRUSTED_SHADER_LIMIT as u64 + 1),
            ("max_assets", UNTRUSTED_ASSET_LIMIT as u64 + 1),
            ("max_asset_bytes", MAX_ASSET_BYTES + 1),
        ];
        for (field, value) in cases {
            let raw = format!("{}\n[limits]\n{field} = {value}\n", filter_toml("p"));
            let manifest = parse_manifest_toml(&raw).unwrap();
            assert!(
                matches!(
                    validate_manifest(&manifest, pkg.path()).unwrap_err(),
                    RejectionReason::AssetBudget(_)
                ),
                "limits.{field} = {value} must exceed its host ceiling"
            );
        }
    }

    // Review finding 3 (spec.md §5.2 line 288): declared count ceilings apply
    // to the ACTUAL counts, not just the host-ceiling check.

    #[test]
    fn declared_max_assets_ceiling_caps_actual_count() {
        let pkg = TempPackage::new("two-orbs");
        let mut raw = String::from(
            "id = \"two-orbs\"\nversion = \"1.0.0\"\napi_version = 1\n\n[limits]\nmax_assets = 1\n",
        );
        for i in 0..2 {
            pkg.write(&format!("assets/a{i}.png"), b"\x89PNG");
            raw.push_str(&format!(
                "\n[[assets]]\nname = \"a{i}\"\nkind = \"png\"\npath = \"assets/a{i}.png\"\n"
            ));
        }
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert_eq!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::AssetBudget(
                "asset count 2 exceeds declared limits.max_assets 1".into()
            ),
            "2 assets against declared max_assets = 1 must reject as AssetBudget"
        );
    }

    #[test]
    fn declared_max_shader_passes_ceiling_caps_actual_count() {
        let pkg = TempPackage::new("two-shaders");
        for i in 0..2 {
            pkg.write(&format!("shaders/s{i}.wgsl"), b"// s");
        }
        let raw = "\nid = \"two-shaders\"\nversion = \"1.0.0\"\napi_version = 1\n\n[limits]\nmax_shader_passes = 1\n\n[[shaders]]\nname = \"s0\"\npath = \"shaders/s0.wgsl\"\nentry = \"fs_main\"\n\n[[shaders]]\nname = \"s1\"\npath = \"shaders/s1.wgsl\"\nentry = \"fs_main\"\n";
        let manifest = parse_manifest_toml(raw).unwrap();
        assert_eq!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::AssetBudget(
                "shader count 2 exceeds declared limits.max_shader_passes 1".into()
            ),
            "2 shaders against declared max_shader_passes = 1 must reject as AssetBudget"
        );
    }

    // Review finding 5 (spec.md §5.5): the api_version gate runs immediately
    // after the path-safe manifest read — before id/dir/version schema rules —
    // so a package with both a bad id and a wrong api_version reports
    // ApiVersion first.

    #[test]
    fn api_version_is_reported_before_id_and_dir_rules() {
        // Bad id (uppercase) AND mismatching directory AND wrong api_version:
        // ApiVersion must be the first reported rejection.
        let pkg = TempPackage::with_suffix("other", "");
        let raw = filter_toml("UPPER").replace("api_version = 1", "api_version = 2");
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert_eq!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::ApiVersion {
                found: 2,
                expected: HOST_API_VERSION
            }
        );
    }

    // Review finding 6 (spec.md §5.2): version is a minimal SemVer display
    // string — digits.digits.digits with optional -prerelease / +build.

    #[test]
    fn version_requires_minimal_semver_syntax() {
        for good in ["1.0.0", "1.0.0-beta.1", "10.20.30", "1.0.0-alpha+build.5"] {
            validate_version(good).unwrap_or_else(|e| panic!("version {good:?} must pass: {e}"));
        }
        for bad in [
            "not-a-version",
            "",
            "1",
            "1.0",
            "1.0.0.0",
            "v1.0.0",
            "1.0.0-",
            "1.0.0+",
        ] {
            assert!(
                matches!(
                    validate_version(bad).unwrap_err(),
                    RejectionReason::ManifestInvalid(_)
                ),
                "version {bad:?} must reject as ManifestInvalid"
            );
        }
    }

    // Review finding 7 (spec.md §5.2 line 303): Windows drive/prefix path forms
    // are rejected on non-Windows hosts too — OS-blind, no host-OS conditional
    // compilation.

    #[test]
    fn windows_drive_and_unc_paths_are_rejected() {
        let pkg = TempPackage::new("p");
        pkg.write("shaders/tint.wgsl", b"// tint");
        for bad in [
            "C:\\evil.png",
            "\\\\server\\share",
            "D:/x.png",
            "C:/evil.png",
            "shaders\\tint.wgsl",
        ] {
            let err = resolve_package_path(pkg.path(), bad).unwrap_err();
            assert!(
                matches!(err, RejectionReason::ManifestInvalid(_)),
                "path {bad:?} must reject: {err}"
            );
        }
    }

    fn asset_filter_toml(id: &str) -> String {
        format!(
            r#"
id = "{id}"
version = "1.0.0"
api_version = 1
kind = "filter"

[[shaders]]
name = "vbg"
path = "shaders/vbg.wgsl"
entry = "fs_main"

[[assets]]
name = "studio"
kind = "png"
path = "assets/studio.png"

[[params]]
name = "asset"
kind = "choice"
index = 0
default = 0
options = ["studio"]

[[params]]
name = "custom_bg"
kind = "file"
index = 1
extensions = ["png", "jpg"]
"#
        )
    }

    #[test]
    fn asset_backed_filter_manifest_with_file_param_is_accepted() {
        let pkg = TempPackage::new("vbg");
        pkg.write("shaders/vbg.wgsl", b"// vbg");
        pkg.write("assets/studio.png", b"\x89PNG");
        let manifest = parse_manifest_toml(&asset_filter_toml("vbg")).unwrap();
        assert_eq!(manifest.kind, Some(LayerKind::Filter));
        assert_eq!(manifest.assets.len(), 1);
        validate_manifest(&manifest, pkg.path()).unwrap();
    }

    #[test]
    fn asset_backed_filter_choice_asset_must_match_declared_assets() {
        let pkg = TempPackage::new("vbg");
        pkg.write("shaders/vbg.wgsl", b"// vbg");
        pkg.write("assets/studio.png", b"\x89PNG");
        let raw = asset_filter_toml("vbg").replace(
            "options = [\"studio\"]",
            "options = [\"studio\", \"ghost\"]",
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(
            matches!(
                validate_manifest(&manifest, pkg.path()).unwrap_err(),
                RejectionReason::ManifestInvalid(_)
            ),
            "asset-backed Filter choice \"asset\" must match declared assets[].name"
        );
    }

    #[test]
    fn multiple_file_params_on_filter_are_rejected() {
        let pkg = TempPackage::new("vbg");
        pkg.write("shaders/vbg.wgsl", b"// vbg");
        pkg.write("assets/studio.png", b"\x89PNG");
        let raw = format!(
            "{}\n[[params]]\nname = \"custom_extra\"\nkind = \"file\"\nindex = 2\nextensions = [\"png\"]\n",
            asset_filter_toml("vbg")
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(
            matches!(
                validate_manifest(&manifest, pkg.path()).unwrap_err(),
                RejectionReason::ManifestInvalid(_)
            ),
            "more than one file param on Filter must be rejected"
        );
    }

    #[test]
    fn asset_backed_filter_enforces_untrusted_asset_ceiling() {
        let pkg = TempPackage::new("many-filter-assets");
        pkg.write("shaders/vbg.wgsl", b"// vbg");
        let mut raw = String::from(
            "id = \"many-filter-assets\"\nversion = \"1.0.0\"\napi_version = 1\nkind = \"filter\"\n\n[[shaders]]\nname = \"vbg\"\npath = \"shaders/vbg.wgsl\"\nentry = \"fs_main\"\n",
        );
        for i in 0..=UNTRUSTED_ASSET_LIMIT {
            pkg.write(&format!("assets/a{i}.png"), b"\x89PNG");
            raw.push_str(&format!(
                "\n[[assets]]\nname = \"a{i}\"\nkind = \"png\"\npath = \"assets/a{i}.png\"\n"
            ));
        }
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert!(matches!(
            validate_manifest(&manifest, pkg.path()).unwrap_err(),
            RejectionReason::AssetBudget(_)
        ));
    }

    #[test]
    fn valid_display_metadata_fields_pass() {
        let pkg = TempPackage::new("meta-ok");
        pkg.write("shaders/tint.wgsl", b"// tint");
        pkg.write("assets/icon.png", b"\x89PNG");
        let raw = format!(
            "{}\n",
            filter_toml("meta-ok").replacen(
                "api_version = 1",
                "api_version = 1\nname = \"Meta OK\"\npublisher = \"GreenCam\"\ndescription = \"Applies a subtle tint filter.\"\nreleased_at = \"2024-02-29\"\nicon = \"assets/icon.png\"\nhomepage = \"https://github.com/acme/meta-ok\"",
                1,
            )
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        assert_eq!(manifest.name.as_deref(), Some("Meta OK"));
        assert_eq!(manifest.publisher.as_deref(), Some("GreenCam"));
        assert_eq!(manifest.released_at.as_deref(), Some("2024-02-29"));
        assert_eq!(manifest.icon.as_deref(), Some("assets/icon.png"));
        assert_eq!(
            manifest.homepage.as_deref(),
            Some("https://github.com/acme/meta-ok")
        );
        assert!(!manifest.trusted);
        validate_manifest(&manifest, pkg.path()).unwrap();
    }

    #[test]
    fn invalid_display_text_fields_are_rejected() {
        let pkg = TempPackage::new("meta-text");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let too_long_65 = "a".repeat(65);
        let too_long_281 = "a".repeat(281);
        for (field, value) in [
            ("name", ""),
            ("name", "   "),
            ("name", too_long_65.as_str()),
            ("name", "bad\nname"),
            ("publisher", ""),
            ("publisher", "   \t"),
            ("publisher", too_long_65.as_str()),
            ("publisher", "bad\tpub"),
            ("description", ""),
            ("description", "  "),
            ("description", too_long_281.as_str()),
            ("description", "line1\nline2"),
        ] {
            let line = format!("{field} = {}", toml::Value::String(value.into()));
            let raw = add_root_key(&filter_toml("meta-text"), &line);
            let manifest = parse_manifest_toml(&raw).unwrap();
            let err = validate_manifest(&manifest, pkg.path()).unwrap_err();
            assert!(
                matches!(err, RejectionReason::ManifestInvalid(_)),
                "{field}={value:?} must reject: {err}"
            );
        }
    }

    #[test]
    fn released_at_enforces_real_gregorian_calendar() {
        let pkg = TempPackage::new("meta-date");
        pkg.write("shaders/tint.wgsl", b"// tint");
        for good in ["2024-02-29", "2026-12-24", "2000-02-29", "2026-01-31"] {
            let raw = add_root_key(
                &filter_toml("meta-date"),
                &format!("released_at = \"{good}\""),
            );
            let manifest = parse_manifest_toml(&raw).unwrap();
            validate_manifest(&manifest, pkg.path())
                .unwrap_or_else(|e| panic!("date {good} must pass: {e}"));
        }
        for bad in [
            "2026-02-31",
            "2026-02-29",
            "1900-02-29",
            "2026-04-31",
            "2026-00-10",
            "2026-13-01",
            "2026-01-00",
            "0000-01-01",
            "2026-2-01",
            "2026/02/01",
        ] {
            let raw = add_root_key(
                &filter_toml("meta-date"),
                &format!("released_at = \"{bad}\""),
            );
            let manifest = parse_manifest_toml(&raw).unwrap();
            let err = validate_manifest(&manifest, pkg.path()).unwrap_err();
            assert!(
                matches!(err, RejectionReason::ManifestInvalid(_)),
                "date {bad:?} must reject: {err}"
            );
        }
    }

    #[test]
    fn icon_extension_and_traversal_are_rejected() {
        let pkg = TempPackage::new("meta-icon");
        pkg.write("shaders/tint.wgsl", b"// tint");
        pkg.write("assets/icon.PNG", b"\x89PNG");
        pkg.write("assets/icon.gif", b"GIF89a");
        for bad in [
            "assets/icon.PNG",
            "assets/icon.gif",
            ".png",
            "../outside.png",
            "/abs/icon.png",
            "assets\\icon.png",
        ] {
            let raw = add_root_key(
                &filter_toml("meta-icon"),
                &format!("icon = {}", toml::Value::String(bad.into())),
            );
            let manifest = parse_manifest_toml(&raw).unwrap();
            let err = validate_manifest(&manifest, pkg.path()).unwrap_err();
            assert!(
                matches!(err, RejectionReason::ManifestInvalid(_)),
                "icon {bad:?} must reject: {err}"
            );
        }
    }

    #[test]
    fn homepage_requires_https_bounded_no_whitespace() {
        let pkg = TempPackage::new("meta-home");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let good = add_root_key(
            &filter_toml("meta-home"),
            "homepage = \"https://github.com/acme/meta-home\"",
        );
        validate_manifest(&parse_manifest_toml(&good).unwrap(), pkg.path()).unwrap();

        let too_long = format!("https://example.com/{}", "a".repeat(240));
        for bad in [
            "http://example.com",
            "https://",
            "https://example.com/a b",
            "https://example.com/a\nb",
            too_long.as_str(),
        ] {
            let raw = add_root_key(
                &filter_toml("meta-home"),
                &format!("homepage = {}", toml::Value::String(bad.into())),
            );
            let manifest = parse_manifest_toml(&raw).unwrap();
            let err = validate_manifest(&manifest, pkg.path()).unwrap_err();
            assert!(
                matches!(err, RejectionReason::ManifestInvalid(_)),
                "homepage {bad:?} must reject: {err}"
            );
        }
    }

    #[test]
    fn metadata_validation_runs_after_param_validation() {
        let pkg = TempPackage::new("meta-order");
        pkg.write("shaders/tint.wgsl", b"// tint");
        // Bad param index AND bad released_at: param error message must surface first.
        let raw = format!(
            "{}\n[[params]]\nname = \"bad\"\nkind = \"toggle\"\nindex = 9\ndefault = true\n",
            add_root_key(&filter_toml("meta-order"), "released_at = \"2026-02-31\""),
        );
        let manifest = parse_manifest_toml(&raw).unwrap();
        let err = validate_manifest(&manifest, pkg.path()).unwrap_err();
        assert!(
            err.to_string().contains("index 9"),
            "expected param error before metadata error, got: {err}"
        );
    }

    #[test]
    fn icon_size_caps_are_enforced_in_load_pipeline() {
        let pkg = TempPackage::new("meta-icon-size");
        pkg.write("shaders/tint.wgsl", b"// tint");
        let valid_wgsl = br#"
struct Tier1Params { strength: f32 }
@group(0) @binding(0) var<uniform> params: Tier1Params;
@vertex fn vs_main() -> @builtin(position) vec4f { return vec4f(0.0); }
@fragment fn fs_main() -> @location(0) vec4f { return vec4f(params.strength); }
"#;
        pkg.write("shaders/tint.wgsl", valid_wgsl);
        let manifest_raw =
            add_root_key(&filter_toml("meta-icon-size"), "icon = \"assets/icon.png\"");
        pkg.write("manifest.toml", manifest_raw.as_bytes());

        // Empty icon rejected.
        pkg.write("assets/icon.png", b"");
        let err = crate::host::PluginRegistry::load_package(pkg.path()).unwrap_err();
        assert!(
            matches!(err, PipelineError::AssetBudgetExceeded(_)),
            "{err}"
        );

        // Oversized icon (> MAX_ICON_BYTES) rejected.
        let oversized = vec![0u8; (MAX_ICON_BYTES + 1) as usize];
        pkg.write("assets/icon.png", &oversized);
        let err = crate::host::PluginRegistry::load_package(pkg.path()).unwrap_err();
        assert!(
            matches!(err, PipelineError::AssetBudgetExceeded(_)),
            "{err}"
        );

        // Exact ceiling passes.
        let exact = vec![1u8; MAX_ICON_BYTES as usize];
        pkg.write("assets/icon.png", &exact);
        crate::host::PluginRegistry::load_package(pkg.path()).unwrap();
    }
}
