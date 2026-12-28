//! Safe HTTPS streaming download, manual redirect allowlist, and `.staging/` zip extraction
//! (`spec.md` §6.3B, `docs/plugin-developer-guide.md` §2.3).

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::catalog::{AllowedHost, PluginManagerError};
use crate::host::{LoadedPlugin, PluginRegistry};
use crate::manager::lockfile::{ensure_safe_dir, reject_if_symlink};
use crate::manager::retry_transient_io;
use crate::manifest::MAX_PLUGIN_ID_LEN;

/// Maximum compressed archive size (`32 MiB`).
pub const MAX_ARCHIVE_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum total uncompressed size across all archive entries (`64 MiB`).
pub const MAX_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum number of entries in a single repository zip archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 512;
/// Maximum number of plugins discovered inside a single repository archive.
pub const MAX_REPO_PLUGINS: usize = 32;
/// Maximum number of manual HTTP redirect hops permitted per download.
pub const MAX_REDIRECT_HOPS: usize = 5;

const CHUNK_SIZE: usize = 64 * 1024;
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(100);
const PROGRESS_MIN_BYTES: u64 = 256 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const EXTRACT_DIR_NAME: &str = "extracted";

/// Parsed and validated archive URL components.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedArchiveUrl {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub full_url: String,
}

/// Completed archive download metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadedArchive {
    pub path: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
}

/// One discovered plugin package inside an extracted repository archive.
#[derive(Clone, Debug)]
pub struct DiscoveredPackage {
    pub id: String,
    /// `None` for root standalone packages; `Some("<id>[.gcplug]")` or `Some("plugins/<id>[.gcplug]")`
    /// for folder / multi-plugin packages.
    pub subpath: Option<String>,
    /// Staged package directory (named `<id>.gcplug` for re-rooted root standalone packages).
    pub package_dir: PathBuf,
    /// Validation outcome from `PluginRegistry::load_package()` + bundled-ID collision guard.
    pub loaded: Result<LoadedPlugin, PluginManagerError>,
}

#[derive(Deserialize)]
struct ManifestIdOnly {
    id: String,
}

/// Exact lowercase HTTPS host allowlist scoped per [`AllowedHost`] (`spec.md` §6.2C).
pub fn allowed_hosts_for(host: AllowedHost) -> &'static [&'static str] {
    match host {
        AllowedHost::GitHub => &[
            "github.com",
            "codeload.github.com",
            "objects.githubusercontent.com",
            "release-assets.githubusercontent.com",
        ],
        AllowedHost::GitLab => &["gitlab.com"],
    }
}

/// Validates an archive download or redirect URL against HTTPS port-443 and the host-scoped
/// allowlist. Rejects IPv6 literals, userinfo, fragments, trailing-dot hostnames, control chars,
/// and non-443 ports. In test mode, plain HTTP is permitted strictly for loopback hosts.
pub fn validate_archive_url(
    url: &str,
    allowed_host: AllowedHost,
    allow_http_for_test: bool,
) -> Result<ValidatedArchiveUrl, PluginManagerError> {
    if url.is_empty()
        || url
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(PluginManagerError::InvalidUrl(
            "URL is empty or contains whitespace/control characters".to_owned(),
        ));
    }
    if url.contains('#') {
        return Err(PluginManagerError::InvalidUrl(
            "URL must not contain a fragment".to_owned(),
        ));
    }
    let (scheme_raw, rest) = url
        .split_once("://")
        .ok_or_else(|| PluginManagerError::InvalidUrl(format!("URL is missing scheme: '{url}'")))?;
    let scheme = scheme_raw.to_ascii_lowercase();

    let authority = match rest.find('/') {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    if authority.is_empty() || authority.contains('@') || authority.contains('?') {
        return Err(PluginManagerError::InvalidUrl(format!(
            "URL has invalid authority or embedded credentials: '{url}'"
        )));
    }
    if authority.contains('\\') {
        return Err(PluginManagerError::InvalidUrl(format!(
            "URL authority contains backslash: '{url}'"
        )));
    }

    let (host, port_opt) = parse_authority(authority, url)?;
    if host.ends_with('.') {
        return Err(PluginManagerError::InvalidUrl(format!(
            "trailing-dot hostname is rejected: '{host}'"
        )));
    }

    match scheme.as_str() {
        "https" => {
            if host.contains(':') {
                return Err(PluginManagerError::DisallowedHost(host));
            }
            let port = port_opt.unwrap_or(443);
            if port != 443 {
                return Err(PluginManagerError::InvalidUrl(format!(
                    "HTTPS URL must use port 443, got port {port}"
                )));
            }
            if !allowed_hosts_for(allowed_host).contains(&host.as_str()) {
                return Err(PluginManagerError::DisallowedHost(host));
            }
            Ok(ValidatedArchiveUrl {
                scheme,
                host,
                port,
                full_url: url.to_owned(),
            })
        }
        "http" => {
            if !allow_http_for_test {
                return Err(PluginManagerError::InvalidUrl(format!(
                    "plain HTTP URLs are rejected (HTTPS port 443 required): '{url}'"
                )));
            }
            if !is_loopback_host(&host) {
                return Err(PluginManagerError::DisallowedHost(host));
            }
            let port = port_opt.unwrap_or(80);
            Ok(ValidatedArchiveUrl {
                scheme,
                host,
                port,
                full_url: url.to_owned(),
            })
        }
        other => Err(PluginManagerError::InvalidUrl(format!(
            "unsupported URL scheme '{other}' (HTTPS required)"
        ))),
    }
}

/// Builds a `ureq 3.6` agent configured for manual redirect handling and non-throwing HTTP statuses.
pub(crate) fn build_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(READ_TIMEOUT))
        .build()
        .new_agent()
}

/// Streams an archive to `dest_path` using manual `<= 5`-hop host-scoped redirects, enforcing
/// [`MAX_ARCHIVE_BYTES`] mid-stream, computing SHA-256 incrementally, and removing `dest_path`
/// on any error or cancellation.
pub fn download_archive(
    url: &str,
    allowed_host: AllowedHost,
    dest_path: &Path,
    expected_sha256: Option<&str>,
    cancel: &AtomicBool,
    allow_http_for_test: bool,
    on_progress: &mut impl FnMut(u64, u64),
) -> Result<DownloadedArchive, PluginManagerError> {
    reject_if_symlink(dest_path)?;
    if let Some(parent) = dest_path.parent() {
        ensure_safe_dir(parent)?;
    }

    let agent = build_http_agent();
    let mut current_url = url.to_owned();
    let mut seen_https = false;
    let mut hop = 0usize;

    let mut response = loop {
        if cancel.load(Ordering::Acquire) {
            return Err(PluginManagerError::Cancelled);
        }
        let validated = validate_archive_url(&current_url, allowed_host, allow_http_for_test)?;
        if validated.scheme == "https" {
            seen_https = true;
        } else if seen_https {
            return Err(PluginManagerError::InvalidUrl(
                "HTTP downgrade across redirect is rejected".to_owned(),
            ));
        }

        let resp = agent
            .get(&validated.full_url)
            .call()
            .map_err(|err| PluginManagerError::Network(err.to_string()))?;

        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop >= MAX_REDIRECT_HOPS {
                return Err(PluginManagerError::TooManyRedirects(hop + 1));
            }
            let location = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    PluginManagerError::InvalidUrl(format!(
                        "redirect HTTP {status} missing valid Location header"
                    ))
                })?;
            let next_url = resolve_redirect_url(&validated, location)?;
            let next_validated =
                validate_archive_url(&next_url, allowed_host, allow_http_for_test)?;
            if seen_https && next_validated.scheme != "https" {
                return Err(PluginManagerError::InvalidUrl(
                    "HTTP downgrade across redirect is rejected".to_owned(),
                ));
            }
            current_url = next_url;
            hop += 1;
            continue;
        }
        if status == 404 {
            return Err(PluginManagerError::NotFound(format!(
                "archive not found (HTTP 404): {current_url}"
            )));
        }
        if status == 429 {
            return Err(PluginManagerError::RateLimited(
                "upstream returned HTTP 429 Too Many Requests".to_owned(),
            ));
        }
        if status != 200 {
            return Err(PluginManagerError::HttpStatus {
                status,
                message: format!("unexpected status downloading {current_url}"),
            });
        }
        break resp;
    };

    let content_length = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    if content_length > MAX_ARCHIVE_BYTES {
        return Err(PluginManagerError::ArchiveLimit(format!(
            "download Content-Length ({content_length} B) exceeds {MAX_ARCHIVE_BYTES} B limit"
        )));
    }

    let result = stream_response_to_file(
        &mut response,
        dest_path,
        content_length,
        expected_sha256,
        cancel,
        on_progress,
    );
    if result.is_err() {
        let _ = fs::remove_file(dest_path);
    }
    result
}

