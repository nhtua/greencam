//! Atomic TOML persistence (M5 plan Task 4, spec §6.4, `05` §7, AM-35).
//!
//! Two deliberately separate write paths:
//!
//! * **`settings.toml`** — [`DeviceViewPrefs`], applied immediately and saved
//!   off-cadence; never dirty-tracked (ui-ux §3).
//! * **`presets/<slug>.toml`** — one explicit [`LookFile`] per saved Look
//!   (`LookDraft`), written only on Save / Save As / Rename. `"Default"` is
//!   read-only: any mutation of it is rejected with
//!   [`SettingsError::DefaultReadOnly`].
//!
//! Every write is atomic (`tmp` + `sync_all` + `rename` in the same
//! directory). Loading is fault-tolerant: a corrupt file or a schema-drifted
//! `schema_version` falls back to defaults and reports a [`LoadIssue`] the UI
//! turns into a one-time notice; it never panics and never deletes the
//! offender (the next successful save overwrites it).
//!
//! Framework-blind: zero egui imports (`tests/ui_boundary_scan.rs`).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// File-format version. A stored file whose `schema_version` differs from
/// this is schema drift → [`LoadIssue::SchemaDrift`] → defaults reset.
pub const SCHEMA_VERSION: u32 = 1;

/// Display name of the read-only built-in Look.
pub const DEFAULT_LOOK: &str = "Default";

/// Why a loaded file fell back to defaults (the UI shows a one-time notice).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoadIssue {
    /// The file is not parseable TOML / not the expected shape.
    Corrupt,
    /// `schema_version` != [`SCHEMA_VERSION`] — fields cannot be trusted.
    SchemaDrift,
    /// A real I/O error (finding 26): distinct from "missing" — the file
    /// may exist but could not be read (permissions, I/O failure).
    Io,
}

/// Persistence failures.
#[derive(Debug)]
pub enum SettingsError {
    /// Filesystem failure (read/write/rename/list).
    Io(io::Error),
    /// The `"Default"` Look is read-only (`05` §7, ui-ux §3): Save redirects
    /// to Save As in the controller; the store enforces it here too.
    DefaultReadOnly,
    /// The named Look file does not exist.
    NotFound,
    /// Rename target slug already exists.
    AlreadyExists,
    /// The named Look file could not be parsed (Rename needs its `name`).
    Corrupt,
    /// Finding 25: the target filename is already owned by a Look with a
    /// DIFFERENT name. `slugify` collapses distinct names onto one path
    /// (`"A B"` and `"A/B"` both → `"a-b"`), so saving the second would
    /// silently clobber the first. The write is refused instead.
    SlugCollision,
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "settings I/O error: {err}"),
            Self::DefaultReadOnly => write!(f, "the \"{DEFAULT_LOOK}\" look is read-only"),
            Self::NotFound => write!(f, "look not found"),
            Self::AlreadyExists => write!(f, "a look with that name already exists"),
            Self::Corrupt => write!(f, "look file is corrupt"),
            Self::SlugCollision => write!(
                f,
                "another look already uses the name that this one maps to on disk"
            ),
        }
    }
}

impl std::error::Error for SettingsError {}

/// Discriminant equality (`io::Error` payload compared by message) so tests
/// can `assert_eq!` results without pulling in a matcher crate.
impl PartialEq for SettingsError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Io(a), Self::Io(b)) => a.to_string() == b.to_string(),
            (Self::DefaultReadOnly, Self::DefaultReadOnly) => true,
            (Self::NotFound, Self::NotFound) => true,
            (Self::AlreadyExists, Self::AlreadyExists) => true,
            (Self::Corrupt, Self::Corrupt) => true,
            _ => false,
        }
    }
}

/// `toml::ser::Error` → [`SettingsError::Io`] (serialization of these shapes
/// cannot fail in practice; kept honest rather than `expect`-ing).
fn ser_error(err: toml::ser::Error) -> SettingsError {
    SettingsError::Io(io::Error::new(io::ErrorKind::InvalidData, err))
}

impl From<io::Error> for SettingsError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// User-selected appearance polarity preference (`settings.toml`, additive
/// in schema v1).
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    /// Follow the host OS light/dark appearance.
    #[default]
    System,
    /// Force Quiet Broadcast Desk Light polarity.
    Light,
    /// Force Soft Smoked Glass Dark polarity.
    Dark,
}

/// Device & View preferences (ui-ux §3): applied immediately, persisted
/// off-cadence to `settings.toml`, **never** dirty-tracked. Field semantics
/// are owned by the controller (Task 6); the store only round-trips them.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DeviceViewPrefs {
    /// Stable camera id (never an index — survives reconnects).
    pub camera_id: Option<String>,
    /// Requested capture rate (e.g. 30 / 60).
    pub capture_fps: u32,
    /// `true` = MJPG, `false` = raw YUYV/NV12 (`05` §3 capture-class gate).
    pub capture_mjpg: bool,
    /// Output resolution height in pixels: 360 / 720 / 1080.
    pub output_resolution: u32,
    /// `false` = Fit, `true` = Fill.
    pub aspect_fill: bool,
    /// Preview-only mirroring (self-view; `mirror_output` lives in the Look).
    pub mirror_preview: bool,
    /// Selected output sink id (always `"preview"`-capable).
    pub sink_id: Option<String>,
    /// Selected model id; [`DEFAULT_MODEL_ID`] by default. Empty disables AI.
    pub model_id: String,
    /// Mask-quality input: 256 (Fast) or 512 (Detailed).
    pub model_input: u32,
    /// User-selected RVM weights directory (`OpenRvmDirPicker` result).
    pub rvm_weights_dir: Option<String>,
    /// M6: user-imported RVM `.onnx` file path (guided manual import, `AM-36`).
    pub rvm_onnx_path: Option<PathBuf>,
    /// M6: user-imported custom `.onnx` file path (advanced).
    pub custom_onnx_path: Option<PathBuf>,
    /// UI scale, 1.0..=2.0 (WCAG SC 1.4.4, ui-ux §1).
    pub ui_scale: f32,
    /// Diagnostics drawer open/collapsed.
    pub diagnostics_open: bool,
    /// `[left_rail_px, right_rail_px]`.
    pub rail_widths: [u32; 2],
    /// Browser-cache advisory dismissed flag (ui-ux §4.2, persisted here).
    pub browser_advisory_seen: bool,
    /// UX-07: persisted compact-tier Layers/Inspector split ratio — the
    /// Layers pane's share of the column above the 28 px splitter band.
    /// `None` = content-aware default (estimated from the layer count);
    /// `Some(r)` = the last user-dragged ratio (clamped at render time).
    pub compact_split_ratio: Option<f32>,
    /// Final inner window size `[width, height]` in logical points (UI-2);
    /// `None` uses the default. Files written before UI-2 hold physical
    /// pixels and are read as points: identical at scale 1. A Retina save
    /// would open doubled; startup clamps it to the primary monitor's logical
    /// size, and the next exit stores points. No migration.
    pub window_size: Option<[u32; 2]>,
    /// Whether to automatically check GitHub Releases for newer app versions.
    pub check_for_updates: bool,
    /// UNIX epoch seconds of the last successful release check (24 h throttle).
    pub last_update_check_unix: Option<u64>,
    /// Release tag dismissed by the user (e.g. `"v2.4.0"`), hiding the banner
    /// until a newer tag is published.
    pub dismissed_update_tag: Option<String>,
    /// Appearance polarity preference (`System`, `Light`, `Dark`).
    #[serde(default)]
    pub appearance: AppearanceMode,
}

