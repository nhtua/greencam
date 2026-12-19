//! Linux PipeWire secondary virtual-camera output backend implementing
//! `greencam_core::Output` (AM-2, design doc §8.1, §8.2.2, spec §5.4).
//!
//! PipeWire is the *secondary* Linux sink (design doc §8.2.2 fix 2): a
//! `Video/Source` `Camera` node seen by browser camera paths, while V4L2-only
//! apps see it only through PipeWire's `pw-v4l2` LD_PRELOAD shim — so
//! diagnostics name `pw-v4l2` ([`PIPEWIRE_V4L2_HINT`]) when a V4L2-only app
//! reports no camera.
//!
//! A dedicated worker thread owns the PipeWire `MainLoopRc`/`ContextRc`/
//! `StreamBox` session (`Direction::Output`, `StreamFlags::DRIVER |
//! StreamFlags::MAP_BUFFERS`, SPA `EnumFormat` negotiation over YUY2/NV12/
//! RGBA). [`PipeWireOutput::submit`] copies into a pre-sized [`TripleMailbox`]
//! back slot and publishes wait-free (zero allocation after `start`, never
//! blocks on the PipeWire daemon), while the stream `process` callback pulls
//! the newest buffer latest-frame-wins (stale frames dropped).

use std::borrow::Cow;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use greencam_core::{
    FrameFormat, FrameLayout, FrameSeq, HostError, Output, OutputFrame, SinkKind, SinkState,
    TripleConsumer, TripleMailbox, TripleProducer,
};

use crate::preview::OutputDiagnostics;

use pipewire as pw;
use pipewire::context::ContextRc;
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::properties::PropertiesBox;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::param::{format_utils, ParamType};
use pipewire::spa::pod::{self, serialize::PodSerializer, Pod, Value};
use pipewire::spa::utils::{Direction, Fraction, Rectangle, SpaTypes};
use pipewire::stream::{StreamBox, StreamFlags};

/// Registered sink name for diagnostics (`OutputRouter::with_primary(_, _)`).
pub const SINK_NAME: &str = "pipewire";

/// §8.2.2 diagnostic: when a V4L2-only app reports no camera, name the
/// `pw-v4l2` shim — V4L2-only apps see the PipeWire `Video/Source` camera
/// only through PipeWire's `pw-v4l2` LD_PRELOAD shim.
pub const PIPEWIRE_V4L2_HINT: &str =
    "V4L2-only apps see the PipeWire Video/Source camera only through PipeWire's pw-v4l2 shim.";

/// `NeedsSystemInstall` remediation when the PipeWire daemon is not running.
/// The app never asks for root or installs daemons itself (§9.5 rule).
pub const PIPEWIRE_DAEMON_REMEDIATION: &str =
    "start the PipeWire daemon, e.g. `systemctl --user start pipewire`";

/// `BackendMismatch` remediation when the requested capture format is not one
/// the PipeWire `EnumFormat` can carry (spec §5.4: YUY2/NV12/RGBA only).
const PIPEWIRE_FORMAT_REMEDIATION: &str =
    "request a YUY2, NV12 or RGBA capture layout for the PipeWire sink";

/// Stream node name, also published as the `node.name` property.
const STREAM_NODE_NAME: &str = "greencam";

/// §8.1 stream node properties, verbatim: `MEDIA_TYPE = "Video"`,
/// `MEDIA_CATEGORY = "Capture"`, `MEDIA_CLASS = "Video/Source"`,
/// `MEDIA_ROLE = "Camera"` (plus node name/description, spec §5.4).
pub(crate) const STREAM_PROPERTIES: [(&str, &str); 6] = [
    ("media.type", "Video"),
    ("media.category", "Capture"),
    ("media.class", "Video/Source"),
    ("media.role", "Camera"),
    ("node.name", STREAM_NODE_NAME),
    ("node.description", "GreenCam Virtual Camera"),
];

/// Upper bound for the blocking negotiation wait at `start` (Output thread
/// only; `submit` never blocks on the daemon).
const NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(2);

/// Worker main-loop poll interval for the quit flag (teardown latency bound).
const WORKER_POLL: Duration = Duration::from_millis(20);

/// Seam-facing PipeWire backend errors, mapped by [`PipeWireOutput::start`]:
/// `DaemonMissing` → `HostError::NeedsSystemInstall`, everything else →
/// `HostError::DeviceLost` (spec §5.4, `01` §6).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PipeWireError {
    /// The PipeWire daemon is not running or unreachable (`pw_context_connect`
    /// returned NULL).
    DaemonMissing,
    /// Any other backend failure (stream creation, negotiation, timeouts).
    Other(String),
}

/// `DaemonMissing` → `NeedsSystemInstall` with the verbatim remediation;
/// every other backend failure → `DeviceLost` (spec §5.4, `01` §6).
fn pipewire_error_to_host(err: PipeWireError) -> HostError {
    match err {
        PipeWireError::DaemonMissing => HostError::NeedsSystemInstall {
            remediation: Cow::Borrowed(PIPEWIRE_DAEMON_REMEDIATION),
        },
        PipeWireError::Other(_) => HostError::DeviceLost,
    }
}