/// Safely extracts `archive_path` inside `staging_dir` (never calling `ZipArchive::extract()`),
/// validates all entry paths/modes/collisions before writing any byte to disk, strips a single
/// wrapper directory if present, discovers `1..=32` packages per `plugin-developer-guide.md` §2.3,
/// namespaces each package id host-side as `<owner>-<repo>-<internal_id>` when `repo` is `Some`
/// (M5b spec.md §6.3B — rewrites the staged manifest and renames the staged directory), re-roots
/// standalone packages into `<staging_dir>/<namespaced_id>.gcplug/`, and validates each package
/// via `PluginRegistry::load_package()` plus the `bundled_ids` collision guard.
pub fn extract_and_discover_archive(
    archive_path: &Path,
    staging_dir: &Path,
    bundled_ids: &HashSet<String>,
    repo: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Vec<DiscoveredPackage>, PluginManagerError> {
    if cancel.load(Ordering::Acquire) {
        return Err(PluginManagerError::Cancelled);
    }
    reject_if_symlink(archive_path)?;
    ensure_safe_dir(staging_dir)?;

    let extract_dir = staging_dir.join(EXTRACT_DIR_NAME);
    if extract_dir.exists() {
        let _ = retry_transient_io(|| fs::remove_dir_all(&extract_dir));
    }

    let entries = extract_zip_safe(archive_path, &extract_dir, cancel).inspect_err(|_| {
        let _ = retry_transient_io(|| fs::remove_dir_all(&extract_dir));
    })?;

    let result = discover_packages(
        &entries,
        &extract_dir,
        staging_dir,
        bundled_ids,
        repo,
        cancel,
    );
    if result.is_err() {
        let _ = retry_transient_io(|| fs::remove_dir_all(&extract_dir));
    }
    result
}

struct PlannedEntry {
    zip_index: usize,
    rel_parts: Vec<String>,
    is_dir: bool,
}

fn extract_zip_safe(
    archive_path: &Path,
    extract_dir: &Path,
    cancel: &AtomicBool,
) -> Result<Vec<(String, bool)>, PluginManagerError> {
    let meta = fs::metadata(archive_path).map_err(|err| {
        PluginManagerError::Io(format!("cannot stat {}: {err}", archive_path.display()))
    })?;
    if !meta.is_file() {
        return Err(PluginManagerError::ArchiveInvalid(format!(
            "archive is not a regular file: {}",
            archive_path.display()
        )));
    }
    if meta.len() > MAX_ARCHIVE_BYTES {
        return Err(PluginManagerError::ArchiveLimit(format!(
            "compressed archive is {} B, ceiling is {MAX_ARCHIVE_BYTES} B (32 MiB)",
            meta.len()
        )));
    }

    let file = File::open(archive_path).map_err(|err| {
        PluginManagerError::Io(format!("cannot open {}: {err}", archive_path.display()))
    })?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| PluginManagerError::ArchiveInvalid(format!("invalid zip archive: {err}")))?;

    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(PluginManagerError::ArchiveLimit(format!(
            "archive contains {} entries, ceiling is {MAX_ARCHIVE_ENTRIES}",
            archive.len()
        )));
    }

    // Phase 1: validate every entry's metadata BEFORE writing any byte to disk.
    let mut planned = Vec::with_capacity(archive.len());
    let mut seen_lower = HashSet::with_capacity(archive.len());
    let mut skipped_metadata = 0usize;
    for i in 0..archive.len() {
        if cancel.load(Ordering::Acquire) {
            return Err(PluginManagerError::Cancelled);
        }
        let entry = archive.by_index_raw(i).map_err(|err| {
            PluginManagerError::ArchiveInvalid(format!("cannot read zip entry {i}: {err}"))
        })?;
        let raw_name = entry
            .name()
            .map_err(|err| {
                PluginManagerError::ArchiveInvalid(format!("invalid zip entry {i} filename: {err}"))
            })?
            .into_owned();
        // OS metadata is never written, validated, or counted (M8 spec §8.4, PL-1, PL-2).
        if is_os_metadata_entry(&raw_name) {
            skipped_metadata += 1;
            continue;
        }
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170000;
            if !matches!(file_type, 0 | 0o100000 | 0o040000) {
                return Err(PluginManagerError::ArchiveInvalid(format!(
                    "forbidden entry file type (mode {mode:#o}) for \"{raw_name}\""
                )));
            }
        }
        if entry.is_symlink() {
            return Err(PluginManagerError::ArchiveInvalid(format!(
                "symlink entry rejected: \"{raw_name}\""
            )));
        }
        if entry.enclosed_name().is_none() {
            return Err(PluginManagerError::ArchiveInvalid(format!(
                "unsafe path in archive entry: \"{raw_name}\""
            )));
        }

        let rel_parts = validate_and_split_entry_path(&raw_name)?;
        if rel_parts.is_empty() {
            continue;
        }
        let norm_key = rel_parts.join("/");
        let lower_key = norm_key.to_ascii_lowercase();
        if !seen_lower.insert(lower_key) {
            return Err(PluginManagerError::ArchiveInvalid(format!(
                "duplicate or case-colliding archive entry: \"{raw_name}\""
            )));
        }
        let is_dir = entry.is_dir() || entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o040000);
        planned.push(PlannedEntry {
            zip_index: i,
            rel_parts,
            is_dir,
        });
    }

    if skipped_metadata > 0 {
        greencam_core::gc_debug!(
            greencam_core::LogChannel::Plugin,
            "plugin archive: skipped {skipped_metadata} OS metadata entries"
        );
    }

    // Detect single GitHub wrapper directory (`<repo>-<branch>/`). Preserve direct `plugins/`
    // or `<id>.gcplug/` roots so unwrapped repos keep their subpath intact.
    let strip_wrapper = detect_single_wrapper_dir(&planned);

    // Phase 2: bounded decompression to `extract_dir` (never trusts central-directory sizes).
    ensure_safe_dir(extract_dir)?;
    let mut total_uncompressed = 0u64;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut extracted = Vec::with_capacity(planned.len());

    for item in planned {
        if cancel.load(Ordering::Acquire) {
            return Err(PluginManagerError::Cancelled);
        }
        let stripped: &[String] = if strip_wrapper {
            if item.rel_parts.len() <= 1 {
                continue;
            }
            &item.rel_parts[1..]
        } else {
            &item.rel_parts[..]
        };

        let rel_path_str = stripped.join("/");
        let mut target = extract_dir.to_path_buf();
        for part in stripped {
            target.push(part);
        }

        if item.is_dir {
            fs::create_dir_all(&target).map_err(|err| {
                PluginManagerError::Io(format!("failed to create {}: {err}", target.display()))
            })?;
            extracted.push((rel_path_str, true));
            continue;
        }

        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                PluginManagerError::Io(format!("failed to create {}: {err}", parent.display()))
            })?;
        }

        let entry = archive.by_index(item.zip_index).map_err(|err| {
            PluginManagerError::ArchiveInvalid(format!(
                "cannot decompress entry \"{rel_path_str}\": {err}"
            ))
        })?;
        let remaining = MAX_UNCOMPRESSED_BYTES.saturating_sub(total_uncompressed);
        let mut limited = entry.take(remaining.saturating_add(1));

        let mut out = File::create(&target).map_err(|err| {
            PluginManagerError::Io(format!("failed to create {}: {err}", target.display()))
        })?;
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(PluginManagerError::Cancelled);
            }
            let read = limited.read(&mut buf).map_err(|err| {
                PluginManagerError::ArchiveInvalid(format!(
                    "decompression failed for \"{rel_path_str}\": {err}"
                ))
            })?;
            if read == 0 {
                break;
            }
            total_uncompressed = total_uncompressed.saturating_add(read as u64);
            if total_uncompressed > MAX_UNCOMPRESSED_BYTES {
                return Err(PluginManagerError::ArchiveLimit(format!(
                    "uncompressed archive exceeds {MAX_UNCOMPRESSED_BYTES} B (64 MiB) limit"
                )));
            }
            out.write_all(&buf[..read]).map_err(|err| {
                PluginManagerError::Io(format!("failed writing {}: {err}", target.display()))
            })?;
        }
        extracted.push((rel_path_str, false));
    }

    Ok(extracted)
}

