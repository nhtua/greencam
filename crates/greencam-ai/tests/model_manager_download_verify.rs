//! Named M6 exit test: 4-tier catalog, Model Manager HTTPS/redirect verification,
//! SHA-256 & size enforcement, symlink/traversal guards, cancellation, RVM `.onnx`
//! import, and session-draining uninstall.
//!
//! Runs 100% offline using a local `std::net::TcpListener` mock server.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use greencam_ai::catalog::{
    is_pinned_url, is_valid_sha256_hex, validate_download_url, CatalogModelEntry, ModelNormSpec,
    ModelTier, TensorLayout, ALLOWED_HTTPS_HOSTS, DOWNLOADABLE_CATALOG, RVM_GUIDED_DESCRIPTOR,
    RVM_LICENSE_NOTICE,
};
use greencam_ai::manager::{
    download_model_sync, import_custom_onnx, import_rvm_onnx, DownloadEvent, DownloadOutcome,
    InstalledModelsLockfile, ModelManager, MAX_MODEL_DOWNLOAD_BYTES,
};
use sha2::{Digest, Sha256};

fn temp_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "greencam_ai_mgr_{tag}_{}_{}_{id}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        Self(temp_dir(tag))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sha256_hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn leak_str(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn make_entry(
    id: &'static str,
    url: String,
    payload: &[u8],
    expected_sha: String,
) -> CatalogModelEntry {
    CatalogModelEntry {
        id,
        display_name: "Test Model",
        tier: ModelTier::LowTierCpu,
        license: "Apache-2.0",
        url: leak_str(url),
        pinned_rev: "test-rev-1",
        expected_sha256: leak_str(expected_sha),
        expected_size_bytes: payload.len() as u64,
        input_width: 256,
        input_height: 256,
        requires_dgpu: false,
        requires_onnxsim: false,
        is_fp16: false,
        visible_in_ui: true,
        layout: TensorLayout::Nchw,
        norm: ModelNormSpec::MinusOneToOne,
        provenance_note: "mock test server fixture",
        license_notice: None,
        license_url: None,
    }
}

