//! Prepared Marketplace v1 REST catalog provider (`spec.md` §6.2D).
//!
//! Contract-first DTOs, boundary validator, and disabled-by-default
//! [`PluginCatalogProvider`] adapter. Makes zero network calls in M5b.

use greencam_core::HOST_API_VERSION;
use serde::{Deserialize, Serialize};

use crate::catalog::{
    CatalogPage, CatalogQuery, InstallTarget, PluginCatalogProvider, PluginIconRef, PluginListing,
    PluginManagerError, PluginSource, ProviderCapabilities, ProviderKind, ResolvedArtifact,
    UpdateStatus, VerificationBadge,
};
use crate::state::PluginTier;

/// Frozen Marketplace REST API version (`spec.md` §6.2D).
pub const MARKETPLACE_API_VERSION: u32 = 1;
/// Maximum allowed archive size in bytes (`32 MiB`, matching `spec.md` §6.3B).
pub const MAX_MARKETPLACE_ARCHIVE_BYTES: u64 = 32 * 1024 * 1024;

const MAX_ID_LEN: usize = 64;
const MAX_DISPLAY_NAME_CHARS: usize = 64;
const MAX_PUBLISHER_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 280;
const MAX_VERSION_LEN: usize = 64;
const MAX_URL_CHARS: usize = 256;
const MAX_CHANNEL_CHARS: usize = 32;
const MAX_REQUIRES_COUNT: usize = 16;
const MAX_CAPABILITY_CHARS: usize = 32;
const MAX_SIGNATURE_CHARS: usize = 512;
const SHA256_HEX_LEN: usize = 64;
const SHA256_PREFIX_LEN: usize = 8;
const DEFAULT_CHANNEL: &str = "stable";

/// Configuration for [`MarketplaceProvider`] (`enabled: false` by default in M5b).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketplaceConfig {
    pub base_url: Option<String>,
    pub api_version: u32,
    pub enabled: bool,
}

impl Default for MarketplaceConfig {
    fn default() -> Self {
        Self {
            base_url: None,
            api_version: MARKETPLACE_API_VERSION,
            enabled: false,
        }
    }
}

/// `GET {base_url}/v1/plugins?q=&capability=&sort=&page=&pageSize=` response body.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketplaceListResponse {
    pub data: Vec<MarketplacePluginDto>,
    pub pagination: MarketplacePaginationDto,
}

/// Pagination metadata returned by `/v1/plugins`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketplacePaginationDto {
    pub page: u32,
    pub page_size: u32,
    #[serde(default)]
    pub total_items: Option<u64>,
    pub has_next_page: bool,
}

/// Summary plugin item returned in `/v1/plugins` lists.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketplacePluginDto {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub description: String,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub homepage_url: Option<String>,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub requires: Vec<String>,
    pub latest_release: MarketplaceReleaseDto,
}

/// `GET {base_url}/v1/plugins/{id}` response body.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketplacePluginDetailDto {
    #[serde(flatten)]
    pub summary: MarketplacePluginDto,
    #[serde(default)]
    pub releases: Vec<MarketplaceReleaseDto>,
}

/// `GET {base_url}/v1/plugins/{id}/releases/{version}` response body.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketplaceReleaseDto {
    pub version: String,
    pub api_version: u32,
    #[serde(default)]
    pub released_at: Option<String>,
    pub download_url: String,
    pub sha256: String,
    /// Reserved for post-1.0 cryptographic signature verification (`03` OPEN-7).
    #[serde(default)]
    pub signature: Option<String>,
    pub size_bytes: u64,
}

/// Inner payload of [`MarketplaceErrorEnvelope`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketplaceErrorBody {
    pub code: String,
    pub message: String,
}

/// Uniform REST v1 error envelope returned by the Marketplace backend.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MarketplaceErrorEnvelope {
    pub error: MarketplaceErrorBody,
}

/// Prepared Marketplace v1 REST provider (disabled by default; zero network calls in M5b).
#[derive(Clone, Debug, Default)]
pub struct MarketplaceProvider {
    config: MarketplaceConfig,
}