/// Maps the current UI-facing sink state back to the seam-facing error so a
/// `submit()` after a failed `start()` preserves the exact remediation string
/// (mirrors the v4l2 sink helper; `01` §6 retry states never degrade).
fn sink_state_to_host_error(state: &SinkState) -> HostError {
    match state {
        SinkState::Ready => HostError::ProducerNotConnected,
        SinkState::PermissionDenied {
            denied_by,
            remediation,
        } => HostError::PermissionDenied {
            denied_by: *denied_by,
            remediation: remediation.clone(),
        },
        SinkState::NeedsSystemInstall { remediation } => HostError::NeedsSystemInstall {
            remediation: remediation.clone(),
        },
        SinkState::DeviceBusy => HostError::DeviceBusy,
        SinkState::DeviceLost => HostError::DeviceLost,
        SinkState::ProducerNotConnected => HostError::ProducerNotConnected,
        SinkState::GpuDeviceLost => HostError::GpuDeviceLost,
    }
}

/// Internal seam isolating the PipeWire daemon/worker session from
/// [`PipeWireOutput`] so every state transition, property publication,
/// latest-frame-wins frame handoff, and daemon-missing mapping is
/// unit-testable headlessly via `MockPipeWireBackend` (spec §5.4).
#[allow(private_bounds)]
pub(crate) trait PipeWireBackend: Send {
    /// Connects to the daemon on a dedicated worker thread, creates the
    /// `Video/Source` `Camera` stream with `properties`, and negotiates
    /// YUY2/NV12/RGBA via SPA `EnumFormat`, returning the negotiated layout.
    fn start(
        &mut self,
        layout: FrameLayout,
        properties: &[(&str, &str)],
    ) -> Result<FrameLayout, PipeWireError>;

    /// Hands the mailbox consumer to the stream `process` callback, which
    /// pulls the newest published frame latest-frame-wins.
    fn attach_consumer(&mut self, consumer: TripleConsumer<PipeWireFrameBuf>);

    /// Signals the worker thread to quit and joins it. Idempotent; a no-op
    /// before a successful `start`.
    fn stop(&mut self);
}

/// One frame slot of the [`TripleMailbox`]: pre-sized bytes, sequence, and
/// `pts_ns`. Slots are allocated once at `start` (sized to the negotiated
/// layout); `submit` only ever mutates them in place.
pub(crate) struct PipeWireFrameBuf {
    pub bytes: Vec<u8>,
    pub seq: FrameSeq,
    pub pts_ns: u64,
    /// Repo zero-alloc convention: `countme` only tracks types carrying a
    /// `Count<T>` marker (like `PreviewSink` / M1's `FramePacket`).
    #[cfg(test)]
    _count: countme::Count<Self>,
}

impl core::fmt::Debug for PipeWireFrameBuf {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PipeWireFrameBuf")
            .field("seq", &self.seq)
            .field("pts_ns", &self.pts_ns)
            .field("bytes_len", &self.bytes.len())
            .finish()
    }
}

impl PipeWireFrameBuf {
    fn with_capacity(len: usize) -> Self {
        Self {
            bytes: vec![0u8; len],
            seq: FrameSeq::default(),
            pts_ns: 0,
            #[cfg(test)]
            _count: countme::Count::default(),
        }
    }
}

/// Linux PipeWire secondary virtual-camera sink (`SinkKind::VirtualCamera`,
/// named `"pipewire"`). `Output::start` negotiates the format on the worker
/// thread once; every later [`Output::submit`] is non-blocking,
/// allocation-free, and latest-frame-wins.
#[allow(private_bounds)]
#[derive(Debug)]
pub struct PipeWireOutput<B: PipeWireBackend = RealPipeWireBackend> {
    backend: B,
    state: SinkState,
    negotiated: Option<FrameLayout>,
    /// `Some` only after a successful `start`, sized to the negotiated layout.
    producer: Option<TripleProducer<PipeWireFrameBuf>>,
    frames_submitted: u64,
    last_seq: Option<FrameSeq>,
    last_pts_ns: u64,
}

#[allow(private_bounds)]
impl<B: PipeWireBackend> PipeWireOutput<B> {
    /// Injects a backend seam for headless testing (crate-internal, mirroring
    /// `V4l2LoopbackOutput::with_backend`).
    pub(crate) fn with_backend(backend: B) -> Self {
        Self {
            backend,
            state: SinkState::ProducerNotConnected,
            negotiated: None,
            producer: None,
            frames_submitted: 0,
            last_seq: None,
            last_pts_ns: 0,
        }
    }

    /// The driver-negotiated layout, or `None` before a successful `start`.
    pub fn negotiated_layout(&self) -> Option<FrameLayout> {
        self.negotiated
    }

    /// Frames successfully published to the mailbox since construction.
    pub fn frames_submitted(&self) -> u64 {
        self.frames_submitted
    }

    /// Sequence number of the most recently submitted frame, if any.
    pub fn last_seq(&self) -> Option<FrameSeq> {
        self.last_seq
    }

    /// `pts_ns` of the most recently submitted frame (`0` before the first).
    pub fn last_pts_ns(&self) -> u64 {
        self.last_pts_ns
    }

    /// Output-side diagnostics snapshot for the I/O bar and QA runner
    /// (`01` §5): carries the §8.2.2 `pw-v4l2` note.
    pub fn diagnostics(&self) -> OutputDiagnostics {
        OutputDiagnostics {
            active_sink: self.negotiated.as_ref().map(|_| SINK_NAME.to_owned()),
            negotiated_layout: self.negotiated,
            max_buffers: None,
            pw_v4l2_note: Some(PIPEWIRE_V4L2_HINT),
        }
    }