fn read_http_request(stream: &mut TcpStream) -> String {
    let mut buf = [0u8; 2048];
    let n = stream.read(&mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

fn spawn_mock_server<F>(max_conns: usize, handler: F) -> (u16, thread::JoinHandle<()>)
where
    F: Fn(TcpStream, usize) + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local_addr").port();
    let handle = thread::spawn(move || {
        for idx in 0..max_conns {
            match listener.accept() {
                Ok((stream, _)) => handler(stream, idx),
                Err(_) => break,
            }
        }
    });
    (port, handle)
}

#[test]
fn catalog_has_zero_gpl_or_rvm_entries_and_valid_metadata() {
    assert_eq!(DOWNLOADABLE_CATALOG.len(), 3);
    for entry in DOWNLOADABLE_CATALOG {
        assert!(!entry.license.to_ascii_uppercase().contains("GPL"));
        assert!(!entry.id.to_ascii_lowercase().contains("rvm"));
        assert!(is_pinned_url(entry.url));
        assert!(is_valid_sha256_hex(entry.expected_sha256));
        assert!(entry.expected_size_bytes > 0);
        assert!(entry.expected_size_bytes <= MAX_MODEL_DOWNLOAD_BYTES);
        assert!(validate_download_url(entry.url, false).is_ok());
    }

    assert_eq!(RVM_GUIDED_DESCRIPTOR.license, "GPL-3.0");
    assert_eq!(
        RVM_GUIDED_DESCRIPTOR.attribution,
        "PeterL1n/RobustVideoMatting"
    );
    assert_eq!(RVM_GUIDED_DESCRIPTOR.license_notice, RVM_LICENSE_NOTICE);
    assert!(RVM_GUIDED_DESCRIPTOR
        .releases_url
        .starts_with("https://github.com/PeterL1n/RobustVideoMatting/releases"));
    assert!(RVM_GUIDED_DESCRIPTOR
        .recommended_filenames
        .contains(&"rvm_mobilenetv3_fp16.onnx"));
    assert_eq!(ALLOWED_HTTPS_HOSTS.len(), 14);
}

#[test]
fn redirect_302_download_atomic_install_and_lockfile_roundtrip() {
    let dir = TempDir::new("redirect_ok");
    let payload: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
    let expected_sha = sha256_hex(&payload);
    let payload_clone = payload.clone();

    let (port, server) = spawn_mock_server(2, move |mut stream, _idx| {
        let req = read_http_request(&mut stream);
        if req.starts_with("GET /start ") {
            let resp = "HTTP/1.1 302 Found\r\nLocation: /final/model.onnx\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(resp.as_bytes());
        } else {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload_clone.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&payload_clone);
        }
    });

    let entry = make_entry(
        "matting.test_redirect.v1",
        format!("http://127.0.0.1:{port}/start"),
        &payload,
        expected_sha.clone(),
    );

    let mut mgr = ModelManager::new_for_test(dir.path().to_path_buf());
    let _cancel = mgr.start_download(entry).expect("start download");
    mgr.wait_for_idle();
    server.join().expect("server thread");

    let events = mgr.drain_events();
    assert!(
        events.iter().any(|e| matches!(
            e,
            DownloadEvent::Completed { id, sha256, size_bytes, .. }
                if id == "matting.test_redirect.v1" && sha256 == &expected_sha && *size_bytes == payload.len() as u64
        )),
        "expected Completed event, got {events:?}"
    );

    let installed = dir.path().join("matting.test_redirect.v1.onnx");
    assert_eq!(fs::read(&installed).expect("read installed"), payload);
    let staging = dir
        .path()
        .join(".staging")
        .join("matting.test_redirect.v1.part");
    assert!(!staging.exists(), "staging .part file should be moved away");

    let lockfile = InstalledModelsLockfile::load(dir.path()).expect("load lockfile");
    let rec = lockfile
        .get("matting.test_redirect.v1")
        .expect("record present");
    assert_eq!(rec.sha256, expected_sha);
    assert_eq!(rec.size_bytes, payload.len() as u64);
    assert_eq!(rec.pinned_rev, "test-rev-1");
}

#[test]
fn rejects_plain_http_in_prod_and_unknown_redirect_hosts_and_excess_hops() {
    let dir = TempDir::new("reject_redirects");
    let payload = b"onnx-bytes".to_vec();
    let sha = sha256_hex(&payload);

    // 1. Plain HTTP loopback rejected when allow_http_for_test == false.
    let entry_http = make_entry(
        "matting.http_prod.v1",
        "http://127.0.0.1:9999/model.onnx".to_owned(),
        &payload,
        sha.clone(),
    );
    let cancel = AtomicBool::new(false);
    let err = download_model_sync(dir.path(), &entry_http, &cancel, false, &mut |_, _| {})
        .expect_err("plain HTTP must be rejected");
    assert!(err.to_string().contains("plain HTTP"), "got: {err}");

    // 2. 302 redirect to unknown HTTPS host rejected before connecting.
    let (port_bad_https, srv_bad_https) = spawn_mock_server(1, |mut stream, _| {
        let _ = read_http_request(&mut stream);
        let resp = "HTTP/1.1 302 Found\r\nLocation: https://evil.example.com/model.onnx\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(resp.as_bytes());
    });
    let entry_bad_https = make_entry(
        "matting.bad_redirect_https.v1",
        format!("http://127.0.0.1:{port_bad_https}/start"),
        &payload,
        sha.clone(),
    );
    let err = download_model_sync(dir.path(), &entry_bad_https, &cancel, true, &mut |_, _| {})
        .expect_err("unknown HTTPS redirect must be rejected");
    assert!(err.to_string().contains("allowlist"), "got: {err}");
    srv_bad_https.join().expect("server");

    // 3. 302 redirect to non-loopback plain HTTP host rejected.
    let (port_bad_http, srv_bad_http) = spawn_mock_server(1, |mut stream, _| {
        let _ = read_http_request(&mut stream);
        let resp = "HTTP/1.1 302 Found\r\nLocation: http://example.com/model.onnx\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(resp.as_bytes());
    });
    let entry_bad_http = make_entry(
        "matting.bad_redirect_http.v1",
        format!("http://127.0.0.1:{port_bad_http}/start"),
        &payload,
        sha.clone(),
    );
    let err = download_model_sync(dir.path(), &entry_bad_http, &cancel, true, &mut |_, _| {})
        .expect_err("plain HTTP external redirect must be rejected");
    assert!(err.to_string().contains("plain HTTP"), "got: {err}");
    srv_bad_http.join().expect("server");

    // 4. More than 5 redirects rejected.
    let (port_loop, srv_loop) = spawn_mock_server(6, |mut stream, idx| {
        let _ = read_http_request(&mut stream);
        let resp = format!(
            "HTTP/1.1 302 Found\r\nLocation: /hop{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            idx + 1
        );
        let _ = stream.write_all(resp.as_bytes());
    });
    let entry_loop = make_entry(
        "matting.redirect_loop.v1",
        format!("http://127.0.0.1:{port_loop}/hop0"),
        &payload,
        sha,
    );
    let err = download_model_sync(dir.path(), &entry_loop, &cancel, true, &mut |_, _| {})
        .expect_err("excess redirects must be rejected");
    assert!(err.to_string().contains("redirect limit"), "got: {err}");
    srv_loop.join().expect("server");
}

