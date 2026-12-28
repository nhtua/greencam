//! Background plugin manager worker, lockfile, and archive pipeline (`spec.md` §6.3).

pub mod archive;
pub mod lockfile;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::catalog::github_direct::GitHubDirectProvider;
use crate::catalog::marketplace::MarketplaceProvider;
use crate::catalog::{
    AllowedHost, CatalogRegistry, InstallTarget, PluginIconRef, PluginListing, PluginManagerError,
    PluginSource, UpdateStatus, VerificationBadge,
};
use crate::host::LoadedPlugin;
use crate::manager::archive::{download_archive, extract_and_discover_archive, DiscoveredPackage};
use crate::manager::lockfile::{
    ensure_safe_dir, reject_if_symlink, InstalledPluginRecord, InstalledPluginsLockfile,
    STAGING_DIR_NAME,
};
use crate::state::PluginTier;

/// Maximum concurrent upstream update-check requests (prevents GitHub throttling).
pub const MAX_UPDATE_CHECK_CONCURRENCY: usize = 2;

/// Validated (or rejected) candidate discovered inside a multi-plugin repository archive.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepoPluginCandidate {
    pub id: String,
    pub subpath: String,
    /// `Err(reason)` for invalid or bundled-colliding siblings.
    pub result: Result<PluginListing, String>,
    /// `Some(version)` if already installed in the user plugins directory.
    pub previous_version: Option<String>,
}

