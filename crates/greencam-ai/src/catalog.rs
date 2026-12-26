//! 4-tier matting model catalog (3 permissive direct-download entries + RVM guided-import-only).
//!
//! Strictly enforces `AM-36` / `docs/design/02-inference-plane.md` §3.1–§3.2:
//! - [`DOWNLOADABLE_CATALOG`] contains **only** MIT / Apache-2.0 models.
//! - RVM (GPL-3.0) appears strictly in [`RVM_GUIDED_DESCRIPTOR`] as guided manual `.onnx` import.
//! - [`ALLOWED_HTTPS_HOSTS`] enforces port-443 HTTPS allowlisting across redirects.

use std::borrow::Cow;
use std::fmt;

use greencam_core::PipelineError;

/// Hardware tier classification for matting models.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ModelTier {
    /// Tier 1 — highest matte quality; discrete GPU required (`BEN3`).
    Quality,
    /// Tier 2 — fast permissive matting (`PP-MattingV2-STDC1`).
    BalancedFast,
    /// Tier 3 — balanced recurrent video matting; guided manual `.onnx` import (`RVM`, GPL-3.0).
    Balanced,
    /// Tier 4 — lightweight model suited for low-tier GPUs and CPU-EP (`PP-HumanSegV2-Lite`).
    LowTierCpu,
}

impl ModelTier {
    /// Human-readable tier label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Quality => "Tier 1 — Quality (dGPU)",
            Self::BalancedFast => "Tier 2 — Fast Video (Manual Import)",
            Self::Balanced => "Tier 3 — Balanced",
            Self::LowTierCpu => "Tier 4 — Low-Tier / CPU",
        }
    }
}

impl fmt::Display for ModelTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Expected RGB input normalization formula for a catalog model.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ModelNormSpec {
    /// Scale byte values to `[0.0, 1.0]` (`x / 255.0`).
    ZeroToOne,
    /// Scale byte values to `[-1.0, 1.0]` (`(x - 127.5) / 127.5`).
    MinusOneToOne,
    /// Standard ImageNet normalization (`(x / 255.0 - mean) / std`).
    ImageNet,
}

/// Expected tensor memory layout for a catalog model.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TensorLayout {
    /// Channel-first `[1, 3, H, W]`.
    Nchw,
    /// Channel-last `[1, H, W, 3]`.
    Nhwc,
}

/// Compile-time metadata entry for a direct-download permissive model.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CatalogModelEntry {
    pub id: &'static str,
    pub display_name: &'static str,
    pub tier: ModelTier,
    pub license: &'static str,
    pub url: &'static str,
    pub pinned_rev: &'static str,
    pub expected_sha256: &'static str,
    pub expected_size_bytes: u64,
    pub input_width: u32,
    pub input_height: u32,
    pub requires_dgpu: bool,
    pub requires_onnxsim: bool,
    pub is_fp16: bool,
    pub visible_in_ui: bool,
    pub layout: TensorLayout,
    pub norm: ModelNormSpec,
    pub provenance_note: &'static str,
    /// Optional transparent third-party license notice displayed in Model Manager.
    pub license_notice: Option<&'static str>,
    /// Optional upstream license URL displayed as a hyperlink in Model Manager.
    pub license_url: Option<&'static str>,
}

/// Descriptor for the guided manual `.onnx` import card for RVM (GPL-3.0).
///
/// RVM is intentionally excluded from [`DOWNLOADABLE_CATALOG`]; GreenCam never
/// bundles or downloads GPL-3.0 model weights.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RvmGuidedDescriptor {
    pub id: &'static str,
    pub display_name: &'static str,
    pub tier: ModelTier,
    pub license: &'static str,
    pub attribution: &'static str,
    pub license_notice: &'static str,
    pub releases_url: &'static str,
    pub recommended_filenames: &'static [&'static str],
}

