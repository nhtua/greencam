//! Background HTTPS Model Manager (`ureq` + `rustls`), SHA-256 verification, and RVM import.
//!
//! Enforces `spec.md` §6.2D and `docs/design/02-inference-plane.md` §3.2:
//! - Hard ceiling [`MAX_MODEL_DOWNLOAD_BYTES`] (`1,200 MiB`).
//! - Manual redirect loop (`<= 5` hops), re-validating every `Location` against the HTTPS
//!   port-443 host allowlist before following.
//! - Streaming `sha2::Sha256` verification into `<models_dir>/.staging/<id>.part` with
//!   symlink and path-traversal guards.
//! - Atomic rename to `<models_dir>/<id>.onnx` + atomic `<models_dir>/installed.toml` update.
//! - Cleanup of `.staging/<id>.part` on error or mid-stream cancellation.
//! - Guided `.onnx` import rejecting `.pth`, `.pt`, `.ckpt`, and any non-`.onnx` extension.
//! - Session-draining uninstall before deleting `<models_dir>/<id>.onnx`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use directories::ProjectDirs;
use greencam_core::{PipelineError, APP_DIRS_ID};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::catalog::{
    is_valid_sha256_hex, validate_download_url, validate_model_id, CatalogModelEntry,
};

/// Hard ceiling for downloaded or imported ONNX models (`1,200 MiB`).
pub const MAX_MODEL_DOWNLOAD_BYTES: u64 = 1_200 * 1024 * 1024;

/// Maximum number of manual HTTP redirect hops permitted per download.
pub const MAX_REDIRECT_HOPS: usize = 5;

const STAGING_DIR_NAME: &str = ".staging";
const LOCKFILE_NAME: &str = "installed.toml";
const CHUNK_SIZE: usize = 64 * 1024;
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(100);
const PROGRESS_MIN_BYTES: u64 = 256 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Renames `from` to `to`, retrying up to 5 times (25 ms backoff) on transient
/// `ErrorKind::PermissionDenied` (e.g. antivirus or sharing locks, AI-3).
fn retry_transient_rename(from: &Path, to: &Path) -> io::Result<()> {
    const MAX_RETRIES: usize = 5;
    const BACKOFF: Duration = Duration::from_millis(25);
    let mut attempt = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied && attempt < MAX_RETRIES => {
                attempt += 1;
                thread::sleep(BACKOFF);
            }
            Err(err) => return Err(err),
        }
    }
}

/// Strips Windows extended-length verbatim path prefixes (`\\?\UNC\` → `\\`,
/// `\\?\` → `""`) returned by `fs::canonicalize` for local-import `file://` URLs (AI-3).
pub fn strip_windows_verbatim_prefix(s: &str) -> String {
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        s.to_owned()
    }
}

/// Persistent record of an installed direct-download model in `models/installed.toml`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct InstalledModelRecord {
    pub id: String,
    pub pinned_rev: String,
    pub url: String,
    pub sha256: String,
    pub license: String,
    pub size_bytes: u64,
}

/// Lockfile stored atomically at `<models_dir>/installed.toml`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct InstalledModelsLockfile {
    #[serde(default)]
    pub models: Vec<InstalledModelRecord>,
}

impl InstalledModelsLockfile {
    /// Loads `<models_dir>/installed.toml`. Returns an empty lockfile if it does not exist yet.
    pub fn load(models_dir: &Path) -> Result<Self, PipelineError> {
        let path = models_dir.join(LOCKFILE_NAME);
        match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => {
                return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "failed to stat {}: {err}",
                    path.display()
                ))));
            }
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                        "refusing to read symlinked lockfile: {}",
                        path.display()
                    ))));
                }
            }
        }
        let raw = fs::read_to_string(&path).map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed to read {}: {err}",
                path.display()
            )))
        })?;
        toml::from_str(&raw).map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!("corrupt {}: {err}", path.display())))
        })
    }

    /// Persists `<models_dir>/installed.toml` atomically (`tmp` + `sync_all` + `rename`).
    pub fn save_atomic(&self, models_dir: &Path) -> Result<(), PipelineError> {
        ensure_safe_dir(models_dir)?;
        let lockfile_path = models_dir.join(LOCKFILE_NAME);
        reject_if_symlink(&lockfile_path)?;

        let tmp_path = models_dir.join(format!("{LOCKFILE_NAME}.tmp"));
        reject_if_symlink(&tmp_path)?;

        let encoded = toml::to_string_pretty(self).map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed to serialize installed.toml: {err}"
            )))
        })?;

        let mut tmp_file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|err| {
                PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "failed to create {}: {err}",
                    tmp_path.display()
                )))
            })?;
        if let Err(err) = tmp_file
            .write_all(encoded.as_bytes())
            .and_then(|()| tmp_file.sync_all())
        {
            drop(tmp_file);
            let _ = fs::remove_file(&tmp_path);
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed to write {}: {err}",
                tmp_path.display()
            ))));
        }
        drop(tmp_file);

        retry_transient_rename(&tmp_path, &lockfile_path).map_err(|err| {
            let _ = fs::remove_file(&tmp_path);
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed to replace {}: {err}",
                lockfile_path.display()
            )))
        })
    }

    /// Inserts or replaces an entry matched by `record.id`.
    pub fn upsert(&mut self, record: InstalledModelRecord) {
        if let Some(existing) = self.models.iter_mut().find(|m| m.id == record.id) {
            *existing = record;
        } else {
            self.models.push(record);
        }
    }

    /// Removes an entry matched by `id`.
    pub fn remove(&mut self, id: &str) -> Option<InstalledModelRecord> {
        let pos = self.models.iter().position(|m| m.id == id)?;
        Some(self.models.remove(pos))
    }

    /// Looks up an installed model record by `id`.
    pub fn get(&self, id: &str) -> Option<&InstalledModelRecord> {
        self.models.iter().find(|m| m.id == id)
    }
}

/// Validated metadata for a locally imported `.onnx` file (RVM or custom model).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportedModel {
    pub canonical_path: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
}

/// Events emitted by background [`ModelManager`] downloads.
#[derive(Clone, Debug, PartialEq)]
pub enum DownloadEvent {
    Progress {
        id: String,
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    Log {
        id: String,
        line: String,
    },
    Converting {
        id: String,
        fraction: f32,
        stage: String,
    },
    Completed {
        id: String,
        path: PathBuf,
        sha256: String,
        size_bytes: u64,
    },
    Cancelled {
        id: String,
    },
    Failed {
        id: String,
        error: String,
    },
}

/// Parses `[STEP 1/4]`..`[STEP 4/4]` progress markers emitted by `scripts/simplify-onnx-model.py`.
pub fn parse_onnxsim_step(line: &str) -> Option<(f32, String)> {
    let trimmed = line.trim();
    let (fraction, default_stage, rest) = if let Some(r) = trimmed.strip_prefix("[STEP 1/4]") {
        (0.15, "Checking Python environment...", r)
    } else if let Some(r) = trimmed.strip_prefix("[STEP 2/4]") {
        (0.35, "Preparing onnxsim virtual environment...", r)
    } else if let Some(r) = trimmed.strip_prefix("[STEP 3/4]") {
        (
            0.65,
            "Simplifying ONNX graph and folding static Pad nodes...",
            r,
        )
    } else {
        let r = trimmed.strip_prefix("[STEP 4/4]")?;
        (0.90, "Writing and verifying simplified ONNX model...", r)
    };
    let stage = rest.trim();
    let stage_text = if stage.is_empty() {
        default_stage.to_owned()
    } else {
        stage.to_owned()
    };
    Some((fraction, stage_text))
}

/// Outcome of a synchronous download attempt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DownloadOutcome {
    Completed {
        record: InstalledModelRecord,
        path: PathBuf,
    },
    Cancelled,
}

/// Background HTTPS Model Manager owning staging, verification, lockfile updates, and uninstall.
pub struct ModelManager {
    models_dir: PathBuf,
    allow_http_for_test: bool,
    run_onnxsim: bool,
    /// Finds the interpreter for the conversion scripts (spec §7.4), called on
    /// the worker thread when a job starts; `None` fails a conversion with an
    /// error that names the Dependencies Installer.
    python_resolver: PythonResolver,
    /// Optional hook invoked on spawned Python subprocess commands (e.g. `CREATE_NO_WINDOW`, IO-6).
    command_configurator: Option<CommandConfigurator>,
    active_cancels: HashMap<String, Arc<AtomicBool>>,
    event_tx: mpsc::Sender<DownloadEvent>,
    event_rx: mpsc::Receiver<DownloadEvent>,
    workers: Vec<JoinHandle<()>>,
}