fn discover_packages(
    entries: &[(String, bool)],
    extract_dir: &Path,
    staging_dir: &Path,
    bundled_ids: &HashSet<String>,
    repo: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Vec<DiscoveredPackage>, PluginManagerError> {
    let prefix = repo.map(namespace_prefix);
    let mut manifests: Vec<(Option<String>, String)> = Vec::new();
    let mut has_root_manifest = false;

    for (rel, is_dir) in entries {
        if *is_dir {
            continue;
        }
        let parts: Vec<&str> = rel.split('/').collect();
        if parts.last().copied() != Some("manifest.toml") {
            continue;
        }
        match parts.as_slice() {
            ["manifest.toml"] => {
                has_root_manifest = true;
                manifests.push((None, rel.clone()));
            }
            [dir, "manifest.toml"] => {
                manifests.push((Some((*dir).to_owned()), rel.clone()));
            }
            ["plugins", dir, "manifest.toml"] => {
                manifests.push((Some(format!("plugins/{dir}")), rel.clone()));
            }
            _ => {
                return Err(PluginManagerError::ArchiveInvalid(format!(
                    "manifest.toml at disallowed location \"{rel}\" (allowed: root, <id>[.gcplug]/, or plugins/<id>[.gcplug]/)"
                )));
            }
        }
    }

    if manifests.is_empty() {
        return Err(PluginManagerError::ArchiveInvalid(
            "no manifest.toml found in archive".to_owned(),
        ));
    }
    if has_root_manifest && manifests.len() > 1 {
        return Err(PluginManagerError::ArchiveInvalid(
            "archive mixes a root manifest.toml with nested manifests".to_owned(),
        ));
    }
    if manifests.len() > MAX_REPO_PLUGINS {
        return Err(PluginManagerError::ArchiveLimit(format!(
            "archive contains {} plugins, ceiling is {MAX_REPO_PLUGINS}",
            manifests.len()
        )));
    }

    // Root standalone repo: validate manifest id, apply the GitHub namespace,
    // and re-root into `<staging_dir>/<namespaced_id>.gcplug/`.
    if has_root_manifest {
        if cancel.load(Ordering::Acquire) {
            return Err(PluginManagerError::Cancelled);
        }
        let manifest_path = extract_dir.join("manifest.toml");
        let id = read_manifest_id(&manifest_path)?;
        if !is_safe_plugin_id(&id) {
            return Err(PluginManagerError::ManifestInvalid(format!(
                "invalid plugin id \"{id}\""
            )));
        }
        let namespaced = namespaced_id(prefix.as_deref(), &id);
        reject_overlong_namespaced_id(&namespaced, repo)?;
        let rerooted_dir = staging_dir.join(format!("{namespaced}.gcplug"));
        if rerooted_dir.exists() {
            let _ = retry_transient_io(|| fs::remove_dir_all(&rerooted_dir));
        }
        retry_transient_io(|| fs::rename(extract_dir, &rerooted_dir)).map_err(|err| {
            PluginManagerError::Io(format!(
                "failed to re-root standalone package to {}: {err}",
                rerooted_dir.display()
            ))
        })?;
        if namespaced != id {
            rewrite_manifest_id(&rerooted_dir.join("manifest.toml"), &namespaced)?;
        }
        let loaded = validate_candidate_dir(&rerooted_dir, &namespaced, bundled_ids);
        return Ok(vec![DiscoveredPackage {
            id: namespaced,
            subpath: None,
            package_dir: rerooted_dir,
            loaded,
        }]);
    }

    // Folder or multi-plugin pack: reject duplicate IDs across the repo, then
    // namespace, rename, and validate each sibling.
    let mut seen_ids = HashSet::with_capacity(manifests.len());
    let mut discovered = Vec::with_capacity(manifests.len());

    for (subpath_opt, manifest_rel) in manifests {
        if cancel.load(Ordering::Acquire) {
            return Err(PluginManagerError::Cancelled);
        }
        let subpath = subpath_opt.expect("non-root manifest has subpath");
        let pkg_dir = extract_dir.join(&subpath);
        let manifest_path = extract_dir.join(&manifest_rel);
        let fallback_id = subpath
            .rsplit('/')
            .next()
            .unwrap_or(&subpath)
            .strip_suffix(".gcplug")
            .unwrap_or_else(|| subpath.rsplit('/').next().unwrap_or(&subpath))
            .to_owned();

        let (id, staged_dir, loaded) = match read_manifest_id(&manifest_path) {
            Ok(parsed_id) => {
                let namespaced = namespaced_id(prefix.as_deref(), &parsed_id);
                if !seen_ids.insert(namespaced.clone()) {
                    return Err(PluginManagerError::ArchiveInvalid(format!(
                        "duplicate plugin id \"{namespaced}\" in repository archive"
                    )));
                }
                reject_overlong_namespaced_id(&namespaced, repo)?;
                let namespaced_dir = rename_staged_dir(&pkg_dir, &namespaced)?;
                if namespaced != parsed_id {
                    rewrite_manifest_id(&namespaced_dir.join("manifest.toml"), &namespaced)?;
                }
                let res = validate_candidate_dir(&namespaced_dir, &namespaced, bundled_ids);
                (namespaced, namespaced_dir, res)
            }
            Err(err) => (
                namespaced_id(prefix.as_deref(), &fallback_id),
                pkg_dir,
                Err(err),
            ),
        };

        discovered.push(DiscoveredPackage {
            id,
            subpath: Some(subpath),
            package_dir: staged_dir,
            loaded,
        });
    }

    discovered.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.subpath.cmp(&b.subpath)));
    Ok(discovered)
}

fn validate_candidate_dir(
    pkg_dir: &Path,
    id: &str,
    bundled_ids: &HashSet<String>,
) -> Result<LoadedPlugin, PluginManagerError> {
    if bundled_ids.contains(id) {
        return Err(PluginManagerError::BundledCollision(id.to_owned()));
    }
    PluginRegistry::load_package(pkg_dir)
        .map_err(|err| PluginManagerError::ManifestInvalid(err.to_string()))
}

/// GitHub namespacing (M5b spec.md §6.3B): `<lowercase owner>-<lowercase repo>-`
/// applied to every plugin id discovered from a GitHub-direct install.
fn namespace_prefix(repo: &str) -> String {
    format!("{}-", repo.to_lowercase().replace('/', "-"))
}