impl MarketplaceProvider {
    pub fn new(config: MarketplaceConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &MarketplaceConfig {
        &self.config
    }

    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }
}

impl PluginCatalogProvider for MarketplaceProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Marketplace
    }

    fn display_name(&self) -> &'static str {
        "Marketplace"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            supports_listing: self.config.enabled,
            supports_search: self.config.enabled,
            supports_direct_url: false,
            supports_signature_verification: false,
        }
    }

    fn list(&self, _query: &CatalogQuery) -> Result<CatalogPage, PluginManagerError> {
        if !self.config.enabled {
            return Err(PluginManagerError::ProviderNotEnabled(
                ProviderKind::Marketplace,
            ));
        }
        Err(PluginManagerError::Network(
            "marketplace HTTP client is not wired in M5b".into(),
        ))
    }

    fn resolve_install(
        &self,
        _target: &InstallTarget,
    ) -> Result<ResolvedArtifact, PluginManagerError> {
        if !self.config.enabled {
            return Err(PluginManagerError::ProviderNotEnabled(
                ProviderKind::Marketplace,
            ));
        }
        Err(PluginManagerError::Network(
            "marketplace HTTP client is not wired in M5b".into(),
        ))
    }

    fn check_update(&self, _source: &PluginSource) -> Result<UpdateStatus, PluginManagerError> {
        if !self.config.enabled {
            return Err(PluginManagerError::ProviderNotEnabled(
                ProviderKind::Marketplace,
            ));
        }
        Err(PluginManagerError::Network(
            "marketplace HTTP client is not wired in M5b".into(),
        ))
    }
}

/// Pure untrusted-boundary validator converting a Marketplace v1 DTO into a
/// verified [`PluginListing`].
pub fn validate_marketplace_dto(
    dto: &MarketplacePluginDto,
    endpoint: &str,
) -> Result<PluginListing, PluginManagerError> {
    validate_https_port443_url("endpoint", endpoint)?;
    validate_plugin_id(&dto.id)?;
    validate_display_text("name", &dto.name, MAX_DISPLAY_NAME_CHARS)?;
    validate_display_text("publisher", &dto.publisher, MAX_PUBLISHER_CHARS)?;
    validate_display_text("description", &dto.description, MAX_DESCRIPTION_CHARS)?;

    if let Some(icon_url) = &dto.icon_url {
        validate_https_port443_url("icon_url", icon_url)?;
    }
    if let Some(homepage_url) = &dto.homepage_url {
        validate_https_port443_url("homepage_url", homepage_url)?;
    }

    let channel = match &dto.channel {
        Some(raw) => {
            validate_slug("channel", raw, MAX_CHANNEL_CHARS)?;
            raw.clone()
        }
        None => DEFAULT_CHANNEL.to_owned(),
    };

    if dto.requires.len() > MAX_REQUIRES_COUNT {
        return Err(PluginManagerError::ManifestInvalid(format!(
            "requires count {} exceeds limit {MAX_REQUIRES_COUNT}",
            dto.requires.len()
        )));
    }
    for cap in &dto.requires {
        validate_slug("requires", cap, MAX_CAPABILITY_CHARS)?;
    }

    let release = &dto.latest_release;
    validate_release(release)?;

    Ok(PluginListing {
        id: dto.id.clone(),
        name: dto.name.clone(),
        publisher: dto.publisher.clone(),
        version: release.version.clone(),
        released_at: release.released_at.clone(),
        description: dto.description.clone(),
        icon: dto.icon_url.clone().map(PluginIconRef::RemoteHttps),
        homepage_url: dto.homepage_url.clone(),
        source: PluginSource::Marketplace {
            endpoint: endpoint.to_owned(),
            listing_id: dto.id.clone(),
            channel,
            resolved_version: release.version.clone(),
            download_url: release.download_url.clone(),
            sha256: release.sha256.clone(),
        },
        requires: dto.requires.clone(),
        tier: PluginTier::Tier1Declarative,
        verification: VerificationBadge::VerifiedMarketplace,
        sha256_prefix: Some(release.sha256[..SHA256_PREFIX_LEN].to_owned()),
    })
}