/// Events emitted non-blockingly by [`PluginManager::drain_events`].
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum PluginManagerEvent {
    Progress {
        job_id: u64,
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    Validating {
        job_id: u64,
    },
    SelectRepoPlugins {
        job_id: u64,
        repo: String,
        resolved_ref: String,
        resolved_commit: Option<String>,
        candidates: Vec<RepoPluginCandidate>,
    },
    Installing {
        job_id: u64,
    },
    Log {
        job_id: u64,
        line: String,
    },
    Installed {
        job_id: u64,
        record: InstalledPluginRecord,
        listing: PluginListing,
        package_dir: PathBuf,
        previous_version: Option<String>,
        /// `0` for standalone or the final selected plugin in a multi-plugin batch.
        remaining_in_batch: usize,
    },
    Cancelled {
        job_id: u64,
    },
    Failed {
        job_id: u64,
        error: String,
    },
    UpdateCheckProgress {
        completed: usize,
        total: usize,
    },
    UpdateCheckItem {
        plugin_id: String,
        result: Result<UpdateStatus, String>,
    },
    UpdateCheckFinished {
        rate_limited: bool,
    },
}

struct StagedPackage {
    id: String,
    subpath: Option<String>,
    staged_dir: PathBuf,
    loaded: LoadedPlugin,
}

struct PendingRepoSelection {
    staging_dir: PathBuf,
    repo: String,
    resolved_ref: String,
    resolved_commit: Option<String>,
    asset_url: String,
    sha256: String,
    homepage_url: String,
    packages: BTreeMap<String, StagedPackage>,
}

enum InternalMessage {
    Event(Box<PluginManagerEvent>),
    PendingSelection {
        job_id: u64,
        selection: Box<PendingRepoSelection>,
        candidates: Vec<RepoPluginCandidate>,
    },
}

struct UpdateEntry {
    plugin_id: String,
    source: PluginSource,
}

struct UpdateGroup {
    repo: String,
    resolved_ref: String,
    entries: Vec<UpdateEntry>,
}

/// Coordinates off-hot-path GitHub archive downloads, `.staging/` validation, multi-plugin
/// checkbox selection, atomic installs/upgrades, repo-deduplicated update checks, and
/// post-drain uninstalls.
pub struct PluginManager {
    plugins_dir: PathBuf,
    bundled_ids: Arc<HashSet<String>>,
    catalog: CatalogRegistry,
    github: GitHubDirectProvider,
    allow_http_for_test: bool,
    lockfile: InstalledPluginsLockfile,
    lockfile_io_lock: Arc<Mutex<()>>,
    tx: mpsc::Sender<InternalMessage>,
    rx: mpsc::Receiver<InternalMessage>,
    pending_events: VecDeque<PluginManagerEvent>,
    active_cancels: HashMap<u64, Arc<AtomicBool>>,
    pending_selections: HashMap<u64, PendingRepoSelection>,
    workers: Vec<JoinHandle<()>>,
    update_cancel: Arc<AtomicBool>,
    next_job_id: u64,
}

impl PluginManager {
    /// Resolves the OS user-data directory for user-installed plugins (`<data_local_dir>/plugins`).
    pub fn default_plugins_dir() -> Result<PathBuf, PluginManagerError> {
        lockfile::default_plugins_dir()
    }

    /// Creates a production manager enforcing HTTPS port-443 allowlists.
    pub fn new(plugins_dir: PathBuf, bundled_ids: impl IntoIterator<Item = String>) -> Self {
        let github = GitHubDirectProvider::new();
        Self::build(plugins_dir, bundled_ids, github, false)
    }

    /// Creates a test manager routing GitHub requests to a loopback HTTP mock server.
    pub fn new_for_test(
        plugins_dir: PathBuf,
        bundled_ids: impl IntoIterator<Item = String>,
        base_url_override: impl Into<String>,
    ) -> Self {
        let github = GitHubDirectProvider::new_for_test(base_url_override);
        Self::build(plugins_dir, bundled_ids, github, true)
    }

    fn build(
        plugins_dir: PathBuf,
        bundled_ids: impl IntoIterator<Item = String>,
        github: GitHubDirectProvider,
        allow_http_for_test: bool,
    ) -> Self {
        let mut catalog = CatalogRegistry::new();
        catalog.register(Box::new(MarketplaceProvider::default()));
        catalog.register(Box::new(github.clone()));

        let lockfile = InstalledPluginsLockfile::load(&plugins_dir).unwrap_or_default();
        let (tx, rx) = mpsc::channel();

        Self {
            plugins_dir,
            bundled_ids: Arc::new(bundled_ids.into_iter().collect()),
            catalog,
            github,
            allow_http_for_test,
            lockfile,
            lockfile_io_lock: Arc::new(Mutex::new(())),
            tx,
            rx,
            pending_events: VecDeque::new(),
            active_cancels: HashMap::new(),
            pending_selections: HashMap::new(),
            workers: Vec::new(),
            update_cancel: Arc::new(AtomicBool::new(false)),
            next_job_id: 1,
        }
    }

    /// User plugins directory owned by this manager.
    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    /// Current in-memory mirror of `<plugins_dir>/installed.toml`.
    pub fn lockfile(&self) -> &InstalledPluginsLockfile {
        &self.lockfile
    }

    /// Starts a background download, `.staging/` extraction, and validation job for a public
    /// GitHub repository URL. Must only be called after the user acknowledges the pre-download
    /// unverified-plugin warning.
    pub fn start_install_from_url(
        &mut self,
        raw_url: String,
        target_subpath: Option<String>,
    ) -> Result<u64, PluginManagerError> {
        let artifact = self
            .catalog
            .resolve_install(&InstallTarget::DirectUrl(raw_url))?;
        if artifact.candidates.is_empty() {
            return Err(PluginManagerError::InvalidUrl(
                "resolved artifact has no download candidates".to_owned(),
            ));
        }

        let job_id = self.next_job_id;
        self.next_job_id = self.next_job_id.wrapping_add(1).max(1);

        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancels.insert(job_id, cancel.clone());

        let plugins_dir = self.plugins_dir.clone();
        let bundled_ids = self.bundled_ids.clone();
        let github = self.github.clone();
        let allow_http_for_test = self.allow_http_for_test;
        let lockfile_io_lock = self.lockfile_io_lock.clone();
        let tx = self.tx.clone();
        let existing_versions: HashMap<String, String> = self
            .lockfile
            .plugins
            .iter()
            .map(|rec| (rec.id.clone(), rec.version.clone()))
            .collect();

        let thread_name = format!("gc-plug-dl-{job_id}");
        let handle = thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                run_install_worker(InstallWorkerArgs {
                    job_id,
                    plugins_dir,
                    bundled_ids,
                    github,
                    allow_http_for_test,
                    lockfile_io_lock,
                    tx,
                    cancel,
                    artifact_host: artifact.host,
                    repo: artifact.repo,
                    candidates: artifact.candidates,
                    expected_sha256: artifact.expected_sha256,
                    homepage_url: artifact.homepage_url,
                    target_subpath,
                    existing_versions,
                });
            })
            .map_err(|err| {
                self.active_cancels.remove(&job_id);
                PluginManagerError::Io(format!("failed to spawn installer worker: {err}"))
            })?;
        self.workers.push(handle);
        Ok(job_id)
    }

    /// Atomically installs the user-selected valid plugins from a pending multi-plugin repo
    /// staging directory and unconditionally cleans `.staging/<job_id>/`.
    pub fn confirm_repo_selection(
        &mut self,
        job_id: u64,
        selected_ids: Vec<String>,
    ) -> Result<(), PluginManagerError> {
        if selected_ids.is_empty() {
            return Err(PluginManagerError::SelectionInvalid(
                "select at least one plugin to install".to_owned(),
            ));
        }

        // Deduplicate while preserving user order.
        let mut unique_ids = Vec::with_capacity(selected_ids.len());
        let mut seen = HashSet::with_capacity(selected_ids.len());
        for id in selected_ids {
            if seen.insert(id.clone()) {
                unique_ids.push(id);
            }
        }

        // Validate every selected id before consuming the pending staging directory.
        {
            let pending = self.pending_selections.get(&job_id).ok_or_else(|| {
                PluginManagerError::SelectionInvalid(format!(
                    "no pending plugin selection for job {job_id}"
                ))
            })?;
            for id in &unique_ids {
                if !pending.packages.contains_key(id) {
                    return Err(PluginManagerError::SelectionInvalid(format!(
                        "plugin \"{id}\" is not a valid selectable candidate in job {job_id}"
                    )));
                }
            }
        }

        let mut pending = self
            .pending_selections
            .remove(&job_id)
            .expect("validated present above");
        self.active_cancels.remove(&job_id);
        self.pending_events
            .push_back(PluginManagerEvent::Installing { job_id });

        let staging_root = self.plugins_dir.join(STAGING_DIR_NAME);
        let total = unique_ids.len();
        for (idx, id) in unique_ids.into_iter().enumerate() {
            let pkg = pending
                .packages
                .remove(&id)
                .expect("validated present above");
            let backup_dir = staging_root.join(format!("{job_id}-{}.bak", pkg.id));
            let res = commit_staged_package(
                &self.plugins_dir,
                &self.lockfile_io_lock,
                &pkg,
                pending.repo.clone(),
                pending.resolved_ref.clone(),
                pending.resolved_commit.clone(),
                pending.asset_url.clone(),
                pending.sha256.clone(),
                pending.homepage_url.clone(),
                &backup_dir,
            );
            match res {
                Ok(committed) => {
                    self.lockfile.upsert(committed.record.clone());
                    let remaining_in_batch = total.saturating_sub(idx + 1);
                    self.pending_events
                        .push_back(PluginManagerEvent::Installed {
                            job_id,
                            record: committed.record,
                            listing: committed.listing,
                            package_dir: committed.package_dir,
                            previous_version: committed.previous_version,
                            remaining_in_batch,
                        });
                }
                Err(err) => {
                    cleanup_dir(&pending.staging_dir);
                    cleanup_empty_staging_root(&self.plugins_dir);
                    self.pending_events.push_back(PluginManagerEvent::Failed {
                        job_id,
                        error: err.to_string(),
                    });
                    return Err(err);
                }
            }
        }

        cleanup_dir(&pending.staging_dir);
        cleanup_empty_staging_root(&self.plugins_dir);
        Ok(())
    }

    /// Discards a pending multi-plugin repo selection, removes `.staging/<job_id>/`, and emits
    /// [`PluginManagerEvent::Cancelled`].
    pub fn discard_repo_selection(&mut self, job_id: u64) {
        if let Some(cancel) = self.active_cancels.remove(&job_id) {
            cancel.store(true, Ordering::Release);
        }
        if let Some(pending) = self.pending_selections.remove(&job_id) {
            cleanup_dir(&pending.staging_dir);
            cleanup_empty_staging_root(&self.plugins_dir);
            self.pending_events
                .push_back(PluginManagerEvent::Cancelled { job_id });
        }
    }

    /// Requests cancellation of an in-flight install job or discards its pending selection.
    pub fn cancel_install(&mut self, job_id: u64) {
        if let Some(cancel) = self.active_cancels.get(&job_id) {
            cancel.store(true, Ordering::Release);
        }
        if self.pending_selections.contains_key(&job_id) {
            self.discard_repo_selection(job_id);
        }
    }

    /// Starts a background update check for all GitHub-installed plugins in `installed.toml`,
    /// deduplicating upstream `info/refs` requests by repository and capping concurrency at
    /// [`MAX_UPDATE_CHECK_CONCURRENCY`]. Stops the remaining queue on HTTP `429`/`403`.
    pub fn start_check_updates(&mut self) -> Result<usize, PluginManagerError> {
        self.cancel_check_updates();
        let cancel = Arc::new(AtomicBool::new(false));
        self.update_cancel = cancel.clone();

        let disk_lockfile = {
            let _guard = self
                .lockfile_io_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            InstalledPluginsLockfile::load(&self.plugins_dir)?
        };
        self.lockfile = disk_lockfile;

        let mut grouped: BTreeMap<(String, String), Vec<UpdateEntry>> = BTreeMap::new();
        let mut total_plugins = 0usize;
        for rec in &self.lockfile.plugins {
            if self.bundled_ids.contains(&rec.id) {
                continue;
            }
            if let PluginSource::GitHost {
                host: AllowedHost::GitHub,
                repo,
                resolved_ref,
                ..
            } = &rec.source
            {
                grouped
                    .entry((repo.clone(), resolved_ref.clone()))
                    .or_default()
                    .push(UpdateEntry {
                        plugin_id: rec.id.clone(),
                        source: rec.source.clone(),
                    });
                total_plugins += 1;
            }
        }

        if total_plugins == 0 {
            self.pending_events
                .push_back(PluginManagerEvent::UpdateCheckFinished {
                    rate_limited: false,
                });
            return Ok(0);
        }

        let groups: Vec<UpdateGroup> = grouped
            .into_iter()
            .map(|((repo, resolved_ref), entries)| UpdateGroup {
                repo,
                resolved_ref,
                entries,
            })
            .collect();

        let github = self.github.clone();
        let tx = self.tx.clone();
        let handle = thread::Builder::new()
            .name("gc-plug-upd".to_owned())
            .spawn(move || {
                run_update_check_worker(github, groups, total_plugins, cancel, tx);
            })
            .map_err(|err| {
                PluginManagerError::Io(format!("failed to spawn update check worker: {err}"))
            })?;
        self.workers.push(handle);
        Ok(total_plugins)
    }

    /// Cancels an in-flight update check job.
    pub fn cancel_check_updates(&self) {
        self.update_cancel.store(true, Ordering::Release);
    }

    /// Removes an uninstalled plugin directory and its `installed.toml` record. Must be called
    /// strictly after the render thread has drained 1 frame and dropped GPU/asset references.
    pub fn finalize_uninstall(&mut self, plugin_id: &str) -> Result<(), PluginManagerError> {
        validate_uninstall_id(plugin_id)?;
        ensure_safe_dir(&self.plugins_dir)?;

        let candidates = [
            self.plugins_dir.join(format!("{plugin_id}.gcplug")),
            self.plugins_dir.join(plugin_id),
        ];
        for path in &candidates {
            reject_if_symlink(path)?;
            if path.exists() {
                retry_transient_io(|| fs::remove_dir_all(path)).map_err(|err| {
                    PluginManagerError::Io(format!("failed to remove {}: {err}", path.display()))
                })?;
            }
        }

        let updated = {
            let _guard = self
                .lockfile_io_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut lock = InstalledPluginsLockfile::load(&self.plugins_dir)?;
            if lock.remove(plugin_id).is_some() {
                lock.save_atomic(&self.plugins_dir)?;
            }
            lock
        };
        self.lockfile = updated;
        Ok(())
    }

    /// Drains all pending events non-blockingly and reaps finished worker threads.
    pub fn drain_events(&mut self) -> Vec<PluginManagerEvent> {
        let mut out = Vec::new();
        while let Some(ev) = self.pending_events.pop_front() {
            out.push(ev);
        }

        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                InternalMessage::PendingSelection {
                    job_id,
                    selection,
                    candidates,
                } => {
                    let cancelled = self
                        .active_cancels
                        .get(&job_id)
                        .is_some_and(|flag| flag.load(Ordering::Acquire));
                    if cancelled {
                        self.active_cancels.remove(&job_id);
                        cleanup_dir(&selection.staging_dir);
                        cleanup_empty_staging_root(&self.plugins_dir);
                        out.push(PluginManagerEvent::Cancelled { job_id });
                    } else {
                        let event = PluginManagerEvent::SelectRepoPlugins {
                            job_id,
                            repo: selection.repo.clone(),
                            resolved_ref: selection.resolved_ref.clone(),
                            resolved_commit: selection.resolved_commit.clone(),
                            candidates,
                        };
                        self.pending_selections.insert(job_id, *selection);
                        out.push(event);
                    }
                }
                InternalMessage::Event(boxed_ev) => {
                    let ev = *boxed_ev;
                    match &ev {
                        PluginManagerEvent::Installed {
                            job_id,
                            record,
                            remaining_in_batch,
                            ..
                        } => {
                            self.lockfile.upsert(record.clone());
                            if *remaining_in_batch == 0 {
                                self.active_cancels.remove(job_id);
                            }
                        }
                        PluginManagerEvent::Cancelled { job_id }
                        | PluginManagerEvent::Failed { job_id, .. } => {
                            self.active_cancels.remove(job_id);
                        }
                        _ => {}
                    }
                    out.push(ev);
                }
            }
        }

        self.reap_finished_workers();
        out
    }

    fn reap_finished_workers(&mut self) {
        let mut i = 0;
        while i < self.workers.len() {
            if self.workers[i].is_finished() {
                let handle = self.workers.swap_remove(i);
                let _ = handle.join();
            } else {
                i += 1;
            }
        }
    }
}

