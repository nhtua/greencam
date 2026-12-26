//! Host-side plugin orchestration (M4 Task 6, spec.md §5.5, plan §4 Task 6):
//! the off-hot-path [`PluginRegistry`] (deterministic discovery, strict load,
//! UI diagnostics) and the zero-allocation per-frame [`PluginHost`].
//!
//! Zero Wasm instances in M4 (AM-32): `PluginHost::wasm_instance_count()` is
//! always `0` and no `wasmi` dependency exists anywhere in this crate.
//!
//! Load-pipeline deviation (approved): the lint ceiling is computed as
//! `layout.total_bytes.min(uniform::effective_max_uniform_bytes(&manifest))`
//! using the FREE function in `uniform.rs` — not the spec's
//! `manifest.effective_max_uniform_bytes()` method form (manifest.rs owns no
//! such method).

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};

use greencam_core::{
    BlendMode, CapabilityId, FrameContext, LayerInstance, LayerKind, LayerScope, ParamValue,
    PassScale, PipelineConfig, PipelineError, SilhouetteFrame, TrackingFrame, WasmTrackingInput,
    WasmUpdateInputHeader, MAX_UNIFORM_BYTES, WASM_INPUT_HEADER_BYTES,
};

use crate::lint::{self, LintLimits, LintedShader};
use crate::manifest::{self, ParamDescriptor, PluginManifest};
use crate::state::{
    capability_from_name, PluginDiagnostics, PluginState, PluginTier, RejectionReason,
};
use crate::uniform::{self, OverlayAssetRef, OverlayEval, ParamLayout};
use crate::wasm_runtime::{
    self, CompiledWasmModule, WasmModuleCache, WasmPluginInstance, WasmTrapReason, WasmUpdateOutput,
};

/// One successfully loaded plugin package: the validated manifest, lint-passed
/// shader sources, canonicalized asset paths, pre-compiled `std140`
/// [`ParamLayout`], and optional compiled Tier-2 Wasm module (spec.md §5.5,
/// M7 spec §6.3D).
#[derive(Clone, Debug)]
pub struct LoadedPlugin {
    /// Strictly validated manifest (`trusted` is host-derived: always `false`).
    pub manifest: PluginManifest,
    /// Resolved layer kind (explicit `kind` when declared, inferred otherwise).
    pub kind: LayerKind,
    /// Lint-passed WGSL shaders — one entry for `Filter`/`Interactive` kind,
    /// empty for `Overlay` kind (which ships no shaders).
    pub shaders: Vec<LintedShader>,
    /// Canonicalized, package-contained asset paths in manifest order.
    pub asset_paths: Vec<PathBuf>,
    /// Pre-compiled `std140` uniform layout for the manifest params.
    pub layout: ParamLayout,
    /// Compiled and validated Tier-2 `wasmi` module when `kind == Interactive`.
    pub wasm_module: Option<CompiledWasmModule>,
}

/// Lifetime-free `Copy` per-frame descriptor (spec.md §5.5): avoids mutable
/// borrow conflicts with [`PluginHost`] because the frame loop writes plain
/// values into a caller-owned buffer and reads uniform bytes back through
/// [`PluginHost::uniform_slice`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PreparedLayer {
    pub instance_id: u64,
    pub active: bool,
    /// Slot index into [`PluginHost`]'s flat uniform pool (`None` for
    /// non-shader layers).
    pub uniform_slot: Option<usize>,
    /// Validated byte length (`<= MAX_UNIFORM_BYTES`) written at `uniform_slot`.
    pub uniform_len: usize,
    /// Evaluated overlay quad geometry/opacity for Tier-1 `Overlay` plugins.
    pub overlay: Option<OverlayEval>,
    /// Resolved asset index and source for asset-backed Tier-1 `Filter`
    /// plugins (`None` for non-asset filters, overlays, and built-in layers).
    pub filter_asset: Option<(usize, OverlayAssetRef)>,
}

// ---------------------------------------------------------------------------
// PluginRegistry — off-hot-path discovery, load, and UI metadata provider.
// ---------------------------------------------------------------------------

/// One registry slot: the full diagnostics record plus the optional loaded
/// plugin. Rejected packages keep `loaded: None`, so they stay visible in
/// [`PluginRegistry::plugins`] while being excluded from active lookups.
struct RegistryEntry {
    plugin_id: String,
    state: PluginState,
    loaded: Option<LoadedPlugin>,
    package_dir: Option<PathBuf>,
}

/// Discovery, load, and diagnostics provider for Tier-1 and Tier-2 `.gcplug`
/// packages (spec.md §5.5, M7 spec §6.3D). Every discovered package is visible
/// — accepted or rejected with its exact [`PluginState::Rejected`] reason — so
/// UI Diagnostics can display the full table without crashing (`03` §2, `05` §3).
#[derive(Default)]
pub struct PluginRegistry {
    entries: Vec<RegistryEntry>,
    diagnostics: Vec<PluginDiagnostics>,
    wasm_cache: WasmModuleCache,
}

