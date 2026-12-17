use std::hint::black_box;
use std::time::Instant;

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion};
use greencam_core::{FrameFormat, FrameLayout, StageHistogram, YuvColorSpace};
use greencam_gpu::{
    align_copy_bytes, create_camera_base_texture, GpuContext, UnpackInputFormat, UnpackPass,
    UnpackPipelines, UnpackUniforms,
};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const WARMUP_FRAMES: usize = 10;
const HIST_FRAMES: usize = 300;

fn make_synthetic_frame(input: UnpackInputFormat) -> (FrameLayout, YuvColorSpace, Vec<u8>) {
    match input {
        UnpackInputFormat::Yuyv => {
            let layout = FrameLayout {
                width: WIDTH,
                height: HEIGHT,
                stride_bytes: WIDTH * 2,
                format: FrameFormat::Yuyv,
            };
            let color = YuvColorSpace::for_raw_yuv(HEIGHT);
            let mut buf = vec![0u8; layout.byte_len()];
            for y in 0..HEIGHT as usize {
                let row = y * layout.stride_bytes as usize;
                for pair in 0..(WIDTH as usize / 2) {
                    let base = row + pair * 4;
                    buf[base] = 16 + ((y * 7 + pair * 11) % 219) as u8;
                    buf[base + 1] = 64 + ((y * 3 + pair * 5) % 128) as u8;
                    buf[base + 2] = 16 + ((y * 13 + pair * 17) % 219) as u8;
                    buf[base + 3] = 64 + ((y * 5 + pair * 9) % 128) as u8;
                }
            }
            (layout, color, buf)
        }
        UnpackInputFormat::Nv12 => {
            let layout = FrameLayout {
                width: WIDTH,
                height: HEIGHT,
                stride_bytes: WIDTH,
                format: FrameFormat::Nv12,
            };
            let color = YuvColorSpace::for_raw_yuv(HEIGHT);
            let mut buf = vec![0u8; layout.byte_len()];
            let y_len = (WIDTH * HEIGHT) as usize;
            for (i, byte) in buf[..y_len].iter_mut().enumerate() {
                *byte = 16 + ((i * 19) % 219) as u8;
            }
            for (i, byte) in buf[y_len..].iter_mut().enumerate() {
                *byte = 64 + ((i * 13) % 128) as u8;
            }
            (layout, color, buf)
        }
        UnpackInputFormat::PlanarYuv420 => {
            let layout = FrameLayout {
                width: WIDTH,
                height: HEIGHT,
                stride_bytes: WIDTH * 2,
                format: FrameFormat::Yuyv,
            };
            let color = YuvColorSpace::for_mjpeg_jfif(HEIGHT);
            let y_len = (WIDTH * HEIGHT) as usize;
            let uv_len = ((WIDTH / 2) * (HEIGHT / 2)) as usize;
            let mut buf = vec![0u8; y_len + uv_len * 2];
            for (i, byte) in buf[..y_len].iter_mut().enumerate() {
                *byte = ((i * 29) % 256) as u8;
            }
            for (i, byte) in buf[y_len..].iter_mut().enumerate() {
                *byte = 32 + ((i * 17) % 192) as u8;
            }
            (layout, color, buf)
        }
        UnpackInputFormat::PlanarYuv422 => {
            let layout = FrameLayout {
                width: WIDTH,
                height: HEIGHT,
                stride_bytes: WIDTH * 2,
                format: FrameFormat::Yuyv,
            };
            let color = YuvColorSpace::for_mjpeg_jfif(HEIGHT);
            let y_len = (WIDTH * HEIGHT) as usize;
            let uv_len = ((WIDTH / 2) * HEIGHT) as usize;
            let mut buf = vec![0u8; y_len + uv_len * 2];
            for (i, byte) in buf[..y_len].iter_mut().enumerate() {
                *byte = ((i * 31) % 256) as u8;
            }
            for (i, byte) in buf[y_len..].iter_mut().enumerate() {
                *byte = 32 + ((i * 23) % 192) as u8;
            }
            (layout, color, buf)
        }
        other => unreachable!("unsupported unpack_1080p bench variant: {other:?}"),
    }
}