impl ModelManager {
    /// Creates a production [`ModelManager`] enforcing HTTPS port 443 and the host allowlist.
    pub fn new(models_dir: PathBuf) -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        Self {
            models_dir,
            allow_http_for_test: false,
            run_onnxsim: true,
            python_resolver: Arc::new(|| None),
            command_configurator: None,
            active_cancels: HashMap::new(),
            event_tx,
            event_rx,
            workers: Vec::new(),
        }
    }

    /// Creates a test [`ModelManager`] that additionally permits plain HTTP on loopback hosts only
    /// and disables invoking Python `onnxsim` during offline tests.
    pub fn new_for_test(models_dir: PathBuf) -> Self {
        let mut mgr = Self::new(models_dir);
        mgr.allow_http_for_test = true;
        mgr.run_onnxsim = false;
        mgr
    }

    /// Sets how the conversion scripts' Python interpreter is found
    /// (`greencam_io::python3_path` in the app; spec §7.4). The resolver runs
    /// on the worker thread each time a download or import starts, so an
    /// interpreter installed while the app runs is found without a restart.
    #[must_use]
    pub fn with_python_resolver(mut self, resolver: PythonResolver) -> Self {
        self.python_resolver = resolver;
        self
    }

    /// Fixed interpreter override (tests and tools).
    #[must_use]
    pub fn with_python_exe(self, python: PathBuf) -> Self {
        self.with_python_resolver(Arc::new(move || Some(python.clone())))
    }

    /// Sets a hook invoked on spawned Python subprocess commands (IO-6).
    #[must_use]
    pub fn with_command_configurator(mut self, f: CommandConfigurator) -> Self {
        self.command_configurator = Some(f);
        self
    }

    /// The interpreter a job started now would use.
    pub fn resolve_python_exe(&self) -> Option<PathBuf> {
        (self.python_resolver)()
    }

    /// Resolves the OS user-data directory for GreenCam models (`<data_local_dir>/models`).
    pub fn default_models_dir() -> Result<PathBuf, PipelineError> {
        let dirs = ProjectDirs::from(APP_DIRS_ID.0, APP_DIRS_ID.1, APP_DIRS_ID.2).ok_or(
            PipelineError::ModelLoadFailed(Cow::Borrowed(
                "could not determine OS application data directory for models",
            )),
        )?;
        Ok(dirs.data_local_dir().join("models"))
    }

    /// Returns the managed models directory.
    pub fn models_dir(&self) -> &Path {
        &self.models_dir
    }

    /// Returns the installed model lockfile snapshot.
    pub fn lockfile(&self) -> Result<InstalledModelsLockfile, PipelineError> {
        InstalledModelsLockfile::load(&self.models_dir)
    }

    /// Starts downloading `entry` on a background thread and returns its cancellation flag.
    pub fn start_download(
        &mut self,
        entry: CatalogModelEntry,
    ) -> Result<Arc<AtomicBool>, PipelineError> {
        validate_model_id(entry.id)?;
        validate_download_url(entry.url, self.allow_http_for_test)?;
        ensure_safe_dir(&self.models_dir)?;

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let models_dir = self.models_dir.clone();
        let allow_http_for_test = self.allow_http_for_test;
        let run_onnxsim = self.run_onnxsim;
        let resolver = Arc::clone(&self.python_resolver);
        let command_configurator = self.command_configurator.clone();
        let tx = self.event_tx.clone();
        let id_str = entry.id.to_owned();

        self.active_cancels
            .insert(id_str.clone(), Arc::clone(&cancel));

        let handle = thread::Builder::new()
            .name(format!("gc-dl-{id_str}"))
            .spawn(move || {
                let mut progress_cb = |downloaded_bytes: u64, total_bytes: u64| {
                    let _ = tx.send(DownloadEvent::Progress {
                        id: id_str.clone(),
                        downloaded_bytes,
                        total_bytes,
                    });
                };
                emit_log(
                    &tx,
                    &id_str,
                    format!("Downloading {} from {}", entry.display_name, entry.url),
                );
                let outcome = download_worker(
                    &models_dir,
                    &entry,
                    &cancel_worker,
                    allow_http_for_test,
                    run_onnxsim,
                    &*resolver,
                    command_configurator.as_deref(),
                    &tx,
                    &mut progress_cb,
                );
                match outcome {
                    Ok(DownloadOutcome::Completed { record, path }) => {
                        emit_log(
                            &tx,
                            &id_str,
                            format!(
                                "Installed {} ({} bytes, sha256 {})",
                                path.display(),
                                record.size_bytes,
                                record.sha256
                            ),
                        );
                        let _ = tx.send(DownloadEvent::Completed {
                            id: record.id,
                            path,
                            sha256: record.sha256,
                            size_bytes: record.size_bytes,
                        });
                    }
                    Ok(DownloadOutcome::Cancelled) => {
                        emit_log(&tx, &id_str, "Cancelled.".to_owned());
                        let _ = tx.send(DownloadEvent::Cancelled { id: id_str });
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        emit_log(&tx, &id_str, format!("Error: {msg}"));
                        let _ = tx.send(DownloadEvent::Failed {
                            id: id_str,
                            error: msg,
                        });
                    }
                }
            })
            .map_err(|err| {
                self.active_cancels.remove(entry.id);
                PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "failed to spawn model download thread: {err}"
                )))
            })?;

        self.workers.push(handle);
        Ok(cancel)
    }

    /// Starts importing and locally optimizing (`onnxsim`) a user-selected `.onnx` file
    /// on a background thread (`matting.rvm.v1` or `custom`).
    ///
    /// Emits [`DownloadEvent::Log`], [`DownloadEvent::Converting`], and finally
    /// [`DownloadEvent::Completed`] / [`DownloadEvent::Cancelled`] / [`DownloadEvent::Failed`].
    pub fn start_import_and_convert(
        &mut self,
        id: &str,
        source_path: PathBuf,
        input_side: u32,
        export_fp16: bool,
    ) -> Result<Arc<AtomicBool>, PipelineError> {
        validate_model_id(id)?;
        ensure_safe_dir(&self.models_dir)?;

        let is_rvm = id == crate::catalog::RVM_GUIDED_DESCRIPTOR.id;
        let validated = if is_rvm {
            validate_and_hash_onnx_import(&source_path, "RVM", false)?
        } else {
            validate_and_hash_onnx_import(&source_path, "custom model", true)?
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let models_dir = self.models_dir.clone();
        let run_onnxsim = self.run_onnxsim;
        let resolver = Arc::clone(&self.python_resolver);
        let command_configurator = self.command_configurator.clone();
        let tx = self.event_tx.clone();
        let id_str = id.to_owned();
        let license = if is_rvm { "GPL-3.0" } else { "Custom" };
        let side = if is_rvm {
            if input_side >= 512 {
                512
            } else {
                256
            }
        } else {
            input_side
        };

        self.active_cancels
            .insert(id_str.clone(), Arc::clone(&cancel));

        let handle = thread::Builder::new()
            .name(format!("gc-imp-{id_str}"))
            .spawn(move || {
                emit_log(
                    &tx,
                    &id_str,
                    format!(
                        "Importing {} ({} bytes, sha256 {})",
                        validated.canonical_path.display(),
                        validated.size_bytes,
                        validated.sha256
                    ),
                );
                let outcome = import_and_convert_worker(
                    &models_dir,
                    &id_str,
                    license,
                    is_rvm,
                    side,
                    export_fp16,
                    &validated,
                    &cancel_worker,
                    run_onnxsim,
                    &*resolver,
                    command_configurator.as_deref(),
                    &tx,
                );
                match outcome {
                    Ok(DownloadOutcome::Completed { record, path }) => {
                        emit_log(
                            &tx,
                            &id_str,
                            format!(
                                "Installed {} ({} bytes, sha256 {})",
                                path.display(),
                                record.size_bytes,
                                record.sha256
                            ),
                        );
                        let _ = tx.send(DownloadEvent::Completed {
                            id: record.id,
                            path,
                            sha256: record.sha256,
                            size_bytes: record.size_bytes,
                        });
                    }
                    Ok(DownloadOutcome::Cancelled) => {
                        emit_log(&tx, &id_str, "Cancelled.".to_owned());
                        let _ = tx.send(DownloadEvent::Cancelled { id: id_str });
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        emit_log(&tx, &id_str, format!("Error: {msg}"));
                        let _ = tx.send(DownloadEvent::Failed {
                            id: id_str,
                            error: msg,
                        });
                    }
                }
            })
            .map_err(|err| {
                self.active_cancels.remove(id);
                PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "failed to spawn model import thread: {err}"
                )))
            })?;

        self.workers.push(handle);
        Ok(cancel)
    }

    /// Signals cancellation for an in-flight download identified by `id`.
    pub fn cancel_download(&self, id: &str) -> bool {
        if let Some(flag) = self.active_cancels.get(id) {
            flag.store(true, Ordering::Release);
            true
        } else {
            false
        }
    }

    /// Drains all queued [`DownloadEvent`]s without blocking.
    pub fn drain_events(&self) -> Vec<DownloadEvent> {
        let mut events = Vec::new();
        while let Ok(evt) = self.event_rx.try_recv() {
            events.push(evt);
        }
        events
    }

    /// Joins all spawned download worker threads.
    pub fn wait_for_idle(&mut self) {
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
        self.active_cancels.clear();
    }

    /// Uninstalls a model after invoking `drain_session` to release any active `ort::Session`.
    ///
    /// If `drain_session` returns an error, the model file and `installed.toml` are left untouched.
    pub fn uninstall_model(
        &mut self,
        id: &str,
        drain_session: impl FnOnce(&str) -> Result<(), PipelineError>,
    ) -> Result<(), PipelineError> {
        validate_model_id(id)?;
        ensure_safe_dir(&self.models_dir)?;

        let final_path = self.models_dir.join(format!("{id}.onnx"));
        reject_if_symlink(&final_path)?;

        let staging_path = self
            .models_dir
            .join(STAGING_DIR_NAME)
            .join(format!("{id}.part"));
        reject_if_symlink(&staging_path)?;

        self.cancel_download(id);
        drain_session(id)?;

        match fs::remove_file(&final_path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "failed to delete {}: {err}",
                    final_path.display()
                ))));
            }
        }
        let _ = fs::remove_file(&staging_path);
        let sim_staging_path = self
            .models_dir
            .join(STAGING_DIR_NAME)
            .join(format!("{id}.sim.onnx"));
        let _ = fs::remove_file(&sim_staging_path);
        for side in [256u32, 512u32] {
            let preset_path = rvm_preset_model_path(&self.models_dir, id, side);
            if reject_if_symlink(&preset_path).is_ok() {
                let _ = fs::remove_file(&preset_path);
            }
            let preset_staging = self
                .models_dir
                .join(STAGING_DIR_NAME)
                .join(format!("{id}.m{side}.sim.onnx"));
            let _ = fs::remove_file(&preset_staging);
        }
        cleanup_migraphx_cache_for_model(id);

        let mut lockfile = InstalledModelsLockfile::load(&self.models_dir)?;
        if lockfile.remove(id).is_some() {
            lockfile.save_atomic(&self.models_dir)?;
        }
        self.active_cancels.remove(id);
        Ok(())
    }
}

impl Drop for ModelManager {
    fn drop(&mut self) {
        for flag in self.active_cancels.values() {
            flag.store(true, Ordering::Release);
        }
        self.wait_for_idle();
    }
}

/// Returns the preset-specific converted RVM model path (`<models_dir>/<model_id>.m<side>.onnx`).
pub fn rvm_preset_model_path(models_dir: &Path, model_id: &str, side_px: u32) -> PathBuf {
    let bucket = if side_px >= 512 { 512 } else { 256 };
    models_dir.join(format!("{model_id}.m{bucket}.onnx"))
}

/// Validates and hashes a manually imported RVM `.onnx` file.
///
/// Rejects `.pth`, `.pt`, `.ckpt`, and any non-`.onnx` extension with a user-facing message.
pub fn import_rvm_onnx(path: &Path) -> Result<ImportedModel, PipelineError> {
    validate_and_hash_onnx_import(path, "RVM", false)
}