fn validate_release(release: &MarketplaceReleaseDto) -> Result<(), PluginManagerError> {
    if release.api_version != HOST_API_VERSION {
        return Err(PluginManagerError::ManifestInvalid(format!(
            "incompatible api_version {}: expected {HOST_API_VERSION}",
            release.api_version
        )));
    }
    validate_version(&release.version)?;
    if let Some(released_at) = &release.released_at {
        validate_released_at(released_at)?;
    }
    if release.size_bytes == 0 || release.size_bytes > MAX_MARKETPLACE_ARCHIVE_BYTES {
        return Err(PluginManagerError::ArchiveLimit(format!(
            "release size_bytes {} out of range 1..={MAX_MARKETPLACE_ARCHIVE_BYTES}",
            release.size_bytes
        )));
    }
    validate_https_port443_url("download_url", &release.download_url)?;
    validate_sha256_hex(&release.sha256)?;
    if let Some(signature) = &release.signature {
        validate_display_text("signature", signature, MAX_SIGNATURE_CHARS)?;
    }
    Ok(())
}

fn validate_plugin_id(id: &str) -> Result<(), PluginManagerError> {
    let ok = !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        })
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.contains("..");
    if ok {
        Ok(())
    } else {
        Err(PluginManagerError::ManifestInvalid(format!(
            "invalid plugin id \"{id}\": 1..={MAX_ID_LEN} chars in [a-z0-9_.-], no leading/trailing '.', no \"..\""
        )))
    }
}

