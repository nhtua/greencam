//! Framework-blind GIPHY web search, thumbnail decode, and GIF download helper.
//!
//! Fetches public `https://giphy.com/search/<slug>` SSR pages directly from
//! the user's machine (zero shared API key, zero `egui`/`winit`/`rfd` imports),
//! parses the server-rendered grid items, enforces client-side request pacing
//! and `429`/`403`/`503` cooldowns, and saves selected GIFs locally so saved
//! Looks keep referencing a persistent file on disk.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_gpu::limits::GpuLimits;
use greencam_gpu::texture::{decode_asset, AssetSource};

/// Base URL for public GIPHY web search pages.
pub const GIPHY_WEB_BASE: &str = "https://giphy.com";

/// Initial number of tiles shown in the modal (3 rows × 5 columns).
pub const GIF_PAGE_SIZE: usize = 15;

/// Fixed column count in the modal grid.
pub const GIF_GRID_COLUMNS: usize = 5;

/// Maximum remote search pages fetched per query (`0` = relevant, `1` = recent).
pub const MAX_REMOTE_PAGES: u8 = 2;

/// Minimum interval between outbound search page requests per user.
pub const SEARCH_MIN_INTERVAL: Duration = Duration::from_millis(1500);

/// Maximum concurrent thumbnail requests allowed at once.
pub const MAX_CONCURRENT_THUMBNAILS: usize = 4;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const READ_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_SEARCH_HTML_BYTES: usize = 4 * 1024 * 1024;
const MAX_THUMBNAIL_BYTES: usize = 4 * 1024 * 1024;
const MAX_DOWNLOAD_GIF_BYTES: usize = 32 * 1024 * 1024;
const SEARCH_CACHE_CAPACITY: usize = 32;
const BACKOFF_INITIAL_SECS: u64 = 15;
const BACKOFF_MAX_SECS: u64 = 120;
const RETRY_AFTER_MAX_SECS: u64 = 300;

/// Standard desktop browser User-Agent header for public GIPHY page requests.
const BROWSER_USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64; rv:136.0) Gecko/20100101 Firefox/136.0";

/// Which GIPHY catalog tab is queried.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum GiphyKind {
    #[default]
    Gifs,
    Stickers,
}

/// One parsed GIPHY search result.
#[derive(Clone, Debug, PartialEq)]
pub struct GiphyItem {
    pub id: String,
    pub title: String,
    pub aspect_ratio: f32,
    pub is_sticker: bool,
    /// Preferred lightweight static thumbnail URL (`200_s.gif`).
    pub preview_url: String,
    /// Fallback preview URL from the HTML `<img>` tag.
    pub fallback_preview_url: String,
    /// Preferred full animated GIF URL (`giphy.gif`).
    pub download_url: String,
    /// Fallback animated GIF URL from the HTML `<img>` tag.
    pub fallback_download_url: String,
}

/// Decoded single-frame premultiplied RGBA8 thumbnail ready for UI texture upload.
#[derive(Clone, Debug)]
pub struct DecodedThumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba_premultiplied: Vec<u8>,
}

/// One locally cached GIF saved inside GreenCam's `giphy_stickers` data folder.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadedGif {
    pub id: String,
    pub path: PathBuf,
    pub modified_unix_ms: u128,
}

/// Configuration for GIPHY HTTP requests (overridable for loopback unit tests).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GiphyClientConfig {
    pub web_base: String,
    /// Allows `http://127.0.0.1` / `http://localhost` in unit tests only.
    pub allow_http_for_test: bool,
}

impl Default for GiphyClientConfig {
    fn default() -> Self {
        Self {
            web_base: GIPHY_WEB_BASE.to_owned(),
            allow_http_for_test: false,
        }
    }
}

/// Failure modes surfaced by GIPHY search or download calls.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GiphyError {
    EmptyQuery,
    /// Remote returned `429`/`403`/`503` or an anti-bot/rate-limit response.
    RateLimited {
        retry_after_secs: Option<u64>,
    },
    /// Rejected non-HTTPS or non-GIPHY URL/redirect.
    InvalidUrl(String),
    /// Network transport or unexpected HTTP status.
    Network(String),
    /// Corrupt or non-GIF payload, or oversized response.
    InvalidMedia(String),
    /// Local filesystem write failure.
    Io(String),
}

impl fmt::Display for GiphyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyQuery => write!(f, "Enter a search keyword."),
            Self::RateLimited {
                retry_after_secs: Some(secs),
            } => write!(f, "Rate limited by GIPHY. Try again in {secs}s."),
            Self::RateLimited {
                retry_after_secs: None,
            } => write!(
                f,
                "Rate limited by GIPHY. Please wait a moment and try again."
            ),
            Self::InvalidUrl(msg) => write!(f, "Rejected GIPHY URL: {msg}"),
            Self::Network(msg) => write!(f, "GIPHY request failed: {msg}"),
            Self::InvalidMedia(msg) => write!(f, "Invalid GIF media: {msg}"),
            Self::Io(msg) => write!(f, "Could not save GIF: {msg}"),
        }
    }
}