impl Drop for PluginManager {
    fn drop(&mut self) {
        for flag in self.active_cancels.values() {
            flag.store(true, Ordering::Release);
        }
        self.update_cancel.store(true, Ordering::Release);

        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }

        for (_, pending) in self.pending_selections.drain() {
            cleanup_dir(&pending.staging_dir);
        }
        let staging_root = self.plugins_dir.join(STAGING_DIR_NAME);
        cleanup_dir(&staging_root);
    }
}

struct InstallWorkerArgs {
    job_id: u64,
    plugins_dir: PathBuf,
    bundled_ids: Arc<HashSet<String>>,
    github: GitHubDirectProvider,
    allow_http_for_test: bool,
    lockfile_io_lock: Arc<Mutex<()>>,
    tx: mpsc::Sender<InternalMessage>,
    cancel: Arc<AtomicBool>,
    artifact_host: AllowedHost,
    repo: String,
    candidates: Vec<(String, String)>,
    expected_sha256: Option<String>,
    homepage_url: String,
    target_subpath: Option<String>,
    existing_versions: HashMap<String, String>,
}

fn run_install_worker(args: InstallWorkerArgs) {
    let job_id = args.job_id;
    let staging_root = args.plugins_dir.join(STAGING_DIR_NAME);
    let staging_dir = staging_root.join(job_id.to_string());

    if let Err(err) =
        ensure_safe_dir(&args.plugins_dir).and_then(|()| ensure_safe_dir(&staging_dir))
    {
        cleanup_dir(&staging_dir);
        cleanup_empty_staging_root(&args.plugins_dir);
        send_event(
            &args.tx,
            PluginManagerEvent::Failed {
                job_id,
                error: err.to_string(),
            },
        );
        return;
    }

    let archive_path = staging_dir.join("archive.zip.part");
    let mut selected_dl = None;
    let multi_candidate = args.candidates.len() > 1;

    for (idx, (candidate_ref, candidate_url)) in args.candidates.iter().enumerate() {
        if args.cancel.load(Ordering::Acquire) {
            cleanup_dir(&staging_dir);
            cleanup_empty_staging_root(&args.plugins_dir);
            send_event(&args.tx, PluginManagerEvent::Cancelled { job_id });
            return;
        }
        send_event(
            &args.tx,
            PluginManagerEvent::Log {
                job_id,
                line: format!("Downloading {candidate_ref} from {}", args.repo),
            },
        );

        let tx_prog = args.tx.clone();
        let dl_res = download_archive(
            candidate_url,
            args.artifact_host,
            &archive_path,
            args.expected_sha256.as_deref(),
            &args.cancel,
            args.allow_http_for_test,
            &mut |downloaded_bytes, total_bytes| {
                send_event(
                    &tx_prog,
                    PluginManagerEvent::Progress {
                        job_id,
                        downloaded_bytes,
                        total_bytes,
                    },
                );
            },
        );

        match dl_res {
            Ok(downloaded) => {
                selected_dl = Some((candidate_ref.clone(), candidate_url.clone(), downloaded));
                break;
            }
            Err(PluginManagerError::Cancelled) => {
                cleanup_dir(&staging_dir);
                cleanup_empty_staging_root(&args.plugins_dir);
                send_event(&args.tx, PluginManagerEvent::Cancelled { job_id });
                return;
            }
            Err(PluginManagerError::NotFound(_)) if idx + 1 < args.candidates.len() => {
                send_event(
                    &args.tx,
                    PluginManagerEvent::Log {
                        job_id,
                        line: format!("{candidate_ref} returned HTTP 404; trying fallback branch"),
                    },
                );
                continue;
            }
            Err(PluginManagerError::NotFound(_)) => {
                if !multi_candidate {
                    cleanup_dir(&staging_dir);
                    cleanup_empty_staging_root(&args.plugins_dir);
                    send_event(
                        &args.tx,
                        PluginManagerEvent::Failed {
                            job_id,
                            error: format!(
                                "Branch '{candidate_ref}' not found on '{}' (only public GitHub repositories are supported).",
                                args.repo
                            ),
                        },
                    );
                    return;
                }
            }
            Err(err) => {
                cleanup_dir(&staging_dir);
                cleanup_empty_staging_root(&args.plugins_dir);
                send_event(
                    &args.tx,
                    PluginManagerEvent::Failed {
                        job_id,
                        error: err.to_string(),
                    },
                );
                return;
            }
        }
    }

    let Some((resolved_ref, asset_url, downloaded)) = selected_dl else {
        cleanup_dir(&staging_dir);
        cleanup_empty_staging_root(&args.plugins_dir);
        send_event(
            &args.tx,
            PluginManagerEvent::Failed {
                job_id,
                error: "Repository not found, private, or has neither a `main` nor `master` branch (only public GitHub repositories are supported).".to_owned(),
            },
        );
        return;
    };

    // Best-effort commit SHA lookup via Git Smart HTTP `info/refs` (zero REST API quota cost).
    let resolved_commit = args
        .github
        .fetch_branch_head_sha(&args.repo, &resolved_ref)
        .ok();

    send_event(&args.tx, PluginManagerEvent::Validating { job_id });
    send_event(
        &args.tx,
        PluginManagerEvent::Log {
            job_id,
            line: "Extracting and validating archive in .staging/".to_owned(),
        },
    );

    let discovered = extract_and_discover_archive(
        &downloaded.path,
        &staging_dir,
        &args.bundled_ids,
        Some(args.repo.as_str()),
        &args.cancel,
    );
    let _ = fs::remove_file(&downloaded.path);

    let discovered = match discovered {
        Ok(list) => list,
        Err(PluginManagerError::Cancelled) => {
            cleanup_dir(&staging_dir);
            cleanup_empty_staging_root(&args.plugins_dir);
            send_event(&args.tx, PluginManagerEvent::Cancelled { job_id });
            return;
        }
        Err(err) => {
            cleanup_dir(&staging_dir);
            cleanup_empty_staging_root(&args.plugins_dir);
            send_event(
                &args.tx,
                PluginManagerEvent::Failed {
                    job_id,
                    error: err.to_string(),
                },
            );
            return;
        }
    };

    if args.cancel.load(Ordering::Acquire) {
        cleanup_dir(&staging_dir);
        cleanup_empty_staging_root(&args.plugins_dir);
        send_event(&args.tx, PluginManagerEvent::Cancelled { job_id });
        return;
    }

    // Standalone (1 package) or targeted `[Update]` (`target_subpath.is_some()`): auto-complete.
    if args.target_subpath.is_some() || discovered.len() == 1 {
        let target_pkg = if let Some(ref wanted_subpath) = args.target_subpath {
            match discovered
                .into_iter()
                .find(|p| p.subpath.as_deref() == Some(wanted_subpath.as_str()))
            {
                Some(p) => p,
                None => {
                    cleanup_dir(&staging_dir);
                    cleanup_empty_staging_root(&args.plugins_dir);
                    send_event(
                        &args.tx,
                        PluginManagerEvent::Failed {
                            job_id,
                            error: format!(
                                "targeted plugin subpath \"{wanted_subpath}\" was not found in archive"
                            ),
                        },
                    );
                    return;
                }
            }
        } else {
            discovered.into_iter().next().expect("len == 1")
        };

        let staged_pkg = match into_staged_package(target_pkg) {
            Ok(pkg) => pkg,
            Err(err) => {
                cleanup_dir(&staging_dir);
                cleanup_empty_staging_root(&args.plugins_dir);
                send_event(
                    &args.tx,
                    PluginManagerEvent::Failed {
                        job_id,
                        error: err.to_string(),
                    },
                );
                return;
            }
        };

        send_event(&args.tx, PluginManagerEvent::Installing { job_id });
        let backup_dir = staging_root.join(format!("{job_id}.bak"));
        match commit_staged_package(
            &args.plugins_dir,
            &args.lockfile_io_lock,
            &staged_pkg,
            args.repo,
            resolved_ref,
            resolved_commit,
            asset_url,
            downloaded.sha256,
            args.homepage_url,
            &backup_dir,
        ) {
            Ok(committed) => {
                cleanup_dir(&staging_dir);
                cleanup_empty_staging_root(&args.plugins_dir);
                send_event(
                    &args.tx,
                    PluginManagerEvent::Installed {
                        job_id,
                        record: committed.record,
                        listing: committed.listing,
                        package_dir: committed.package_dir,
                        previous_version: committed.previous_version,
                        remaining_in_batch: 0,
                    },
                );
            }
            Err(err) => {
                cleanup_dir(&staging_dir);
                cleanup_empty_staging_root(&args.plugins_dir);
                send_event(
                    &args.tx,
                    PluginManagerEvent::Failed {
                        job_id,
                        error: err.to_string(),
                    },
                );
            }
        }
        return;
    }

    // Multi-plugin repo (2..=32 packages, target_subpath is None): emit SelectRepoPlugins.
    let mut candidates = Vec::with_capacity(discovered.len());
    let mut packages = BTreeMap::new();
    let mut first_err: Option<String> = None;

    for pkg in discovered {
        let subpath = pkg.subpath.clone().unwrap_or_else(|| pkg.id.clone());
        let previous_version = args.existing_versions.get(&pkg.id).cloned();
        match pkg.loaded {
            Ok(loaded) => {
                let listing = build_listing(
                    &loaded,
                    &pkg.package_dir,
                    args.repo.clone(),
                    Some(subpath.clone()),
                    resolved_ref.clone(),
                    resolved_commit.clone(),
                    asset_url.clone(),
                    downloaded.sha256.clone(),
                    &args.homepage_url,
                );
                let id = pkg.id.clone();
                packages.insert(
                    id.clone(),
                    StagedPackage {
                        id: id.clone(),
                        subpath: Some(subpath.clone()),
                        staged_dir: pkg.package_dir,
                        loaded,
                    },
                );
                candidates.push(RepoPluginCandidate {
                    id,
                    subpath,
                    result: Ok(listing),
                    previous_version,
                });
            }
            Err(err) => {
                let reason = err.to_string();
                if first_err.is_none() {
                    first_err = Some(reason.clone());
                }
                candidates.push(RepoPluginCandidate {
                    id: pkg.id,
                    subpath,
                    result: Err(reason),
                    previous_version,
                });
            }
        }
    }

    if packages.is_empty() {
        cleanup_dir(&staging_dir);
        cleanup_empty_staging_root(&args.plugins_dir);
        let detail = first_err.unwrap_or_else(|| "no valid plugins found".to_owned());
        send_event(
            &args.tx,
            PluginManagerEvent::Failed {
                job_id,
                error: format!("all plugins in repository failed validation: {detail}"),
            },
        );
        return;
    }

    if args.cancel.load(Ordering::Acquire) {
        cleanup_dir(&staging_dir);
        cleanup_empty_staging_root(&args.plugins_dir);
        send_event(&args.tx, PluginManagerEvent::Cancelled { job_id });
        return;
    }

    let _ = args.tx.send(InternalMessage::PendingSelection {
        job_id,
        selection: Box::new(PendingRepoSelection {
            staging_dir,
            repo: args.repo,
            resolved_ref,
            resolved_commit,
            asset_url,
            sha256: downloaded.sha256,
            homepage_url: args.homepage_url,
            packages,
        }),
        candidates,
    });
}

