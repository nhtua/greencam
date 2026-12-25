//! Extensible multi-source catalog architecture (`spec.md` §6.2).
//!
//! Runtime modules (`host`, `lint`, `manifest`, `state`, `uniform`) stay
//! 100% network-blind and never import from `catalog` or `manager`.

pub mod github_direct;
pub mod marketplace;

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::state::PluginTier;

/// Serde mirror for `PluginTier` so `state.rs` remains free of wire derives.
#[derive(Serialize, Deserialize)]
#[serde(remote = "PluginTier", rename_all = "snake_case")]
enum PluginTierDef {
    Tier1Declarative,
    Tier2Wasm,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllowedHost {
    GitHub,
    GitLab,
}

/// Extensible provenance recorded in `installed.toml` (`03` §12, AM-35).
/// Tagged on `kind` so future sources add variants without breaking existing lockfiles.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginSource {
    LocalPath {
        path: PathBuf,
    },
    GitHost {
        host: AllowedHost,
        repo: String,
        #[serde(default)]
        subpath: Option<String>,
        resolved_ref: String,
        #[serde(default)]
        resolved_commit: Option<String>,
        asset_url: String,
        sha256: String,
    },
    /// Prepared for the future Marketplace backend API (`Verified`).
    Marketplace {
        endpoint: String,
        listing_id: String,
        channel: String,
        resolved_version: String,
        download_url: String,
        sha256: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Installed,
    Marketplace,
    GitHubDirect,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationBadge {
    Bundled,
    VerifiedMarketplace,
    UnverifiedCommunity,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum PluginIconRef {
    LocalFile(PathBuf),
    RemoteHttps(String),
}

/// Unified detailed plugin item rendered by all 3 modal tabs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PluginListing {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub released_at: Option<String>,
    pub description: String,
    pub icon: Option<PluginIconRef>,
    pub homepage_url: Option<String>,
    pub source: PluginSource,
    pub requires: Vec<String>,
    #[serde(with = "PluginTierDef")]
    pub tier: PluginTier,
    pub verification: VerificationBadge,
    pub sha256_prefix: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CatalogSort {
    #[default]
    Popular,
    RecentlyUpdated,
    NameAsc,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogQuery {
    pub search: Option<String>,
    pub capability: Option<String>,
    pub sort: CatalogSort,
    pub page: u32,
    pub page_size: u32,
}

impl Default for CatalogQuery {
    fn default() -> Self {
        Self {
            search: None,
            capability: None,
            sort: CatalogSort::default(),
            page: 1,
            page_size: 20,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogPage {
    pub items: Vec<PluginListing>,
    pub page: u32,
    pub page_size: u32,
    pub total_items: Option<u64>,
    pub has_next_page: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ProviderCapabilities {
    pub supports_listing: bool,
    pub supports_search: bool,
    pub supports_direct_url: bool,
    pub supports_signature_verification: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InstallTarget {
    DirectUrl(String),
    CatalogListing {
        provider: ProviderKind,
        listing_id: String,
        version: Option<String>,
    },
}

/// Output of `resolve_install` before archive bytes are downloaded.
/// `candidates` holds ordered `(resolved_ref, archive_url)` pairs to attempt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedArtifact {
    pub host: AllowedHost,
    pub repo: String,
    pub candidates: Vec<(String, String)>,
    pub released_at: Option<String>,
    pub expected_sha256: Option<String>,
    pub signature: Option<String>,
    pub homepage_url: String,
    pub source_kind: ProviderKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateStatus {
    UpToDate,
    UpdateAvailable {
        latest_ref: String,
        latest_commit: Option<String>,
        latest_version: Option<String>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PluginManagerError {
    InvalidUrl(String),
    DisallowedHost(String),
    TooManyRedirects(usize),
    HttpStatus { status: u16, message: String },
    NotFound(String),
    RateLimited(String),
    Network(String),
    ArchiveLimit(String),
    ArchiveInvalid(String),
    ManifestInvalid(String),
    Sha256Mismatch { expected: String, actual: String },
    BundledCollision(String),
    Cancelled,
    ProviderNotEnabled(ProviderKind),
    SelectionInvalid(String),
    Io(String),
    Lockfile(String),
}

impl fmt::Display for PluginManagerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(msg) => write!(f, "invalid URL: {msg}"),
            Self::DisallowedHost(host) => write!(f, "disallowed host: {host}"),
            Self::TooManyRedirects(hops) => write!(f, "too many redirects ({hops})"),
            Self::HttpStatus { status, message } => write!(f, "HTTP {status}: {message}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::RateLimited(msg) => write!(f, "rate limited: {msg}"),
            Self::Network(msg) => write!(f, "network error: {msg}"),
            Self::ArchiveLimit(msg) => write!(f, "archive limit exceeded: {msg}"),
            Self::ArchiveInvalid(msg) => write!(f, "invalid archive: {msg}"),
            Self::ManifestInvalid(msg) => write!(f, "invalid manifest: {msg}"),
            Self::Sha256Mismatch { expected, actual } => {
                write!(f, "sha256 mismatch: expected {expected}, got {actual}")
            }
            Self::BundledCollision(id) => {
                write!(f, "plugin id \"{id}\" collides with a bundled plugin")
            }
            Self::Cancelled => write!(f, "cancelled"),
            Self::ProviderNotEnabled(kind) => write!(f, "provider {kind:?} is not enabled"),
            Self::SelectionInvalid(msg) => write!(f, "invalid plugin selection: {msg}"),
            Self::Io(msg) => write!(f, "I/O error: {msg}"),
            Self::Lockfile(msg) => write!(f, "lockfile error: {msg}"),
        }
    }
}

impl std::error::Error for PluginManagerError {}

pub trait PluginCatalogProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn display_name(&self) -> &'static str;
    fn capabilities(&self) -> ProviderCapabilities;
    fn list(&self, query: &CatalogQuery) -> Result<CatalogPage, PluginManagerError>;
    fn resolve_install(
        &self,
        target: &InstallTarget,
    ) -> Result<ResolvedArtifact, PluginManagerError>;
    fn check_update(&self, source: &PluginSource) -> Result<UpdateStatus, PluginManagerError>;
}

/// Registry decoupling callers from concrete catalog HTTP providers.
#[derive(Default)]
pub struct CatalogRegistry {
    providers: Vec<Box<dyn PluginCatalogProvider>>,
}

impl CatalogRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, provider: Box<dyn PluginCatalogProvider>) {
        self.providers.push(provider);
    }

    pub fn provider(&self, kind: ProviderKind) -> Option<&dyn PluginCatalogProvider> {
        self.providers
            .iter()
            .find(|p| p.kind() == kind)
            .map(AsRef::as_ref)
    }

    pub fn list(
        &self,
        kind: ProviderKind,
        query: &CatalogQuery,
    ) -> Result<CatalogPage, PluginManagerError> {
        let provider = self
            .provider(kind)
            .ok_or(PluginManagerError::ProviderNotEnabled(kind))?;
        provider.list(query)
    }

    pub fn resolve_install(
        &self,
        target: &InstallTarget,
    ) -> Result<ResolvedArtifact, PluginManagerError> {
        match target {
            InstallTarget::DirectUrl(_) => {
                let provider = self
                    .providers
                    .iter()
                    .find(|p| p.capabilities().supports_direct_url)
                    .map(AsRef::as_ref)
                    .ok_or(PluginManagerError::ProviderNotEnabled(
                        ProviderKind::GitHubDirect,
                    ))?;
                provider.resolve_install(target)
            }
            InstallTarget::CatalogListing { provider, .. } => {
                let p = self
                    .provider(*provider)
                    .ok_or(PluginManagerError::ProviderNotEnabled(*provider))?;
                p.resolve_install(target)
            }
        }
    }

    pub fn check_update(&self, source: &PluginSource) -> Result<UpdateStatus, PluginManagerError> {
        let kind = match source {
            PluginSource::LocalPath { .. } => return Ok(UpdateStatus::UpToDate),
            PluginSource::GitHost { .. } => ProviderKind::GitHubDirect,
            PluginSource::Marketplace { .. } => ProviderKind::Marketplace,
        };
        let provider = self
            .provider(kind)
            .ok_or(PluginManagerError::ProviderNotEnabled(kind))?;
        provider.check_update(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubProvider {
        kind: ProviderKind,
        caps: ProviderCapabilities,
    }

    impl PluginCatalogProvider for StubProvider {
        fn kind(&self) -> ProviderKind {
            self.kind
        }

        fn display_name(&self) -> &'static str {
            "Stub"
        }

        fn capabilities(&self) -> ProviderCapabilities {
            self.caps
        }

        fn list(&self, query: &CatalogQuery) -> Result<CatalogPage, PluginManagerError> {
            Ok(CatalogPage {
                items: Vec::new(),
                page: query.page,
                page_size: query.page_size,
                total_items: Some(0),
                has_next_page: false,
            })
        }

        fn resolve_install(
            &self,
            target: &InstallTarget,
        ) -> Result<ResolvedArtifact, PluginManagerError> {
            let url = match target {
                InstallTarget::DirectUrl(u) => u.clone(),
                InstallTarget::CatalogListing { listing_id, .. } => {
                    format!("https://marketplace.example/{listing_id}.zip")
                }
            };
            Ok(ResolvedArtifact {
                host: AllowedHost::GitHub,
                repo: "owner/repo".into(),
                candidates: vec![("refs/heads/main".into(), url.clone())],
                released_at: Some("2026-12-24".into()),
                expected_sha256: None,
                signature: None,
                homepage_url: "https://github.com/owner/repo".into(),
                source_kind: self.kind,
            })
        }

        fn check_update(&self, _source: &PluginSource) -> Result<UpdateStatus, PluginManagerError> {
            Ok(UpdateStatus::UpToDate)
        }
    }

    #[test]
    fn plugin_source_and_listing_serde_round_trip() {
        let git_source = PluginSource::GitHost {
            host: AllowedHost::GitHub,
            repo: "acme/glow".into(),
            subpath: Some("plugins/glow.gcplug".into()),
            resolved_ref: "refs/heads/main".into(),
            resolved_commit: Some("0123456789abcdef0123456789abcdef01234567".into()),
            asset_url: "https://github.com/acme/glow/archive/refs/heads/main.zip".into(),
            sha256: "a".repeat(64),
        };
        let listing = PluginListing {
            id: "glow".into(),
            name: "Glow".into(),
            publisher: "Acme".into(),
            version: "1.0.0".into(),
            released_at: Some("2026-12-24".into()),
            description: "Soft glow filter".into(),
            icon: Some(PluginIconRef::LocalFile(PathBuf::from("icons/glow.png"))),
            homepage_url: Some("https://github.com/acme/glow".into()),
            source: git_source.clone(),
            requires: vec!["matting".into()],
            tier: PluginTier::Tier1Declarative,
            verification: VerificationBadge::UnverifiedCommunity,
            sha256_prefix: Some("aaaaaaaa".into()),
        };

        let json = serde_json::to_string(&listing).unwrap();
        let back: PluginListing = serde_json::from_str(&json).unwrap();
        assert_eq!(back, listing);

        // Tagged `kind` field + backward-compatible omitted optional fields.
        let legacy_toml = format!(
            "kind = \"git_host\"\nhost = \"git_hub\"\nrepo = \"acme/glow\"\nresolved_ref = \"refs/heads/main\"\nasset_url = \"https://example.com/a.zip\"\nsha256 = \"{}\"\n",
            "b".repeat(64)
        );
        let parsed: PluginSource = toml::from_str(&legacy_toml).unwrap();
        assert_eq!(
            parsed,
            PluginSource::GitHost {
                host: AllowedHost::GitHub,
                repo: "acme/glow".into(),
                subpath: None,
                resolved_ref: "refs/heads/main".into(),
                resolved_commit: None,
                asset_url: "https://example.com/a.zip".into(),
                sha256: "b".repeat(64),
            }
        );

        let local = PluginSource::LocalPath {
            path: PathBuf::from("/plugins/tint-color.gcplug"),
        };
        let market = PluginSource::Marketplace {
            endpoint: "https://market.example".into(),
            listing_id: "tint".into(),
            channel: "stable".into(),
            resolved_version: "1.2.3".into(),
            download_url: "https://cdn.example/tint.zip".into(),
            sha256: "c".repeat(64),
        };
        for src in [local, git_source, market] {
            let s = serde_json::to_string(&src).unwrap();
            let round: PluginSource = serde_json::from_str(&s).unwrap();
            assert_eq!(round, src);
        }
    }

    #[test]
    fn catalog_registry_routes_queries_installs_and_updates() {
        let mut registry = CatalogRegistry::new();
        assert_eq!(
            registry
                .list(ProviderKind::Marketplace, &CatalogQuery::default())
                .unwrap_err(),
            PluginManagerError::ProviderNotEnabled(ProviderKind::Marketplace)
        );
        assert_eq!(
            registry
                .check_update(&PluginSource::LocalPath {
                    path: PathBuf::from("/x"),
                })
                .unwrap(),
            UpdateStatus::UpToDate
        );

        registry.register(Box::new(StubProvider {
            kind: ProviderKind::GitHubDirect,
            caps: ProviderCapabilities {
                supports_direct_url: true,
                ..Default::default()
            },
        }));
        assert!(registry.provider(ProviderKind::GitHubDirect).is_some());
        let resolved = registry
            .resolve_install(&InstallTarget::DirectUrl(
                "https://github.com/owner/repo".into(),
            ))
            .unwrap();
        assert_eq!(resolved.source_kind, ProviderKind::GitHubDirect);
        let page = registry
            .list(ProviderKind::GitHubDirect, &CatalogQuery::default())
            .unwrap();
        assert_eq!(page.page, 1);
        assert_eq!(page.page_size, 20);
        let err = registry
            .resolve_install(&InstallTarget::CatalogListing {
                provider: ProviderKind::Marketplace,
                listing_id: "x".into(),
                version: None,
            })
            .unwrap_err();
        assert_eq!(
            err,
            PluginManagerError::ProviderNotEnabled(ProviderKind::Marketplace)
        );
        let status = registry
            .check_update(&PluginSource::GitHost {
                host: AllowedHost::GitHub,
                repo: "owner/repo".into(),
                subpath: None,
                resolved_ref: "refs/heads/main".into(),
                resolved_commit: None,
                asset_url: "https://github.com/owner/repo/archive/refs/heads/main.zip".into(),
                sha256: "d".repeat(64),
            })
            .unwrap();
        assert_eq!(status, UpdateStatus::UpToDate);
    }
}