/// Default model: the small catalog model. Until it is installed, loading
/// it reports `greencam_core::NO_MODEL_INSTALLED`.
pub const DEFAULT_MODEL_ID: &str = "matting.pp_humansegv2_lite.v1";

impl Default for DeviceViewPrefs {
    fn default() -> Self {
        Self {
            camera_id: None,
            capture_fps: 30,
            capture_mjpg: false,
            output_resolution: 1080,
            aspect_fill: false,
            mirror_preview: true,
            sink_id: None,
            model_id: DEFAULT_MODEL_ID.to_owned(),
            model_input: 256,
            rvm_weights_dir: None,
            rvm_onnx_path: None,
            custom_onnx_path: None,
            ui_scale: 1.0,
            diagnostics_open: false,
            rail_widths: [280, 300],
            browser_advisory_seen: false,
            compact_split_ratio: None,
            window_size: None,
            check_for_updates: true,
            last_update_check_unix: None,
            dismissed_update_tag: None,
            appearance: AppearanceMode::default(),
        }
    }
}

impl<'de> Deserialize<'de> for DeviceViewPrefs {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(default)]
            camera_id: Option<String>,
            #[serde(default = "d_capture_fps")]
            capture_fps: u32,
            #[serde(default)]
            capture_mjpg: bool,
            #[serde(default = "d_output_resolution")]
            output_resolution: u32,
            #[serde(default)]
            aspect_fill: bool,
            #[serde(default = "d_true")]
            mirror_preview: bool,
            #[serde(default)]
            sink_id: Option<String>,
            #[serde(default = "d_model_id")]
            model_id: String,
            #[serde(default = "d_model_input")]
            model_input: u32,
            #[serde(default)]
            rvm_weights_dir: Option<String>,
            #[serde(default)]
            rvm_onnx_path: Option<PathBuf>,
            #[serde(default)]
            custom_onnx_path: Option<PathBuf>,
            #[serde(default = "d_ui_scale")]
            ui_scale: f32,
            #[serde(default)]
            diagnostics_open: bool,
            #[serde(default = "d_rail_widths")]
            rail_widths: [u32; 2],
            #[serde(default)]
            browser_advisory_seen: bool,
            // UX-07: old settings files (pre-Task 7) carry no such key —
            // they load as the content-aware default (`None`).
            #[serde(default)]
            compact_split_ratio: Option<f32>,
            #[serde(default)]
            window_size: Option<[u32; 2]>,
            #[serde(default = "d_true")]
            check_for_updates: bool,
            #[serde(default)]
            last_update_check_unix: Option<u64>,
            #[serde(default)]
            dismissed_update_tag: Option<String>,
            #[serde(default)]
            appearance: AppearanceMode,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            camera_id: wire.camera_id,
            capture_fps: wire.capture_fps,
            capture_mjpg: wire.capture_mjpg,
            output_resolution: wire.output_resolution,
            aspect_fill: wire.aspect_fill,
            mirror_preview: wire.mirror_preview,
            sink_id: wire.sink_id,
            model_id: wire.model_id,
            model_input: wire.model_input,
            rvm_weights_dir: wire.rvm_weights_dir,
            rvm_onnx_path: wire.rvm_onnx_path,
            custom_onnx_path: wire.custom_onnx_path,
            ui_scale: wire.ui_scale,
            diagnostics_open: wire.diagnostics_open,
            rail_widths: wire.rail_widths,
            browser_advisory_seen: wire.browser_advisory_seen,
            compact_split_ratio: wire.compact_split_ratio,
            window_size: wire.window_size,
            check_for_updates: wire.check_for_updates,
            last_update_check_unix: wire.last_update_check_unix,
            dismissed_update_tag: wire.dismissed_update_tag,
            appearance: wire.appearance,
        })
    }
}

fn d_capture_fps() -> u32 {
    30
}
fn d_output_resolution() -> u32 {
    1080
}
fn d_model_id() -> String {
    DEFAULT_MODEL_ID.to_owned()
}
fn d_model_input() -> u32 {
    256
}
fn d_ui_scale() -> f32 {
    1.0
}
fn d_rail_widths() -> [u32; 2] {
    [280, 300]
}

/// `settings.toml` envelope: schema version + the prefs table.
#[derive(Serialize, Deserialize)]
struct SettingsFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    prefs: DeviceViewPrefs,
}

/// Matte edge as stored in a Look (`greencam_core::MatteEdge` fields; core
/// is serde-free by contract, so the store mirrors the two fields).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MatteEdgePrefs {
    #[serde(default = "d_feather_px")]
    pub feather_px: u32,
    #[serde(default = "d_threshold")]
    pub threshold: f32,
}

fn d_feather_px() -> u32 {
    2
}
fn d_threshold() -> f32 {
    0.5
}