impl std::error::Error for GiphyError {}

/// Client-side pacing and exponential backoff after HTTP `429`/`403`/`503`.
#[derive(Clone, Debug, Default)]
pub struct GiphyRateLimiter {
    last_request: Option<Instant>,
    blocked_until: Option<Instant>,
    backoff_streak: u32,
}

impl GiphyRateLimiter {
    /// Returns `Ok(())` when a new search request may proceed, or `Err(wait)`
    /// with the remaining cooldown duration.
    pub fn check_allowed(&self, now: Instant) -> Result<(), Duration> {
        if let Some(until) = self.blocked_until {
            if now < until {
                return Err(until.saturating_duration_since(now));
            }
        }
        if let Some(last) = self.last_request {
            let elapsed = now.saturating_duration_since(last);
            if elapsed < SEARCH_MIN_INTERVAL {
                return Err(SEARCH_MIN_INTERVAL.saturating_sub(elapsed));
            }
        }
        Ok(())
    }

    /// Records the start of an outbound search request.
    pub fn record_request(&mut self, now: Instant) {
        self.last_request = Some(now);
    }

    /// Clears backoff streak after a successful search response.
    pub fn record_success(&mut self) {
        self.backoff_streak = 0;
        self.blocked_until = None;
    }

    /// Arms a cooldown after a rate-limit/challenge response and returns the
    /// cooldown duration in seconds.
    pub fn record_rate_limit(&mut self, now: Instant, retry_after_secs: Option<u64>) -> u64 {
        let secs = match retry_after_secs {
            Some(s) if s > 0 => s.min(RETRY_AFTER_MAX_SECS),
            _ => {
                let shift = self.backoff_streak.min(4);
                let computed = BACKOFF_INITIAL_SECS.saturating_mul(1u64 << shift);
                self.backoff_streak = self.backoff_streak.saturating_add(1);
                computed.min(BACKOFF_MAX_SECS)
            }
        };
        self.blocked_until = Some(now + Duration::from_secs(secs));
        secs
    }

    /// Remaining cooldown seconds (if actively backed off by remote limit).
    #[must_use]
    pub fn blocked_remaining_secs(&self, now: Instant) -> Option<u64> {
        let until = self.blocked_until?;
        if now < until {
            Some(until.saturating_duration_since(now).as_secs().max(1))
        } else {
            None
        }
    }
}

/// Bounded in-memory cache of parsed search pages for the current session.
#[derive(Clone, Debug, Default)]
pub struct GiphySearchCache {
    order: VecDeque<(String, GiphyKind, u8)>,
    entries: HashMap<(String, GiphyKind, u8), Vec<GiphyItem>>,
}

impl GiphySearchCache {
    #[must_use]
    pub fn get(&self, slug: &str, kind: GiphyKind, page: u8) -> Option<&[GiphyItem]> {
        self.entries
            .get(&(slug.to_owned(), kind, page))
            .map(Vec::as_slice)
    }

    pub fn insert(&mut self, slug: String, kind: GiphyKind, page: u8, items: Vec<GiphyItem>) {
        let key = (slug, kind, page);
        if let Some(slot) = self.entries.get_mut(&key) {
            *slot = items;
            return;
        }
        while self.order.len() >= SEARCH_CACHE_CAPACITY {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, items);
    }
}

/// Converts a free-text query into a GIPHY URL slug (e.g. `"Funny Cats!"` → `"funny-cats"`).
#[must_use]
pub fn slugify_query(raw: &str) -> Option<String> {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 80 {
            break;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        None
    } else {
        Some(slug)
    }
}

/// Builds the GIPHY search page URL for `query`, `kind`, and `page` (`0` or `1`).
pub fn build_search_url(
    cfg: &GiphyClientConfig,
    query: &str,
    kind: GiphyKind,
    page: u8,
) -> Result<String, GiphyError> {
    let slug = slugify_query(query).ok_or(GiphyError::EmptyQuery)?;
    let base = cfg.web_base.trim_end_matches('/');
    let suffix = match kind {
        GiphyKind::Gifs => "",
        GiphyKind::Stickers => "-stickers",
    };
    let sort = if page == 0 { "" } else { "?sort=recent" };
    let url = format!("{base}/search/{slug}{suffix}{sort}");
    validate_giphy_web_url(&url, cfg.allow_http_for_test)?;
    Ok(url)
}

