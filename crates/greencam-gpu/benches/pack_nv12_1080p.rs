//! M3 `pack_nv12` criterion bench (plan §4 Task 10, `06-roadmap.md` §4,
//! `04` §11): 1080p RGBA8 → NV12 pack timing — the two-dispatch path
//! (`pack_nv12_y` luma plane, then `pack_nv12_uv` chroma plane in one
//! `PackPass::encode`). Prints the `StageHistogram` median and p95 alongside
//! the criterion results and the wgpu adapter info against the M3 output
//! target (`OUTPUT_TARGET_NS` = 1.0 ms median AND p95, `greencam_core::budget`).
//!
//! Methodology mirrors M1 `unpack_1080p`: every GPU resource (pack pipelines,
//! the GPU-only `STORAGE | COPY_SRC` scratch, the composited source texture,
//! and the pre-bound `PackPass`) is built once off the hot path; the measured
//! window covers `PackPass::encode` (both dispatches) + one `Queue::submit` +
//! completion wait. The source texture stands in for the composite stage —
//! composite timing is measured by `composite_5layers_1080p` /
//! `render_loop_alloc`, not here.
//!
//! Software-adapter (`Cpu` device type) numbers are non-gate per
//! `06-roadmap.md` §4; the bench prints the adapter and labels gate
//! eligibility explicitly. Zero per-frame allocation: only the per-frame
//! `CommandEncoder` is created in the loop (a wgpu requirement the production
//! render loop shares).

use std::hint::black_box;
use std::time::Instant;

use criterion::{criterion_group, criterion_main, Criterion};
use greencam_core::budget::OUTPUT_TARGET_NS;
use greencam_core::{FrameFormat, FrameLayout, StageHistogram, StageSummary, YuvColorSpace};
use greencam_gpu::output::{PackPass, PackPipelines, PackUniforms};
use greencam_gpu::{align_copy_bytes, create_camera_base_texture, GpuContext};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const WARMUP_FRAMES: usize = 10;
const HIST_FRAMES: usize = 300;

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

struct PackResources {
    ctx: GpuContext,
    pipelines: PackPipelines,
    scratch: wgpu::Buffer,
    source: wgpu::Texture,
    pack_pass: PackPass,
    layout: FrameLayout,
    uniforms: PackUniforms,
}

impl PackResources {
    fn new() -> Self {
        let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
        let device = ctx.device();
        let layout = FrameLayout {
            width: WIDTH,
            height: HEIGHT,
            // 1080p NV12 Y-plane stride: width bytes (4-byte aligned); the
            // UV plane shares the stride at `uv_offset = stride * height`.
            stride_bytes: WIDTH,
            format: FrameFormat::Nv12,
        };
        let color = YuvColorSpace::for_raw_yuv(HEIGHT);
        let uniforms =
            PackUniforms::for_format(layout, color, None).expect("1080p NV12 pack uniforms");
        let pipelines = PackPipelines::new(device);
        let scratch = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bench-pack-scratch"),
            size: align_copy_bytes(layout.byte_len()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let source = create_camera_base_texture(device, WIDTH, HEIGHT);
        let pack_pass = PackPass::new(device, &pipelines, &source, &scratch);
        Self {
            ctx,
            pipelines,
            scratch,
            source,
            pack_pass,
            layout,
            uniforms,
        }
    }

    /// Encodes both NV12 pack dispatches (Y plane, then UV plane), submits,
    /// and waits for completion.
    fn dispatch_and_wait(&self) {
        let device = self.ctx.device();
        let queue = self.ctx.queue();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("bench-pack-encoder"),
        });
        self.pack_pass.encode(
            queue,
            &mut encoder,
            &self.pipelines,
            self.layout,
            &self.uniforms,
        );
        queue.submit([encoder.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        black_box(&self.source);
        black_box(&self.scratch);
    }
}

fn bench_pack_nv12_1080p(c: &mut Criterion) {
    let res = PackResources::new();
    let hardware = print_adapter("pack_nv12_1080p", &res.ctx);

    for _ in 0..WARMUP_FRAMES {
        res.dispatch_and_wait();
    }

    let mut hist = StageHistogram::new();
    for _ in 0..HIST_FRAMES {
        let start = Instant::now();
        res.dispatch_and_wait();
        hist.record_ns(elapsed_ns(start));
    }
    let summary = hist.summary().expect("pack histogram summary");
    println!(
        "[pack_nv12_1080p] pack dispatch, 2 passes Y+UV ({} frames, {}x{} NV12 {} B/frame): median_ns={} ({:.3} ms), p95_ns={} ({:.3} ms) [{}]",
        summary.count,
        WIDTH,
        HEIGHT,
        res.layout.byte_len(),
        summary.median_ns,
        f64::from(summary.median_ns) / 1_000_000.0,
        summary.p95_ns,
        f64::from(summary.p95_ns) / 1_000_000.0,
        verdict(hardware, summary),
    );

    let mut group = c.benchmark_group("pack_nv12_1080p");
    group.bench_function("pack_nv12_dispatch_1080p", |b| {
        b.iter(|| res.dispatch_and_wait());
    });
    group.finish();
}

criterion_group!(benches, bench_pack_nv12_1080p);
criterion_main!(benches);
