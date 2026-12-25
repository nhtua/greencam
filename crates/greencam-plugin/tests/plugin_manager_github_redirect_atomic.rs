//! Named M5b exit test: `plugin_manager_github_redirect_atomic` (`spec.md` §7).
//!
//! Offline `std::net::TcpListener` tests covering standalone `main`/`master` fallback,
//! 302 redirects, multi-plugin checkbox selection, targeted `[Update]`, backup-swap upgrade,
//! repo-deduplicated update checks (`<= 2` concurrent), HTTP 429 queue stop, redirect allowlist
//! and hop limits, mid-stream cancel, `discard_repo_selection`, and `finalize_uninstall`.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use greencam_plugin::catalog::github_direct::validate_github_https_url;
use greencam_plugin::catalog::UpdateStatus;
use greencam_plugin::host::PluginRegistry;
use greencam_plugin::manager::archive::validate_archive_url;
use greencam_plugin::manager::lockfile::{InstalledPluginsLockfile, STAGING_DIR_NAME};
use greencam_plugin::manager::{PluginManager, PluginManagerEvent, MAX_UPDATE_CHECK_CONCURRENCY};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const SHA_A: &str = "0123456789abcdef0123456789abcdef01234567";
const SHA_B: &str = "fedcba9876543210fedcba9876543210fedcba98";

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("greencam-m5b-gh-{}-{n}-{tag}", std::process::id()));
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

fn build_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in files {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }
    cursor.into_inner()
}

fn overlay_manifest(id: &str, version: &str) -> String {
    format!(
        "id = \"{id}\"\nversion = \"{version}\"\napi_version = 1\nkind = \"overlay\"\nname = \"Plugin {id}\"\n\n[[assets]]\nname = \"dot\"\nkind = \"png\"\npath = \"assets/dot.png\"\n\n[[params]]\nname = \"asset\"\nkind = \"choice\"\nindex = 0\ndefault = 0\noptions = [\"dot\"]\n"
    )
}

fn filter_manifest(id: &str, version: &str) -> String {
    format!(
        "id = \"{id}\"\nversion = \"{version}\"\napi_version = 1\nkind = \"filter\"\n\n[[shaders]]\nname = \"fx\"\npath = \"shaders/fx.wgsl\"\nentry = \"fs_main\"\n\n[[params]]\nname = \"strength\"\nkind = \"slider\"\nindex = 0\ndefault = 0.5\nmin = 0.0\nmax = 1.0\n"
    )
}

const BAD_LOOP_WGSL: &str = r#"
struct Tier1Params {
    strength: f32,
}
@group(0) @binding(0) var<uniform> params: Tier1Params;
@vertex fn vs_main() -> @builtin(position) vec4f { return vec4f(-1.0, -1.0, 0.0, 1.0); }
@fragment fn fs_main() -> @location(0) vec4f {
    var x = params.strength;
    loop { x = x + 1.0; }
    return vec4f(x, x, x, 1.0);
}
"#;

fn pkt(payload: &[u8]) -> Vec<u8> {
    let len = payload.len() + 4;
    let mut out = format!("{len:04x}").into_bytes();
    out.extend_from_slice(payload);
    out
}

fn info_refs_body(branch_ref: &str, sha: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&pkt(b"# service=git-upload-pack\n"));
    out.extend_from_slice(b"0000");
    out.extend_from_slice(&pkt(format!("{sha} {branch_ref}\n").as_bytes()));
    out.extend_from_slice(b"0000");
    out
}