/// Validates that `id` is a safe GIPHY identifier (ASCII alphanumeric/`-`/`_`, `1..=64`).
#[must_use]
pub fn is_valid_giphy_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Extracts `(scheme, host)` from an ASCII HTTP(S) URL.
fn parse_scheme_and_host(url: &str) -> Result<(&str, &str), GiphyError> {
    if url.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return Err(GiphyError::InvalidUrl(
            "URL contains invalid characters".into(),
        ));
    }
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| GiphyError::InvalidUrl("missing URL scheme".into()))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(GiphyError::InvalidUrl("invalid URL authority".into()));
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches('.');
    if host.is_empty() {
        return Err(GiphyError::InvalidUrl("missing URL host".into()));
    }
    Ok((scheme, host))
}

fn is_test_loopback(scheme: &str, host: &str, allow_http_for_test: bool) -> bool {
    allow_http_for_test
        && scheme.eq_ignore_ascii_case("http")
        && (host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost"))
}

/// Allows only `https://giphy.com/...` or `https://www.giphy.com/...` (plus
/// loopback HTTP when `allow_http_for_test` is enabled).
pub fn validate_giphy_web_url(url: &str, allow_http_for_test: bool) -> Result<(), GiphyError> {
    let (scheme, host) = parse_scheme_and_host(url)?;
    if is_test_loopback(scheme, host, allow_http_for_test) {
        return Ok(());
    }
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(GiphyError::InvalidUrl("only HTTPS URLs are allowed".into()));
    }
    if host.eq_ignore_ascii_case("giphy.com") || host.eq_ignore_ascii_case("www.giphy.com") {
        return Ok(());
    }
    Err(GiphyError::InvalidUrl(format!(
        "host '{host}' is not giphy.com"
    )))
}

/// Allows only GIPHY media CDN hosts (`https://media*.giphy.com/...` and
/// `https://i.giphy.com/...`), preventing redirects or HTML payloads from
/// pointing downloads at arbitrary third-party hosts.
pub fn validate_giphy_media_url(url: &str, allow_http_for_test: bool) -> Result<(), GiphyError> {
    let (scheme, host) = parse_scheme_and_host(url)?;
    if is_test_loopback(scheme, host, allow_http_for_test) {
        return Ok(());
    }
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(GiphyError::InvalidUrl(
            "only HTTPS media URLs are allowed".into(),
        ));
    }
    let lower = host.to_ascii_lowercase();
    if lower == "i.giphy.com" || lower == "media.giphy.com" {
        return Ok(());
    }
    if let Some(prefix) = lower.strip_suffix(".giphy.com") {
        if let Some(digits) = prefix.strip_prefix("media") {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return Ok(());
            }
        }
    }
    Err(GiphyError::InvalidUrl(format!(
        "host '{host}' is not a GIPHY media CDN"
    )))
}

/// Parses server-rendered GIPHY search HTML (`<a ... data-giphy-id="...">...<img src="..." alt="..."/>...</a>`).
#[must_use]
pub fn parse_search_html(html: &str, allow_http_for_test: bool) -> Vec<GiphyItem> {
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    let needle = "data-giphy-id=\"";
    let mut cursor = 0usize;

    while let Some(rel_pos) = html[cursor..].find(needle) {
        let attr_pos = cursor + rel_pos;
        let id_start = attr_pos + needle.len();
        let Some(id_rel_end) = html[id_start..].find('"') else {
            break;
        };
        let id = &html[id_start..id_start + id_rel_end];
        cursor = id_start + id_rel_end + 1;

        if !is_valid_giphy_id(id) || seen.contains(id) {
            continue;
        }

        // Locate the enclosing `<a ...>` open tag and its closing `</a>`.
        let anchor_start = html[..attr_pos].rfind("<a ").unwrap_or(attr_pos);
        let Some(anchor_end_rel) = html[id_start..].find("</a>") else {
            continue;
        };
        let anchor_html = &html[anchor_start..id_start + anchor_end_rel];
        let open_tag_end = anchor_html.find('>').unwrap_or(anchor_html.len());
        let open_tag = &anchor_html[..open_tag_end];

        let is_sticker = extract_attr(open_tag, "data-giphy-is-sticker")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let aspect_ratio = extract_aspect_ratio(open_tag).unwrap_or(1.0);

        // Extract `<img ...>` inside the anchor.
        let Some(img_rel) = anchor_html.find("<img") else {
            continue;
        };
        let img_slice = &anchor_html[img_rel..];
        let img_end = img_slice.find('>').unwrap_or(img_slice.len());
        let img_tag = &img_slice[..img_end];

        let Some(raw_src) = extract_attr(img_tag, "src") else {
            continue;
        };
        let src = unescape_html(raw_src);
        if validate_giphy_media_url(&src, allow_http_for_test).is_err() {
            continue;
        }

        let title = extract_attr(img_tag, "alt")
            .map(unescape_html)
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "GIPHY".to_owned());

        let (preview_url, download_url) = derive_media_urls(&src);
        seen.insert(id.to_owned());
        items.push(GiphyItem {
            id: id.to_owned(),
            title,
            aspect_ratio,
            is_sticker,
            preview_url,
            fallback_preview_url: src.clone(),
            download_url,
            fallback_download_url: src,
        });
    }

    items
}

