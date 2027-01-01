//! Local same-origin `tokio-rustls` HTTPS server serving the embedded mobile
//! companion webapp, PIN pairing, bearer auth, WHIP signaling, and Remote Control stub.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use greencam_core::{
    CaptureReq, FrameFormat, FrameLayout, HostError, OutputOrientation, OutputPreset,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_rustls::TlsAcceptor;

use crate::capture::{
    initial_layout, CompanionCapture, FrameMailbox, ServerShutdown, MAX_I420_FRAME_BYTES,
};
use crate::decode::Vp8FrameDecoder;
use crate::webrtc::WebRtcSession;
use crate::{
    cert, net, remote, CompanionConfig, CompanionSessionHandle, CompanionSessionState,
    OpenedCompanion,
};

const INDEX_HTML: &str = include_str!("../assets/index.html");

/// Maximum accepted HTTP request header section size (16 KiB).
const MAX_HEADER_BYTES: usize = 16 * 1024;
/// Maximum accepted HTTP request body size (64 KiB).
const MAX_BODY_BYTES: usize = 64 * 1024;
/// Maximum HTTP headers parsed per request.
const MAX_HEADERS: usize = 64;
/// Maximum consecutive failed PIN attempts per client IP before returning `429`.
const MAX_PIN_FAILURES: u32 = 10;
/// Preferred port probe span (`preferred_port..=preferred_port + 10`).
const PORT_PROBE_SPAN: u16 = 10;
/// Per-connection HTTP read/write timeout to prevent stalled-socket leaks.
const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// Grace period for shutting down the background Tokio runtime on `Drop`.
const RUNTIME_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(200);
/// Bounded queue depth between the WebRTC UDP thread and the VP8 decode worker.
/// Keeps `recv_from` and `transport-cc` arrival timestamps decoupled from
/// software VP8 decode without letting multi-frame latency accumulate on stalls.
const DECODE_QUEUE_CAP: usize = 6;

/// Returns `true` when the raw VP8 frame tag marks a keyframe (RFC 6386 §9.1).
#[inline]
fn is_vp8_keyframe(packet: &[u8]) -> bool {
    !packet.is_empty() && (packet[0] & 0x01) == 0
}

struct DecodeQueueState {
    ready: VecDeque<(Vec<u8>, u64)>,
    free: Vec<Vec<u8>>,
    allocated: usize,
    awaiting_keyframe: bool,
    closed: bool,
}

impl DecodeQueueState {
    fn new() -> Self {
        Self {
            ready: VecDeque::with_capacity(DECODE_QUEUE_CAP),
            free: Vec::with_capacity(DECODE_QUEUE_CAP),
            allocated: 0,
            awaiting_keyframe: false,
            closed: false,
        }
    }

    fn enqueue(&mut self, vp8_packet: &[u8], pts_ns: u64, need_pli: &AtomicBool) -> bool {
        if self.closed || vp8_packet.is_empty() {
            return false;
        }
        let is_key = is_vp8_keyframe(vp8_packet);
        if self.awaiting_keyframe {
            if !is_key {
                return false;
            }
            self.awaiting_keyframe = false;
        }
        if self.ready.len() >= DECODE_QUEUE_CAP
            || (self.free.is_empty() && self.allocated >= DECODE_QUEUE_CAP)
        {
            while let Some((old, _)) = self.ready.pop_front() {
                if self.free.len() < DECODE_QUEUE_CAP {
                    self.free.push(old);
                }
            }
            need_pli.store(true, Ordering::Release);
            if !is_key {
                self.awaiting_keyframe = true;
                return false;
            }
        }
        let mut buf = if let Some(b) = self.free.pop() {
            b
        } else if self.allocated < DECODE_QUEUE_CAP {
            self.allocated += 1;
            Vec::with_capacity(vp8_packet.len())
        } else {
            return false;
        };
        buf.clear();
        buf.extend_from_slice(vp8_packet);
        self.ready.push_back((buf, pts_ns));
        true
    }

    fn recycle(&mut self, mut buf: Vec<u8>) {
        if !self.closed && self.free.len() < DECODE_QUEUE_CAP {
            buf.clear();
            self.free.push(buf);
        }
    }
}

struct DecodeQueue {
    state: Mutex<DecodeQueueState>,
    cvar: Condvar,
}

impl DecodeQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(DecodeQueueState::new()),
            cvar: Condvar::new(),
        }
    }
}

