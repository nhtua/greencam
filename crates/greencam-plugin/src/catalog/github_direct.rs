//! Public GitHub URL catalog provider (`spec.md` §6.2C).
//!
//! Resolves public GitHub repository URLs to `main` / `master` branch archive URLs
//! and performs update checks via Git Smart HTTP `info/refs?service=git-upload-pack`,
//! avoiding unauthenticated `api.github.com` REST rate limits.

use std::io::Read;
use std::time::Duration;

use crate::catalog::{
    AllowedHost, CatalogPage, CatalogQuery, InstallTarget, PluginCatalogProvider,
    PluginManagerError, ProviderCapabilities, ProviderKind, ResolvedArtifact, UpdateStatus,
};

/// Exact lowercase HTTPS host allowlist for `AllowedHost::GitHub`.
pub const GITHUB_ALLOWED_HOSTS: &[&str] = &[
    "github.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Hard ceiling for Git Smart HTTP `info/refs` response bodies (`64 KiB`).
pub const MAX_INFO_REFS_BYTES: usize = 64 * 1024;

/// Maximum number of manual HTTP redirect hops permitted per request.
pub const MAX_REDIRECT_HOPS: usize = 5;

const MAX_PKT_LINE_LEN: usize = 65_520;
const COMMIT_SHA_LEN: usize = 40;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Validated URL components produced by [`validate_github_https_url`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedGitHubUrl {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
    pub full_url: String,
}

/// Parsed public GitHub repository and ordered archive download candidates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedGitHubRepo {
    pub owner: String,
    pub name: String,
    pub repo: String,
    pub candidates: Vec<(String, String)>,
    pub homepage_url: String,
}

/// Active M5b catalog provider for direct public GitHub repository URLs.
#[derive(Clone, Debug)]
pub struct GitHubDirectProvider {
    base_url_override: Option<String>,
    allow_http_for_test: bool,
}

impl Default for GitHubDirectProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl GitHubDirectProvider {
    /// Creates a production provider enforcing HTTPS port 443 and [`GITHUB_ALLOWED_HOSTS`].
    pub fn new() -> Self {
        Self {
            base_url_override: None,
            allow_http_for_test: false,
        }
    }

    /// Creates a test provider that redirects requests to a loopback HTTP mock server.
    pub fn new_for_test(base_url_override: impl Into<String>) -> Self {
        let base = base_url_override.into();
        let trimmed = base.trim_end_matches('/').to_owned();
        let validated = validate_github_https_url(&trimmed, true).expect(
            "test base_url_override must be a valid loopback HTTP or allowlisted HTTPS URL",
        );
        assert!(
            validated.path_and_query == "/",
            "test base_url_override must not include a path or query: '{trimmed}'"
        );
        Self {
            base_url_override: Some(trimmed),
            allow_http_for_test: true,
        }
    }

    /// Whether loopback HTTP is allowed (test mode only).
    pub fn allow_http_for_test(&self) -> bool {
        self.allow_http_for_test
    }

    /// Fetches the 40-char lowercase commit SHA for `branch` on `repo` (`owner/repo`)
    /// using Git Smart HTTP `info/refs?service=git-upload-pack` with a `64 KiB` cap.
    pub fn fetch_branch_head_sha(
        &self,
        repo: &str,
        branch: &str,
    ) -> Result<String, PluginManagerError> {
        let (owner, name) = parse_repo_slug(repo)?;
        let target_ref = normalize_branch_ref(branch)?;
        let base = self
            .base_url_override
            .as_deref()
            .unwrap_or("https://github.com");
        let url = format!("{base}/{owner}/{name}.git/info/refs?service=git-upload-pack");

        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_per_read(Some(READ_TIMEOUT))
            .build()
            .new_agent();

        let mut current_url = url;
        let mut seen_https = false;
        let mut hop = 0usize;
        let mut response = loop {
            let validated = validate_github_https_url(&current_url, self.allow_http_for_test)?;
            if validated.scheme == "https" {
                seen_https = true;
            } else if seen_https {
                return Err(PluginManagerError::InvalidUrl(
                    "HTTP downgrade across redirect is rejected".to_owned(),
                ));
            }
            let resp = agent.get(&validated.full_url).call().map_err(|err| {
                PluginManagerError::Network(format!("info/refs request failed: {err}"))
            })?;

            let status = resp.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if hop >= MAX_REDIRECT_HOPS {
                    return Err(PluginManagerError::TooManyRedirects(MAX_REDIRECT_HOPS));
                }
                let location = resp
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| {
                        PluginManagerError::Network(format!(
                            "redirect HTTP {status} missing valid Location header"
                        ))
                    })?;
                let next_url = resolve_redirect_url(&validated, location);
                let next_validated =
                    validate_github_https_url(&next_url, self.allow_http_for_test)?;
                if seen_https && next_validated.scheme != "https" {
                    return Err(PluginManagerError::InvalidUrl(
                        "HTTP downgrade across redirect is rejected".to_owned(),
                    ));
                }
                current_url = next_url;
                hop += 1;
                continue;
            }
            match status {
                200 => break resp,
                403 | 429 => {
                    return Err(PluginManagerError::RateLimited(format!(
                        "GitHub returned HTTP {status} while checking updates for '{repo}'"
                    )));
                }
                404 => {
                    return Err(PluginManagerError::NotFound(format!(
                        "repository '{repo}' not found, private, or inaccessible (HTTP 404)"
                    )));
                }
                _ => {
                    return Err(PluginManagerError::HttpStatus {
                        status,
                        message: format!("unexpected response checking updates for '{repo}'"),
                    });
                }
            }
        };

        if let Some(content_len) = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<usize>().ok())
        {
            if content_len > MAX_INFO_REFS_BYTES {
                return Err(PluginManagerError::Network(format!(
                    "info/refs response ({content_len} bytes) exceeds {MAX_INFO_REFS_BYTES} byte cap"
                )));
            }
        }

        let mut body = Vec::new();
        let cap = (MAX_INFO_REFS_BYTES as u64) + 1;
        response
            .body_mut()
            .as_reader()
            .take(cap)
            .read_to_end(&mut body)
            .map_err(|err| {
                PluginManagerError::Network(format!("failed reading info/refs: {err}"))
            })?;
        if body.len() > MAX_INFO_REFS_BYTES {
            return Err(PluginManagerError::Network(format!(
                "info/refs response exceeds {MAX_INFO_REFS_BYTES} byte cap"
            )));
        }

        parse_pkt_line_ref(&body, &target_ref)
    }

    fn rewrite_candidate_url(&self, url: String) -> String {
        match self.base_url_override.as_deref() {
            Some(base) => match url.strip_prefix("https://github.com") {
                Some(rest) => format!("{base}{rest}"),
                None => url,
            },
            None => url,
        }
    }
}