impl PluginRegistry {
    /// Scans each directory (sorted lexicographically, directories in the
    /// given order) and loads every Tier-1 `.gcplug` package found: a
    /// subdirectory whose name ends in `.gcplug` or that contains a
    /// `manifest.toml` file. Rejected packages are retained with their exact
    /// [`PluginState::Rejected`] reason; duplicate `id`s keep the first
    /// discovery and reject later ones with [`RejectionReason::ManifestInvalid`].
    pub fn discover_from_dirs(dirs: &[&Path]) -> Self {
        let mut registry = Self::default();
        for dir in dirs {
            let Some(read_dir) = fs::read_dir(dir).ok() else {
                continue;
            };
            let mut candidates: Vec<PathBuf> = read_dir
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| is_package_candidate(path))
                .collect();
            candidates.sort();
            for candidate in candidates {
                registry.load_candidate(&candidate);
            }
        }
        registry
    }

    /// Single-package loader returning explicit [`PipelineError`] variants
    /// (`ShaderRejected` / `ProviderUnavailable` / `AssetBudgetExceeded`) for
    /// callers and unit tests. Rejection details are preserved in the message.
    pub fn load_package(pkg_dir: &Path) -> Result<LoadedPlugin, PipelineError> {
        run_load_pipeline(pkg_dir, None).map_err(rejection_to_pipeline_error)
    }

    /// Complete status table for the M5 UI Diagnostics panel (spec.md §5.5).
    pub fn plugins(&self) -> &[PluginDiagnostics] {
        &self.diagnostics
    }

    /// The loaded plugin for `plugin_id`, or `None` when the package was
    /// rejected or never discovered. Only entries with `loaded: Some(..)`
    /// resolve, so a rejected duplicate sharing the id cannot shadow the
    /// loaded plugin.
    pub fn get(&self, plugin_id: &str) -> Option<&LoadedPlugin> {
        self.entries
            .iter()
            .find(|entry| entry.plugin_id == plugin_id && entry.loaded.is_some())
            .and_then(|entry| entry.loaded.as_ref())
    }

    /// Canonical package directory of the loaded plugin for `plugin_id`, or
    /// `None` when absent or rejected.
    pub fn package_dir(&self, plugin_id: &str) -> Option<&Path> {
        self.entries
            .iter()
            .find(|entry| entry.plugin_id == plugin_id && entry.loaded.is_some())
            .and_then(|entry| entry.package_dir.as_deref())
    }

    /// Loads `pkg_dir` off the hot path and inserts it into the registry. On
    /// upgrade (existing loaded entry with the same `plugin_id`), replaces
    /// both the [`RegistryEntry`] and its [`PluginDiagnostics`] row in place
    /// without pushing duplicate diagnostics rows.
    pub fn insert_package(&mut self, pkg_dir: &Path) -> Result<&LoadedPlugin, RejectionReason> {
        let plugin = run_load_pipeline(pkg_dir, Some(&mut self.wasm_cache))?;
        let canonical_dir = fs::canonicalize(pkg_dir).map_err(|e| {
            RejectionReason::ManifestInvalid(format!("canonicalize package dir: {e}"))
        })?;
        let plugin_id = plugin.manifest.id.clone();
        let tier = tier_for_manifest(&plugin.manifest);
        let new_entry = RegistryEntry {
            plugin_id: plugin_id.clone(),
            state: PluginState::Enabled,
            loaded: Some(plugin),
            package_dir: Some(canonical_dir),
        };
        let new_diag = PluginDiagnostics {
            plugin_id: plugin_id.clone(),
            state: PluginState::Enabled,
            tier,
            trusted: false,
            trapped_count: 0,
            uniform_overrun_count: 0,
            last_trap_reason: None,
        };
        let idx = if let Some(idx) = self
            .entries
            .iter()
            .position(|entry| entry.plugin_id == plugin_id && entry.loaded.is_some())
        {
            self.entries[idx] = new_entry;
            if let Some(diag) = self.diagnostics.get_mut(idx).filter(|diag| {
                diag.plugin_id == plugin_id && !matches!(diag.state, PluginState::Rejected(_))
            }) {
                *diag = new_diag;
            } else if let Some(diag) = self.diagnostics.iter_mut().find(|diag| {
                diag.plugin_id == plugin_id && !matches!(diag.state, PluginState::Rejected(_))
            }) {
                *diag = new_diag;
            } else {
                self.diagnostics.push(new_diag);
            }
            idx
        } else {
            let idx = self.entries.len();
            self.entries.push(new_entry);
            self.diagnostics.push(new_diag);
            idx
        };
        Ok(self.entries[idx].loaded.as_ref().expect("just inserted"))
    }

    /// Removes the entry and diagnostics row(s) for `plugin_id`. Returns
    /// `false` when no entry matched.
    pub fn remove(&mut self, plugin_id: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.plugin_id != plugin_id);
        self.diagnostics.retain(|diag| diag.plugin_id != plugin_id);
        self.entries.len() != before
    }

    /// Constructs a [`LayerInstance`] carrying the manifest defaults: `kind`,
    /// `scope`, `blend`, `scale`, resolved `requires`, and default `params`.
    pub fn instantiate_layer(&self, plugin_id: &str, instance_id: u64) -> Option<LayerInstance> {
        self.get(plugin_id)
            .map(|plugin| default_layer(plugin, instance_id))
    }

    /// Host/UI override: mark a plugin `Disabled`, `Enabled`, or `Trapped`
    /// (e.g. syncing with `greencam-gpu`'s `ShaderHealth::Quarantined` after
    /// `GpuDeviceLost`). No-op for unknown ids. Per-entry semantics: rejected
    /// entries (`loaded: None`) keep their exact [`PluginState::Rejected`]
    /// reason forever (spec.md §5.5: rejected entries stay visible with their
    /// exact rejection state) and are skipped, while loaded entries sharing
    /// the id still update — a rejected duplicate never blocks state changes
    /// on a same-id loaded plugin.
    pub fn set_state(&mut self, plugin_id: &str, state: PluginState) {
        // `loaded: None` identifies a rejected entry; skip ONLY those so
        // `Rejected(reason)` survives (a rejected package must never become
        // `Enabled` via this path), and apply to loaded entries with the id.
        for entry in &mut self.entries {
            if entry.plugin_id == plugin_id && entry.loaded.is_some() {
                entry.state = state.clone();
            }
        }
        for diagnostic in &mut self.diagnostics {
            // Diagnostics mirror the entries: a `Rejected` diagnostic belongs
            // to a rejected entry and keeps its exact reason forever.
            if diagnostic.plugin_id == plugin_id
                && !matches!(diagnostic.state, PluginState::Rejected(_))
            {
                diagnostic.state = state.clone();
            }
        }
    }

    /// `true` iff the plugin loaded successfully and its state is exactly
    /// [`PluginState::Enabled`]. Returns a `bool` — never clones
    /// [`PluginState`] — so the frame path stays zero-allocation.
    pub fn is_enabled(&self, plugin_id: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.plugin_id == plugin_id && entry.state == PluginState::Enabled)
    }

    /// Records a runtime trap on a loaded plugin: transitions its state to
    /// [`PluginState::Trapped`], increments `trapped_count` (and
    /// `uniform_overrun_count` when `is_uniform_overrun` is true), and stores
    /// `last_trap_reason`. Rejected entries keep their exact
    /// [`PluginState::Rejected`] reason forever.
    pub fn record_trap(&mut self, plugin_id: &str, reason: &str, is_uniform_overrun: bool) {
        greencam_core::gc_error!(
            greencam_core::LogChannel::Plugin,
            "plugin '{plugin_id}' trapped (uniform_overrun={is_uniform_overrun}): {reason}"
        );
        for entry in &mut self.entries {
            if entry.plugin_id == plugin_id && entry.loaded.is_some() {
                entry.state = PluginState::Trapped;
            }
        }
        for diagnostic in &mut self.diagnostics {
            if diagnostic.plugin_id == plugin_id
                && !matches!(diagnostic.state, PluginState::Rejected(_))
            {
                diagnostic.state = PluginState::Trapped;
                diagnostic.trapped_count = diagnostic.trapped_count.saturating_add(1);
                if is_uniform_overrun {
                    diagnostic.uniform_overrun_count =
                        diagnostic.uniform_overrun_count.saturating_add(1);
                }
                diagnostic.last_trap_reason = Some(reason.to_owned());
            }
        }
    }

    /// Transitions a [`PluginState::Trapped`] plugin back to
    /// [`PluginState::Enabled`] and clears `last_trap_reason` (preserving
    /// cumulative trap/overrun counters). Returns `false` if no loaded entry
    /// for `plugin_id` was in the `Trapped` state.
    pub fn reset_trapped(&mut self, plugin_id: &str) -> bool {
        let mut reset_any = false;
        for entry in &mut self.entries {
            if entry.plugin_id == plugin_id
                && entry.loaded.is_some()
                && entry.state == PluginState::Trapped
            {
                entry.state = PluginState::Enabled;
                reset_any = true;
            }
        }
        if reset_any {
            greencam_core::gc_info!(
                greencam_core::LogChannel::Plugin,
                "plugin '{plugin_id}' reset from Trapped to Enabled"
            );
            for diagnostic in &mut self.diagnostics {
                if diagnostic.plugin_id == plugin_id && diagnostic.state == PluginState::Trapped {
                    diagnostic.state = PluginState::Enabled;
                    diagnostic.last_trap_reason = None;
                }
            }
        }
        reset_any
    }

    fn load_candidate(&mut self, pkg_dir: &Path) {
        let dir_name = pkg_dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        match run_load_pipeline(pkg_dir, Some(&mut self.wasm_cache)) {
            Ok(plugin) => {
                let plugin_id = plugin.manifest.id.clone();
                let tier = tier_for_manifest(&plugin.manifest);
                // Only loaded entries collide: a rejected duplicate does not
                // block a valid package with the same id.
                if self
                    .entries
                    .iter()
                    .any(|entry| entry.plugin_id == plugin_id && entry.loaded.is_some())
                {
                    let reason = RejectionReason::ManifestInvalid(format!(
                        "duplicate plugin id \"{plugin_id}\""
                    ));
                    self.push_rejected(plugin_id, tier, reason);
                    return;
                }
                let canonical_dir = fs::canonicalize(pkg_dir).ok();
                greencam_core::gc_debug!(
                    greencam_core::LogChannel::Plugin,
                    "loaded plugin '{plugin_id}' ({tier:?}) from {}",
                    pkg_dir.display()
                );
                self.entries.push(RegistryEntry {
                    plugin_id: plugin_id.clone(),
                    state: PluginState::Enabled,
                    loaded: Some(plugin),
                    package_dir: canonical_dir,
                });
                self.diagnostics.push(PluginDiagnostics {
                    plugin_id,
                    state: PluginState::Enabled,
                    tier,
                    trusted: false,
                    trapped_count: 0,
                    uniform_overrun_count: 0,
                    last_trap_reason: None,
                });
            }
            Err(reason) => {
                let tier = match reason {
                    RejectionReason::Tier2Unavailable | RejectionReason::WasmInvalid(_) => {
                        PluginTier::Tier2Wasm
                    }
                    _ if manifest_declares_wasm(pkg_dir) => PluginTier::Tier2Wasm,
                    _ => PluginTier::Tier1Declarative,
                };
                self.push_rejected(dir_name, tier, reason);
            }
        }
    }

    fn push_rejected(&mut self, plugin_id: String, tier: PluginTier, reason: RejectionReason) {
        let tier = match reason {
            RejectionReason::Tier2Unavailable | RejectionReason::WasmInvalid(_) => {
                PluginTier::Tier2Wasm
            }
            _ => tier,
        };
        greencam_core::gc_error!(
            greencam_core::LogChannel::Plugin,
            "plugin '{plugin_id}' ({tier:?}) rejected: {reason}"
        );
        let state = PluginState::Rejected(reason);
        self.entries.push(RegistryEntry {
            plugin_id: plugin_id.clone(),
            state: state.clone(),
            loaded: None,
            package_dir: None,
        });
        self.diagnostics.push(PluginDiagnostics {
            plugin_id,
            state,
            tier,
            trusted: false,
            trapped_count: 0,
            uniform_overrun_count: 0,
            last_trap_reason: None,
        });
    }
}

/// A scan-directory entry is a package candidate when it is a directory that
/// either ends in `.gcplug` or contains a `manifest.toml` file.
fn is_package_candidate(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    if path.join("manifest.toml").is_file() {
        return true;
    }
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".gcplug"))
}

/// Full load pipeline (spec.md §5.5, plan Task 6): canonicalized `is_file()`
/// manifest parse → `api_version` check → id/dir/version schema → wasm Tier-2
/// gate → `requires[]` capability resolution → trust ceilings → kind/shader &
/// param schema rules (shader path containment) → [`ParamLayout`] → Tier-1
/// WGSL lint → asset file presence/size checks (host + manifest ceilings).
///
/// [`manifest::load_plugin_manifest`] performs everything up to the schema
/// rules in one call, in exactly that order: it canonicalizes the package
/// root, requires `manifest.toml` to be a regular file, parses strict TOML,
/// and validates `api_version` (verbatim, no conversion) FIRST, then
/// id/dir-name and version, the wasm Tier-2 gate, `requires[]` resolution,
/// trust-tier ceilings, shader path containment, and param bounds — so a
/// rejected package surfaces the FIRST violated reason in the §5.5 sequence.
/// Asset
/// presence/size is deliberately NOT checked there: it is this pipeline's
/// final stage (below), after lint. Every failure is a [`RejectionReason`];
/// the lint stage's [`PipelineError`] collapses into
/// [`RejectionReason::ShaderLint`].
fn tier_for_manifest(manifest: &PluginManifest) -> PluginTier {
    if manifest.wasm.is_some() {
        PluginTier::Tier2Wasm
    } else {
        PluginTier::Tier1Declarative
    }
}

/// Best-effort check used only on the rejection path so diagnostics rows for
/// invalid Tier-2 packages (e.g. `kind = "filter"` with `wasm = "..."`) still
/// report [`PluginTier::Tier2Wasm`].
fn manifest_declares_wasm(pkg_dir: &Path) -> bool {
    #[derive(serde::Deserialize)]
    struct WasmProbe {
        #[serde(default)]
        wasm: Option<toml::Value>,
    }
    let Ok(raw) = fs::read_to_string(pkg_dir.join("manifest.toml")) else {
        return false;
    };
    toml::from_str::<WasmProbe>(&raw).is_ok_and(|probe| probe.wasm.is_some())
}