/// One serialized layer inside a Look file. `params` keeps arbitrary
/// manifest values as raw TOML so the store never needs core's param enums
/// (Task 6 converts to/from `ParamValue` at the controller boundary).
///
/// `scope` / `blend` / `scale` (finding 16) carry the editable Advanced
/// layer state as core-enum variant names — the same convention the
/// manifest TOML uses (`blend = "Replace"`). They are **additive in schema
/// v1**: `Option` + `#[serde(default)]` means an old file loads with `None`
/// (the controller falls back to manifest defaults) and an old reader
/// ignores the extra keys — [`SCHEMA_VERSION`] stays 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayerSnapshot {
    pub instance_id: u64,
    pub plugin_id: String,
    #[serde(default = "d_true")]
    pub enabled: bool,
    #[serde(default = "d_one")]
    pub opacity: f32,
    /// Core `LayerScope` variant name (`"All"` / `"BackgroundOnly"` /
    /// `"ForegroundOnly"`); `None` → manifest default on load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Core `BlendMode` variant name (`"SrcOver"` / `"Additive"` /
    /// `"Replace"`); `None` → manifest default on load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend: Option<String>,
    /// Core `PassScale` variant name (`"Full"` / `"Half"` / `"Quarter"`);
    /// `None` → manifest default on load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<String>,
    #[serde(default)]
    pub params: BTreeMap<String, toml::Value>,
}

fn d_true() -> bool {
    true
}
fn d_one() -> f32 {
    1.0
}

/// One saved Look (`presets/<slug>.toml`): the persisted half of `LookDraft`
/// (spec §6.3). `next_instance_id` is recomputed as `max(loaded ids) + 1` on
/// every load, so a stale stored value can never reuse an instance id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LookFile {
    #[serde(default)]
    pub schema_version: u32,
    pub name: String,
    #[serde(default = "d_first_instance_id")]
    pub next_instance_id: u64,
    #[serde(default = "d_true")]
    pub mirror_output: bool,
    #[serde(default)]
    pub matte_edge: MatteEdgePrefs,
    #[serde(default)]
    pub layers: Vec<LayerSnapshot>,
}

fn d_first_instance_id() -> u64 {
    1
}

impl Default for LookFile {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            name: DEFAULT_LOOK.to_owned(),
            next_instance_id: 1,
            mirror_output: true,
            matte_edge: MatteEdgePrefs::default(),
            layers: Vec::new(),
        }
    }
}

impl LookFile {
    /// `max(loaded instance ids) + 1` (min 1) — the never-reused-instance-id
    /// rule (ui-ux §4.3, spec §6.3). Saturating: a corrupt file carrying
    /// `u64::MAX` ids yields `u64::MAX` here, which [`Self::is_id_cursor_safe`]
    /// (and `load_look`) reject as corrupt rather than panicking or wrapping.
    #[must_use]
    pub fn recomputed_next_instance_id(layers: &[LayerSnapshot]) -> u64 {
        layers
            .iter()
            .map(|layer| layer.instance_id)
            .max()
            .map_or(1, |max| max.saturating_add(1))
    }

    /// Finding 25: `true` when the next-id cursor leaves room for one more
    /// allocation. A cursor at `u64::MAX` means the file carried ids at the
    /// very top of the range — the next `id + 1` would overflow — so the Look
    /// is treated as corrupt instead of wrapping or panicking.
    #[must_use]
    pub fn is_id_cursor_safe(next_instance_id: u64) -> bool {
        next_instance_id != u64::MAX
    }
}

/// The config-directory-backed store (spec §6.4, `05` §7). Root layout:
///
/// ```text
/// <root>/settings.toml
/// <root>/presets/<slug>.toml
/// ```
#[derive(Clone, Debug)]
pub struct SettingsStore {
    root: PathBuf,
    /// Finding 38: cached Look display-name listing. The UI thread lists
    /// Looks every pass; uncached that reads the presets dir and parses
    /// every file each pass. The three mutators below invalidate; edits made
    /// OUTSIDE the store are not tracked (the cache dies with the store, so
    /// a restart picks them up). UI-thread only — no `Arc` crosses threads.
    looks_cache: RefCell<Option<Vec<String>>>,
}

impl SettingsStore {
    /// The default OS config directory (`directories::ProjectDirs` with
    /// [`greencam_core::APP_DIRS_ID`], overridable per-run via
    /// `--config-dir` → [`SettingsStore::with_root`]).
    #[must_use]
    pub fn open_default() -> Option<Self> {
        let dirs = directories::ProjectDirs::from(
            greencam_core::APP_DIRS_ID.0,
            greencam_core::APP_DIRS_ID.1,
            greencam_core::APP_DIRS_ID.2,
        )?;
        Some(Self::with_root(dirs.config_dir().to_path_buf()))
    }