impl PluginCatalogProvider for GitHubDirectProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::GitHubDirect
    }

    fn display_name(&self) -> &'static str {
        "GitHub"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            supports_listing: false,
            supports_search: false,
            supports_direct_url: true,
            supports_signature_verification: false,
        }
    }

    fn list(&self, _query: &CatalogQuery) -> Result<CatalogPage, PluginManagerError> {
        Err(PluginManagerError::ProviderNotEnabled(
            ProviderKind::GitHubDirect,
        ))
    }

    fn resolve_install(
        &self,
        target: &InstallTarget,
    ) -> Result<ResolvedArtifact, PluginManagerError> {
        let raw_url = match target {
            InstallTarget::DirectUrl(u) => u.as_str(),
            InstallTarget::CatalogListing { provider, .. } => {
                return Err(PluginManagerError::InvalidUrl(format!(
                    "GitHubDirectProvider accepts direct URLs only, not catalog listing for {provider:?}"
                )));
            }
        };

        let normalized_input = match self.base_url_override.as_deref() {
            Some(base) => match raw_url.strip_prefix(base) {
                Some(rest) if rest.starts_with('/') => format!("https://github.com{rest}"),
                _ => raw_url.to_owned(),
            },
            None => raw_url.to_owned(),
        };

        let parsed = parse_public_github_url(&normalized_input)?;
        let candidates = parsed
            .candidates
            .into_iter()
            .map(|(r, u)| (r, self.rewrite_candidate_url(u)))
            .collect();

        Ok(ResolvedArtifact {
            host: AllowedHost::GitHub,
            repo: parsed.repo,
            candidates,
            released_at: None,
            expected_sha256: None,
            signature: None,
            homepage_url: parsed.homepage_url,
            source_kind: ProviderKind::GitHubDirect,
        })
    }

    fn check_update(
        &self,
        source: &crate::catalog::PluginSource,
    ) -> Result<UpdateStatus, PluginManagerError> {
        match source {
            crate::catalog::PluginSource::GitHost {
                host: AllowedHost::GitHub,
                repo,
                resolved_ref,
                resolved_commit,
                ..
            } => {
                let latest_sha = self.fetch_branch_head_sha(repo, resolved_ref)?;
                if resolved_commit.as_deref() == Some(latest_sha.as_str()) {
                    Ok(UpdateStatus::UpToDate)
                } else {
                    Ok(UpdateStatus::UpdateAvailable {
                        latest_ref: resolved_ref.clone(),
                        latest_commit: Some(latest_sha),
                        latest_version: None,
                    })
                }
            }
            crate::catalog::PluginSource::GitHost {
                host: AllowedHost::GitLab,
                ..
            } => Err(PluginManagerError::DisallowedHost(
                "gitlab.com (GitHubDirectProvider supports GitHub only)".to_owned(),
            )),
            crate::catalog::PluginSource::LocalPath { .. } => Ok(UpdateStatus::UpToDate),
            crate::catalog::PluginSource::Marketplace { .. } => Err(
                PluginManagerError::ProviderNotEnabled(ProviderKind::Marketplace),
            ),
        }
    }
}