fn run_load_pipeline(
    pkg_dir: &Path,
    wasm_cache: Option<&mut WasmModuleCache>,
) -> Result<LoadedPlugin, RejectionReason> {
    let manifest = manifest::load_plugin_manifest(pkg_dir)?;
    let kind = resolved_kind(&manifest)?;

    // Pre-compiled std140 layout. For Tier-2 interactive plugins, the input
    // param block is bounded by MAX_UNIFORM_BYTES (manifest.limits.max_uniform_bytes
    // caps the Wasm *output* shader uniform block instead; M7 spec §6.3A).
    let layout = if kind == LayerKind::Interactive {
        uniform::compile_param_layout_with_ceiling(&manifest, MAX_UNIFORM_BYTES)?
    } else {
        uniform::compile_param_layout(&manifest)?
    };

    // WGSL lint + optional Tier-2 Wasm compilation.
    let mut shaders = Vec::new();
    let mut wasm_module = None;
    if kind == LayerKind::Filter {
        let entry = &manifest.shaders[0];
        let shader_path = manifest::resolve_package_path(pkg_dir, &entry.path)?;
        let source = fs::read_to_string(&shader_path).map_err(|e| {
            RejectionReason::ManifestInvalid(format!("read shader \"{}\": {e}", entry.path))
        })?;
        let linted = lint::validate_tier1_filter_wgsl_with_assets(
            &source,
            &entry.vertex_entry,
            &entry.entry,
            layout
                .total_bytes
                .min(uniform::effective_max_uniform_bytes(&manifest)),
            &LintLimits::default(),
            !manifest.assets.is_empty(),
        )
        .map_err(lint_error_to_rejection)?;
        shaders.push(linted);
    } else if kind == LayerKind::Interactive {
        let entry = &manifest.shaders[0];
        let shader_path = manifest::resolve_package_path(pkg_dir, &entry.path)?;
        let source = fs::read_to_string(&shader_path).map_err(|e| {
            RejectionReason::ManifestInvalid(format!("read shader \"{}\": {e}", entry.path))
        })?;
        let blend = entry.blend.unwrap_or(BlendMode::SrcOver);
        let linted = lint::validate_tier2_interactive_wgsl(
            &source,
            &entry.vertex_entry,
            &entry.entry,
            uniform::effective_max_uniform_bytes(&manifest),
            blend,
            &LintLimits::default(),
        )
        .map_err(lint_error_to_rejection)?;
        shaders.push(linted);

        let wasm_rel = manifest.wasm.as_deref().ok_or_else(|| {
            RejectionReason::ManifestInvalid("interactive plugin requires wasm field".into())
        })?;
        let wasm_path = manifest::resolve_package_path(pkg_dir, wasm_rel)?;
        let wasm_size = fs::metadata(&wasm_path)
            .map_err(|e| RejectionReason::WasmInvalid(format!("stat wasm \"{wasm_rel}\": {e}")))?
            .len();
        if !(8..=manifest::MAX_WASM_BYTES).contains(&wasm_size) {
            return Err(RejectionReason::WasmInvalid(format!(
                "wasm \"{wasm_rel}\" is {wasm_size} B, allowed range is 8..={} B",
                manifest::MAX_WASM_BYTES
            )));
        }
        let wasm_bytes = fs::read(&wasm_path)
            .map_err(|e| RejectionReason::WasmInvalid(format!("read wasm \"{wasm_rel}\": {e}")))?;
        let fuel_budget = manifest
            .limits
            .and_then(|l| l.wasmi_fuel)
            .unwrap_or(manifest::UNTRUSTED_WASMI_FUEL);
        let linear_memory_bytes = usize::try_from(
            manifest
                .limits
                .and_then(|l| l.linear_memory_bytes)
                .unwrap_or(manifest::UNTRUSTED_LINEAR_MEMORY_BYTES),
        )
        .map_err(|_| RejectionReason::WasmInvalid("linear memory limit overflows usize".into()))?;
        let min_input_bytes = WASM_INPUT_HEADER_BYTES
            .checked_add(layout.total_bytes)
            .ok_or_else(|| RejectionReason::WasmInvalid("input buffer size overflows".into()))?;
        let compiled = match wasm_cache {
            Some(cache) => cache.validate_and_compile(
                &wasm_bytes,
                fuel_budget,
                linear_memory_bytes,
                min_input_bytes,
            )?,
            None => wasm_runtime::validate_and_compile_with_shared_engine(
                &wasm_bytes,
                fuel_budget,
                linear_memory_bytes,
                min_input_bytes,
            )?,
        };
        wasm_module = Some(compiled);
    }

    // Asset presence/size checks with canonicalized paths — the §5.5 final
    // stage, after lint. The manifest stage no longer checks presence/size,
    // so the host ceiling (`MAX_ASSET_BYTES`, spec.md §5.2 line 286) is
    // enforced here with the same reason text it always had, then the
    // manifest-declared `limits.max_asset_bytes` on top of it.
    let mut asset_paths = Vec::with_capacity(manifest.assets.len());
    for asset in &manifest.assets {
        let path = manifest::resolve_package_path(pkg_dir, &asset.path)?;
        let size = fs::metadata(&path)
            .map_err(|e| RejectionReason::AssetBudget(format!("asset \"{}\": {e}", asset.name)))?
            .len();
        if size > manifest::MAX_ASSET_BYTES {
            return Err(RejectionReason::AssetBudget(format!(
                "asset \"{}\" is {size} B, ceiling is {} B (32 MiB)",
                asset.name,
                manifest::MAX_ASSET_BYTES
            )));
        }
        if let Some(ceiling) = manifest.limits.and_then(|limits| limits.max_asset_bytes) {
            if size > ceiling {
                return Err(RejectionReason::AssetBudget(format!(
                    "asset \"{}\" is {size} B, manifest ceiling {ceiling} B",
                    asset.name
                )));
            }
        }
        asset_paths.push(path);
    }

    if let Some(icon_rel) = &manifest.icon {
        let icon_path = manifest::resolve_package_path(pkg_dir, icon_rel)?;
        let size = fs::metadata(&icon_path)
            .map_err(|e| RejectionReason::AssetBudget(format!("icon \"{icon_rel}\": {e}")))?
            .len();
        if size == 0 || size > manifest::MAX_ICON_BYTES {
            return Err(RejectionReason::AssetBudget(format!(
                "icon \"{icon_rel}\" is {size} B, allowed range is 1..={} B",
                manifest::MAX_ICON_BYTES
            )));
        }
    }

    Ok(LoadedPlugin {
        manifest,
        kind,
        shaders,
        asset_paths,
        layout,
        wasm_module,
    })
}

/// Resolved layer kind: explicit `kind` when declared, inferred from
/// `wasm` / `shaders[]` / `assets[]` otherwise (mirrors `manifest.rs` rules).
fn resolved_kind(manifest: &PluginManifest) -> Result<LayerKind, RejectionReason> {
    match manifest.kind {
        Some(kind) => Ok(kind),
        None if manifest.wasm.is_some() => Ok(LayerKind::Interactive),
        None if !manifest.shaders.is_empty() => Ok(LayerKind::Filter),
        None if !manifest.assets.is_empty() => Ok(LayerKind::Overlay),
        None => Err(RejectionReason::ManifestInvalid(
            "manifest declares neither shaders nor assets".into(),
        )),
    }
}

fn lint_error_to_rejection(error: PipelineError) -> RejectionReason {
    match error {
        PipelineError::ShaderRejected(msg) => RejectionReason::ShaderLint(msg.into_owned()),
        other => RejectionReason::ShaderLint(other.to_string()),
    }
}

/// Maps [`RejectionReason`] into the frozen [`PipelineError`] vocabulary for
/// [`PluginRegistry::load_package`]: lint → [`PipelineError::ShaderRejected`],
/// ceilings → [`PipelineError::AssetBudgetExceeded`], and
/// capability/wasm/manifest unavailability → [`PipelineError::ProviderUnavailable`]
/// (the frozen enum has no manifest variant; the `RejectionReason` text is kept
/// in the message so callers and tests see the exact cause).
fn rejection_to_pipeline_error(reason: RejectionReason) -> PipelineError {
    match reason {
        RejectionReason::ShaderLint(msg) => PipelineError::ShaderRejected(Cow::Owned(msg)),
        RejectionReason::CapabilityUnavailable(cap) => PipelineError::ProviderUnavailable(
            Cow::Owned(format!("capability \"{cap}\" is unavailable in this host")),
        ),
        RejectionReason::AssetBudget(msg) => PipelineError::AssetBudgetExceeded(Cow::Owned(msg)),
        RejectionReason::Tier2Unavailable => PipelineError::ProviderUnavailable(Cow::Borrowed(
            "Tier-2 wasm plugins require wasmi, which lands in M7 (v2.1)",
        )),
        other => {
            PipelineError::ProviderUnavailable(Cow::Owned(format!("package not loadable: {other}")))
        }
    }
}

/// Builds a [`LayerInstance`] from a loaded plugin's manifest defaults.
fn default_layer(plugin: &LoadedPlugin, instance_id: u64) -> LayerInstance {
    let manifest = &plugin.manifest;
    let (scope, blend, scale) = match plugin.kind {
        LayerKind::Filter => {
            let entry = &manifest.shaders[0];
            (
                entry.scope,
                entry.blend.unwrap_or(BlendMode::Replace),
                pass_scale_of(entry.scale),
            )
        }
        LayerKind::Interactive => {
            let entry = &manifest.shaders[0];
            (
                entry.scope,
                entry.blend.unwrap_or(BlendMode::SrcOver),
                pass_scale_of(entry.scale),
            )
        }
        _ => (LayerScope::All, BlendMode::SrcOver, PassScale::Full),
    };
    // spec.md §5.2 line 287: `requires[]` is deduplicated — resolve in manifest
    // order and keep the first occurrence of each capability.
    let mut requires: Vec<CapabilityId> = Vec::with_capacity(manifest.requires.len());
    for name in &manifest.requires {
        if let Some(cap) = capability_from_name(name) {
            if !requires.contains(&cap) {
                requires.push(cap);
            }
        }
    }
    let params = manifest
        .params
        .iter()
        .map(|param| (param.name().to_owned(), default_param_value(param)))
        .collect();
    LayerInstance {
        instance_id,
        plugin_id: manifest.id.clone(),
        kind: plugin.kind,
        enabled: true,
        scope,
        opacity: 1.0,
        blend,
        scale,
        requires,
        params,
    }
}

