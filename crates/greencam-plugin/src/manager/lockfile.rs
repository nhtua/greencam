//! Installed plugins atomic lockfile (`<user_plugins_dir>/installed.toml`, `spec.md` §6.3A).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::catalog::{PluginManagerError, PluginSource};

/// Filename of the installed plugins lockfile inside the user plugins directory.
pub const LOCKFILE_NAME: &str = "installed.toml";

/// Subdirectory inside the user plugins directory used for download/extraction staging.
pub const STAGING_DIR_NAME: &str = ".staging";

/// Persistent record of one user-installed plugin in `installed.toml`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct InstalledPluginRecord {
    pub id: String,
    pub version: String,
    pub name: Option<String>,
    pub publisher: Option<String>,
    pub released_at: Option<String>,
    pub description: Option<String>,
    /// Single source of truth for provenance (`resolved_ref`/`resolved_version`, `subpath`, & `sha256`).
    pub source: PluginSource,
    /// Always `None` in v2.0; reserved for post-1.0 cryptographic signing (`03` OPEN-7).
    pub signature: Option<String>,
    /// Install date in UTC `YYYY-MM-DD` format.
    pub installed_at: String,
}

impl InstalledPluginRecord {
    /// Returns the recorded lowercase hex SHA-256 digest from [`Self::source`], if any.
    pub fn sha256(&self) -> Option<&str> {
        match &self.source {
            PluginSource::GitHost { sha256, .. } | PluginSource::Marketplace { sha256, .. } => {
                Some(sha256.as_str())
            }
            PluginSource::LocalPath { .. } => None,
        }
    }

    /// Returns the recorded ref or resolved version from [`Self::source`], if any.
    pub fn resolved_ref(&self) -> Option<&str> {
        match &self.source {
            PluginSource::GitHost { resolved_ref, .. } => Some(resolved_ref.as_str()),
            PluginSource::Marketplace {
                resolved_version, ..
            } => Some(resolved_version.as_str()),
            PluginSource::LocalPath { .. } => None,
        }
    }

    /// Returns the recorded repository subpath for multi-plugin or wrapped packages, if any.
    pub fn subpath(&self) -> Option<&str> {
        match &self.source {
            PluginSource::GitHost { subpath, .. } => subpath.as_deref(),
            PluginSource::LocalPath { .. } | PluginSource::Marketplace { .. } => None,
        }
    }

    /// Returns the recorded upstream commit SHA from [`Self::source`], if any.
    pub fn resolved_commit(&self) -> Option<&str> {
        match &self.source {
            PluginSource::GitHost {
                resolved_commit, ..
            } => resolved_commit.as_deref(),
            PluginSource::LocalPath { .. } | PluginSource::Marketplace { .. } => None,
        }
    }
}

/// Lockfile persisted atomically at `<user_plugins_dir>/installed.toml`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct InstalledPluginsLockfile {
    #[serde(default)]
    pub plugins: Vec<InstalledPluginRecord>,
}

impl InstalledPluginsLockfile {
    /// Loads `<plugins_dir>/installed.toml`. Returns an empty lockfile if it does not exist yet.
    /// Rejects symlinked or non-regular lockfiles.
    pub fn load(plugins_dir: &Path) -> Result<Self, PluginManagerError> {
        let path = plugins_dir.join(LOCKFILE_NAME);
        match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => {
                return Err(PluginManagerError::Lockfile(format!(
                    "failed to stat {}: {err}",
                    path.display()
                )));
            }
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(PluginManagerError::Lockfile(format!(
                        "refusing to read symlinked lockfile: {}",
                        path.display()
                    )));
                }
                if !meta.is_file() {
                    return Err(PluginManagerError::Lockfile(format!(
                        "lockfile is not a regular file: {}",
                        path.display()
                    )));
                }
            }
        }
        let raw = fs::read_to_string(&path).map_err(|err| {
            PluginManagerError::Lockfile(format!("failed to read {}: {err}", path.display()))
        })?;
        toml::from_str(&raw).map_err(|err| {
            PluginManagerError::Lockfile(format!("corrupt {}: {err}", path.display()))
        })
    }

    /// Persists `<plugins_dir>/installed.toml` atomically (`installed.toml.tmp` + `write_all` +
    /// `sync_all` + `rename`), rejecting symlinks on the directory, temp file, and destination.
    pub fn save_atomic(&self, plugins_dir: &Path) -> Result<(), PluginManagerError> {
        ensure_safe_dir(plugins_dir)?;
        let lockfile_path = plugins_dir.join(LOCKFILE_NAME);
        reject_if_symlink(&lockfile_path)?;

        let tmp_path = plugins_dir.join(format!("{LOCKFILE_NAME}.tmp"));
        reject_if_symlink(&tmp_path)?;

        let encoded = toml::to_string_pretty(self).map_err(|err| {
            PluginManagerError::Lockfile(format!("failed to serialize {LOCKFILE_NAME}: {err}"))
        })?;

        let mut tmp_file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|err| {
                PluginManagerError::Lockfile(format!(
                    "failed to create {}: {err}",
                    tmp_path.display()
                ))
            })?;
        if let Err(err) = tmp_file
            .write_all(encoded.as_bytes())
            .and_then(|()| tmp_file.sync_all())
        {
            drop(tmp_file);
            let _ = fs::remove_file(&tmp_path);
            return Err(PluginManagerError::Lockfile(format!(
                "failed to write {}: {err}",
                tmp_path.display()
            )));
        }
        drop(tmp_file);

        fs::rename(&tmp_path, &lockfile_path).map_err(|err| {
            let _ = fs::remove_file(&tmp_path);
            PluginManagerError::Lockfile(format!(
                "failed to replace {}: {err}",
                lockfile_path.display()
            ))
        })
    }

    /// Inserts or replaces a record matched by `record.id`.
    pub fn upsert(&mut self, record: InstalledPluginRecord) {
        if let Some(existing) = self.plugins.iter_mut().find(|p| p.id == record.id) {
            *existing = record;
        } else {
            self.plugins.push(record);
        }
    }

    /// Removes and returns the record matching `id`, if present.
    pub fn remove(&mut self, id: &str) -> Option<InstalledPluginRecord> {
        let pos = self.plugins.iter().position(|p| p.id == id)?;
        Some(self.plugins.remove(pos))
    }

    /// Looks up an installed plugin record by `id`.
    pub fn get(&self, id: &str) -> Option<&InstalledPluginRecord> {
        self.plugins.iter().find(|p| p.id == id)
    }
}