/// Verbatim GPL-3.0 license notice from `docs/design/02-inference-plane.md` §3.2.
pub const RVM_LICENSE_NOTICE: &str = "Licensed under GPL-3.0 (free to use; redistributing the weights or derivative works requires GPL-3.0 compliance and source disclosure). GreenCam does not bundle or download these weights.";

/// Guided manual `.onnx` import descriptor for Robust Video Matting (GPL-3.0).
pub const RVM_GUIDED_DESCRIPTOR: RvmGuidedDescriptor = RvmGuidedDescriptor {
    id: "matting.rvm.v1",
    display_name: "Robust Video Matting (RVM)",
    tier: ModelTier::Balanced,
    license: "GPL-3.0",
    attribution: "PeterL1n/RobustVideoMatting",
    license_notice: RVM_LICENSE_NOTICE,
    releases_url: "https://github.com/PeterL1n/RobustVideoMatting/releases/tag/v1.0.0",
    recommended_filenames: &[
        "rvm_mobilenetv3_fp16.onnx",
        "rvm_mobilenetv3_fp32.onnx",
        "rvm_resnet50_fp16.onnx",
        "rvm_resnet50_fp32.onnx",
    ],
};

/// Registry identifier for the direct-download `BEN3` Stage-1 model.
pub const BEN3_MODEL_ID: &str = "matting.ben3.v1";

/// Upstream Meta DINOv3 license URL embedded in `PramaLLC/BEN3`.
pub const BEN3_DINOV3_LICENSE_URL: &str =
    "https://github.com/facebookresearch/dinov3/blob/main/LICENSE.md";

/// Transparent licensing and provenance notice displayed on the BEN3 Model Manager card.
pub const BEN3_LICENSE_NOTICE: &str = "BEN3 code and generator weights are released by Prama LLC under MIT, subject to third-party licensing terms: the weights embed Meta's DINOv3 ViT-B/16 encoder state (custom DINOv3 License). Commercial use is permitted, but redistribution requires DINOv3 License + LICENSE.md, reverse engineering is prohibited, and ITAR/military/nuclear/espionage/weapons/sanctioned uses are barred. Public release is Stage-1 only (Stage-2 fusion is proprietary). Downloaded directly from Hugging Face on your request; not bundled with GreenCam.";