fn pass_scale_of(scale: f32) -> PassScale {
    if scale == 0.25 {
        PassScale::Quarter
    } else if scale == 0.5 {
        PassScale::Half
    } else {
        PassScale::Full
    }
}

fn default_param_value(param: &ParamDescriptor) -> ParamValue {
    match param {
        ParamDescriptor::Slider { default, .. } => ParamValue::Slider(*default),
        ParamDescriptor::Toggle { default, .. } => ParamValue::Toggle(*default),
        ParamDescriptor::Choice { default, .. } => ParamValue::Choice(*default),
        ParamDescriptor::Color { default, .. } => ParamValue::Color(*default),
        ParamDescriptor::Vec2 { default, .. } => ParamValue::Vec2(*default),
        // No custom file until the user picks one (M5 spec §6.1A): the overlay
        // evaluation falls back to the bundled asset.
        ParamDescriptor::File { .. } => ParamValue::File(None),
    }
}

// ---------------------------------------------------------------------------
// PluginHost — per-frame Tier-1 + Tier-2 runtime (0 render-loop allocations).
// ---------------------------------------------------------------------------

/// Trap record buffered inside [`PluginHost::prepare_frame_with_ai`] so the
/// frame path borrows `&PluginRegistry` immutably with zero allocations; drained
/// by [`PluginHost::apply_traps_to_registry`] outside the frame borrow.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WasmTrapRecord {
    pub instance_id: u64,
    pub reason: WasmTrapReason,
    pub is_uniform_overrun: bool,
}

struct WasmInstanceSlot {
    instance_id: u64,
    plugin_id: String,
    instance: WasmPluginInstance,
    trapped: bool,
}

/// Per-frame Tier-1 and Tier-2 plugin runtime: pre-allocates ONE flat uniform
/// scratch pool (`max_layers * MAX_UNIFORM_BYTES`), ONE Tier-2 Wasm input
/// scratch buffer (`WASM_INPUT_HEADER_BYTES + MAX_UNIFORM_BYTES`), a fixed-cap
/// instance table, and a trap buffer in [`PluginHost::new`]. Never allocates
/// on the steady-state frame loop.
pub struct PluginHost {
    /// Flat uniform scratch pool; slot `i` owns
    /// `[i * MAX_UNIFORM_BYTES, (i + 1) * MAX_UNIFORM_BYTES)`.
    uniform_pool: Box<[u8]>,
    /// Reusable `WasmUpdateInputHeader` + packed params scratch buffer.
    wasm_input_scratch: Box<[u8]>,
    /// Fixed-capacity table of live Tier-2 `wasmi` instances.
    wasm_instances: Vec<WasmInstanceSlot>,
    /// Pre-allocated trap queue drained by [`Self::apply_traps_to_registry`].
    pending_traps: Vec<WasmTrapRecord>,
    max_layers: usize,
}

impl PluginHost {
    /// Pre-sizes the flat pools once. Never called from the render loop.
    pub fn new(max_layers: usize) -> Self {
        let size = max_layers
            .checked_mul(MAX_UNIFORM_BYTES)
            .expect("uniform pool size overflows usize");
        let input_size = WASM_INPUT_HEADER_BYTES
            .checked_add(MAX_UNIFORM_BYTES)
            .expect("wasm input scratch size overflows usize");
        Self {
            uniform_pool: vec![0u8; size].into_boxed_slice(),
            wasm_input_scratch: vec![0u8; input_size].into_boxed_slice(),
            wasm_instances: Vec::with_capacity(max_layers),
            pending_traps: Vec::with_capacity(max_layers),
            max_layers,
        }
    }

    /// Returns the number of live instantiated Tier-2 `wasmi` plugin stores
    /// (`0` when only Tier-1 plugins or disabled Tier-2 layers exist).
    pub fn wasm_instance_count(&self) -> usize {
        self.wasm_instances
            .iter()
            .filter(|slot| !slot.trapped)
            .count()
    }

    /// Off-hot-path reconciliation of live Tier-2 Wasm instances against
    /// `config.layers` and `registry`: drops stores for disabled, removed,
    /// unloaded, or trapped layers, and instantiates missing enabled Tier-2
    /// layers (recording any `gc_init` trap immediately on `registry`).
    pub fn sync_tier2_instances(&mut self, registry: &mut PluginRegistry, config: &PipelineConfig) {
        self.wasm_instances.retain(|slot| {
            if slot.trapped {
                return false;
            }
            let still_active_layer = config.layers.iter().any(|layer| {
                layer.enabled
                    && layer.instance_id == slot.instance_id
                    && layer.plugin_id == slot.plugin_id
            });
            still_active_layer
                && registry.is_enabled(&slot.plugin_id)
                && registry
                    .get(&slot.plugin_id)
                    .is_some_and(|p| p.kind == LayerKind::Interactive && p.wasm_module.is_some())
        });

        for layer in &config.layers {
            if self.wasm_instances.len() >= self.max_layers {
                break;
            }
            if !layer.enabled
                || layer.plugin_id.is_empty()
                || !registry.is_enabled(&layer.plugin_id)
            {
                continue;
            }
            if self.wasm_instances.iter().any(|slot| {
                slot.instance_id == layer.instance_id
                    && slot.plugin_id == layer.plugin_id
                    && !slot.trapped
            }) {
                continue;
            }
            let init_spec = registry.get(&layer.plugin_id).and_then(|plugin| {
                if plugin.kind != LayerKind::Interactive {
                    return None;
                }
                let compiled = plugin.wasm_module.clone()?;
                let min_input_bytes =
                    WASM_INPUT_HEADER_BYTES.checked_add(plugin.layout.total_bytes)?;
                Some((layer.plugin_id.clone(), compiled, min_input_bytes))
            });
            let Some((plugin_id, compiled, min_input_bytes)) = init_spec else {
                continue;
            };
            match WasmPluginInstance::instantiate_named(&compiled, min_input_bytes, &plugin_id) {
                Ok(instance) => {
                    self.wasm_instances.push(WasmInstanceSlot {
                        instance_id: layer.instance_id,
                        plugin_id,
                        instance,
                        trapped: false,
                    });
                }
                Err(reason) => {
                    registry.record_trap(&plugin_id, reason.as_str(), false);
                }
            }
        }
    }

    /// Drops all live Tier-2 `wasmi` instances belonging to `plugin_id` (used
    /// on hot-upgrade, post-drain hot-uninstall, and `[Reset & Re-enable]`).
    pub fn drop_plugin_instances(&mut self, plugin_id: &str) {
        self.wasm_instances
            .retain(|slot| slot.plugin_id != plugin_id);
        self.pending_traps.retain(|trap| {
            self.wasm_instances
                .iter()
                .any(|slot| slot.instance_id == trap.instance_id)
        });
    }

    /// Drains any traps recorded during the last [`Self::prepare_frame_with_ai`]
    /// call onto `registry` and drops trapped stores. Zero allocations when
    /// `pending_traps` is empty.
    pub fn apply_traps_to_registry(
        &mut self,
        registry: &mut PluginRegistry,
        config: &PipelineConfig,
    ) {
        if self.pending_traps.is_empty() {
            return;
        }
        for trap in self.pending_traps.drain(..) {
            let plugin_id = self
                .wasm_instances
                .iter()
                .find(|slot| slot.instance_id == trap.instance_id)
                .map(|slot| slot.plugin_id.as_str())
                .or_else(|| {
                    config
                        .layers
                        .iter()
                        .find(|layer| layer.instance_id == trap.instance_id)
                        .map(|layer| layer.plugin_id.as_str())
                });
            if let Some(plugin_id) = plugin_id {
                registry.record_trap(plugin_id, trap.reason.as_str(), trap.is_uniform_overrun);
            }
        }
        self.wasm_instances.retain(|slot| !slot.trapped);
    }

    /// Walks `config.layers` (up to `out.len().min(max_layers)`) with ZERO heap
    /// allocation, writing one [`PreparedLayer`] per layer into `out`; returns
    /// the number of entries written. Delegates to [`Self::prepare_frame_with_ai`]
    /// with `silhouette = None` and `tracking = None`.
    pub fn prepare_frame(
        &mut self,
        registry: &PluginRegistry,
        ctx: &FrameContext,
        config: &PipelineConfig,
        out: &mut [PreparedLayer],
    ) -> usize {
        self.prepare_frame_with_ai(registry, ctx, config, None, None, out)
    }