struct DecodeWorker {
    queue: Arc<DecodeQueue>,
    need_pli: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl DecodeWorker {
    fn spawn(
        cancel: Arc<AtomicBool>,
        need_pli: Arc<AtomicBool>,
        shared: Arc<SharedSession>,
        mailbox: Arc<Mutex<FrameMailbox>>,
        session_gen: u64,
        orientation: OutputOrientation,
        requested_resolution: u32,
    ) -> Result<Self, String> {
        let queue = Arc::new(DecodeQueue::new());
        let worker_queue = Arc::clone(&queue);
        let worker_pli = Arc::clone(&need_pli);
        let thread = thread::Builder::new()
            .name("greencam-vp8-decode".to_owned())
            .spawn(move || {
                let mut decoder = Vp8FrameDecoder::new();
                let mut decode_buf = Vec::with_capacity(MAX_I420_FRAME_BYTES);
                let mut last_dims: Option<(u32, u32)> = None;

                loop {
                    let (pkt, pts_ns) = {
                        let guard = worker_queue.state.lock().unwrap_or_else(|e| e.into_inner());
                        let mut guard = worker_queue
                            .cvar
                            .wait_while(guard, |q| {
                                q.ready.is_empty() && !q.closed && !cancel.load(Ordering::Acquire)
                            })
                            .unwrap_or_else(|e| e.into_inner());
                        if guard.closed || cancel.load(Ordering::Acquire) {
                            break;
                        }
                        let Some(item) = guard.ready.pop_front() else {
                            continue;
                        };
                        item
                    };

                    if let Ok((w, h)) = decoder.decode_into(&pkt, &mut decode_buf) {
                        if last_dims.replace((w, h)) != Some((w, h)) {
                            worker_pli.store(true, Ordering::Release);
                        }
                        let expected = FrameLayout {
                            width: w,
                            height: h,
                            stride_bytes: w,
                            format: FrameFormat::PlanarYuv420,
                        }
                        .byte_len();
                        if decode_buf.len() >= expected {
                            if let Ok(mut mb) = mailbox.lock() {
                                mb.publish(&mut decode_buf, w, h, pts_ns);
                            }
                            shared.update_streaming_state_if_current(
                                session_gen,
                                w,
                                h,
                                orientation,
                                requested_resolution,
                            );
                        }
                    } else {
                        worker_pli.store(true, Ordering::Release);
                    }

                    let mut guard = worker_queue.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.recycle(pkt);
                }
            })
            .map_err(|e| format!("failed to spawn VP8 decode thread: {e}"))?;

        Ok(Self {
            queue,
            need_pli,
            thread: Some(thread),
        })
    }

    fn enqueue(&self, vp8_packet: &[u8], pts_ns: u64) {
        let pushed = {
            let mut guard = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.enqueue(vp8_packet, pts_ns, &self.need_pli)
        };
        if pushed {
            self.queue.cvar.notify_one();
        }
    }
}

impl Drop for DecodeWorker {
    fn drop(&mut self) {
        {
            let mut guard = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
        }
        self.queue.cvar.notify_all();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Internal mutable state shared between HTTP connection tasks and
/// [`CompanionSessionHandle`].
pub(crate) struct SharedInner {
    state: CompanionSessionState,
    port: u16,
    selected_ip: Ipv4Addr,
    available_ips: Vec<Ipv4Addr>,
    pin: String,
    bearer_token: Option<String>,
    rate_limits: HashMap<IpAddr, u32>,
    active_webrtc: Option<WebRtcSession>,
    active_cancel: Option<Arc<AtomicBool>>,
    session_gen: u64,
}

/// Thread-safe handle shared by the HTTPS server, WebRTC callbacks, and desktop UI.
pub(crate) struct SharedSession {
    inner: Mutex<SharedInner>,
    mailbox: Arc<Mutex<FrameMailbox>>,
    logo_png: &'static [u8],
}

impl SharedSession {
    fn new(
        port: u16,
        selected_ip: Ipv4Addr,
        available_ips: Vec<Ipv4Addr>,
        pin: String,
        mailbox: Arc<Mutex<FrameMailbox>>,
        logo_png: &'static [u8],
    ) -> Self {
        let available_strings: Vec<String> =
            available_ips.iter().map(ToString::to_string).collect();
        let selected_string = selected_ip.to_string();
        let url = pairing_url(selected_ip, port, &pin);
        Self {
            inner: Mutex::new(SharedInner {
                state: CompanionSessionState::AwaitingPairing {
                    url,
                    pin: pin.clone(),
                    selected_ip: selected_string,
                    available_ips: available_strings,
                },
                port,
                selected_ip,
                available_ips,
                pin,
                bearer_token: None,
                rate_limits: HashMap::new(),
                active_webrtc: None,
                active_cancel: None,
                session_gen: 0,
            }),
            mailbox,
            logo_png,
        }
    }

    pub(crate) fn state(&self) -> CompanionSessionState {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
            .clone()
    }

    pub(crate) fn select_ip(&self, ip: Ipv4Addr) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.available_ips.contains(&ip) {
            guard.available_ips.push(ip);
        }
        guard.selected_ip = ip;
        if let CompanionSessionState::AwaitingPairing { .. } = guard.state {
            let url = pairing_url(guard.selected_ip, guard.port, &guard.pin);
            guard.state = CompanionSessionState::AwaitingPairing {
                url,
                pin: guard.pin.clone(),
                selected_ip: guard.selected_ip.to_string(),
                available_ips: guard
                    .available_ips
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            };
        }
    }

    pub(crate) fn regenerate_pin(&self) {
        let Ok(new_pin) = generate_pin() else {
            return;
        };
        let (old_session, old_cancel) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.pin = new_pin;
            guard.bearer_token = None;
            guard.rate_limits.clear();
            guard.session_gen = guard.session_gen.wrapping_add(1);
            let url = pairing_url(guard.selected_ip, guard.port, &guard.pin);
            guard.state = CompanionSessionState::AwaitingPairing {
                url,
                pin: guard.pin.clone(),
                selected_ip: guard.selected_ip.to_string(),
                available_ips: guard
                    .available_ips
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            };
            (guard.active_webrtc.take(), guard.active_cancel.take())
        };
        self.clear_mailbox();
        stop_webrtc_parts(old_cancel, old_session);
    }

    fn clear_mailbox(&self) {
        if let Ok(mut mb) = self.mailbox.lock() {
            mb.clear();
        }
    }

    fn stop_active_webrtc(&self, revert_to_paired: bool) {
        let (old_session, old_cancel) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.session_gen = guard.session_gen.wrapping_add(1);
            if revert_to_paired && guard.bearer_token.is_some() {
                guard.state = CompanionSessionState::PairedWaitingForStream;
            }
            (guard.active_webrtc.take(), guard.active_cancel.take())
        };
        self.clear_mailbox();
        stop_webrtc_parts(old_cancel, old_session);
    }

    fn verify_bearer(&self, auth_header: Option<&str>) -> bool {
        let Some(value) = auth_header else {
            return false;
        };
        let Some(presented) = strip_bearer_prefix(value) else {
            return false;
        };
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(expected) = guard.bearer_token.as_deref() else {
            return false;
        };
        constant_time_eq(presented.as_bytes(), expected.as_bytes())
    }

