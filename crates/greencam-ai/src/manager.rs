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
use greencam_core::PipelineError;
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

        fs::rename(&tmp_path, &lockfile_path).map_err(|err| {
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

    /// Resolves the OS user-data directory for GreenCam models (`<data_local_dir>/models`).
    pub fn default_models_dir() -> Result<PathBuf, PipelineError> {
        let dirs = ProjectDirs::from("", "", "GreenCam").ok_or(PipelineError::ModelLoadFailed(
            Cow::Borrowed("could not determine OS application data directory for models"),
        ))?;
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
    ) -> Result<Arc<AtomicBool>, PipelineError> {
        validate_model_id(id)?;
        ensure_safe_dir(&self.models_dir)?;

        let label = if id == crate::catalog::RVM_GUIDED_DESCRIPTOR.id {
            "RVM"
        } else {
            "custom model"
        };
        let validated = validate_and_hash_onnx_import(&source_path, label)?;

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let models_dir = self.models_dir.clone();
        let run_onnxsim = self.run_onnxsim;
        let tx = self.event_tx.clone();
        let id_str = id.to_owned();
        let is_rvm = id == crate::catalog::RVM_GUIDED_DESCRIPTOR.id;
        let license = if is_rvm { "GPL-3.0" } else { "Custom" };
        let side = if input_side >= 512 { 512 } else { 256 };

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
                    &validated,
                    &cancel_worker,
                    run_onnxsim,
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
    validate_and_hash_onnx_import(path, "RVM")
}

/// Validates and hashes a manually imported custom `.onnx` file.
///
/// Rejects `.pth`, `.pt`, `.ckpt`, and any non-`.onnx` extension with a user-facing message.
pub fn import_custom_onnx(path: &Path) -> Result<ImportedModel, PipelineError> {
    validate_and_hash_onnx_import(path, "custom model")
}

fn validate_and_hash_onnx_import(path: &Path, label: &str) -> Result<ImportedModel, PipelineError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("onnx") => {}
        Some("pth") => {
            return Err(PipelineError::ModelLoadFailed(Cow::Borrowed(
                "PyTorch .pth checkpoints are not supported — import an .onnx export instead.",
            )));
        }
        Some(other @ ("pt" | "ckpt")) => {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "PyTorch .{other} checkpoints are not supported — import an .onnx export instead."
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

    let (sha256, size_bytes) = hash_regular_file(&canonical_path, label)?;

    Ok(ImportedModel {
        canonical_path,
        sha256,
        size_bytes,
    })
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
        let output = Command::new(exe)
            .arg("--precompile-model")
            .arg(model_path)
            .arg("--model-id")
            .arg(id)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output();
        match output {
            Ok(out) if out.status.success() => Ok(true),
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                for line in stderr
                    .lines()
                    .rev()
                    .take(8)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    if !line.trim().is_empty() {
                        emit_log(tx, id, format!("{prefix}{line}"));
                    }
                }
                Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "precompile subprocess exited with status {}",
                    out.status
                ))))
            }
            Err(err) => Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed to spawn precompile subprocess: {err}"
            )))),
        }
    } else {
        let cfg = crate::ep::EpChainConfig::for_model_id(id);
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
                format!("{prefix}Warning: GPU cache compile failed ({err}); model will compile on activation."),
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

fn download_worker(
    models_dir: &Path,
    entry: &CatalogModelEntry,
    cancel: &AtomicBool,
    allow_http_for_test: bool,
    run_onnxsim: bool,
    tx: &mpsc::Sender<DownloadEvent>,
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
            &script_path,
            &staging_path,
            &sim_path,
            entry,
            (0.05, 0.75),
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
    if let Err(err) = fs::rename(source_path, final_path) {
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

fn locate_simplify_script() -> Result<PathBuf, PipelineError> {
    let mut candidates = Vec::with_capacity(3);
    if let Some(env_path) = std::env::var_os("GREENCAM_SIMPLIFY_SCRIPT").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(env_path));
    }
    candidates.push(PathBuf::from("scripts/simplify-onnx-model.py"));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidates.push(exe_dir.join("../../scripts/simplify-onnx-model.py"));
        }
    }

    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }

    let checked: Vec<String> = candidates.iter().map(|p| p.display().to_string()).collect();
    Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
        "could not locate scripts/simplify-onnx-model.py (checked: {})",
        checked.join(", ")
    ))))
}

