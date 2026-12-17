use std::hint::black_box;
use std::time::Instant;

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion};
use greencam_core::{
    CapturedMeta, FrameFormat, FrameLayout, FrameSeq, HostError, StageHistogram, YuvColorSpace,
};
use greencam_gpu::{CaptureIngestWriter, GpuContext, IngestPipeline, UnpackInputFormat};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const MAX_STAGING_BYTES: usize = (WIDTH * HEIGHT * 3) as usize;
const WARMUP_FRAMES: usize = 10;
const HIST_FRAMES: usize = 300;

fn make_raw_frame(format: FrameFormat) -> (FrameLayout, YuvColorSpace, Vec<u8>) {
    let stride_bytes = match format {
        FrameFormat::Yuyv => WIDTH * 2,
        FrameFormat::Nv12 => WIDTH,
        other => unreachable!("unsupported raw capture_ingest_1080p format: {other:?}"),
    };
    let layout = FrameLayout {
        width: WIDTH,
        height: HEIGHT,
        stride_bytes,
        format,
    };
    let color = YuvColorSpace::for_raw_yuv(HEIGHT);
    let mut bytes = vec![0u8; layout.byte_len()];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = 16 + ((i * 17) % 219) as u8;
    }
    (layout, color, bytes)
}

fn fill_and_ingest_once<F>(
    ctx: &GpuContext,
    pipeline: &mut IngestPipeline,
    writer: &mut CaptureIngestWriter,
    seq: &mut FrameSeq,
    mut fill_fn: F,
) -> CapturedMeta
where
    F: FnMut(
        FrameSeq,
        &mut [u8],
    ) -> Result<Option<(CapturedMeta, UnpackInputFormat, usize)>, HostError>,
{
    let next_seq = seq.next();
    *seq = next_seq;

    let filled = match writer
        .try_fill_writable(|scratch| fill_fn(next_seq, scratch))
        .expect("try_fill_writable should succeed")
    {
        Some(meta) => Some(meta),
        None => {
            pipeline
                .ring_mut()
                .prime_all(ctx.device())
                .expect("prime_all should remap staging slots");
            writer
                .try_fill_writable(|scratch| fill_fn(next_seq, scratch))
                .expect("try_fill_writable retry should succeed")
        }
    };
    assert!(filled.is_some(), "expected a writable staging slot");

    let consumed = pipeline
        .ingest_latest(ctx)
        .expect("ingest_latest should succeed")
        .expect("ingest_latest should consume published slot");
    black_box(consumed)
}

fn run_histogram_and_bench<F>(
    c: &mut Criterion,
    ctx: &GpuContext,
    pipeline: &mut IngestPipeline,
    writer: &mut CaptureIngestWriter,
    bench_name: &str,
    mut fill_fn: F,
) where
    F: FnMut(
        FrameSeq,
        &mut [u8],
    ) -> Result<Option<(CapturedMeta, UnpackInputFormat, usize)>, HostError>,
{
    pipeline
        .ring_mut()
        .prime_all(ctx.device())
        .expect("prime_all before bench");
    let mut seq = FrameSeq::default();

    for _ in 0..WARMUP_FRAMES {
        let _ = fill_and_ingest_once(ctx, pipeline, writer, &mut seq, &mut fill_fn);
    }

    let mut hist = StageHistogram::new();
    for _ in 0..HIST_FRAMES {
        let start = Instant::now();
        let _ = fill_and_ingest_once(ctx, pipeline, writer, &mut seq, &mut fill_fn);
        let elapsed_ns = start.elapsed().as_nanos().min(u128::from(u32::MAX)) as u32;
        hist.record_ns(elapsed_ns);
    }
    if let Some(summary) = hist.summary() {
        println!(
            "[capture_ingest_1080p] {bench_name} ({} frames): median_ns={} ({:.3} ms), p95_ns={} ({:.3} ms)",
            summary.count,
            summary.median_ns,
            f64::from(summary.median_ns) / 1_000_000.0,
            summary.p95_ns,
            f64::from(summary.p95_ns) / 1_000_000.0,
        );
    }

    let mut group = c.benchmark_group("capture_ingest_1080p");
    group.bench_function(BenchmarkId::from_parameter(bench_name), |b| {
        b.iter(|| fill_and_ingest_once(ctx, pipeline, writer, &mut seq, &mut fill_fn));
    });
    group.finish();

    pipeline
        .ring_mut()
        .prime_all(ctx.device())
        .expect("prime_all after bench");
}

