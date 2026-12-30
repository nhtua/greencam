//! Named M5b exit test: `plugin_manager_hot_uninstall_active_layer` (`spec.md` §7).
//!
//! 100% offline, deterministic, explicit temp `user_plugins_dir`, zero writes to
//! the OS user data directory. Covers:
//! 1. Installing a `requires = ["matting"]` filter plugin (`v1.0.0`) via
//!    `PipelineSession` + `AppController`, hot-loading without restart, adding 2
//!    active `LayerInstance`s, selecting one, rendering frames, and asserting
//!    `active_capabilities` includes `Matting` with 0 dropped frames.
//! 2. Upgrading the plugin (`v1.1.0`) with an updated WGSL shader and asserting
//!    the GPU shader pipeline is replaced (verified via 1-pixel readback) and
//!    renders cleanly with 0 errors.
//! 3. Hot-uninstalling via `UiCommand::UninstallPlugin`, asserting both active
//!    layers are stripped, `selected_layer` is cleared (`None`),
//!    `active_capabilities` drops to `0`, the 1-frame drain completes with 0
//!    errors / 0 dropped frames, the GPU shader is unregistered,
//!    `PluginRegistry::get()` is `None`, the plugin directory is deleted, and
//!    `installed.toml` is updated.
//! 4. Installing 2 overlay plugins (`overlay-a`, `overlay-b`), adding active
//!    layers for both, hot-uninstalling `overlay-a`, and verifying `overlay-b`
//!    retains its exact compositor texture slot and renders cleanly across a
//!    simulated TDR `refresh_overlays()` rebuild.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use greencam_ai::channel::capability_bit;
use greencam_core::{CapabilityId, CaptureReq, FrameFormat, HostPlatform, PipelineConfig};
use greencam_gpu::compositor::LayerFrameInput;
use greencam_io::MOCK_DEVICE_ID;
use greencam_plugin::manager::lockfile::InstalledPluginsLockfile;
use greencam_ui::app::command::UiCommand;
use greencam_ui::app::controller::AppController;
use greencam_ui::app::effect::AppEffect;
use greencam_ui::app::persistence::SettingsStore;
use greencam_ui::app::pipeline::PipelineSession;
use greencam_ui::app::port::{
    PipelinePort, PluginInstallPhase, PluginManagerAction, PluginManagerView, RenderError,
};
use greencam_ui::surface::PortHandle;

static COUNTER: AtomicU64 = AtomicU64::new(0);

const SHA_V1: &str = "0123456789abcdef0123456789abcdef01234567";
const SHA_V2: &str = "fedcba9876543210fedcba9876543210fedcba98";

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "greencam-m5b-hot-uninstall-{}-{n}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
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

fn mock_req() -> CaptureReq {
    CaptureReq {
        device_id: Some(MOCK_DEVICE_ID.to_owned()),
        width: 160,
        height: 120,
        fps: 60,
        preferred_formats: vec![FrameFormat::Rgba8Unorm],
        prefer_mjpg: false,
    }
}

fn bundled_plugins_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn png_chunk(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    out
}