fn extract_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let name_bytes = name.as_bytes();
    let mut i = 0usize;
    while i + name_bytes.len() + 2 <= bytes.len() {
        if &bytes[i..i + name_bytes.len()] == name_bytes {
            let preceded_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            let after = i + name_bytes.len();
            if preceded_ok && bytes.get(after) == Some(&b'=') {
                let quote = *bytes.get(after + 1)?;
                if quote == b'"' || quote == b'\'' {
                    let val_start = after + 2;
                    let rest = &tag[val_start..];
                    let val_end = rest.find(quote as char)?;
                    return Some(&rest[..val_end]);
                }
            }
        }
        i += 1;
    }
    None
}

fn extract_aspect_ratio(open_tag: &str) -> Option<f32> {
    let needle = "aspect-ratio:";
    let pos = open_tag.find(needle)?;
    let rest = open_tag[pos + needle.len()..].trim_start();
    let num_end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let parsed = rest[..num_end].parse::<f32>().ok()?;
    if parsed.is_finite() && parsed > 0.0 {
        Some(parsed.clamp(0.25, 4.0))
    } else {
        None
    }
}

fn derive_media_urls(src: &str) -> (String, String) {
    let path_without_query = src.split(['?', '#']).next().unwrap_or(src);
    if let Some((prefix, filename)) = path_without_query.rsplit_once('/') {
        if filename.ends_with(".gif") {
            let preview = format!("{prefix}/200_s.gif");
            let download = format!("{prefix}/giphy.gif");
            return (preview, download);
        }
    }
    (src.to_owned(), src.to_owned())
}

fn unescape_html(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    raw.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn build_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(3)
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(READ_TIMEOUT))
        .build()
        .new_agent()
}

fn parse_retry_after(response: &ureq::http::Response<ureq::Body>) -> Option<u64> {
    response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|s| s.min(RETRY_AFTER_MAX_SECS))
}

fn read_bounded_body(body: ureq::Body, max_bytes: usize) -> Result<Vec<u8>, GiphyError> {
    let mut reader = body
        .into_reader()
        .take((max_bytes as u64).saturating_add(1));
    let mut buf = Vec::new();
    reader
        .read_to_end(&mut buf)
        .map_err(|err| GiphyError::Network(err.to_string()))?;
    if buf.len() > max_bytes {
        return Err(GiphyError::InvalidMedia(format!(
            "response exceeded maximum allowed size ({max_bytes} bytes)"
        )));
    }
    Ok(buf)
}

/// Fetches and parses one GIPHY search page (`page` = `0` relevant, `1` recent).
pub fn search_giphy(
    cfg: &GiphyClientConfig,
    query: &str,
    kind: GiphyKind,
    page: u8,
) -> Result<Vec<GiphyItem>, GiphyError> {
    let url = build_search_url(cfg, query, kind, page)?;
    let agent = build_http_agent();
    let response = agent
        .get(&url)
        .header("User-Agent", BROWSER_USER_AGENT)
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header("Accept-Language", "en-US,en;q=0.9")
        .call()
        .map_err(|err| GiphyError::Network(err.to_string()))?;

    let status = response.status().as_u16();
    if matches!(status, 429 | 403 | 503) {
        return Err(GiphyError::RateLimited {
            retry_after_secs: parse_retry_after(&response),
        });
    }
    if status != 200 {
        return Err(GiphyError::Network(format!("HTTP {status} from GIPHY")));
    }

    let raw = read_bounded_body(response.into_body(), MAX_SEARCH_HTML_BYTES)?;
    let html = String::from_utf8_lossy(&raw);
    if looks_like_bot_challenge(&html) {
        return Err(GiphyError::RateLimited {
            retry_after_secs: None,
        });
    }

    Ok(parse_search_html(&html, cfg.allow_http_for_test))
}

fn looks_like_bot_challenge(html: &str) -> bool {
    !html.contains("data-giphy-id=")
        && (html.contains("cf-turnstile")
            || html.contains("challenge-platform")
            || html.contains("Attention Required! | Cloudflare"))
}