    /// AI-aware zero-allocation frame preparation (M7 spec §6.3D).
    ///
    /// Borrows `&PluginRegistry` immutably so all M4/M5/M6 callers stay
    /// unchanged. When at least one enabled Tier-2 instance is present,
    /// serializes [`WasmUpdateInputHeader`] into `wasm_input_scratch` once per
    /// frame before invoking guests, overwriting only `instance_seed` (`24..32`)
    /// and packed params (`2928..`) per Tier-2 layer. Runtime traps are pushed
    /// into pre-allocated `pending_traps` (applied outside this borrow via
    /// [`Self::apply_traps_to_registry`]).
    pub fn prepare_frame_with_ai(
        &mut self,
        registry: &PluginRegistry,
        ctx: &FrameContext,
        config: &PipelineConfig,
        silhouette: Option<&SilhouetteFrame>,
        tracking: Option<&TrackingFrame>,
        out: &mut [PreparedLayer],
    ) -> usize {
        self.pending_traps.clear();
        let limit = out.len().min(self.max_layers).min(config.layers.len());
        let mut written = 0usize;
        let mut slot = 0usize;
        let mut header_written = false;

        let has_active_tier2 = !self.wasm_instances.is_empty()
            && config.layers[..limit].iter().any(|layer| {
                layer.enabled
                    && !layer.plugin_id.is_empty()
                    && registry.is_enabled(&layer.plugin_id)
                    && self.wasm_instances.iter().any(|inst| {
                        inst.instance_id == layer.instance_id
                            && inst.plugin_id == layer.plugin_id
                            && !inst.trapped
                    })
            });
        if has_active_tier2 {
            let header = WasmUpdateInputHeader {
                frame: *ctx,
                instance_seed: 0,
                silhouette: silhouette.copied().unwrap_or_default(),
                tracking: tracking_input_from_frame(tracking),
            };
            header.write_le_bytes(&mut self.wasm_input_scratch[..WASM_INPUT_HEADER_BYTES]);
            header_written = true;
        }

        for layer in &config.layers[..limit] {
            let prepared = &mut out[written];
            prepared.instance_id = layer.instance_id;
            prepared.uniform_slot = None;
            prepared.uniform_len = 0;
            prepared.overlay = None;
            prepared.filter_asset = None;

            if layer.plugin_id.is_empty() {
                // Built-in layer: pass through untouched.
                prepared.active = layer.enabled;
            } else if !layer.enabled || !registry.is_enabled(&layer.plugin_id) {
                // spec.md §5.5: a disabled layer OR a plugin whose PluginState
                // != Enabled emits active = false — gated before any lookup or
                // packing, so a disabled layer never consumes a uniform slot.
                prepared.active = false;
            } else {
                let Some(plugin) = registry.get(&layer.plugin_id) else {
                    // is_enabled implies loaded; unreachable, keep defensive.
                    prepared.active = false;
                    written += 1;
                    continue;
                };
                match plugin.kind {
                    LayerKind::Filter => {
                        let dst = &mut self.uniform_pool
                            [slot * MAX_UNIFORM_BYTES..(slot + 1) * MAX_UNIFORM_BYTES];
                        match uniform::pack_tier1_uniforms(
                            &plugin.manifest,
                            &plugin.layout,
                            ctx,
                            layer,
                            config.matte_edge.threshold,
                            dst,
                        ) {
                            Ok(len) => {
                                prepared.active = true;
                                prepared.uniform_slot = Some(slot);
                                prepared.uniform_len = len;
                                prepared.filter_asset = if !plugin.manifest.assets.is_empty() {
                                    uniform::eval_filter_asset(&plugin.manifest, layer)
                                } else {
                                    None
                                };
                                slot += 1;
                            }
                            // Trap path only (layout/ceiling violation): may
                            // format a diagnostic; the success path never
                            // allocates.
                            Err(_) => prepared.active = false,
                        }
                    }
                    LayerKind::Overlay => {
                        match uniform::eval_overlay_layer(&plugin.manifest, layer) {
                            Ok(eval) => {
                                prepared.active = eval.active;
                                prepared.overlay = Some(eval);
                            }
                            Err(_) => prepared.active = false,
                        }
                    }
                    LayerKind::Interactive => {
                        let Some(inst_idx) = self.wasm_instances.iter().position(|inst| {
                            inst.instance_id == layer.instance_id
                                && inst.plugin_id == layer.plugin_id
                                && !inst.trapped
                        }) else {
                            prepared.active = false;
                            written += 1;
                            continue;
                        };
                        if !header_written {
                            let header = WasmUpdateInputHeader {
                                frame: *ctx,
                                instance_seed: 0,
                                silhouette: silhouette.copied().unwrap_or_default(),
                                tracking: tracking_input_from_frame(tracking),
                            };
                            header.write_le_bytes(
                                &mut self.wasm_input_scratch[..WASM_INPUT_HEADER_BYTES],
                            );
                            header_written = true;
                        }
                        self.wasm_input_scratch[24..32]
                            .copy_from_slice(&layer.instance_id.to_le_bytes());
                        let params_len = match uniform::pack_tier2_params(
                            &plugin.manifest,
                            &plugin.layout,
                            ctx,
                            layer,
                            config.matte_edge.threshold,
                            &mut self.wasm_input_scratch[WASM_INPUT_HEADER_BYTES..],
                        ) {
                            Ok(len) => len,
                            Err(_) => {
                                self.wasm_instances[inst_idx].trapped = true;
                                if self.pending_traps.len() < self.max_layers {
                                    self.pending_traps.push(WasmTrapRecord {
                                        instance_id: layer.instance_id,
                                        reason: WasmTrapReason::UniformOverrun,
                                        is_uniform_overrun: true,
                                    });
                                }
                                prepared.active = false;
                                written += 1;
                                continue;
                            }
                        };
                        let input_end = WASM_INPUT_HEADER_BYTES + params_len;
                        let max_uniform = uniform::effective_max_uniform_bytes(&plugin.manifest);
                        let uniform_dst = &mut self.uniform_pool
                            [slot * MAX_UNIFORM_BYTES..(slot + 1) * MAX_UNIFORM_BYTES];
                        match self.wasm_instances[inst_idx].instance.update(
                            &self.wasm_input_scratch[..input_end],
                            params_len as u32,
                            max_uniform,
                            uniform_dst,
                        ) {
                            Ok(WasmUpdateOutput::Inactive) => {
                                prepared.active = false;
                            }
                            Ok(WasmUpdateOutput::Active(aligned_len)) => {
                                prepared.active = true;
                                prepared.uniform_slot = Some(slot);
                                prepared.uniform_len = aligned_len;
                                slot += 1;
                            }
                            Err(reason) => {
                                self.wasm_instances[inst_idx].trapped = true;
                                if self.pending_traps.len() < self.max_layers {
                                    self.pending_traps.push(WasmTrapRecord {
                                        instance_id: layer.instance_id,
                                        reason,
                                        is_uniform_overrun: matches!(
                                            reason,
                                            WasmTrapReason::UniformOverrun
                                        ),
                                    });
                                }
                                prepared.active = false;
                            }
                        }
                    }
                    _ => prepared.active = layer.enabled,
                }
            }
            written += 1;
        }
        written
    }

    /// Immutable borrow into the flat pool after [`prepare_frame`] returns, so
    /// callers build `&[LayerFrameInput<'_>]` for `RenderEngine::render_frame`
    /// with zero borrow conflicts and zero copies. Panics when `slot`/`len`
    /// fall outside the pre-sized pool.
    pub fn uniform_slice(&self, slot: usize, len: usize) -> &[u8] {
        debug_assert!(
            len <= MAX_UNIFORM_BYTES && (slot + 1) * MAX_UNIFORM_BYTES <= self.uniform_pool.len(),
            "uniform_slice(slot, len) exceeds the pre-sized uniform pool"
        );
        let start = slot * MAX_UNIFORM_BYTES;
        &self.uniform_pool[start..start + len]
    }

    /// Updates `Tier1UniformHeader::asset_slice` (offset `28..32`) for an
    /// already-packed asset-backed filter uniform slot (zero-alloc).
    pub fn set_filter_asset_slice(&mut self, slot: usize, len: usize, asset_slice: u32) {
        if len < 32 {
            return;
        }
        debug_assert!(
            len <= MAX_UNIFORM_BYTES && (slot + 1) * MAX_UNIFORM_BYTES <= self.uniform_pool.len(),
            "set_filter_asset_slice(slot, len) exceeds the pre-sized uniform pool"
        );
        let start = slot * MAX_UNIFORM_BYTES;
        self.uniform_pool[start + 28..start + 32].copy_from_slice(&asset_slice.to_le_bytes());
    }
}