    fn try_pair(&self, peer_ip: IpAddr, candidate_pin: Option<&str>) -> HttpResponse {
        let (old_session, old_cancel, resp) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let failures = guard.rate_limits.get(&peer_ip).copied().unwrap_or(0);
            if failures >= MAX_PIN_FAILURES {
                return HttpResponse::json(429, "Too Many Requests", r#"{"error":"rate_limited"}"#);
            }

            let valid = candidate_pin.is_some_and(|p| {
                p.len() == 6
                    && p.bytes().all(|b| b.is_ascii_digit())
                    && constant_time_eq(p.as_bytes(), guard.pin.as_bytes())
            });
            if !valid {
                let next = failures.saturating_add(1);
                guard.rate_limits.insert(peer_ip, next);
                return HttpResponse::json(401, "Unauthorized", r#"{"error":"invalid_pin"}"#);
            }

            let Ok(token) = generate_bearer_token() else {
                return HttpResponse::json(
                    500,
                    "Internal Server Error",
                    r#"{"error":"rng_failed"}"#,
                );
            };
            guard.rate_limits.remove(&peer_ip);
            guard.bearer_token = Some(token.clone());
            guard.session_gen = guard.session_gen.wrapping_add(1);
            guard.state = CompanionSessionState::PairedWaitingForStream;
            let host = format!("{}:{}", guard.selected_ip, guard.port);
            let body = format!(r#"{{"paired":true,"host":"{host}","token":"{token}"}}"#);
            (
                guard.active_webrtc.take(),
                guard.active_cancel.take(),
                HttpResponse::json_owned(200, "OK", body),
            )
        };
        self.clear_mailbox();
        stop_webrtc_parts(old_cancel, old_session);
        resp
    }

    fn status_json(&self) -> String {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match guard.state {
            CompanionSessionState::AwaitingPairing { .. } => {
                r#"{"state":"awaiting_pairing"}"#.to_owned()
            }
            CompanionSessionState::PairedWaitingForStream => {
                r#"{"state":"paired_waiting_for_stream"}"#.to_owned()
            }
            CompanionSessionState::Streaming {
                width,
                height,
                orientation,
                requested_resolution,
            } => {
                let ori = match orientation {
                    OutputOrientation::Landscape => "landscape",
                    OutputOrientation::Portrait => "portrait",
                };
                format!(
                    r#"{{"state":"streaming","width":{width},"height":{height},"orientation":"{ori}","requested_resolution":{requested_resolution}}}"#
                )
            }
            CompanionSessionState::Error(_) => r#"{"state":"error"}"#.to_owned(),
        }
    }

    fn update_streaming_state_if_current(
        &self,
        expected_gen: u64,
        width: u32,
        height: u32,
        orientation: OutputOrientation,
        default_resolution: u32,
    ) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.session_gen != expected_gen {
            return;
        }
        let requested_resolution = match guard.state {
            CompanionSessionState::Streaming {
                requested_resolution,
                ..
            } => requested_resolution,
            _ => default_resolution,
        };
        let target = CompanionSessionState::Streaming {
            width,
            height,
            orientation,
            requested_resolution,
        };
        if guard.state != target {
            guard.state = target;
        }
    }

    fn set_requested_resolution(&self, resolution: u32) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let CompanionSessionState::Streaming {
            requested_resolution,
            ..
        } = &mut guard.state
        {
            *requested_resolution = resolution;
        }
    }
}

fn stop_webrtc_parts(cancel: Option<Arc<AtomicBool>>, session: Option<WebRtcSession>) {
    if let Some(flag) = cancel {
        flag.store(true, Ordering::Release);
    }
    drop(session);
}

fn pairing_url(ip: Ipv4Addr, port: u16, pin: &str) -> String {
    format!("https://{ip}:{port}/?pin={pin}")
}

fn generate_pin() -> Result<String, String> {
    let limit = u32::MAX - (u32::MAX % 1_000_000);
    let mut buf = [0u8; 4];
    loop {
        getrandom::fill(&mut buf).map_err(|e| format!("failed to generate PIN entropy: {e}"))?;
        let val = u32::from_ne_bytes(buf);
        if val < limit {
            return Ok(format!("{:06}", val % 1_000_000));
        }
    }
}

fn generate_bearer_token() -> Result<String, String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|e| format!("failed to generate token entropy: {e}"))?;
    let mut out = String::with_capacity(64);
    for b in raw {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(out)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn strip_bearer_prefix(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    let (scheme, token) = trimmed.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() {
        Some(token.trim())
    } else {
        None
    }
}

/// Starts the companion HTTPS server on a background thread and returns
/// [`OpenedCompanion`].
pub fn open_companion_capture(
    config: CompanionConfig,
    req: CaptureReq,
) -> Result<OpenedCompanion, HostError> {
    let mut available_ips = net::discover_lan_ipv4s();
    let bind_ip = if available_ips.is_empty() {
        available_ips.push(Ipv4Addr::LOCALHOST);
        Ipv4Addr::LOCALHOST
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    let selected_ip = available_ips[0];
    let layout = initial_layout(&req);

    let (ready_tx, ready_rx) =
        mpsc::sync_channel::<Result<(Arc<SharedSession>, u16), HostError>>(1);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mailbox = Arc::new(Mutex::new(FrameMailbox::new()));
    let mailbox_for_thread = Arc::clone(&mailbox);

    let thread = thread::Builder::new()
        .name("greencam-companion-server".to_owned())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(_) => {
                    let _ = ready_tx.send(Err(HostError::DeviceLost));
                    return;
                }
            };

            let shared_holder: Arc<Mutex<Option<Arc<SharedSession>>>> = Arc::new(Mutex::new(None));
            let shared_holder_run = Arc::clone(&shared_holder);

            rt.block_on(async move {
                let material = match cert::load_or_generate_cert(
                    &config.data_dir,
                    &available_ips,
                    config.restrict_key_perms,
                ) {
                    Ok(m) => m,
                    Err(_) => {
                        let _ = ready_tx.send(Err(HostError::DeviceLost));
                        return;
                    }
                };
                let tls_config = match cert::build_rustls_server_config(&material) {
                    Ok(c) => c,
                    Err(_) => {
                        let _ = ready_tx.send(Err(HostError::DeviceLost));
                        return;
                    }
                };
                let acceptor = TlsAcceptor::from(tls_config);

                let (listener, port) =
                    match bind_preferred_port(bind_ip, config.preferred_port).await {
                        Ok(ok) => ok,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };

                let Ok(pin) = generate_pin() else {
                    let _ = ready_tx.send(Err(HostError::DeviceLost));
                    return;
                };

                let shared = Arc::new(SharedSession::new(
                    port,
                    selected_ip,
                    available_ips,
                    pin,
                    mailbox_for_thread,
                    config.logo_png,
                ));
                *shared_holder_run.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(Arc::clone(&shared));

                if ready_tx.send(Ok((Arc::clone(&shared), port))).is_err() {
                    return;
                }

                run_accept_loop(listener, acceptor, shared, shutdown_rx).await;
            });

            if let Some(shared) = shared_holder
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                shared.stop_active_webrtc(false);
            }
            rt.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
        })
        .map_err(|_| HostError::DeviceLost)?;

    let (shared, _port) = ready_rx.recv().map_err(|_| HostError::DeviceLost)??;
    let shutdown = ServerShutdown::new(shutdown_tx, thread);
    let capture = CompanionCapture::new(mailbox, layout, Some(shutdown));
    let handle = Arc::new(CompanionSessionHandle { shared });

    Ok(OpenedCompanion {
        capture: Box::new(capture),
        layout,
        handle,
    })
}

