//! Named M5b exit test: `plugin_manager_install_reject_zipslip` (`spec.md` §7).
//!
//! Verifies archive safety, discovery rules, manifest/WGSL/bundled-collision rejection,
//! empty `.staging/` and untouched `<plugins_dir>` on every failure, and the
//! network-blind runtime source boundary.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use greencam_plugin::catalog::PluginManagerError;
use greencam_plugin::manager::archive::{
    extract_and_discover_archive, MAX_ARCHIVE_BYTES, MAX_ARCHIVE_ENTRIES, MAX_REPO_PLUGINS,
};
use greencam_plugin::manager::lockfile::STAGING_DIR_NAME;
use greencam_plugin::manager::{PluginManager, PluginManagerEvent};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "greencam-m5b-reject-{}-{n}-{tag}",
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

type ZipEntry<'a> = (&'a str, &'a [u8], Option<u32>);

fn build_zip_bytes(entries: &[ZipEntry<'_>]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        for (name, data, mode) in entries {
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
    cursor.into_inner()
}

fn overlay_manifest(id: &str, api_version: u32) -> String {
    format!(
        "id = \"{id}\"\nversion = \"1.0.0\"\napi_version = {api_version}\nkind = \"overlay\"\n\n[[assets]]\nname = \"dot\"\nkind = \"png\"\npath = \"assets/dot.png\"\n\n[[params]]\nname = \"asset\"\nkind = \"choice\"\nindex = 0\ndefault = 0\noptions = [\"dot\"]\n"
    )
}

fn filter_manifest(id: &str) -> String {
    format!(
        "id = \"{id}\"\nversion = \"1.0.0\"\napi_version = 1\nkind = \"filter\"\n\n[[shaders]]\nname = \"fx\"\npath = \"shaders/fx.wgsl\"\nentry = \"fs_main\"\n\n[[params]]\nname = \"strength\"\nkind = \"slider\"\nindex = 0\ndefault = 0.5\nmin = 0.0\nmax = 1.0\n"
    )
}

const BAD_LOOP_WGSL: &str = r#"
struct Tier1Params {
    strength: f32,
}
@group(0) @binding(0) var<uniform> params: Tier1Params;

@vertex
fn vs_main() -> @builtin(position) vec4f {
    return vec4f(-1.0, -1.0, 0.0, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4f {
    var x = params.strength;
    loop {
        x = x + 1.0;
    }
    return vec4f(x, x, x, 1.0);
}
"#;

fn assert_staging_empty_and_plugins_untouched(plugins_dir: &Path) {
    let staging = plugins_dir.join(STAGING_DIR_NAME);
    if staging.exists() {
        let leftover: Vec<_> = fs::read_dir(&staging)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .collect();
        assert!(
            leftover.is_empty(),
            "expected empty .staging/, found {leftover:?}"
        );
    }
    let installed: Vec<_> = fs::read_dir(plugins_dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name != STAGING_DIR_NAME)
        .collect();
    assert!(
        installed.is_empty(),
        "expected untouched plugins dir, found {installed:?}"
    );
}

struct MockArchiveServer {
    base: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for MockArchiveServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(addr) = self
            .base
            .strip_prefix("http://")
            .and_then(|s| s.parse::<std::net::SocketAddr>().ok())
        {
            let _ = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(50));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_single_archive_server(
    zip_bytes: Vec<u8>,
    extra_headers: Vec<(String, String)>,
) -> MockArchiveServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = std::sync::Arc::clone(&stop);
    let handle = thread::spawn(move || {
        let mut served_archive = false;
        while let Ok((mut stream, _)) = listener.accept() {
            if stop_bg.load(Ordering::Acquire) {
                break;
            }
            let mut req_buf = [0u8; 4096];
            let _ = stream.read(&mut req_buf);
            // Serve the archive on the first request and immediately return 404 for
            // follow-up requests (e.g. best-effort `info/refs`) so Windows never waits
            // ~2s on TCP connect retries against a closed loopback port.
            if !served_archive {
                served_archive = true;
                let mut head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n",
                    zip_bytes.len()
                );
                for (k, v) in &extra_headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("\r\n");
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&zip_bytes);
            } else {
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
            let _ = stream.flush();
        }
    });
    MockArchiveServer {
        base,
        stop,
        handle: Some(handle),
    }
}

fn install_expect_failure(zip_bytes: Vec<u8>, bundled_ids: Vec<String>, label: &str) -> String {
    let tmp = TempDir::new(label);
    let plugins_dir = tmp.0.join("plugins");
    fs::create_dir_all(&plugins_dir).unwrap();
    let server = spawn_single_archive_server(zip_bytes, Vec::new());

    let mut mgr = PluginManager::new_for_test(plugins_dir.clone(), bundled_ids, &server.base);
    let job_id = mgr
        .start_install_from_url(format!("{}/acme/bad/tree/main", server.base), None)
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut failure = None;
    while Instant::now() < deadline {
        for ev in mgr.drain_events() {
            match ev {
                PluginManagerEvent::Failed { job_id: id, error } if id == job_id => {
                    failure = Some(error);
                }
                PluginManagerEvent::Installed { .. } => {
                    panic!("case {label} unexpectedly succeeded");
                }
                _ => {}
            }
        }
        if failure.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    drop(mgr);
    drop(server);

    let err = failure.unwrap_or_else(|| panic!("case {label} did not emit Failed"));
    assert_staging_empty_and_plugins_untouched(&plugins_dir);
    err
}

#[test]
fn rejects_zipslip_modes_reserved_names_collisions_and_cleans_staging() {
    let bad_cases: &[(&str, &[ZipEntry<'_>])] = &[
        ("zipslip", &[("../evil.txt", b"x", None)]),
        ("abs-path", &[("/etc/passwd", b"x", None)]),
        ("drive-prefix", &[("C:\\win\\evil.txt", b"x", None)]),
        ("ads-colon", &[("plugin.txt:stream", b"x", None)]),
        ("nul-byte", &[("bad\0name.txt", b"x", None)]),
        ("reserved-con", &[("CON.txt", b"x", None)]),
        ("reserved-nul", &[("sub/NUL", b"x", None)]),
        ("reserved-com1", &[("COM1.png", b"x", None)]),
        ("reserved-lpt9", &[("lpt9.wgsl", b"x", None)]),
        ("symlink", &[("link", b"/etc/passwd", Some(0o120777))]),
        ("fifo", &[("pipe", b"", Some(0o010644))]),
        ("socket", &[("sock", b"", Some(0o140644))]),
        ("char-dev", &[("chr", b"", Some(0o020600))]),
        ("blk-dev", &[("blk", b"", Some(0o060600))]),
        (
            "case-collision",
            &[("Icon.png", b"1", None), ("icon.png", b"2", None)],
        ),
    ];

    for (label, entries) in bad_cases {
        let zip = build_zip_bytes(entries);
        let err = install_expect_failure(zip, Vec::new(), label);
        assert!(
            !err.is_empty(),
            "case {label} returned empty failure message"
        );
    }

    // Crafted exact-duplicate entry (bypassing ZipWriter's uniqueness check).
    let mut dup_zip = build_zip_bytes(&[("aaaa.txt", b"1", None), ("bbbb.txt", b"2", None)]);
    let needle = b"bbbb.txt";
    let mut pos = 0;
    while let Some(idx) = dup_zip[pos..]
        .windows(needle.len())
        .position(|w| w == needle)
    {
        dup_zip[pos + idx..pos + idx + needle.len()].copy_from_slice(b"aaaa.txt");
        pos += idx + needle.len();
    }
    let err = install_expect_failure(dup_zip, Vec::new(), "dup-exact");
    let lower = err.to_ascii_lowercase();
    assert!(
        lower.contains("duplicate") || lower.contains("invalid archive"),
        "expected duplicate/invalid archive rejection, got: {err}"
    );
}

#[test]
fn rejects_size_entry_and_plugin_count_caps() {
    let tmp = TempDir::new("caps");
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let bundled = HashSet::new();

    // > 32 MiB compressed archive rejected via Content-Length before downloading body.
    let plugins_dir = tmp.0.join("plugins");
    fs::create_dir_all(&plugins_dir).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let oversized = MAX_ARCHIVE_BYTES + 1;
    let server = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut req_buf = [0u8; 4096];
            let _ = stream.read(&mut req_buf);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {oversized}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
        }
    });
    let mut mgr = PluginManager::new_for_test(plugins_dir.clone(), Vec::new(), &base);
    let job_id = mgr
        .start_install_from_url(format!("{base}/acme/huge/tree/main"), None)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_limit = false;
    while Instant::now() < deadline {
        for ev in mgr.drain_events() {
            if let PluginManagerEvent::Failed { job_id: id, error } = ev {
                if id == job_id {
                    assert!(error.to_ascii_lowercase().contains("limit"), "{error}");
                    saw_limit = true;
                }
            }
        }
        if saw_limit {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    drop(mgr);
    let _ = server.join();
    assert!(saw_limit);
    assert_staging_empty_and_plugins_untouched(&plugins_dir);

    // > 64 MiB uncompressed zip bomb rejected via bounded take().
    let bomb_path = tmp.0.join("bomb.zip");
    {
        let file = File::create(&bomb_path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("zeros.bin", opts).unwrap();
        let chunk = vec![0u8; 1024 * 1024];
        for _ in 0..65 {
            zip.write_all(&chunk).unwrap();
        }
        zip.finish().unwrap();
    }
    let bomb_bytes = fs::read(&bomb_path).unwrap();
    assert!(bomb_bytes.len() < 1024 * 1024);
    let err = install_expect_failure(bomb_bytes, Vec::new(), "zip-bomb");
    assert!(err.to_ascii_lowercase().contains("64 mib"), "{err}");

    // > 512 entries rejected.
    let many_path = tmp.0.join("many.zip");
    {
        let file = File::create(&many_path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        for i in 0..=MAX_ARCHIVE_ENTRIES {
            zip.start_file(format!("f{i}.txt"), opts).unwrap();
            zip.write_all(b"x").unwrap();
        }
        zip.finish().unwrap();
    }
    let err =
        extract_and_discover_archive(&many_path, &tmp.0.join("s-many"), &bundled, None, &cancel)
            .unwrap_err();
    assert!(matches!(err, PluginManagerError::ArchiveLimit(_)));

    // > 32 plugins rejected.
    let too_many_plugins_path = tmp.0.join("33plugins.zip");
    {
        let file = File::create(&too_many_plugins_path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        for i in 0..=MAX_REPO_PLUGINS {
            let id = format!("p{i}");
            let m = overlay_manifest(&id, 1);
            zip.start_file(format!("plugins/{id}.gcplug/manifest.toml"), opts)
                .unwrap();
            zip.write_all(m.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    let err = install_expect_failure(
        fs::read(&too_many_plugins_path).unwrap(),
        Vec::new(),
        "33-plugins",
    );
    assert!(err.to_ascii_lowercase().contains("32"), "{err}");
}

#[test]
fn rejects_bad_layouts_manifests_wgsl_tier2_api_version_and_bundled_collision() {
    let m_alpha = overlay_manifest("alpha", 1);
    let m_beta = overlay_manifest("beta", 1);
    let m_api_bad = overlay_manifest("alpha", 99);
    let m_wasm = "id = \"wasm-fx\"\nversion = \"1.0.0\"\napi_version = 1\nwasm = \"plugin.wasm\"\n";
    let m_bad_wgsl = filter_manifest("bad-loop");
    let m_bundled = overlay_manifest("tint-color", 1);

    let cases: Vec<(&str, Vec<ZipEntry<'_>>, Vec<String>, &str)> = vec![
        (
            "zero-manifests",
            vec![("README.md", b"no plugin", None)],
            Vec::new(),
            "no manifest.toml",
        ),
        (
            "mixed-root-nested",
            vec![
                ("manifest.toml", m_alpha.as_bytes(), None),
                ("plugins/beta.gcplug/manifest.toml", m_beta.as_bytes(), None),
            ],
            Vec::new(),
            "mixes",
        ),
        (
            "out-of-location",
            vec![
                ("docs/sample/manifest.toml", m_alpha.as_bytes(), None),
                ("README.md", b"x", None),
            ],
            Vec::new(),
            "disallowed location",
        ),
        (
            "dup-ids",
            vec![
                ("plugins/a.gcplug/manifest.toml", m_alpha.as_bytes(), None),
                ("plugins/b.gcplug/manifest.toml", m_alpha.as_bytes(), None),
            ],
            Vec::new(),
            "duplicate plugin id",
        ),
        (
            "bad-wgsl-loop",
            vec![
                ("repo-main/manifest.toml", m_bad_wgsl.as_bytes(), None),
                ("repo-main/shaders/fx.wgsl", BAD_LOOP_WGSL.as_bytes(), None),
            ],
            Vec::new(),
            "loop",
        ),
        (
            "tier2-wasm",
            vec![
                ("repo-main/manifest.toml", m_wasm.as_bytes(), None),
                ("repo-main/plugin.wasm", b"\0asm\x01\0\0\0", None),
            ],
            Vec::new(),
            "interactive kind requires exactly 1 shader",
        ),
        (
            "api-mismatch",
            vec![
                ("repo-main/manifest.toml", m_api_bad.as_bytes(), None),
                ("repo-main/assets/dot.png", b"\x89PNG\r\n\x1a\n", None),
            ],
            Vec::new(),
            "api_version",
        ),
        (
            "bundled-collision",
            vec![
                ("repo-main/manifest.toml", m_bundled.as_bytes(), None),
                ("repo-main/assets/dot.png", b"\x89PNG\r\n\x1a\n", None),
            ],
            // Install repo is acme/bad, so the internal id "tint-color" is
            // namespaced to "acme-bad-tint-color" before the guard runs.
            vec!["acme-bad-tint-color".to_owned()],
            "collides with a bundled plugin",
        ),
    ];

    for (label, entries, bundled, expected_substr) in cases {
        let zip = build_zip_bytes(&entries);
        let err = install_expect_failure(zip, bundled, label);
        assert!(
            err.to_ascii_lowercase()
                .contains(&expected_substr.to_ascii_lowercase()),
            "case {label}: expected '{expected_substr}' in '{err}'"
        );
    }
}

#[cfg(unix)]
#[test]
fn strips_suid_sgid_bits_during_extraction() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new("suid");
    let m_alpha = overlay_manifest("alpha", 1);
    let zip_bytes = build_zip_bytes(&[
        (
            "alpha-main/manifest.toml",
            m_alpha.as_bytes(),
            Some(0o104755),
        ),
        (
            "alpha-main/assets/dot.png",
            b"\x89PNG\r\n\x1a\n",
            Some(0o106755),
        ),
    ]);
    let zip_path = tmp.0.join("suid.zip");
    fs::write(&zip_path, zip_bytes).unwrap();
    let staging = tmp.0.join("staging");
    let found = extract_and_discover_archive(
        &zip_path,
        &staging,
        &HashSet::new(),
        None,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(found.len(), 1);
    let mode = fs::metadata(found[0].package_dir.join("manifest.toml"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(
        mode & 0o6000,
        0,
        "SUID/SGID bits must be stripped: {mode:#o}"
    );
}

#[test]
fn runtime_modules_are_network_blind() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let runtime_files = [
        "host.rs",
        "manifest.rs",
        "lint.rs",
        "state.rs",
        "uniform.rs",
    ];
    let forbidden = ["ureq", "rustls", "catalog", "manager"];

    for name in runtime_files {
        let path = src_dir.join(name);
        let content = fs::read_to_string(&path).unwrap();
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            if trimmed.starts_with("use ")
                || trimmed.starts_with("extern crate ")
                || trimmed.contains("crate::catalog")
                || trimmed.contains("crate::manager")
            {
                for sym in forbidden {
                    assert!(
                        !trimmed.contains(sym),
                        "runtime module {name} must not reference '{sym}': {trimmed}"
                    );
                }
            }
        }
    }
}