/// Parses a public HTTPS GitHub repository URL into ordered `main`/`master` archive candidates.
///
/// Accepts:
/// - `https://github.com/<owner>/<repo>` (strips optional trailing `/` or `.git`; emits `main` then `master`)
/// - `https://github.com/<owner>/<repo>/tree/{main,master}`
/// - `https://github.com/<owner>/<repo>/archive/refs/heads/{main,master}.zip`
pub fn parse_public_github_url(raw: &str) -> Result<ParsedGitHubRepo, PluginManagerError> {
    if raw.contains('?') {
        return Err(PluginManagerError::InvalidUrl(
            "repository URL must not contain query parameters".to_owned(),
        ));
    }
    let validated = validate_github_https_url(raw, false)?;
    if validated.host != "github.com" {
        return Err(PluginManagerError::DisallowedHost(format!(
            "{} (expected https://github.com/<owner>/<repo>)",
            validated.host
        )));
    }

    let path = validated.path_and_query.trim_start_matches('/');
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(PluginManagerError::InvalidUrl(
            "missing <owner>/<repo> path; expected https://github.com/<owner>/<repo>".to_owned(),
        ));
    }

    let segments: Vec<&str> = trimmed.split('/').collect();
    if segments
        .iter()
        .any(|s| s.is_empty() || *s == "." || *s == "..")
    {
        return Err(PluginManagerError::InvalidUrl(
            "repository URL path contains empty or traversal segments".to_owned(),
        ));
    }

    if segments.len() < 2 {
        return Err(PluginManagerError::InvalidUrl(
            "expected https://github.com/<owner>/<repo>".to_owned(),
        ));
    }

    let owner = segments[0];
    let raw_name = segments[1];
    validate_owner_segment(owner)?;

    let rest = &segments[2..];
    let (name, candidates) = match rest {
        [] => {
            let repo_name = raw_name.strip_suffix(".git").unwrap_or(raw_name);
            validate_repo_segment(repo_name)?;
            let main_url =
                format!("https://github.com/{owner}/{repo_name}/archive/refs/heads/main.zip");
            let master_url =
                format!("https://github.com/{owner}/{repo_name}/archive/refs/heads/master.zip");
            (
                repo_name,
                vec![
                    ("refs/heads/main".to_owned(), main_url),
                    ("refs/heads/master".to_owned(), master_url),
                ],
            )
        }
        ["tree", branch] => {
            validate_repo_segment(raw_name)?;
            let branch_ref = require_supported_branch(branch)?;
            let archive_url =
                format!("https://github.com/{owner}/{raw_name}/archive/{branch_ref}.zip");
            (raw_name, vec![(branch_ref, archive_url)])
        }
        ["archive", "refs", "heads", zip_name] => {
            validate_repo_segment(raw_name)?;
            let branch = zip_name.strip_suffix(".zip").ok_or_else(|| {
                PluginManagerError::InvalidUrl(
                    "expected .../archive/refs/heads/main.zip or master.zip".to_owned(),
                )
            })?;
            let branch_ref = require_supported_branch(branch)?;
            let archive_url =
                format!("https://github.com/{owner}/{raw_name}/archive/{branch_ref}.zip");
            (raw_name, vec![(branch_ref, archive_url)])
        }
        ["releases", ..] => {
            return Err(PluginManagerError::InvalidUrl(
                "release/tag URLs are not supported yet; M5b downloads public 'main' or 'master' branches (pinned release support arrives in a later update)".to_owned(),
            ));
        }
        _ => {
            return Err(PluginManagerError::InvalidUrl(
                "unsupported GitHub URL shape; expected https://github.com/<owner>/<repo>, .../tree/{main,master}, or .../archive/refs/heads/{main,master}.zip".to_owned(),
            ));
        }
    };

    Ok(ParsedGitHubRepo {
        owner: owner.to_owned(),
        name: name.to_owned(),
        repo: format!("{owner}/{name}"),
        candidates,
        homepage_url: format!("https://github.com/{owner}/{name}"),
    })
}