/// Direct-download matting model catalog (zero GPL-3.0 or RVM entries permitted).
///
/// Provenance notes:
/// - `matting.ben3.v1`: commit SHA, file size, and SHA-256 sourced from HuggingFace
///   `PramaLLC/BEN3` (`ben3.onnx`, FP32 1024x1024 multi-mask, MIT + embedded Meta DINOv3).
///   Rewritten locally via `simplify-onnx-model.py --ben3-side 512` to static 512x512
///   single-mask output with precomputed RoPE (~11.7 ms/frame on R9700 MIGraphX FP16).
/// - `matting.pp_mattingv2.v1`: commit SHA, file size, and SHA-256 sourced from
///   HuggingFace `t04glovern/ppmattingv2-human-onnx` (Apache-2.0, 512x512).
/// - `matting.pp_humansegv2_lite.v1`: commit SHA, file size, and SHA-256 sourced from
///   HuggingFace `clickup/pp-humansegv2-lite-onnx` (Apache-2.0, 192x192).
pub const DOWNLOADABLE_CATALOG: &[CatalogModelEntry] = &[
    CatalogModelEntry {
        id: BEN3_MODEL_ID,
        display_name: "BEN3",
        tier: ModelTier::Quality,
        license: "MIT + DINOv3",
        url: "https://huggingface.co/PramaLLC/BEN3/resolve/65375e59851e9ce58ca5033bfa44f4ff75aa00d5/ben3.onnx",
        pinned_rev: "65375e59851e9ce58ca5033bfa44f4ff75aa00d5",
        expected_sha256: "a8aee342cb7742e95cf1a3251201608e0978701c6ddc39598ca1b6fce7ccd4f3",
        expected_size_bytes: 431_727_379,
        input_width: 512,
        input_height: 512,
        requires_dgpu: true,
        requires_onnxsim: true,
        is_fp16: false,
        visible_in_ui: true,
        layout: TensorLayout::Nchw,
        norm: ModelNormSpec::ZeroToOne,
        provenance_note: "Sourced from HuggingFace PramaLLC/BEN3 (ben3.onnx, FP32, MIT + embedded Meta DINOv3) at commit 65375e59851e9ce58ca5033bfa44f4ff75aa00d5; converted locally via simplify-onnx-model.py --ben3-side 512 to static 512x512 single-mask output (~11.7 ms/frame on R9700 MIGraphX FP16).",
        license_notice: Some(BEN3_LICENSE_NOTICE),
        license_url: Some(BEN3_DINOV3_LICENSE_URL),
    },
    CatalogModelEntry {
        id: "matting.pp_mattingv2.v1",
        display_name: "PP-MattingV2-STDC1",
        tier: ModelTier::BalancedFast,
        license: "Apache-2.0",
        url: "https://huggingface.co/t04glovern/ppmattingv2-human-onnx/resolve/4bf7a0e78b8bd81d1c3e6560a1471d91251374c1/model.onnx",
        pinned_rev: "4bf7a0e78b8bd81d1c3e6560a1471d91251374c1",
        expected_sha256: "dd92d01d9696352ad5036f7f9a4c8515cb7de552f2580e29b3556cf5b9f04cc5",
        expected_size_bytes: 35_947_281,
        input_width: 512,
        input_height: 512,
        requires_dgpu: false,
        requires_onnxsim: false,
        is_fp16: false,
        visible_in_ui: true,
        layout: TensorLayout::Nchw,
        norm: ModelNormSpec::MinusOneToOne,
        provenance_note: "Sourced from HuggingFace t04glovern/ppmattingv2-human-onnx (Apache-2.0, 512x512) at commit 4bf7a0e78b8bd81d1c3e6560a1471d91251374c1; verified on R9700 MIGraphX FP16 (~5.9 ms/frame).",
        license_notice: None,
        license_url: None,
    },
    CatalogModelEntry {
        id: "matting.pp_humansegv2_lite.v1",
        display_name: "PP-HumanSegV2-Lite",
        tier: ModelTier::LowTierCpu,
        license: "Apache-2.0",
        url: "https://huggingface.co/clickup/pp-humansegv2-lite-onnx/resolve/038128d0f16f3fc21bd775409e817b5e90786d15/model.onnx",
        pinned_rev: "038128d0f16f3fc21bd775409e817b5e90786d15",
        expected_sha256: "ce826915e2cf2513d0728f5310240804c9ad954374b8e19452cee803c08f8758",
        expected_size_bytes: 12_206_048,
        input_width: 192,
        input_height: 192,
        requires_dgpu: false,
        requires_onnxsim: false,
        is_fp16: false,
        visible_in_ui: true,
        layout: TensorLayout::Nchw,
        norm: ModelNormSpec::MinusOneToOne,
        provenance_note: "Sourced from HuggingFace clickup/pp-humansegv2-lite-onnx (Apache-2.0, 192x192) at commit 038128d0f16f3fc21bd775409e817b5e90786d15; verified on R9700 MIGraphX FP16 (~2.0 ms/frame).",
        license_notice: None,
        license_url: None,
    },
];

/// Exact HTTPS host allowlist from `docs/design/02-inference-plane.md` §3.2 and `spec.md` §6.2D.
pub const ALLOWED_HTTPS_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "huggingface.co",
    "cas-server.xethub.hf.co",
    "cas-server.xethub-eu.hf.co",
    "transfer.xethub.hf.co",
    "transfer.xethub-eu.hf.co",
    "cas-bridge.xethub.hf.co",
    "us.aws.cdn.hf.co",
    "us.gcp.cdn.hf.co",
    "cdn-lfs.hf.co",
    "cdn-lfs-us-1.hf.co",
    "cdn-lfs-eu-1.hf.co",
];

