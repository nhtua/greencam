//! M-C1 CPU-EP fallback Criterion benchmark (`256x256` target `<= 50 ms` / `>= 20 Hz`).
//!
//! Always executes `infer_cpu_ep_mock_256` offline. When `ORT_DYLIB_PATH` and local
//! `matting.pp_humansegv2_lite.v1.onnx` are present, also measures real XNNPACK/CPU inference.

use std::hint::black_box;
use std::path::PathBuf;

use criterion::{criterion_group, criterion_main, Criterion};
use greencam_ai::adapters::{
    create_matting_adapter, MockMattingModel, ModelConfig, PP_HUMANSEGV2_MODEL_ID,
};
use greencam_ai::channel::ai_channel_bus;
use greencam_ai::ep::EpChainConfig;
use greencam_ai::scheduler::{CapabilityRunner, MattingRunner};
use greencam_core::{
    EpName, FrameFormat, FrameLayout, FrameSeq, ModelInputFrame, ModelInputPreset, ModelOutput,
};

fn bench_cpu_ep_mock_256(c: &mut Criterion) {
    let side = ModelInputPreset::M256.side_px();
    let mask_bytes = (side * side) as usize;
    let model = MockMattingModel::new(side, side).with_ep(EpName::Xnnpack);
    let mut runner = MattingRunner::new(Box::new(model), EpName::Xnnpack, mask_bytes);
    let (mut producers, mut bus) = ai_channel_bus(mask_bytes);
    let frame = ModelInputFrame {
        rgb8: vec![96u8; (side * side * 3) as usize],
        width: side,
        height: side,
        seq: FrameSeq(1),
        pts_ns: 0,
        ..ModelInputFrame::default()
    };

    c.bench_function("infer_cpu_ep_mock_256", |b| {
        b.iter(|| {
            runner
                .run_frame(black_box(&frame), black_box(&mut producers))
                .expect("mock cpu runner failed");
            let _ = bus.matting.try_read_with(|m| black_box(m.data[0]));
        });
    });
}

fn bench_cpu_ep_real_256(c: &mut Criterion) {
    if std::env::var_os("ORT_DYLIB_PATH").is_none() {
        println!(
            "skipping infer_cpu_ep: set ORT_DYLIB_PATH and download {PP_HUMANSEGV2_MODEL_ID}.onnx"
        );
        return;
    }

    let model_path = directories::ProjectDirs::from(
        greencam_core::APP_DIRS_ID.0,
        greencam_core::APP_DIRS_ID.1,
        greencam_core::APP_DIRS_ID.2,
    )
    .map(|dirs| {
        dirs.data_local_dir()
            .join("models")
            .join(format!("{PP_HUMANSEGV2_MODEL_ID}.onnx"))
    })
    .unwrap_or_else(|| PathBuf::from(format!("models/{PP_HUMANSEGV2_MODEL_ID}.onnx")));

    if !model_path.is_file() {
        println!(
            "skipping infer_cpu_ep: {} not found locally",
            model_path.display()
        );
        return;
    }

    let env = match ort::init().build() {
        Ok(e) => e,
        Err(err) => {
            println!("skipping infer_cpu_ep: failed to init ORT environment ({err})");
            return;
        }
    };
    let cfg = ModelConfig {
        model_id: PP_HUMANSEGV2_MODEL_ID.to_owned(),
        model_path,
        input_preset: ModelInputPreset::M256,
        ep_config: EpChainConfig::cpu_fallback(),
    };
    let mut adapter = match create_matting_adapter(&env, &cfg) {
        Ok(a) => a,
        Err(err) => {
            println!("skipping infer_cpu_ep: failed to load model ({err})");
            return;
        }
    };

    let spec = adapter.input_spec();
    let input = vec![128u8; (spec.width * spec.height * 3) as usize];
    let layout = FrameLayout {
        width: spec.width,
        height: spec.height,
        stride_bytes: spec.width * 3,
        format: FrameFormat::Rgba8Unorm,
    };
    let mut out = ModelOutput::Mask {
        data: Vec::with_capacity((spec.width * spec.height) as usize),
        layout,
        pts_ns: 0,
    };

    c.bench_function("infer_cpu_ep", |b| {
        let mut pts = 0u64;
        b.iter(|| {
            pts = pts.wrapping_add(50_000_000);
            adapter
                .infer_into(black_box(&input), layout, pts, black_box(&mut out))
                .expect("cpu-ep inference failed");
        });
    });
}

criterion_group!(
    cpu_fallback_profile,
    bench_cpu_ep_mock_256,
    bench_cpu_ep_real_256
);
criterion_main!(cpu_fallback_profile);
