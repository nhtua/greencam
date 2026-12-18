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
use std::time::Instant;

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
        }
    }

    /// One full output-stage frame: pack + copy encode, single submit, map
    /// publish pump, and zero-copy reader consume. Returns the consumed
    /// frame byte length; panics if the ring never publishes (headless stall).
    fn frame_cycle(&mut self) -> usize {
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
            if let Some(len) = self.reader.try_consume(|frame| frame.bytes.len()) {
                black_box(len);
                return len;
            }
            if attempt % 64 == 0 {
                std::thread::yield_now();
            }
        }
        panic!(
            "readback frame {} never published (headless stall)",
            self.seq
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

    let mut group = c.benchmark_group("readback_ring_1080p");
    group.bench_function("readback_ring_cycle_1080p", |b| {
        b.iter(|| bench.frame_cycle());
    });
    group.finish();
}

criterion_group!(benches, bench_readback_ring_1080p);
criterion_main!(benches);