async fn bind_preferred_port(
    bind_ip: Ipv4Addr,
    preferred_port: u16,
) -> Result<(TcpListener, u16), HostError> {
    let start = if preferred_port == 0 {
        0
    } else {
        preferred_port
    };

    if start != 0 {
        let end = start.saturating_add(PORT_PROBE_SPAN);
        for port in start..=end {
            if let Ok(listener) = TcpListener::bind(SocketAddr::from((bind_ip, port))).await {
                let bound_port = listener
                    .local_addr()
                    .map_err(|_| HostError::DeviceLost)?
                    .port();
                return Ok((listener, bound_port));
            }
        }
    }

    let listener = TcpListener::bind(SocketAddr::from((bind_ip, 0)))
        .await
        .map_err(|_| HostError::DeviceLost)?;
    let bound_port = listener
        .local_addr()
        .map_err(|_| HostError::DeviceLost)?
        .port();
    Ok((listener, bound_port))
}

async fn run_accept_loop(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    shared: Arc<SharedSession>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let Ok((tcp, peer_addr)) = accepted else {
                    continue;
                };
                let acceptor = acceptor.clone();
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    let Ok(Ok(tls_stream)) = tokio::time::timeout(
                        IO_TIMEOUT,
                        acceptor.accept(tcp),
                    ).await else {
                        return;
                    };
                    let _ = handle_connection(tls_stream, peer_addr.ip(), shared).await;
                });
            }
        }
    }
}

#[derive(Debug)]
struct ParsedRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl ParsedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

enum ReadRequestError {
    BadRequest,
    PayloadTooLarge,
    Io,
}