fn validate_display_text(
    field: &str,
    value: &str,
    max_chars: usize,
) -> Result<(), PluginManagerError> {
    if value.trim().is_empty() {
        return Err(PluginManagerError::ManifestInvalid(format!(
            "invalid {field}: must not be empty or whitespace-only"
        )));
    }
    if value.chars().count() > max_chars {
        return Err(PluginManagerError::ManifestInvalid(format!(
            "invalid {field}: exceeds {max_chars} chars"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(PluginManagerError::ManifestInvalid(format!(
            "invalid {field}: must not contain control characters"
        )));
    }
    Ok(())
}

fn validate_slug(field: &str, value: &str, max_chars: usize) -> Result<(), PluginManagerError> {
    let ok = !value.is_empty()
        && value.len() <= max_chars
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(PluginManagerError::ManifestInvalid(format!(
            "invalid {field} \"{value}\": 1..={max_chars} chars in [a-z0-9_-]"
        )))
    }
}

fn validate_version(version: &str) -> Result<(), PluginManagerError> {
    if version.is_empty() || version.len() > MAX_VERSION_LEN || !is_minimal_semver(version) {
        return Err(PluginManagerError::ManifestInvalid(format!(
            "invalid version \"{version}\": expected minimal SemVer (digits.digits.digits[-pre][+build])"
        )));
    }
    Ok(())
}

fn is_minimal_semver(version: &str) -> bool {
    let (core, build) = match version.split_once('+') {
        Some((core, build)) => (core, Some(build)),
        None => (version, None),
    };
    let (core, prerelease) = match core.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (core, None),
    };
    for suffix in [prerelease, build].into_iter().flatten() {
        let valid = !suffix.is_empty()
            && suffix.split('.').all(|id| {
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        if !valid {
            return false;
        }
    }
    let mut parts = core.split('.');
    let is_digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    parts.next().is_some_and(is_digits)
        && parts.next().is_some_and(is_digits)
        && parts.next().is_some_and(is_digits)
        && parts.next().is_none()
}

fn validate_released_at(value: &str) -> Result<(), PluginManagerError> {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        return Err(PluginManagerError::ManifestInvalid(format!(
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
            return Err(PluginManagerError::ManifestInvalid(format!(
                "invalid released_at \"{value}\": month {month:02} out of range 01..=12"
            )));
        }
    };
    if year == 0 || day == 0 || day > max_day {
        return Err(PluginManagerError::ManifestInvalid(format!(
            "invalid released_at \"{value}\": invalid Gregorian calendar date"
        )));
    }
    Ok(())
}

fn validate_sha256_hex(sha256: &str) -> Result<(), PluginManagerError> {
    let ok = sha256.len() == SHA256_HEX_LEN
        && sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if ok {
        Ok(())
    } else {
        Err(PluginManagerError::ManifestInvalid(format!(
            "invalid sha256: expected {SHA256_HEX_LEN} lowercase hex chars"
        )))
    }
}

fn validate_https_port443_url(field: &str, url: &str) -> Result<(), PluginManagerError> {
    if url.chars().count() > MAX_URL_CHARS
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
        || url.contains('\\')
        || url.contains('#')
    {
        return Err(PluginManagerError::InvalidUrl(format!(
            "{field} must be 1..={MAX_URL_CHARS} chars with no whitespace, control chars, backslash, or fragment"
        )));
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err(PluginManagerError::InvalidUrl(format!(
            "{field} must use https://"
        )));
    };
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(PluginManagerError::InvalidUrl(format!(
            "{field} is missing a host"
        )));
    }
    if authority.contains('@') {
        return Err(PluginManagerError::InvalidUrl(format!(
            "{field} must not contain userinfo"
        )));
    }
    if authority.contains(['[', ']']) {
        return Err(PluginManagerError::InvalidUrl(format!(
            "{field} must not use an IPv6 literal"
        )));
    }
    let host = match authority.split_once(':') {
        Some((host, port)) => {
            if port != "443" {
                return Err(PluginManagerError::InvalidUrl(format!(
                    "{field} must use HTTPS port 443"
                )));
            }
            host
        }
        None => authority,
    };
    let valid_host = !host.is_empty()
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    if !valid_host {
        return Err(PluginManagerError::InvalidUrl(format!(
            "{field} has invalid host \"{host}\""
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::CatalogRegistry;

    const TEST_ENDPOINT: &str = "https://marketplace.greencam.app";

    fn valid_sha256() -> String {
        "0123456789abcdef".repeat(4)
    }

    fn valid_release_json() -> String {
        format!(
            r#"{{
                "version": "1.2.3",
                "api_version": {HOST_API_VERSION},
                "released_at": "2026-12-24",
                "download_url": "https://cdn.greencam.app/plugins/glow-1.2.3.zip",
                "sha256": "{}",
                "signature": "ed25519:deadbeef",
                "size_bytes": 1024
            }}"#,
            valid_sha256()
        )
    }

    fn valid_plugin_dto() -> MarketplacePluginDto {
        let json = format!(
            r#"{{
                "id": "soft-glow",
                "name": "Soft Glow",
                "publisher": "Acme Studio",
                "description": "Adds a soft broadcast bloom around highlights.",
                "icon_url": "https://cdn.greencam.app/icons/soft-glow.png",
                "homepage_url": "https://greencam.app/plugins/soft-glow",
                "channel": "stable",
                "requires": ["matting"],
                "latest_release": {}
            }}"#,
            valid_release_json()
        );
        serde_json::from_str(&json).unwrap()
    }

    #[test]
    fn default_config_and_disabled_provider_make_no_network_calls() {
        let cfg = MarketplaceConfig::default();
        assert_eq!(cfg.base_url, None);
        assert_eq!(cfg.api_version, 1);
        assert!(!cfg.enabled);

        let provider = MarketplaceProvider::new(cfg);
        assert_eq!(provider.kind(), ProviderKind::Marketplace);
        assert_eq!(provider.display_name(), "Marketplace");
        assert!(!provider.is_enabled());
        assert_eq!(
            provider.capabilities(),
            ProviderCapabilities {
                supports_listing: false,
                supports_search: false,
                supports_direct_url: false,
                supports_signature_verification: false,
            }
        );

        assert_eq!(
            provider.list(&CatalogQuery::default()).unwrap_err(),
            PluginManagerError::ProviderNotEnabled(ProviderKind::Marketplace)
        );
        assert_eq!(
            provider
                .resolve_install(&InstallTarget::CatalogListing {
                    provider: ProviderKind::Marketplace,
                    listing_id: "soft-glow".into(),
                    version: Some("1.2.3".into()),
                })
                .unwrap_err(),
            PluginManagerError::ProviderNotEnabled(ProviderKind::Marketplace)
        );
        let source = PluginSource::Marketplace {
            endpoint: TEST_ENDPOINT.into(),
            listing_id: "soft-glow".into(),
            channel: "stable".into(),
            resolved_version: "1.2.3".into(),
            download_url: "https://cdn.greencam.app/plugins/glow-1.2.3.zip".into(),
            sha256: valid_sha256(),
        };
        assert_eq!(
            provider.check_update(&source).unwrap_err(),
            PluginManagerError::ProviderNotEnabled(ProviderKind::Marketplace)
        );
    }

    #[test]
    fn enabled_provider_still_makes_no_live_http_calls_in_m5b() {
        let provider = MarketplaceProvider::new(MarketplaceConfig {
            base_url: Some(TEST_ENDPOINT.into()),
            api_version: MARKETPLACE_API_VERSION,
            enabled: true,
        });
        assert!(provider.capabilities().supports_listing);
        assert!(provider.capabilities().supports_search);
        assert!(!provider.capabilities().supports_direct_url);
        assert!(matches!(
            provider.list(&CatalogQuery::default()),
            Err(PluginManagerError::Network(_))
        ));
        assert!(matches!(
            provider.resolve_install(&InstallTarget::CatalogListing {
                provider: ProviderKind::Marketplace,
                listing_id: "soft-glow".into(),
                version: None,
            }),
            Err(PluginManagerError::Network(_))
        ));
    }

    #[test]
    fn registers_alongside_other_providers_in_catalog_registry() {
        struct DirectStub;
        impl PluginCatalogProvider for DirectStub {
            fn kind(&self) -> ProviderKind {
                ProviderKind::GitHubDirect
            }
            fn display_name(&self) -> &'static str {
                "GitHub Direct"
            }
            fn capabilities(&self) -> ProviderCapabilities {
                ProviderCapabilities {
                    supports_direct_url: true,
                    ..Default::default()
                }
            }
            fn list(&self, _query: &CatalogQuery) -> Result<CatalogPage, PluginManagerError> {
                Err(PluginManagerError::ProviderNotEnabled(
                    ProviderKind::GitHubDirect,
                ))
            }
            fn resolve_install(
                &self,
                _target: &InstallTarget,
            ) -> Result<ResolvedArtifact, PluginManagerError> {
                Err(PluginManagerError::InvalidUrl("stub".into()))
            }
            fn check_update(
                &self,
                _source: &PluginSource,
            ) -> Result<UpdateStatus, PluginManagerError> {
                Ok(UpdateStatus::UpToDate)
            }
        }

        let mut registry = CatalogRegistry::new();
        registry.register(Box::new(MarketplaceProvider::default()));
        registry.register(Box::new(DirectStub));

        assert!(registry.provider(ProviderKind::Marketplace).is_some());
        assert!(registry.provider(ProviderKind::GitHubDirect).is_some());
        assert_eq!(
            registry
                .list(ProviderKind::Marketplace, &CatalogQuery::default())
                .unwrap_err(),
            PluginManagerError::ProviderNotEnabled(ProviderKind::Marketplace)
        );
    }

    #[test]
    fn parses_canned_v1_list_detail_release_and_error_envelope_json() {
        let release_json = valid_release_json();
        let release: MarketplaceReleaseDto = serde_json::from_str(&release_json).unwrap();
        assert_eq!(release.version, "1.2.3");
        assert_eq!(release.api_version, HOST_API_VERSION);
        assert_eq!(release.signature.as_deref(), Some("ed25519:deadbeef"));

        let list_json = format!(
            r#"{{
                "data": [{{
                    "id": "soft-glow",
                    "name": "Soft Glow",
                    "publisher": "Acme Studio",
                    "description": "Adds a soft broadcast bloom.",
                    "latest_release": {release_json}
                }}],
                "pagination": {{
                    "page": 1,
                    "page_size": 20,
                    "total_items": 42,
                    "has_next_page": true
                }}
            }}"#
        );
        let list: MarketplaceListResponse = serde_json::from_str(&list_json).unwrap();
        assert_eq!(list.data.len(), 1);
        assert_eq!(list.pagination.total_items, Some(42));
        assert!(list.pagination.has_next_page);
        let listing = validate_marketplace_dto(&list.data[0], TEST_ENDPOINT).unwrap();
        assert_eq!(listing.verification, VerificationBadge::VerifiedMarketplace);
        assert_eq!(listing.icon, None);
        assert_eq!(listing.homepage_url, None);
        assert!(matches!(
            listing.source,
            PluginSource::Marketplace { ref channel, .. } if channel == "stable"
        ));

        let detail_json = format!(
            r#"{{
                "id": "soft-glow",
                "name": "Soft Glow",
                "publisher": "Acme Studio",
                "description": "Adds a soft broadcast bloom.",
                "latest_release": {release_json},
                "releases": [{release_json}]
            }}"#
        );
        let detail: MarketplacePluginDetailDto = serde_json::from_str(&detail_json).unwrap();
        assert_eq!(detail.summary.id, "soft-glow");
        assert_eq!(detail.releases.len(), 1);

        let err_json = r#"{"error":{"code":"not_found","message":"plugin not found"}}"#;
        let envelope: MarketplaceErrorEnvelope = serde_json::from_str(err_json).unwrap();
        assert_eq!(envelope.error.code, "not_found");
        assert_eq!(envelope.error.message, "plugin not found");
    }

    #[test]
    fn validate_marketplace_dto_maps_verified_listing() {
        let dto = valid_plugin_dto();
        let listing =
            validate_marketplace_dto(&dto, "https://marketplace.greencam.app:443").unwrap();
        assert_eq!(listing.id, "soft-glow");
        assert_eq!(listing.name, "Soft Glow");
        assert_eq!(listing.publisher, "Acme Studio");
        assert_eq!(listing.version, "1.2.3");
        assert_eq!(listing.released_at.as_deref(), Some("2026-12-24"));
        assert_eq!(listing.tier, PluginTier::Tier1Declarative);
        assert_eq!(listing.verification, VerificationBadge::VerifiedMarketplace);
        assert_eq!(
            listing.icon,
            Some(PluginIconRef::RemoteHttps(
                "https://cdn.greencam.app/icons/soft-glow.png".into()
            ))
        );
        assert_eq!(
            listing.homepage_url.as_deref(),
            Some("https://greencam.app/plugins/soft-glow")
        );
        assert_eq!(listing.requires, vec!["matting".to_owned()]);
        assert_eq!(listing.sha256_prefix.as_deref(), Some("01234567"));
        assert_eq!(
            listing.source,
            PluginSource::Marketplace {
                endpoint: "https://marketplace.greencam.app:443".into(),
                listing_id: "soft-glow".into(),
                channel: "stable".into(),
                resolved_version: "1.2.3".into(),
                download_url: "https://cdn.greencam.app/plugins/glow-1.2.3.zip".into(),
                sha256: valid_sha256(),
            }
        );
    }

    #[test]
    fn validate_marketplace_dto_accepts_leap_day_and_rejects_untrusted_fields() {
        let mut leap = valid_plugin_dto();
        leap.latest_release.released_at = Some("2024-02-29".into());
        leap.latest_release.signature = None;
        assert!(validate_marketplace_dto(&leap, TEST_ENDPOINT).is_ok());

        type Case = (&'static str, fn(&mut MarketplacePluginDto), &'static str);
        let cases: &[Case] = &[
            (
                "bad id uppercase",
                |d| d.id = "SoftGlow".into(),
                TEST_ENDPOINT,
            ),
            ("bad id traversal", |d| d.id = "a..b".into(), TEST_ENDPOINT),
            (
                "bad id leading dot",
                |d| d.id = ".hidden".into(),
                TEST_ENDPOINT,
            ),
            (
                "wrong api_version",
                |d| d.latest_release.api_version = HOST_API_VERSION + 1,
                TEST_ENDPOINT,
            ),
            (
                "bad semver",
                |d| d.latest_release.version = "1.2".into(),
                TEST_ENDPOINT,
            ),
            (
                "zero size_bytes",
                |d| d.latest_release.size_bytes = 0,
                TEST_ENDPOINT,
            ),
            (
                "oversize archive",
                |d| d.latest_release.size_bytes = MAX_MARKETPLACE_ARCHIVE_BYTES + 1,
                TEST_ENDPOINT,
            ),
            (
                "http download_url",
                |d| d.latest_release.download_url = "http://cdn.greencam.app/p.zip".into(),
                TEST_ENDPOINT,
            ),
            (
                "non-443 port",
                |d| d.latest_release.download_url = "https://cdn.greencam.app:8443/p.zip".into(),
                TEST_ENDPOINT,
            ),
            (
                "userinfo in download_url",
                |d| {
                    d.latest_release.download_url =
                        "https://user:pass@cdn.greencam.app/p.zip".into()
                },
                TEST_ENDPOINT,
            ),
            (
                "fragment in download_url",
                |d| d.latest_release.download_url = "https://cdn.greencam.app/p.zip#frag".into(),
                TEST_ENDPOINT,
            ),
            (
                "ipv6 literal in download_url",
                |d| d.latest_release.download_url = "https://[::1]/p.zip".into(),
                TEST_ENDPOINT,
            ),
            (
                "trailing dot host",
                |d| d.latest_release.download_url = "https://cdn.greencam.app./p.zip".into(),
                TEST_ENDPOINT,
            ),
            (
                "backslash in download_url",
                |d| d.latest_release.download_url = "https://cdn.greencam.app\\@evil/p.zip".into(),
                TEST_ENDPOINT,
            ),
            ("http endpoint", |_| {}, "http://marketplace.greencam.app"),
            (
                "endpoint with userinfo",
                |_| {},
                "https://tok@marketplace.greencam.app",
            ),
            (
                "http icon_url",
                |d| d.icon_url = Some("http://cdn.greencam.app/i.png".into()),
                TEST_ENDPOINT,
            ),
            (
                "fragment homepage_url",
                |d| d.homepage_url = Some("https://greencam.app/#top".into()),
                TEST_ENDPOINT,
            ),
            (
                "uppercase sha256",
                |d| d.latest_release.sha256 = valid_sha256().to_ascii_uppercase(),
                TEST_ENDPOINT,
            ),
            (
                "short sha256",
                |d| d.latest_release.sha256 = "abcd".into(),
                TEST_ENDPOINT,
            ),
            (
                "control char in name",
                |d| d.name = "Glow\nInject".into(),
                TEST_ENDPOINT,
            ),
            (
                "whitespace publisher",
                |d| d.publisher = "   ".into(),
                TEST_ENDPOINT,
            ),
            (
                "oversize description",
                |d| d.description = "a".repeat(MAX_DESCRIPTION_CHARS + 1),
                TEST_ENDPOINT,
            ),
            (
                "invalid released_at date",
                |d| d.latest_release.released_at = Some("2026-02-31".into()),
                TEST_ENDPOINT,
            ),
            (
                "non-leap feb 29",
                |d| d.latest_release.released_at = Some("2025-02-29".into()),
                TEST_ENDPOINT,
            ),
            (
                "invalid channel",
                |d| d.channel = Some("Stable!".into()),
                TEST_ENDPOINT,
            ),
            (
                "too many requires",
                |d| d.requires = vec!["matting".into(); MAX_REQUIRES_COUNT + 1],
                TEST_ENDPOINT,
            ),
            (
                "control char in signature",
                |d| d.latest_release.signature = Some("ed25519:a\nb".into()),
                TEST_ENDPOINT,
            ),
        ];

        for (label, mutate, endpoint) in cases {
            let mut dto = valid_plugin_dto();
            mutate(&mut dto);
            assert!(
                validate_marketplace_dto(&dto, endpoint).is_err(),
                "expected rejection for case: {label}"
            );
        }
    }
}