    fn start_inner(&mut self, layout: FrameLayout) -> Result<(), HostError> {
        // Only the formats the PipeWire `EnumFormat` offers are acceptable;
        // anything else is a build/config mismatch before the backend is
        // touched (`01` §6).
        match layout.format {
            FrameFormat::Yuyv | FrameFormat::Nv12 | FrameFormat::Rgba8Unorm => {}
            FrameFormat::Bgra8Unorm
            | FrameFormat::PlanarYuv420
            | FrameFormat::PlanarYuv422
            | FrameFormat::PlanarYuv444 => {
                let err = HostError::BackendMismatch {
                    remediation: Cow::Borrowed(PIPEWIRE_FORMAT_REMEDIATION),
                };
                return self.fail_start(err);
            }
        }
        let negotiated = match self.backend.start(layout, &STREAM_PROPERTIES) {
            Ok(negotiated) => negotiated,
            Err(err) => return self.fail_start(pipewire_error_to_host(err)),
        };
        // Slots are allocated once, sized to the negotiated layout; every
        // later `submit` mutates them in place (zero allocation, AM-26).
        let mailbox =
            TripleMailbox::with_init(|_| PipeWireFrameBuf::with_capacity(negotiated.byte_len()));
        let (producer, consumer) = mailbox.split();
        self.backend.attach_consumer(consumer);
        self.producer = Some(producer);
        self.negotiated = Some(negotiated);
        self.state = SinkState::Ready;
        Ok(())
    }

    fn submit_inner(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError> {
        // Mirror the v4l2 sink: a non-Ready state re-reports its exact
        // remediation, so retries after a failed `start` never degrade.
        if self.state != SinkState::Ready {
            return Err(sink_state_to_host_error(&self.state));
        }
        let Some(layout) = self.negotiated else {
            return Err(HostError::ProducerNotConnected);
        };
        if frame.layout != layout {
            // Foreign layout is a wiring bug: report it, keep `Ready`.
            return Err(HostError::DeviceLost);
        }
        if frame.bytes.len() < layout.byte_len() {
            return Err(HostError::ProducerNotConnected);
        }
        let Some(producer) = self.producer.as_mut() else {
            return Err(HostError::ProducerNotConnected);
        };
        // Latest-frame-wins: write the newest frame into the pre-sized back
        // slot and publish wait-free. The worker's `process` callback pulls
        // only the newest published buffer, so stale frames are overwritten
        // before it ever sees them; `submit` never touches the daemon.
        producer.write_with(|buf| {
            let len = buf.bytes.len();
            buf.bytes.copy_from_slice(&frame.bytes[..len]);
            buf.seq = frame.seq;
            buf.pts_ns = frame.pts_ns;
        });
        producer.publish();
        self.frames_submitted = self.frames_submitted.saturating_add(1);
        self.last_seq = Some(frame.seq);
        self.last_pts_ns = frame.pts_ns;
        Ok(())
    }

    fn fail_start(&mut self, err: HostError) -> Result<(), HostError> {
        self.state = SinkState::from(err.clone());
        Err(err)
    }
}

impl PipeWireOutput<RealPipeWireBackend> {
    /// Creates the PipeWire secondary sink. Daemon absence is only diagnosed
    /// at `start`, never here.
    pub fn new() -> Self {
        Self::with_backend(RealPipeWireBackend::default())
    }
}

impl Default for PipeWireOutput<RealPipeWireBackend> {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(private_bounds)]
impl<B: PipeWireBackend> Drop for PipeWireOutput<B> {
    fn drop(&mut self) {
        // Clean quit-channel teardown (spec §5.4): the worker thread is
        // signalled and joined, never leaked.
        self.backend.stop();
    }
}

#[allow(private_bounds)]
impl<B: PipeWireBackend> Output for PipeWireOutput<B> {
    fn kind(&self) -> SinkKind {
        SinkKind::VirtualCamera
    }

    fn state(&self) -> SinkState {
        self.state.clone()
    }

    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError> {
        // §9.1 rule 4: a panic must never cross the sink seam.
        catch_unwind(AssertUnwindSafe(|| self.start_inner(layout)))
            .unwrap_or(Err(HostError::DeviceLost))
    }

    fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError> {
        catch_unwind(AssertUnwindSafe(|| self.submit_inner(frame)))
            .unwrap_or(Err(HostError::DeviceLost))
    }
}

/// Production [`PipeWireBackend`] backed by a dedicated PipeWire
/// `MainLoopRc` worker thread (`ContextRc` + `StreamBox`), mirroring the
/// `RealV4l2OutputDevice` seam idiom.
#[derive(Debug, Default)]
pub struct RealPipeWireBackend {
    session: Option<WorkerSession>,
}

/// Live worker-thread session: quit flag, consumer handoff channel, join handle.
#[derive(Debug)]
struct WorkerSession {
    quit: Arc<AtomicBool>,
    consumer_tx: mpsc::Sender<TripleConsumer<PipeWireFrameBuf>>,
    handle: JoinHandle<Result<(), PipeWireError>>,
}

impl PipeWireBackend for RealPipeWireBackend {
    fn start(
        &mut self,
        layout: FrameLayout,
        properties: &[(&str, &str)],
    ) -> Result<FrameLayout, PipeWireError> {
        if self.session.is_some() {
            return Err(PipeWireError::Other(
                "PipeWire backend already started".to_owned(),
            ));
        }
        let quit = Arc::new(AtomicBool::new(false));
        let (result_tx, result_rx) = mpsc::channel();
        let (consumer_tx, consumer_rx) = mpsc::channel();
        let owned_properties: Vec<(String, String)> = properties
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        let worker_quit = Arc::clone(&quit);
        let handle = std::thread::Builder::new()
            .name("greencam-pipewire".to_owned())
            .spawn(move || {
                pipewire_worker(
                    layout,
                    owned_properties,
                    worker_quit,
                    result_tx,
                    consumer_rx,
                )
            })
            .map_err(|err| PipeWireError::Other(format!("spawn PipeWire worker: {err}")))?;
        self.session = Some(WorkerSession {
            quit,
            consumer_tx,
            handle,
        });

        // The negotiation wait is bounded and happens once, on the Output
        // thread at `start`; `submit` never blocks on the daemon.
        match result_rx.recv_timeout(NEGOTIATION_TIMEOUT) {
            Ok(Ok(negotiated)) => Ok(negotiated),
            Ok(Err(err)) => {
                self.teardown();
                Err(err)
            }
            Err(_) => {
                self.teardown();
                Err(PipeWireError::Other(
                    "PipeWire negotiation timed out".to_owned(),
                ))
            }
        }
    }