/// Validates and hashes a manually imported custom model (`.onnx`, or a verified BEN3
/// `.pth`/`.safetensors` checkpoint for automatic ONNX export).
///
/// Rejects incompatible ONNX quantizations/I/O types and non-BEN3 PyTorch checkpoints before
/// any venv download or conversion begins.
pub fn import_custom_onnx(path: &Path) -> Result<ImportedModel, PipelineError> {
    validate_and_hash_onnx_import(path, "custom model", true)
}

fn path_ext_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

fn is_checkpoint_ext(ext: Option<&str>) -> bool {
    matches!(ext, Some("pth" | "safetensors"))
}

fn slice_contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Fast header-only check (< 1 ms) verifying a `.pth` or `.safetensors` file contains
/// `PramaLLC/BEN3` (`DINOv3` + multi-mask DPT head) tensor keys before creating any export venv.
pub fn is_ben3_checkpoint(path: &Path) -> bool {
    checkpoint_has_markers(
        path,
        &[b"seg_head.mask_head.mask_heads", b"register_tokens"],
    )
}

fn checkpoint_has_markers(path: &Path, markers: &[&[u8]]) -> bool {
    let ext = path_ext_lower(path);
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let len = meta.len();
    if len == 0 {
        return false;
    }

    match ext.as_deref() {
        Some("safetensors") => {
            if len < 8 {
                return false;
            }
            let mut hdr_len_bytes = [0u8; 8];
            if file.read_exact(&mut hdr_len_bytes).is_err() {
                return false;
            }
            let hdr_len = u64::from_le_bytes(hdr_len_bytes);
            if hdr_len == 0 || hdr_len > 4 * 1024 * 1024 || hdr_len > len - 8 {
                return false;
            }
            let mut hdr = vec![0u8; hdr_len as usize];
            if file.read_exact(&mut hdr).is_err() {
                return false;
            }
            markers.iter().all(|m| slice_contains_bytes(&hdr, m))
        }
        Some("pth") => {
            use std::io::{Seek, SeekFrom};
            const SCAN_WINDOW: usize = 1024 * 1024;
            let head_len = (len as usize).min(SCAN_WINDOW);
            let mut buf = vec![0u8; head_len];
            if file.read_exact(&mut buf).is_err() {
                return false;
            }
            let mut found: Vec<bool> = markers
                .iter()
                .map(|m| slice_contains_bytes(&buf, m))
                .collect();
            if found.iter().all(|&v| v) {
                return true;
            }
            if len > SCAN_WINDOW as u64 {
                let tail_start = len - SCAN_WINDOW as u64;
                if file.seek(SeekFrom::Start(tail_start)).is_ok() {
                    buf.resize(SCAN_WINDOW, 0);
                    if file.read_exact(&mut buf).is_ok() {
                        for (slot, m) in found.iter_mut().zip(markers.iter()) {
                            *slot |= slice_contains_bytes(&buf, m);
                        }
                    }
                }
            }
            found.iter().all(|&v| v)
        }
        _ => false,
    }
}

fn validate_and_hash_onnx_import(
    path: &Path,
    label: &str,
    allow_ben3_checkpoint: bool,
) -> Result<ImportedModel, PipelineError> {
    let ext = path_ext_lower(path);
    match ext.as_deref() {
        Some("onnx") => {}
        Some("pth" | "safetensors") if allow_ben3_checkpoint => {}
        Some("pth") => {
            return Err(PipelineError::ModelLoadFailed(Cow::Borrowed(
                "PyTorch .pth checkpoints are not supported — import an .onnx export instead.",
            )));
        }
        Some(other @ ("pt" | "ckpt" | "safetensors")) => {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "Model checkpoint '.{other}' is not supported — download and import a compatible FP32 or FP16 .onnx file instead."
            ))));
        }
        Some(other) => {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "unsupported {label} file extension '.{other}' — select an .onnx file."
            ))));
        }
        None => {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "{label} path must have an .onnx extension: {}",
                path.display()
            ))));
        }
    }

    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "refusing {label} path containing '..' traversal: {}",
            path.display()
        ))));
    }

    let symlink_meta = fs::symlink_metadata(path).map_err(|err| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "cannot access {label} file {}: {err}",
            path.display()
        )))
    })?;
    if symlink_meta.file_type().is_symlink() {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "refusing symlinked {label} file: {}",
            path.display()
        ))));
    }

    let canonical_path = fs::canonicalize(path).map_err(|err| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "cannot resolve {label} path {}: {err}",
            path.display()
        )))
    })?;
    let meta = fs::metadata(&canonical_path).map_err(|err| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "cannot inspect {label} file {}: {err}",
            canonical_path.display()
        )))
    })?;
    if !meta.is_file() {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "{label} path is not a regular file: {}",
            canonical_path.display()
        ))));
    }
    let size_bytes = meta.len();
    if size_bytes == 0 {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "{label} file is empty: {}",
            canonical_path.display()
        ))));
    }
    if size_bytes > MAX_MODEL_DOWNLOAD_BYTES {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "{label} file exceeds {} MiB limit ({size_bytes} bytes)",
            MAX_MODEL_DOWNLOAD_BYTES / (1024 * 1024)
        ))));
    }

    if is_checkpoint_ext(ext.as_deref()) {
        if !is_ben3_checkpoint(&canonical_path) {
            let ext_str = ext.as_deref().unwrap_or("checkpoint");
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "Unsupported .{ext_str} checkpoint — only BEN3 checkpoints (.pth or .safetensors) can be auto-converted. Download and import a compatible FP32 or FP16 .onnx file instead."
            ))));
        }
    } else {
        validate_onnx_header_compat(&canonical_path, label)?;
    }

    let (sha256, size_bytes) = hash_regular_file(&canonical_path, label)?;

    Ok(ImportedModel {
        canonical_path,
        sha256,
        size_bytes,
    })
}

fn validate_onnx_header_compat(path: &Path, label: &str) -> Result<(), PipelineError> {
    let Some(info) = crate::ep::inspect_onnx_header(path) else {
        return Ok(());
    };
    match info.precision {
        crate::ep::OnnxPrecision::Fp32 | crate::ep::OnnxPrecision::Fp16 => {}
        other => {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "Unsupported {label} quantization ({}) — download and import an FP32 or FP16 .onnx file instead.",
                other.as_str().to_uppercase()
            ))));
        }
    }

    let is_rvm = label == "RVM" || info.is_rvm_graph;
    if is_rvm {
        for (dir, elem_type) in [
            ("input", info.primary_input_elem_type),
            ("output", info.primary_output_elem_type),
        ] {
            if let Some(dt) = elem_type {
                if dt != 1 && dt != 10 {
                    return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                        "Unsupported RVM {dir} tensor type ({}) — download and import an FP32 or FP16 .onnx file instead.",
                        crate::ep::onnx_elem_type_label(dt)
                    ))));
                }
            }
        }
    } else {
        for (dir, elem_type) in [
            ("input", info.primary_input_elem_type),
            ("output", info.primary_output_elem_type),
        ] {
            if let Some(dt) = elem_type {
                if dt != 1 {
                    return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                        "Unsupported {label} {dir} tensor type ({}) — GreenCam requires FP32 input/output tensors. Download and import an FP32 or FP16-weights (FP32 I/O) .onnx file instead.",
                        crate::ep::onnx_elem_type_label(dt)
                    ))));
                }
            }
        }
    }

    Ok(())
}

fn hash_regular_file(path: &Path, label: &str) -> Result<(String, u64), PipelineError> {
    let mut file = File::open(path).map_err(|err| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "cannot open {label} file {}: {err}",
            path.display()
        )))
    })?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut hashed_bytes = 0u64;
    loop {
        let read = file.read(&mut buf).map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed reading {label} file {}: {err}",
                path.display()
            )))
        })?;
        if read == 0 {
            break;
        }
        hashed_bytes = hashed_bytes.saturating_add(read as u64);
        if hashed_bytes > MAX_MODEL_DOWNLOAD_BYTES {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "{label} file exceeded {} MiB limit while reading",
                MAX_MODEL_DOWNLOAD_BYTES / (1024 * 1024)
            ))));
        }
        hasher.update(&buf[..read]);
    }

    Ok((hex_lower(&hasher.finalize()), hashed_bytes))
}

fn emit_log(tx: &mpsc::Sender<DownloadEvent>, id: &str, line: String) {
    let _ = tx.send(DownloadEvent::Log {
        id: id.to_owned(),
        line,
    });
}

fn cleanup_migraphx_cache_for_model(id: &str) {
    let Some(cache_dir) = crate::ep::default_migraphx_cache_dir() else {
        return;
    };
    let Ok(entries) = fs::read_dir(&cache_dir) else {
        return;
    };
    let prefixes = [
        format!("{id}.dev"),
        format!("{id}.m256.dev"),
        format!("{id}.m512.dev"),
    ];
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if (name_str.ends_with(".mxr") || name_str.ends_with(".mxr.tmp"))
            && prefixes.iter().any(|p| name_str.starts_with(p))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn precompile_model_cache_step(
    model_path: &Path,
    id: &str,
    fraction: f32,
    stage_prefix: Option<&str>,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<DownloadEvent>,
) {
    if cancel.load(Ordering::Acquire) {
        emit_log(tx, id, "Skipped GPU cache compile (cancelled).".to_owned());
        return;
    }
    let prefix = stage_prefix.unwrap_or("");
    let _ = tx.send(DownloadEvent::Converting {
        id: id.to_owned(),
        fraction,
        stage: format!("{prefix}Compiling GPU cache…"),
    });
    emit_log(
        tx,
        id,
        format!("{prefix}Compiling GPU cache for {}…", model_path.display()),
    );
    let t0 = std::time::Instant::now();
    // Run precompilation in a subprocess when invoked from the desktop binary so a native
    // C++ SIGABRT inside MIGraphX cannot crash the UI process.
    let exe_opt = std::env::current_exe().ok().filter(|p| {
        p.file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s == "greencam")
    });
    let outcome: Result<bool, PipelineError> = if let Some(exe) = exe_opt {
        let mut log_line = |line: &str| emit_log(tx, id, format!("{prefix}{line}"));
        crate::ep::run_precompile_subprocess(&exe, model_path, id, &mut log_line).map(|()| true)
    } else {
        let cfg = crate::ep::EpChainConfig::for_model_path(id, model_path);
        crate::ep::precompile_model(model_path, &cfg)
    };
    match outcome {
        Ok(true) => {
            emit_log(
                tx,
                id,
                format!(
                    "{prefix}Compiled GPU cache in {:.1} s.",
                    t0.elapsed().as_secs_f64()
                ),
            );
        }
        Ok(false) => {
            emit_log(
                tx,
                id,
                format!("{prefix}Skipped GPU cache compile (no compilable GPU EP detected)."),
            );
        }
        Err(err) => {
            emit_log(
                tx,
                id,
                format!("{prefix}Warning: GPU cache compile failed ({err})."),
            );
        }
    }
}