#[test]
fn sha256_mismatch_and_oversized_payload_reject_and_cleanup_staging() {
    let dir = TempDir::new("hash_and_size");
    let payload = b"corrupted-model-payload".to_vec();
    let wrong_sha = "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef".to_owned();
    let payload_clone = payload.clone();

    let (port, server) = spawn_mock_server(1, move |mut stream, _| {
        let _ = read_http_request(&mut stream);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload_clone.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&payload_clone);
    });

    let entry_bad_hash = make_entry(
        "matting.bad_hash.v1",
        format!("http://127.0.0.1:{port}/model.onnx"),
        &payload,
        wrong_sha,
    );
    let cancel = AtomicBool::new(false);
    let err = download_model_sync(dir.path(), &entry_bad_hash, &cancel, true, &mut |_, _| {})
        .expect_err("sha256 mismatch must fail");
    assert!(err.to_string().contains("SHA-256 mismatch"), "got: {err}");
    assert!(!dir
        .path()
        .join(".staging")
        .join("matting.bad_hash.v1.part")
        .exists());
    assert!(!dir.path().join("matting.bad_hash.v1.onnx").exists());
    server.join().expect("server");

    // Oversized expected_size_bytes above 1,200 MiB rejected upfront.
    let mut entry_huge = make_entry(
        "matting.huge.v1",
        "http://127.0.0.1:9999/huge.onnx".to_owned(),
        &payload,
        sha256_hex(&payload),
    );
    entry_huge.expected_size_bytes = MAX_MODEL_DOWNLOAD_BYTES + 1;
    let err = download_model_sync(dir.path(), &entry_huge, &cancel, true, &mut |_, _| {})
        .expect_err("oversized entry must fail");
    assert!(
        err.to_string().contains("expected_size_bytes"),
        "got: {err}"
    );

    // Oversized Content-Length header rejected before downloading body.
    let (port_big_cl, srv_big_cl) = spawn_mock_server(1, move |mut stream, _| {
        let _ = read_http_request(&mut stream);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            MAX_MODEL_DOWNLOAD_BYTES + 1024
        );
        let _ = stream.write_all(header.as_bytes());
    });
    let entry_big_cl = make_entry(
        "matting.big_cl.v1",
        format!("http://127.0.0.1:{port_big_cl}/huge.onnx"),
        &payload,
        sha256_hex(&payload),
    );
    let err = download_model_sync(dir.path(), &entry_big_cl, &cancel, true, &mut |_, _| {})
        .expect_err("oversized content-length must fail");
    assert!(err.to_string().contains("exceeds"), "got: {err}");
    srv_big_cl.join().expect("server");

    // Streaming body larger than expected_size_bytes (no Content-Length) rejected + cleaned up.
    let extra = vec![0xABu8; 256];
    let (port_overflow, srv_overflow) = spawn_mock_server(1, move |mut stream, _| {
        let _ = read_http_request(&mut stream);
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
        let _ = stream.write_all(&extra);
    });
    let entry_overflow = make_entry(
        "matting.overflow.v1",
        format!("http://127.0.0.1:{port_overflow}/overflow.onnx"),
        b"short",
        sha256_hex(b"short"),
    );
    let err = download_model_sync(dir.path(), &entry_overflow, &cancel, true, &mut |_, _| {})
        .expect_err("overflow stream must fail");
    assert!(err.to_string().contains("expected size"), "got: {err}");
    assert!(!dir
        .path()
        .join(".staging")
        .join("matting.overflow.v1.part")
        .exists());
    srv_overflow.join().expect("server");
}