fn fetch_media_bytes(
    url: &str,
    max_bytes: usize,
    allow_http_for_test: bool,
) -> Result<Vec<u8>, GiphyError> {
    validate_giphy_media_url(url, allow_http_for_test)?;
    let agent = build_http_agent();
    let response = agent
        .get(url)
        .header("User-Agent", BROWSER_USER_AGENT)
        .header(
            "Accept",
            "image/gif,image/png,image/jpeg,image/*;q=0.8,*/*;q=0.5",
        )
        .header("Referer", "https://giphy.com/")
        .call()
        .map_err(|err| GiphyError::Network(err.to_string()))?;

    let status = response.status().as_u16();
    if matches!(status, 429 | 403 | 503) {
        return Err(GiphyError::RateLimited {
            retry_after_secs: parse_retry_after(&response),
        });
    }
    if status != 200 {
        return Err(GiphyError::Network(format!("HTTP {status} fetching media")));
    }
    read_bounded_body(response.into_body(), max_bytes)
}

/// Fetches a lightweight preview thumbnail (`preview_url`, falling back to
/// `fallback_url`) and decodes its first frame to premultiplied RGBA8.
pub fn fetch_thumbnail_rgba(
    preview_url: &str,
    fallback_url: &str,
    allow_http_for_test: bool,
) -> Result<DecodedThumbnail, GiphyError> {
    let bytes = match fetch_media_bytes(preview_url, MAX_THUMBNAIL_BYTES, allow_http_for_test) {
        Ok(b) => b,
        Err(GiphyError::RateLimited { retry_after_secs }) => {
            return Err(GiphyError::RateLimited { retry_after_secs });
        }
        Err(_) if fallback_url != preview_url => {
            fetch_media_bytes(fallback_url, MAX_THUMBNAIL_BYTES, allow_http_for_test)?
        }
        Err(err) => return Err(err),
    };
    decode_thumbnail_bytes(&bytes)
}

/// Decodes GIF/PNG/JPEG thumbnail bytes into a single premultiplied RGBA8 frame.
pub fn decode_thumbnail_bytes(bytes: &[u8]) -> Result<DecodedThumbnail, GiphyError> {
    let source = if is_gif_magic(bytes) {
        AssetSource::EncodedGifBytes(Arc::from(bytes))
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        AssetSource::EncodedPngBytes(Arc::from(bytes))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        AssetSource::EncodedJpegBytes(Arc::from(bytes))
    } else {
        return Err(GiphyError::InvalidMedia(
            "unsupported thumbnail image format".into(),
        ));
    };

    let limits = GpuLimits {
        max_array_layers: 256,
        max_texture_bytes_per_plugin: 16 * 1024 * 1024,
        ..GpuLimits::default()
    };
    let decoded =
        decode_asset(&source, &limits).map_err(|err| GiphyError::InvalidMedia(err.to_string()))?;
    let frame_bytes = (decoded.width as usize)
        .saturating_mul(decoded.height as usize)
        .saturating_mul(4);
    if frame_bytes == 0 || decoded.pixels.len() < frame_bytes {
        return Err(GiphyError::InvalidMedia(
            "decoded thumbnail is empty".into(),
        ));
    }
    Ok(DecodedThumbnail {
        width: decoded.width,
        height: decoded.height,
        rgba_premultiplied: decoded.pixels[..frame_bytes].to_vec(),
    })
}

/// Returns `true` when `bytes` begins with a valid GIF header (`GIF87a` or `GIF89a`).
#[must_use]
pub fn is_gif_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a")
}

/// Persistent local directory where downloaded GIPHY GIFs are stored so saved
/// Looks keep working across restarts.
#[must_use]
pub fn default_gif_download_dir() -> PathBuf {
    directories::ProjectDirs::from(
        greencam_core::APP_DIRS_ID.0,
        greencam_core::APP_DIRS_ID.1,
        greencam_core::APP_DIRS_ID.2,
    )
    .map(|dirs| dirs.data_local_dir().join("giphy_stickers"))
    .unwrap_or_else(|| std::env::temp_dir().join("greencam-giphy-stickers"))
}