/// Synchronously downloads, verifies, and atomically installs a catalog model entry.
pub fn download_model_sync(
    models_dir: &Path,
    entry: &CatalogModelEntry,
    cancel: &AtomicBool,
    allow_http_for_test: bool,
    on_progress: &mut impl FnMut(u64, u64),
) -> Result<DownloadOutcome, PipelineError> {
    let (staging_path, final_path) = validate_and_prepare_paths(models_dir, entry)?;
    let (sha256, size_bytes) = match download_to_staging(
        entry,
        &staging_path,
        cancel,
        allow_http_for_test,
        on_progress,
    )? {
        StreamResult::Completed { sha256, size_bytes } => (sha256, size_bytes),
        StreamResult::Cancelled => {
            let _ = fs::remove_file(&staging_path);
            return Ok(DownloadOutcome::Cancelled);
        }
    };
    finalize_install(
        models_dir,
        entry,
        &staging_path,
        &final_path,
        sha256,
        size_bytes,
    )
}

#[allow(clippy::too_many_arguments)]
fn download_worker(
    models_dir: &Path,
    entry: &CatalogModelEntry,
    cancel: &AtomicBool,
    allow_http_for_test: bool,
    run_onnxsim: bool,
    resolve_python: &(dyn Fn() -> Option<PathBuf> + Send + Sync),
    command_configurator: Option<&(dyn Fn(&mut Command) + Send + Sync)>,
    tx: &mpsc::Sender<DownloadEvent>,
    on_progress: &mut impl FnMut(u64, u64),
) -> Result<DownloadOutcome, PipelineError> {
    let python = if run_onnxsim && entry.requires_onnxsim {
        resolve_python()
    } else {
        None
    };
    let python = python.as_deref();
    let (staging_path, final_path) = validate_and_prepare_paths(models_dir, entry)?;
    let (sha256, size_bytes) = match download_to_staging(
        entry,
        &staging_path,
        cancel,
        allow_http_for_test,
        on_progress,
    )? {
        StreamResult::Completed { sha256, size_bytes } => (sha256, size_bytes),
        StreamResult::Cancelled => {
            let _ = fs::remove_file(&staging_path);
            return Ok(DownloadOutcome::Cancelled);
        }
    };

    emit_log(
        tx,
        entry.id,
        format!("Verified SHA-256 ({size_bytes} bytes): {sha256}"),
    );

    if entry.requires_onnxsim && run_onnxsim {
        let sim_path = models_dir
            .join(STAGING_DIR_NAME)
            .join(format!("{}.sim.onnx", entry.id));
        if let Err(err) = reject_if_symlink(&sim_path) {
            let _ = fs::remove_file(&staging_path);
            return Err(err);
        }

        let script_path = match locate_simplify_script() {
            Ok(path) => path,
            Err(err) => {
                let _ = fs::remove_file(&staging_path);
                return Err(err);
            }
        };

        let _ = tx.send(DownloadEvent::Converting {
            id: entry.id.to_owned(),
            fraction: 0.05,
            stage: "Starting onnxsim optimization…".to_owned(),
        });

        let outcome = run_onnxsim_process(
            python,
            &script_path,
            &staging_path,
            &sim_path,
            entry,
            (0.05, 0.75),
            command_configurator,
            cancel,
            tx,
        );
        match outcome {
            Ok(true) => {}
            Ok(false) => {
                let _ = fs::remove_file(&staging_path);
                let _ = fs::remove_file(&sim_path);
                return Ok(DownloadOutcome::Cancelled);
            }
            Err(err) => {
                let _ = fs::remove_file(&staging_path);
                let _ = fs::remove_file(&sim_path);
                return Err(err);
            }
        }

        let (sim_sha256, sim_size_bytes) = match hash_regular_file(&sim_path, "simplified model") {
            Ok(res) => res,
            Err(err) => {
                let _ = fs::remove_file(&staging_path);
                let _ = fs::remove_file(&sim_path);
                return Err(err);
            }
        };

        let installed = finalize_install(
            models_dir,
            entry,
            &sim_path,
            &final_path,
            sim_sha256,
            sim_size_bytes,
        );
        let _ = fs::remove_file(&staging_path);
        if installed.is_ok() {
            precompile_model_cache_step(&final_path, entry.id, 0.78, None, cancel, tx);
        }
        installed
    } else {
        let installed = finalize_install(
            models_dir,
            entry,
            &staging_path,
            &final_path,
            sha256,
            size_bytes,
        );
        if installed.is_ok() && run_onnxsim {
            precompile_model_cache_step(&final_path, entry.id, 0.78, None, cancel, tx);
        }
        installed
    }
}

fn validate_and_prepare_paths(
    models_dir: &Path,
    entry: &CatalogModelEntry,
) -> Result<(PathBuf, PathBuf), PipelineError> {
    validate_model_id(entry.id)?;
    if !is_valid_sha256_hex(entry.expected_sha256) {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "catalog entry '{}' has an invalid expected_sha256 digest",
            entry.id
        ))));
    }
    if entry.expected_size_bytes == 0 || entry.expected_size_bytes > MAX_MODEL_DOWNLOAD_BYTES {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "catalog entry '{}' expected_size_bytes ({}) exceeds valid bounds (1..={MAX_MODEL_DOWNLOAD_BYTES})",
            entry.id, entry.expected_size_bytes
        ))));
    }

    ensure_safe_dir(models_dir)?;
    let staging_dir = models_dir.join(STAGING_DIR_NAME);
    ensure_safe_dir(&staging_dir)?;

    let canonical_models_dir = fs::canonicalize(models_dir).map_err(|err| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "cannot canonicalize models dir {}: {err}",
            models_dir.display()
        )))
    })?;
    let canonical_staging_dir = fs::canonicalize(&staging_dir).map_err(|err| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "cannot canonicalize staging dir {}: {err}",
            staging_dir.display()
        )))
    })?;
    if !canonical_staging_dir.starts_with(&canonical_models_dir) {
        return Err(PipelineError::ModelLoadFailed(Cow::Borrowed(
            "staging directory escapes models directory",
        )));
    }

    let staging_path = staging_dir.join(format!("{}.part", entry.id));
    let final_path = models_dir.join(format!("{}.onnx", entry.id));
    reject_if_symlink(&staging_path)?;
    reject_if_symlink(&final_path)?;

    Ok((staging_path, final_path))
}

fn download_to_staging(
    entry: &CatalogModelEntry,
    staging_path: &Path,
    cancel: &AtomicBool,
    allow_http_for_test: bool,
    on_progress: &mut impl FnMut(u64, u64),
) -> Result<StreamResult, PipelineError> {
    let agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(READ_TIMEOUT))
        .build()
        .new_agent();

    let mut current_url = entry.url.to_owned();
    let mut response = {
        let mut hop = 0usize;
        loop {
            if cancel.load(Ordering::Acquire) {
                return Ok(StreamResult::Cancelled);
            }
            let validated = validate_download_url(&current_url, allow_http_for_test)?;
            let resp = agent.get(&validated.full_url).call().map_err(|err| {
                PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "download request failed for '{}': {err}",
                    entry.id
                )))
            })?;

            let status = resp.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if hop >= MAX_REDIRECT_HOPS {
                    return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                        "download exceeded maximum redirect limit ({MAX_REDIRECT_HOPS}) for '{}'",
                        entry.id
                    ))));
                }
                let location = resp
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| {
                        PipelineError::ModelLoadFailed(Cow::Owned(format!(
                            "redirect HTTP {status} missing valid Location header for '{}'",
                            entry.id
                        )))
                    })?;
                let next_url = resolve_redirect_url(&validated, location);
                validate_download_url(&next_url, allow_http_for_test)?;
                current_url = next_url;
                hop += 1;
                continue;
            }
            if status != 200 {
                return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "unexpected HTTP status {status} downloading '{}'",
                    entry.id
                ))));
            }
            break resp;
        }
    };

    if let Some(content_len) = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
    {
        if content_len > MAX_MODEL_DOWNLOAD_BYTES {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "download payload ({content_len} bytes) exceeds {} MiB limit",
                MAX_MODEL_DOWNLOAD_BYTES / (1024 * 1024)
            ))));
        }
        if content_len != entry.expected_size_bytes {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "download Content-Length ({content_len}) does not match expected size ({}) for '{}'",
                entry.expected_size_bytes, entry.id
            ))));
        }
    }

    match stream_and_verify(&mut response, staging_path, entry, cancel, on_progress) {
        Ok(res) => Ok(res),
        Err(err) => {
            let _ = fs::remove_file(staging_path);
            Err(err)
        }
    }
}

fn finalize_install(
    models_dir: &Path,
    entry: &CatalogModelEntry,
    source_path: &Path,
    final_path: &Path,
    sha256: String,
    size_bytes: u64,
) -> Result<DownloadOutcome, PipelineError> {
    reject_if_symlink(final_path)?;
    if let Err(err) = retry_transient_rename(source_path, final_path) {
        let _ = fs::remove_file(source_path);
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "failed to install model to {}: {err}",
            final_path.display()
        ))));
    }

    let record = InstalledModelRecord {
        id: entry.id.to_owned(),
        pinned_rev: entry.pinned_rev.to_owned(),
        url: entry.url.to_owned(),
        sha256,
        license: entry.license.to_owned(),
        size_bytes,
    };
    let mut lockfile = InstalledModelsLockfile::load(models_dir)?;
    lockfile.upsert(record.clone());
    lockfile.save_atomic(models_dir)?;

    Ok(DownloadOutcome::Completed {
        record,
        path: final_path.to_path_buf(),
    })
}