#[allow(clippy::too_many_arguments)]
fn import_and_convert_worker(
    models_dir: &Path,
    id: &str,
    license: &str,
    is_rvm: bool,
    side: u32,
    imported: &ImportedModel,
    cancel: &AtomicBool,
    run_onnxsim: bool,
    tx: &mpsc::Sender<DownloadEvent>,
) -> Result<DownloadOutcome, PipelineError> {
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
                    script,
                    &imported.canonical_path,
                    &sim_path,
                    id,
                    &extra_args,
                    range,
                    Some(prefix),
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
                        if let Err(err) = fs::rename(&sim_path, &final_path) {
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
                if let Err(err) = fs::rename(&sim_path, &final_path) {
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
            url: format!("file://{}", imported.canonical_path.display()),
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
    let final_path = models_dir.join(format!("{id}.onnx"));
    reject_if_symlink(&sim_path)?;
    reject_if_symlink(&final_path)?;

    let (install_src, install_sha256, install_size) = if run_onnxsim {
        let script_path = locate_simplify_script()?;
        let _ = tx.send(DownloadEvent::Converting {
            id: id.to_owned(),
            fraction: 0.05,
            stage: "Starting onnxsim optimization…".to_owned(),
        });

        let extra_args: Vec<String> = Vec::new();
        let outcome = run_onnxsim_script(
            &script_path,
            &imported.canonical_path,
            &sim_path,
            id,
            &extra_args,
            (0.05, 0.75),
            None,
            cancel,
            tx,
        );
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

    if let Err(err) = fs::rename(&install_src, &final_path) {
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
        url: format!("file://{}", imported.canonical_path.display()),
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

/// Runs `python3 <script>` and streams stdout/stderr lines into `tx`.
///
/// Returns `Ok(true)` on exit code 0, `Ok(false)` when cancelled, and `Err` on failure.
fn run_onnxsim_process(
    script_path: &Path,
    input_path: &Path,
    output_path: &Path,
    entry: &CatalogModelEntry,
    progress_range: (f32, f32),
    cancel: &AtomicBool,
    tx: &mpsc::Sender<DownloadEvent>,
) -> Result<bool, PipelineError> {
    let extra_args = vec![
        "--shape".to_owned(),
        format!("1,3,{},{}", entry.input_height, entry.input_width),
    ];
    run_onnxsim_script(
        script_path,
        input_path,
        output_path,
        entry.id,
        &extra_args,
        progress_range,
        None,
        cancel,
        tx,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_onnxsim_script(
    script_path: &Path,
    input_path: &Path,
    output_path: &Path,
    id: &str,
    extra_args: &[String],
    progress_range: (f32, f32),
    stage_prefix: Option<&str>,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<DownloadEvent>,
) -> Result<bool, PipelineError> {
    let mut cmd = Command::new("python3");
    cmd.arg(script_path)
        .arg("--input")
        .arg(input_path)
        .arg("--output")
        .arg(output_path);
    for arg in extra_args {
        cmd.arg(arg);
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed to spawn python3 {}: {err}",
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
            "failed waiting for onnxsim process: {err}"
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
            "onnxsim optimization exited with status {status}"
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
            id: "matting.birefnet_lite.v1".to_owned(),
            line: "Verified SHA-256".to_owned(),
        };
        let conv_evt = DownloadEvent::Converting {
            id: "matting.birefnet_lite.v1".to_owned(),
            fraction: 0.65,
            stage: "Simplifying".to_owned(),
        };
        assert_eq!(
            log_evt,
            DownloadEvent::Log {
                id: "matting.birefnet_lite.v1".to_owned(),
                line: "Verified SHA-256".to_owned(),
            }
        );
        assert_eq!(
            conv_evt,
            DownloadEvent::Converting {
                id: "matting.birefnet_lite.v1".to_owned(),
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
        mgr.start_import_and_convert("matting.rvm.v1", src_path, 256)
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
}