/// Parsed and validated download URL components.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedUrl {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
    pub full_url: String,
}

/// Looks up a direct-download model entry by registry ID.
pub fn lookup_downloadable(id: &str) -> Option<&'static CatalogModelEntry> {
    DOWNLOADABLE_CATALOG.iter().find(|entry| entry.id == id)
}

/// Returns `true` when `digest` is 64 lowercase ASCII hex characters and not obviously blank or placeholder.
pub fn is_valid_sha256_hex(digest: &str) -> bool {
    if digest.len() != 64 {
        return false;
    }
    if !digest
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return false;
    }
    // Reject all-zero or single-repeated-nibble hashes (e.g., "0000..." or "aaaa...").
    let first = digest.as_bytes()[0];
    if digest.bytes().all(|b| b == first) {
        return false;
    }
    // Reject common sentinel substrings.
    let banned = ["deadbeef", "cafebabe", "placeholder", "todo"];
    !banned.iter().any(|needle| digest.contains(needle))
}

/// Returns `true` when `url` does not reference a floating branch or `latest` alias.
pub fn is_pinned_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let floating = [
        "/resolve/main/",
        "/resolve/master/",
        "/resolve/head/",
        "/releases/latest/",
        "/blob/main/",
        "/blob/master/",
    ];
    !floating.iter().any(|pattern| lower.contains(pattern))
}

/// Validates that `id` is a safe single path segment for staging and installed model filenames.
pub fn validate_model_id(id: &str) -> Result<(), PipelineError> {
    if id.is_empty() || id == "." || id == ".." || id.starts_with('.') {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "invalid model id '{id}': must not be empty, relative, or dot-prefixed"
        ))));
    }
    let valid_chars = id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !valid_chars || id.contains("..") {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "invalid model id '{id}': contains disallowed path characters"
        ))));
    }
    Ok(())
}

/// Validates a download or redirect URL against HTTPS port-443 and [`ALLOWED_HTTPS_HOSTS`].
///
/// When `allow_http_for_test` is `true`, plain HTTP is additionally permitted **strictly**
/// for loopback hosts (`127.0.0.1`, `localhost`, `::1`) so offline tests can exercise
/// the downloader against a local mock server while still rejecting plain HTTP to any
/// external host and unknown HTTPS hosts.
pub fn validate_download_url(
    url: &str,
    allow_http_for_test: bool,
) -> Result<ValidatedUrl, PipelineError> {
    if url.is_empty() || url.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return Err(PipelineError::ModelLoadFailed(Cow::Borrowed(
            "download URL is empty or contains invalid characters",
        )));
    }
    if url.contains('#') {
        return Err(PipelineError::ModelLoadFailed(Cow::Borrowed(
            "download URL must not contain a fragment",
        )));
    }

    let (scheme_raw, rest) = url.split_once("://").ok_or_else(|| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "download URL is missing scheme: '{url}'"
        )))
    })?;
    let scheme = scheme_raw.to_ascii_lowercase();

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_owned()),
        None => (rest, "/".to_owned()),
    };

    if authority.is_empty() || authority.contains('@') || authority.contains('?') {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "download URL has invalid authority: '{url}'"
        ))));
    }

    let (host, port_opt) = parse_authority(authority, url)?;

    match scheme.as_str() {
        "https" => {
            let port = port_opt.unwrap_or(443);
            if port != 443 {
                return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "download URL must use HTTPS port 443, got port {port}: '{url}'"
                ))));
            }
            if !is_allowed_https_host(&host) {
                return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "download host '{host}' is not in the HTTPS allowlist"
                ))));
            }
            Ok(ValidatedUrl {
                scheme,
                host,
                port,
                path_and_query,
                full_url: url.to_owned(),
            })
        }
        "http" => {
            if !allow_http_for_test {
                return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "plain HTTP download URLs are rejected (HTTPS port 443 required): '{url}'"
                ))));
            }
            if !is_loopback_host(&host) {
                return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "plain HTTP download URLs are rejected for non-loopback host '{host}': '{url}'"
                ))));
            }
            let port = port_opt.unwrap_or(80);
            Ok(ValidatedUrl {
                scheme,
                host,
                port,
                path_and_query,
                full_url: url.to_owned(),
            })
        }
        other => Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "unsupported download URL scheme '{other}' (HTTPS required)"
        )))),
    }
}