/// Downloads `item` into `dest_dir/<id>.gif` (reusing an existing valid file
/// on disk if already cached). Writes atomically via a temp file + rename.
pub fn download_gif_to_dir(
    item: &GiphyItem,
    dest_dir: &Path,
    allow_http_for_test: bool,
) -> Result<PathBuf, GiphyError> {
    if !is_valid_giphy_id(&item.id) {
        return Err(GiphyError::InvalidUrl(format!(
            "invalid GIPHY id '{}'",
            item.id
        )));
    }
    let target = dest_dir.join(format!("{}.gif", item.id));
    if let Ok(mut existing) = fs::File::open(&target) {
        let mut header = [0u8; 6];
        if existing.read_exact(&mut header).is_ok() && is_gif_magic(&header) {
            return Ok(target);
        }
    }

    let bytes = match fetch_media_bytes(
        &item.download_url,
        MAX_DOWNLOAD_GIF_BYTES,
        allow_http_for_test,
    ) {
        Ok(b) if is_gif_magic(&b) => b,
        Err(GiphyError::RateLimited { retry_after_secs }) => {
            return Err(GiphyError::RateLimited { retry_after_secs });
        }
        _ if item.fallback_download_url != item.download_url => fetch_media_bytes(
            &item.fallback_download_url,
            MAX_DOWNLOAD_GIF_BYTES,
            allow_http_for_test,
        )?,
        Ok(_) => {
            return Err(GiphyError::InvalidMedia(
                "downloaded payload is not a valid GIF".into(),
            ));
        }
        Err(err) => return Err(err),
    };

    if !is_gif_magic(&bytes) {
        return Err(GiphyError::InvalidMedia(
            "downloaded payload is not a valid GIF".into(),
        ));
    }

    fs::create_dir_all(dest_dir).map_err(|err| GiphyError::Io(err.to_string()))?;
    static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dest_dir.join(format!(
        "{}.gif.tmp.{}.{}",
        item.id,
        std::process::id(),
        seq
    ));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&tmp_path, &target)?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(GiphyError::Io(err.to_string()));
    }
    Ok(target)
}