fn locate_script(env_var: &str, rel_path: &str) -> Result<PathBuf, PipelineError> {
    let env_path = std::env::var_os(env_var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    let candidates = script_candidates(env_path, rel_path, exe.as_deref());
    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }

    let checked: Vec<String> = candidates.iter().map(|p| p.display().to_string()).collect();
    Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
        "could not locate {rel_path} (checked: {})",
        checked.join(", ")
    ))))
}

/// Script lookup order: `env_path`, `<cwd>/<rel>`, `<exe_dir>/<rel>`
/// (portable archive layout), `<exe_dir>/../Resources/<rel>` (app bundle
/// `Contents/Resources`, spec §8.2), `<exe_dir>/../share/greencam/<rel>`
/// (Linux AppImage / FHS `usr/bin` -> `usr/share/greencam`), `<exe_dir>/../../<rel>`
/// (workspace `target/{debug,release}`). Plain paths on every OS.
fn script_candidates(
    env_path: Option<PathBuf>,
    rel_path: &str,
    exe: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::with_capacity(6);
    candidates.extend(env_path);
    candidates.push(PathBuf::from(rel_path));
    if let Some(exe_dir) = exe.and_then(Path::parent) {
        candidates.push(exe_dir.join(rel_path));
        candidates.push(exe_dir.join("../Resources").join(rel_path));
        candidates.push(exe_dir.join("../share/greencam").join(rel_path));
        candidates.push(exe_dir.join("../..").join(rel_path));
    }
    candidates
}

fn locate_simplify_script() -> Result<PathBuf, PipelineError> {
    locate_script("GREENCAM_SIMPLIFY_SCRIPT", "scripts/simplify-onnx-model.py")
}

fn locate_export_script() -> Result<PathBuf, PipelineError> {
    locate_script("GREENCAM_EXPORT_SCRIPT", "scripts/export-paddle-onnx.py")
}

/// Maps requested input side to the matching `export-paddle-onnx.py` BEN3 target (`384`, `512`, `1024`).
pub const fn ben3_export_model_name(input_side: u32) -> &'static str {
    if input_side >= 1024 {
        "ben3_1024"
    } else if input_side >= 512 {
        "ben3_512"
    } else {
        "ben3_384"
    }
}

/// Maps requested input side to the nearest supported static BEN3 square resolution.
pub const fn ben3_target_side(input_side: u32) -> u32 {
    if input_side >= 1024 {
        1024
    } else if input_side >= 512 {
        512
    } else {
        384
    }
}

#[allow(clippy::too_many_arguments)]
fn import_and_convert_worker(
    models_dir: &Path,
    id: &str,
    license: &str,
    is_rvm: bool,
    side: u32,
    export_fp16: bool,
    imported: &ImportedModel,
    cancel: &AtomicBool,
    run_onnxsim: bool,
    resolve_python: &(dyn Fn() -> Option<PathBuf> + Send + Sync),
    command_configurator: Option<&(dyn Fn(&mut Command) + Send + Sync)>,
    tx: &mpsc::Sender<DownloadEvent>,
) -> Result<DownloadOutcome, PipelineError> {
    let python = if run_onnxsim { resolve_python() } else { None };
    let python = python.as_deref();
    let staging_dir = models_dir.join(STAGING_DIR_NAME);
    ensure_safe_dir(&staging_dir)?;

    if is_rvm {
        let script_path = if run_onnxsim {
            Some(locate_simplify_script()?)
        } else {
            None
        };
        let presets: [(u32, (f32, f32), &str); 2] = [
            (256, (0.05, 0.40), "256×256: "),
            (512, (0.40, 0.75), "512×512: "),
        ];
        let mut installed_records: Vec<(u32, PathBuf, String, u64)> = Vec::new();
        for (preset_side, range, prefix) in presets {
            if cancel.load(Ordering::Acquire) {
                return Ok(DownloadOutcome::Cancelled);
            }
            let sim_path = staging_dir.join(format!("{id}.m{preset_side}.sim.onnx"));
            let final_path = rvm_preset_model_path(models_dir, id, preset_side);
            reject_if_symlink(&sim_path)?;
            reject_if_symlink(&final_path)?;

            if let Some(script) = script_path.as_deref() {
                let _ = tx.send(DownloadEvent::Converting {
                    id: id.to_owned(),
                    fraction: range.0,
                    stage: format!("{prefix}Starting onnxsim optimization…"),
                });
                let extra_args = vec!["--rvm-side".to_owned(), preset_side.to_string()];
                let outcome = run_onnxsim_script(
                    python,
                    script,
                    &imported.canonical_path,
                    &sim_path,
                    id,
                    &extra_args,
                    range,
                    Some(prefix),
                    command_configurator,
                    cancel,
                    tx,
                );
                match outcome {
                    Ok(true) => {
                        let (sha, size) = match hash_regular_file(&sim_path, "simplified model") {
                            Ok(res) => res,
                            Err(err) => {
                                let _ = fs::remove_file(&sim_path);
                                return Err(err);
                            }
                        };
                        if let Err(err) = retry_transient_rename(&sim_path, &final_path) {
                            let _ = fs::remove_file(&sim_path);
                            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                                "failed to install model to {}: {err}",
                                final_path.display()
                            ))));
                        }
                        installed_records.push((preset_side, final_path, sha, size));
                    }
                    Ok(false) => {
                        let _ = fs::remove_file(&sim_path);
                        return Ok(DownloadOutcome::Cancelled);
                    }
                    Err(err) => {
                        let _ = fs::remove_file(&sim_path);
                        if installed_records.is_empty() {
                            return Err(err);
                        }
                        emit_log(
                            tx,
                            id,
                            format!("Warning: skipped {preset_side}×{preset_side} variant ({err})"),
                        );
                    }
                }
            } else {
                fs::copy(&imported.canonical_path, &sim_path).map_err(|err| {
                    let _ = fs::remove_file(&sim_path);
                    PipelineError::ModelLoadFailed(Cow::Owned(format!(
                        "failed to stage imported model {}: {err}",
                        imported.canonical_path.display()
                    )))
                })?;
                if let Err(err) = retry_transient_rename(&sim_path, &final_path) {
                    let _ = fs::remove_file(&sim_path);
                    return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                        "failed to install model to {}: {err}",
                        final_path.display()
                    ))));
                }
                installed_records.push((
                    preset_side,
                    final_path,
                    imported.sha256.clone(),
                    imported.size_bytes,
                ));
            }
        }

        if run_onnxsim {
            let total = installed_records.len().max(1);
            for (idx, (preset_side, model_path, _, _)) in installed_records.iter().enumerate() {
                let frac = 0.75 + (idx as f32 / total as f32) * 0.23;
                let prefix = format!("{preset_side}×{preset_side}: ");
                precompile_model_cache_step(model_path, id, frac, Some(&prefix), cancel, tx);
            }
        }

        let target_side = if side >= 512 { 512 } else { 256 };
        let (_, chosen_path, chosen_sha, chosen_size) = installed_records
            .iter()
            .find(|(s, _, _, _)| *s == target_side)
            .or_else(|| installed_records.first())
            .cloned()
            .ok_or(PipelineError::ModelLoadFailed(Cow::Borrowed(
                "failed to build any static RVM variant",
            )))?;
        let record = InstalledModelRecord {
            id: id.to_owned(),
            pinned_rev: "local-import".to_owned(),
            url: format!(
                "file://{}",
                strip_windows_verbatim_prefix(&imported.canonical_path.to_string_lossy())
            ),
            sha256: chosen_sha,
            license: license.to_owned(),
            size_bytes: chosen_size,
        };
        let mut lockfile = InstalledModelsLockfile::load(models_dir)?;
        lockfile.upsert(record.clone());
        lockfile.save_atomic(models_dir)?;
        return Ok(DownloadOutcome::Completed {
            record,
            path: chosen_path,
        });
    }

    let sim_path = staging_dir.join(format!("{id}.sim.onnx"));
    let exported_path = staging_dir.join(format!("{id}.ckpt.exported.onnx"));
    let final_path = models_dir.join(format!("{id}.onnx"));
    reject_if_symlink(&sim_path)?;
    reject_if_symlink(&exported_path)?;
    reject_if_symlink(&final_path)?;

    let is_ckpt = is_checkpoint_ext(path_ext_lower(&imported.canonical_path).as_deref());
    let is_ben3_onnx = !is_ckpt
        && (crate::ep::inspect_onnx_header(&imported.canonical_path)
            .is_some_and(|info| info.is_ben3_graph)
            || imported
                .canonical_path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.to_ascii_lowercase().contains("ben3")));
    let (install_src, install_sha256, install_size) = if run_onnxsim {
        let (onnx_source, sim_range) = if is_ckpt {
            let export_script = locate_export_script()?;
            let export_model = ben3_export_model_name(side);
            let label = "BEN3 export";
            let precision = if export_fp16 { "fp16" } else { "fp32" };
            let _ = tx.send(DownloadEvent::Converting {
                id: id.to_owned(),
                fraction: 0.05,
                stage: format!("Exporting {export_model} ({precision}) checkpoint to ONNX…"),
            });
            let outcome = run_checkpoint_export_script(
                python,
                &export_script,
                export_model,
                label,
                precision,
                &imported.canonical_path,
                &exported_path,
                id,
                (0.05, 0.45),
                command_configurator,
                cancel,
                tx,
            );
            match outcome {
                Ok(true) => (exported_path.clone(), (0.45, 0.75)),
                Ok(false) => {
                    let _ = fs::remove_file(&exported_path);
                    return Ok(DownloadOutcome::Cancelled);
                }
                Err(err) => {
                    let _ = fs::remove_file(&exported_path);
                    return Err(err);
                }
            }
        } else {
            (imported.canonical_path.clone(), (0.05, 0.75))
        };

        let script_path = locate_simplify_script()?;
        let _ = tx.send(DownloadEvent::Converting {
            id: id.to_owned(),
            fraction: sim_range.0,
            stage: "Starting onnxsim optimization…".to_owned(),
        });

        let extra_args: Vec<String> = if is_ben3_onnx {
            vec!["--ben3-side".to_owned(), ben3_target_side(side).to_string()]
        } else {
            Vec::new()
        };
        let outcome = run_onnxsim_script(
            python,
            &script_path,
            &onnx_source,
            &sim_path,
            id,
            &extra_args,
            sim_range,
            None,
            command_configurator,
            cancel,
            tx,
        );
        if is_ckpt {
            let _ = fs::remove_file(&exported_path);
        }
        match outcome {
            Ok(true) => {}
            Ok(false) => {
                let _ = fs::remove_file(&sim_path);
                return Ok(DownloadOutcome::Cancelled);
            }
            Err(err) => {
                let _ = fs::remove_file(&sim_path);
                return Err(err);
            }
        }
        let (sha, size) = match hash_regular_file(&sim_path, "simplified model") {
            Ok(res) => res,
            Err(err) => {
                let _ = fs::remove_file(&sim_path);
                return Err(err);
            }
        };
        (sim_path, sha, size)
    } else {
        fs::copy(&imported.canonical_path, &sim_path).map_err(|err| {
            let _ = fs::remove_file(&sim_path);
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed to stage imported model {}: {err}",
                imported.canonical_path.display()
            )))
        })?;
        (sim_path, imported.sha256.clone(), imported.size_bytes)
    };

    if let Err(err) = retry_transient_rename(&install_src, &final_path) {
        let _ = fs::remove_file(&install_src);
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "failed to install model to {}: {err}",
            final_path.display()
        ))));
    }

    if run_onnxsim {
        precompile_model_cache_step(&final_path, id, 0.78, None, cancel, tx);
    }

    let record = InstalledModelRecord {
        id: id.to_owned(),
        pinned_rev: "local-import".to_owned(),
        url: format!(
            "file://{}",
            strip_windows_verbatim_prefix(&imported.canonical_path.to_string_lossy())
        ),
        sha256: install_sha256,
        license: license.to_owned(),
        size_bytes: install_size,
    };
    let mut lockfile = InstalledModelsLockfile::load(models_dir)?;
    lockfile.upsert(record.clone());
    lockfile.save_atomic(models_dir)?;

    Ok(DownloadOutcome::Completed {
        record,
        path: final_path,
    })
}