fn bench_raw_variant(
    c: &mut Criterion,
    ctx: &GpuContext,
    pipeline: &mut IngestPipeline,
    writer: &mut CaptureIngestWriter,
    bench_name: &str,
    format: FrameFormat,
) {
    let (layout, color, raw_frame) = make_raw_frame(format);
    let input_format = UnpackInputFormat::from(format);
    let byte_len = raw_frame.len();

    run_histogram_and_bench(c, ctx, pipeline, writer, bench_name, |seq, scratch| {
        scratch[..byte_len].copy_from_slice(&raw_frame);
        let meta = CapturedMeta {
            seq,
            pts_ns: seq.raw().saturating_mul(16_666_667),
            layout,
            color,
        };
        Ok(Some((meta, input_format, byte_len)))
    });
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn encode_synthetic_1080p_jpeg() -> Vec<u8> {
    use turbojpeg::{Compressor, Image, PixelFormat, Subsamp};

    let width = WIDTH as usize;
    let height = HEIGHT as usize;
    let mut rgb = vec![0u8; width * height * 3];
    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) * 3;
            let checker = (((x >> 4) ^ (y >> 4)) & 1) * 40;
            rgb[idx] = ((x * 255 / width) ^ checker) as u8;
            rgb[idx + 1] = ((y * 255 / height) ^ (checker >> 1)) as u8;
            rgb[idx + 2] = (((x + y) * 127 / (width + height)) ^ checker) as u8;
        }
    }

    let image = Image {
        pixels: rgb.as_slice(),
        width,
        pitch: width * 3,
        height,
        format: PixelFormat::RGB,
    };
    let mut compressor = Compressor::new().expect("turbojpeg compressor should init");
    compressor
        .set_subsamp(Subsamp::Sub2x1)
        .expect("subsamp should be valid");
    compressor.set_quality(90).expect("quality should be valid");
    compressor
        .compress_to_vec(image)
        .expect("1080p synthetic JPEG encode should succeed")
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn bench_mjpg_1080p(
    c: &mut Criterion,
    ctx: &GpuContext,
    pipeline: &mut IngestPipeline,
    writer: &mut CaptureIngestWriter,
) {
    use greencam_io::{MjpgDecoder, MjpgSubsampling};

    let jpeg_bytes = encode_synthetic_1080p_jpeg();
    println!(
        "[capture_ingest_1080p] synthetic 1080p JPEG size: {} bytes",
        jpeg_bytes.len()
    );
    let mut decoder = MjpgDecoder::new().expect("MjpgDecoder should init");
    let layout = FrameLayout {
        width: WIDTH,
        height: HEIGHT,
        stride_bytes: WIDTH * 2,
        format: FrameFormat::Yuyv,
    };
    let color = YuvColorSpace::for_mjpeg_jfif(HEIGHT);

    run_histogram_and_bench(
        c,
        ctx,
        pipeline,
        writer,
        "capture_ingest_mjpg_1080p",
        |seq, scratch| {
            let (subsamp, byte_len) = decoder
                .decode_to_yuv_planes(&jpeg_bytes, WIDTH, HEIGHT, scratch)
                .map_err(|_| HostError::DeviceLost)?;
            let input_format = match subsamp {
                MjpgSubsampling::Yuv420 => UnpackInputFormat::PlanarYuv420,
                MjpgSubsampling::Yuv422 => UnpackInputFormat::PlanarYuv422,
                MjpgSubsampling::Yuv444 => UnpackInputFormat::PlanarYuv444,
            };
            let meta = CapturedMeta {
                seq,
                pts_ns: seq.raw().saturating_mul(16_666_667),
                layout,
                color,
            };
            Ok(Some((meta, input_format, byte_len)))
        },
    );
}

fn bench_capture_ingest_1080p(c: &mut Criterion) {
    let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
    let info = ctx.adapter_info();
    println!(
        "[capture_ingest_1080p] adapter: {} ({:?})",
        info.name, info.backend
    );

    let mut pipeline =
        IngestPipeline::new(&ctx, WIDTH, HEIGHT, MAX_STAGING_BYTES).expect("ingest pipeline init");
    pipeline
        .ring_mut()
        .prime_all(ctx.device())
        .expect("prime 3 staging slots");
    let mut writer = pipeline.writer();

    bench_raw_variant(
        c,
        &ctx,
        &mut pipeline,
        &mut writer,
        "capture_ingest_raw_yuyv_1080p",
        FrameFormat::Yuyv,
    );
    bench_raw_variant(
        c,
        &ctx,
        &mut pipeline,
        &mut writer,
        "capture_ingest_raw_nv12_1080p",
        FrameFormat::Nv12,
    );

    #[cfg(all(target_os = "linux", feature = "backend-linux"))]
    bench_mjpg_1080p(c, &ctx, &mut pipeline, &mut writer);
}

criterion_group!(benches, bench_capture_ingest_1080p);
criterion_main!(benches);