/// Applies `prefix` unless the id already carries it (double-prefix guard,
/// M5b spec.md §6.3B). The guard is a prefix heuristic: a crafted internal id
/// can impersonate another repo's namespace — accepted edge (see spec delta).
fn namespaced_id(prefix: Option<&str>, id: &str) -> String {
    match prefix {
        Some(p) if !id.starts_with(p) => format!("{p}{id}"),
        _ => id.to_owned(),
    }
}

fn reject_overlong_namespaced_id(id: &str, repo: Option<&str>) -> Result<(), PluginManagerError> {
    if id.len() > MAX_PLUGIN_ID_LEN {
        return Err(PluginManagerError::ManifestInvalid(format!(
            "namespaced plugin id \"{id}\" exceeds {MAX_PLUGIN_ID_LEN} chars; shorten the plugin id in the manifest{repo_note}",
            repo_note = match repo {
                Some(r) => format!(" for repo \"{r}\""),
                None => String::new(),
            }
        )));
    }
    Ok(())
}

/// Rewrites only the top-level `id` line in a staged manifest copy (line-based,
/// preserves comments and every other line); the source repo's manifest is never
/// touched (host-applied rewrite, M5b spec.md §6.3B).
fn rewrite_manifest_id(manifest_path: &Path, namespaced: &str) -> Result<(), PluginManagerError> {
    let raw = fs::read_to_string(manifest_path).map_err(|err| {
        PluginManagerError::Io(format!("failed to read {}: {err}", manifest_path.display()))
    })?;
    let mut out = String::with_capacity(raw.len() + namespaced.len());
    let mut rewrote = false;
    for line in raw.lines() {
        if !rewrote && line.starts_with("id") {
            out.push_str(&format!("id = \"{namespaced}\"\n"));
            rewrote = true;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if !rewrote {
        return Err(PluginManagerError::ManifestInvalid(format!(
            "manifest {} has no top-level id line to rewrite",
            manifest_path.display()
        )));
    }
    fs::write(manifest_path, out).map_err(|err| {
        PluginManagerError::Io(format!(
            "failed to rewrite {}: {err}",
            manifest_path.display()
        ))
    })
}

/// Renames a staged package directory to `<namespaced>.gcplug` (basename must
/// equal the manifest id — `validate_directory_name`, manifest.rs).
fn rename_staged_dir(dir: &Path, namespaced: &str) -> Result<PathBuf, PluginManagerError> {
    let new_dir = dir.with_file_name(format!("{namespaced}.gcplug"));
    if new_dir == dir {
        return Ok(new_dir);
    }
    if new_dir.exists() {
        let _ = retry_transient_io(|| fs::remove_dir_all(&new_dir));
    }
    retry_transient_io(|| fs::rename(dir, &new_dir)).map_err(|err| {
        PluginManagerError::Io(format!(
            "failed to rename staged package to {}: {err}",
            new_dir.display()
        ))
    })?;
    Ok(new_dir)
}

fn read_manifest_id(manifest_path: &Path) -> Result<String, PluginManagerError> {
    let raw = fs::read_to_string(manifest_path).map_err(|err| {
        PluginManagerError::ManifestInvalid(format!(
            "failed to read {}: {err}",
            manifest_path.display()
        ))
    })?;
    let parsed: ManifestIdOnly = toml::from_str(&raw).map_err(|err| {
        PluginManagerError::ManifestInvalid(format!("failed to parse manifest id: {err}"))
    })?;
    Ok(parsed.id)
}

fn is_safe_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_PLUGIN_ID_LEN
        && id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        })
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.contains("..")
}

/// True for macOS and Windows archive metadata: any `__MACOSX/` subtree, AppleDouble `._*`
/// files, `.DS_Store`, and case-insensitive `Thumbs.db` / `desktop.ini`. OS-blind: such entries
/// are skipped in archives from any OS. Skipped entries still count toward `MAX_ARCHIVE_ENTRIES`.
fn is_os_metadata_entry(raw: &str) -> bool {
    let trimmed = raw.trim_end_matches('/');
    let last = trimmed.rsplit('/').next().unwrap_or("");
    trimmed.split('/').any(|s| s == "__MACOSX")
        || last.starts_with("._")
        || last == ".DS_Store"
        || last.eq_ignore_ascii_case("Thumbs.db")
        || last.eq_ignore_ascii_case("desktop.ini")
}

fn detect_single_wrapper_dir(planned: &[PlannedEntry]) -> bool {
    let Some(first) = planned.first() else {
        return false;
    };
    let top = &first.rel_parts[0];
    if top == "plugins" || top.ends_with(".gcplug") {
        return false;
    }
    let mut has_nested = false;
    for item in planned {
        if item.rel_parts[0] != *top {
            return false;
        }
        if item.rel_parts.len() == 1 && !item.is_dir {
            return false;
        }
        if item.rel_parts.len() >= 2 {
            has_nested = true;
        }
    }
    has_nested
}

fn validate_and_split_entry_path(raw: &str) -> Result<Vec<String>, PluginManagerError> {
    if raw.is_empty() {
        return Err(PluginManagerError::ArchiveInvalid(
            "archive entry has empty path".to_owned(),
        ));
    }
    if raw.contains('\0') {
        return Err(PluginManagerError::ArchiveInvalid(format!(
            "archive entry contains NUL byte: \"{raw}\""
        )));
    }
    if raw.contains('\\') {
        return Err(PluginManagerError::ArchiveInvalid(format!(
            "archive entry contains backslash: \"{raw}\""
        )));
    }
    if raw.contains(':') {
        return Err(PluginManagerError::ArchiveInvalid(format!(
            "archive entry contains colon (drive/ADS forbidden): \"{raw}\""
        )));
    }
    if raw.starts_with('/') {
        return Err(PluginManagerError::ArchiveInvalid(format!(
            "archive entry uses absolute path: \"{raw}\""
        )));
    }

    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let mut parts = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(PluginManagerError::ArchiveInvalid(format!(
                "archive entry contains '..' traversal: \"{raw}\""
            )));
        }
        if is_windows_reserved_name(segment) {
            return Err(PluginManagerError::ArchiveInvalid(format!(
                "archive entry uses Windows reserved name \"{segment}\": \"{raw}\""
            )));
        }
        parts.push(segment.to_owned());
    }
    Ok(parts)
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let base = segment.split('.').next().unwrap_or(segment);
    let trimmed = base.trim_end_matches(' ');
    let upper = trimmed.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn stream_response_to_file(
    response: &mut ureq::http::Response<ureq::Body>,
    dest_path: &Path,
    content_length: u64,
    expected_sha256: Option<&str>,
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(u64, u64),
) -> Result<DownloadedArchive, PluginManagerError> {
    let mut out_file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dest_path)
        .map_err(|err| {
            PluginManagerError::Io(format!("failed to create {}: {err}", dest_path.display()))
        })?;

    let mut reader = response.body_mut().as_reader();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut total_bytes = 0u64;
    let mut last_emit_time = Instant::now();
    let mut last_emit_bytes = 0u64;

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(PluginManagerError::Cancelled);
        }
        let read = reader
            .read(&mut buf)
            .map_err(|err| PluginManagerError::Network(err.to_string()))?;
        if read == 0 {
            break;
        }
        if cancel.load(Ordering::Acquire) {
            return Err(PluginManagerError::Cancelled);
        }

        total_bytes = total_bytes.saturating_add(read as u64);
        if total_bytes > MAX_ARCHIVE_BYTES {
            return Err(PluginManagerError::ArchiveLimit(format!(
                "download exceeded {MAX_ARCHIVE_BYTES} B (32 MiB) limit"
            )));
        }

        hasher.update(&buf[..read]);
        out_file.write_all(&buf[..read]).map_err(|err| {
            PluginManagerError::Io(format!("failed writing {}: {err}", dest_path.display()))
        })?;

        let elapsed = last_emit_time.elapsed();
        let delta = total_bytes.saturating_sub(last_emit_bytes);
        if elapsed >= PROGRESS_MIN_INTERVAL || delta >= PROGRESS_MIN_BYTES {
            on_progress(total_bytes, content_length);
            last_emit_time = Instant::now();
            last_emit_bytes = total_bytes;
        }
    }

    if last_emit_bytes != total_bytes || total_bytes == 0 {
        on_progress(total_bytes, content_length);
    }
    out_file.sync_all().map_err(|err| {
        PluginManagerError::Io(format!("failed syncing {}: {err}", dest_path.display()))
    })?;

    let sha256 = hex_lower(&hasher.finalize());
    if let Some(expected) = expected_sha256 {
        let expected_lower = expected.to_ascii_lowercase();
        if sha256 != expected_lower {
            return Err(PluginManagerError::Sha256Mismatch {
                expected: expected_lower,
                actual: sha256,
            });
        }
    }

    Ok(DownloadedArchive {
        path: dest_path.to_path_buf(),
        sha256,
        size_bytes: total_bytes,
    })
}