/// Optional hook applied to spawned Python subprocess commands (see
/// [`ModelManager::with_command_configurator`], IO-6).
pub type CommandConfigurator = Arc<dyn Fn(&mut Command) + Send + Sync>;

/// Finds the Python interpreter for a conversion job (see
/// [`ModelManager::with_python_resolver`]).
pub type PythonResolver = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

/// Error text when no interpreter was found (spec §7.4).
const NO_PYTHON_MSG: &str = "Python 3 was not found: run the Dependencies Installer (Install System Dependencies…) to install Python 3 and the ONNX tools, then retry";

/// A `Command` for the resolved interpreter, or the error that names the
/// Dependencies Installer when there is none.
fn python_command(python: Option<&Path>) -> Result<Command, PipelineError> {
    python
        .map(Command::new)
        .ok_or(PipelineError::ModelLoadFailed(Cow::Borrowed(NO_PYTHON_MSG)))
}

/// Runs `<python> <script>` and streams stdout/stderr lines into `tx`.
///
/// Returns `Ok(true)` on exit code 0, `Ok(false)` when cancelled, and `Err` on failure.
#[allow(clippy::too_many_arguments)]
fn run_onnxsim_process(
    python: Option<&Path>,
    script_path: &Path,
    input_path: &Path,
    output_path: &Path,
    entry: &CatalogModelEntry,
    progress_range: (f32, f32),
    command_configurator: Option<&(dyn Fn(&mut Command) + Send + Sync)>,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<DownloadEvent>,
) -> Result<bool, PipelineError> {
    let extra_args = if entry.id == crate::catalog::BEN3_MODEL_ID {
        vec!["--ben3-side".to_owned(), entry.input_width.to_string()]
    } else {
        vec![
            "--shape".to_owned(),
            format!("1,3,{},{}", entry.input_height, entry.input_width),
        ]
    };
    run_onnxsim_script(
        python,
        script_path,
        input_path,
        output_path,
        entry.id,
        &extra_args,
        progress_range,
        None,
        command_configurator,
        cancel,
        tx,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_checkpoint_export_script(
    python: Option<&Path>,
    script_path: &Path,
    model_name: &str,
    label: &str,
    precision: &str,
    weights_path: &Path,
    output_path: &Path,
    id: &str,
    progress_range: (f32, f32),
    command_configurator: Option<&(dyn Fn(&mut Command) + Send + Sync)>,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<DownloadEvent>,
) -> Result<bool, PipelineError> {
    let mut cmd = python_command(python)?;
    cmd.arg("-u")
        .arg(script_path)
        .arg("--model")
        .arg(model_name)
        .arg("--precision")
        .arg(precision)
        .arg("--weights")
        .arg(weights_path)
        .arg("--out")
        .arg(output_path);
    let prefix = format!("{label}: ");
    run_streaming_python_script(
        cmd,
        script_path,
        label,
        id,
        progress_range,
        Some(&prefix),
        command_configurator,
        cancel,
        tx,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_onnxsim_script(
    python: Option<&Path>,
    script_path: &Path,
    input_path: &Path,
    output_path: &Path,
    id: &str,
    extra_args: &[String],
    progress_range: (f32, f32),
    stage_prefix: Option<&str>,
    command_configurator: Option<&(dyn Fn(&mut Command) + Send + Sync)>,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<DownloadEvent>,
) -> Result<bool, PipelineError> {
    let mut cmd = python_command(python)?;
    cmd.arg(script_path)
        .arg("--input")
        .arg(input_path)
        .arg("--output")
        .arg(output_path);
    for arg in extra_args {
        cmd.arg(arg);
    }
    run_streaming_python_script(
        cmd,
        script_path,
        "onnxsim optimization",
        id,
        progress_range,
        stage_prefix,
        command_configurator,
        cancel,
        tx,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_streaming_python_script(
    mut cmd: Command,
    script_path: &Path,
    op_label: &str,
    id: &str,
    progress_range: (f32, f32),
    stage_prefix: Option<&str>,
    command_configurator: Option<&(dyn Fn(&mut Command) + Send + Sync)>,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<DownloadEvent>,
) -> Result<bool, PipelineError> {
    if let Some(configure) = command_configurator {
        configure(&mut cmd);
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed to spawn {} {}: {err}",
                cmd.get_program().to_string_lossy(),
                script_path.display()
            )))
        })?;

    let (line_tx, line_rx) = mpsc::channel::<String>();
    let mut readers = Vec::with_capacity(2);
    if let Some(stdout) = child.stdout.take() {
        let tx_out = line_tx.clone();
        readers.push(thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx_out.send(line);
            }
        }));
    }
    if let Some(stderr) = child.stderr.take() {
        let tx_err = line_tx.clone();
        readers.push(thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = tx_err.send(line);
            }
        }));
    }
    drop(line_tx);

    let mut cancelled = false;
    loop {
        if cancel.load(Ordering::Acquire) {
            cancelled = true;
            let _ = child.kill();
            break;
        }
        match line_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(line) => {
                if let Some((fraction, stage)) = parse_onnxsim_step(&line) {
                    let scaled =
                        progress_range.0 + (progress_range.1 - progress_range.0) * fraction;
                    let stage_text = match stage_prefix {
                        Some(p) => format!("{p}{stage}"),
                        None => stage,
                    };
                    let _ = tx.send(DownloadEvent::Converting {
                        id: id.to_owned(),
                        fraction: scaled,
                        stage: stage_text,
                    });
                }
                emit_log(tx, id, line);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let status = child.wait().map_err(|err| {
        for handle in readers.drain(..) {
            let _ = handle.join();
        }
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "failed waiting for {op_label} process: {err}"
        )))
    })?;
    for handle in readers {
        let _ = handle.join();
    }
    while let Ok(line) = line_rx.try_recv() {
        if let Some((fraction, stage)) = parse_onnxsim_step(&line) {
            let scaled = progress_range.0 + (progress_range.1 - progress_range.0) * fraction;
            let stage_text = match stage_prefix {
                Some(p) => format!("{p}{stage}"),
                None => stage,
            };
            let _ = tx.send(DownloadEvent::Converting {
                id: id.to_owned(),
                fraction: scaled,
                stage: stage_text,
            });
        }
        emit_log(tx, id, line);
    }

    if cancelled {
        return Ok(false);
    }
    if !status.success() {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "{op_label} exited with status {status}"
        ))));
    }
    Ok(true)
}

enum StreamResult {
    Completed { sha256: String, size_bytes: u64 },
    Cancelled,
}

fn stream_and_verify(
    response: &mut ureq::http::Response<ureq::Body>,
    staging_path: &Path,
    entry: &CatalogModelEntry,
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(u64, u64),
) -> Result<StreamResult, PipelineError> {
    let mut out_file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(staging_path)
        .map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed to create staging file {}: {err}",
                staging_path.display()
            )))
        })?;

    let mut reader = response.body_mut().as_reader();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut total_bytes = 0u64;
    let mut last_emit_time = Instant::now();
    let mut last_emit_bytes = 0u64;

    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(StreamResult::Cancelled);
        }
        let read = reader.read(&mut buf).map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "download stream error for '{}': {err}",
                entry.id
            )))
        })?;
        if read == 0 {
            break;
        }
        if cancel.load(Ordering::Acquire) {
            return Ok(StreamResult::Cancelled);
        }

        total_bytes = total_bytes.saturating_add(read as u64);
        if total_bytes > MAX_MODEL_DOWNLOAD_BYTES {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "download exceeded {} MiB hard limit for '{}'",
                MAX_MODEL_DOWNLOAD_BYTES / (1024 * 1024),
                entry.id
            ))));
        }
        if total_bytes > entry.expected_size_bytes {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "download exceeded expected size ({} bytes) for '{}'",
                entry.expected_size_bytes, entry.id
            ))));
        }

        hasher.update(&buf[..read]);
        out_file.write_all(&buf[..read]).map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed writing staging file {}: {err}",
                staging_path.display()
            )))
        })?;

        let elapsed = last_emit_time.elapsed();
        let delta = total_bytes.saturating_sub(last_emit_bytes);
        if elapsed >= PROGRESS_MIN_INTERVAL || delta >= PROGRESS_MIN_BYTES {
            on_progress(total_bytes, entry.expected_size_bytes);
            last_emit_time = Instant::now();
            last_emit_bytes = total_bytes;
        }
    }

    if total_bytes != entry.expected_size_bytes {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "size mismatch for '{}': got {total_bytes} bytes, expected {} bytes",
            entry.id, entry.expected_size_bytes
        ))));
    }

    let digest = hex_lower(&hasher.finalize());
    if digest != entry.expected_sha256 {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "SHA-256 mismatch for '{}': got {digest}, expected {}",
            entry.id, entry.expected_sha256
        ))));
    }

    if last_emit_bytes != total_bytes {
        on_progress(total_bytes, entry.expected_size_bytes);
    }

    out_file.sync_all().map_err(|err| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "failed syncing staging file {}: {err}",
            staging_path.display()
        )))
    })?;

    Ok(StreamResult::Completed {
        sha256: digest,
        size_bytes: total_bytes,
    })
}