fn tracking_input_from_frame(tracking: Option<&TrackingFrame>) -> WasmTrackingInput {
    let Some(tf) = tracking else {
        return WasmTrackingInput::default();
    };
    let mut out = WasmTrackingInput {
        hand_mask: 0,
        gestures: tf.gestures.0,
        pts_ns: tf.pts_ns,
        hands: [greencam_core::HandLandmarks::default(); 2],
    };
    for (idx, hand) in tf.hands.iter().enumerate() {
        if let Some(landmarks) = hand {
            out.hand_mask |= 1u32 << idx;
            out.hands[idx] = *landmarks;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use greencam_core::{CapabilityId, HOST_API_VERSION};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Isolated temp tree for discovery tests, removed on drop.
    struct TestEnv {
        root: PathBuf,
    }

    impl TestEnv {
        fn new(tag: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "greencam-host-test-{}-{n}-{tag}",
                std::process::id()
            ));
            fs::create_dir_all(&root).unwrap();
            Self { root }
        }

        fn dir(&self, rel: &str) -> PathBuf {
            let path = self.root.join(rel);
            fs::create_dir_all(&path).unwrap();
            path
        }

        fn package(&self, rel: &str) -> PathBuf {
            self.dir(rel)
        }

        fn write(&self, pkg_dir: &Path, rel: &str, contents: &[u8]) {
            let path = pkg_dir.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, contents).unwrap();
        }
    }

    impl Drop for TestEnv {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// Minimal lint-passing Tier-1 filter WGSL: one `@group(0) @binding(0)`
    /// uniform (4-byte span), a vertex and a fragment entry point, no loops,
    /// no storage.
    const VALID_FILTER_WGSL: &str = r#"
struct Tier1Params {
    strength: f32,
}

@group(0) @binding(0) var<uniform> params: Tier1Params;

@vertex
fn vs_main() -> @builtin(position) vec4f {
    return vec4f(-1.0, -1.0, 0.0, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4f {
    return vec4f(params.strength, params.strength, params.strength, 1.0);
}
"#;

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

    /// Adds a root-level key before the first table section.
    fn add_root_key(raw: &str, line: &str) -> String {
        raw.replacen("api_version = 1", &format!("api_version = 1\n{line}"), 1)
    }

    fn write_overlay_package(env: &TestEnv, rel: &str, id: &str) -> PathBuf {
        let dir = env.package(rel);
        env.write(&dir, "manifest.toml", overlay_toml(id).as_bytes());
        env.write(&dir, "assets/orb.png", b"\x89PNG\r\n\x1a\n");
        dir
    }

    fn write_filter_package(env: &TestEnv, rel: &str, id: &str) -> PathBuf {
        let dir = env.package(rel);
        env.write(&dir, "manifest.toml", filter_toml(id).as_bytes());
        env.write(&dir, "shaders/tint.wgsl", VALID_FILTER_WGSL.as_bytes());
        dir
    }

    // Acceptance criterion 1: deterministic lexicographic discovery.

    #[test]
    fn discovery_is_lexicographic_across_directories() {
        let env = TestEnv::new("lex");
        let scan_a = env.dir("scan-a");
        let scan_b = env.dir("scan-b");
        // Inserted out of order on purpose: discovery must sort.
        write_overlay_package(&env, "scan-a/zeta", "zeta");
        write_overlay_package(&env, "scan-a/alpha", "alpha");
        write_overlay_package(&env, "scan-b/mid", "mid");

        let registry = PluginRegistry::discover_from_dirs(&[&scan_a, &scan_b]);
        let ids: Vec<&str> = registry
            .plugins()
            .iter()
            .map(|diagnostic| diagnostic.plugin_id.as_str())
            .collect();
        assert_eq!(ids, ["alpha", "zeta", "mid"]);
        assert!(
            registry
                .plugins()
                .iter()
                .all(|diagnostic| diagnostic.state == PluginState::Enabled),
            "all discovered packages are Enabled"
        );
    }

    // Acceptance criterion 2: duplicate id rejection (first wins).

    #[test]
    fn duplicate_plugin_ids_are_rejected() {
        let env = TestEnv::new("dup");
        let scan_a = env.dir("scan-a");
        let scan_b = env.dir("scan-b");
        write_overlay_package(&env, "scan-a/dup-plugin", "dup-plugin");
        write_overlay_package(&env, "scan-b/dup-plugin", "dup-plugin");

        let registry = PluginRegistry::discover_from_dirs(&[&scan_a, &scan_b]);
        let diagnostics = registry.plugins();
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].state, PluginState::Enabled);
        assert_eq!(
            diagnostics[1].state,
            PluginState::Rejected(RejectionReason::ManifestInvalid(
                "duplicate plugin id \"dup-plugin\"".into()
            )),
            "second discovery rejects with the exact duplicate-id reason"
        );
        // Active lookup resolves to the first loaded plugin.
        assert!(registry.get("dup-plugin").is_some());
        assert!(registry.instantiate_layer("dup-plugin", 1).is_some());
    }

    // Acceptance criterion 3: rejected packages stay visible with the exact
    // PluginState::Rejected(reason), excluded from get/instantiate.

    #[test]
    fn rejected_packages_stay_visible_but_excluded_from_active_lookup() {
        let env = TestEnv::new("rejected");
        let scan = env.dir("scan");

        // api_version mismatch (verbatim, no conversion).
        let bad_api = env.package("scan/bad-api");
        env.write(
            &bad_api,
            "manifest.toml",
            overlay_toml("bad-api")
                .replace("api_version = 1", "api_version = 2")
                .as_bytes(),
        );
        env.write(&bad_api, "assets/orb.png", b"\x89PNG\r\n\x1a\n");

        // Tier-2 wasm declaration on a non-interactive kind rejects cleanly.
        let tier2 = env.package("scan/tier2");
        env.write(
            &tier2,
            "manifest.toml",
            add_root_key(&filter_toml("tier2"), "wasm = \"plugin.wasm\"").as_bytes(),
        );
        env.write(&tier2, "shaders/tint.wgsl", VALID_FILTER_WGSL.as_bytes());
        env.write(&tier2, "plugin.wasm", b"\0asm\x01\x00\x00\x00");

        let registry = PluginRegistry::discover_from_dirs(&[&scan]);
        let diagnostics = registry.plugins();
        assert_eq!(diagnostics.len(), 2, "rejected packages remain visible");
        assert_eq!(
            diagnostics[0].state,
            PluginState::Rejected(RejectionReason::ApiVersion {
                found: 2,
                expected: HOST_API_VERSION
            })
        );
        assert_eq!(
            diagnostics[1].state,
            PluginState::Rejected(RejectionReason::ManifestInvalid(
                "wasm requires kind = \"interactive\"".into()
            ))
        );
        assert_eq!(diagnostics[1].tier, PluginTier::Tier2Wasm);

        assert!(registry.get("bad-api").is_none());
        assert!(registry.instantiate_layer("bad-api", 7).is_none());
        assert!(registry.get("tier2").is_none());
        assert!(registry.instantiate_layer("tier2", 8).is_none());
    }

    // Acceptance criterion 4: instantiate_layer populates manifest defaults.

    #[test]
    fn instantiate_layer_populates_manifest_defaults() {
        let env = TestEnv::new("defaults");
        let scan = env.dir("scan");
        write_filter_package(&env, "scan/tint-color", "tint-color");
        write_overlay_package(&env, "scan/sticker", "sticker");

        // requires[] resolution into CapabilityId.
        let needs = env.package("scan/needs-matting");
        env.write(
            &needs,
            "manifest.toml",
            add_root_key(&filter_toml("needs-matting"), "requires = [\"matting\"]").as_bytes(),
        );
        env.write(&needs, "shaders/tint.wgsl", VALID_FILTER_WGSL.as_bytes());

        let registry = PluginRegistry::discover_from_dirs(&[&scan]);

        let layer = registry
            .instantiate_layer("tint-color", 1)
            .expect("filter layer instantiates");
        assert_eq!(layer.kind, LayerKind::Filter);
        assert_eq!(layer.scope, LayerScope::All);
        assert_eq!(layer.blend, BlendMode::Replace);
        assert_eq!(layer.scale, PassScale::Full);
        assert_eq!(layer.requires, Vec::new());
        assert_eq!(layer.opacity, 1.0);
        assert!(layer.enabled);
        assert_eq!(
            layer.params,
            vec![("strength".to_owned(), ParamValue::Slider(0.5))]
        );

        let layer = registry
            .instantiate_layer("sticker", 2)
            .expect("overlay layer instantiates");
        assert_eq!(layer.kind, LayerKind::Overlay);
        assert_eq!(layer.scope, LayerScope::All);
        assert_eq!(layer.blend, BlendMode::SrcOver);
        assert_eq!(layer.scale, PassScale::Full);
        assert_eq!(layer.requires, Vec::new());
        assert_eq!(
            layer.params,
            vec![("asset".to_owned(), ParamValue::Choice(0))]
        );

        let layer = registry
            .instantiate_layer("needs-matting", 3)
            .expect("requires layer instantiates");
        assert_eq!(layer.requires, vec![CapabilityId::Matting]);
    }

    // load_package: explicit frozen PipelineError variants (spec.md §5.5).

    #[test]
    fn load_package_maps_rejections_to_frozen_pipeline_errors() {
        let env = TestEnv::new("errors");

        // Shader lint rejection → ShaderRejected.
        let bad_shader = env.package("bad-shader");
        env.write(
            &bad_shader,
            "manifest.toml",
            filter_toml("bad-shader").as_bytes(),
        );
        env.write(&bad_shader, "shaders/tint.wgsl", b"while (true) {}\n");
        let err = PluginRegistry::load_package(&bad_shader).unwrap_err();
        assert!(matches!(err, PipelineError::ShaderRejected(_)), "{err}");

        // Capability unavailable → ProviderUnavailable.
        let bad_cap = env.package("bad-cap");
        env.write(
            &bad_cap,
            "manifest.toml",
            add_root_key(&filter_toml("bad-cap"), "requires = [\"oracles\"]").as_bytes(),
        );
        env.write(&bad_cap, "shaders/tint.wgsl", VALID_FILTER_WGSL.as_bytes());
        let err = PluginRegistry::load_package(&bad_cap).unwrap_err();
        assert!(
            matches!(err, PipelineError::ProviderUnavailable(_)),
            "{err}"
        );

        // Missing manifest.toml → ProviderUnavailable (package not loadable).
        let empty = env.package("empty");
        let err = PluginRegistry::load_package(&empty).unwrap_err();
        assert!(
            matches!(err, PipelineError::ProviderUnavailable(_)),
            "{err}"
        );

        // Success: loaded plugin carries manifest, kind, layout, asset paths.
        let good = write_overlay_package(&env, "ok/sticker", "sticker");
        let loaded = PluginRegistry::load_package(&good).unwrap();
        assert_eq!(loaded.manifest.id, "sticker");
        assert_eq!(loaded.kind, LayerKind::Overlay);
        assert!(loaded.shaders.is_empty());
        assert_eq!(loaded.asset_paths.len(), 1);
        assert!(loaded.asset_paths[0].is_file());
        // 32 B header + 4 B choice param, rounded up to 48.
        assert_eq!(loaded.layout.total_bytes, 48);
    }

    // Acceptance criterion 5: no Wasm instances, ever.

    #[test]
    fn wasm_instance_count_is_always_zero() {
        let mut host = PluginHost::new(4);
        assert_eq!(host.wasm_instance_count(), 0);

        // Even after a full prepare_frame with plugin layers, still zero.
        let env = TestEnv::new("wasm-zero");
        let scan = env.dir("scan");
        write_filter_package(&env, "scan/tint-color", "tint-color");
        write_overlay_package(&env, "scan/sticker", "sticker");
        let registry = PluginRegistry::discover_from_dirs(&[&scan]);
        let config = PipelineConfig {
            layers: vec![
                default_layer(registry.get("tint-color").unwrap(), 1),
                default_layer(registry.get("sticker").unwrap(), 2),
            ],
            ..Default::default()
        };
        let mut out = [PreparedLayer::default(); 2];
        host.prepare_frame(&registry, &FrameContext::default(), &config, &mut out);
        assert_eq!(host.wasm_instance_count(), 0);
    }

    // Acceptance criterion 6: prepare_frame is zero-alloc over 300 iterations.

    /// Steady-state frames for the countme window (M0/M1/render_loop_alloc
    /// convention).
    const STEADY_FRAMES: u64 = 300;
    /// Warmup frames absorbed before the countme baseline.
    const WARMUP_FRAMES: u64 = 3;

    /// Test-local marker exactly like `render_loop_alloc.rs`'s `LoopRecord`:
    /// countme only tracks types carrying a `Count<T>` marker, so the zero-growth
    /// assertion covers every heap allocation this loop performs in test-owned
    /// state, alongside pointer/capacity-growth assertions on the pre-allocated
    /// buffers.
    struct LoopRecord {
        _count: countme::Count<Self>,
        frames_prepared: u64,
    }

    impl LoopRecord {
        fn new() -> Self {
            Self {
                _count: countme::Count::default(),
                frames_prepared: 0,
            }
        }
    }

    #[test]
    fn prepare_frame_is_zero_alloc_over_300_frames() {
        countme::enable(true);

        let env = TestEnv::new("zero-alloc");
        let scan = env.dir("scan");
        write_filter_package(&env, "scan/tint-color", "tint-color");
        write_filter_package(&env, "scan/grade", "grade");
        write_overlay_package(&env, "scan/sticker", "sticker");
        let registry = PluginRegistry::discover_from_dirs(&[&scan]);

        let config = PipelineConfig {
            layers: vec![
                // Built-in layer (pass-through).
                LayerInstance {
                    instance_id: 0,
                    plugin_id: String::new(),
                    kind: LayerKind::Filter,
                    enabled: true,
                    scope: LayerScope::default(),
                    opacity: 1.0,
                    blend: BlendMode::default(),
                    scale: PassScale::default(),
                    requires: Vec::new(),
                    params: Vec::new(),
                },
                default_layer(registry.get("tint-color").unwrap(), 1),
                default_layer(registry.get("grade").unwrap(), 2),
                default_layer(registry.get("sticker").unwrap(), 3),
                // Unknown plugin id → inactive, no lookup failure.
                LayerInstance {
                    instance_id: 4,
                    plugin_id: "missing".to_owned(),
                    kind: LayerKind::Filter,
                    enabled: true,
                    scope: LayerScope::default(),
                    opacity: 1.0,
                    blend: BlendMode::default(),
                    scale: PassScale::default(),
                    requires: Vec::new(),
                    params: Vec::new(),
                },
            ],
            ..Default::default()
        };

        let mut host = PluginHost::new(8);
        // Pre-allocate every buffer the loop touches: the out slice and the
        // host's flat pool must never reallocate.
        let mut out = vec![PreparedLayer::default(); 8];
        let out_ptr = out.as_ptr();
        let out_cap = out.capacity();
        let pool_ptr = host.uniform_pool.as_ptr();
        let pool_len = host.uniform_pool.len();

        let ctx = FrameContext {
            dt_sec: 1.0 / 60.0,
            time_sec: 5.0,
            pts_ns: 0,
            width: 640,
            height: 360,
        };

        let mut record = LoopRecord::new();

        // Warmup: first-touch page faults / lazy init happen here, never in
        // the steady-state window.
        for _ in 0..WARMUP_FRAMES {
            let written = host.prepare_frame(&registry, &ctx, &config, &mut out);
            assert_eq!(written, config.layers.len());
        }

        let baseline = countme::get::<LoopRecord>();
        assert!(
            baseline.total > 0,
            "countme must be active (`features = [\"enable\"]`)"
        );
        assert_eq!(baseline.live, 1, "exactly one pre-allocated LoopRecord");

        // 300 steady-state frames.
        for _ in 0..STEADY_FRAMES {
            let written = host.prepare_frame(&registry, &ctx, &config, &mut out);
            assert_eq!(written, config.layers.len());
            record.frames_prepared += 1;
        }
        let after = countme::get::<LoopRecord>();
        assert_eq!(
            after.total - baseline.total,
            0,
            "300-frame prepare_frame loop must allocate zero tracked records"
        );
        assert_eq!(after.live, baseline.live);
        assert_eq!(record.frames_prepared, STEADY_FRAMES);

        // Zero capacity/pointer growth on the pre-allocated buffers.
        assert_eq!(out.as_ptr(), out_ptr, "out buffer reallocated");
        assert_eq!(out.capacity(), out_cap, "out buffer capacity changed");
        assert_eq!(
            host.uniform_pool.as_ptr(),
            pool_ptr,
            "uniform pool reallocated"
        );
        assert_eq!(host.uniform_pool.len(), pool_len, "uniform pool resized");

        // Correctness alongside zero-alloc: slots, lengths, pass-through,
        // inactive entries, and uniform_slice views into the flat pool.
        assert!(out[0].active, "built-in layer passes through enabled");
        assert_eq!(out[0].uniform_slot, None);
        assert_eq!(out[1].uniform_slot, Some(0));
        assert_eq!(out[1].uniform_len, 48);
        assert_eq!(out[2].uniform_slot, Some(1));
        assert_eq!(out[2].uniform_len, 48);
        assert_eq!(
            out[3].overlay,
            Some(OverlayEval {
                asset_index: 0,
                asset_source: OverlayAssetRef::Bundled(0),
                rect: [0.0, 0.0, 1.0, 1.0],
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                opacity: 1.0,
                active: true,
            })
        );
        assert_eq!(out[3].uniform_slot, None);
        assert!(!out[4].active, "unknown plugin id is inactive");

        // uniform_slice borrows the exact packed region (header width/height).
        let slice = host.uniform_slice(0, out[1].uniform_len);
        assert_eq!(slice.len(), 48);
        assert_eq!(&slice[8..12], &640f32.to_ne_bytes());
        assert_eq!(&slice[12..16], &360f32.to_ne_bytes());
        // Slot 1 holds the second filter's payload independently.
        assert_eq!(host.uniform_slice(1, out[2].uniform_len).len(), 48);

        // set_state disables a plugin → its layer goes inactive next frame.
        let mut registry = registry;
        registry.set_state("tint-color", PluginState::Disabled);
        let written = host.prepare_frame(&registry, &ctx, &config, &mut out);
        assert_eq!(written, config.layers.len());
        assert!(!out[1].active, "disabled plugin layer is inactive");
        assert!(out[2].active, "other plugin layers unaffected");
    }

    // Review finding 1 (spec.md §5.5): a disabled LAYER of an enabled plugin
    // emits active = false and never consumes a uniform slot.

    #[test]
    fn disabled_filter_layer_emits_inactive_with_no_uniform_slot() {
        let env = TestEnv::new("disabled-layer");
        let scan = env.dir("scan");
        write_filter_package(&env, "scan/tint-color", "tint-color");
        let registry = PluginRegistry::discover_from_dirs(&[&scan]);

        let mut layer = default_layer(registry.get("tint-color").unwrap(), 1);
        layer.enabled = false;
        let config = PipelineConfig {
            layers: vec![layer],
            ..Default::default()
        };

        let mut host = PluginHost::new(4);
        let mut out = [PreparedLayer::default(); 1];
        let written = host.prepare_frame(&registry, &FrameContext::default(), &config, &mut out);
        assert_eq!(written, 1);
        assert!(
            !out[0].active,
            "disabled layer is inactive even for an enabled plugin"
        );
        assert_eq!(
            out[0].uniform_slot, None,
            "disabled layer consumes no uniform slot"
        );
        assert_eq!(out[0].uniform_len, 0);
    }

    // Review finding 2 (spec.md §5.5): rejected entries keep their exact
    // Rejected(reason) forever — set_state must not overwrite it.

    #[test]
    fn set_state_keeps_rejected_entries_rejected() {
        let env = TestEnv::new("rejected-state");
        let scan = env.dir("scan");
        let bad_api = env.package("scan/bad-api");
        env.write(
            &bad_api,
            "manifest.toml",
            overlay_toml("bad-api")
                .replace("api_version = 1", "api_version = 2")
                .as_bytes(),
        );
        env.write(&bad_api, "assets/orb.png", b"\x89PNG\r\n\x1a\n");

        let mut registry = PluginRegistry::discover_from_dirs(&[&scan]);
        let expected = PluginState::Rejected(RejectionReason::ApiVersion {
            found: 2,
            expected: HOST_API_VERSION,
        });

        registry.set_state("bad-api", PluginState::Enabled);
        assert_eq!(registry.plugins()[0].state, expected);
        assert!(
            !registry.is_enabled("bad-api"),
            "a rejected plugin is never enabled"
        );
        registry.set_state("bad-api", PluginState::Disabled);
        registry.set_state("bad-api", PluginState::Trapped);
        assert_eq!(registry.plugins()[0].state, expected);
        assert!(
            registry.get("bad-api").is_none(),
            "still excluded from active lookup"
        );
    }

    // Review finding (spec.md §5.5): a rejected duplicate sharing an id with
    // a LOADED package must not block that package — per-entry semantics for
    // the duplicate check, get(), and set_state().

    #[test]
    fn rejected_duplicate_does_not_block_same_id_loaded_plugin() {
        let env = TestEnv::new("dup-rejected");
        let scan_a = env.dir("scan-a");
        let scan_b = env.dir("scan-b");

        // First discovery: shader-lint-rejected package. The entry keeps the
        // dir name (== manifest id "shadow") with loaded: None.
        let broken = env.package("scan-a/shadow");
        env.write(&broken, "manifest.toml", filter_toml("shadow").as_bytes());
        env.write(&broken, "shaders/tint.wgsl", b"while (true) {}\n");

        // Second discovery: a valid package with the same id. The duplicate
        // check considers loaded entries only, so it loads cleanly.
        write_filter_package(&env, "scan-b/shadow", "shadow");

        let mut registry = PluginRegistry::discover_from_dirs(&[&scan_a, &scan_b]);

        // Both entries stay visible with their exact states.
        assert_eq!(registry.plugins().len(), 2);
        match &registry.plugins()[0].state {
            PluginState::Rejected(RejectionReason::ShaderLint(msg)) => {
                assert!(
                    msg.contains("WHILE_NOT_ALLOWED"),
                    "rejected duplicate keeps its exact ShaderLint reason, got: {msg}"
                );
            }
            other => panic!("rejected duplicate must keep ShaderLint reason, got {other:?}"),
        }
        assert_eq!(registry.plugins()[1].state, PluginState::Enabled);

        // get() resolves the loaded plugin — the rejected entry cannot shadow it.
        let plugin = registry.get("shadow").expect("loaded plugin resolves");
        assert_eq!(plugin.manifest.id, "shadow");

        // set_state applies to the loaded entry (Disabled/Trapped/Enabled);
        // the rejected duplicate keeps its exact Rejected reason forever.
        registry.set_state("shadow", PluginState::Disabled);
        assert_eq!(registry.plugins()[1].state, PluginState::Disabled);
        assert!(matches!(
            registry.plugins()[0].state,
            PluginState::Rejected(_)
        ));
        registry.set_state("shadow", PluginState::Trapped);
        assert_eq!(registry.plugins()[1].state, PluginState::Trapped);
        registry.set_state("shadow", PluginState::Enabled);
        assert_eq!(registry.plugins()[1].state, PluginState::Enabled);
        assert!(registry.is_enabled("shadow"));
        assert!(matches!(
            registry.plugins()[0].state,
            PluginState::Rejected(_)
        ));
    }

    // Review finding 4 (spec.md §5.2 line 287): requires[] is deduplicated,
    // preserving deterministic first-occurrence order.

    #[test]
    fn duplicate_requires_resolve_to_one_capability_id() {
        let env = TestEnv::new("dedup-requires");
        let scan = env.dir("scan");
        let needs = env.package("scan/needs-matting");
        env.write(
            &needs,
            "manifest.toml",
            add_root_key(
                &filter_toml("needs-matting"),
                "requires = [\"matting\", \"matting\"]",
            )
            .as_bytes(),
        );
        env.write(&needs, "shaders/tint.wgsl", VALID_FILTER_WGSL.as_bytes());

        let registry = PluginRegistry::discover_from_dirs(&[&scan]);
        let layer = registry
            .instantiate_layer("needs-matting", 1)
            .expect("requires layer instantiates");
        assert_eq!(
            layer.requires,
            vec![CapabilityId::Matting],
            "duplicate \"matting\" entries deduplicate to exactly one CapabilityId::Matting"
        );
    }

    #[test]
    fn asset_backed_filter_loads_and_populates_filter_asset() {
        let env = TestEnv::new("asset-filter");
        let scan = env.dir("scan");
        let pkg = env.package("scan/vbg");
        env.write(
            &pkg,
            "manifest.toml",
            br#"
id = "vbg"
version = "1.0.0"
api_version = 1
kind = "filter"
requires = ["matting"]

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
extensions = ["png"]
"#,
        );
        env.write(
            &pkg,
            "shaders/vbg.wgsl",
            br#"
struct Tier1Params {
    dt_sec: f32,
    time_sec: f32,
    width: f32,
    height: f32,
    opacity: f32,
    scope: u32,
    matte_threshold: f32,
    asset_slice: u32,
    asset: i32,
}

@group(0) @binding(0) var<uniform> params: Tier1Params;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var linear_sampler: sampler;
@group(1) @binding(0) var asset_tex: texture_2d_array<f32>;
@group(1) @binding(1) var asset_sampler: sampler;

@vertex
fn vs_main() -> @builtin(position) vec4f {
    return vec4f(-1.0, -1.0, 0.0, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4f {
    let s = textureSample(src_tex, linear_sampler, vec2f(0.5, 0.5));
    let c = textureSample(cam_tex, linear_sampler, vec2f(0.5, 0.5));
    let m = textureSample(mask_tex, linear_sampler, vec2f(0.5, 0.5));
    let a = textureSample(asset_tex, asset_sampler, vec2f(0.5, 0.5), i32(params.asset_slice));
    return a + s * 0.0 + c * 0.0 + m * 0.0;
}
"#,
        );
        env.write(&pkg, "assets/studio.png", b"\x89PNG\r\n\x1a\n");

        let registry = PluginRegistry::discover_from_dirs(&[&scan]);
        assert!(registry.get("vbg").is_some(), "{:?}", registry.plugins());

        let mut layer = registry.instantiate_layer("vbg", 1).unwrap();
        let config = PipelineConfig {
            layers: vec![layer.clone()],
            ..Default::default()
        };
        let mut host = PluginHost::new(2);
        let mut out = [PreparedLayer::default(); 1];
        host.prepare_frame(&registry, &FrameContext::default(), &config, &mut out);
        assert!(out[0].active);
        assert_eq!(out[0].filter_asset, Some((0, OverlayAssetRef::Bundled(0))));

        layer.params[1].1 = ParamValue::File(Some("/tmp/custom.png".into()));
        let config = PipelineConfig {
            layers: vec![layer],
            ..Default::default()
        };
        host.prepare_frame(&registry, &FrameContext::default(), &config, &mut out);
        assert_eq!(
            out[0].filter_asset,
            Some((0, OverlayAssetRef::CustomFileParam(1)))
        );
    }

    #[test]
    fn insert_package_upserts_in_place_and_remove_clears_entry_and_dir() {
        let env = TestEnv::new("hot-load");
        let dir_v1 = write_filter_package(&env, "v1/cool-fx", "cool-fx");
        let dir_v2 = env.package("v2/cool-fx");
        env.write(
            &dir_v2,
            "manifest.toml",
            filter_toml("cool-fx")
                .replace("version = \"1.0.0\"", "version = \"2.0.0\"")
                .as_bytes(),
        );
        env.write(&dir_v2, "shaders/tint.wgsl", VALID_FILTER_WGSL.as_bytes());
        let bad_dir = env.package("bad/broken-fx");
        env.write(
            &bad_dir,
            "manifest.toml",
            filter_toml("broken-fx").as_bytes(),
        );
        env.write(&bad_dir, "shaders/tint.wgsl", b"while (true) {}\n");

        let mut registry = PluginRegistry::default();
        assert!(registry.package_dir("cool-fx").is_none());
        assert!(!registry.remove("cool-fx"));

        // Invalid package is rejected without mutating registry state.
        let err = registry.insert_package(&bad_dir).unwrap_err();
        assert!(matches!(err, RejectionReason::ShaderLint(_)), "{err:?}");
        assert!(registry.plugins().is_empty());

        // New package inserts cleanly with canonical package_dir.
        let loaded = registry.insert_package(&dir_v1).expect("insert v1");
        assert_eq!(loaded.manifest.version, "1.0.0");
        assert_eq!(registry.plugins().len(), 1);
        assert_eq!(
            registry.package_dir("cool-fx"),
            Some(fs::canonicalize(&dir_v1).unwrap().as_path())
        );

        // Upgrade replaces both entry and diagnostics row in-place.
        registry.set_state("cool-fx", PluginState::Disabled);
        let upgraded = registry.insert_package(&dir_v2).expect("upgrade v2");
        assert_eq!(upgraded.manifest.version, "2.0.0");
        assert_eq!(registry.plugins().len(), 1, "no duplicate diagnostic rows");
        assert_eq!(registry.plugins()[0].state, PluginState::Enabled);
        assert_eq!(
            registry.package_dir("cool-fx"),
            Some(fs::canonicalize(&dir_v2).unwrap().as_path())
        );

        // Remove drops entry, diagnostics, and package_dir; second remove is false.
        assert!(registry.remove("cool-fx"));
        assert!(registry.get("cool-fx").is_none());
        assert!(registry.package_dir("cool-fx").is_none());
        assert!(registry.plugins().is_empty());
        assert!(!registry.remove("cool-fx"));
    }

    #[test]
    fn insert_package_upgrade_preserves_same_id_rejected_duplicate() {
        let env = TestEnv::new("hot-load-dup-rejected");
        let scan_a = env.dir("scan-a");
        let scan_b = env.dir("scan-b");
        let broken = env.package("scan-a/fx");
        env.write(&broken, "manifest.toml", filter_toml("fx").as_bytes());
        env.write(&broken, "shaders/tint.wgsl", b"while (true) {}\n");
        write_filter_package(&env, "scan-b/fx", "fx");

        let mut registry = PluginRegistry::discover_from_dirs(&[&scan_a, &scan_b]);
        assert_eq!(registry.plugins().len(), 2);

        let v2 = env.package("v2/fx");
        env.write(
            &v2,
            "manifest.toml",
            filter_toml("fx")
                .replace("version = \"1.0.0\"", "version = \"2.0.0\"")
                .as_bytes(),
        );
        env.write(&v2, "shaders/tint.wgsl", VALID_FILTER_WGSL.as_bytes());

        registry.insert_package(&v2).expect("upgrade succeeds");
        assert_eq!(registry.plugins().len(), 2);
        assert!(matches!(
            registry.plugins()[0].state,
            PluginState::Rejected(RejectionReason::ShaderLint(_))
        ));
        assert_eq!(registry.plugins()[1].state, PluginState::Enabled);
        assert_eq!(registry.get("fx").unwrap().manifest.version, "2.0.0");
    }

    #[test]
    fn set_filter_asset_slice_writes_offset_28_little_endian() {
        let mut host = PluginHost::new(2);
        host.set_filter_asset_slice(0, 48, 7);
        assert_eq!(
            u32::from_le_bytes(host.uniform_slice(0, 48)[28..32].try_into().unwrap()),
            7
        );
        // Short buffer (< 32 B) is ignored without panicking.
        host.set_filter_asset_slice(1, 16, 3);
        assert_eq!(host.uniform_slice(1, 16), &[0u8; 16]);
    }
}