fn resolve_redirect_url(
    base: &ValidatedArchiveUrl,
    location: &str,
) -> Result<String, PluginManagerError> {
    if location.is_empty()
        || location
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(PluginManagerError::InvalidUrl(
            "redirect Location header is empty or contains invalid characters".to_owned(),
        ));
    }
    if location.contains('#') {
        return Err(PluginManagerError::InvalidUrl(
            "redirect Location header must not contain a fragment".to_owned(),
        ));
    }
    if location.contains("://") {
        Ok(location.to_owned())
    } else if location.starts_with('/') && !location.starts_with("//") {
        let default_port = if base.scheme == "https" { 443 } else { 80 };
        let host_fmt = if base.host.contains(':') {
            format!("[{}]", base.host)
        } else {
            base.host.clone()
        };
        if base.port == default_port {
            Ok(format!("{}://{host_fmt}{location}", base.scheme))
        } else {
            Ok(format!(
                "{}://{host_fmt}:{}{location}",
                base.scheme, base.port
            ))
        }
    } else {
        Err(PluginManagerError::InvalidUrl(format!(
            "unsupported redirect Location: '{location}'"
        )))
    }
}

fn parse_authority(
    authority: &str,
    full_url: &str,
) -> Result<(String, Option<u16>), PluginManagerError> {
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let (ipv6, remainder) = after_bracket.split_once(']').ok_or_else(|| {
            PluginManagerError::InvalidUrl(format!("malformed IPv6 host in URL: '{full_url}'"))
        })?;
        if ipv6.is_empty() {
            return Err(PluginManagerError::InvalidUrl(format!(
                "empty IPv6 host in URL: '{full_url}'"
            )));
        }
        let port = if remainder.is_empty() {
            None
        } else if let Some(port_str) = remainder.strip_prefix(':') {
            Some(parse_port(port_str, full_url)?)
        } else {
            return Err(PluginManagerError::InvalidUrl(format!(
                "malformed IPv6 authority in URL: '{full_url}'"
            )));
        };
        Ok((ipv6.to_ascii_lowercase(), port))
    } else if let Some((host_raw, port_str)) = authority.rsplit_once(':') {
        if host_raw.is_empty() {
            return Err(PluginManagerError::InvalidUrl(format!(
                "empty host in URL: '{full_url}'"
            )));
        }
        Ok((
            host_raw.to_ascii_lowercase(),
            Some(parse_port(port_str, full_url)?),
        ))
    } else {
        Ok((authority.to_ascii_lowercase(), None))
    }
}

fn parse_port(port_str: &str, full_url: &str) -> Result<u16, PluginManagerError> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PluginManagerError::InvalidUrl(format!(
            "invalid port '{port_str}' in URL: '{full_url}'"
        )));
    }
    port_str.parse::<u16>().map_err(|_| {
        PluginManagerError::InvalidUrl(format!(
            "port out of range '{port_str}' in URL: '{full_url}'"
        ))
    })
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "::1")
}