/// Validates a GitHub download or redirect URL against HTTPS port 443 and [`GITHUB_ALLOWED_HOSTS`].
///
/// Rejects IPv6 literals, non-443 ports, trailing-dot hostnames, userinfo (`user@host`),
/// control characters / CR-LF, backslashes, spaces, fragments, and plain HTTP (except loopback
/// `127.0.0.1` / `::1` when `allow_http_for_test` is `true`).
pub fn validate_github_https_url(
    raw: &str,
    allow_http_for_test: bool,
) -> Result<ValidatedGitHubUrl, PluginManagerError> {
    if raw.is_empty()
        || raw
            .bytes()
            .any(|b| b.is_ascii_control() || b == b' ' || b == b'\\')
    {
        return Err(PluginManagerError::InvalidUrl(
            "URL is empty or contains invalid characters".to_owned(),
        ));
    }
    if raw.contains('#') {
        return Err(PluginManagerError::InvalidUrl(
            "URL must not contain a fragment".to_owned(),
        ));
    }

    let (scheme_raw, rest) = raw
        .split_once("://")
        .ok_or_else(|| PluginManagerError::InvalidUrl(format!("URL is missing scheme: '{raw}'")))?;
    let scheme = scheme_raw.to_ascii_lowercase();

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_owned()),
        None => (rest, "/".to_owned()),
    };

    if authority.is_empty() || authority.contains('@') || authority.contains('?') {
        return Err(PluginManagerError::InvalidUrl(format!(
            "URL has invalid authority or embedded credentials: '{raw}'"
        )));
    }

    let (host, port_opt, is_ipv6) = parse_authority(authority, raw)?;
    if host.ends_with('.') {
        return Err(PluginManagerError::InvalidUrl(format!(
            "trailing-dot hostname is not allowed: '{host}'"
        )));
    }

    match scheme.as_str() {
        "https" => {
            if is_ipv6 {
                return Err(PluginManagerError::InvalidUrl(
                    "IPv6 literals are not allowed for GitHub HTTPS URLs".to_owned(),
                ));
            }
            let port = port_opt.unwrap_or(443);
            if port != 443 {
                return Err(PluginManagerError::InvalidUrl(format!(
                    "HTTPS URL must use port 443, got port {port}"
                )));
            }
            if !GITHUB_ALLOWED_HOSTS.contains(&host.as_str()) {
                return Err(PluginManagerError::DisallowedHost(host));
            }
            Ok(ValidatedGitHubUrl {
                scheme,
                host,
                port,
                path_and_query,
                full_url: raw.to_owned(),
            })
        }
        "http" => {
            if !allow_http_for_test {
                return Err(PluginManagerError::InvalidUrl(
                    "plain HTTP URLs are rejected; use https://github.com/<owner>/<repo>"
                        .to_owned(),
                ));
            }
            if !matches!(host.as_str(), "127.0.0.1" | "::1") {
                return Err(PluginManagerError::DisallowedHost(format!(
                    "{host} (plain HTTP is allowed on loopback 127.0.0.1 / ::1 in test mode only)"
                )));
            }
            let port = port_opt.unwrap_or(80);
            if port == 0 {
                return Err(PluginManagerError::InvalidUrl(
                    "port 0 is not valid".to_owned(),
                ));
            }
            Ok(ValidatedGitHubUrl {
                scheme,
                host,
                port,
                path_and_query,
                full_url: raw.to_owned(),
            })
        }
        other => Err(PluginManagerError::InvalidUrl(format!(
            "unsupported URL scheme '{other}' (HTTPS required)"
        ))),
    }
}

