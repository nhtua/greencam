//! Background GitHub release update check (framework-blind, zero egui imports).
//!
//! Sends a single `GET` to [`RELEASES_LATEST_URL`] with `max_redirects(0)` so
//! GitHub's `302 Location: .../releases/tag/<tag>` response is inspected
//! without hitting unauthenticated `api.github.com` REST rate limits or
//! downloading the release HTML page.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use greencam_plugin::catalog::github_direct::validate_github_https_url;

/// GitHub releases page that redirects to the latest published non-prerelease tag.
pub const RELEASES_LATEST_URL: &str = "https://github.com/nhtua/greencam/releases/latest";

/// Exact HTTPS prefix required on the redirect `Location` in production mode.
pub const RELEASES_TAG_PREFIX: &str = "https://github.com/nhtua/greencam/releases/tag/";

/// Exact HTTPS URL of the releases index (returned when no non-prerelease exists).
const RELEASES_INDEX_SUFFIX: &str = "/nhtua/greencam/releases";

/// Minimum delay between automatic update checks (`24 h`).
pub const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Parsed `MAJOR.MINOR.PATCH` release version.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ReleaseVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

/// Metadata for a newer published release.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AvailableUpdate {
    /// Normalized numeric version string without leading `v` (e.g. `"2.4.0"`).
    pub version: String,
    /// Raw release tag from GitHub (e.g. `"v2.4.0"`).
    pub tag: String,
    /// Validated HTTPS release page URL (e.g. `https://github.com/nhtua/greencam/releases/tag/v2.4.0`).
    pub url: String,
}

/// Configuration for [`check_for_update`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateCheckConfig {
    /// Current running application version (e.g. `env!("CARGO_PKG_VERSION")`).
    pub current_version: String,
    /// URL to query (`RELEASES_LATEST_URL` in production).
    pub latest_url: String,
    /// Expected `Location` prefix for release tags (`RELEASES_TAG_PREFIX` in production).
    pub tag_url_prefix: String,
    /// Allows loopback HTTP mock servers in unit tests only.
    pub allow_http_for_test: bool,
}

impl Default for UpdateCheckConfig {
    fn default() -> Self {
        Self {
            current_version: env!("CARGO_PKG_VERSION").to_owned(),
            latest_url: RELEASES_LATEST_URL.to_owned(),
            tag_url_prefix: RELEASES_TAG_PREFIX.to_owned(),
            allow_http_for_test: false,
        }
    }
}

/// Result of a single release check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateCheckResult {
    /// Running version is current (or no published non-prerelease exists yet).
    UpToDate,
    /// A strictly newer stable release is published on GitHub.
    UpdateAvailable(AvailableUpdate),
    /// Network, HTTP, or validation failure (logged quietly; never alerts the user).
    Failed(String),
}

/// Returns current UNIX epoch seconds (`0` if the system clock precedes 1970).
#[must_use]
pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Returns `true` when automatic update checking is enabled and the throttle
/// interval ([`CHECK_INTERVAL_SECS`]) has elapsed since `last_check_unix`.
#[must_use]
pub const fn should_check(enabled: bool, last_check_unix: Option<u64>, now_unix: u64) -> bool {
    if !enabled {
        return false;
    }
    match last_check_unix {
        None => true,
        Some(last) => now_unix.saturating_sub(last) >= CHECK_INTERVAL_SECS,
    }
}