fn run_update_check_worker(
    github: GitHubDirectProvider,
    groups: Vec<UpdateGroup>,
    total_plugins: usize,
    cancel: Arc<AtomicBool>,
    tx: mpsc::Sender<InternalMessage>,
) {
    let queue = Mutex::new(VecDeque::from(groups));
    let completed = AtomicUsize::new(0);
    let rate_limited = AtomicBool::new(false);
    let worker_count = MAX_UPDATE_CHECK_CONCURRENCY.max(1);

    thread::scope(|scope| {
        for idx in 0..worker_count {
            let github_ref = &github;
            let queue_ref = &queue;
            let completed_ref = &completed;
            let rate_limited_ref = &rate_limited;
            let cancel_ref = &cancel;
            let tx_ref = &tx;
            let _ = thread::Builder::new()
                .name(format!("gc-plug-upd-{idx}"))
                .spawn_scoped(scope, move || loop {
                    if cancel_ref.load(Ordering::Acquire)
                        || rate_limited_ref.load(Ordering::Acquire)
                    {
                        break;
                    }
                    let next_group = {
                        let mut guard = queue_ref.lock().unwrap_or_else(|e| e.into_inner());
                        guard.pop_front()
                    };
                    let Some(group) = next_group else {
                        break;
                    };

                    let sha_result =
                        github_ref.fetch_branch_head_sha(&group.repo, &group.resolved_ref);

                    if matches!(sha_result, Err(PluginManagerError::RateLimited(_))) {
                        rate_limited_ref.store(true, Ordering::Release);
                    }

                    for entry in group.entries {
                        let item_res = match &sha_result {
                            Ok(latest_sha) => match &entry.source {
                                PluginSource::GitHost {
                                    resolved_commit,
                                    resolved_ref,
                                    ..
                                } => {
                                    if resolved_commit.as_deref() == Some(latest_sha.as_str()) {
                                        Ok(UpdateStatus::UpToDate)
                                    } else {
                                        Ok(UpdateStatus::UpdateAvailable {
                                            latest_ref: resolved_ref.clone(),
                                            latest_commit: Some(latest_sha.clone()),
                                            latest_version: None,
                                        })
                                    }
                                }
                                _ => Ok(UpdateStatus::UpToDate),
                            },
                            Err(err) => Err(err.to_string()),
                        };
                        send_event(
                            tx_ref,
                            PluginManagerEvent::UpdateCheckItem {
                                plugin_id: entry.plugin_id,
                                result: item_res,
                            },
                        );
                        let done = completed_ref.fetch_add(1, Ordering::AcqRel) + 1;
                        send_event(
                            tx_ref,
                            PluginManagerEvent::UpdateCheckProgress {
                                completed: done,
                                total: total_plugins,
                            },
                        );
                    }
                });
        }
    });

    send_event(
        &tx,
        PluginManagerEvent::UpdateCheckFinished {
            rate_limited: rate_limited.load(Ordering::Acquire),
        },
    );
}