#[test]
fn rejects_path_traversal_and_symlinks() {
    let dir = TempDir::new("traversal_symlink");
    let payload = b"safe-onnx-bytes".to_vec();
    let sha = sha256_hex(&payload);
    let cancel = AtomicBool::new(false);

    // 1. Model id with `..` traversal rejected.
    let entry_trav = make_entry(
        "../escape",
        "http://127.0.0.1:9999/m.onnx".to_owned(),
        &payload,
        sha.clone(),
    );
    let err = download_model_sync(dir.path(), &entry_trav, &cancel, true, &mut |_, _| {})
        .expect_err("traversal model id must fail");
    assert!(err.to_string().contains("invalid model id"), "got: {err}");

    // 2. Relative `..` in import path rejected.
    let err = import_rvm_onnx(Path::new("../some_model.onnx"))
        .expect_err("traversal import path must fail");
    assert!(err.to_string().contains("traversal"), "got: {err}");

    // 3. Symlinked staging `.part` file rejected (Unix).
    #[cfg(unix)]
    {
        let staging_dir = dir.path().join(".staging");
        fs::create_dir_all(&staging_dir).expect("create staging");
        let target = dir.path().join("victim.txt");
        fs::write(&target, b"do not touch").expect("write victim");
        let symlink_part = staging_dir.join("matting.sym.v1.part");
        std::os::unix::fs::symlink(&target, &symlink_part).expect("create symlink");

        let entry_sym = make_entry(
            "matting.sym.v1",
            "http://127.0.0.1:9999/m.onnx".to_owned(),
            &payload,
            sha.clone(),
        );
        let err = download_model_sync(dir.path(), &entry_sym, &cancel, true, &mut |_, _| {})
            .expect_err("symlinked staging file must be rejected");
        assert!(err.to_string().contains("symlink"), "got: {err}");

        // Symlinked RVM import rejected.
        let symlink_onnx = dir.path().join("linked.onnx");
        std::os::unix::fs::symlink(&target, &symlink_onnx).expect("create onnx symlink");
        let err = import_rvm_onnx(&symlink_onnx).expect_err("symlink import must fail");
        assert!(err.to_string().contains("symlink"), "got: {err}");
    }
}

#[test]
fn mid_stream_cancellation_aborts_and_removes_staging_file() {
    let dir = TempDir::new("cancel");
    let total_size = 512 * 1024usize;
    let payload = vec![0x42u8; total_size];
    let sha = sha256_hex(&payload);
    let started = Arc::new(AtomicBool::new(false));
    let started_srv = Arc::clone(&started);
    let payload_srv = payload.clone();

    let (port, server) = spawn_mock_server(1, move |mut stream, _| {
        let _ = read_http_request(&mut stream);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload_srv.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&payload_srv[..64 * 1024]);
        let _ = stream.flush();
        started_srv.store(true, Ordering::Release);
        // Pause long enough for client to cancel mid-stream.
        for _ in 0..20 {
            thread::sleep(Duration::from_millis(25));
            if stream.write_all(&[0x42u8; 4096]).is_err() {
                break;
            }
        }
    });

    let entry = make_entry(
        "matting.cancel.v1",
        format!("http://127.0.0.1:{port}/slow.onnx"),
        &payload,
        sha,
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_trigger = Arc::clone(&cancel);
    let trigger = thread::spawn(move || {
        while !started.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(20));
        cancel_trigger.store(true, Ordering::Release);
    });

    let outcome = download_model_sync(dir.path(), &entry, &cancel, true, &mut |_, _| {})
        .expect("cancel returns Ok(Cancelled)");
    assert_eq!(outcome, DownloadOutcome::Cancelled);
    assert!(!dir
        .path()
        .join(".staging")
        .join("matting.cancel.v1.part")
        .exists());
    assert!(!dir.path().join("matting.cancel.v1.onnx").exists());

    trigger.join().expect("trigger");
    server.join().expect("server");
}