    /// Store over an explicit root (tests, `--config-dir`).
    #[must_use]
    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            looks_cache: RefCell::new(None),
        }
    }

    /// The store root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn settings_path(&self) -> PathBuf {
        self.root.join("settings.toml")
    }

    fn presets_dir(&self) -> PathBuf {
        self.root.join("presets")
    }

    /// `presets/<slug>.toml` for a Look display name.
    #[must_use]
    pub fn preset_path(&self, name: &str) -> PathBuf {
        self.presets_dir().join(format!("{}.toml", slugify(name)))
    }

    // ---- DeviceViewPrefs: settings.toml (immediate, off-cadence) ----

    /// Load `settings.toml`. A missing file yields defaults with no issue;
    /// a corrupt file, schema drift, or a real I/O error yields defaults
    /// **plus** the [`LoadIssue`] for the UI notice. The offending file is
    /// left untouched until the next save overwrites it atomically.
    ///
    /// Finding 26: a genuine read error (permissions, I/O) is distinguished
    /// from "missing" — only `NotFound` is silent, everything else surfaces
    /// [`LoadIssue::Io`] instead of masquerading as a fresh default.
    pub fn load_settings(&self) -> (DeviceViewPrefs, Option<LoadIssue>) {
        let raw = match fs::read_to_string(self.settings_path()) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return (DeviceViewPrefs::default(), None);
            }
            Err(_) => return (DeviceViewPrefs::default(), Some(LoadIssue::Io)),
        };
        match toml::from_str::<SettingsFile>(&raw) {
            Ok(file) if file.schema_version == SCHEMA_VERSION => (file.prefs, None),
            Ok(_) => (DeviceViewPrefs::default(), Some(LoadIssue::SchemaDrift)),
            Err(_) => (DeviceViewPrefs::default(), Some(LoadIssue::Corrupt)),
        }
    }

    /// Atomically persist `settings.toml` (tmp + `sync_all` + rename).
    pub fn save_settings(&self, prefs: &DeviceViewPrefs) -> Result<(), SettingsError> {
        let file = SettingsFile {
            schema_version: SCHEMA_VERSION,
            prefs: prefs.clone(),
        };
        let raw = toml::to_string(&file).map_err(ser_error)?;
        fs::create_dir_all(&self.root)?;
        write_atomic(&self.settings_path(), &raw)
    }

    // ---- Looks: presets/<slug>.toml (explicit save only) ----

    /// All Look display names: `"Default"` first, then every parseable preset
    /// file sorted by display name (a corrupt preset still lists, by slug, so
    /// the user can Delete it).
    ///
    /// Finding 38: served from [`Self::looks_cache`] when present — a repeat
    /// call allocates only the small name vector, never re-reads the dir.
    pub fn list_looks(&self) -> Result<Vec<String>, SettingsError> {
        if let Some(cached) = self.looks_cache.borrow().clone() {
            return Ok(cached);
        }
        let dir = self.presets_dir();
        let mut names = vec![DEFAULT_LOOK.to_owned()];
        let Ok(entries) = fs::read_dir(&dir) else {
            return Ok(names);
        };
        let mut looks = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "toml") {
                continue;
            }
            let name = fs::read_to_string(&path)
                .ok()
                .and_then(|raw| toml::from_str::<LookFile>(&raw).ok())
                .map(|file| file.name)
                .unwrap_or_else(|| {
                    path.file_stem().map_or_else(
                        || "look".to_owned(),
                        |stem| stem.to_string_lossy().into_owned(),
                    )
                });
            looks.push(name);
        }
        looks.sort();
        names.extend(looks);
        *self.looks_cache.borrow_mut() = Some(names.clone());
        Ok(names)
    }

    /// Finding 38: drop the cached listing — every Look mutator calls this
    /// after its filesystem change succeeds.
    fn invalidate_looks(&self) {
        *self.looks_cache.borrow_mut() = None;
    }

    /// Load one Look. `"Default"` always yields the read-only default Look.
    /// A user Look with no file yields `Ok(None)`. A corrupt or
    /// schema-drifted file yields the default Look **plus** the issue (the
    /// file is left in place for the user to Delete/overwrite). On success
    /// `next_instance_id` is recomputed as `max(loaded ids) + 1`.
    pub fn load_look(
        &self,
        name: &str,
    ) -> Result<Option<(LookFile, Option<LoadIssue>)>, SettingsError> {
        if name == DEFAULT_LOOK {
            return Ok(Some((LookFile::default(), None)));
        }
        let path = self.preset_path(name);
        // Finding 26: distinguish "missing" (NotFound → `Ok(None)`) from a
        // real read error (permissions / I/O → placeholder + `LoadIssue::Io`),
        // so an unreadable file is never silently treated as absent.
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => {
                return Ok(Some((Self::placeholder_look(name), Some(LoadIssue::Io))));
            }
        };
        let parsed = match toml::from_str::<LookFile>(&raw) {
            Ok(file) if file.schema_version == SCHEMA_VERSION => (file, None),
            Ok(_) => (Self::placeholder_look(name), Some(LoadIssue::SchemaDrift)),
            Err(_) => (Self::placeholder_look(name), Some(LoadIssue::Corrupt)),
        };
        let (mut look, issue) = parsed;
        look.next_instance_id = LookFile::recomputed_next_instance_id(&look.layers);
        // Finding 25: ids at the very top of the u64 range would overflow the
        // next-id cursor (and the controller's `id + 1` allocation) — treat the
        // file as corrupt rather than panicking or wrapping. Only a cleanly
        // parsed file can reach here with pathological ids (drift/corrupt files
        // already became empty placeholders above).
        if !LookFile::is_id_cursor_safe(look.next_instance_id) {
            return Ok(Some((
                Self::placeholder_look(name),
                Some(LoadIssue::Corrupt),
            )));
        }
        Ok(Some((look, issue)))
    }

    /// Default-content placeholder for an unloadable user Look that keeps
    /// the requested display name, so the controller can still Delete /
    /// overwrite it.
    fn placeholder_look(name: &str) -> LookFile {
        LookFile {
            name: name.to_owned(),
            ..LookFile::default()
        }
    }

    /// Atomically save a Look to `presets/<slug>.toml`. `"Default"` is
    /// read-only → [`SettingsError::DefaultReadOnly`]. A target path already
    /// owned by a DIFFERENTLY-named Look is refused with
    /// [`SettingsError::SlugCollision`] (finding 25: `slugify` collapses
    /// distinct names onto one path, so an unchecked write would clobber).
    pub fn save_look(&self, look: &LookFile) -> Result<(), SettingsError> {
        if look.name == DEFAULT_LOOK {
            return Err(SettingsError::DefaultReadOnly);
        }
        let path = self.preset_path(&look.name);
        // Finding 25: refuse to overwrite a file owned by another name. A
        // missing or unparseable existing file is not an ownership conflict
        // (it gets replaced), so only a parsed file with a different `name`
        // blocks the write.
        if let Ok(existing) = fs::read_to_string(&path) {
            if let Ok(parsed) = toml::from_str::<LookFile>(&existing) {
                if parsed.name != look.name {
                    return Err(SettingsError::SlugCollision);
                }
            }
        }
        let mut stored = look.clone();
        stored.schema_version = SCHEMA_VERSION;
        let raw = toml::to_string(&stored).map_err(ser_error)?;
        fs::create_dir_all(self.presets_dir())?;
        write_atomic(&path, &raw)?;
        self.invalidate_looks();
        Ok(())
    }

    /// Rename a saved Look (file move + `name` rewrite, preserving every
    /// other field via `toml::Value`). Both sides must not be `"Default"`;
    /// `from` must exist; `to` must be free.
    pub fn rename_look(&self, from: &str, to: &str) -> Result<LookFile, SettingsError> {
        if from == DEFAULT_LOOK || to == DEFAULT_LOOK {
            return Err(SettingsError::DefaultReadOnly);
        }
        let source = self.preset_path(from);
        let target = self.preset_path(to);
        if !source.exists() {
            return Err(SettingsError::NotFound);
        }
        if target.exists() {
            return Err(SettingsError::AlreadyExists);
        }
        let raw = fs::read_to_string(&source)?;
        let mut value: toml::Value = toml::from_str(&raw).map_err(|_| SettingsError::Corrupt)?;
        let table = value.as_table_mut().ok_or(SettingsError::Corrupt)?;
        table.insert("name".to_owned(), toml::Value::String(to.to_owned()));
        let look = value
            .try_into::<LookFile>()
            .map_err(|_| SettingsError::Corrupt)?;
        let raw = toml::to_string(&look).map_err(ser_error)?;
        fs::create_dir_all(self.presets_dir())?;
        write_atomic(&target, &raw)?;
        fs::remove_file(&source)?;
        self.invalidate_looks();
        Ok(look)
    }

    /// Delete a saved Look file. `"Default"` is read-only; a missing file is
    /// [`SettingsError::NotFound`].
    pub fn delete_look(&self, name: &str) -> Result<(), SettingsError> {
        if name == DEFAULT_LOOK {
            return Err(SettingsError::DefaultReadOnly);
        }
        let path = self.preset_path(name);
        if !path.exists() {
            return Err(SettingsError::NotFound);
        }
        fs::remove_file(&path)?;
        self.invalidate_looks();
        Ok(())
    }

    /// Plugin ids present in `look` but absent from `installed` — the rows
    /// the Layers rail renders with the `"Missing plugin"` pill (ui-ux
    /// §4.3; copy in [`crate::app::keys::StrKey::PillMissingPlugin`]).
    #[must_use]
    pub fn missing_plugins(&self, look: &LookFile, installed: &[String]) -> Vec<String> {
        look.layers
            .iter()
            .filter(|layer| !installed.iter().any(|id| id == &layer.plugin_id))
            .map(|layer| layer.plugin_id.clone())
            .collect()
    }
}