fn into_staged_package(pkg: DiscoveredPackage) -> Result<StagedPackage, PluginManagerError> {
    let loaded = pkg.loaded?;
    Ok(StagedPackage {
        id: pkg.id,
        subpath: pkg.subpath,
        staged_dir: pkg.package_dir,
        loaded,
    })
}

struct CommittedPackage {
    record: InstalledPluginRecord,
    listing: PluginListing,
    package_dir: PathBuf,
    previous_version: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn commit_staged_package(
    plugins_dir: &Path,
    lockfile_io_lock: &Mutex<()>,
    pkg: &StagedPackage,
    repo: String,
    resolved_ref: String,
    resolved_commit: Option<String>,
    asset_url: String,
    sha256: String,
    homepage_url: String,
    backup_dir: &Path,
) -> Result<CommittedPackage, PluginManagerError> {
    ensure_safe_dir(plugins_dir)?;
    let dest_dir = plugins_dir.join(format!("{}.gcplug", pkg.id));
    reject_if_symlink(&dest_dir)?;
    reject_if_symlink(backup_dir)?;

    if backup_dir.exists() {
        cleanup_dir(backup_dir);
    }

    let had_existing = dest_dir.exists();
    if had_existing {
        if let Some(parent) = backup_dir.parent() {
            ensure_safe_dir(parent)?;
        }
        retry_transient_io(|| fs::rename(&dest_dir, backup_dir)).map_err(|err| {
            PluginManagerError::Io(format!(
                "failed to back up existing package {} to {}: {err}",
                dest_dir.display(),
                backup_dir.display()
            ))
        })?;
    }

    if let Err(err) = retry_transient_io(|| fs::rename(&pkg.staged_dir, &dest_dir)) {
        if had_existing {
            let _ = retry_transient_io(|| fs::rename(backup_dir, &dest_dir));
        }
        return Err(PluginManagerError::Io(format!(
            "failed to move staged package {} to {}: {err}",
            pkg.staged_dir.display(),
            dest_dir.display()
        )));
    }

    let source = PluginSource::GitHost {
        host: AllowedHost::GitHub,
        repo: repo.clone(),
        subpath: pkg.subpath.clone(),
        resolved_ref: resolved_ref.clone(),
        resolved_commit: resolved_commit.clone(),
        asset_url: asset_url.clone(),
        sha256: sha256.clone(),
    };

    let record = InstalledPluginRecord {
        id: pkg.id.clone(),
        version: pkg.loaded.manifest.version.clone(),
        name: pkg.loaded.manifest.name.clone(),
        publisher: pkg.loaded.manifest.publisher.clone(),
        released_at: pkg.loaded.manifest.released_at.clone(),
        description: pkg.loaded.manifest.description.clone(),
        source,
        signature: None,
        installed_at: utc_today_ymd(),
    };

    let previous_version = {
        let _guard = lockfile_io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut lock = match InstalledPluginsLockfile::load(plugins_dir) {
            Ok(l) => l,
            Err(err) => {
                rollback_swap(&dest_dir, backup_dir, had_existing);
                return Err(err);
            }
        };
        let prev = lock.get(&pkg.id).map(|rec| rec.version.clone());
        lock.upsert(record.clone());
        if let Err(err) = lock.save_atomic(plugins_dir) {
            rollback_swap(&dest_dir, backup_dir, had_existing);
            return Err(err);
        }
        prev
    };

    if had_existing {
        cleanup_dir(backup_dir);
    }

    let listing = build_listing(
        &pkg.loaded,
        &dest_dir,
        repo,
        pkg.subpath.clone(),
        resolved_ref,
        resolved_commit,
        asset_url,
        sha256,
        &homepage_url,
    );

    Ok(CommittedPackage {
        record,
        listing,
        package_dir: dest_dir,
        previous_version,
    })
}

fn rollback_swap(dest_dir: &Path, backup_dir: &Path, had_existing: bool) {
    let _ = retry_transient_io(|| fs::remove_dir_all(dest_dir));
    if had_existing {
        let _ = retry_transient_io(|| fs::rename(backup_dir, dest_dir));
    }
}

#[allow(clippy::too_many_arguments)]
fn build_listing(
    loaded: &LoadedPlugin,
    package_dir: &Path,
    repo: String,
    subpath: Option<String>,
    resolved_ref: String,
    resolved_commit: Option<String>,
    asset_url: String,
    sha256: String,
    homepage_url: &str,
) -> PluginListing {
    let manifest = &loaded.manifest;
    let owner = repo.split('/').next().unwrap_or("Community").to_owned();
    let sha256_prefix = (sha256.len() >= 8).then(|| sha256[..8].to_owned());
    let icon = manifest
        .icon
        .as_deref()
        .map(|rel| PluginIconRef::LocalFile(package_dir.join(rel)));

    PluginListing {
        id: manifest.id.clone(),
        name: manifest
            .name
            .clone()
            .unwrap_or_else(|| humanize_id(&manifest.id)),
        publisher: manifest.publisher.clone().unwrap_or(owner),
        version: manifest.version.clone(),
        released_at: manifest.released_at.clone(),
        description: manifest.description.clone().unwrap_or_default(),
        icon,
        homepage_url: manifest
            .homepage
            .clone()
            .or_else(|| Some(homepage_url.to_owned())),
        source: PluginSource::GitHost {
            host: AllowedHost::GitHub,
            repo,
            subpath,
            resolved_ref,
            resolved_commit,
            asset_url,
            sha256,
        },
        requires: manifest.requires.clone(),
        tier: if manifest.wasm.is_some() {
            PluginTier::Tier2Wasm
        } else {
            PluginTier::Tier1Declarative
        },
        verification: VerificationBadge::UnverifiedCommunity,
        sha256_prefix,
    }
}

fn humanize_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for (idx, word) in id.split(['-', '_', '.']).enumerate() {
        if word.is_empty() {
            continue;
        }
        if idx > 0 && !out.is_empty() {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            for up in first.to_uppercase() {
                out.push(up);
            }
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        id.to_owned()
    } else {
        out
    }
}

fn validate_uninstall_id(id: &str) -> Result<(), PluginManagerError> {
    if id.is_empty()
        || id.len() > 64
        || id.starts_with('.')
        || id.ends_with('.')
        || id.contains("..")
        || !id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        })
    {
        return Err(PluginManagerError::SelectionInvalid(format!(
            "invalid plugin id for uninstall: \"{id}\""
        )));
    }
    Ok(())
}