    fn attach_consumer(&mut self, consumer: TripleConsumer<PipeWireFrameBuf>) {
        if let Some(session) = &self.session {
            // Send failures are ignored: the worker may already be tearing
            // down, and the sink state machine reports that instead.
            let _ = session.consumer_tx.send(consumer);
        }
    }

    fn stop(&mut self) {
        self.teardown();
    }
}

impl RealPipeWireBackend {
    /// Signals the worker thread to quit and joins it. The loop polls the
    /// quit flag every [`WORKER_POLL`], so the join is bounded. Idempotent.
    fn teardown(&mut self) {
        if let Some(session) = self.session.take() {
            session.quit.store(true, Ordering::Relaxed);
            let _ = session.handle.join();
        }
    }
}

/// Sends `err` to the waiting `start` and returns it, so every worker-thread
/// failure surfaces immediately instead of burning the negotiation timeout.
fn report(
    result_tx: &mpsc::Sender<Result<FrameLayout, PipeWireError>>,
    err: PipeWireError,
) -> PipeWireError {
    let _ = result_tx.send(Err(err.clone()));
    err
}

/// Runs the dedicated PipeWire session on the worker thread. All PipeWire
/// `Rc`-based objects (`MainLoopRc`, `ContextRc`, `CoreRc`, `StreamBox`,
/// listeners) are not `Send` and stay on this thread; teardown is the quit
/// flag polled between bounded `iterate` calls.
fn pipewire_worker(
    requested: FrameLayout,
    properties: Vec<(String, String)>,
    quit: Arc<AtomicBool>,
    result_tx: mpsc::Sender<Result<FrameLayout, PipeWireError>>,
    consumer_rx: mpsc::Receiver<TripleConsumer<PipeWireFrameBuf>>,
) -> Result<(), PipeWireError> {
    pw::init();

    let mainloop = MainLoopRc::new(None).map_err(|_| {
        report(
            &result_tx,
            PipeWireError::Other("PipeWire main loop creation failed".to_owned()),
        )
    })?;
    let context = ContextRc::new(&mainloop, None).map_err(|_| {
        report(
            &result_tx,
            PipeWireError::Other("PipeWire context creation failed".to_owned()),
        )
    })?;
    // Daemon absence manifests here: `pw_context_connect` returned NULL.
    let core = match context.connect_rc(None) {
        Ok(core) => core,
        Err(_) => return Err(report(&result_tx, PipeWireError::DaemonMissing)),
    };

    let mut node_properties = PropertiesBox::new();
    for (key, value) in &properties {
        node_properties.insert(key.as_str(), value.as_str());
    }
    let stream = StreamBox::new(&core, STREAM_NODE_NAME, node_properties).map_err(|_| {
        report(
            &result_tx,
            PipeWireError::Other("PipeWire stream creation failed".to_owned()),
        )
    })?;

    let pod_values = format_params_bytes(requested).map_err(|err| report(&result_tx, err))?;
    let params_pod = Pod::from_bytes(&pod_values).ok_or_else(|| {
        report(
            &result_tx,
            PipeWireError::Other("serialized format pod was rejected".to_owned()),
        )
    })?;
    let mut params = [params_pod];
    stream
        .connect(
            Direction::Output,
            None,
            StreamFlags::DRIVER | StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(|_| {
            report(
                &result_tx,
                PipeWireError::Other("PipeWire stream connect failed".to_owned()),
            )
        })?;

    let mut negotiated = false;
    let mut consumer: Option<TripleConsumer<PipeWireFrameBuf>> = None;
    // The negotiated layout, published once by `param_changed` and read by
    // every `process` callback to describe the frame it copies (the chunk
    // metadata); `OnceLock` keeps that per-frame read allocation-free.
    let negotiated_shared = Arc::new(OnceLock::new());
    let negotiated_for_param = Arc::clone(&negotiated_shared);
    let result_tx_register = result_tx.clone();
    let _listener = stream
        .add_local_listener::<()>()
        .param_changed(move |_stream, _user_data, id, params| {
            if negotiated || id != ParamType::Format.as_raw() {
                return;
            }
            let Some(pod) = params else {
                return;
            };
            negotiated = true;
            let layout = negotiate_layout(pod);
            if let Ok(layout) = layout {
                // Published before the Ok result: once the sink is `Ready`
                // and its consumer handed over, the layout the chunk metadata
                // needs is always visible.
                let _ = negotiated_for_param.set(layout);
            }
            let _ = result_tx.send(layout);
        })
        .process(move |stream, _user_data| {
            // The handoff happens once, after `start`; until then hold the
            // last buffer so the node never publishes garbage.
            if consumer.is_none() {
                if let Ok(handed) = consumer_rx.try_recv() {
                    consumer = Some(handed);
                }
            }
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(active) = consumer.as_mut() else {
                // Re-queued on drop: hold-last-frame (black until the first).
                return;
            };
            let Some(layout) = negotiated_shared.get().copied() else {
                // No negotiated layout yet: hold the buffer, publish nothing.
                return;
            };
            // Latest-frame-wins: `try_read_with` takes only the newest
            // published snapshot; stale frames are never copied.
            active.try_read_with(|slot| {
                if let Some(data) = buffer.datas_mut().first_mut() {
                    if let Some(dst) = data.data() {
                        let (offset, stride, size) = copy_frame(dst, slot, layout);
                        // Chunk metadata: without it a PipeWire client reads
                        // an empty or stale chunk despite the payload copy.
                        let chunk = data.chunk_mut();
                        *chunk.offset_mut() = offset;
                        *chunk.stride_mut() = stride;
                        *chunk.size_mut() = size;
                    }
                }
            });
            // `buffer` drops here and PipeWire re-queues it.
        })
        .register()
        .map_err(|_| {
            report(
                &result_tx_register,
                PipeWireError::Other("PipeWire listener registration failed".to_owned()),
            )
        })?;

    while !quit.load(Ordering::Relaxed) {
        let _ = mainloop.loop_().iterate(Timeout::Finite(WORKER_POLL));
    }
    Ok(())
}

/// The process callback's per-buffer core: copies the newest frame into the
/// mapped buffer data and returns the chunk metadata `(offset, stride, size)`
/// describing it — `offset` at the frame head, the negotiated row `stride`,
/// and the copied frame `size` — so the consumer never reads an empty or
/// stale chunk. Pure over plain slices, so the headless test drives the same
/// production path the `process` callback runs per buffer.
fn copy_frame(dst: &mut [u8], slot: &PipeWireFrameBuf, layout: FrameLayout) -> (u32, i32, u32) {
    let len = dst.len().min(slot.bytes.len());
    dst[..len].copy_from_slice(&slot.bytes[..len]);
    (
        0,
        i32::try_from(layout.stride_bytes).unwrap_or(i32::MAX),
        u32::try_from(len).unwrap_or(u32::MAX),
    )
}

/// Builds the SPA `EnumFormat` params pod offered at connect: Video/Raw,
/// YUY2 (default) → NV12 → RGBA, the requested size fixed, 0–60 fps
/// (spec §5.4).
fn format_params_bytes(requested: FrameLayout) -> Result<Vec<u8>, PipeWireError> {
    let obj = pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::YUY2,
            VideoFormat::NV12,
            VideoFormat::RGBA
        ),
        pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: requested.width,
                height: requested.height
            },
            Rectangle {
                width: requested.width,
                height: requested.height
            },
            Rectangle {
                width: requested.width,
                height: requested.height
            }
        ),
        pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 30, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction { num: 60, denom: 1 }
        ),
    );
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(obj))
        .map_err(|_| PipeWireError::Other("format pod serialization failed".to_owned()))
        .map(|(bytes, _)| bytes.into_inner())
}