/// Lowercase, non-alphanumeric runs → `-`, trimmed; empty → `"look"`.
fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(ch.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    if slug.is_empty() {
        slug.push_str("look");
    }
    slug
}

/// Atomic write: create `<path>.tmp` in the same directory, write, `sync_all`,
/// then `rename` over the target (POSIX atomic replace). A failed write never
/// touches the target; the tmp file is removed on the error path.
fn write_atomic(path: &Path, contents: &str) -> Result<(), SettingsError> {
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp = PathBuf::from(tmp_os);
    let result = (|| -> io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        // Release the handle before rename so Windows does not fail with
        // ERROR_SHARING_VIOLATION (UI-1).
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(SettingsError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal tempdir: unique under `std::env::temp_dir()`, removed on drop
    /// (no `tempfile` dev-dep — M5 Task 4 touches no Cargo manifest).
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "greencam-persist-{}-{}-{}-{}",
                tag,
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).expect("create tempdir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample_look(name: &str) -> LookFile {
        let mut params = BTreeMap::new();
        params.insert("strength".to_owned(), toml::Value::Integer(50));
        LookFile {
            schema_version: SCHEMA_VERSION,
            name: name.to_owned(),
            next_instance_id: 2,
            mirror_output: true,
            matte_edge: MatteEdgePrefs {
                feather_px: 6,
                threshold: 0.25,
            },
            layers: vec![
                LayerSnapshot {
                    instance_id: 1,
                    plugin_id: "tint-color".to_owned(),
                    enabled: true,
                    opacity: 0.8,
                    scope: None,
                    blend: None,
                    scale: None,
                    params: BTreeMap::new(),
                },
                LayerSnapshot {
                    instance_id: 5,
                    plugin_id: "image-sticker".to_owned(),
                    enabled: false,
                    opacity: 1.0,
                    scope: None,
                    blend: None,
                    scale: None,
                    params,
                },
            ],
        }
    }

    #[test]
    fn settings_round_trip_and_defaults() {
        let tmp = TempDir::new("settings");
        let store = SettingsStore::with_root(tmp.path());
        // Absent file → defaults, no issue.
        let (prefs, issue) = store.load_settings();
        assert_eq!(prefs, DeviceViewPrefs::default());
        assert_eq!(issue, None);

        let prefs = DeviceViewPrefs {
            camera_id: Some("v4l2:/dev/video0#abc".to_owned()),
            capture_mjpg: true,
            ui_scale: 1.5,
            rail_widths: [320, 240],
            browser_advisory_seen: true,
            // UX-07: the dragged compact-split ratio round-trips.
            compact_split_ratio: Some(0.62),
            ..DeviceViewPrefs::default()
        };
        store.save_settings(&prefs).expect("save settings");
        let (loaded, issue) = store.load_settings();
        assert_eq!(loaded, prefs, "atomic round-trip");
        assert_eq!(issue, None);
        // Atomic write leaves no tmp residue.
        assert!(!store.settings_path().with_extension("toml.tmp").exists());
    }

    #[test]
    fn window_size_round_trip() {
        let tmp = TempDir::new("window-size");
        let store = SettingsStore::with_root(tmp.path());
        let prefs = DeviceViewPrefs {
            window_size: Some([1440, 900]),
            ..DeviceViewPrefs::default()
        };
        store.save_settings(&prefs).expect("save settings");
        let (loaded, issue) = store.load_settings();
        assert_eq!(issue, None);
        assert_eq!(loaded.window_size, Some([1440, 900]));
        assert_eq!(loaded, prefs);
    }

    #[test]
    fn legacy_window_size_loads_none() {
        let tmp = TempDir::new("legacy-window-size");
        let store = SettingsStore::with_root(tmp.path());
        fs::write(
            store.settings_path(),
            "schema_version = 1\n[prefs]\ncapture_fps = 60\n",
        )
        .expect("write legacy file");
        let (prefs, issue) = store.load_settings();
        assert_eq!(issue, None);
        assert_eq!(prefs.window_size, None);
        assert_eq!(prefs.capture_fps, 60);
    }

    /// UX-07: a pre-Task-7 settings file (valid schema, no split-ratio key)
    /// loads with the content-aware default — never a schema-drift reset.
    #[test]
    fn legacy_prefs_without_split_ratio_load_as_none() {
        let tmp = TempDir::new("legacy-prefs");
        let store = SettingsStore::with_root(tmp.path());
        fs::write(
            store.settings_path(),
            "schema_version = 1\n[prefs]\ncapture_fps = 60\n",
        )
        .expect("write legacy file");
        let (prefs, issue) = store.load_settings();
        assert_eq!(issue, None, "a valid old file must not reset");
        assert_eq!(prefs.compact_split_ratio, None);
        assert_eq!(prefs.capture_fps, 60, "the old keys still load");
        assert_eq!(prefs.rvm_onnx_path, None);
        assert_eq!(prefs.custom_onnx_path, None);
    }

    #[test]
    fn m6_onnx_paths_round_trip() {
        let tmp = TempDir::new("m6-onnx-paths");
        let store = SettingsStore::with_root(tmp.path());
        let prefs = DeviceViewPrefs {
            model_id: "matting.pp_mattingv2.v1".to_owned(),
            model_input: 512,
            rvm_onnx_path: Some(PathBuf::from("/models/rvm_mobilenetv3_fp16.onnx")),
            custom_onnx_path: Some(PathBuf::from("/models/custom.onnx")),
            ..DeviceViewPrefs::default()
        };
        store.save_settings(&prefs).expect("save");
        let (loaded, issue) = store.load_settings();
        assert_eq!(issue, None);
        assert_eq!(loaded, prefs);
    }

    #[test]
    fn corrupt_settings_falls_back_with_notice() {
        let tmp = TempDir::new("corrupt");
        let store = SettingsStore::with_root(tmp.path());
        fs::create_dir_all(tmp.path()).unwrap();
        fs::write(store.settings_path(), "this is not = = toml [[[ ").expect("write corrupt file");
        let (prefs, issue) = store.load_settings();
        assert_eq!(prefs, DeviceViewPrefs::default(), "defaults reset");
        assert_eq!(issue, Some(LoadIssue::Corrupt));
        // The next save overwrites the corrupt file cleanly.
        store.save_settings(&DeviceViewPrefs::default()).unwrap();
        let (prefs, issue) = store.load_settings();
        assert_eq!(issue, None);
        assert_eq!(prefs, DeviceViewPrefs::default());
    }

    #[test]
    fn schema_drift_settings_reset_to_defaults() {
        let tmp = TempDir::new("drift");
        let store = SettingsStore::with_root(tmp.path());
        fs::create_dir_all(tmp.path()).unwrap();
        fs::write(
            store.settings_path(),
            "schema_version = 999\n[prefs]\ncapture_fps = 60\n",
        )
        .expect("write drifted file");
        let (prefs, issue) = store.load_settings();
        assert_eq!(prefs, DeviceViewPrefs::default(), "DefaultsReset");
        assert_eq!(issue, Some(LoadIssue::SchemaDrift));
    }

    #[test]
    fn look_round_trip_recomputes_next_instance_id() {
        let tmp = TempDir::new("look");
        let store = SettingsStore::with_root(tmp.path());
        let look = sample_look("Studio");
        store.save_look(&look).expect("save look");
        assert!(store.preset_path("Studio").exists());

        let (loaded, issue) = store.load_look("Studio").unwrap().expect("found");
        assert_eq!(issue, None);
        assert_eq!(loaded.name, "Studio");
        assert_eq!(loaded.layers, look.layers);
        assert!(loaded.mirror_output);
        assert_eq!(loaded.matte_edge, look.matte_edge);
        // Stored next_instance_id was 2; ids are {1, 5} → recovery = 6.
        assert_eq!(loaded.next_instance_id, 6);

        // Looks list: Default first, then saved looks sorted by display name.
        store.save_look(&sample_look("Warm")).unwrap();
        assert_eq!(
            store.list_looks().unwrap(),
            ["Default", "Studio", "Warm"].map(str::to_owned)
        );
    }

    /// Finding 38: the listing cache is invalidated by every Look mutator —
    /// save, rename, and delete all refresh what the next `list_looks` sees,
    /// so the per-pass UI listing never goes stale through store operations.
    #[test]
    fn list_looks_cache_invalidates_on_every_mutator() {
        let tmp = TempDir::new("look-cache");
        let store = SettingsStore::with_root(tmp.path());

        // First call populates the cache.
        assert_eq!(store.list_looks().unwrap(), ["Default".to_owned()]);

        // Save invalidates → the new name appears.
        store.save_look(&sample_look("Studio")).unwrap();
        assert_eq!(
            store.list_looks().unwrap(),
            ["Default", "Studio"].map(str::to_owned)
        );
        // A repeat call serves the cache with identical content.
        assert_eq!(
            store.list_looks().unwrap(),
            ["Default", "Studio"].map(str::to_owned)
        );

        // Rename invalidates → the old name is gone, the new one present.
        store.rename_look("Studio", "Warm").unwrap();
        assert_eq!(
            store.list_looks().unwrap(),
            ["Default", "Warm"].map(str::to_owned)
        );

        // Delete invalidates → back to Default only.
        store.delete_look("Warm").unwrap();
        assert_eq!(store.list_looks().unwrap(), ["Default".to_owned()]);
    }

    #[test]
    fn next_instance_id_never_reuses_ids() {
        assert_eq!(LookFile::recomputed_next_instance_id(&[]), 1);
        let look = sample_look("x");
        assert_eq!(LookFile::recomputed_next_instance_id(&look.layers), 6);
        let mut ids = Vec::new();
        for (i, id) in [42u64, 7, 99].into_iter().enumerate() {
            ids.push(LayerSnapshot {
                instance_id: id,
                plugin_id: format!("p{i}"),
                enabled: true,
                opacity: 1.0,
                scope: None,
                blend: None,
                scale: None,
                params: BTreeMap::new(),
            });
        }
        assert_eq!(LookFile::recomputed_next_instance_id(&ids), 100);
    }

    #[test]
    fn default_look_is_read_only() {
        let tmp = TempDir::new("readonly");
        let store = SettingsStore::with_root(tmp.path());
        assert_eq!(
            store.save_look(&sample_look(DEFAULT_LOOK)),
            Err(SettingsError::DefaultReadOnly)
        );
        assert_eq!(
            store.delete_look(DEFAULT_LOOK),
            Err(SettingsError::DefaultReadOnly)
        );
        assert_eq!(
            store.rename_look(DEFAULT_LOOK, "Studio"),
            Err(SettingsError::DefaultReadOnly)
        );
        assert_eq!(
            store.rename_look("Studio", DEFAULT_LOOK),
            Err(SettingsError::DefaultReadOnly)
        );
        // Loading it always works and yields the pristine default.
        let (look, issue) = store.load_look(DEFAULT_LOOK).unwrap().unwrap();
        assert_eq!(issue, None);
        assert_eq!(look.name, DEFAULT_LOOK);
        assert!(look.layers.is_empty());
        // And no file was ever created for it.
        assert!(!store.preset_path(DEFAULT_LOOK).exists());
    }

    #[test]
    fn rename_and_delete_looks() {
        let tmp = TempDir::new("rename");
        let store = SettingsStore::with_root(tmp.path());
        store.save_look(&sample_look("My Look")).unwrap();
        assert!(store.preset_path("My Look").exists());

        let renamed = store.rename_look("My Look", "Studio Pro").expect("rename");
        assert_eq!(renamed.name, "Studio Pro");
        assert!(!store.preset_path("My Look").exists(), "old file removed");
        let (loaded, issue) = store.load_look("Studio Pro").unwrap().unwrap();
        assert_eq!(issue, None);
        assert_eq!(loaded.name, "Studio Pro");
        assert_eq!(loaded.layers, renamed.layers);

        // Target occupied → AlreadyExists; missing source → NotFound.
        store.save_look(&sample_look("Other")).unwrap();
        assert_eq!(
            store.rename_look("Studio Pro", "Other"),
            Err(SettingsError::AlreadyExists)
        );
        assert_eq!(
            store.rename_look("Ghost", "Whatever"),
            Err(SettingsError::NotFound)
        );

        store.delete_look("Studio Pro").expect("delete");
        assert!(!store.preset_path("Studio Pro").exists());
        assert_eq!(store.load_look("Studio Pro").unwrap(), None);
        assert_eq!(
            store.delete_look("Studio Pro"),
            Err(SettingsError::NotFound)
        );
    }

    #[test]
    fn corrupt_look_file_falls_back_with_notice() {
        let tmp = TempDir::new("lookcorrupt");
        let store = SettingsStore::with_root(tmp.path());
        fs::create_dir_all(store.presets_dir()).unwrap();
        fs::write(store.preset_path("Broken"), "name = \x00 not toml").expect("write corrupt look");
        let (look, issue) = store.load_look("Broken").unwrap().expect("listed");
        assert_eq!(issue, Some(LoadIssue::Corrupt));
        assert_eq!(look.name, "Broken", "placeholder keeps the requested name");
        assert!(look.layers.is_empty());
        assert_eq!(look.next_instance_id, 1);

        let drifted = {
            let base = toml::to_string(&LookFile::default()).unwrap();
            let mut value: toml::Value = toml::from_str(&base).unwrap();
            value
                .as_table_mut()
                .unwrap()
                .insert("schema_version".to_owned(), toml::Value::Integer(42));
            toml::to_string(&value).unwrap()
        };
        fs::write(store.preset_path("Drifted"), drifted).unwrap();
        let (_, issue) = store.load_look("Drifted").unwrap().unwrap();
        assert_eq!(issue, Some(LoadIssue::SchemaDrift));
    }

    #[test]
    fn missing_plugin_placeholder_detection() {
        let tmp = TempDir::new("missing");
        let store = SettingsStore::with_root(tmp.path());
        let look = sample_look("Studio");
        let installed = vec!["tint-color".to_owned()];
        assert_eq!(
            store.missing_plugins(&look, &installed),
            vec!["image-sticker".to_owned()]
        );
        let all = vec!["tint-color".to_owned(), "image-sticker".to_owned()];
        assert!(store.missing_plugins(&look, &all).is_empty());
        // The rail renders these with the verbatim pill copy.
        assert_eq!(
            crate::app::i18n::StringTable::new().get(crate::app::keys::StrKey::PillMissingPlugin),
            "Missing plugin"
        );
    }

    #[test]
    fn atomic_write_leaves_no_tmp_residue() {
        let tmp = TempDir::new("atomic");
        let store = SettingsStore::with_root(tmp.path());
        store.save_look(&sample_look("Atomic")).unwrap();
        let leftovers: Vec<_> = fs::read_dir(store.presets_dir())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "tmp files must be renamed away");
    }

    #[test]
    fn repeated_atomic_overwrites_succeed_without_tmp_residue() {
        let tmp = TempDir::new("atomic-overwrite");
        let store = SettingsStore::with_root(tmp.path());

        for (fps, ui_scale) in [(24u32, 1.0f32), (30, 1.25), (60, 1.5)] {
            let prefs = DeviceViewPrefs {
                capture_fps: fps,
                ui_scale,
                ..DeviceViewPrefs::default()
            };
            store.save_settings(&prefs).expect("overwrite settings");
            let (loaded, issue) = store.load_settings();
            assert_eq!(issue, None);
            assert_eq!(loaded, prefs);
        }
        let settings_leftovers: Vec<_> = fs::read_dir(store.root())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            settings_leftovers.is_empty(),
            "settings.toml overwrites must leave no tmp files"
        );

        let mut look = sample_look("Repeated");
        for (feather, mirror_output) in [(1u32, false), (4, true), (8, true)] {
            look.matte_edge.feather_px = feather;
            look.mirror_output = mirror_output;
            store.save_look(&look).expect("overwrite look");
            let (loaded, issue) = store.load_look("Repeated").unwrap().expect("found");
            assert_eq!(issue, None);
            assert_eq!(loaded.name, "Repeated");
            assert_eq!(loaded.matte_edge.feather_px, feather);
            assert_eq!(loaded.mirror_output, mirror_output);
        }
        let preset_leftovers: Vec<_> = fs::read_dir(store.presets_dir())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            preset_leftovers.is_empty(),
            "Look overwrites must leave no tmp files"
        );
    }

    #[test]
    fn slugify_rules() {
        assert_eq!(slugify("My Look"), "my-look");
        assert_eq!(slugify("Studio Pro!"), "studio-pro");
        assert_eq!(slugify("  "), "look");
        assert_eq!(slugify("A/B"), "a-b");
    }

    /// Finding 16: `scope`/`blend`/`scale` are additive in schema v1 — a
    /// v1-era file without the keys loads with `None`, the new fields
    /// round-trip, and `None` fields stay out of the written file.
    #[test]
    fn advanced_layer_state_fields_are_additive_in_v1() {
        let tmp = TempDir::new("advserde");
        let store = SettingsStore::with_root(tmp.path());

        // A v1-era file (no scope/blend/scale keys) loads with `None`.
        fs::create_dir_all(store.presets_dir()).expect("presets dir");
        fs::write(
            store.preset_path("Legacy"),
            "name = \"Legacy\"\nschema_version = 1\n[[layers]]\ninstance_id = 3\nplugin_id = \"tint-color\"\nenabled = true\nopacity = 0.5\n",
        )
        .expect("write legacy look");
        let (look, issue) = store.load_look("Legacy").unwrap().unwrap();
        assert_eq!(issue, None, "additive fields never drift the schema");
        assert_eq!(look.layers[0].scope, None);
        assert_eq!(look.layers[0].blend, None);
        assert_eq!(look.layers[0].scale, None);

        // The new fields round-trip through the atomic write.
        let mut file = sample_look("Modern");
        file.layers[0].scope = Some("All".to_owned());
        file.layers[0].blend = Some("Additive".to_owned());
        file.layers[0].scale = Some("Half".to_owned());
        store.save_look(&file).unwrap();
        let (loaded, issue) = store.load_look("Modern").unwrap().unwrap();
        assert_eq!(issue, None);
        assert_eq!(loaded.layers[0].scope.as_deref(), Some("All"));
        assert_eq!(loaded.layers[0].blend.as_deref(), Some("Additive"));
        assert_eq!(loaded.layers[0].scale.as_deref(), Some("Half"));
        let raw = fs::read_to_string(store.preset_path("Modern")).unwrap();
        assert!(raw.contains("blend = \"Additive\""));

        // `None` fields stay out of the written file (sample_look leaves
        // them unset on both layers).
        store.save_look(&sample_look("Bare")).unwrap();
        let raw = fs::read_to_string(store.preset_path("Bare")).unwrap();
        assert!(!raw.contains("scope"));
        assert!(!raw.contains("blend"));
        assert!(!raw.contains("scale"));
    }

    /// Finding 25: slug collisions — two distinct names that map to one
    /// filename must not clobber each other. The second save is refused with
    /// `SlugCollision`; the first Look survives intact.
    #[test]
    fn slug_collisions_are_rejected_not_clobbered() {
        let tmp = TempDir::new("slug");
        let store = SettingsStore::with_root(tmp.path());

        // "A B" and "A/B" both slugify to "a-b" — one path, two names.
        assert_eq!(slugify("A B"), "a-b");
        assert_eq!(slugify("A/B"), "a-b");

        store.save_look(&sample_look("A B")).expect("first save");
        // A DIFFERENT name mapping to the same path is refused.
        assert!(matches!(
            store.save_look(&sample_look("A/B")),
            Err(SettingsError::SlugCollision)
        ));

        // The first Look is untouched.
        let (loaded, issue) = store.load_look("A B").unwrap().unwrap();
        assert_eq!(issue, None);
        assert_eq!(loaded.name, "A B");

        // Re-saving the SAME name is fine (it owns the file).
        store
            .save_look(&sample_look("A B"))
            .expect("re-save own name");
    }

    /// Finding 25: a Look whose instance id sits at the top of the u64 range
    /// is treated as corrupt on load — the id cursor never overflows, wraps,
    /// or panics.
    #[test]
    fn u64_max_instance_id_is_corrupt_not_an_overflow() {
        let tmp = TempDir::new("overflow");
        let store = SettingsStore::with_root(tmp.path());

        // Hand-write a cleanly-parsing (schema v1) file whose only pathology
        // is `instance_id = u64::MAX`.
        fs::create_dir_all(store.presets_dir()).expect("presets dir");
        fs::write(
            store.preset_path("Huge"),
            format!(
                "name = \"Huge\"\nschema_version = {}\n\
                 [[layers]]\ninstance_id = {}\nplugin_id = \"tint-color\"\n\
                 enabled = true\nopacity = 1.0\n",
                SCHEMA_VERSION,
                u64::MAX
            ),
        )
        .expect("write overflow look");

        let (look, issue) = store.load_look("Huge").unwrap().unwrap();
        assert_eq!(issue, Some(LoadIssue::Corrupt));
        assert!(look.layers.is_empty(), "corrupt → empty placeholder");
        assert!(
            LookFile::is_id_cursor_safe(look.next_instance_id),
            "the placeholder cursor is safe"
        );

        // The cursor helper: only `u64::MAX` is unsafe.
        assert!(!LookFile::is_id_cursor_safe(u64::MAX));
        assert!(LookFile::is_id_cursor_safe(u64::MAX - 1));
        assert!(LookFile::is_id_cursor_safe(1));
    }

    /// Finding 26: a genuine I/O error is distinguished from "missing". A
    /// directory sitting where a file should be reads as `IsADirectory`
    /// (not `NotFound`), so both loaders surface [`LoadIssue::Io`] instead
    /// of masquerading as a fresh default / absent Look.
    #[test]
    fn real_io_errors_are_reported_not_silent_missing() {
        let tmp = TempDir::new("io");
        let store = SettingsStore::with_root(tmp.path());

        // A missing file stays silent.
        assert_eq!(store.load_settings().1, None);
        assert_eq!(store.load_look("Nope").unwrap(), None);

        // A non-NotFound read error on settings.toml surfaces Io.
        fs::create_dir_all(tmp.path().join("settings.toml")).unwrap();
        let (_, issue) = store.load_settings();
        assert_eq!(issue, Some(LoadIssue::Io));

        // ...and the same for a Look file: empty placeholder + Io.
        fs::create_dir_all(store.presets_dir()).unwrap();
        fs::create_dir_all(store.preset_path("Blocked")).unwrap();
        let (look, issue) = store.load_look("Blocked").unwrap().unwrap();
        assert_eq!(issue, Some(LoadIssue::Io));
        assert!(look.layers.is_empty(), "Io → empty placeholder");
        assert_eq!(look.name, "Blocked");
    }

    #[test]
    fn mirror_flags_default_to_true() {
        assert!(DeviceViewPrefs::default().mirror_preview);
        assert!(LookFile::default().mirror_output);

        let prefs: DeviceViewPrefs = toml::from_str("").expect("default prefs");
        assert!(prefs.mirror_preview);
        let look: LookFile = toml::from_str("name = \"Default\"\n").expect("default look");
        assert!(look.mirror_output);
    }

    #[test]
    fn appearance_mode_legacy_default_and_round_trip() {
        let tmp = TempDir::new("appearance-mode");
        let store = SettingsStore::with_root(tmp.path());

        // Legacy schema v1 file without `appearance` loads as `System`.
        fs::write(
            store.settings_path(),
            "schema_version = 1\n[prefs]\ncapture_fps = 60\n",
        )
        .expect("write legacy settings");
        let (loaded, issue) = store.load_settings();
        assert_eq!(issue, None);
        assert_eq!(loaded.appearance, AppearanceMode::System);
        assert_eq!(loaded.capture_fps, 60);

        // Round-trip `Light` and `Dark`.
        for mode in [
            AppearanceMode::Light,
            AppearanceMode::Dark,
            AppearanceMode::System,
        ] {
            let prefs = DeviceViewPrefs {
                appearance: mode,
                ..DeviceViewPrefs::default()
            };
            store.save_settings(&prefs).expect("save appearance");
            let (rt, issue) = store.load_settings();
            assert_eq!(issue, None);
            assert_eq!(rt.appearance, mode);
        }
    }
}