async fn handle_connection<S>(
    mut stream: S,
    peer_ip: IpAddr,
    shared: Arc<SharedSession>,
) -> Result<(), std::io::Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let response = match read_http_request(&mut stream).await {
        Ok(req) => dispatch_request(req, peer_ip, &shared),
        Err(ReadRequestError::BadRequest) => {
            HttpResponse::json(400, "Bad Request", r#"{"error":"bad_request"}"#)
        }
        Err(ReadRequestError::PayloadTooLarge) => {
            HttpResponse::json(413, "Payload Too Large", r#"{"error":"payload_too_large"}"#)
        }
        Err(ReadRequestError::Io) => return Ok(()),
    };

    write_http_response(&mut stream, &response).await?;
    let _ = stream.shutdown().await;
    Ok(())
}

async fn read_http_request<S>(stream: &mut S) -> Result<ParsedRequest, ReadRequestError>
where
    S: AsyncRead + Unpin,
{
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];

    let (header_end, method, path, headers, content_length) = loop {
        let mut parsed_headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut req = httparse::Request::new(&mut parsed_headers);
        match req.parse(&buf) {
            Ok(httparse::Status::Complete(end)) => {
                let method = req.method.ok_or(ReadRequestError::BadRequest)?.to_owned();
                let raw_target = req.path.ok_or(ReadRequestError::BadRequest)?;
                let path = raw_target
                    .split('?')
                    .next()
                    .unwrap_or(raw_target)
                    .to_owned();

                let mut header_vec = Vec::with_capacity(req.headers.len());
                let mut content_length: Option<usize> = None;

                for h in req.headers.iter() {
                    if h.name.eq_ignore_ascii_case("transfer-encoding") {
                        return Err(ReadRequestError::BadRequest);
                    }
                    let val = std::str::from_utf8(h.value)
                        .map_err(|_| ReadRequestError::BadRequest)?
                        .trim()
                        .to_owned();
                    if h.name.eq_ignore_ascii_case("content-length") {
                        let parsed = val
                            .parse::<usize>()
                            .map_err(|_| ReadRequestError::BadRequest)?;
                        if let Some(prev) = content_length {
                            if prev != parsed {
                                return Err(ReadRequestError::BadRequest);
                            }
                        }
                        content_length = Some(parsed);
                    }
                    header_vec.push((h.name.to_owned(), val));
                }

                break (end, method, path, header_vec, content_length.unwrap_or(0));
            }
            Ok(httparse::Status::Partial) => {
                if buf.len() >= MAX_HEADER_BYTES {
                    return Err(ReadRequestError::BadRequest);
                }
                let read = tokio::time::timeout(IO_TIMEOUT, stream.read(&mut chunk))
                    .await
                    .map_err(|_| ReadRequestError::Io)?
                    .map_err(|_| ReadRequestError::Io)?;
                if read == 0 {
                    return Err(ReadRequestError::Io);
                }
                buf.extend_from_slice(&chunk[..read]);
                if buf.len() > MAX_HEADER_BYTES && find_header_end(&buf).is_none() {
                    return Err(ReadRequestError::BadRequest);
                }
            }
            Err(_) => return Err(ReadRequestError::BadRequest),
        }
    };

    if content_length > MAX_BODY_BYTES {
        return Err(ReadRequestError::PayloadTooLarge);
    }

    let mut body = Vec::with_capacity(content_length);
    let already_read = &buf[header_end..];
    if already_read.len() > content_length {
        body.extend_from_slice(&already_read[..content_length]);
    } else {
        body.extend_from_slice(already_read);
    }

    while body.len() < content_length {
        let remaining = content_length - body.len();
        let to_read = remaining.min(chunk.len());
        let read = tokio::time::timeout(IO_TIMEOUT, stream.read(&mut chunk[..to_read]))
            .await
            .map_err(|_| ReadRequestError::Io)?
            .map_err(|_| ReadRequestError::Io)?;
        if read == 0 {
            return Err(ReadRequestError::BadRequest);
        }
        body.extend_from_slice(&chunk[..read]);
    }

    Ok(ParsedRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn dispatch_request(
    req: ParsedRequest,
    peer_ip: IpAddr,
    shared: &Arc<SharedSession>,
) -> HttpResponse {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => HttpResponse {
            status: 200,
            reason: "OK",
            content_type: "text/html; charset=utf-8",
            cache_control: "no-store",
            body: ResponseBody::Static(INDEX_HTML.as_bytes()),
        },
        ("GET", "/logo.png") => HttpResponse {
            status: 200,
            reason: "OK",
            content_type: "image/png",
            cache_control: "public, max-age=3600",
            body: ResponseBody::Static(shared.logo_png),
        },
        ("POST", "/api/pair") => {
            let pin = extract_json_string_field(&req.body, "pin");
            shared.try_pair(peer_ip, pin.as_deref())
        }
        ("POST", "/api/whip") => handle_whip(&req, shared),
        ("POST", "/api/resolution") => handle_resolution(&req, shared),
        ("POST", "/api/stop") => {
            if !shared.verify_bearer(req.header("authorization")) {
                return HttpResponse::json(401, "Unauthorized", r#"{"error":"unauthorized"}"#);
            }
            shared.stop_active_webrtc(true);
            HttpResponse::json(200, "OK", r#"{"stopped":true}"#)
        }
        ("GET", "/api/status") => HttpResponse::json_owned(200, "OK", shared.status_json()),
        ("POST", "/api/remote") => {
            if !shared.verify_bearer(req.header("authorization")) {
                return HttpResponse::json(401, "Unauthorized", r#"{"error":"unauthorized"}"#);
            }
            let (status, body) = remote::handle_remote_request(&req.body);
            let reason = if status == 501 {
                "Not Implemented"
            } else {
                "OK"
            };
            HttpResponse::json(status, reason, body)
        }
        (
            _,
            "/" | "/logo.png" | "/api/pair" | "/api/whip" | "/api/resolution" | "/api/stop"
            | "/api/status" | "/api/remote",
        ) => HttpResponse::json(
            405,
            "Method Not Allowed",
            r#"{"error":"method_not_allowed"}"#,
        ),
        _ => HttpResponse::json(404, "Not Found", r#"{"error":"not_found"}"#),
    }
}

fn handle_resolution(req: &ParsedRequest, shared: &Arc<SharedSession>) -> HttpResponse {
    if !shared.verify_bearer(req.header("authorization")) {
        return HttpResponse::json(401, "Unauthorized", r#"{"error":"unauthorized"}"#);
    }
    let Some(raw) = extract_json_string_field(&req.body, "resolution") else {
        return HttpResponse::json(400, "Bad Request", r#"{"error":"invalid_resolution"}"#);
    };
    let resolution = match raw.trim() {
        "720p" => 720u32,
        "1080p" => 1080u32,
        _ => {
            return HttpResponse::json(400, "Bad Request", r#"{"error":"invalid_resolution"}"#);
        }
    };
    shared.set_requested_resolution(resolution);
    HttpResponse::json(200, "OK", r#"{"ok":true}"#)
}

fn handle_whip(req: &ParsedRequest, shared: &Arc<SharedSession>) -> HttpResponse {
    if !shared.verify_bearer(req.header("authorization")) {
        return HttpResponse::json(401, "Unauthorized", r#"{"error":"unauthorized"}"#);
    }

    let Ok(offer_sdp) = std::str::from_utf8(&req.body) else {
        return HttpResponse::json(400, "Bad Request", r#"{"error":"invalid_sdp"}"#);
    };
    if offer_sdp.trim().is_empty() {
        return HttpResponse::json(400, "Bad Request", r#"{"error":"empty_sdp"}"#);
    }

    let orientation = match req.header("x-greencam-orientation") {
        Some(v) if v.trim().eq_ignore_ascii_case("portrait") => OutputOrientation::Portrait,
        _ => OutputOrientation::Landscape,
    };
    let (preset, requested_resolution) = match req.header("x-greencam-resolution") {
        Some(v) if v.trim().eq_ignore_ascii_case("1080p") => (OutputPreset::P1080, 1080u32),
        _ => (OutputPreset::P720, 720u32),
    };
    let (init_w, init_h) = preset.dimensions_for(orientation);

    // Tear down any existing session before binding the next UDP socket.
    shared.stop_active_webrtc(false);

    let (bind_ip, session_gen) = {
        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.session_gen = guard.session_gen.wrapping_add(1);
        (guard.selected_ip, guard.session_gen)
    };

    let cancel = Arc::new(AtomicBool::new(false));
    let need_pli = Arc::new(AtomicBool::new(false));
    let decode_worker = match DecodeWorker::spawn(
        Arc::clone(&cancel),
        Arc::clone(&need_pli),
        Arc::clone(shared),
        Arc::clone(&shared.mailbox),
        session_gen,
        orientation,
        requested_resolution,
    ) {
        Ok(worker) => worker,
        Err(err) => {
            shared.stop_active_webrtc(true);
            let escaped = escape_json_str(&err);
            return HttpResponse::json_owned(
                500,
                "Internal Server Error",
                format!(r#"{{"error":"{escaped}"}}"#),
            );
        }
    };

    let (answer_sdp, webrtc_session) = match crate::webrtc::start_whip_session(
        bind_ip,
        offer_sdp,
        Arc::clone(&cancel),
        need_pli,
        move |vp8_packet, pts_ns| {
            decode_worker.enqueue(vp8_packet, pts_ns);
        },
    ) {
        Ok(ok) => ok,
        Err(err) => {
            shared.stop_active_webrtc(true);
            let escaped = escape_json_str(&err);
            return HttpResponse::json_owned(
                400,
                "Bad Request",
                format!(r#"{{"error":"{escaped}"}}"#),
            );
        }
    };

    let stale = {
        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.session_gen == session_gen {
            guard.active_webrtc = Some(webrtc_session);
            guard.active_cancel = Some(cancel);
            guard.state = CompanionSessionState::Streaming {
                width: init_w,
                height: init_h,
                orientation,
                requested_resolution,
            };
            None
        } else {
            Some((cancel, webrtc_session))
        }
    };
    if let Some((stale_cancel, stale_session)) = stale {
        stop_webrtc_parts(Some(stale_cancel), Some(stale_session));
        return HttpResponse::json(409, "Conflict", r#"{"error":"session_replaced"}"#);
    }

    HttpResponse {
        status: 201,
        reason: "Created",
        content_type: "application/sdp",
        cache_control: "no-store",
        body: ResponseBody::Owned(answer_sdp.into_bytes()),
    }
}

enum ResponseBody {
    Static(&'static [u8]),
    Owned(Vec<u8>),
}

impl ResponseBody {
    fn as_bytes(&self) -> &[u8] {
        match self {
            ResponseBody::Static(b) => b,
            ResponseBody::Owned(b) => b,
        }
    }
}

struct HttpResponse {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    cache_control: &'static str,
    body: ResponseBody,
}

impl HttpResponse {
    fn json(status: u16, reason: &'static str, body: &'static str) -> Self {
        Self {
            status,
            reason,
            content_type: "application/json",
            cache_control: "no-store",
            body: ResponseBody::Static(body.as_bytes()),
        }
    }

    fn json_owned(status: u16, reason: &'static str, body: String) -> Self {
        Self {
            status,
            reason,
            content_type: "application/json",
            cache_control: "no-store",
            body: ResponseBody::Owned(body.into_bytes()),
        }
    }
}

async fn write_http_response<S>(stream: &mut S, resp: &HttpResponse) -> Result<(), std::io::Error>
where
    S: AsyncWrite + Unpin,
{
    let body = resp.body.as_bytes();
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: {}\r\nConnection: close\r\n\r\n",
        resp.status,
        resp.reason,
        resp.content_type,
        body.len(),
        resp.cache_control
    );
    let _ = tokio::time::timeout(IO_TIMEOUT, stream.write_all(header.as_bytes())).await;
    let _ = tokio::time::timeout(IO_TIMEOUT, stream.write_all(body)).await;
    let _ = tokio::time::timeout(IO_TIMEOUT, stream.flush()).await;
    Ok(())
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Minimal strict extractor for a top-level JSON string field (e.g. `"pin"`).
fn extract_json_string_field(body: &[u8], field: &str) -> Option<String> {
    let text = std::str::from_utf8(body).ok()?.trim();
    let inner = text.strip_prefix('{')?.strip_suffix('}')?;
    let mut rest = inner.trim();

    while !rest.is_empty() {
        let (key, after_key) = parse_json_str(rest)?;
        let after_colon = after_key.trim_start().strip_prefix(':')?.trim_start();
        let (val, after_val) = if after_colon.starts_with('"') {
            let (s, tail) = parse_json_str(after_colon)?;
            (Some(s), tail)
        } else {
            let end = after_colon.find(',').unwrap_or(after_colon.len());
            (None, &after_colon[end..])
        };
        if key == field {
            return val;
        }
        let tail = after_val.trim_start();
        if tail.is_empty() {
            break;
        }
        rest = tail.strip_prefix(',')?.trim_start();
    }
    None
}

fn parse_json_str(input: &str) -> Option<(String, &str)> {
    let mut chars = input.char_indices();
    let (_, first) = chars.next()?;
    if first != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' => return Some((out, &input[idx + 1..])),
            '\\' => {
                let (_, esc) = chars.next()?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    _ => return None,
                }
            }
            c if c.is_control() => return None,
            c => out.push(c),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    const LOGO_BYTES: &[u8] = b"\x89PNG\r\n\x1a\nGREENCAM_LOGO_TEST";

    const BROWSER_OFFER_VP8: &str = concat!(
        "v=0\r\n",
        "o=- 4611731400430051336 2 IN IP4 127.0.0.1\r\n",
        "s=-\r\n",
        "t=0 0\r\n",
        "a=group:BUNDLE 0\r\n",
        "m=video 9 UDP/TLS/RTP/SAVPF 96\r\n",
        "c=IN IP4 0.0.0.0\r\n",
        "a=ice-ufrag:abcd\r\n",
        "a=ice-pwd:0123456789abcdef01234567\r\n",
        "a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:",
        "00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF\r\n",
        "a=setup:actpass\r\n",
        "a=mid:0\r\n",
        "a=sendonly\r\n",
        "a=rtcp-mux\r\n",
        "a=rtpmap:96 VP8/90000\r\n",
        "a=ssrc:123456 cname:phone-cam\r\n",
    );

    fn make_shared() -> Arc<SharedSession> {
        let mailbox = Arc::new(Mutex::new(FrameMailbox::new()));
        Arc::new(SharedSession::new(
            8443,
            Ipv4Addr::LOCALHOST,
            vec![Ipv4Addr::LOCALHOST],
            "123456".to_owned(),
            mailbox,
            LOGO_BYTES,
        ))
    }

    fn make_req(method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> ParsedRequest {
        ParsedRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            body: body.to_vec(),
        }
    }

    fn pair_and_get_token(shared: &Arc<SharedSession>, peer_ip: IpAddr, pin: &str) -> String {
        let resp = dispatch_request(
            make_req(
                "POST",
                "/api/pair",
                &[("Content-Type", "application/json")],
                format!(r#"{{"pin":"{pin}"}}"#).as_bytes(),
            ),
            peer_ip,
            shared,
        );
        assert_eq!(resp.status, 200);
        extract_json_string_field(resp.body.as_bytes(), "token").expect("bearer token")
    }

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "greencam_companion_server_{label}_{}_{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn pin_auth_rate_limit_per_ip_and_regenerate_pin() {
        let shared = make_shared();
        let ip_a: IpAddr = Ipv4Addr::new(192, 168, 1, 10).into();
        let ip_b: IpAddr = Ipv4Addr::new(192, 168, 1, 20).into();

        // Wrong PIN fails 10 times -> 401; 11th attempt on same IP returns 429 even with valid PIN.
        for _ in 0..MAX_PIN_FAILURES {
            let resp = dispatch_request(
                make_req("POST", "/api/pair", &[], br#"{"pin":"000000"}"#),
                ip_a,
                &shared,
            );
            assert_eq!(resp.status, 401);
        }
        let locked = dispatch_request(
            make_req("POST", "/api/pair", &[], br#"{"pin":"123456"}"#),
            ip_a,
            &shared,
        );
        assert_eq!(locked.status, 429);

        // A different IP is not rate-limited.
        let token = pair_and_get_token(&shared, ip_b, "123456");
        assert_eq!(token.len(), 64);
        assert_eq!(
            shared.state(),
            CompanionSessionState::PairedWaitingForStream
        );

        // regenerate_pin rotates PIN, invalidates old bearer token, and resets rate limits.
        shared.regenerate_pin();
        let (new_pin, url) = match shared.state() {
            CompanionSessionState::AwaitingPairing { pin, url, .. } => (pin, url),
            other => panic!("expected AwaitingPairing, got {other:?}"),
        };
        assert!(url.contains(&format!("?pin={new_pin}")));

        let unauth = dispatch_request(
            make_req(
                "POST",
                "/api/remote",
                &[("Authorization", &format!("Bearer {token}"))],
                b"{}",
            ),
            ip_b,
            &shared,
        );
        assert_eq!(unauth.status, 401);

        let token2 = pair_and_get_token(&shared, ip_a, &new_pin);
        assert_ne!(token, token2);
    }

    #[test]
    fn bearer_auth_required_and_remote_returns_501() {
        let shared = make_shared();
        let ip: IpAddr = Ipv4Addr::LOCALHOST.into();

        // Missing Authorization -> 401 on /api/whip, /api/remote, and /api/stop.
        assert_eq!(
            dispatch_request(
                make_req("POST", "/api/whip", &[], BROWSER_OFFER_VP8.as_bytes()),
                ip,
                &shared
            )
            .status,
            401
        );
        assert_eq!(
            dispatch_request(make_req("POST", "/api/remote", &[], b"{}"), ip, &shared).status,
            401
        );
        assert_eq!(
            dispatch_request(make_req("POST", "/api/stop", &[], b""), ip, &shared).status,
            401
        );

        let token = pair_and_get_token(&shared, ip, "123456");
        let auth = format!("Bearer {token}");

        // /api/remote returns 501 coming_soon after valid bearer auth.
        let remote_resp = dispatch_request(
            make_req("POST", "/api/remote", &[("Authorization", &auth)], b"{}"),
            ip,
            &shared,
        );
        assert_eq!(remote_resp.status, 501);
        assert_eq!(remote_resp.body.as_bytes(), br#"{"status":"coming_soon"}"#);

        // /api/whip returns 201 SDP answer and transitions state to Streaming(Portrait).
        let whip_resp = dispatch_request(
            make_req(
                "POST",
                "/api/whip",
                &[
                    ("Authorization", &auth),
                    ("Content-Type", "application/sdp"),
                    ("X-GreenCam-Orientation", "portrait"),
                ],
                BROWSER_OFFER_VP8.as_bytes(),
            ),
            ip,
            &shared,
        );
        assert_eq!(whip_resp.status, 201);
        assert_eq!(whip_resp.content_type, "application/sdp");
        assert!(matches!(
            shared.state(),
            CompanionSessionState::Streaming {
                width: 720,
                height: 1280,
                orientation: OutputOrientation::Portrait,
                requested_resolution: 720,
            }
        ));

        // /api/stop tears down session and returns state to PairedWaitingForStream.
        let stop_resp = dispatch_request(
            make_req("POST", "/api/stop", &[("Authorization", &auth)], b""),
            ip,
            &shared,
        );
        assert_eq!(stop_resp.status, 200);
        assert_eq!(
            shared.state(),
            CompanionSessionState::PairedWaitingForStream
        );
    }

    #[test]
    fn api_resolution_auth_validation_and_state_sync() {
        let shared = make_shared();
        let ip: IpAddr = Ipv4Addr::LOCALHOST.into();

        // Missing auth -> 401; wrong method -> 405.
        assert_eq!(
            dispatch_request(
                make_req("POST", "/api/resolution", &[], br#"{"resolution":"1080p"}"#),
                ip,
                &shared,
            )
            .status,
            401
        );
        assert_eq!(
            dispatch_request(make_req("GET", "/api/resolution", &[], b""), ip, &shared).status,
            405
        );

        let token = pair_and_get_token(&shared, ip, "123456");
        let auth = format!("Bearer {token}");

        // Invalid payloads -> 400.
        for bad_body in [
            br#"{}"#.as_slice(),
            br#"{"resolution":"4k"}"#.as_slice(),
            br#"not json"#.as_slice(),
        ] {
            assert_eq!(
                dispatch_request(
                    make_req(
                        "POST",
                        "/api/resolution",
                        &[("Authorization", &auth)],
                        bad_body,
                    ),
                    ip,
                    &shared,
                )
                .status,
                400
            );
        }

        // Start streaming with X-GreenCam-Resolution: 1080p.
        let whip_resp = dispatch_request(
            make_req(
                "POST",
                "/api/whip",
                &[
                    ("Authorization", &auth),
                    ("Content-Type", "application/sdp"),
                    ("X-GreenCam-Orientation", "landscape"),
                    ("X-GreenCam-Resolution", "1080p"),
                ],
                BROWSER_OFFER_VP8.as_bytes(),
            ),
            ip,
            &shared,
        );
        assert_eq!(whip_resp.status, 201);
        assert!(matches!(
            shared.state(),
            CompanionSessionState::Streaming {
                width: 1920,
                height: 1080,
                orientation: OutputOrientation::Landscape,
                requested_resolution: 1080,
            }
        ));

        // Update requested resolution mid-stream via /api/resolution.
        let res_resp = dispatch_request(
            make_req(
                "POST",
                "/api/resolution",
                &[
                    ("Authorization", &auth),
                    ("Content-Type", "application/json"),
                ],
                br#"{"resolution":"720p"}"#,
            ),
            ip,
            &shared,
        );
        assert_eq!(res_resp.status, 200);
        assert_eq!(res_resp.body.as_bytes(), br#"{"ok":true}"#);
        assert!(matches!(
            shared.state(),
            CompanionSessionState::Streaming {
                requested_resolution: 720,
                ..
            }
        ));

        // Decoded frame update must preserve the mid-stream requested_resolution.
        let session_gen = shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_gen;
        shared.update_streaming_state_if_current(
            session_gen,
            1280,
            720,
            OutputOrientation::Landscape,
            1080,
        );
        assert!(matches!(
            shared.state(),
            CompanionSessionState::Streaming {
                width: 1280,
                height: 720,
                orientation: OutputOrientation::Landscape,
                requested_resolution: 720,
            }
        ));
    }

    #[test]
    fn logo_serves_exact_bytes_and_root_serves_html() {
        let shared = make_shared();
        let ip: IpAddr = Ipv4Addr::LOCALHOST.into();

        let logo = dispatch_request(make_req("GET", "/logo.png", &[], b""), ip, &shared);
        assert_eq!(logo.status, 200);
        assert_eq!(logo.content_type, "image/png");
        assert_eq!(logo.cache_control, "public, max-age=3600");
        assert_eq!(logo.body.as_bytes(), LOGO_BYTES);

        let index = dispatch_request(make_req("GET", "/", &[], b""), ip, &shared);
        assert_eq!(index.status, 200);
        assert_eq!(index.content_type, "text/html; charset=utf-8");
        assert!(index.body.as_bytes().starts_with(b"<!DOCTYPE html>"));

        let status = dispatch_request(make_req("GET", "/api/status", &[], b""), ip, &shared);
        assert_eq!(status.status, 200);
        assert_eq!(status.body.as_bytes(), br#"{"state":"awaiting_pairing"}"#);
    }

    #[tokio::test]
    async fn read_http_request_rejects_malformed_and_oversized_bodies() {
        let (mut client, mut server) = tokio::io::duplex(128 * 1024);
        client
            .write_all(
                format!(
                    "POST /api/whip HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
                    MAX_BODY_BYTES + 1
                )
                .as_bytes(),
            )
            .await
            .expect("write oversized");
        assert!(matches!(
            read_http_request(&mut server).await,
            Err(ReadRequestError::PayloadTooLarge)
        ));

        let (mut client2, mut server2) = tokio::io::duplex(1024);
        client2
            .write_all(b"NOT_HTTP\r\n\r\n")
            .await
            .expect("write malformed");
        assert!(matches!(
            read_http_request(&mut server2).await,
            Err(ReadRequestError::BadRequest)
        ));
    }

    #[test]
    fn open_companion_capture_serves_and_drops_cleanly() {
        let dir = unique_temp_dir("drop_shutdown");
        let config = CompanionConfig {
            logo_png: LOGO_BYTES,
            data_dir: dir.clone(),
            preferred_port: 0,
            restrict_key_perms: None,
        };
        let req = CaptureReq {
            device_id: Some("wifi-camera".to_owned()),
            width: 1280,
            height: 720,
            fps: 30,
            preferred_formats: vec![FrameFormat::PlanarYuv420],
            prefer_mjpg: false,
        };

        let mut opened = open_companion_capture(config, req).expect("open companion capture");
        assert_eq!(
            opened.capture.permission(),
            greencam_core::PermissionState::NotRequired
        );
        let mut dst = vec![0u8; opened.layout.byte_len()];
        assert_eq!(opened.capture.poll(&mut dst), Ok(None));

        let (selected_ip, port) = match opened.handle.state() {
            CompanionSessionState::AwaitingPairing {
                url,
                pin,
                selected_ip,
                ..
            } => {
                assert_eq!(pin.len(), 6);
                assert!(url.contains(&format!("?pin={pin}")));
                let rest = url.strip_prefix("https://").expect("https url");
                let host_port = rest.split('/').next().expect("host:port");
                let port: u16 = host_port
                    .rsplit(':')
                    .next()
                    .expect("port")
                    .parse()
                    .expect("port u16");
                (selected_ip, port)
            }
            other => panic!("expected AwaitingPairing, got {other:?}"),
        };
        assert!(!selected_ip.is_empty());
        assert!(port > 0);

        // select_ip updates advertised URL/IP cleanly.
        let alt_ip = Ipv4Addr::new(10, 20, 30, 40);
        opened.handle.select_ip(alt_ip);
        if let CompanionSessionState::AwaitingPairing {
            selected_ip, url, ..
        } = opened.handle.state()
        {
            assert_eq!(selected_ip, "10.20.30.40");
            assert!(url.starts_with(&format!("https://10.20.30.40:{port}/?pin=")));
        } else {
            panic!("expected AwaitingPairing after select_ip");
        }

        // Dropping capture signals shutdown and joins the background server thread cleanly.
        let start = std::time::Instant::now();
        drop(opened.capture);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "shutdown took too long: {:?}",
            start.elapsed()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_queue_overflow_drops_backlog_requests_pli_and_resyncs_on_keyframe() {
        let mut q = DecodeQueueState::new();
        let need_pli = AtomicBool::new(false);
        let keyframe = [0x00u8, 0x10, 0x20];
        let inter = [0x01u8, 0x30, 0x40];

        assert!(q.enqueue(&keyframe, 0, &need_pli));
        for i in 1..DECODE_QUEUE_CAP {
            assert!(q.enqueue(&inter, i as u64, &need_pli));
        }
        assert_eq!(q.ready.len(), DECODE_QUEUE_CAP);
        assert!(!need_pli.load(Ordering::Acquire));

        // Overflow with an interframe drains backlog, sets PLI, and waits for a keyframe.
        assert!(!q.enqueue(&inter, 99, &need_pli));
        assert!(q.ready.is_empty());
        assert!(q.awaiting_keyframe);
        assert!(need_pli.load(Ordering::Acquire));

        // Subsequent interframes stay dropped until a keyframe arrives.
        assert!(!q.enqueue(&inter, 100, &need_pli));
        assert!(q.ready.is_empty());

        // Keyframe clears awaiting_keyframe and resumes queueing cleanly.
        assert!(q.enqueue(&keyframe, 101, &need_pli));
        assert!(!q.awaiting_keyframe);
        assert_eq!(q.ready.len(), 1);
        assert_eq!(q.ready[0].1, 101);
        assert!(q.allocated <= DECODE_QUEUE_CAP);

        // Overflow directly with a keyframe accepts it immediately without skipping.
        for i in 1..DECODE_QUEUE_CAP {
            assert!(q.enqueue(&inter, 101 + i as u64, &need_pli));
        }
        need_pli.store(false, Ordering::Release);
        assert!(q.enqueue(&keyframe, 200, &need_pli));
        assert!(need_pli.load(Ordering::Acquire));
        assert!(!q.awaiting_keyframe);
        assert_eq!(q.ready.len(), 1);
        assert_eq!(q.ready[0].1, 200);
    }

    #[test]
    fn decode_worker_drops_cleanly_when_idle() {
        let shared = make_shared();
        let mailbox = Arc::clone(&shared.mailbox);
        let cancel = Arc::new(AtomicBool::new(false));
        let need_pli = Arc::new(AtomicBool::new(false));
        let worker = DecodeWorker::spawn(
            cancel,
            need_pli,
            shared,
            mailbox,
            1,
            OutputOrientation::Landscape,
            720,
        )
        .expect("spawn decode worker");
        let start = std::time::Instant::now();
        drop(worker);
        assert!(start.elapsed() < Duration::from_millis(500));
    }
}