fn parse_authority(
    authority: &str,
    full_url: &str,
) -> Result<(String, Option<u16>), PipelineError> {
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let (ipv6, remainder) = after_bracket.split_once(']').ok_or_else(|| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "malformed IPv6 host in URL: '{full_url}'"
            )))
        })?;
        if ipv6.is_empty() {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "empty IPv6 host in URL: '{full_url}'"
            ))));
        }
        let port = if remainder.is_empty() {
            None
        } else if let Some(port_str) = remainder.strip_prefix(':') {
            Some(parse_port(port_str, full_url)?)
        } else {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "malformed IPv6 authority in URL: '{full_url}'"
            ))));
        };
        Ok((ipv6.to_ascii_lowercase(), port))
    } else if let Some((host_raw, port_str)) = authority.rsplit_once(':') {
        if host_raw.is_empty() {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "empty host in URL: '{full_url}'"
            ))));
        }
        Ok((
            host_raw.to_ascii_lowercase(),
            Some(parse_port(port_str, full_url)?),
        ))
    } else {
        Ok((authority.to_ascii_lowercase(), None))
    }
}

fn parse_port(port_str: &str, full_url: &str) -> Result<u16, PipelineError> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "invalid port '{port_str}' in URL: '{full_url}'"
        ))));
    }
    port_str.parse::<u16>().map_err(|_| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "port out of range '{port_str}' in URL: '{full_url}'"
        )))
    })
}