fn resolve_redirect_url(base: &crate::catalog::ValidatedUrl, location: &str) -> String {
    if location.contains("://") {
        location.to_owned()
    } else if location.starts_with('/') {
        let default_port = if base.scheme == "https" { 443 } else { 80 };
        let host_fmt = if base.host.contains(':') {
            format!("[{}]", base.host)
        } else {
            base.host.clone()
        };
        if base.port == default_port {
            format!("{}://{host_fmt}{location}", base.scheme)
        } else {
            format!("{}://{host_fmt}:{}{location}", base.scheme, base.port)
        }
    } else {
        location.to_owned()
    }
}

fn ensure_safe_dir(dir: &Path) -> Result<(), PipelineError> {
    if dir.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "refusing directory path containing '..' traversal: {}",
            dir.display()
        ))));
    }
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "refusing symlinked directory: {}",
                    dir.display()
                ))));
            }
            if !meta.is_dir() {
                return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "expected directory, found non-directory: {}",
                    dir.display()
                ))));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => fs::create_dir_all(dir).map_err(|e| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed to create directory {}: {e}",
                dir.display()
            )))
        }),
        Err(err) => Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "failed to stat directory {}: {err}",
            dir.display()
        )))),
    }
}

fn reject_if_symlink(path: &Path) -> Result<(), PipelineError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(PipelineError::ModelLoadFailed(
            Cow::Owned(format!("refusing symlinked path: {}", path.display())),
        )),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "failed to stat {}: {err}",
            path.display()
        )))),
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_windows_verbatim_prefix_handles_unc_and_drive_paths() {
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\C:\Users\me\model.onnx"),
            r"C:\Users\me\model.onnx"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\UNC\server\share\model.onnx"),
            r"\\server\share\model.onnx"
        );
        assert_eq!(
            strip_windows_verbatim_prefix("/home/user/model.onnx"),
            "/home/user/model.onnx"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"C:\plain\model.onnx"),
            r"C:\plain\model.onnx"
        );
        assert_eq!(strip_windows_verbatim_prefix(""), "");
    }

    #[test]
    fn with_command_configurator_stores_hook() {
        let mgr = ModelManager::new(PathBuf::from("/tmp/greencam_unit_cmd"));
        assert!(mgr.command_configurator.is_none());
        let mgr = mgr.with_command_configurator(Arc::new(|cmd| {
            cmd.env("GREENCAM_TEST_HOOK", "1");
        }));
        assert!(mgr.command_configurator.is_some());
    }

    /// Spec §8.2 / §11 "bundle resource candidate": from
    /// `X.app/Contents/MacOS/greencam`, `Contents/Resources/<rel>` is checked
    /// after the env var and the working directory, before `<exe>/../..`.
    #[test]
    fn script_candidates_include_the_app_bundle_resources() {
        let root = std::env::temp_dir().join(format!("greencam_bundle_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let exe = root.join("X.app/Contents/MacOS/greencam");
        let rel = "scripts/simplify-onnx-model.py";
        let bundled = root.join("X.app/Contents/Resources").join(rel);
        fs::create_dir_all(bundled.parent().unwrap()).unwrap();
        fs::write(&bundled, b"# script").unwrap();
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"").unwrap();

        let env = PathBuf::from("/env/simplify.py");
        let candidates = script_candidates(Some(env.clone()), rel, Some(&exe));
        let macos_dir = exe.parent().unwrap();
        assert_eq!(
            candidates,
            vec![
                env,
                PathBuf::from(rel),
                macos_dir.join(rel),
                macos_dir.join("../Resources").join(rel),
                macos_dir.join("../share/greencam").join(rel),
                macos_dir.join("../..").join(rel),
            ]
        );
        let found = candidates.iter().find(|p| p.is_file()).unwrap();
        assert_eq!(
            fs::canonicalize(found).unwrap(),
            fs::canonicalize(&bundled).unwrap()
        );

        // Portable tarball layout: <dir>/greencam -> <dir>/<rel>.
        let portable_exe = root.join("portable/greencam");
        let portable_script = root.join("portable").join(rel);
        fs::create_dir_all(portable_script.parent().unwrap()).unwrap();
        fs::write(&portable_script, b"# portable script").unwrap();
        fs::write(&portable_exe, b"").unwrap();
        let portable_candidates = script_candidates(None, rel, Some(&portable_exe));
        let found_portable = portable_candidates
            .iter()
            .skip(1)
            .find(|p| p.is_file())
            .unwrap();
        assert_eq!(
            fs::canonicalize(found_portable).unwrap(),
            fs::canonicalize(&portable_script).unwrap()
        );

        // Linux AppImage / FHS layout: AppDir/usr/bin/greencam -> AppDir/usr/share/greencam/<rel>.
        let appimage_exe = root.join("AppDir/usr/bin/greencam");
        let appimage_script = root.join("AppDir/usr/share/greencam").join(rel);
        fs::create_dir_all(appimage_script.parent().unwrap()).unwrap();
        fs::write(&appimage_script, b"# appimage script").unwrap();
        fs::create_dir_all(appimage_exe.parent().unwrap()).unwrap();
        fs::write(&appimage_exe, b"").unwrap();
        let appimage_candidates = script_candidates(None, rel, Some(&appimage_exe));
        let found_appimage = appimage_candidates
            .iter()
            .skip(1)
            .find(|p| p.is_file())
            .unwrap();
        assert_eq!(
            fs::canonicalize(found_appimage).unwrap(),
            fs::canonicalize(&appimage_script).unwrap()
        );

        assert_eq!(script_candidates(None, rel, None), vec![PathBuf::from(rel)]);
        let _ = fs::remove_dir_all(&root);
    }

    /// Spec §7.4: without an interpreter, the error names the Dependencies
    /// Installer; with one, the command runs that path.
    #[test]
    fn python_command_uses_the_injected_interpreter_or_names_the_installer() {
        let err = python_command(None).unwrap_err().to_string();
        assert!(err.contains("Dependencies Installer"), "{err}");
        let cmd = python_command(Some(Path::new("/opt/homebrew/bin/python3"))).unwrap();
        assert_eq!(cmd.get_program(), "/opt/homebrew/bin/python3");

        let mgr = ModelManager::new(PathBuf::from("/tmp/greencam_unit_py"));
        assert_eq!(mgr.resolve_python_exe(), None);
        let mgr = mgr.with_python_exe(PathBuf::from("/v/bin/python"));
        assert_eq!(
            mgr.resolve_python_exe(),
            Some(PathBuf::from("/v/bin/python"))
        );

        // The resolver runs per job, so a Python installed later is found.
        let installed = Arc::new(std::sync::Mutex::new(None::<PathBuf>));
        let seen = Arc::clone(&installed);
        let mgr = ModelManager::new(PathBuf::from("/tmp/greencam_unit_py"))
            .with_python_resolver(Arc::new(move || seen.lock().unwrap().clone()));
        assert_eq!(mgr.resolve_python_exe(), None);
        *installed.lock().unwrap() = Some(PathBuf::from("/usr/bin/python3"));
        assert_eq!(
            mgr.resolve_python_exe(),
            Some(PathBuf::from("/usr/bin/python3"))
        );
    }

    #[test]
    fn parse_onnxsim_step_maps_all_four_markers_and_rejects_other_lines() {
        assert_eq!(
            parse_onnxsim_step("[STEP 1/4] Checking Python environment..."),
            Some((0.15, "Checking Python environment...".to_owned()))
        );
        assert_eq!(
            parse_onnxsim_step("  [STEP 2/4] Preparing onnxsim virtual environment...  "),
            Some((0.35, "Preparing onnxsim virtual environment...".to_owned()))
        );
        assert_eq!(
            parse_onnxsim_step("[STEP 3/4] Simplifying ONNX graph..."),
            Some((0.65, "Simplifying ONNX graph...".to_owned()))
        );
        assert_eq!(
            parse_onnxsim_step("[STEP 4/4] Writing and verifying simplified ONNX model..."),
            Some((
                0.90,
                "Writing and verifying simplified ONNX model...".to_owned()
            ))
        );
        assert_eq!(
            parse_onnxsim_step("[STEP 1/4]"),
            Some((0.15, "Checking Python environment...".to_owned()))
        );
        assert_eq!(parse_onnxsim_step("random pip output"), None);
        assert_eq!(parse_onnxsim_step("[STEP 5/4] unknown"), None);
    }

    #[test]
    fn download_event_log_and_converting_variants_and_manager_defaults() {
        let log_evt = DownloadEvent::Log {
            id: "matting.ben3.v1".to_owned(),
            line: "Verified SHA-256".to_owned(),
        };
        let conv_evt = DownloadEvent::Converting {
            id: "matting.ben3.v1".to_owned(),
            fraction: 0.65,
            stage: "Simplifying".to_owned(),
        };
        assert_eq!(
            log_evt,
            DownloadEvent::Log {
                id: "matting.ben3.v1".to_owned(),
                line: "Verified SHA-256".to_owned(),
            }
        );
        assert_eq!(
            conv_evt,
            DownloadEvent::Converting {
                id: "matting.ben3.v1".to_owned(),
                fraction: 0.65,
                stage: "Simplifying".to_owned(),
            }
        );

        let prod_mgr = ModelManager::new(PathBuf::from("/tmp/greencam_unit_prod"));
        assert!(prod_mgr.run_onnxsim);
        assert!(!prod_mgr.allow_http_for_test);

        let test_mgr = ModelManager::new_for_test(PathBuf::from("/tmp/greencam_unit_test"));
        assert!(!test_mgr.run_onnxsim);
        assert!(test_mgr.allow_http_for_test);
    }

    #[test]
    fn start_import_and_convert_stages_and_records_local_model() {
        let root =
            std::env::temp_dir().join(format!("greencam_import_convert_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let models_dir = root.join("models");
        let src_path = root.join("rvm_mobilenetv3_fp16.onnx");
        fs::create_dir_all(&root).unwrap();
        fs::write(&src_path, b"fake-onnx-payload").unwrap();

        let mut mgr = ModelManager::new_for_test(models_dir.clone());
        mgr.start_import_and_convert("matting.rvm.v1", src_path, 256, true)
            .unwrap();
        mgr.wait_for_idle();
        let events = mgr.drain_events();
        let p256 = rvm_preset_model_path(&models_dir, "matting.rvm.v1", 256);
        let p512 = rvm_preset_model_path(&models_dir, "matting.rvm.v1", 512);
        assert!(events.iter().any(|e| matches!(
            e,
            DownloadEvent::Completed { id, path, .. }
                if id == "matting.rvm.v1" && path == &p256
        )));
        let lock = mgr.lockfile().unwrap();
        let rec = lock.get("matting.rvm.v1").expect("installed record");
        assert_eq!(rec.license, "GPL-3.0");
        assert!(p256.is_file());
        assert!(p512.is_file());
        mgr.uninstall_model("matting.rvm.v1", |_| Ok(())).unwrap();
        assert!(!p256.exists());
        assert!(!p512.exists());
        let _ = fs::remove_dir_all(&root);
    }

    fn test_pb_varint(buf: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            buf.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn test_pb_len(buf: &mut Vec<u8>, field: u64, payload: &[u8]) {
        test_pb_varint(buf, (field << 3) | 2);
        test_pb_varint(buf, payload.len() as u64);
        buf.extend_from_slice(payload);
    }

    fn test_pb_onnx(
        nodes: &[&str],
        init_dtypes: &[u64],
        inputs: &[(&str, u64)],
        outputs: &[(&str, u64)],
    ) -> Vec<u8> {
        let mut graph = Vec::new();
        for op in nodes {
            let mut node = Vec::new();
            test_pb_len(&mut node, 4, op.as_bytes());
            test_pb_len(&mut graph, 1, &node);
        }
        for &dt in init_dtypes {
            let mut t = Vec::new();
            test_pb_varint(&mut t, 1 << 3);
            test_pb_varint(&mut t, 16);
            test_pb_varint(&mut t, 2 << 3);
            test_pb_varint(&mut t, dt);
            test_pb_len(&mut graph, 5, &t);
        }
        for (field, list) in [(11u64, inputs), (12u64, outputs)] {
            for &(name, dt) in list {
                let mut tensor_type = Vec::new();
                test_pb_varint(&mut tensor_type, 1 << 3);
                test_pb_varint(&mut tensor_type, dt);
                let mut type_proto = Vec::new();
                test_pb_len(&mut type_proto, 1, &tensor_type);
                let mut vi = Vec::new();
                test_pb_len(&mut vi, 1, name.as_bytes());
                test_pb_len(&mut vi, 2, &type_proto);
                test_pb_len(&mut graph, field, &vi);
            }
        }
        let mut model = Vec::new();
        test_pb_len(&mut model, 7, &graph);
        model
    }

    #[test]
    fn custom_import_fails_fast_on_unsupported_quant_and_non_fp32_io() {
        let root = std::env::temp_dir().join(format!(
            "greencam_custom_quant_compat_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let write = |name: &str, bytes: &[u8]| {
            let p = root.join(name);
            fs::write(&p, bytes).unwrap();
            p
        };

        // FP32 model -> accepted.
        let fp32 = write(
            "ok_fp32.onnx",
            &test_pb_onnx(&["Conv"], &[1], &[("pixel_values", 1)], &[("alpha", 1)]),
        );
        assert!(import_custom_onnx(&fp32).is_ok());

        // FP16 weights + FP32 I/O -> accepted.
        let fp16_fp32_io = write(
            "ok_fp16_weights.onnx",
            &test_pb_onnx(
                &["Cast", "Conv"],
                &[10],
                &[("pixel_values", 1)],
                &[("alpha", 1)],
            ),
        );
        assert!(import_custom_onnx(&fp16_fp32_io).is_ok());

        // Pure FP16 I/O custom model -> rejected immediately.
        let pure_fp16 = write(
            "bad_fp16_io.onnx",
            &test_pb_onnx(&["Conv"], &[10], &[("pixel_values", 10)], &[("alpha", 10)]),
        );
        let err = import_custom_onnx(&pure_fp16).unwrap_err().to_string();
        assert!(err.contains("FP16"), "unexpected error: {err}");
        assert!(err.contains("FP32 input/output"), "unexpected error: {err}");

        // FP16 output on custom model -> rejected immediately.
        let bad_out = write(
            "bad_fp16_out.onnx",
            &test_pb_onnx(&["Conv"], &[10], &[("pixel_values", 1)], &[("alpha", 10)]),
        );
        let err = import_custom_onnx(&bad_out).unwrap_err().to_string();
        assert!(err.contains("output tensor type (FP16)"), "err={err}");

        // RVM with FP16 I/O -> accepted by both RVM and custom import (RvmAdapter supports FP16).
        let rvm_fp16 = write(
            "rvm_fp16.onnx",
            &test_pb_onnx(
                &["Conv"],
                &[10],
                &[("src", 10), ("r1i", 10)],
                &[("fgr", 10), ("pha", 10)],
            ),
        );
        assert!(import_rvm_onnx(&rvm_fp16).is_ok());
        assert!(import_custom_onnx(&rvm_fp16).is_ok());

        // INT8, BF16, FP8, INT4 -> all rejected immediately.
        for (file, nodes, dtypes, expected_tag) in [
            (
                "bad_int8.onnx",
                &["QuantizeLinear", "Conv"][..],
                &[1u64][..],
                "INT8",
            ),
            ("bad_bf16.onnx", &["Conv"][..], &[16u64][..], "BF16"),
            ("bad_fp8.onnx", &["Conv"][..], &[17u64][..], "FP8"),
            ("bad_int4.onnx", &["MatMulNBits"][..], &[1u64][..], "INT4"),
        ] {
            let p = write(file, &test_pb_onnx(nodes, dtypes, &[("x", 1)], &[("y", 1)]));
            let err = import_custom_onnx(&p).unwrap_err().to_string();
            assert!(
                err.contains(expected_tag) && err.contains("FP32 or FP16 .onnx"),
                "file={file} err={err}"
            );
        }

        // Non-BEN3 .safetensors and .pth rejected cleanly before any venv download.
        let st = write("model.safetensors", b"not-a-ben3-safetensors");
        let err = import_custom_onnx(&st).unwrap_err().to_string();
        assert!(
            err.contains(".safetensors") && err.contains("BEN3"),
            "err={err}"
        );
        let non_ben3_pth = write("other.pth", b"PK\x03\x04some_other_model_weights");
        let err = import_custom_onnx(&non_ben3_pth).unwrap_err().to_string();
        assert!(err.contains(".pth") && err.contains("BEN3"), "err={err}");

        // BEN3 checkpoints, ONNX graph detection (allowed on AMD GPU), and target sizes.
        let ben3_hdr = br#"{"encoder.embeddings.register_tokens":{"dtype":"F32"},"seg_head.mask_head.mask_heads.0.0.weight":{"dtype":"F32"}}"#;
        let mut ben3_st_bytes = (ben3_hdr.len() as u64).to_le_bytes().to_vec();
        ben3_st_bytes.extend_from_slice(ben3_hdr);
        let ben3_st = write("ben3.safetensors", &ben3_st_bytes);
        assert!(is_ben3_checkpoint(&ben3_st));
        assert!(import_custom_onnx(&ben3_st).is_ok());
        assert!(import_rvm_onnx(&ben3_st).is_err());

        let mut ben3_graph = Vec::new();
        {
            let mut node = Vec::new();
            test_pb_len(&mut node, 3, b"/model/encoder/rope_embeddings/Cos");
            test_pb_len(&mut node, 4, b"Cos");
            test_pb_len(&mut ben3_graph, 1, &node);
            let mut node2 = Vec::new();
            test_pb_len(
                &mut node2,
                3,
                b"/model/seg_head/mask_head/mask_heads.0/mask_heads.0.0/Conv",
            );
            test_pb_len(&mut node2, 4, b"Conv");
            test_pb_len(&mut ben3_graph, 1, &node2);
            let mut t = Vec::new();
            test_pb_varint(&mut t, 1 << 3);
            test_pb_varint(&mut t, 16);
            test_pb_varint(&mut t, 2 << 3);
            test_pb_varint(&mut t, 1);
            test_pb_len(&mut t, 8, b"model.seg_head.mask_head.mask_heads.0.0.weight");
            test_pb_len(&mut ben3_graph, 5, &t);
            let mut tt = Vec::new();
            test_pb_varint(&mut tt, 1 << 3);
            test_pb_varint(&mut tt, 1);
            let mut tp = Vec::new();
            test_pb_len(&mut tp, 1, &tt);
            let mut vi = Vec::new();
            test_pb_len(&mut vi, 1, b"images");
            test_pb_len(&mut vi, 2, &tp);
            test_pb_len(&mut ben3_graph, 11, &vi);
            test_pb_len(&mut ben3_graph, 12, &vi);
        }
        let mut ben3_onnx_bytes = Vec::new();
        test_pb_len(&mut ben3_onnx_bytes, 7, &ben3_graph);
        let ben3_onnx = write("ben3_PramaLLC.onnx", &ben3_onnx_bytes);
        assert!(
            crate::ep::inspect_onnx_header(&ben3_onnx)
                .expect("header")
                .is_ben3_graph
        );
        assert!(validate_and_hash_onnx_import(&ben3_onnx, "custom model", true).is_ok());

        assert_eq!(ben3_export_model_name(256), "ben3_384");
        assert_eq!(ben3_export_model_name(384), "ben3_384");
        assert_eq!(ben3_export_model_name(512), "ben3_512");
        assert_eq!(ben3_export_model_name(1024), "ben3_1024");
        assert_eq!(ben3_target_side(256), 384);
        assert_eq!(ben3_target_side(512), 512);
        assert_eq!(ben3_target_side(1024), 1024);

        let _ = fs::remove_dir_all(&root);
    }
}