/// Parses a `MAJOR.MINOR.PATCH` version string with an optional single leading
/// `v`/`V` and optional `+build` metadata. Rejects prerelease tags (`-rc.1`).
#[must_use]
pub fn parse_release_version(raw: &str) -> Option<ReleaseVersion> {
    let trimmed = raw.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = without_v.split('+').next()?;
    if core.is_empty() || core.contains('-') {
        return None;
    }
    let mut parts = core.split('.');
    let major = parse_u64_digits(parts.next()?)?;
    let minor = parse_u64_digits(parts.next()?)?;
    let patch = parse_u64_digits(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(ReleaseVersion {
        major,
        minor,
        patch,
    })
}

fn parse_u64_digits(segment: &str) -> Option<u64> {
    if segment.is_empty() || !segment.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    segment.parse::<u64>().ok()
}

fn resolve_redirect_url(
    base_scheme: &str,
    base_host: &str,
    base_port: u16,
    location: &str,
) -> String {
    if location.contains("://") {
        location.to_owned()
    } else if location.starts_with('/') && !location.starts_with("//") {
        let default_port = if base_scheme == "https" { 443 } else { 80 };
        if base_port == default_port {
            format!("{base_scheme}://{base_host}{location}")
        } else {
            format!("{base_scheme}://{base_host}:{base_port}{location}")
        }
    } else {
        location.to_owned()
    }
}

/// Checks `cfg.latest_url` for a newer stable GitHub release without following redirects.
#[must_use]
pub fn check_for_update(cfg: &UpdateCheckConfig) -> UpdateCheckResult {
    let Some(current) = parse_release_version(&cfg.current_version) else {
        return UpdateCheckResult::Failed(format!(
            "invalid current version '{}'",
            cfg.current_version
        ));
    };

    let req_url = match validate_github_https_url(&cfg.latest_url, cfg.allow_http_for_test) {
        Ok(validated) => validated,
        Err(err) => return UpdateCheckResult::Failed(format!("invalid release URL: {err}")),
    };

    let agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(READ_TIMEOUT))
        .build()
        .new_agent();

    let user_agent = format!("greencam/{}", cfg.current_version);
    let response = match agent
        .get(&req_url.full_url)
        .header("User-Agent", &user_agent)
        .call()
    {
        Ok(resp) => resp,
        Err(err) => {
            return UpdateCheckResult::Failed(format!("update check request failed: {err}"))
        }
    };

    let status = response.status().as_u16();
    if status == 404 {
        return UpdateCheckResult::UpToDate;
    }
    if !matches!(status, 301 | 302 | 303 | 307 | 308) {
        return UpdateCheckResult::Failed(format!(
            "unexpected HTTP {status} from releases endpoint"
        ));
    }

    let Some(raw_location) = response
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
    else {
        return UpdateCheckResult::Failed(format!(
            "redirect HTTP {status} missing valid Location header"
        ));
    };

    let location = resolve_redirect_url(&req_url.scheme, &req_url.host, req_url.port, raw_location);
    let validated_loc = match validate_github_https_url(&location, cfg.allow_http_for_test) {
        Ok(v) => v,
        Err(err) => {
            return UpdateCheckResult::Failed(format!("rejected redirect Location: {err}"));
        }
    };
    if req_url.scheme == "https" && validated_loc.scheme != "https" {
        return UpdateCheckResult::Failed("HTTP downgrade across redirect is rejected".to_owned());
    }

    // No published non-prerelease release: GitHub redirects to `/<owner>/<repo>/releases`.
    let path = validated_loc.path_and_query.trim_end_matches('/');
    if path == RELEASES_INDEX_SUFFIX || path == "/releases" {
        return UpdateCheckResult::UpToDate;
    }

    let Some(tag) = location.strip_prefix(&cfg.tag_url_prefix) else {
        return UpdateCheckResult::Failed(format!(
            "redirect Location '{location}' does not match release tag prefix"
        ));
    };
    if tag.is_empty()
        || tag
            .bytes()
            .any(|b| b == b'/' || b == b'?' || b == b'#' || b == b' ' || b.is_ascii_control())
    {
        return UpdateCheckResult::Failed(format!("invalid release tag '{tag}'"));
    }

    let Some(remote) = parse_release_version(tag) else {
        return UpdateCheckResult::Failed(format!("unparseable release tag '{tag}'"));
    };

    if remote > current {
        UpdateCheckResult::UpdateAvailable(AvailableUpdate {
            version: format!("{}.{}.{}", remote.major, remote.minor, remote.patch),
            tag: tag.to_owned(),
            url: location,
        })
    } else {
        UpdateCheckResult::UpToDate
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    fn spawn_mock_response(status_line: &'static str, location: Option<String>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let loc_header = location
                    .map(|loc| format!("Location: {loc}\r\n"))
                    .unwrap_or_default();
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\n{loc_header}Content-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        format!("http://127.0.0.1:{}", addr.port())
    }

    fn test_cfg(base: &str, current: &str) -> UpdateCheckConfig {
        UpdateCheckConfig {
            current_version: current.to_owned(),
            latest_url: format!("{base}/nhtua/greencam/releases/latest"),
            tag_url_prefix: format!("{base}/nhtua/greencam/releases/tag/"),
            allow_http_for_test: true,
        }
    }

    #[test]
    fn parse_release_version_handles_valid_and_invalid_inputs() {
        assert_eq!(
            parse_release_version("v2.4.0"),
            Some(ReleaseVersion {
                major: 2,
                minor: 4,
                patch: 0
            })
        );
        assert_eq!(
            parse_release_version("2.3.1+build.9"),
            Some(ReleaseVersion {
                major: 2,
                minor: 3,
                patch: 1
            })
        );
        assert_eq!(
            parse_release_version("V10.0.2"),
            Some(ReleaseVersion {
                major: 10,
                minor: 0,
                patch: 2
            })
        );
        assert_eq!(parse_release_version("v2.4.0-rc.1"), None);
        assert_eq!(parse_release_version("vv2.4.0"), None);
        assert_eq!(parse_release_version("2.4"), None);
        assert_eq!(parse_release_version("2.4.0.1"), None);
        assert_eq!(parse_release_version(""), None);
    }

    #[test]
    fn should_check_respects_flag_and_24h_throttle() {
        assert!(!should_check(false, None, 10_000));
        assert!(should_check(true, None, 10_000));
        assert!(!should_check(
            true,
            Some(10_000),
            10_000 + CHECK_INTERVAL_SECS - 1
        ));
        assert!(should_check(
            true,
            Some(10_000),
            10_000 + CHECK_INTERVAL_SECS
        ));
        assert!(!should_check(true, Some(20_000), 10_000));
    }

    #[test]
    fn check_for_update_detects_newer_release_via_302_redirect() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        let base = format!("http://127.0.0.1:{port}");
        let expected_url = format!("{base}/nhtua/greencam/releases/tag/v2.4.0");
        let loc = expected_url.clone();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(resp.as_bytes());
        });

        let result = check_for_update(&test_cfg(&base, "2.3.0"));
        assert_eq!(
            result,
            UpdateCheckResult::UpdateAvailable(AvailableUpdate {
                version: "2.4.0".to_owned(),
                tag: "v2.4.0".to_owned(),
                url: expected_url,
            })
        );
    }

    #[test]
    fn check_for_update_reports_up_to_date_for_same_older_or_no_release() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        let base = format!("http://127.0.0.1:{port}");
        let same = format!("{base}/nhtua/greencam/releases/tag/v2.3.0");
        let older = format!("{base}/nhtua/greencam/releases/tag/v2.2.9");
        let index = format!("{base}/nhtua/greencam/releases");
        let responses = [
            format!("HTTP/1.1 302 Found\r\nLocation: {same}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            format!("HTTP/1.1 302 Found\r\nLocation: {older}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            format!("HTTP/1.1 302 Found\r\nLocation: {index}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
        ];
        thread::spawn(move || {
            for resp in responses {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        for _ in 0..4 {
            assert_eq!(
                check_for_update(&test_cfg(&base, "2.3.0")),
                UpdateCheckResult::UpToDate
            );
        }
    }

    #[test]
    fn check_for_update_rejects_disallowed_redirect_and_errors() {
        let bad_host = spawn_mock_response(
            "302 Found",
            Some("https://evil.example/releases/tag/v9.9.9".to_owned()),
        );
        assert!(matches!(
            check_for_update(&test_cfg(&bad_host, "2.3.0")),
            UpdateCheckResult::Failed(_)
        ));

        let err_status = spawn_mock_response("500 Internal Server Error", None);
        assert!(matches!(
            check_for_update(&test_cfg(&err_status, "2.3.0")),
            UpdateCheckResult::Failed(_)
        ));
    }

    #[test]
    fn check_for_update_rejects_https_to_http_downgrade_url() {
        let cfg = UpdateCheckConfig {
            current_version: "2.3.0".to_owned(),
            latest_url: "http://github.com/nhtua/greencam/releases/latest".to_owned(),
            tag_url_prefix: RELEASES_TAG_PREFIX.to_owned(),
            allow_http_for_test: false,
        };
        assert!(matches!(
            check_for_update(&cfg),
            UpdateCheckResult::Failed(_)
        ));
    }

    /// Hits real GitHub Releases; run with:
    /// `cargo test -p greencam-ui --lib live_github_release_check -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_github_release_check() {
        let cfg = UpdateCheckConfig::default();
        let result = check_for_update(&cfg);
        println!("current={} result={result:?}", cfg.current_version);
        assert!(
            !matches!(result, UpdateCheckResult::Failed(_)),
            "live check failed: {result:?}"
        );
    }
}
