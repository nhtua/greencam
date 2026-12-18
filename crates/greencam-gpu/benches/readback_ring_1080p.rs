//! M3 4-slot readback ring criterion bench (plan §4 Task 10,
//! `06-roadmap.md` §4, spec §7): the full M3 output-stage pipeline at 1080p
//! YUYV — composited source → `pack_yuyv` dispatch → scratch→`MAP_READ` slot
//! copy → one submit → map publish → `OutputReadbackReader` zero-copy
//! consume. Prints the `StageHistogram` median and p95 alongside the
//! criterion results and the wgpu adapter info against the M3 output target
//! (`OUTPUT_TARGET_NS` = 1.0 ms median AND p95, `greencam_core::budget`).
//!
//! The source texture stands in for the composite stage — composite timing is
//! measured by `composite_5layers_1080p` / `render_loop_alloc`, not here.
//! This bench times exactly the output stage `RenderEngine::render_frame`
//! drives: one encoder, one submit, non-blocking pump, latest-frame-wins
//! consume (mirrors the isolated pack probe of `system_gate_framework_p95`).
//!
//! Zero per-frame allocation: the ring, scratch, 4 slot buffers, pack
//! pipelines, pack-pass source cache, and map signals are all built once at
//! `configure`; the measured loop only creates the per-frame `CommandEncoder`
//! (a wgpu requirement the production loop shares) and asserts zero skipped
//! readbacks. Software-adapter (`Cpu` device type) numbers are non-gate per
//! `06-roadmap.md` §4; the bench prints the adapter and labels gate
//! eligibility explicitly.

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{criterion_group, criterion_main, Criterion};
use greencam_core::budget::{FRAME_PERIOD_60HZ_NS, OUTPUT_TARGET_NS};
use greencam_core::{
    FrameFormat, FrameLayout, FrameSeq, StageHistogram, StageSummary, YuvColorSpace,
};
use greencam_gpu::output::{OutputReadbackReader, OutputReadbackRing, RingConfig};
use greencam_gpu::{create_camera_base_texture, GpuContext};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const WARMUP_FRAMES: usize = 10;
const HIST_FRAMES: usize = 300;
/// Bound on pump iterations before a frame is declared stalled. Cooperative
/// yields only (no timed sleeps): a timed sleep would quantize the measured
/// publish latency, which is exactly what this bench reports.
const PUMP_ATTEMPTS: u32 = 5_000;
/// Sustained-phase bounds. On RADV/GFX1201 a map completion after a 4 MB
/// copy can exceed this bench's 5,000-pump budget (diagnostic 2026-12-18:
/// up to ~3,000 strict polls for one copy, with a tail past the budget; a
/// lone `MapPending` slot, clean mailbox — see M3 PR report gap list). The
/// window stays far above the 300-frame gate histogram, and [`MAX_ENV_STALLS`]
/// bounds how many environmental stalls the run tolerates before declaring
/// a real fault.
const SUSTAINED_SAMPLE_MS: u64 = 50;
const MAX_ENV_STALLS: usize = 3;

/// Outcome of one output-stage frame cycle.
enum CycleOutcome {
    /// A frame was packed, published, and consumed.
    Consumed(usize),
    /// Environmental map-completion latency exceeded the pump budget and
    /// stalled the frame; the ring continues on the remaining slots (tolerated
    /// up to [`MAX_ENV_STALLS`]).
    EnvStall,
}

fn elapsed_ns(start: Instant) -> u32 {
    start.elapsed().as_nanos().min(u128::from(u32::MAX)) as u32
}

/// Prints adapter identity and returns whether this run gates the M3 output
/// target (`06-roadmap.md` §4: software-adapter numbers are non-gate).
fn print_adapter(tag: &str, ctx: &GpuContext) -> bool {
    let info = ctx.adapter_info();
    let hardware = !matches!(info.device_type, wgpu::DeviceType::Cpu);
    println!(
        "[{tag}] adapter: {} ({:?}, device_type={:?}) — {} the {:.1} ms output gate",
        info.name,
        info.backend,
        info.device_type,
        if hardware {
            "gates"
        } else {
            "does NOT gate (software fallback; non-gate per 06-roadmap §4)"
        },
        OUTPUT_TARGET_NS as f64 / 1_000_000.0,
    );
    hardware
}

/// Gate verdict label for the printed summary (static — no allocation).
fn verdict(hardware: bool, summary: StageSummary) -> &'static str {
    if !hardware {
        "non-gate (software adapter)"
    } else if u64::from(summary.p95_ns) <= OUTPUT_TARGET_NS {
        "PASS"
    } else {
        "OVER"
    }
}

struct RingBench {
    ctx: GpuContext,
    ring: OutputReadbackRing,
    reader: OutputReadbackReader,
    source: wgpu::Texture,
    layout: FrameLayout,
    seq: u64,
    /// Last successfully consumed seq (stall diagnostics only).
    last_consumed: u64,
    /// Environmental stalls tolerated so far in the sustained phase.
    env_stalls: usize,
}