struct UnpackResources {
    ctx: GpuContext,
    pipelines: UnpackPipelines,
    gpu_ingest_buf: wgpu::Buffer,
    camera_base: wgpu::Texture,
    unpack_pass: UnpackPass,
}

impl UnpackResources {
    fn new() -> Self {
        let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
        let device = ctx.device();
        let pipelines = UnpackPipelines::new(device);
        let max_bytes = align_copy_bytes((WIDTH * HEIGHT * 3) as usize);
        let gpu_ingest_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bench-gpu-ingest-buf"),
            size: max_bytes as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_base = create_camera_base_texture(device, WIDTH, HEIGHT);
        let unpack_pass = UnpackPass::new(device, &pipelines, &gpu_ingest_buf, &camera_base);
        Self {
            ctx,
            pipelines,
            gpu_ingest_buf,
            camera_base,
            unpack_pass,
        }
    }

    fn dispatch_and_wait(&self, input: UnpackInputFormat, uniforms: &UnpackUniforms) {
        let device = self.ctx.device();
        let queue = self.ctx.queue();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("bench-unpack-encoder"),
        });
        self.unpack_pass
            .encode(queue, &mut encoder, &self.pipelines, input, uniforms);
        queue.submit([encoder.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        black_box(&self.camera_base);
    }
}

fn bench_unpack_variant(
    c: &mut Criterion,
    res: &UnpackResources,
    bench_name: &str,
    input: UnpackInputFormat,
) {
    let (layout, color, src) = make_synthetic_frame(input);
    let device = res.ctx.device();
    let queue = res.ctx.queue();
    queue.write_buffer(&res.gpu_ingest_buf, 0, &src);
    queue.submit([]);
    let _ = device.poll(wgpu::PollType::wait_indefinitely());

    let uniforms = UnpackUniforms::for_format(layout, input, color);

    for _ in 0..WARMUP_FRAMES {
        res.dispatch_and_wait(input, &uniforms);
    }

    let mut hist = StageHistogram::new();
    for _ in 0..HIST_FRAMES {
        let start = Instant::now();
        res.dispatch_and_wait(input, &uniforms);
        let elapsed_ns = start.elapsed().as_nanos().min(u128::from(u32::MAX)) as u32;
        hist.record_ns(elapsed_ns);
    }
    if let Some(summary) = hist.summary() {
        println!(
            "[unpack_1080p] {bench_name} ({} frames): median_ns={} ({:.3} ms), p95_ns={} ({:.3} ms)",
            summary.count,
            summary.median_ns,
            f64::from(summary.median_ns) / 1_000_000.0,
            summary.p95_ns,
            f64::from(summary.p95_ns) / 1_000_000.0,
        );
    }

    let mut group = c.benchmark_group("unpack_1080p");
    group.bench_function(BenchmarkId::from_parameter(bench_name), |b| {
        b.iter(|| res.dispatch_and_wait(input, &uniforms));
    });
    group.finish();
}

fn bench_unpack_1080p(c: &mut Criterion) {
    let res = UnpackResources::new();
    let info = res.ctx.adapter_info();
    println!("[unpack_1080p] adapter: {} ({:?})", info.name, info.backend);

    bench_unpack_variant(c, &res, "unpack_yuyv_1080p", UnpackInputFormat::Yuyv);
    bench_unpack_variant(c, &res, "unpack_nv12_1080p", UnpackInputFormat::Nv12);
    bench_unpack_variant(
        c,
        &res,
        "unpack_planar_yuv420_1080p",
        UnpackInputFormat::PlanarYuv420,
    );
    bench_unpack_variant(
        c,
        &res,
        "unpack_planar_yuv422_1080p",
        UnpackInputFormat::PlanarYuv422,
    );
}

criterion_group!(benches, bench_unpack_1080p);
criterion_main!(benches);