fn is_allowed_https_host(host: &str) -> bool {
    ALLOWED_HTTPS_HOSTS.contains(&host)
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_three_entries_zero_gpl_and_transparent_dinov3_notice() {
        assert_eq!(DOWNLOADABLE_CATALOG.len(), 3);
        let ids: Vec<&str> = DOWNLOADABLE_CATALOG.iter().map(|e| e.id).collect();
        assert_eq!(
            ids,
            vec![
                "matting.ben3.v1",
                "matting.pp_mattingv2.v1",
                "matting.pp_humansegv2_lite.v1",
            ]
        );
        for entry in DOWNLOADABLE_CATALOG {
            let license_upper = entry.license.to_ascii_uppercase();
            assert!(!license_upper.contains("GPL"), "found GPL entry: {entry:?}");
            assert!(
                !entry.id.to_ascii_lowercase().contains("rvm"),
                "found RVM entry in downloadable catalog: {entry:?}"
            );
            assert!(matches!(
                entry.license,
                "MIT" | "Apache-2.0" | "MIT + DINOv3"
            ));
            if entry.license == "MIT + DINOv3" {
                assert!(
                    entry.license_notice.is_some_and(|s| s.contains("DINOv3")),
                    "missing transparent DINOv3 notice on {}",
                    entry.id
                );
                assert!(
                    entry
                        .license_url
                        .is_some_and(|u| validate_download_url(u, false).is_ok()),
                    "missing or invalid license_url on {}",
                    entry.id
                );
            }
            assert!(is_pinned_url(entry.url), "unpinned URL: {}", entry.url);
            assert!(
                is_valid_sha256_hex(entry.expected_sha256),
                "invalid sha256 on {}: {}",
                entry.id,
                entry.expected_sha256
            );
            assert!(entry.expected_size_bytes > 0);
            assert!(validate_model_id(entry.id).is_ok());
            assert!(validate_download_url(entry.url, false).is_ok());
        }
    }

    #[test]
    fn sha256_validator_rejects_zeros_and_placeholders() {
        assert!(!is_valid_sha256_hex(""));
        assert!(!is_valid_sha256_hex(&"0".repeat(64)));
        assert!(!is_valid_sha256_hex(&"a".repeat(64)));
        assert!(!is_valid_sha256_hex(
            "DEADBEF000000000000000000000000000000000000000000000000000000000"
        ));
        assert!(!is_valid_sha256_hex(
            "deadbeef1234567890abcdef1234567890abcdef1234567890abcdef12345678"
        ));
        assert!(is_valid_sha256_hex(
            "d39b897ceb16ae654c1731f3dba0cf9b368d9cae74b5a57459b455cc8bfec402"
        ));
    }

    #[test]
    fn rvm_descriptor_has_verbatim_gpl_notice_and_onnx_filenames() {
        assert_eq!(RVM_GUIDED_DESCRIPTOR.id, "matting.rvm.v1");
        assert_eq!(RVM_GUIDED_DESCRIPTOR.license, "GPL-3.0");
        assert_eq!(
            RVM_GUIDED_DESCRIPTOR.attribution,
            "PeterL1n/RobustVideoMatting"
        );
        assert_eq!(RVM_GUIDED_DESCRIPTOR.license_notice, RVM_LICENSE_NOTICE);
        assert!(!RVM_GUIDED_DESCRIPTOR
            .license_notice
            .to_ascii_lowercase()
            .contains("for individual usage"));
        assert!(RVM_GUIDED_DESCRIPTOR
            .recommended_filenames
            .iter()
            .all(|name| name.ends_with(".onnx")));
        assert!(validate_download_url(RVM_GUIDED_DESCRIPTOR.releases_url, false).is_ok());
    }

    #[test]
    fn allowlist_accepts_all_spec_hosts_and_rejects_bad_urls() {
        for host in ALLOWED_HTTPS_HOSTS {
            let url = format!("https://{host}/org/repo/model.onnx");
            assert!(
                validate_download_url(&url, false).is_ok(),
                "expected allowed host {host}"
            );
            let explicit_443 = format!("https://{host}:443/org/repo/model.onnx");
            assert!(validate_download_url(&explicit_443, false).is_ok());
        }

        // Plain HTTP rejected in production mode.
        assert!(validate_download_url("http://github.com/a/b.onnx", false).is_err());
        assert!(validate_download_url("http://127.0.0.1:8080/a.onnx", false).is_err());

        // Non-443 HTTPS rejected.
        assert!(validate_download_url("https://github.com:8443/a/b.onnx", false).is_err());

        // Suffix spoof and unknown hosts rejected.
        assert!(validate_download_url("https://github.com.evil.example/a.onnx", false).is_err());
        assert!(validate_download_url("https://evil-huggingface.co/a.onnx", false).is_err());
        assert!(validate_download_url("https://example.com/model.onnx", false).is_err());

        // Embedded credentials and fragments rejected.
        assert!(validate_download_url("https://user:pass@github.com/a.onnx", false).is_err());
        assert!(validate_download_url("https://github.com/a.onnx#frag", false).is_err());

        // Test mode allows loopback HTTP only, still rejecting non-loopback HTTP and unknown HTTPS.
        assert!(validate_download_url("http://127.0.0.1:12345/model.onnx", true).is_ok());
        assert!(validate_download_url("http://localhost:12345/model.onnx", true).is_ok());
        assert!(validate_download_url("http://[::1]:12345/model.onnx", true).is_ok());
        assert!(validate_download_url("http://example.com/model.onnx", true).is_err());
        assert!(validate_download_url("https://evil.example.com/model.onnx", true).is_err());
    }
}