/// Parses the driver's negotiated `EnumFormat` pod into a [`FrameLayout`];
/// only YUY2, NV12 and RGBA are acceptable (spec §5.4).
fn negotiate_layout(pod: &Pod) -> Result<FrameLayout, PipeWireError> {
    let (media_type, media_subtype) = format_utils::parse_format(pod)
        .map_err(|_| PipeWireError::Other("format pod parse failed".to_owned()))?;
    if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
        return Err(PipeWireError::Other(
            "stream negotiated a non-raw-video format".to_owned(),
        ));
    }
    let mut info = VideoInfoRaw::new();
    info.parse(pod)
        .map_err(|_| PipeWireError::Other("video info parse failed".to_owned()))?;
    let size = info.size();
    let format = match info.format() {
        VideoFormat::YUY2 => FrameFormat::Yuyv,
        VideoFormat::NV12 => FrameFormat::Nv12,
        VideoFormat::RGBA => FrameFormat::Rgba8Unorm,
        _ => {
            return Err(PipeWireError::Other(
                "negotiated video format is not YUY2/NV12/RGBA".to_owned(),
            ));
        }
    };
    let stride_bytes = match format {
        FrameFormat::Yuyv => size.width.saturating_mul(2),
        FrameFormat::Nv12 => size.width,
        FrameFormat::Rgba8Unorm => size.width.saturating_mul(4),
        FrameFormat::Bgra8Unorm => 0,
        // Unreachable here (negotiation only yields YUY2/NV12/RGBA); luma stride if ever hit.
        FrameFormat::PlanarYuv420 | FrameFormat::PlanarYuv422 | FrameFormat::PlanarYuv444 => {
            size.width
        }
    };
    Ok(FrameLayout {
        width: size.width,
        height: size.height,
        stride_bytes,
        format,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use greencam_core::FrameFormat;

    use crate::preview::test_lock::lock_tests;
    use crate::preview::OutputRouter;

    use super::*;

    const YUYV_640X480: FrameLayout = FrameLayout {
        width: 640,
        height: 480,
        stride_bytes: 1280,
        format: FrameFormat::Yuyv,
    };
    const NV12_640X480: FrameLayout = FrameLayout {
        width: 640,
        height: 480,
        stride_bytes: 640,
        format: FrameFormat::Nv12,
    };

    /// Small layouts for the process-callback metadata test: 8x4 YUYV is
    /// 64 B at stride 16; 8x4 NV12 is 48 B at stride 8 (luma + half-height
    /// chroma planes, [`FrameLayout::byte_len`]).
    const META_YUYV_8X4: FrameLayout = FrameLayout {
        width: 8,
        height: 4,
        stride_bytes: 16,
        format: FrameFormat::Yuyv,
    };
    const META_NV12_8X4: FrameLayout = FrameLayout {
        width: 8,
        height: 4,
        stride_bytes: 8,
        format: FrameFormat::Nv12,
    };

    /// Headless [`PipeWireBackend`] double: configurable start outcome,
    /// recorded stream properties, captured mailbox consumer, and observed
    /// lifecycle calls (spec §5.4).
    struct MockPipeWireBackend {
        /// Returned by `start` instead of the negotiated default.
        start_error: Option<PipeWireError>,
        /// Panics instead of answering `start` (catch_unwind test).
        panic_on_start: bool,
        /// Stream properties recorded from `start`.
        properties: Vec<(String, String)>,
        /// Mailbox consumer handed over by `attach_consumer`.
        consumer: Option<TripleConsumer<PipeWireFrameBuf>>,
        /// Shared so the drop-teardown test can observe `stop` after the sink.
        stop_calls: Arc<AtomicU32>,
        /// Shared so the QA-wiring test can observe exactly one `start`.
        start_calls: Arc<AtomicU32>,
    }

    impl Default for MockPipeWireBackend {
        fn default() -> Self {
            Self {
                start_error: None,
                panic_on_start: false,
                properties: Vec::new(),
                consumer: None,
                stop_calls: Arc::new(AtomicU32::new(0)),
                start_calls: Arc::new(AtomicU32::new(0)),
            }
        }
    }

    impl PipeWireBackend for MockPipeWireBackend {
        fn start(
            &mut self,
            layout: FrameLayout,
            properties: &[(&str, &str)],
        ) -> Result<FrameLayout, PipeWireError> {
            self.start_calls.fetch_add(1, Ordering::Relaxed);
            self.properties = properties
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect();
            if self.panic_on_start {
                panic!("simulated backend panic during connect");
            }
            if let Some(err) = &self.start_error {
                return Err(err.clone());
            }
            // Default negotiation: the Enum default (requested format) at the
            // minimum row stride.
            Ok(FrameLayout {
                stride_bytes: u32::try_from(layout.format.min_row_bytes(layout.width))
                    .expect("row bytes fit u32"),
                ..layout
            })
        }

        fn attach_consumer(&mut self, consumer: TripleConsumer<PipeWireFrameBuf>) {
            self.consumer = Some(consumer);
        }

        fn stop(&mut self) {
            self.stop_calls.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn frame_bytes(len: usize, fill: u8) -> Vec<u8> {
        vec![fill; len]
    }

    /// Builds an [`OutputFrame`] borrowing `bytes` (test-owned backing store).
    fn frame<'a>(layout: FrameLayout, seq: u64, pts_ns: u64, bytes: &'a [u8]) -> OutputFrame<'a> {
        OutputFrame {
            seq: FrameSeq(seq),
            pts_ns,
            layout,
            bytes,
        }
    }

    /// Pulls the newest published slot from the mock's consumer, recording the
    /// slot's byte capacity (a changed capacity would mean `submit` reallocated).
    fn pull_latest(backend: &mut MockPipeWireBackend) -> Option<(u64, u64, usize)> {
        backend
            .consumer
            .as_mut()?
            .try_read_with(|buf| (buf.seq.raw(), buf.pts_ns, buf.bytes.capacity()))
    }

    /// Criterion (a): the stream properties published at `start` match design
    /// doc §8.1 verbatim (`Video/Source`, `Camera`).
    #[test]
    fn stream_properties_match_design_doc_8_1_verbatim() {
        let _guard = lock_tests();
        let mut out = PipeWireOutput::with_backend(MockPipeWireBackend::default());
        assert_eq!(out.kind(), SinkKind::VirtualCamera);
        assert_eq!(SINK_NAME, "pipewire");
        out.start(YUYV_640X480).expect("start should succeed");
        let expected = vec![
            ("media.type".to_owned(), "Video".to_owned()),
            ("media.category".to_owned(), "Capture".to_owned()),
            ("media.class".to_owned(), "Video/Source".to_owned()),
            ("media.role".to_owned(), "Camera".to_owned()),
            ("node.name".to_owned(), "greencam".to_owned()),
            (
                "node.description".to_owned(),
                "GreenCam Virtual Camera".to_owned(),
            ),
        ];
        assert_eq!(out.backend.properties, expected);
    }

    /// Criterion (b): `Output::submit()` uses the latest-frame-wins
    /// `TripleMailbox` without blocking or allocating.
    #[test]
    fn submit_is_latest_frame_wins_nonblocking_and_zero_alloc() {
        let _guard = lock_tests();
        countme::enable(true);
        let mut out = PipeWireOutput::with_backend(MockPipeWireBackend::default());
        out.start(YUYV_640X480).expect("start");

        // The mailbox slots exist from `start`: exactly three countme tokens.
        let baseline = countme::get::<PipeWireFrameBuf>();
        assert_eq!(baseline.live, 3, "three pre-sized mailbox slots");
        let len = YUYV_640X480.byte_len();
        let capacity_before = pull_latest(&mut out.backend)
            .map_or(len, |(_, _, capacity)| capacity)
            .max(len);

        // 300 submits with the consumer never pulling: publish is wait-free,
        // so every submit returns Ok immediately (never blocks on the daemon).
        let bytes = frame_bytes(len, 0xAB);
        for seq in 0..300u64 {
            out.submit(frame(YUYV_640X480, seq, seq * 33, &bytes))
                .expect("submit must never block");
        }
        assert_eq!(out.frames_submitted(), 300);
        assert_eq!(out.last_seq(), Some(FrameSeq(299)));
        assert_eq!(out.last_pts_ns(), 299 * 33);

        // Zero allocation: no new mailbox slots created during submit ...
        let after = countme::get::<PipeWireFrameBuf>();
        assert_eq!(
            after.total - baseline.total,
            0,
            "submit must allocate zero PipeWireFrameBuf slots"
        );
        assert_eq!(after.live, baseline.live);
        // ... and the pre-sized slots were never reallocated.
        let (seq, pts_ns, capacity_after) = pull_latest(&mut out.backend).expect("latest frame");
        assert_eq!(
            seq, 299,
            "latest-frame-wins: only the newest frame survives"
        );
        assert_eq!(pts_ns, 299 * 33);
        assert_eq!(capacity_after, capacity_before, "mailbox slot reallocated");
    }

    /// Criterion (c): daemon-missing maps cleanly to
    /// `HostError::NeedsSystemInstall` with the verbatim remediation, and
    /// later submits keep reporting it; other backend failures map to
    /// `HostError::DeviceLost`.
    #[test]
    fn daemon_missing_maps_to_needs_system_install() {
        let _guard = lock_tests();
        let mut out = PipeWireOutput::with_backend(MockPipeWireBackend {
            start_error: Some(PipeWireError::DaemonMissing),
            ..Default::default()
        });
        let err = out.start(YUYV_640X480).unwrap_err();
        assert_eq!(
            err,
            HostError::NeedsSystemInstall {
                remediation: Cow::Borrowed(PIPEWIRE_DAEMON_REMEDIATION),
            }
        );
        assert_eq!(
            out.state(),
            SinkState::NeedsSystemInstall {
                remediation: Cow::Borrowed(PIPEWIRE_DAEMON_REMEDIATION),
            }
        );
        // Later submits keep reporting the exact same verbatim remediation.
        let bytes = frame_bytes(YUYV_640X480.byte_len(), 0);
        assert_eq!(
            out.submit(frame(YUYV_640X480, 0, 0, &bytes)).unwrap_err(),
            HostError::NeedsSystemInstall {
                remediation: Cow::Borrowed(PIPEWIRE_DAEMON_REMEDIATION),
            }
        );
    }

    /// Criterion (c), other branch: a non-daemon backend failure maps to
    /// `HostError::DeviceLost` and the state follows.
    #[test]
    fn other_backend_failures_map_to_device_lost() {
        let _guard = lock_tests();
        let mut out = PipeWireOutput::with_backend(MockPipeWireBackend {
            start_error: Some(PipeWireError::Other("connect failed".to_owned())),
            ..Default::default()
        });
        assert_eq!(out.start(YUYV_640X480).unwrap_err(), HostError::DeviceLost);
        assert_eq!(out.state(), SinkState::DeviceLost);
    }

    /// Criterion (d): `OutputDiagnostics` carries the §8.2.2 `pw-v4l2` note.
    #[test]
    fn output_diagnostics_carries_pw_v4l2_note() {
        let _guard = lock_tests();
        assert_eq!(
            PIPEWIRE_V4L2_HINT,
            "V4L2-only apps see the PipeWire Video/Source camera only through \
             PipeWire's pw-v4l2 shim."
        );
        let mut out = PipeWireOutput::with_backend(MockPipeWireBackend::default());
        // Before start: no active sink, but the static hint is still carried.
        let diag = out.diagnostics();
        assert_eq!(diag.active_sink, None);
        assert_eq!(diag.pw_v4l2_note, Some(PIPEWIRE_V4L2_HINT));
        assert_eq!(diag.negotiated_layout, None);
        assert_eq!(diag.max_buffers, None);
        out.start(YUYV_640X480).expect("start");
        let diag = out.diagnostics();
        assert_eq!(diag.active_sink.as_deref(), Some("pipewire"));
        assert_eq!(diag.pw_v4l2_note, Some(PIPEWIRE_V4L2_HINT));
        assert_eq!(diag.negotiated_layout, Some(YUYV_640X480));
        assert_eq!(diag.max_buffers, None);
    }

    /// `submit` before `start` reports `ProducerNotConnected` (`01` §6 retry
    /// state, never a degrade trigger).
    #[test]
    fn submit_before_start_reports_producer_not_connected() {
        let _guard = lock_tests();
        let mut out = PipeWireOutput::with_backend(MockPipeWireBackend::default());
        let bytes = frame_bytes(YUYV_640X480.byte_len(), 0);
        assert_eq!(
            out.submit(frame(YUYV_640X480, 1, 0, &bytes)).unwrap_err(),
            HostError::ProducerNotConnected
        );
        assert_eq!(out.state(), SinkState::ProducerNotConnected);
    }

    /// Layout and length validation mirror the v4l2 sink seam: a foreign
    /// layout is a wiring bug (`DeviceLost`, state stays `Ready`); a short
    /// frame is `ProducerNotConnected`.
    #[test]
    fn submit_validates_layout_and_length() {
        let _guard = lock_tests();
        let mut out = PipeWireOutput::with_backend(MockPipeWireBackend::default());
        out.start(YUYV_640X480).expect("start");
        let nv12_bytes = frame_bytes(NV12_640X480.byte_len(), 0);
        assert_eq!(
            out.submit(frame(NV12_640X480, 1, 0, &nv12_bytes))
                .unwrap_err(),
            HostError::DeviceLost
        );
        assert_eq!(out.state(), SinkState::Ready);
        let short = frame_bytes(16, 0);
        assert_eq!(
            out.submit(frame(YUYV_640X480, 2, 0, &short)).unwrap_err(),
            HostError::ProducerNotConnected
        );
        assert_eq!(out.frames_submitted(), 0);
    }

    /// Formats the PipeWire sink cannot enumerate are rejected as a config
    /// mismatch before the backend is touched (`01` §6).
    #[test]
    fn unsupported_output_layout_is_rejected() {
        let _guard = lock_tests();
        let bgra = FrameLayout {
            width: 640,
            height: 480,
            stride_bytes: 2560,
            format: FrameFormat::Bgra8Unorm,
        };
        let mut out = PipeWireOutput::with_backend(MockPipeWireBackend::default());
        assert!(matches!(
            out.start(bgra).unwrap_err(),
            HostError::BackendMismatch { .. }
        ));
        assert!(out.backend.properties.is_empty());
    }

    /// §9.1 rule 4: backend panics never cross the sink seam.
    #[test]
    fn backend_panics_never_cross_the_sink_seam() {
        let _guard = lock_tests();
        let mut out = PipeWireOutput::with_backend(MockPipeWireBackend {
            panic_on_start: true,
            ..Default::default()
        });
        assert_eq!(out.start(YUYV_640X480).unwrap_err(), HostError::DeviceLost);
    }

    /// Dropping the sink tears the worker down through the quit channel
    /// (spec §5.4): `stop` runs exactly once.
    #[test]
    fn drop_stops_the_backend_once() {
        let _guard = lock_tests();
        let mock = MockPipeWireBackend::default();
        let stop_calls = Arc::clone(&mock.stop_calls);
        let mut out = PipeWireOutput::with_backend(mock);
        out.start(YUYV_640X480).expect("start");
        drop(out);
        assert_eq!(stop_calls.load(Ordering::Relaxed), 1);
    }

    /// M3 review P1: the production `process` callback must copy the frame
    /// AND describe it via the chunk offset/stride/size — without the chunk
    /// metadata a PipeWire client reads an empty or stale chunk despite the
    /// payload copy. Headless: drives [`copy_frame`], the same core the
    /// callback runs per buffer (no daemon, no PipeWire).
    #[test]
    fn process_callback_copies_frame_and_sets_chunk_metadata() {
        let _guard = lock_tests();

        // YUYV 8x4: every mapped byte carries the submitted frame, and the
        // chunk describes offset 0, the negotiated stride, and the whole frame.
        let mut slot = PipeWireFrameBuf::with_capacity(META_YUYV_8X4.byte_len());
        for byte in slot.bytes.iter_mut() {
            *byte = 0xAB;
        }
        let mut dst = [0u8; 64];
        let (offset, stride, size) = copy_frame(&mut dst, &slot, META_YUYV_8X4);
        assert!(
            dst.iter().all(|&byte| byte == 0xAB),
            "the frame bytes are copied into the mapped buffer"
        );
        assert_eq!(offset, 0, "chunk starts at the frame head");
        assert_eq!(stride, 16, "chunk stride is the negotiated bytesperline");
        assert_eq!(size, 64, "chunk size is the whole frame");
        assert_eq!(
            size as usize,
            META_YUYV_8X4.byte_len(),
            "size matches the layout"
        );
        assert!(
            stride as usize >= META_YUYV_8X4.format.min_row_bytes(META_YUYV_8X4.width),
            "stride covers one row of pixels"
        );

        // NV12 8x4: the chunk size covers both planes (luma 32 B + chroma
        // 16 B) at the luma stride — never inherited from the stale chunk.
        let mut nv12_slot = PipeWireFrameBuf::with_capacity(META_NV12_8X4.byte_len());
        for byte in nv12_slot.bytes.iter_mut() {
            *byte = 0xCD;
        }
        let mut nv12_dst = [0u8; 48];
        let (nv12_offset, nv12_stride, nv12_size) =
            copy_frame(&mut nv12_dst, &nv12_slot, META_NV12_8X4);
        assert!(
            nv12_dst.iter().all(|&byte| byte == 0xCD),
            "the NV12 frame bytes are copied into the mapped buffer"
        );
        assert_eq!(nv12_offset, 0);
        assert_eq!(nv12_stride, 8, "NV12 chunk stride is the luma plane stride");
        assert_eq!(nv12_size, 48);
        assert_eq!(
            nv12_size as usize,
            META_NV12_8X4.byte_len(),
            "NV12 chunk size covers both planes"
        );
    }

    /// M3 review P1 (`m3_vcam_qa` wiring): the runner starts the sink once to
    /// read the driver-negotiated layout (AM-33), then hands it to the router.
    /// The router must not re-start a `Ready` primary — the real backend
    /// rejects a second start, which would flip a healthy PipeWire sink to
    /// `DeviceLost` and degrade the ladder. Exactly one start call.
    #[test]
    fn qa_wiring_starts_the_pipewire_sink_exactly_once() {
        let _guard = lock_tests();
        let mock = MockPipeWireBackend::default();
        let start_calls = Arc::clone(&mock.start_calls);
        let mut sink = PipeWireOutput::with_backend(mock);
        sink.start(YUYV_640X480).expect("first start");
        let mut router = OutputRouter::with_primary(Box::new(sink), "pipewire");
        router.start(YUYV_640X480);
        assert_eq!(
            start_calls.load(Ordering::Relaxed),
            1,
            "the sink must be started exactly once by the whole wiring"
        );
        assert_eq!(router.active_sink(), Some("pipewire"));
        assert_eq!(router.primary_state(), Some(SinkState::Ready));
        assert_eq!(router.degraded_state(), None);
        // Frames flow through the router without degrading the ladder.
        let bytes = frame_bytes(YUYV_640X480.byte_len(), 0);
        router
            .submit(frame(YUYV_640X480, 0, 0, &bytes))
            .expect("router submit");
        assert_eq!(router.degraded_state(), None);
        assert_eq!(router.preview().frames_submitted(), 1);
    }
}