#[derive(Clone)]
enum MockResp {
    Body {
        status: u16,
        reason: &'static str,
        body: Vec<u8>,
    },
    Redirect {
        location: String,
    },
    SlowBody {
        body: Vec<u8>,
        delay: Duration,
    },
    Stall {
        stop: Arc<AtomicBool>,
    },
}

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<HashMap<String, usize>>>,
    stop: Arc<AtomicBool>,
    max_active: Arc<AtomicUsize>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockServer {
    fn start(handler: impl Fn(&str, &str) -> MockResp + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        listener.set_nonblocking(true).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(HashMap::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let handler = Arc::new(handler);

        let stop_t = stop.clone();
        let req_t = requests.clone();
        let active_t = active.clone();
        let max_t = max_active.clone();
        let base_t = base_url.clone();

        let handle = thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop_t.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let req_w = req_t.clone();
                        let active_w = active_t.clone();
                        let max_w = max_t.clone();
                        let handler_w = handler.clone();
                        let base_w = base_t.clone();
                        workers.push(thread::spawn(move || {
                            handle_conn(stream, &base_w, &req_w, &active_w, &max_w, &*handler_w);
                        }));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });

        Self {
            base_url,
            requests,
            stop,
            max_active,
            handle: Some(handle),
        }
    }

    fn count(&self, path: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .get(path)
            .copied()
            .unwrap_or(0)
    }

    fn total_matching(&self, needle: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| k.contains(needle))
            .map(|(_, v)| *v)
            .sum()
    }

    fn max_active(&self) -> usize {
        self.max_active.load(Ordering::Acquire)
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_conn(
    mut stream: TcpStream,
    base_url: &str,
    requests: &Mutex<HashMap<String, usize>>,
    active: &AtomicUsize,
    max_active: &AtomicUsize,
    handler: &(impl Fn(&str, &str) -> MockResp + ?Sized),
) {
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).unwrap_or(0);
    if n == 0 {
        return;
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let path = req
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/");
    *requests.lock().unwrap().entry(path.to_owned()).or_insert(0) += 1;

    let cur = active.fetch_add(1, Ordering::AcqRel) + 1;
    max_active.fetch_max(cur, Ordering::AcqRel);
    let resp = handler(path, base_url);

    match resp {
        MockResp::Body {
            status,
            reason,
            body,
        } => {
            let head = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
        MockResp::Redirect { location } => {
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
        }
        MockResp::SlowBody { body, delay } => {
            thread::sleep(delay);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
        MockResp::Stall { stop } => {
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 65536\r\nConnection: close\r\n\r\n",
            );
            let _ = stream.flush();
            let mut sent = 0usize;
            while !stop.load(Ordering::Acquire) && sent < 65536 {
                let chunk = b"hello";
                if stream.write_all(chunk).is_err() {
                    break;
                }
                let _ = stream.flush();
                sent += chunk.len();
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
    let _ = stream.flush();
    active.fetch_sub(1, Ordering::AcqRel);
}

fn wait_for_events<F>(
    mgr: &mut PluginManager,
    timeout: Duration,
    mut done: F,
) -> Vec<PluginManagerEvent>
where
    F: FnMut(&[PluginManagerEvent]) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut all = Vec::new();
    while Instant::now() < deadline {
        all.extend(mgr.drain_events());
        if done(&all) {
            return all;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for events; got {all:?}");
}

fn assert_staging_clean(plugins_dir: &Path) {
    let staging = plugins_dir.join(STAGING_DIR_NAME);
    if staging.exists() {
        let entries: Vec<_> = fs::read_dir(&staging)
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert!(
            entries.is_empty(),
            "expected clean .staging/, got {entries:?}"
        );
    }
}

#[test]
fn standalone_redirect_master_fallback_and_backup_swap_upgrade() {
    let tmp = TempDir::new("standalone");
    let plugins_dir = tmp.0.join("plugins");
    fs::create_dir_all(&plugins_dir).unwrap();

    let m_v1 = overlay_manifest("alpha", "1.0.0");
    let zip_v1 = Arc::new(build_zip(&[
        ("alpha-main/manifest.toml", m_v1.as_bytes()),
        ("alpha-main/assets/dot.png", b"\x89PNG\r\n\x1a\nv1"),
    ]));
    let m_v2 = overlay_manifest("alpha", "2.0.0");
    let zip_v2 = Arc::new(build_zip(&[
        ("alpha-main/manifest.toml", m_v2.as_bytes()),
        ("alpha-main/assets/dot.png", b"\x89PNG\r\n\x1a\nv2"),
    ]));
    let m_master = overlay_manifest("beta", "1.0.0");
    let zip_master = Arc::new(build_zip(&[
        ("beta-master/manifest.toml", m_master.as_bytes()),
        ("beta-master/assets/dot.png", b"\x89PNG\r\n\x1a\nm"),
    ]));
    let use_v2 = Arc::new(AtomicBool::new(false));

    let z1 = zip_v1.clone();
    let z2 = zip_v2.clone();
    let zm = zip_master.clone();
    let uv2 = use_v2.clone();

    let server = MockServer::start(move |path, base| match path {
        "/acme/alpha/archive/refs/heads/main.zip" => MockResp::Redirect {
            location: format!("{base}/cdn/alpha.zip"),
        },
        "/cdn/alpha.zip" => {
            let body = if uv2.load(Ordering::Acquire) {
                z2.as_ref().clone()
            } else {
                z1.as_ref().clone()
            };
            MockResp::Body {
                status: 200,
                reason: "OK",
                body,
            }
        }
        "/acme/alpha.git/info/refs?service=git-upload-pack" => {
            let sha = if uv2.load(Ordering::Acquire) {
                SHA_B
            } else {
                SHA_A
            };
            MockResp::Body {
                status: 200,
                reason: "OK",
                body: info_refs_body("refs/heads/main", sha),
            }
        }
        "/acme/beta/archive/refs/heads/main.zip" => MockResp::Body {
            status: 404,
            reason: "Not Found",
            body: Vec::new(),
        },
        "/acme/beta/archive/refs/heads/master.zip" => MockResp::Body {
            status: 200,
            reason: "OK",
            body: zm.as_ref().clone(),
        },
        "/acme/beta.git/info/refs?service=git-upload-pack" => MockResp::Body {
            status: 200,
            reason: "OK",
            body: info_refs_body("refs/heads/master", SHA_A),
        },
        _ => MockResp::Body {
            status: 404,
            reason: "Not Found",
            body: Vec::new(),
        },
    });

    let mut mgr = PluginManager::new_for_test(plugins_dir.clone(), Vec::new(), &server.base_url);

    // 1. Standalone main.zip + 302 redirect -> auto-complete install.
    let j1 = mgr
        .start_install_from_url(format!("{}/acme/alpha", server.base_url), None)
        .unwrap();
    let events = wait_for_events(&mut mgr, Duration::from_secs(10), |evs| {
        evs.iter()
            .any(|e| matches!(e, PluginManagerEvent::Installed { job_id, .. } if *job_id == j1))
    });
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, PluginManagerEvent::SelectRepoPlugins { .. })),
        "standalone repo must auto-complete"
    );
    let installed_ev = events
        .iter()
        .find_map(|e| match e {
            PluginManagerEvent::Installed {
                record,
                package_dir,
                previous_version,
                remaining_in_batch,
                ..
            } => Some((record, package_dir, previous_version, *remaining_in_batch)),
            _ => None,
        })
        .unwrap();
    assert_eq!(installed_ev.3, 0);
    assert_eq!(installed_ev.2, &None);
    assert_eq!(installed_ev.0.resolved_ref(), Some("refs/heads/main"));
    assert_eq!(installed_ev.0.resolved_commit(), Some(SHA_A));
    assert_eq!(installed_ev.0.subpath(), None);
    let loaded = PluginRegistry::load_package(installed_ev.1).unwrap();
    assert!(
        !loaded.manifest.trusted,
        "community install must be untrusted"
    );
    assert_staging_clean(&plugins_dir);

    // 2. 404 on main.zip -> fallback to master.zip.
    let j2 = mgr
        .start_install_from_url(format!("{}/acme/beta", server.base_url), None)
        .unwrap();
    let ev2 = wait_for_events(&mut mgr, Duration::from_secs(10), |evs| {
        evs.iter()
            .any(|e| matches!(e, PluginManagerEvent::Installed { job_id, .. } if *job_id == j2))
    });
    let rec_beta = ev2
        .iter()
        .find_map(|e| match e {
            PluginManagerEvent::Installed { record, .. } => Some(record),
            _ => None,
        })
        .unwrap();
    assert_eq!(rec_beta.id, "acme-beta-beta");
    assert_eq!(rec_beta.resolved_ref(), Some("refs/heads/master"));
    assert_staging_clean(&plugins_dir);

    // 3. Backup-swap upgrade v1 -> v2.
    use_v2.store(true, Ordering::Release);
    let j3 = mgr
        .start_install_from_url(format!("{}/acme/alpha", server.base_url), None)
        .unwrap();
    let ev3 = wait_for_events(&mut mgr, Duration::from_secs(10), |evs| {
        evs.iter()
            .any(|e| matches!(e, PluginManagerEvent::Installed { job_id, .. } if *job_id == j3))
    });
    let up = ev3
        .iter()
        .find_map(|e| match e {
            PluginManagerEvent::Installed {
                record,
                previous_version,
                ..
            } => Some((record, previous_version)),
            _ => None,
        })
        .unwrap();
    assert_eq!(up.0.version, "2.0.0");
    assert_eq!(up.0.resolved_commit(), Some(SHA_B));
    assert_eq!(up.1.as_deref(), Some("1.0.0"));
    let lock = InstalledPluginsLockfile::load(&plugins_dir).unwrap();
    assert_eq!(lock.plugins.len(), 2);
    assert_eq!(lock.get("acme-alpha-alpha").unwrap().version, "2.0.0");
    assert_staging_clean(&plugins_dir);

    // 4. finalize_uninstall removes directory and lockfile record.
    mgr.finalize_uninstall("acme-beta-beta").unwrap();
    assert!(!plugins_dir.join("acme-beta-beta.gcplug").exists());
    let lock_after = InstalledPluginsLockfile::load(&plugins_dir).unwrap();
    assert!(lock_after.get("acme-beta-beta").is_none());
}

#[test]
fn multi_plugin_selection_targeted_update_and_discard() {
    let tmp = TempDir::new("multi");
    let plugins_dir = tmp.0.join("plugins");
    fs::create_dir_all(&plugins_dir).unwrap();

    let ma = overlay_manifest("a", "1.0.0");
    let ma_v2 = overlay_manifest("a", "1.1.0");
    let mb = overlay_manifest("b", "1.0.0");
    let mbad = filter_manifest("bad", "1.0.0");

    let zip_v1 = Arc::new(build_zip(&[
        ("pack-main/plugins/a.gcplug/manifest.toml", ma.as_bytes()),
        (
            "pack-main/plugins/a.gcplug/assets/dot.png",
            b"\x89PNG\r\n\x1a\na1",
        ),
        ("pack-main/plugins/b.gcplug/manifest.toml", mb.as_bytes()),
        (
            "pack-main/plugins/b.gcplug/assets/dot.png",
            b"\x89PNG\r\n\x1a\nb1",
        ),
        (
            "pack-main/plugins/bad.gcplug/manifest.toml",
            mbad.as_bytes(),
        ),
        (
            "pack-main/plugins/bad.gcplug/shaders/fx.wgsl",
            BAD_LOOP_WGSL.as_bytes(),
        ),
    ]));
    let zip_v2 = Arc::new(build_zip(&[
        ("pack-main/plugins/a.gcplug/manifest.toml", ma_v2.as_bytes()),
        (
            "pack-main/plugins/a.gcplug/assets/dot.png",
            b"\x89PNG\r\n\x1a\na2",
        ),
        ("pack-main/plugins/b.gcplug/manifest.toml", mb.as_bytes()),
        (
            "pack-main/plugins/b.gcplug/assets/dot.png",
            b"\x89PNG\r\n\x1a\nb1",
        ),
    ]));
    let use_v2 = Arc::new(AtomicBool::new(false));
    let z1 = zip_v1.clone();
    let z2 = zip_v2.clone();
    let uv2 = use_v2.clone();

    let server = MockServer::start(move |path, _| match path {
        "/acme/pack/archive/refs/heads/main.zip" => {
            let body = if uv2.load(Ordering::Acquire) {
                z2.as_ref().clone()
            } else {
                z1.as_ref().clone()
            };
            MockResp::Body {
                status: 200,
                reason: "OK",
                body,
            }
        }
        "/acme/pack.git/info/refs?service=git-upload-pack" => {
            let sha = if uv2.load(Ordering::Acquire) {
                SHA_B
            } else {
                SHA_A
            };
            MockResp::Body {
                status: 200,
                reason: "OK",
                body: info_refs_body("refs/heads/main", sha),
            }
        }
        _ => MockResp::Body {
            status: 404,
            reason: "Not Found",
            body: Vec::new(),
        },
    });

    let mut mgr = PluginManager::new_for_test(plugins_dir.clone(), Vec::new(), &server.base_url);

    // 1. Multi-plugin repo emits SelectRepoPlugins with 2 valid + 1 invalid sibling.
    let j1 = mgr
        .start_install_from_url(format!("{}/acme/pack", server.base_url), None)
        .unwrap();
    let evs = wait_for_events(&mut mgr, Duration::from_secs(10), |e| {
        e.iter().any(
            |x| matches!(x, PluginManagerEvent::SelectRepoPlugins { job_id, .. } if *job_id == j1),
        )
    });
    let candidates = evs
        .iter()
        .find_map(|e| match e {
            PluginManagerEvent::SelectRepoPlugins { candidates, .. } => Some(candidates),
            _ => None,
        })
        .unwrap();
    assert_eq!(candidates.len(), 3);
    assert!(candidates
        .iter()
        .find(|c| c.id == "acme-pack-a")
        .unwrap()
        .result
        .is_ok());
    assert!(candidates
        .iter()
        .find(|c| c.id == "acme-pack-b")
        .unwrap()
        .result
        .is_ok());
    assert!(candidates
        .iter()
        .find(|c| c.id == "acme-pack-bad")
        .unwrap()
        .result
        .is_err());

    // Selecting invalid or empty is rejected cleanly without losing pending state.
    assert!(mgr.confirm_repo_selection(j1, Vec::new()).is_err());
    assert!(mgr
        .confirm_repo_selection(j1, vec!["acme-pack-bad".to_owned()])
        .is_err());

    // Select only `a` -> installs only `a` with subpath recorded and cleans .staging/.
    mgr.confirm_repo_selection(j1, vec!["acme-pack-a".to_owned()])
        .unwrap();
    let installed = mgr.drain_events();
    let rec_a = installed
        .iter()
        .find_map(|e| match e {
            PluginManagerEvent::Installed {
                record,
                remaining_in_batch,
                ..
            } => Some((record, *remaining_in_batch)),
            _ => None,
        })
        .unwrap();
    assert_eq!(rec_a.0.id, "acme-pack-a");
    assert_eq!(rec_a.0.subpath(), Some("plugins/a.gcplug"));
    assert_eq!(rec_a.1, 0);
    assert!(plugins_dir.join("acme-pack-a.gcplug").is_dir());
    assert!(!plugins_dir.join("acme-pack-b.gcplug").exists());
    assert_staging_clean(&plugins_dir);

    // 2. Targeted single-plugin [Update] via target_subpath auto-completes.
    use_v2.store(true, Ordering::Release);
    let j2 = mgr
        .start_install_from_url(
            format!("{}/acme/pack", server.base_url),
            Some("plugins/a.gcplug".to_owned()),
        )
        .unwrap();
    let ev2 = wait_for_events(&mut mgr, Duration::from_secs(10), |e| {
        e.iter()
            .any(|x| matches!(x, PluginManagerEvent::Installed { job_id, .. } if *job_id == j2))
    });
    assert!(!ev2
        .iter()
        .any(|e| matches!(e, PluginManagerEvent::SelectRepoPlugins { .. })));
    let up_a = ev2
        .iter()
        .find_map(|e| match e {
            PluginManagerEvent::Installed {
                record,
                previous_version,
                ..
            } => Some((record, previous_version)),
            _ => None,
        })
        .unwrap();
    assert_eq!(up_a.0.version, "1.1.0");
    assert_eq!(up_a.1.as_deref(), Some("1.0.0"));
    assert_staging_clean(&plugins_dir);

    // 3. Discard multi-plugin selection cleans .staging/ and emits Cancelled.
    let j3 = mgr
        .start_install_from_url(format!("{}/acme/pack", server.base_url), None)
        .unwrap();
    wait_for_events(&mut mgr, Duration::from_secs(10), |e| {
        e.iter().any(
            |x| matches!(x, PluginManagerEvent::SelectRepoPlugins { job_id, .. } if *job_id == j3),
        )
    });
    mgr.discard_repo_selection(j3);
    let disc = mgr.drain_events();
    assert!(disc
        .iter()
        .any(|e| matches!(e, PluginManagerEvent::Cancelled { job_id } if *job_id == j3)));
    assert_staging_clean(&plugins_dir);
    assert!(!plugins_dir.join("acme-pack-b.gcplug").exists());
}

#[test]
fn update_checks_deduplicate_by_repo_cap_concurrency_and_stop_on_429() {
    let tmp = TempDir::new("updates");
    let plugins_dir = tmp.0.join("plugins");
    fs::create_dir_all(&plugins_dir).unwrap();

    // Install 2 plugins from same repo (`acme/pack`) and 3 more from distinct repos.
    let ma = overlay_manifest("a", "1.0.0");
    let mb = overlay_manifest("b", "1.0.0");
    let mc = overlay_manifest("c", "1.0.0");
    let md = overlay_manifest("d", "1.0.0");
    let me = overlay_manifest("e", "1.0.0");

    let zip_pack = Arc::new(build_zip(&[
        ("pack-main/plugins/a.gcplug/manifest.toml", ma.as_bytes()),
        (
            "pack-main/plugins/a.gcplug/assets/dot.png",
            b"\x89PNG\r\n\x1a\n",
        ),
        ("pack-main/plugins/b.gcplug/manifest.toml", mb.as_bytes()),
        (
            "pack-main/plugins/b.gcplug/assets/dot.png",
            b"\x89PNG\r\n\x1a\n",
        ),
    ]));
    let zip_c = Arc::new(build_zip(&[
        ("c-main/manifest.toml", mc.as_bytes()),
        ("c-main/assets/dot.png", b"\x89PNG\r\n\x1a\n"),
    ]));
    let zip_d = Arc::new(build_zip(&[
        ("d-main/manifest.toml", md.as_bytes()),
        ("d-main/assets/dot.png", b"\x89PNG\r\n\x1a\n"),
    ]));
    let zip_e = Arc::new(build_zip(&[
        ("e-main/manifest.toml", me.as_bytes()),
        ("e-main/assets/dot.png", b"\x89PNG\r\n\x1a\n"),
    ]));

    let mode_429 = Arc::new(AtomicBool::new(false));
    let zp = zip_pack.clone();
    let zc = zip_c.clone();
    let zd = zip_d.clone();
    let ze = zip_e.clone();
    let m429 = mode_429.clone();

    let server = MockServer::start(move |path, _| {
        if path.contains("/info/refs") {
            if m429.load(Ordering::Acquire) {
                return MockResp::Body {
                    status: 429,
                    reason: "Too Many Requests",
                    body: Vec::new(),
                };
            }
            let sha = if path.contains("/acme/pack.git") {
                SHA_B
            } else {
                SHA_A
            };
            return MockResp::SlowBody {
                body: info_refs_body("refs/heads/main", sha),
                delay: Duration::from_millis(60),
            };
        }
        match path {
            "/acme/pack/archive/refs/heads/main.zip" => MockResp::Body {
                status: 200,
                reason: "OK",
                body: zp.as_ref().clone(),
            },
            "/acme/c/archive/refs/heads/main.zip" => MockResp::Body {
                status: 200,
                reason: "OK",
                body: zc.as_ref().clone(),
            },
            "/acme/d/archive/refs/heads/main.zip" => MockResp::Body {
                status: 200,
                reason: "OK",
                body: zd.as_ref().clone(),
            },
            "/acme/e/archive/refs/heads/main.zip" => MockResp::Body {
                status: 200,
                reason: "OK",
                body: ze.as_ref().clone(),
            },
            _ => MockResp::Body {
                status: 404,
                reason: "Not Found",
                body: Vec::new(),
            },
        }
    });

    let mut mgr = PluginManager::new_for_test(plugins_dir.clone(), Vec::new(), &server.base_url);

    // Install both `a` and `b` from `acme/pack` in one batch.
    let jp = mgr
        .start_install_from_url(format!("{}/acme/pack", server.base_url), None)
        .unwrap();
    wait_for_events(&mut mgr, Duration::from_secs(10), |e| {
        e.iter().any(
            |x| matches!(x, PluginManagerEvent::SelectRepoPlugins { job_id, .. } if *job_id == jp),
        )
    });
    mgr.confirm_repo_selection(jp, vec!["acme-pack-a".to_owned(), "acme-pack-b".to_owned()])
        .unwrap();
    let batch = mgr.drain_events();
    let rem: Vec<usize> = batch
        .iter()
        .filter_map(|e| match e {
            PluginManagerEvent::Installed {
                remaining_in_batch, ..
            } => Some(*remaining_in_batch),
            _ => None,
        })
        .collect();
    assert_eq!(rem, vec![1, 0]);

    for slug in ["c", "d", "e"] {
        let j = mgr
            .start_install_from_url(format!("{}/acme/{slug}", server.base_url), None)
            .unwrap();
        wait_for_events(&mut mgr, Duration::from_secs(10), |e| {
            e.iter()
                .any(|x| matches!(x, PluginManagerEvent::Installed { job_id, .. } if *job_id == j))
        });
    }

    let baseline_pack = server.count("/acme/pack.git/info/refs?service=git-upload-pack");
    let baseline_total = server.total_matching("/info/refs");

    // Normal update check: `acme/pack` deduplicated to 1 request; concurrency <= 2.
    let count = mgr.start_check_updates().unwrap();
    assert_eq!(count, 5);
    let evs = wait_for_events(&mut mgr, Duration::from_secs(10), |e| {
        e.iter()
            .any(|x| matches!(x, PluginManagerEvent::UpdateCheckFinished { .. }))
    });
    assert!(evs.iter().any(|e| matches!(
        e,
        PluginManagerEvent::UpdateCheckFinished {
            rate_limited: false
        }
    )));
    assert_eq!(
        server.count("/acme/pack.git/info/refs?service=git-upload-pack") - baseline_pack,
        1,
        "2 plugins from acme/pack must share 1 info/refs request"
    );
    assert_eq!(server.total_matching("/info/refs") - baseline_total, 4);
    assert!(
        server.max_active() <= MAX_UPDATE_CHECK_CONCURRENCY,
        "max concurrent requests {} exceeded {}",
        server.max_active(),
        MAX_UPDATE_CHECK_CONCURRENCY
    );
    for id in ["acme-pack-a", "acme-pack-b"] {
        assert!(evs.iter().any(|e| matches!(
            e,
            PluginManagerEvent::UpdateCheckItem {
                plugin_id,
                result: Ok(UpdateStatus::UpToDate),
            } if plugin_id == id
        )));
    }

    // HTTP 429 stops remaining queue immediately.
    let before_429 = server.total_matching("/info/refs");
    mode_429.store(true, Ordering::Release);
    mgr.start_check_updates().unwrap();
    let evs_429 = wait_for_events(&mut mgr, Duration::from_secs(10), |e| {
        e.iter()
            .any(|x| matches!(x, PluginManagerEvent::UpdateCheckFinished { .. }))
    });
    assert!(evs_429.iter().any(|e| matches!(
        e,
        PluginManagerEvent::UpdateCheckFinished { rate_limited: true }
    )));
    let issued_429 = server.total_matching("/info/refs") - before_429;
    assert!(
        issued_429 < 4,
        "expected HTTP 429 to stop queue before checking all 4 repos, issued {issued_429}"
    );
}

#[test]
fn rejects_disallowed_redirects_too_many_hops_cancels_cleanly_and_blocks_prod_bad_urls() {
    let tmp = TempDir::new("errors");
    let plugins_dir = tmp.0.join("plugins");
    fs::create_dir_all(&plugins_dir).unwrap();

    let stall_stop = Arc::new(AtomicBool::new(false));
    let stall_s = stall_stop.clone();

    let server = MockServer::start(move |path, base| match path {
        "/acme/evil/archive/refs/heads/main.zip" => MockResp::Redirect {
            location: "http://example.com/evil.zip".to_owned(),
        },
        "/acme/loop/archive/refs/heads/main.zip" => MockResp::Redirect {
            location: format!("{base}/acme/loop/archive/refs/heads/main.zip"),
        },
        "/acme/slow/archive/refs/heads/main.zip" => MockResp::Stall {
            stop: stall_s.clone(),
        },
        _ => MockResp::Body {
            status: 404,
            reason: "Not Found",
            body: Vec::new(),
        },
    });

    let mut mgr = PluginManager::new_for_test(plugins_dir.clone(), Vec::new(), &server.base_url);

    // 1. Disallowed redirect host rejected.
    let j_evil = mgr
        .start_install_from_url(format!("{}/acme/evil", server.base_url), None)
        .unwrap();
    wait_for_events(&mut mgr, Duration::from_secs(10), |e| {
        e.iter()
            .any(|x| matches!(x, PluginManagerEvent::Failed { job_id, .. } if *job_id == j_evil))
    });
    assert_staging_clean(&plugins_dir);

    // 2. > 5 redirect hops rejected.
    let j_loop = mgr
        .start_install_from_url(format!("{}/acme/loop", server.base_url), None)
        .unwrap();
    let loop_evs = wait_for_events(&mut mgr, Duration::from_secs(10), |e| {
        e.iter()
            .any(|x| matches!(x, PluginManagerEvent::Failed { job_id, .. } if *job_id == j_loop))
    });
    assert!(loop_evs.iter().any(|e| match e {
        PluginManagerEvent::Failed { job_id, error } if *job_id == j_loop => {
            error.to_ascii_lowercase().contains("redirect")
        }
        _ => false,
    }));
    assert_staging_clean(&plugins_dir);

    // 3. Mid-stream cancel cleans .staging/.
    let j_slow = mgr
        .start_install_from_url(format!("{}/acme/slow", server.base_url), None)
        .unwrap();
    wait_for_events(&mut mgr, Duration::from_secs(10), |e| {
        e.iter().any(|x| {
            matches!(
                x,
                PluginManagerEvent::Progress {
                    job_id,
                    downloaded_bytes,
                    ..
                } if *job_id == j_slow && *downloaded_bytes > 0
            )
        })
    });
    mgr.cancel_install(j_slow);
    wait_for_events(&mut mgr, Duration::from_secs(10), |e| {
        e.iter()
            .any(|x| matches!(x, PluginManagerEvent::Cancelled { job_id } if *job_id == j_slow))
    });
    stall_stop.store(true, Ordering::Release);
    assert_staging_clean(&plugins_dir);

    // 4. Production mode rejects plain HTTP, non-443, userinfo, fragment, and protocol-relative.
    for bad in [
        "http://github.com/acme/repo/archive/refs/heads/main.zip",
        "https://github.com:8443/acme/repo/archive/refs/heads/main.zip",
        "https://user:pass@github.com/acme/repo/archive/refs/heads/main.zip",
        "https://github.com/acme/repo/archive/refs/heads/main.zip#frag",
        "https://evil.example/acme/repo/archive/refs/heads/main.zip",
    ] {
        assert!(validate_github_https_url(bad, false).is_err(), "{bad}");
        assert!(
            validate_archive_url(bad, greencam_plugin::catalog::AllowedHost::GitHub, false)
                .is_err(),
            "{bad}"
        );
    }
    assert!(validate_archive_url(
        "http://localhost:8080/a.zip",
        greencam_plugin::catalog::AllowedHost::GitHub,
        true
    )
    .is_err());
}