/// Strictly parses a Git Smart HTTP `info/refs?service=git-upload-pack` pkt-line response
/// and returns the 40-char lowercase commit SHA for `target_ref`.
pub fn parse_pkt_line_ref(data: &[u8], target_ref: &str) -> Result<String, PluginManagerError> {
    if data.is_empty() {
        return Err(PluginManagerError::Network(
            "empty info/refs response".to_owned(),
        ));
    }
    if data.len() > MAX_INFO_REFS_BYTES {
        return Err(PluginManagerError::Network(format!(
            "info/refs response exceeds {MAX_INFO_REFS_BYTES} byte cap"
        )));
    }

    let mut pos = 0usize;
    let mut saw_flush = false;
    let mut found_sha: Option<String> = None;

    while pos < data.len() {
        if pos + 4 > data.len() {
            return Err(PluginManagerError::Network(
                "truncated pkt-line length prefix".to_owned(),
            ));
        }
        let len = parse_pkt_hex_len(&data[pos..pos + 4])?;
        if len == 0 {
            saw_flush = true;
            pos += 4;
            continue;
        }
        if !(4..=MAX_PKT_LINE_LEN).contains(&len) {
            return Err(PluginManagerError::Network(format!(
                "invalid pkt-line length {len}"
            )));
        }
        let end = pos
            .checked_add(len)
            .filter(|&e| e <= data.len())
            .ok_or_else(|| PluginManagerError::Network("truncated pkt-line payload".to_owned()))?;
        let payload = &data[pos + 4..end];
        pos = end;

        let line = payload.strip_suffix(b"\n").unwrap_or(payload);
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        let head = line.split(|&b| b == 0).next().unwrap_or(line);
        if head.iter().any(u8::is_ascii_control) {
            return Err(PluginManagerError::Network(
                "control character in pkt-line ref advertisement".to_owned(),
            ));
        }
        let head_str = std::str::from_utf8(head)
            .map_err(|_| PluginManagerError::Network("non-UTF-8 pkt-line ref line".to_owned()))?;
        let (sha, ref_name) = head_str.split_once(' ').ok_or_else(|| {
            PluginManagerError::Network("malformed pkt-line ref advertisement".to_owned())
        })?;
        if ref_name.is_empty() || ref_name.contains(' ') {
            return Err(PluginManagerError::Network(
                "malformed ref name in pkt-line advertisement".to_owned(),
            ));
        }
        if !is_valid_commit_sha(sha) {
            return Err(PluginManagerError::Network(format!(
                "invalid commit SHA in pkt-line advertisement: '{sha}'"
            )));
        }
        if ref_name == target_ref {
            found_sha = Some(sha.to_owned());
        }
    }

    if !saw_flush {
        return Err(PluginManagerError::Network(
            "info/refs response missing terminating flush-pkt (0000)".to_owned(),
        ));
    }

    found_sha.ok_or_else(|| {
        PluginManagerError::NotFound(format!("ref '{target_ref}' not found in info/refs"))
    })
}

fn parse_pkt_hex_len(bytes: &[u8]) -> Result<usize, PluginManagerError> {
    let mut val = 0usize;
    for &b in bytes {
        let digit = match b {
            b'0'..=b'9' => (b - b'0') as usize,
            b'a'..=b'f' => (b - b'a' + 10) as usize,
            _ => {
                return Err(PluginManagerError::Network(
                    "invalid non-lowercase-hex pkt-line length prefix".to_owned(),
                ));
            }
        };
        val = (val << 4) | digit;
    }
    Ok(val)
}

fn is_valid_commit_sha(sha: &str) -> bool {
    sha.len() == COMMIT_SHA_LEN
        && sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn require_supported_branch(branch: &str) -> Result<String, PluginManagerError> {
    match branch {
        "main" => Ok("refs/heads/main".to_owned()),
        "master" => Ok("refs/heads/master".to_owned()),
        other => Err(PluginManagerError::InvalidUrl(format!(
            "unsupported branch '{other}'; M5b downloads only 'main' or 'master' branches (arbitrary branch and pinned release support arrives in a later update)"
        ))),
    }
}

fn normalize_branch_ref(branch: &str) -> Result<String, PluginManagerError> {
    let short = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    if short.is_empty()
        || short.contains("..")
        || short
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/')))
    {
        return Err(PluginManagerError::InvalidUrl(format!(
            "invalid branch ref '{branch}'"
        )));
    }
    Ok(format!("refs/heads/{short}"))
}

fn parse_repo_slug(repo: &str) -> Result<(&str, &str), PluginManagerError> {
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| PluginManagerError::InvalidUrl(format!("invalid repo slug '{repo}'")))?;
    if name.contains('/') {
        return Err(PluginManagerError::InvalidUrl(format!(
            "invalid repo slug '{repo}'"
        )));
    }
    validate_owner_segment(owner)?;
    validate_repo_segment(name)?;
    Ok((owner, name))
}