/// Lists valid `.gif` files saved inside `dir`, sorted newest-first.
#[must_use]
pub fn list_downloaded_gifs(dir: &Path) -> Vec<DownloadedGif> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_gif_ext = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gif"));
        if !is_gif_ext {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !is_valid_giphy_id(stem) {
            continue;
        }
        let Ok(mut file) = fs::File::open(&path) else {
            continue;
        };
        let mut header = [0u8; 6];
        if file.read_exact(&mut header).is_err() || !is_gif_magic(&header) {
            continue;
        }
        let modified_unix_ms = file
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis())
            .unwrap_or(0);
        items.push(DownloadedGif {
            id: stem.to_owned(),
            path,
            modified_unix_ms,
        });
    }
    items.sort_by(|a, b| {
        b.modified_unix_ms
            .cmp(&a.modified_unix_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    items
}

/// Reads a locally downloaded GIF and decodes its first frame as a preview thumbnail.
pub fn load_local_thumbnail_rgba(path: &Path) -> Result<DecodedThumbnail, GiphyError> {
    let file = fs::File::open(path).map_err(|err| GiphyError::Io(err.to_string()))?;
    let mut buf = Vec::new();
    file.take((MAX_DOWNLOAD_GIF_BYTES as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|err| GiphyError::Io(err.to_string()))?;
    if buf.len() > MAX_DOWNLOAD_GIF_BYTES {
        return Err(GiphyError::InvalidMedia(
            "local GIF exceeds maximum allowed size".into(),
        ));
    }
    decode_thumbnail_bytes(&buf)
}

/// Deletes the specified downloaded GIF IDs strictly inside `dest_dir`.
/// Rejects invalid IDs so no path outside `dest_dir/<id>.gif` can be touched.
pub fn delete_downloaded_gifs(ids: &[String], dest_dir: &Path) -> Result<usize, GiphyError> {
    let mut deleted = 0usize;
    for id in ids {
        if !is_valid_giphy_id(id) {
            return Err(GiphyError::InvalidUrl(format!("invalid GIPHY id '{id}'")));
        }
        let target = dest_dir.join(format!("{id}.gif"));
        match fs::remove_file(&target) {
            Ok(()) => deleted += 1,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(GiphyError::Io(err.to_string())),
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    /// Minimal valid 1×1 GIF89a (35 bytes).
    const TINY_GIF: &[u8] = &[
        0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0xFF, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02,
        0x02, 0x44, 0x01, 0x00, 0x3B,
    ];

    #[test]
    fn slugify_query_normalizes_and_rejects_empty() {
        assert_eq!(
            slugify_query("  Funny Cats!!  ").as_deref(),
            Some("funny-cats")
        );
        assert_eq!(slugify_query("a   b---c_1").as_deref(), Some("a-b-c-1"));
        assert_eq!(slugify_query("   !!!  "), None);
    }

    #[test]
    fn build_search_url_covers_gifs_stickers_and_pages() {
        let cfg = GiphyClientConfig::default();
        assert_eq!(
            build_search_url(&cfg, "happy cat", GiphyKind::Gifs, 0).unwrap(),
            "https://giphy.com/search/happy-cat"
        );
        assert_eq!(
            build_search_url(&cfg, "happy cat", GiphyKind::Gifs, 1).unwrap(),
            "https://giphy.com/search/happy-cat?sort=recent"
        );
        assert_eq!(
            build_search_url(&cfg, "happy cat", GiphyKind::Stickers, 0).unwrap(),
            "https://giphy.com/search/happy-cat-stickers"
        );
        assert_eq!(
            build_search_url(&cfg, "happy cat", GiphyKind::Stickers, 1).unwrap(),
            "https://giphy.com/search/happy-cat-stickers?sort=recent"
        );
        assert_eq!(
            build_search_url(&cfg, "   ", GiphyKind::Gifs, 0),
            Err(GiphyError::EmptyQuery)
        );
    }

    #[test]
    fn host_validation_blocks_non_giphy_and_http_in_prod() {
        assert!(validate_giphy_web_url("https://giphy.com/search/cats", false).is_ok());
        assert!(validate_giphy_web_url("http://giphy.com/search/cats", false).is_err());
        assert!(validate_giphy_web_url("https://evil.example/search/cats", false).is_err());
        assert!(validate_giphy_media_url(
            "https://media4.giphy.com/media/v1.abc/CQiUG5HQ/giphy.gif",
            false
        )
        .is_ok());
        assert!(validate_giphy_media_url("https://i.giphy.com/abc.gif", false).is_ok());
        assert!(
            validate_giphy_media_url("https://media.giphy.com/media/abc/200.gif", false).is_ok()
        );
        assert!(
            validate_giphy_media_url("https://evil.giphy.com/media/abc/200.gif", false).is_err()
        );
        assert!(validate_giphy_media_url("https://evil.example/abc.gif", false).is_err());
        assert!(!is_valid_giphy_id("../etc/passwd"));
        assert!(!is_valid_giphy_id(""));
        assert!(is_valid_giphy_id("CQiUG5HQeqbnd1Oz6n"));
    }

    #[test]
    fn parse_search_html_extracts_items_dedupes_and_derives_urls() {
        let html = r#"
<div class="giphy-grid">
  <a href="https://giphy.com/gifs/cat-CQiUG5HQeqbnd1Oz6n" data-giphy-id="CQiUG5HQeqbnd1Oz6n" data-giphy-is-sticker="0" style="width:251px;aspect-ratio:1.25" class="giphy-gif"><picture><img class="giphy-gif-img" src="https://media4.giphy.com/media/v1.tok/CQiUG5HQeqbnd1Oz6n/200w.gif" alt="Cat &amp; Dog &#x27;Fun&#x27;"/></picture></a>
  <a href="https://giphy.com/gifs/dup-CQiUG5HQeqbnd1Oz6n" data-giphy-id="CQiUG5HQeqbnd1Oz6n" data-giphy-is-sticker="0" style="aspect-ratio:1"><picture><img src="https://media4.giphy.com/media/v1.tok/CQiUG5HQeqbnd1Oz6n/giphy.gif" alt="Duplicate"/></picture></a>
  <a href="https://giphy.com/stickers/s-DH1Au7j1gCGxGOkvUm" data-giphy-id="DH1Au7j1gCGxGOkvUm" data-giphy-is-sticker="1" style="aspect-ratio:0.75"><picture><img src="https://media0.giphy.com/media/v1.tok/DH1Au7j1gCGxGOkvUm/200.gif" alt="Sticker"/></picture></a>
  <a href="https://giphy.com/gifs/bad-EvilHost123" data-giphy-id="EvilHost123" data-giphy-is-sticker="0" style="aspect-ratio:1"><picture><img src="https://evil.example/a.gif" alt="Blocked"/></picture></a>
</div>"#;

        let items = parse_search_html(html, false);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "CQiUG5HQeqbnd1Oz6n");
        assert_eq!(items[0].title, "Cat & Dog 'Fun'");
        assert!(!items[0].is_sticker);
        assert!((items[0].aspect_ratio - 1.25).abs() < 0.001);
        assert_eq!(
            items[0].preview_url,
            "https://media4.giphy.com/media/v1.tok/CQiUG5HQeqbnd1Oz6n/200_s.gif"
        );
        assert_eq!(
            items[0].download_url,
            "https://media4.giphy.com/media/v1.tok/CQiUG5HQeqbnd1Oz6n/giphy.gif"
        );
        assert_eq!(items[1].id, "DH1Au7j1gCGxGOkvUm");
        assert!(items[1].is_sticker);
    }

    #[test]
    fn rate_limiter_enforces_pacing_and_exponential_backoff() {
        let mut limiter = GiphyRateLimiter::default();
        let t0 = Instant::now();
        assert!(limiter.check_allowed(t0).is_ok());
        limiter.record_request(t0);
        assert!(limiter
            .check_allowed(t0 + Duration::from_millis(500))
            .is_err());
        assert!(limiter.check_allowed(t0 + SEARCH_MIN_INTERVAL).is_ok());

        let wait1 = limiter.record_rate_limit(t0 + SEARCH_MIN_INTERVAL, None);
        assert_eq!(wait1, BACKOFF_INITIAL_SECS);
        assert!(limiter
            .check_allowed(t0 + SEARCH_MIN_INTERVAL + Duration::from_secs(5))
            .is_err());
        let wait2 = limiter.record_rate_limit(t0 + SEARCH_MIN_INTERVAL, None);
        assert_eq!(wait2, BACKOFF_INITIAL_SECS * 2);

        let wait_header = limiter.record_rate_limit(t0 + SEARCH_MIN_INTERVAL, Some(42));
        assert_eq!(wait_header, 42);
        limiter.record_success();
        assert_eq!(
            limiter.blocked_remaining_secs(t0 + SEARCH_MIN_INTERVAL),
            None
        );
    }

    #[test]
    fn search_cache_evicts_oldest_entries_beyond_capacity() {
        let mut cache = GiphySearchCache::default();
        for i in 0..=SEARCH_CACHE_CAPACITY {
            cache.insert(format!("q{i}"), GiphyKind::Gifs, 0, Vec::new());
        }
        assert!(cache.get("q0", GiphyKind::Gifs, 0).is_none());
        assert!(cache
            .get(&format!("q{SEARCH_CACHE_CAPACITY}"), GiphyKind::Gifs, 0)
            .is_some());
    }

    #[test]
    fn search_thumbnail_and_download_work_against_loopback_mock() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        let base = format!("http://127.0.0.1:{port}");
        let html = format!(
            r#"<div class="giphy-grid"><a href="https://giphy.com/gifs/t-Abc123" data-giphy-id="Abc123" data-giphy-is-sticker="0" style="aspect-ratio:1"><picture><img src="{base}/media/Abc123/200.gif" alt="Tiny"/></picture></a></div>"#
        );

        let server = thread::spawn(move || {
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/");
                if path.starts_with("/search/rate-limit") {
                    let resp = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 25\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes());
                } else if path.starts_with("/search/") {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                        html.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else if path.ends_with("/200_s.gif") || path.ends_with("/giphy.gif") {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/gif\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        TINY_GIF.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(TINY_GIF);
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });

        let cfg = GiphyClientConfig {
            web_base: base,
            allow_http_for_test: true,
        };
        let items = search_giphy(&cfg, "tiny", GiphyKind::Gifs, 0).expect("search ok");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "Abc123");

        let thumb =
            fetch_thumbnail_rgba(&items[0].preview_url, &items[0].fallback_preview_url, true)
                .expect("thumb ok");
        assert_eq!((thumb.width, thumb.height), (1, 1));
        assert_eq!(thumb.rgba_premultiplied.len(), 4);

        let tmp_dir =
            std::env::temp_dir().join(format!("greencam-giphy-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        let saved = download_gif_to_dir(&items[0], &tmp_dir, true).expect("download ok");
        assert!(saved.is_file());
        // Second call hits local disk cache (no extra HTTP request needed).
        let cached = download_gif_to_dir(&items[0], &tmp_dir, true).expect("disk cache ok");
        assert_eq!(saved, cached);
        let _ = fs::remove_dir_all(&tmp_dir);

        let rl = search_giphy(&cfg, "rate limit", GiphyKind::Gifs, 0);
        assert_eq!(
            rl,
            Err(GiphyError::RateLimited {
                retry_after_secs: Some(25)
            })
        );

        server.join().expect("server thread");
    }

    #[test]
    fn list_downloaded_gifs_filters_invalid_files_and_decodes_local_thumbnail() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "greencam-giphy-downloaded-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).expect("mkdir");

        let valid_a = tmp_dir.join("GifAlpha1.gif");
        let valid_b = tmp_dir.join("GifBeta2.gif");
        let corrupt = tmp_dir.join("Corrupt3.gif");
        let temp_file = tmp_dir.join("GifAlpha1.gif.tmp.1");
        fs::write(&valid_a, TINY_GIF).expect("write a");
        fs::write(&valid_b, TINY_GIF).expect("write b");
        fs::write(&corrupt, b"not a gif").expect("write corrupt");
        fs::write(&temp_file, TINY_GIF).expect("write tmp");

        let listed = list_downloaded_gifs(&tmp_dir);
        assert_eq!(listed.len(), 2);
        let ids: Vec<&str> = listed.iter().map(|d| d.id.as_str()).collect();
        assert!(ids.contains(&"GifAlpha1"));
        assert!(ids.contains(&"GifBeta2"));

        let thumb = load_local_thumbnail_rgba(&listed[0].path).expect("local thumb ok");
        assert_eq!((thumb.width, thumb.height), (1, 1));
        assert_eq!(thumb.rgba_premultiplied.len(), 4);

        assert!(delete_downloaded_gifs(&["../escape".to_owned()], &tmp_dir).is_err());
        let deleted =
            delete_downloaded_gifs(&["GifAlpha1".to_owned()], &tmp_dir).expect("delete alpha ok");
        assert_eq!(deleted, 1);
        let remaining = list_downloaded_gifs(&tmp_dir);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "GifBeta2");

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