/// Encodes `bytes` as lowercase ASCII hex.
pub(crate) fn hex_lower(bytes: &[u8]) -> String {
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
    use std::net::TcpListener;
    use std::sync::atomic::AtomicU64;
    use std::thread;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "greencam-archive-test-{}-{n}-{tag}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn overlay_manifest(id: &str) -> String {
        format!(
            "id = \"{id}\"\nversion = \"1.0.0\"\napi_version = 1\nkind = \"overlay\"\n\n[[assets]]\nname = \"dot\"\nkind = \"png\"\npath = \"assets/dot.png\"\n\n[[params]]\nname = \"asset\"\nkind = \"choice\"\nindex = 0\ndefault = 0\noptions = [\"dot\"]\n"
        )
    }

    type ZipEntrySpec<'a> = (&'a str, &'a [u8], Option<u32>);

    fn write_zip(path: &Path, files: &[ZipEntrySpec<'_>]) {
        let file = File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        for (name, data, mode) in files {
            let mut opts =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            if let Some(m) = mode {
                opts = opts.unix_permissions(*m);
            }
            if name.ends_with('/') {
                zip.add_directory(*name, opts).unwrap();
            } else {
                zip.start_file(*name, opts).unwrap();
                zip.write_all(data).unwrap();
            }
        }
        zip.finish().unwrap();
    }

    #[test]
    fn url_validation_enforces_https_allowlist_and_rejects_bad_forms() {
        for host in allowed_hosts_for(AllowedHost::GitHub) {
            assert!(validate_archive_url(
                &format!("https://{host}/owner/repo/archive/refs/heads/main.zip"),
                AllowedHost::GitHub,
                false
            )
            .is_ok());
            assert!(validate_archive_url(
                &format!("https://{host}:443/a.zip"),
                AllowedHost::GitHub,
                false
            )
            .is_ok());
        }
        // Cross-host GitLab denied for GitHub scope.
        assert!(matches!(
            validate_archive_url("https://gitlab.com/a/b.zip", AllowedHost::GitHub, false),
            Err(PluginManagerError::DisallowedHost(_))
        ));
        // Plain HTTP rejected in prod; non-443, IPv6, trailing dot, userinfo, fragment rejected.
        for bad in [
            "http://github.com/a/b.zip",
            "https://github.com:8443/a/b.zip",
            "https://github.com./a/b.zip",
            "https://user:pass@github.com/a/b.zip",
            "https://github.com/a/b.zip#frag",
            "https://[::1]/a/b.zip",
            "https://github.com/a\r\nb.zip",
            "https://github.com.evil.example/a.zip",
        ] {
            assert!(
                validate_archive_url(bad, AllowedHost::GitHub, false).is_err(),
                "expected rejection for {bad}"
            );
        }
        // Loopback allowed strictly in test mode.
        assert!(
            validate_archive_url("http://127.0.0.1:8080/a.zip", AllowedHost::GitHub, true).is_ok()
        );
        assert!(validate_archive_url("http://[::1]:8080/a.zip", AllowedHost::GitHub, true).is_ok());
        assert!(
            validate_archive_url("http://example.com/a.zip", AllowedHost::GitHub, true).is_err()
        );
    }

    #[test]
    fn download_archive_follows_redirects_caps_hops_and_checks_sha256() {
        let tmp = TempDir::new("dl");
        let body = b"hello-zip-bytes";
        let expected_sha = hex_lower(&Sha256::digest(body));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for _ in 0..8 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut req_buf = [0u8; 2048];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let resp = if first_line.contains("GET /start ") {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .into_bytes()
                } else if first_line.contains("GET /final ") {
                    let mut r = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    r.extend_from_slice(body);
                    r
                } else if first_line.contains("GET /loop ") {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr}/loop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .into_bytes()
                } else {
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec()
                };
                let _ = stream.write_all(&resp);
                let _ = stream.flush();
            }
        });

        let dest = tmp.0.join("ok.zip");
        let cancel = AtomicBool::new(false);
        let mut progress_calls = 0usize;
        let dl = download_archive(
            &format!("http://{addr}/start"),
            AllowedHost::GitHub,
            &dest,
            Some(&expected_sha),
            &cancel,
            true,
            &mut |_, _| progress_calls += 1,
        )
        .unwrap();
        assert_eq!(dl.sha256, expected_sha);
        assert_eq!(dl.size_bytes, body.len() as u64);
        assert!(progress_calls >= 1);

        // Redirect loop rejected after MAX_REDIRECT_HOPS.
        let loop_dest = tmp.0.join("loop.zip");
        let err = download_archive(
            &format!("http://{addr}/loop"),
            AllowedHost::GitHub,
            &loop_dest,
            None,
            &cancel,
            true,
            &mut |_, _| {},
        )
        .unwrap_err();
        assert!(matches!(err, PluginManagerError::TooManyRedirects(_)));
        assert!(!loop_dest.exists());

        let _ = server.join();
    }

    #[test]
    fn extract_rejects_zipslip_modes_reserved_names_collisions_and_entry_cap() {
        let tmp = TempDir::new("badzips");
        let cancel = AtomicBool::new(false);
        let bundled = HashSet::new();

        let bad_cases: &[(&str, &[ZipEntrySpec<'_>])] = &[
            ("traversal", &[("../evil.txt", b"x", None)]),
            ("abs", &[("/etc/passwd", b"x", None)]),
            ("backslash", &[("a\\b.txt", b"x", None)]),
            ("colon", &[("C:/evil.txt", b"x", None)]),
            ("ads", &[("file.txt:stream", b"x", None)]),
            ("nul", &[("a\0b.txt", b"x", None)]),
            ("reserved-con", &[("CON.txt", b"x", None)]),
            ("reserved-nul", &[("sub/nul", b"x", None)]),
            ("reserved-com1", &[("COM1.png", b"x", None)]),
            ("reserved-lpt9", &[("lpt9.wgsl", b"x", None)]),
            ("symlink", &[("link", b"target", Some(0o120777))]),
            ("fifo", &[("pipe", b"", Some(0o010644))]),
            (
                "dup-case",
                &[("Icon.png", b"1", None), ("icon.png", b"2", None)],
            ),
        ];

        for (label, entries) in bad_cases {
            let zip_path = tmp.0.join(format!("{label}.zip"));
            let staging = tmp.0.join(format!("staging-{label}"));
            write_zip(&zip_path, entries);
            let res = extract_and_discover_archive(&zip_path, &staging, &bundled, None, &cancel);
            assert!(
                matches!(res, Err(PluginManagerError::ArchiveInvalid(_))),
                "case {label} should fail with ArchiveInvalid, got {res:?}"
            );
            assert!(!staging.join(EXTRACT_DIR_NAME).exists());
        }

        // Crafted exact-duplicate entry (bypassing ZipWriter's duplicate filename check).
        let dup_zip = tmp.0.join("dup-exact.zip");
        write_zip(
            &dup_zip,
            &[("aaaa.txt", b"1", None), ("bbbb.txt", b"2", None)],
        );
        let mut raw = fs::read(&dup_zip).unwrap();
        let needle = b"bbbb.txt";
        let mut pos = 0;
        while let Some(idx) = raw[pos..].windows(needle.len()).position(|w| w == needle) {
            raw[pos + idx..pos + idx + needle.len()].copy_from_slice(b"aaaa.txt");
            pos += idx + needle.len();
        }
        fs::write(&dup_zip, raw).unwrap();
        let staging_dup = tmp.0.join("staging-dup-exact");
        assert!(matches!(
            extract_and_discover_archive(&dup_zip, &staging_dup, &bundled, None, &cancel),
            Err(PluginManagerError::ArchiveInvalid(_))
        ));

        // Entry count > MAX_ARCHIVE_ENTRIES rejected.
        let many_zip = tmp.0.join("many.zip");
        let file = File::create(&many_zip).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        for i in 0..=MAX_ARCHIVE_ENTRIES {
            zip.start_file(format!("f{i}.txt"), opts).unwrap();
            zip.write_all(b"x").unwrap();
        }
        zip.finish().unwrap();
        let staging_many = tmp.0.join("staging-many");
        assert!(matches!(
            extract_and_discover_archive(&many_zip, &staging_many, &bundled, None, &cancel),
            Err(PluginManagerError::ArchiveLimit(_))
        ));
    }

    #[test]
    fn extract_discovers_standalone_and_multi_plugin_layouts_and_rejects_invalid_shapes() {
        let tmp = TempDir::new("layouts");
        let cancel = AtomicBool::new(false);
        let bundled: HashSet<String> = ["tint-color".to_owned()].into_iter().collect();

        // 1. Wrapped root standalone -> strips wrapper, re-roots to <id>.gcplug, subpath = None.
        let z_root = tmp.0.join("root.zip");
        let s_root = tmp.0.join("staging-root");
        let m_alpha = overlay_manifest("alpha");
        write_zip(
            &z_root,
            &[
                ("alpha-main/manifest.toml", m_alpha.as_bytes(), None),
                ("alpha-main/assets/dot.png", b"\x89PNG\r\n\x1a\n", None),
                ("alpha-main/README.md", b"hi", None),
            ],
        );
        let found =
            extract_and_discover_archive(&z_root, &s_root, &bundled, None, &cancel).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "alpha");
        assert_eq!(found[0].subpath, None);
        assert!(found[0].package_dir.ends_with("alpha.gcplug"));
        assert!(found[0].loaded.is_ok());

        // 2. Multi-plugin under `plugins/` without wrapper/README + 1 bundled collision.
        let z_multi = tmp.0.join("multi.zip");
        let s_multi = tmp.0.join("staging-multi");
        let m_beta = overlay_manifest("beta");
        let m_tint = overlay_manifest("tint-color");
        write_zip(
            &z_multi,
            &[
                ("plugins/beta.gcplug/manifest.toml", m_beta.as_bytes(), None),
                (
                    "plugins/beta.gcplug/assets/dot.png",
                    b"\x89PNG\r\n\x1a\n",
                    None,
                ),
                (
                    "plugins/tint-color.gcplug/manifest.toml",
                    m_tint.as_bytes(),
                    None,
                ),
                (
                    "plugins/tint-color.gcplug/assets/dot.png",
                    b"\x89PNG\r\n\x1a\n",
                    None,
                ),
            ],
        );
        let multi =
            extract_and_discover_archive(&z_multi, &s_multi, &bundled, None, &cancel).unwrap();
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].id, "beta");
        assert_eq!(multi[0].subpath.as_deref(), Some("plugins/beta.gcplug"));
        assert!(multi[0].loaded.is_ok());
        assert_eq!(multi[1].id, "tint-color");
        assert!(matches!(
            multi[1].loaded,
            Err(PluginManagerError::BundledCollision(_))
        ));

        // 3. Flat depth-1 folder layout (`gamma.gcplug/manifest.toml`).
        let z_flat = tmp.0.join("flat.zip");
        let s_flat = tmp.0.join("staging-flat");
        let m_gamma = overlay_manifest("gamma");
        write_zip(
            &z_flat,
            &[
                ("gamma.gcplug/manifest.toml", m_gamma.as_bytes(), None),
                ("gamma.gcplug/assets/dot.png", b"\x89PNG\r\n\x1a\n", None),
            ],
        );
        let flat = extract_and_discover_archive(&z_flat, &s_flat, &bundled, None, &cancel).unwrap();
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].subpath.as_deref(), Some("gamma.gcplug"));
        assert!(flat[0].loaded.is_ok());

        // 4. Reject 0 manifests, mixed root+nested, out-of-location, duplicate IDs, >32 plugins.
        let z_empty = tmp.0.join("empty.zip");
        write_zip(&z_empty, &[("README.md", b"no plugin", None)]);
        assert!(matches!(
            extract_and_discover_archive(&z_empty, &tmp.0.join("s-empty"), &bundled, None, &cancel),
            Err(PluginManagerError::ArchiveInvalid(_))
        ));

        let z_mixed = tmp.0.join("mixed.zip");
        write_zip(
            &z_mixed,
            &[
                ("manifest.toml", m_alpha.as_bytes(), None),
                ("beta.gcplug/manifest.toml", m_beta.as_bytes(), None),
            ],
        );
        assert!(matches!(
            extract_and_discover_archive(&z_mixed, &tmp.0.join("s-mixed"), &bundled, None, &cancel),
            Err(PluginManagerError::ArchiveInvalid(_))
        ));

        let z_oob = tmp.0.join("oob.zip");
        write_zip(
            &z_oob,
            &[
                ("docs/example/manifest.toml", m_alpha.as_bytes(), None),
                ("README.md", b"x", None),
            ],
        );
        assert!(matches!(
            extract_and_discover_archive(&z_oob, &tmp.0.join("s-oob"), &bundled, None, &cancel),
            Err(PluginManagerError::ArchiveInvalid(_))
        ));

        let z_dupid = tmp.0.join("dupid.zip");
        write_zip(
            &z_dupid,
            &[
                ("plugins/a.gcplug/manifest.toml", m_alpha.as_bytes(), None),
                ("plugins/b.gcplug/manifest.toml", m_alpha.as_bytes(), None),
            ],
        );
        assert!(matches!(
            extract_and_discover_archive(&z_dupid, &tmp.0.join("s-dupid"), &bundled, None, &cancel),
            Err(PluginManagerError::ArchiveInvalid(_))
        ));

        let z_33 = tmp.0.join("33.zip");
        let file = File::create(&z_33).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        for i in 0..=MAX_REPO_PLUGINS {
            let id = format!("p{i}");
            let m = overlay_manifest(&id);
            zip.start_file(format!("plugins/{id}.gcplug/manifest.toml"), opts)
                .unwrap();
            zip.write_all(m.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        assert!(matches!(
            extract_and_discover_archive(&z_33, &tmp.0.join("s-33"), &bundled, None, &cancel),
            Err(PluginManagerError::ArchiveLimit(_))
        ));
    }

    #[test]
    fn github_namespacing_rewrites_ids_dirs_and_skips_existing_prefix() {
        let tmp = TempDir::new("namespace");
        let cancel = AtomicBool::new(false);
        let bundled: HashSet<String> = HashSet::new();

        // 1. Root standalone: id namespaced, dir re-rooted to the namespaced
        //    basename, manifest id rewritten, unrelated lines (comments) preserved.
        let z_root = tmp.0.join("ns-root.zip");
        let s_root = tmp.0.join("staging-ns-root");
        let m_neon = format!("# kept comment\n{}", overlay_manifest("neon"));
        write_zip(
            &z_root,
            &[
                ("repo-main/manifest.toml", m_neon.as_bytes(), None),
                ("repo-main/assets/dot.png", b"\x89PNG\r\n\x1a\n", None),
            ],
        );
        let found =
            extract_and_discover_archive(&z_root, &s_root, &bundled, Some("acme/repo"), &cancel)
                .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "acme-repo-neon");
        assert_eq!(found[0].subpath, None);
        assert!(found[0].package_dir.ends_with("acme-repo-neon.gcplug"));
        assert!(found[0].loaded.is_ok());
        let staged_manifest =
            fs::read_to_string(found[0].package_dir.join("manifest.toml")).unwrap();
        assert!(
            staged_manifest.contains("id = \"acme-repo-neon\""),
            "{staged_manifest}"
        );
        assert!(
            staged_manifest.starts_with("# kept comment"),
            "{staged_manifest}"
        );

        // 2. Multi-plugin pack: staged dirs renamed to namespaced basenames,
        //    recorded subpaths stay repo-relative, ids namespaced.
        let z_multi = tmp.0.join("ns-multi.zip");
        let s_multi = tmp.0.join("staging-ns-multi");
        write_zip(
            &z_multi,
            &[
                (
                    "plugins/a.gcplug/manifest.toml",
                    overlay_manifest("a").as_bytes(),
                    None,
                ),
                (
                    "plugins/a.gcplug/assets/dot.png",
                    b"\x89PNG\r\n\x1a\n",
                    None,
                ),
                (
                    "plugins/b.gcplug/manifest.toml",
                    overlay_manifest("b").as_bytes(),
                    None,
                ),
                (
                    "plugins/b.gcplug/assets/dot.png",
                    b"\x89PNG\r\n\x1a\n",
                    None,
                ),
            ],
        );
        let multi =
            extract_and_discover_archive(&z_multi, &s_multi, &bundled, Some("acme/pack"), &cancel)
                .unwrap();
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].id, "acme-pack-a");
        assert_eq!(multi[0].subpath.as_deref(), Some("plugins/a.gcplug"));
        assert!(multi[0].package_dir.ends_with("acme-pack-a.gcplug"));
        assert!(multi[0].loaded.is_ok());
        assert_eq!(multi[1].id, "acme-pack-b");
        assert!(multi[1].loaded.is_ok());

        // 3. Double-prefix guard: manifest id already starts with
        //    `<owner>-<repo>-` -> no rewrite, no doubling.
        let z_guard = tmp.0.join("ns-guard.zip");
        let s_guard = tmp.0.join("staging-ns-guard");
        write_zip(
            &z_guard,
            &[
                (
                    "manifest.toml",
                    overlay_manifest("acme-repo-neon").as_bytes(),
                    None,
                ),
                ("assets/dot.png", b"\x89PNG\r\n\x1a\n", None),
            ],
        );
        let guard =
            extract_and_discover_archive(&z_guard, &s_guard, &bundled, Some("acme/repo"), &cancel)
                .unwrap();
        assert_eq!(guard[0].id, "acme-repo-neon");
        let guard_manifest =
            fs::read_to_string(guard[0].package_dir.join("manifest.toml")).unwrap();
        assert!(
            guard_manifest.contains("id = \"acme-repo-neon\""),
            "{guard_manifest}"
        );
        assert!(
            !guard_manifest.contains("acme-repo-acme-repo"),
            "{guard_manifest}"
        );

        // 4. Owner/repo case is normalized (GitHub is case-insensitive; ids are
        //    lowercase-only).
        let z_case = tmp.0.join("ns-case.zip");
        let s_case = tmp.0.join("staging-ns-case");
        write_zip(
            &z_case,
            &[
                ("manifest.toml", overlay_manifest("neon").as_bytes(), None),
                ("assets/dot.png", b"\x89PNG\r\n\x1a\n", None),
            ],
        );
        let case =
            extract_and_discover_archive(&z_case, &s_case, &bundled, Some("Acme/Repo"), &cancel)
                .unwrap();
        assert_eq!(case[0].id, "acme-repo-neon");

        // 5. No repo context -> flat ids (offline layout tests).
        let z_flat = tmp.0.join("ns-flat.zip");
        let s_flat = tmp.0.join("staging-ns-flat");
        write_zip(
            &z_flat,
            &[
                ("manifest.toml", overlay_manifest("neon").as_bytes(), None),
                ("assets/dot.png", b"\x89PNG\r\n\x1a\n", None),
            ],
        );
        let flat = extract_and_discover_archive(&z_flat, &s_flat, &bundled, None, &cancel).unwrap();
        assert_eq!(flat[0].id, "neon");

        // 6. Namespaced composite over MAX_PLUGIN_ID_LEN is rejected with an
        //    actionable error and staging is cleaned.
        let z_long = tmp.0.join("ns-long.zip");
        let s_long = tmp.0.join("staging-ns-long");
        let long_id = "a".repeat(120);
        write_zip(
            &z_long,
            &[
                ("manifest.toml", overlay_manifest(&long_id).as_bytes(), None),
                ("assets/dot.png", b"\x89PNG\r\n\x1a\n", None),
            ],
        );
        let err =
            extract_and_discover_archive(&z_long, &s_long, &bundled, Some("acme/repo"), &cancel)
                .unwrap_err();
        assert!(
            matches!(err, PluginManagerError::ManifestInvalid(_)),
            "expected ManifestInvalid, got {err:?}"
        );
        assert!(!s_long.join(EXTRACT_DIR_NAME).exists());
    }

    fn collect_names(dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            out.push(path.file_name().unwrap().to_string_lossy().into_owned());
            if path.is_dir() {
                collect_names(&path, out);
            }
        }
    }

    #[test]
    fn archive_skips_macos_metadata() {
        let tmp = TempDir::new("macos-meta");
        let zip_path = tmp.0.join("finder.zip");
        let staging = tmp.0.join("staging-finder");
        let manifest = overlay_manifest("alpha");
        let file = File::create(&zip_path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in [
            ("manifest.toml", manifest.as_bytes()),
            ("assets/dot.png", b"\x89PNG\r\n\x1a\n".as_slice()),
            ("._manifest.toml", b"appledouble".as_slice()),
            (".DS_Store", b"dsstore".as_slice()),
            ("assets/.DS_Store", b"dsstore".as_slice()),
            ("__MACOSX/._manifest.toml", b"appledouble".as_slice()),
            ("__MACOSX/assets/._dot.png", b"appledouble".as_slice()),
        ] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        // Metadata over the uncompressed cap: would fail with ArchiveLimit if it were counted.
        zip.start_file("__MACOSX/._big.bin", opts).unwrap();
        let chunk = vec![0u8; 1024 * 1024];
        for _ in 0..65 {
            zip.write_all(&chunk).unwrap();
        }
        zip.finish().unwrap();

        let found = extract_and_discover_archive(
            &zip_path,
            &staging,
            &HashSet::new(),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "alpha");
        assert!(found[0].loaded.is_ok());
        assert!(found[0].package_dir.join("manifest.toml").is_file());
        assert!(found[0].package_dir.join("assets/dot.png").is_file());

        let mut names = Vec::new();
        collect_names(&staging, &mut names);
        for name in &names {
            assert!(
                name != "__MACOSX" && name != ".DS_Store" && !name.starts_with("._"),
                "macOS metadata installed: {name} in {names:?}"
            );
        }
    }

    #[test]
    fn archive_skips_macos_metadata_in_finder_folder_zip() {
        let tmp = TempDir::new("finder-folder");
        let zip_path = tmp.0.join("finder-folder.zip");
        let staging = tmp.0.join("staging-finder-folder");
        let manifest = overlay_manifest("alpha");
        write_zip(
            &zip_path,
            &[
                ("alpha/", b"", None),
                ("alpha/manifest.toml", manifest.as_bytes(), None),
                ("alpha/assets/dot.png", b"\x89PNG\r\n\x1a\n", None),
                ("alpha/assets/not__MACOSX/x.png", b"keep", None),
                ("alpha/assets/a._b.png", b"keep", None),
                ("__MACOSX/", b"", None),
                ("__MACOSX/alpha/", b"", None),
                ("__MACOSX/alpha/._manifest.toml", b"appledouble", None),
            ],
        );

        let found = extract_and_discover_archive(
            &zip_path,
            &staging,
            &HashSet::new(),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        // `__MACOSX/` is skipped, so `alpha/` is the single wrapper and is stripped.
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "alpha");
        assert_eq!(found[0].subpath, None);
        assert!(found[0].loaded.is_ok());
        let pkg = &found[0].package_dir;
        assert!(pkg.join("manifest.toml").is_file());
        // Names that only resemble metadata are kept.
        assert!(pkg.join("assets/not__MACOSX/x.png").is_file());
        assert!(pkg.join("assets/a._b.png").is_file());

        let mut names = Vec::new();
        collect_names(&staging, &mut names);
        assert!(
            !names.iter().any(|n| n == "__MACOSX" || n.starts_with("._")),
            "macOS metadata installed: {names:?}"
        );
    }

    #[test]
    fn archive_skips_windows_metadata_case_insensitive() {
        assert!(is_os_metadata_entry("Thumbs.db"));
        assert!(is_os_metadata_entry("assets/THUMBS.DB"));
        assert!(is_os_metadata_entry("sub/thumbs.db"));
        assert!(is_os_metadata_entry("desktop.ini"));
        assert!(is_os_metadata_entry("assets/Desktop.INI"));
        assert!(is_os_metadata_entry("DESKTOP.ini"));
        assert!(!is_os_metadata_entry("assets/my_desktop.ini"));
        assert!(!is_os_metadata_entry("assets/thumbs.db.png"));

        let tmp = TempDir::new("windows-meta");
        let zip_path = tmp.0.join("explorer.zip");
        let staging = tmp.0.join("staging-explorer");
        let manifest = overlay_manifest("alpha");
        write_zip(
            &zip_path,
            &[
                ("manifest.toml", manifest.as_bytes(), None),
                ("assets/dot.png", b"\x89PNG\r\n\x1a\n", None),
                ("Thumbs.db", b"thumbcache", None),
                ("assets/THUMBS.DB", b"thumbcache", None),
                ("desktop.ini", b"[.ShellClassInfo]", None),
                ("assets/Desktop.INI", b"[.ShellClassInfo]", None),
                ("assets/my_desktop.ini", b"keep", None),
                ("assets/thumbs.db.png", b"keep", None),
            ],
        );

        let found = extract_and_discover_archive(
            &zip_path,
            &staging,
            &HashSet::new(),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "alpha");
        assert!(found[0].loaded.is_ok());
        let pkg = &found[0].package_dir;
        assert!(pkg.join("manifest.toml").is_file());
        assert!(pkg.join("assets/dot.png").is_file());
        assert!(pkg.join("assets/my_desktop.ini").is_file());
        assert!(pkg.join("assets/thumbs.db.png").is_file());

        let mut names = Vec::new();
        collect_names(&staging, &mut names);
        for name in &names {
            assert!(
                !name.eq_ignore_ascii_case("Thumbs.db")
                    && !name.eq_ignore_ascii_case("desktop.ini"),
                "Windows metadata installed: {name} in {names:?}"
            );
        }
    }

    #[test]
    fn extract_enforces_uncompressed_byte_cap_on_compressible_payload() {
        let tmp = TempDir::new("bomb");
        let zip_path = tmp.0.join("bomb.zip");
        let staging = tmp.0.join("staging-bomb");
        let file = File::create(&zip_path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("zeros.bin", opts).unwrap();
        // Write 65 MiB of zeros (compresses to ~64 KiB, well under MAX_ARCHIVE_BYTES).
        let chunk = vec![0u8; 1024 * 1024];
        for _ in 0..65 {
            zip.write_all(&chunk).unwrap();
        }
        zip.finish().unwrap();
        assert!(fs::metadata(&zip_path).unwrap().len() < 1024 * 1024);

        let err = extract_and_discover_archive(
            &zip_path,
            &staging,
            &HashSet::new(),
            None,
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(matches!(err, PluginManagerError::ArchiveLimit(_)));
        assert!(!staging.join(EXTRACT_DIR_NAME).exists());
    }
}
