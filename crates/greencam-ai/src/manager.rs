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
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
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
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DownloadEvent {
    Progress {
        id: String,
        downloaded_bytes: u64,
        total_bytes: u64,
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
            active_cancels: HashMap::new(),
            event_tx,
            event_rx,
            workers: Vec::new(),
        }
    }

    /// Creates a test [`ModelManager`] that additionally permits plain HTTP on loopback hosts only.
    pub fn new_for_test(models_dir: PathBuf) -> Self {
        let mut mgr = Self::new(models_dir);
        mgr.allow_http_for_test = true;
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
                match download_model_sync(
                    &models_dir,
                    &entry,
                    &cancel_worker,
                    allow_http_for_test,
                    &mut progress_cb,
                ) {
                    Ok(DownloadOutcome::Completed { record, path }) => {
                        let _ = tx.send(DownloadEvent::Completed {
                            id: record.id,
                            path,
                            sha256: record.sha256,
                            size_bytes: record.size_bytes,
                        });
                    }
                    Ok(DownloadOutcome::Cancelled) => {
                        let _ = tx.send(DownloadEvent::Cancelled { id: id_str });
                    }
                    Err(err) => {
                        let _ = tx.send(DownloadEvent::Failed {
                            id: id_str,
                            error: err.to_string(),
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

    let mut file = File::open(&canonical_path).map_err(|err| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "cannot open {label} file {}: {err}",
            canonical_path.display()
        )))
    })?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut hashed_bytes = 0u64;
    loop {
        let read = file.read(&mut buf).map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed reading {label} file {}: {err}",
                canonical_path.display()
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

    Ok(ImportedModel {
        canonical_path,
        sha256: hex_lower(&hasher.finalize()),
        size_bytes: hashed_bytes,
    })
}

/// Synchronously downloads, verifies, and atomically installs a catalog model entry.
pub fn download_model_sync(
    models_dir: &Path,
    entry: &CatalogModelEntry,
    cancel: &AtomicBool,
    allow_http_for_test: bool,
    on_progress: &mut impl FnMut(u64, u64),
) -> Result<DownloadOutcome, PipelineError> {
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
                return Ok(DownloadOutcome::Cancelled);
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

    let result = stream_and_verify(&mut response, &staging_path, entry, cancel, on_progress);
    let (sha256, size_bytes) = match result {
        Ok(StreamResult::Completed { sha256, size_bytes }) => (sha256, size_bytes),
        Ok(StreamResult::Cancelled) => {
            let _ = fs::remove_file(&staging_path);
            return Ok(DownloadOutcome::Cancelled);
        }
        Err(err) => {
            let _ = fs::remove_file(&staging_path);
            return Err(err);
        }
    };

    reject_if_symlink(&final_path)?;
    if let Err(err) = fs::rename(&staging_path, &final_path) {
        let _ = fs::remove_file(&staging_path);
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
        path: final_path,
    })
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