fn make_1x1_png(rgba: [u8; 4]) -> Vec<u8> {
    let mut png = Vec::from([0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&1u32.to_be_bytes()); // width
    ihdr.extend_from_slice(&1u32.to_be_bytes()); // height
    ihdr.push(8); // bit depth
    ihdr.push(6); // RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    png.extend_from_slice(&png_chunk(b"IHDR", &ihdr));

    let raw = [0u8, rgba[0], rgba[1], rgba[2], rgba[3]];
    let mut zlib = Vec::with_capacity(2 + 5 + raw.len() + 4);
    zlib.extend_from_slice(&[0x78, 0x01]); // zlib header (no compression)
    zlib.push(0x01); // BFINAL=1, BTYPE=00 (stored)
    let len = raw.len() as u16;
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    png.extend_from_slice(&png_chunk(b"IDAT", &zlib));
    png.extend_from_slice(&png_chunk(b"IEND", &[]));
    png
}

fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let len = data.len() as u32;
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len() as u16;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    let count = entries.len() as u16;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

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

fn matting_filter_zip(version: &str, rgb: [f32; 3]) -> Vec<u8> {
    let manifest = format!(
        "api_version = 1\n\
         id = \"hot-matting\"\n\
         version = \"{version}\"\n\
         name = \"Hot Matting\"\n\
         publisher = \"Test\"\n\
         description = \"Matting filter plugin for M5b exit test\"\n\
         kind = \"filter\"\n\
         requires = [\"matting\"]\n\
         [[shaders]]\n\
         name = \"fx\"\n\
         path = \"shaders/filter.wgsl\"\n\
         entry = \"fs_main\"\n\
         vertex_entry = \"vs_main\"\n\
         scale = 1.0\n\
         scope = \"All\"\n\
         blend = \"Replace\"\n\
         [[params]]\n\
         name = \"amount\"\n\
         kind = \"slider\"\n\
         index = 0\n\
         default = 1.0\n\
         min = 0.0\n\
         max = 1.0\n"
    );
    let wgsl = format!(
        "struct Uniforms {{\n\
             dt_sec: f32,\n\
             time_sec: f32,\n\
             width: f32,\n\
             height: f32,\n\
             opacity: f32,\n\
             scope: u32,\n\
             matte_threshold: f32,\n\
             _pad: u32,\n\
             amount: f32,\n\
         }}\n\
         @group(0) @binding(0) var<uniform> uniforms: Uniforms;\n\
         @group(0) @binding(1) var src_tex: texture_2d<f32>;\n\
         @group(0) @binding(2) var cam_tex: texture_2d<f32>;\n\
         @group(0) @binding(3) var mask_tex: texture_2d<f32>;\n\
         @group(0) @binding(4) var linear_sampler: sampler;\n\
         struct VertexOut {{\n\
             @builtin(position) position: vec4<f32>,\n\
             @location(0) uv: vec2<f32>,\n\
         }}\n\
         const TRI: array<vec2<f32>, 3> = array<vec2<f32>, 3>(\n\
             vec2<f32>(0.0, 0.0), vec2<f32>(2.0, 0.0), vec2<f32>(0.0, 2.0));\n\
         @vertex fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {{\n\
             let xy = TRI[idx];\n\
             var out: VertexOut;\n\
             out.position = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);\n\
             out.uv = xy;\n\
             return out;\n\
         }}\n\
         @fragment fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {{\n\
             let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);\n\
             let _c = textureSample(src_tex, linear_sampler, uv);\n\
             let _m = textureSample(mask_tex, linear_sampler, uv);\n\
             return vec4<f32>({:.2} * uniforms.amount, {:.2} * uniforms.amount, {:.2} * uniforms.amount, 1.0);\n\
         }}\n",
        rgb[0], rgb[1], rgb[2]
    );
    build_stored_zip(&[
        ("hot-matting-main/manifest.toml", manifest.as_bytes()),
        ("hot-matting-main/shaders/filter.wgsl", wgsl.as_bytes()),
    ])
}

fn overlay_plugin_zip(id: &str, rgba: [u8; 4]) -> Vec<u8> {
    let manifest = format!(
        "api_version = 1\n\
         id = \"{id}\"\n\
         version = \"1.0.0\"\n\
         name = \"Overlay {id}\"\n\
         publisher = \"Test\"\n\
         description = \"Overlay plugin for M5b exit test\"\n\
         kind = \"overlay\"\n\
         requires = []\n\
         [[assets]]\n\
         name = \"dot\"\n\
         kind = \"png\"\n\
         path = \"assets/dot.png\"\n\
         [[params]]\n\
         name = \"asset\"\n\
         kind = \"choice\"\n\
         index = 0\n\
         default = 0\n\
         options = [\"dot\"]\n\
         [[params]]\n\
         name = \"position\"\n\
         kind = \"vec2\"\n\
         index = 1\n\
         default = [0.25, 0.25]\n\
         min = [0.0, 0.0]\n\
         max = [1.0, 1.0]\n\
         [[params]]\n\
         name = \"size\"\n\
         kind = \"vec2\"\n\
         index = 2\n\
         default = [0.20, 0.20]\n\
         min = [0.01, 0.01]\n\
         max = [1.0, 1.0]\n\
         [[params]]\n\
         name = \"opacity\"\n\
         kind = \"slider\"\n\
         index = 3\n\
         default = 1.0\n\
         min = 0.0\n\
         max = 1.0\n\
         [[params]]\n\
         name = \"visible\"\n\
         kind = \"toggle\"\n\
         index = 4\n\
         default = true\n"
    );
    let png = make_1x1_png(rgba);
    let manifest_entry = format!("{id}-main/manifest.toml");
    let asset_entry = format!("{id}-main/assets/dot.png");
    build_stored_zip(&[(&manifest_entry, manifest.as_bytes()), (&asset_entry, &png)])
}

struct MockZipServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockZipServer {
    fn start(
        routes: Arc<Mutex<HashMap<String, Vec<u8>>>>,
        commits: Arc<Mutex<HashMap<String, String>>>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        listener.set_nonblocking(true).expect("set nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let base_url = format!("http://{addr}");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        handle_conn(stream, &routes, &commits);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            base_url,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockZipServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_conn(
    mut stream: TcpStream,
    routes: &Mutex<HashMap<String, Vec<u8>>>,
    commits: &Mutex<HashMap<String, String>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut req_bytes = Vec::with_capacity(512);
    let mut chunk = [0u8; 1024];
    while !req_bytes.windows(4).any(|w| w == b"\r\n\r\n") && req_bytes.len() < 8192 {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => req_bytes.extend_from_slice(&chunk[..n]),
        }
    }
    if req_bytes.is_empty() {
        return;
    }
    let req = String::from_utf8_lossy(&req_bytes);
    let path = req
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/");

    if let Some(repo_key) = path
        .strip_suffix(".git/info/refs?service=git-upload-pack")
        .map(str::to_owned)
    {
        let sha = commits
            .lock()
            .expect("commits lock")
            .get(&repo_key)
            .cloned()
            .unwrap_or_else(|| SHA_V1.to_owned());
        let body = info_refs_body("refs/heads/main", &sha);
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&body);
        let _ = stream.flush();
        let _ = stream.shutdown(std::net::Shutdown::Write);
        return;
    }

    if let Some(body) = routes.lock().expect("routes lock").get(path).cloned() {
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&body);
    } else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

fn dispatch_plugin_effects(effects: Vec<AppEffect>, port: &PortHandle<PipelineSession>) {
    for effect in effects {
        match effect {
            AppEffect::StartPluginInstall {
                url,
                target_subpath,
            } => port.with(|s| {
                s.plugin_manager_action(PluginManagerAction::StartInstall {
                    url,
                    target_subpath,
                });
            }),
            AppEffect::UninstallPlugin { plugin_id } => port.with(|s| {
                s.plugin_manager_action(PluginManagerAction::Uninstall { plugin_id });
            }),
            other => panic!("unexpected effect: {other:?}"),
        }
    }
}

fn sync_manifests(controller: &mut AppController, port: &PortHandle<PipelineSession>) {
    let manifests = port.with(|s| s.manifests());
    for manifest in manifests {
        controller.register_manifest(manifest);
    }
}

fn wait_installed(
    port: &PortHandle<PipelineSession>,
    plugin_id: &str,
    version: &str,
) -> PluginManagerView {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let view = port.with(PipelinePort::poll_plugin_manager_view);
        if let PluginInstallPhase::Installed { items } = &view.install_phase {
            if items
                .iter()
                .any(|item| item.listing.id == plugin_id && item.listing.version == version)
            {
                return view;
            }
        }
        if let PluginInstallPhase::Failed { error } = &view.install_phase {
            panic!("install of {plugin_id}@{version} failed: {error}");
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {plugin_id}@{version} to install");
}

fn readback_center_pixel(
    session: &mut PipelineSession,
    cfg: &PipelineConfig,
    uniform_bytes: &[u8],
) -> [u8; 4] {
    let inputs = [LayerFrameInput {
        instance_id: cfg.layers[0].instance_id,
        active: true,
        uniform_bytes,
        overlay: None,
        filter_asset: None,
    }];
    let dev = session.engine().ctx().device().clone();
    let queue = session.engine().ctx().queue().clone();
    let (pw, ph) = cfg.output_preset.dimensions();
    let frame = session
        .engine_mut()
        .render_frame(cfg, &inputs)
        .expect("render_frame for pixel readback");
    let stride = 256u32;
    let rb = dev.create_buffer(&wgpu::BufferDescriptor {
        label: Some("m5b-hot-uninstall-rb"),
        size: u64::from(stride),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = dev.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: frame.texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: pw / 2,
                y: ph / 2,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &rb,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    let done = Arc::new(AtomicBool::new(false));
    let done_cb = Arc::clone(&done);
    rb.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        assert!(r.is_ok());
        done_cb.store(true, Ordering::Release);
    });
    while !done.load(Ordering::Acquire) {
        let _ = dev.poll(wgpu::PollType::Poll);
    }
    let mapped = rb.slice(..).get_mapped_range().expect("mapped");
    let px = [mapped[0], mapped[1], mapped[2], mapped[3]];
    drop(mapped);
    rb.unmap();
    px
}

fn filter_uniform_bytes(amount: f32) -> [u8; 48] {
    let mut bytes = [0u8; 48];
    bytes[16..20].copy_from_slice(&1.0f32.to_le_bytes()); // opacity
    bytes[32..36].copy_from_slice(&amount.to_le_bytes()); // amount
    bytes
}

#[test]
fn filter_hot_load_upgrade_and_uninstall_active_layers() {
    let user_dir = TempDir::new("filter-user-plugins");
    let store_dir = TempDir::new("filter-store");

    let routes = Arc::new(Mutex::new(HashMap::new()));
    let commits = Arc::new(Mutex::new(HashMap::new()));
    routes.lock().expect("routes").insert(
        "/acme/hot-matting/archive/refs/heads/main.zip".to_owned(),
        matting_filter_zip("1.0.0", [0.0, 0.2, 0.9]),
    );
    commits
        .lock()
        .expect("commits")
        .insert("/acme/hot-matting".to_owned(), SHA_V1.to_owned());
    let server = MockZipServer::start(Arc::clone(&routes), Arc::clone(&commits));

    let bundled = bundled_plugins_dir();
    let session = PipelineSession::new_headless_mock_with_user_plugins(
        &[bundled.as_path()],
        mock_req(),
        user_dir.path().to_path_buf(),
        Some(server.base_url.clone()),
    )
    .expect("headless session");
    let port = PortHandle::new(session);
    let mut controller = AppController::new(
        Box::new(port.clone()),
        SettingsStore::with_root(store_dir.path()),
        HostPlatform::Linux,
    );

    // 1. Install v1.0.0 (`requires = ["matting"]`) via AppController + PipelineSession.
    let effects = controller.apply(UiCommand::StartPluginInstall {
        url: "https://github.com/acme/hot-matting".to_owned(),
        target_subpath: None,
    });
    dispatch_plugin_effects(effects, &port);
    let view_v1 = wait_installed(&port, "acme-hot-matting-hot-matting", "1.0.0");
    assert!(view_v1
        .installed_listings
        .iter()
        .any(|l| l.id == "acme-hot-matting-hot-matting" && l.version == "1.0.0"));
    sync_manifests(&mut controller, &port);

    // 2. Add 2 active LayerInstances, select one, publish, render & assert matting + 0 drops.
    let id1 = controller
        .instantiate_layer("acme-hot-matting-hot-matting")
        .expect("instantiate first hot-matting layer");
    let id2 = controller
        .instantiate_layer("acme-hot-matting-hot-matting")
        .expect("instantiate second hot-matting layer");
    assert_ne!(id1, id2);
    controller.apply(UiCommand::SelectLayer(Some(id1)));
    assert_eq!(controller.selected_layer(), Some(id1));
    let published = controller
        .flush_frame_boundary()
        .expect("publish config with 2 active layers");
    assert_eq!(published.layers.len(), 2);

    let frames_before = port.with(|s| s.engine().counters().frames_rendered);
    for _ in 0..3 {
        let outcome = port.with(PipelinePort::tick_render).expect("tick_render");
        assert!(!outcome.passthrough);
        assert!(outcome.render_passes_executed >= 2);
    }
    let frames_after = port.with(|s| s.engine().counters().frames_rendered);
    assert_eq!(
        frames_after - frames_before,
        3,
        "expected 0 dropped frames during active rendering"
    );

    let matting_bit = capability_bit(CapabilityId::Matting);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut active_caps = 0u32;
    while Instant::now() < deadline {
        active_caps = port.with(|s| s.poll_ai_telemetry().active_capabilities);
        if active_caps & matting_bit != 0 {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        active_caps & matting_bit,
        matting_bit,
        "active_capabilities must include Matting while hot-matting is active"
    );

    // Verify v1.0.0 WGSL shader produces blue-dominant output.
    let single_cfg = PipelineConfig {
        layers: vec![published.layers[0].clone()],
        ..(*published).clone()
    };
    let ubytes = filter_uniform_bytes(1.0);
    let px_v1 = port.with(|s| readback_center_pixel(s, &single_cfg, &ubytes));
    assert!(
        px_v1[2] > px_v1[0],
        "v1.0.0 shader must output blue-dominant pixel, got {px_v1:?}"
    );

    // 3. Upgrade to v1.1.0 with red WGSL shader and verify pipeline replaced cleanly.
    routes.lock().expect("routes").insert(
        "/acme/hot-matting/archive/refs/heads/main.zip".to_owned(),
        matting_filter_zip("1.1.0", [0.9, 0.2, 0.0]),
    );
    commits
        .lock()
        .expect("commits")
        .insert("/acme/hot-matting".to_owned(), SHA_V2.to_owned());

    let up_effects = controller.apply(UiCommand::StartPluginInstall {
        url: "https://github.com/acme/hot-matting".to_owned(),
        target_subpath: None,
    });
    dispatch_plugin_effects(up_effects, &port);
    let _view_v2 = wait_installed(&port, "acme-hot-matting-hot-matting", "1.1.0");
    sync_manifests(&mut controller, &port);
    assert_eq!(
        controller
            .manifest("acme-hot-matting-hot-matting")
            .map(|m| m.version.as_str()),
        Some("1.1.0")
    );

    let outcome_v2 = port
        .with(PipelinePort::tick_render)
        .expect("tick_render after upgrade");
    assert!(!outcome_v2.passthrough);
    let px_v2 = port.with(|s| readback_center_pixel(s, &single_cfg, &ubytes));
    assert!(
        px_v2[0] > px_v2[2],
        "v1.1.0 upgraded shader must replace pipeline and output red-dominant pixel, got {px_v2:?}"
    );

    // 4. Hot-uninstall via UiCommand::UninstallPlugin.
    let pkg_dir = user_dir.path().join("acme-hot-matting-hot-matting.gcplug");
    assert!(pkg_dir.is_dir());

    let un_effects = controller.apply(UiCommand::UninstallPlugin {
        plugin_id: "acme-hot-matting-hot-matting".to_owned(),
    });
    assert_eq!(
        controller.selected_layer(),
        None,
        "selected_layer must clear when active layer is stripped"
    );
    let vm_after_strip = controller.build_view_model(1000);
    assert!(
        vm_after_strip.layers.is_empty(),
        "both active LayerInstances must be stripped immediately"
    );
    dispatch_plugin_effects(un_effects, &port);

    // Tick 1 drains the 1-frame boundary (plugin dir must still exist).
    let drain_before = port.with(|s| s.engine().counters().frames_rendered);
    let d1 = port.with(PipelinePort::tick_render).expect("drain tick 1");
    assert!(d1.passthrough, "0 layers remain after strip");
    assert!(
        pkg_dir.is_dir(),
        "must hold plugin directory across 1 full frame drain boundary"
    );

    // Tick 2 finalizes unregister + registry remove + disk delete + lockfile update.
    let d2 = port.with(PipelinePort::tick_render).expect("drain tick 2");
    assert!(d2.passthrough);
    let drain_after = port.with(|s| s.engine().counters().frames_rendered);
    assert_eq!(
        drain_after - drain_before,
        2,
        "expected 0 dropped frames across 1-frame drain hot-uninstall"
    );

    // Wait for AI engine to observe active_capabilities == 0.
    let cap_deadline = Instant::now() + Duration::from_secs(5);
    let mut caps_after = u32::MAX;
    while Instant::now() < cap_deadline {
        caps_after = port.with(|s| s.poll_ai_telemetry().active_capabilities);
        if caps_after == 0 {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        caps_after, 0,
        "active_capabilities must drop to 0 after uninstall strips matting layers"
    );

    // Verify GPU shader unregistered, PluginRegistry::get() is None, dir deleted, lockfile updated.
    let still_had_shader = port.with(|s| {
        s.engine_mut()
            .unregister_plugin_shader("acme-hot-matting-hot-matting")
    });
    assert!(
        !still_had_shader,
        "GPU shader must already be unregistered after hot-uninstall"
    );
    assert!(
        !port.with(|s| s
            .manifests()
            .iter()
            .any(|m| m.id == "acme-hot-matting-hot-matting")),
        "PluginRegistry must no longer contain hot-matting"
    );
    assert!(
        !pkg_dir.exists(),
        "plugin directory must be deleted after drain"
    );
    let lock = InstalledPluginsLockfile::load(user_dir.path()).expect("load installed.toml");
    assert!(
        lock.get("acme-hot-matting-hot-matting").is_none(),
        "installed.toml must remove hot-matting"
    );
    let final_view = port.with(PipelinePort::poll_plugin_manager_view);
    assert!(!final_view
        .installed_listings
        .iter()
        .any(|l| l.id == "acme-hot-matting-hot-matting"));
}

#[test]
fn overlay_uninstall_preserves_surviving_slot_across_tdr() {
    let user_dir = TempDir::new("overlay-user-plugins");
    let store_dir = TempDir::new("overlay-store");

    let routes = Arc::new(Mutex::new(HashMap::new()));
    let commits = Arc::new(Mutex::new(HashMap::new()));
    {
        let mut r = routes.lock().expect("routes");
        r.insert(
            "/acme/overlay-a/archive/refs/heads/main.zip".to_owned(),
            overlay_plugin_zip("overlay-a", [255, 0, 0, 255]),
        );
        r.insert(
            "/acme/overlay-b/archive/refs/heads/main.zip".to_owned(),
            overlay_plugin_zip("overlay-b", [0, 0, 255, 255]),
        );
    }
    {
        let mut c = commits.lock().expect("commits");
        c.insert("/acme/overlay-a".to_owned(), SHA_V1.to_owned());
        c.insert("/acme/overlay-b".to_owned(), SHA_V1.to_owned());
    }
    let server = MockZipServer::start(Arc::clone(&routes), Arc::clone(&commits));

    let bundled = bundled_plugins_dir();
    let session = PipelineSession::new_headless_mock_with_user_plugins(
        &[bundled.as_path()],
        mock_req(),
        user_dir.path().to_path_buf(),
        Some(server.base_url.clone()),
    )
    .expect("headless session");
    let port = PortHandle::new(session);
    let mut controller = AppController::new(
        Box::new(port.clone()),
        SettingsStore::with_root(store_dir.path()),
        HostPlatform::Linux,
    );

    // 1. Install overlay-a and overlay-b.
    let e_a = controller.apply(UiCommand::StartPluginInstall {
        url: "https://github.com/acme/overlay-a".to_owned(),
        target_subpath: None,
    });
    dispatch_plugin_effects(e_a, &port);
    wait_installed(&port, "acme-overlay-a-overlay-a", "1.0.0");

    let e_b = controller.apply(UiCommand::StartPluginInstall {
        url: "https://github.com/acme/overlay-b".to_owned(),
        target_subpath: None,
    });
    dispatch_plugin_effects(e_b, &port);
    wait_installed(&port, "acme-overlay-b-overlay-b", "1.0.0");
    sync_manifests(&mut controller, &port);

    // 2. Add active layers for both and wait for both textures to decode & register.
    let id_a = controller
        .instantiate_layer("acme-overlay-a-overlay-a")
        .expect("instantiate overlay-a");
    let id_b = controller
        .instantiate_layer("acme-overlay-b-overlay-b")
        .expect("instantiate overlay-b");
    controller
        .flush_frame_boundary()
        .expect("publish config with both overlays");

    let decode_deadline = Instant::now() + Duration::from_secs(5);
    let mut slots = None;
    while Instant::now() < decode_deadline {
        let _ = port.with(PipelinePort::tick_render).expect("tick_render");
        let pair = port.with(|s| (s.overlay_slot(id_a, 0), s.overlay_slot(id_b, 0)));
        if let (Some(sa), Some(sb)) = pair {
            slots = Some((sa, sb));
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let (slot_a, slot_b_before) = slots.expect("both overlays must register texture slots");
    assert_ne!(slot_a, slot_b_before);

    // 3. Hot-uninstall overlay-a and drain 1 frame boundary.
    let un_effects = controller.apply(UiCommand::UninstallPlugin {
        plugin_id: "acme-overlay-a-overlay-a".to_owned(),
    });
    dispatch_plugin_effects(un_effects, &port);
    let _ = port.with(PipelinePort::tick_render).expect("drain tick 1");
    let _ = port.with(PipelinePort::tick_render).expect("drain tick 2");

    assert!(!user_dir
        .path()
        .join("acme-overlay-a-overlay-a.gcplug")
        .exists());
    assert!(
        !port.with(|s| s
            .manifests()
            .iter()
            .any(|m| m.id == "acme-overlay-a-overlay-a")),
        "overlay-a must be removed from registry"
    );
    let lock = InstalledPluginsLockfile::load(user_dir.path()).expect("load installed.toml");
    assert!(lock.get("acme-overlay-a-overlay-a").is_none());
    assert!(lock.get("acme-overlay-b-overlay-b").is_some());
    assert_eq!(
        port.with(|s| s.overlay_slot(id_b, 0)),
        Some(slot_b_before),
        "overlay-b must retain its exact texture slot after overlay-a uninstall"
    );

    // 4. Simulate TDR rebuild and verify overlay-b keeps its exact slot and renders cleanly.
    port.with(|s| s.engine_mut().ctx().simulate_device_lost());
    let err = port
        .with(PipelinePort::tick_render)
        .expect_err("TDR must surface DeviceLost");
    assert!(matches!(err, RenderError::DeviceLost(_)), "{err:?}");
    port.with(|s| {
        s.engine_mut()
            .recover_from_device_lost()
            .expect("TDR recovery completes");
        s.renew_worker_handles();
    });

    // Wait for overlay-b's texture to re-decode on the rebuilt device.
    let tdr_deadline = Instant::now() + Duration::from_secs(5);
    let mut post_tdr_outcome = None;
    while Instant::now() < tdr_deadline {
        let outcome = port
            .with(PipelinePort::tick_render)
            .expect("post-TDR tick_render");
        if outcome.render_passes_executed >= 2 {
            post_tdr_outcome = Some(outcome);
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let outcome = post_tdr_outcome.expect("overlay-b must render cleanly after TDR rebuild");
    assert!(
        outcome.render_passes_executed >= 2,
        "expected blit + overlay-b pass after TDR rebuild"
    );
    assert_eq!(
        port.with(|s| s.overlay_slot(id_b, 0)),
        Some(slot_b_before),
        "overlay-b must retain exact slot index {slot_b_before} across simulated TDR refresh_overlays() rebuild"
    );
}