/// Resolves the OS user-data directory for GreenCam plugins (`<data_local_dir>/plugins`).
pub fn default_plugins_dir() -> Result<PathBuf, PluginManagerError> {
    let dirs = ProjectDirs::from(
        greencam_core::APP_DIRS_ID.0,
        greencam_core::APP_DIRS_ID.1,
        greencam_core::APP_DIRS_ID.2,
    )
    .ok_or_else(|| {
        PluginManagerError::Io(
            "could not determine OS application data directory for plugins".to_owned(),
        )
    })?;
    Ok(dirs.data_local_dir().join("plugins"))
}

/// Ensures `dir` exists, contains no `..` traversal, is not a symlink, and is a directory.
pub(crate) fn ensure_safe_dir(dir: &Path) -> Result<(), PluginManagerError> {
    if dir.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(PluginManagerError::Io(format!(
            "refusing directory path containing '..' traversal: {}",
            dir.display()
        )));
    }
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(PluginManagerError::Io(format!(
                    "refusing symlinked directory: {}",
                    dir.display()
                )));
            }
            if !meta.is_dir() {
                return Err(PluginManagerError::Io(format!(
                    "expected directory, found non-directory: {}",
                    dir.display()
                )));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => fs::create_dir_all(dir).map_err(|e| {
            PluginManagerError::Io(format!("failed to create {}: {e}", dir.display()))
        }),
        Err(err) => Err(PluginManagerError::Io(format!(
            "failed to stat directory {}: {err}",
            dir.display()
        ))),
    }
}