impl RingBench {
    fn new() -> Self {
        let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
        let layout = FrameLayout {
            width: WIDTH,
            height: HEIGHT,
            // 1080p YUYV driver bytesperline: width * 2 (4-byte aligned).
            stride_bytes: WIDTH * 2,
            format: FrameFormat::Yuyv,
        };
        let color = YuvColorSpace::for_raw_yuv(HEIGHT);
        let (ring, reader) =
            OutputReadbackRing::configure(ctx.device(), &RingConfig::new(layout, color))
                .expect("readback ring configure");
        let source = create_camera_base_texture(ctx.device(), WIDTH, HEIGHT);
        Self {
            ctx,
            ring,
            reader,
            source,
            layout,
            seq: 0,
            last_consumed: 0,
            env_stalls: 0,
        }
    }

    /// One full output-stage frame: pack + copy encode, single submit, map
    /// publish pump, and zero-copy reader consume. Returns [`CycleOutcome`];
    /// a lone `MapPending` stall with a clean mailbox is the environmental
    /// map-completion-latency signature and is tolerated up to
    /// [`MAX_ENV_STALLS`], while any other stall pattern panics (genuine
    /// ring fault — never silently swallowed).
    fn frame_cycle(&mut self) -> CycleOutcome {
        let device = self.ctx.device();
        let queue = self.ctx.queue();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("bench-readback-encoder"),
        });
        self.seq += 1;
        let claimed = self.ring.encode_pack_and_copy(
            device,
            queue,
            &mut encoder,
            &self.source,
            FrameSeq(self.seq),
            self.seq * FRAME_PERIOD_60HZ_NS,
        );
        queue.submit([encoder.finish()]);
        if let Some(slot) = claimed {
            self.ring.mark_copy_submitted(slot);
        }
        for attempt in 0..PUMP_ATTEMPTS {
            self.ring.poll_and_publish(device);
            if let Some(len) = self.reader.try_consume(|frame| {
                self.last_consumed = frame.seq.raw();
                black_box(frame.bytes.len())
            }) {
                return CycleOutcome::Consumed(len);
            }
            if attempt % 64 == 0 {
                std::thread::yield_now();
            }
        }
        let (dump, environmental) = self.ring.stall_dump();
        eprintln!(
            "[readback_ring_1080p] STALL seq={} last_consumed={} — {dump}",
            self.seq, self.last_consumed
        );
        if environmental && self.env_stalls < MAX_ENV_STALLS {
            self.env_stalls += 1;
            eprintln!(
                "[readback_ring_1080p] WARNING: environmental map stall {} of {} — RADV map completion exceeded the 5,000-pump budget (lone MapPending slot, clean mailbox); continuing on the remaining slots",
                self.env_stalls, MAX_ENV_STALLS
            );
            return CycleOutcome::EnvStall;
        }
        panic!(
            "readback frame {} never published (headless stall): {dump} (environmental={environmental}, env_stalls={}/{MAX_ENV_STALLS})",
            self.seq,
            MAX_ENV_STALLS
        );
    }
}

fn bench_readback_ring_1080p(c: &mut Criterion) {
    let mut bench = RingBench::new();
    let hardware = print_adapter("readback_ring_1080p", &bench.ctx);

    for _ in 0..WARMUP_FRAMES {
        bench.frame_cycle();
    }

    let mut hist = StageHistogram::new();
    for _ in 0..HIST_FRAMES {
        let start = Instant::now();
        bench.frame_cycle();
        hist.record_ns(elapsed_ns(start));
    }
    assert_eq!(
        bench.ring.skipped_readbacks(),
        0,
        "steady-state readback must never skip (depth gate or mailbox full)"
    );
    let summary = hist.summary().expect("readback histogram summary");
    println!(
        "[readback_ring_1080p] pack+copy+readback cycle ({} frames, {}x{} YUYV {} B/frame): median_ns={} ({:.3} ms), p95_ns={} ({:.3} ms) [{}]",
        summary.count,
        WIDTH,
        HEIGHT,
        bench.layout.byte_len(),
        summary.median_ns,
        f64::from(summary.median_ns) / 1_000_000.0,
        summary.p95_ns,
        f64::from(summary.p95_ns) / 1_000_000.0,
        verdict(hardware, summary),
    );

    // Bounded sustained window (~7k frames total at 10 samples x 50 ms, far
    // above the 300-frame gate histogram): long criterion defaults used to run
    // 30k-180k frames, which maximized exposure to the environmental
    // RADV map-completion tail without adding gate information (see the
    // SUSTAINED_SAMPLE_MS doc above).
    let mut group = c.benchmark_group("readback_ring_1080p");
    group.warm_up_time(Duration::from_millis(SUSTAINED_SAMPLE_MS));
    group.measurement_time(Duration::from_millis(SUSTAINED_SAMPLE_MS));
    group.bench_function("readback_ring_cycle_1080p", |b| {
        b.iter(|| match bench.frame_cycle() {
            CycleOutcome::Consumed(len) => black_box(len),
            CycleOutcome::EnvStall => black_box(0),
        });
    });
    group.finish();
    if bench.env_stalls > 0 {
        println!(
            "[readback_ring_1080p] WARNING: {} environmental map stall(s) in the sustained phase — RADV map-completion latency exceeded the 5,000-pump budget under sustained churn (up to ~3,000 strict polls per copy observed, tail past the budget); measurements remain valid on the remaining slots. Recorded as an environment gap for the M3 PR report.",
            bench.env_stalls
        );
    }
}

criterion_group!(benches, bench_readback_ring_1080p);
criterion_main!(benches);