fn validate_owner_segment(owner: &str) -> Result<(), PluginManagerError> {
    if owner.is_empty()
        || owner.len() > 100
        || owner.starts_with('-')
        || owner.ends_with('-')
        || !owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(PluginManagerError::InvalidUrl(format!(
            "invalid GitHub owner segment '{owner}'"
        )));
    }
    Ok(())
}

fn validate_repo_segment(name: &str) -> Result<(), PluginManagerError> {
    if name.is_empty()
        || name.len() > 100
        || name == "."
        || name == ".."
        || name.starts_with('.')
        || name.ends_with('.')
        || name.contains("..")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(PluginManagerError::InvalidUrl(format!(
            "invalid GitHub repository segment '{name}'"
        )));
    }
    Ok(())
}

fn parse_authority(
    authority: &str,
    full_url: &str,
) -> Result<(String, Option<u16>, bool), PluginManagerError> {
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
        Ok((ipv6.to_ascii_lowercase(), port, true))
    } else if let Some((host_raw, port_str)) = authority.rsplit_once(':') {
        if host_raw.is_empty() {
            return Err(PluginManagerError::InvalidUrl(format!(
                "empty host in URL: '{full_url}'"
            )));
        }
        Ok((
            host_raw.to_ascii_lowercase(),
            Some(parse_port(port_str, full_url)?),
            false,
        ))
    } else {
        Ok((authority.to_ascii_lowercase(), None, false))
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

fn resolve_redirect_url(base: &ValidatedGitHubUrl, location: &str) -> String {
    if location.contains("://") {
        location.to_owned()
    } else if location.starts_with('/') && !location.starts_with("//") {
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

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;

    use super::*;
    use crate::catalog::PluginSource;

    fn pkt(payload: &[u8]) -> Vec<u8> {
        let len = payload.len() + 4;
        let mut out = format!("{len:04x}").into_bytes();
        out.extend_from_slice(payload);
        out
    }

    type MockResponse = (u16, Vec<(String, String)>, Vec<u8>);

    fn spawn_http_server(responses: Vec<MockResponse>) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let handle = thread::spawn(move || {
            for (status, headers, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req_buf = [0u8; 4096];
                let _ = stream.read(&mut req_buf);
                let reason = match status {
                    200 => "OK",
                    302 => "Found",
                    403 => "Forbidden",
                    404 => "Not Found",
                    429 => "Too Many Requests",
                    _ => "Status",
                };
                let mut head = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("\r\n");
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        (base, handle)
    }

    #[test]
    fn provider_capabilities_and_metadata() {
        let p = GitHubDirectProvider::new();
        assert_eq!(p.kind(), ProviderKind::GitHubDirect);
        assert_eq!(p.display_name(), "GitHub");
        let caps = p.capabilities();
        assert!(caps.supports_direct_url);
        assert!(!caps.supports_listing);
        assert!(!caps.supports_search);
        assert!(!caps.supports_signature_verification);
        assert_eq!(
            p.list(&CatalogQuery::default()).unwrap_err(),
            PluginManagerError::ProviderNotEnabled(ProviderKind::GitHubDirect)
        );
    }

    #[test]
    fn parse_bare_and_explicit_branch_urls() {
        for raw in [
            "https://github.com/acme/glow",
            "https://github.com/acme/glow/",
            "https://github.com/acme/glow.git",
            "https://github.com/acme/glow.git/",
        ] {
            let parsed = parse_public_github_url(raw).unwrap();
            assert_eq!(parsed.repo, "acme/glow");
            assert_eq!(parsed.homepage_url, "https://github.com/acme/glow");
            assert_eq!(
                parsed.candidates,
                vec![
                    (
                        "refs/heads/main".to_owned(),
                        "https://github.com/acme/glow/archive/refs/heads/main.zip".to_owned(),
                    ),
                    (
                        "refs/heads/master".to_owned(),
                        "https://github.com/acme/glow/archive/refs/heads/master.zip".to_owned(),
                    ),
                ]
            );
        }

        for (raw, expected_ref, expected_url) in [
            (
                "https://github.com/acme/glow/tree/main",
                "refs/heads/main",
                "https://github.com/acme/glow/archive/refs/heads/main.zip",
            ),
            (
                "https://github.com/acme/glow/tree/master/",
                "refs/heads/master",
                "https://github.com/acme/glow/archive/refs/heads/master.zip",
            ),
            (
                "https://github.com/acme/glow/archive/refs/heads/main.zip",
                "refs/heads/main",
                "https://github.com/acme/glow/archive/refs/heads/main.zip",
            ),
            (
                "https://github.com/acme/glow/archive/refs/heads/master.zip",
                "refs/heads/master",
                "https://github.com/acme/glow/archive/refs/heads/master.zip",
            ),
        ] {
            let parsed = parse_public_github_url(raw).unwrap();
            assert_eq!(
                parsed.candidates,
                vec![(expected_ref.to_owned(), expected_url.to_owned())]
            );
        }
    }

    #[test]
    fn parse_rejects_invalid_and_unsupported_urls() {
        let cases = [
            "http://github.com/acme/glow",
            "https://user:pass@github.com/acme/glow",
            "https://gitlab.com/acme/glow",
            "https://api.github.com/repos/acme/glow",
            "https://codeload.github.com/acme/glow/zip/refs/heads/main",
            "https://github.com:8443/acme/glow",
            "https://github.com./acme/glow",
            "https://github.com/acme/glow#readme",
            "https://github.com/acme/glow?token=secret",
            "https://github.com/acme/glow/releases/tag/v1.0.0",
            "https://github.com/acme/glow/releases/download/v1.0.0/glow.zip",
            "https://github.com/acme/glow/tree/develop",
            "https://github.com/acme/glow/archive/refs/heads/dev.zip",
            "https://github.com/acme/glow/tree/main/subdir",
            "https://github.com/acme/../glow",
            "https://github.com/acme",
            "https://github.com/",
            "https://github.com/acme/glow\r\nX-Injected: 1",
        ];
        for raw in cases {
            assert!(
                parse_public_github_url(raw).is_err(),
                "expected rejection for '{raw}'"
            );
        }

        let rel_err = parse_public_github_url("https://github.com/acme/glow/releases/tag/v1.0")
            .unwrap_err()
            .to_string();
        assert!(rel_err.contains("release") && rel_err.contains("main"));

        let branch_err = parse_public_github_url("https://github.com/acme/glow/tree/develop")
            .unwrap_err()
            .to_string();
        assert!(branch_err.contains("develop") && branch_err.contains("main"));
    }

    #[test]
    fn validate_github_https_url_enforces_allowlist_and_strict_rules() {
        for host in GITHUB_ALLOWED_HOSTS {
            assert!(validate_github_https_url(&format!("https://{host}/a/b"), false).is_ok());
            assert!(validate_github_https_url(&format!("https://{host}:443/a/b"), false).is_ok());
        }

        let rejected = [
            "http://github.com/a/b",
            "http://127.0.0.1:8080/a/b",
            "https://github.com:8443/a/b",
            "https://github.com./a/b",
            "https://github.com.evil.example/a/b",
            "https://gitlab.com/a/b",
            "https://api.github.com/repos/a/b",
            "https://user@github.com/a/b",
            "https://github.com/a/b#frag",
            "https://github.com/a/b\r\n",
            "https://github.com/a/b\n",
            "https://[::1]:443/a/b",
            "https://[2001:db8::1]/a/b",
            "ftp://github.com/a/b",
            "https://github.com/a\\b",
        ];
        for url in rejected {
            assert!(
                validate_github_https_url(url, false).is_err(),
                "expected rejection for '{url}'"
            );
        }

        // Test mode allows loopback HTTP only.
        assert!(validate_github_https_url("http://127.0.0.1:12345/x", true).is_ok());
        assert!(validate_github_https_url("http://[::1]:12345/x", true).is_ok());
        assert!(validate_github_https_url("http://localhost:12345/x", true).is_err());
        assert!(validate_github_https_url("http://example.com/x", true).is_err());
        assert!(validate_github_https_url("https://[::1]:443/x", true).is_err());
        assert!(validate_github_https_url("https://evil.example/x", true).is_err());
    }

    #[test]
    fn parse_pkt_line_ref_valid_and_malformed() {
        let main_sha = "1111111111111111111111111111111111111111";
        let master_sha = "2222222222222222222222222222222222222222";
        let mut body = Vec::new();
        body.extend_from_slice(&pkt(b"# service=git-upload-pack\n"));
        body.extend_from_slice(b"0000");
        body.extend_from_slice(&pkt(format!(
            "{main_sha} HEAD\0multi_ack symref=HEAD:refs/heads/main\n"
        )
        .as_bytes()));
        body.extend_from_slice(&pkt(format!("{main_sha} refs/heads/main\n").as_bytes()));
        body.extend_from_slice(&pkt(format!("{master_sha} refs/heads/master\n").as_bytes()));
        body.extend_from_slice(b"0000");

        assert_eq!(
            parse_pkt_line_ref(&body, "refs/heads/main").unwrap(),
            main_sha
        );
        assert_eq!(
            parse_pkt_line_ref(&body, "refs/heads/master").unwrap(),
            master_sha
        );
        assert!(matches!(
            parse_pkt_line_ref(&body, "refs/heads/missing"),
            Err(PluginManagerError::NotFound(_))
        ));

        // Reject malformed cases.
        assert!(parse_pkt_line_ref(b"", "refs/heads/main").is_err());
        assert!(parse_pkt_line_ref(b"000", "refs/heads/main").is_err());
        assert!(parse_pkt_line_ref(b"00030000", "refs/heads/main").is_err());
        assert!(parse_pkt_line_ref(b"000Aabcd0000", "refs/heads/main").is_err()); // uppercase hex
        assert!(parse_pkt_line_ref(b"0010short", "refs/heads/main").is_err()); // truncated
        assert!(parse_pkt_line_ref(&pkt(b"# no flush\n"), "refs/heads/main").is_err());
        let mut bad_sha = Vec::new();
        bad_sha.extend_from_slice(&pkt(b"notasha refs/heads/main\n"));
        bad_sha.extend_from_slice(b"0000");
        assert!(parse_pkt_line_ref(&bad_sha, "refs/heads/main").is_err());
    }

    #[test]
    fn fetch_branch_head_sha_and_check_update_via_loopback() {
        let sha_v1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let sha_v2 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let mut ad_v1 = Vec::new();
        ad_v1.extend_from_slice(&pkt(b"# service=git-upload-pack\n"));
        ad_v1.extend_from_slice(b"0000");
        ad_v1.extend_from_slice(&pkt(format!("{sha_v1} refs/heads/main\n").as_bytes()));
        ad_v1.extend_from_slice(b"0000");

        let mut ad_v2 = Vec::new();
        ad_v2.extend_from_slice(&pkt(b"# service=git-upload-pack\n"));
        ad_v2.extend_from_slice(b"0000");
        ad_v2.extend_from_slice(&pkt(format!("{sha_v2} refs/heads/main\n").as_bytes()));
        ad_v2.extend_from_slice(b"0000");

        let oversized = vec![b'0'; MAX_INFO_REFS_BYTES + 1];

        let (base, handle) = spawn_http_server(vec![
            (200, vec![], ad_v1.clone()),
            (200, vec![], ad_v2),
            (429, vec![], Vec::new()),
            (403, vec![], Vec::new()),
            (200, vec![], oversized),
            (
                302,
                vec![("Location".to_owned(), "https://evil.example/x".to_owned())],
                Vec::new(),
            ),
        ]);

        let provider = GitHubDirectProvider::new_for_test(&base);
        let resolved = provider
            .resolve_install(&InstallTarget::DirectUrl(
                "https://github.com/acme/glow".to_owned(),
            ))
            .unwrap();
        assert_eq!(
            resolved.candidates[0].1,
            format!("{base}/acme/glow/archive/refs/heads/main.zip")
        );

        let src = PluginSource::GitHost {
            host: AllowedHost::GitHub,
            repo: "acme/glow".to_owned(),
            subpath: None,
            resolved_ref: "refs/heads/main".to_owned(),
            resolved_commit: Some(sha_v1.to_owned()),
            asset_url: format!("{base}/acme/glow/archive/refs/heads/main.zip"),
            sha256: "c".repeat(64),
        };

        assert_eq!(provider.check_update(&src).unwrap(), UpdateStatus::UpToDate);
        assert_eq!(
            provider.check_update(&src).unwrap(),
            UpdateStatus::UpdateAvailable {
                latest_ref: "refs/heads/main".to_owned(),
                latest_commit: Some(sha_v2.to_owned()),
                latest_version: None,
            }
        );
        assert!(matches!(
            provider.check_update(&src),
            Err(PluginManagerError::RateLimited(_))
        ));
        assert!(matches!(
            provider.check_update(&src),
            Err(PluginManagerError::RateLimited(_))
        ));
        assert!(matches!(
            provider.fetch_branch_head_sha("acme/glow", "main"),
            Err(PluginManagerError::Network(_))
        ));
        assert!(matches!(
            provider.fetch_branch_head_sha("acme/glow", "main"),
            Err(PluginManagerError::DisallowedHost(_))
        ));

        handle.join().unwrap();
    }
}