#[test]
fn rvm_and_custom_onnx_import_accepts_onnx_and_rejects_pth() {
    let dir = TempDir::new("import");
    let valid_onnx = dir.path().join("rvm_mobilenetv3_fp16.onnx");
    let contents = b"fake-onnx-model-bytes-for-test";
    fs::write(&valid_onnx, contents).expect("write onnx");

    let imported = import_rvm_onnx(&valid_onnx).expect("valid onnx accepted");
    assert_eq!(imported.size_bytes, contents.len() as u64);
    assert_eq!(imported.sha256, sha256_hex(contents));
    assert_eq!(
        imported.canonical_path,
        fs::canonicalize(&valid_onnx).expect("canonical")
    );

    let custom = import_custom_onnx(&valid_onnx).expect("custom onnx accepted");
    assert_eq!(custom.sha256, imported.sha256);

    for bad_ext in ["rvm.pth", "model.pt", "weights.ckpt", "readme.txt"] {
        let bad_path = dir.path().join(bad_ext);
        fs::write(&bad_path, b"not onnx").expect("write bad file");
        let err = import_rvm_onnx(&bad_path).expect_err("non-onnx must be rejected");
        if bad_ext == "rvm.pth" {
            assert_eq!(
                err.to_string(),
                "model load failed: PyTorch .pth checkpoints are not supported — import an .onnx export instead."
            );
        }
    }
}

#[test]
fn uninstall_model_drains_session_before_deleting_file_and_updates_lockfile() {
    let dir = TempDir::new("uninstall");
    let model_id = "matting.drain.v1";
    let model_path = dir.path().join(format!("{model_id}.onnx"));
    let payload = b"installed-model-bytes";
    fs::write(&model_path, payload).expect("write model");

    let mut lockfile = InstalledModelsLockfile::default();
    lockfile.upsert(greencam_ai::manager::InstalledModelRecord {
        id: model_id.to_owned(),
        pinned_rev: "rev-1".to_owned(),
        url: "https://huggingface.co/example/model.onnx".to_owned(),
        sha256: sha256_hex(payload),
        license: "Apache-2.0".to_owned(),
        size_bytes: payload.len() as u64,
    });
    lockfile.save_atomic(dir.path()).expect("save lockfile");

    let mut mgr = ModelManager::new(dir.path().to_path_buf());
    let file_existed_during_drain = Arc::new(AtomicBool::new(false));
    let check_flag = Arc::clone(&file_existed_during_drain);
    let check_path = model_path.clone();

    mgr.uninstall_model(model_id, |drained_id| {
        assert_eq!(drained_id, model_id);
        check_flag.store(check_path.exists(), Ordering::Release);
        Ok(())
    })
    .expect("uninstall succeeds");

    assert!(
        file_existed_during_drain.load(Ordering::Acquire),
        "drain_session MUST run before file deletion"
    );
    assert!(!model_path.exists(), "model file must be deleted");
    let after = InstalledModelsLockfile::load(dir.path()).expect("reload lockfile");
    assert!(after.get(model_id).is_none());

    // If drain_session fails, the model file must NOT be deleted.
    fs::write(&model_path, payload).expect("rewrite model");
    let err = mgr
        .uninstall_model(model_id, |_| {
            Err(greencam_core::PipelineError::ModelRunFailed(
                greencam_core::EpName::Cpu,
            ))
        })
        .expect_err("uninstall must abort if drain fails");
    assert!(err.to_string().contains("model run failed"));
    assert!(
        model_path.exists(),
        "model file must remain when drain fails"
    );
}