/// Fails if `path` exists and is a symlink. Missing paths are allowed.
pub(crate) fn reject_if_symlink(path: &Path) -> Result<(), PluginManagerError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(PluginManagerError::Lockfile(format!(
            "refusing symlinked path: {}",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(PluginManagerError::Io(format!(
            "failed to stat {}: {err}",
            path.display()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::AllowedHost;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "greencam-lockfile-test-{}-{n}-{tag}",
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

    fn sample_git_record(id: &str, version: &str, subpath: Option<&str>) -> InstalledPluginRecord {
        InstalledPluginRecord {
            id: id.to_owned(),
            version: version.to_owned(),
            name: Some("Neon Glow".to_owned()),
            publisher: Some("Acme".to_owned()),
            released_at: Some("2026-12-24".to_owned()),
            description: Some("Glow effect".to_owned()),
            source: PluginSource::GitHost {
                host: AllowedHost::GitHub,
                repo: "acme/glow".to_owned(),
                subpath: subpath.map(str::to_owned),
                resolved_ref: "refs/heads/main".to_owned(),
                resolved_commit: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
                asset_url: "https://github.com/acme/glow/archive/refs/heads/main.zip".to_owned(),
                sha256: "deadbeef".repeat(8),
            },
            signature: None,
            installed_at: "2026-12-24".to_owned(),
        }
    }

    #[test]
    fn lockfile_round_trip_upsert_remove_and_accessors() {
        let tmp = TempDir::new("roundtrip");
        let empty = InstalledPluginsLockfile::load(&tmp.0).unwrap();
        assert!(empty.plugins.is_empty());

        let mut lock = empty;
        let rec_a = sample_git_record("neon-glow", "1.0.0", Some("plugins/neon-glow.gcplug"));
        assert_eq!(rec_a.sha256(), Some("deadbeef".repeat(8).as_str()));
        assert_eq!(rec_a.resolved_ref(), Some("refs/heads/main"));
        assert_eq!(rec_a.subpath(), Some("plugins/neon-glow.gcplug"));
        assert_eq!(
            rec_a.resolved_commit(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );

        let rec_m = InstalledPluginRecord {
            id: "market-plugin".to_owned(),
            version: "2.1.0".to_owned(),
            name: None,
            publisher: None,
            released_at: None,
            description: None,
            source: PluginSource::Marketplace {
                endpoint: "https://market.example".to_owned(),
                listing_id: "market-plugin".to_owned(),
                channel: "stable".to_owned(),
                resolved_version: "2.1.0".to_owned(),
                download_url: "https://cdn.example/mp.zip".to_owned(),
                sha256: "12345678".repeat(8),
            },
            signature: None,
            installed_at: "2026-12-24".to_owned(),
        };
        assert_eq!(rec_m.resolved_ref(), Some("2.1.0"));
        assert_eq!(rec_m.subpath(), None);

        let rec_l = InstalledPluginRecord {
            id: "local-plugin".to_owned(),
            version: "0.1.0".to_owned(),
            name: None,
            publisher: None,
            released_at: None,
            description: None,
            source: PluginSource::LocalPath {
                path: PathBuf::from("/plugins/local-plugin.gcplug"),
            },
            signature: None,
            installed_at: "2026-12-24".to_owned(),
        };
        assert_eq!(rec_l.sha256(), None);
        assert_eq!(rec_l.resolved_ref(), None);
        assert_eq!(rec_l.subpath(), None);

        lock.upsert(rec_a);
        lock.upsert(rec_m);
        lock.upsert(rec_l);
        lock.save_atomic(&tmp.0).unwrap();
        assert!(!tmp.0.join("installed.toml.tmp").exists());

        let mut loaded = InstalledPluginsLockfile::load(&tmp.0).unwrap();
        assert_eq!(loaded, lock);
        assert_eq!(loaded.get("neon-glow").unwrap().version, "1.0.0");

        loaded.upsert(sample_git_record("neon-glow", "1.1.0", None));
        assert_eq!(loaded.plugins.len(), 3);
        assert_eq!(loaded.get("neon-glow").unwrap().version, "1.1.0");
        assert_eq!(loaded.get("neon-glow").unwrap().subpath(), None);

        assert!(loaded.remove("market-plugin").is_some());
        assert!(loaded.remove("missing").is_none());
        loaded.save_atomic(&tmp.0).unwrap();
        let reloaded = InstalledPluginsLockfile::load(&tmp.0).unwrap();
        assert_eq!(reloaded.plugins.len(), 2);
        assert!(reloaded.get("market-plugin").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn lockfile_rejects_symlinked_file_tmp_and_dir() {
        use std::os::unix::fs::symlink;

        let tmp = TempDir::new("symlinks");
        let outside = TempDir::new("outside");
        let target = outside.0.join("real.toml");
        fs::write(&target, "plugins = []\n").unwrap();

        // Symlinked installed.toml rejected on load and save.
        symlink(&target, tmp.0.join(LOCKFILE_NAME)).unwrap();
        assert!(matches!(
            InstalledPluginsLockfile::load(&tmp.0),
            Err(PluginManagerError::Lockfile(_))
        ));
        assert!(matches!(
            InstalledPluginsLockfile::default().save_atomic(&tmp.0),
            Err(PluginManagerError::Lockfile(_))
        ));
        fs::remove_file(tmp.0.join(LOCKFILE_NAME)).unwrap();

        // Symlinked installed.toml.tmp rejected on save.
        symlink(&target, tmp.0.join(format!("{LOCKFILE_NAME}.tmp"))).unwrap();
        assert!(matches!(
            InstalledPluginsLockfile::default().save_atomic(&tmp.0),
            Err(PluginManagerError::Lockfile(_))
        ));
        fs::remove_file(tmp.0.join(format!("{LOCKFILE_NAME}.tmp"))).unwrap();

        // Symlinked plugins directory rejected on save.
        let link_dir = tmp.0.join("linked_plugins");
        symlink(&outside.0, &link_dir).unwrap();
        assert!(InstalledPluginsLockfile::default()
            .save_atomic(&link_dir)
            .is_err());
    }

    #[test]
    fn default_plugins_dir_ends_with_plugins() {
        let dir = default_plugins_dir().unwrap();
        assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some("plugins"));
    }
}