fn send_event(tx: &mpsc::Sender<InternalMessage>, event: PluginManagerEvent) {
    let _ = tx.send(InternalMessage::Event(Box::new(event)));
}

const TRANSIENT_IO_BACKOFF_MS: [u64; 6] = [25, 25, 50, 50, 100, 100];

/// Retries an I/O operation on transient `PermissionDenied` errors (e.g., Defender or search
/// indexer locks) with bounded backoff, failing immediately on all other error kinds.
pub(crate) fn retry_transient_io<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut attempt = 0;
    loop {
        match op() {
            Ok(val) => return Ok(val),
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    && attempt < TRANSIENT_IO_BACKOFF_MS.len() =>
            {
                thread::sleep(Duration::from_millis(TRANSIENT_IO_BACKOFF_MS[attempt]));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

fn cleanup_dir(path: &Path) {
    if path.exists() {
        let _ = retry_transient_io(|| fs::remove_dir_all(path));
    }
}

fn cleanup_empty_staging_root(plugins_dir: &Path) {
    let root = plugins_dir.join(STAGING_DIR_NAME);
    if let Ok(mut entries) = fs::read_dir(&root) {
        if entries.next().is_none() {
            let _ = fs::remove_dir(&root);
        }
    }
}

/// Returns current UTC date as `YYYY-MM-DD` (Howard Hinnant's `civil_from_days`).
fn utc_today_ymd() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::retry_transient_io;
    use std::io;

    #[test]
    fn retry_transient_io_recovers_from_permission_denied() {
        let mut calls = 0;
        let result = retry_transient_io(|| {
            calls += 1;
            if calls < 3 {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                Ok(42)
            }
        });
        assert_eq!(result.unwrap(), 42);
        assert_eq!(calls, 3);
    }

    #[test]
    fn retry_transient_io_stops_after_six_retries() {
        let mut calls = 0;
        let err = retry_transient_io::<()>(|| {
            calls += 1;
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(calls, 7);
    }

    #[test]
    fn retry_transient_io_fails_fast_on_not_found() {
        let mut calls = 0;
        let err = retry_transient_io::<()>(|| {
            calls += 1;
            Err(io::Error::from(io::ErrorKind::NotFound))
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert_eq!(calls, 1);
    }
}
