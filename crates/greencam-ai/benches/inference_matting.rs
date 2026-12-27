//! M6 Criterion benchmark suite for `greencam-ai` (`02-inference-plane.md` §7, `spec.md` §4–§5).
//!
//! Always executes `preprocess_256`, `preprocess_512`, `preprocess_512_to_1024`, and
//! `postprocess_mask_write` offline. Real-model benches
//! (`infer_birefnet_lite`, `infer_rvm`, `infer_pp_mattingv2_512`, `infer_pp_humansegv2_lite`,
//! `first_run_warmup`) skip gracefully with a setup hint when local `.onnx` weights or
//! `ORT_DYLIB_PATH` are not present.

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::Instant;

use criterion::{criterion_group, criterion_main, Criterion};
use greencam_ai::adapters::{
    create_matting_adapter, ModelConfig, BIREFNET_MODEL_ID, PP_HUMANSEGV2_MODEL_ID,
    PP_MATTINGV2_MODEL_ID, RVM_MODEL_ID,
};
use greencam_ai::channel::ai_channel_bus;
use greencam_ai::ema::TemporalMaskEma;
use greencam_ai::ep::EpChainConfig;
use greencam_ai::preprocess::{
    normalize_rgb8_into, normalize_rgb8_resized_into, NormSpec, TensorLayout,
};
use greencam_core::{FrameFormat, FrameLayout, FrameSeq, ModelInputPreset, ModelOutput};

fn default_models_dir() -> PathBuf {
    directories::ProjectDirs::from(
        greencam_core::APP_DIRS_ID.0,
        greencam_core::APP_DIRS_ID.1,
        greencam_core::APP_DIRS_ID.2,
    )
    .map(|dirs| dirs.data_local_dir().join("models"))
    .unwrap_or_else(|| PathBuf::from("models"))
}

fn resolve_real_model(model_id: &str, env_override: Option<&str>) -> Option<PathBuf> {
    if let Some(var) = env_override {
        if let Ok(path) = std::env::var(var) {
            let p = PathBuf::from(path);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let candidate = default_models_dir().join(format!("{model_id}.onnx"));
    candidate.is_file().then_some(candidate)
}

fn bench_preprocess_256(c: &mut Criterion) {
    let side = 256u32;
    let rgb8 = vec![128u8; (side * side * 3) as usize];
    let mut dst = vec![0.0f32; (side * side * 3) as usize];

    c.bench_function("preprocess_256", |b| {
        b.iter(|| {
            normalize_rgb8_into(
                black_box(&rgb8),
                side,
                side,
                TensorLayout::Nchw,
                NormSpec::ImageNet,
                black_box(&mut dst),
            )
            .expect("preprocess_256 failed");
        });
    });
}

fn bench_preprocess_512(c: &mut Criterion) {
    let side = 512u32;
    let rgb8 = vec![128u8; (side * side * 3) as usize];
    let mut dst = vec![0.0f32; (side * side * 3) as usize];

    c.bench_function("preprocess_512", |b| {
        b.iter(|| {
            normalize_rgb8_resized_into(
                black_box(&rgb8),
                side,
                side,
                side,
                side,
                TensorLayout::Nchw,
                NormSpec::ImageNet,
                black_box(&mut dst),
            )
            .expect("preprocess_512 failed");
        });
    });
}

fn bench_preprocess_512_to_1024(c: &mut Criterion) {
    let src_side = 512u32;
    let dst_side = 1024u32;
    let rgb8 = vec![128u8; (src_side * src_side * 3) as usize];
    let mut dst = vec![0.0f32; (dst_side * dst_side * 3) as usize];

    c.bench_function("preprocess_512_to_1024", |b| {
        b.iter(|| {
            normalize_rgb8_resized_into(
                black_box(&rgb8),
                src_side,
                src_side,
                dst_side,
                dst_side,
                TensorLayout::Nchw,
                NormSpec::ImageNet,
                black_box(&mut dst),
            )
            .expect("preprocess_512_to_1024 failed");
        });
    });
}

fn bench_postprocess_mask_write(c: &mut Criterion) {
    let side = 256u32;
    let pixels = (side * side) as usize;
    let raw_alpha = vec![0.6f32; pixels];
    let mut mask_u8 = vec![0u8; pixels];
    let mut ema = TemporalMaskEma::new(pixels);
    let (mut producers, mut bus) = ai_channel_bus(pixels);

    // Seed EMA history so steady state exercises the motion-adaptive branch.
    mask_u8.fill(145);
    ema.apply_in_place(&mut mask_u8);

    c.bench_function("postprocess_mask_write", |b| {
        let mut seq = 0u64;
        b.iter(|| {
            for (dst, &val) in mask_u8.iter_mut().zip(raw_alpha.iter()) {
                *dst = (val.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            ema.apply_in_place(black_box(&mut mask_u8));
            seq = seq.wrapping_add(1);
            producers.matting.write_with(|slot| {
                slot.data.clear();
                slot.data.extend_from_slice(&mask_u8);
                slot.width = side;
                slot.height = side;
                slot.seq = FrameSeq(seq);
            });
            producers.matting.publish();
            let _ = bus.matting.try_read_with(|m| black_box(m.data[0]));
        });
    });
}

fn bench_real_model(
    c: &mut Criterion,
    bench_name: &str,
    model_id: &str,
    model_path: &Path,
    preset: ModelInputPreset,
    measure_warmup: bool,
) {
    if std::env::var_os("ORT_DYLIB_PATH").is_none() {
        println!("skipping {bench_name}: set ORT_DYLIB_PATH to run real ONNX Runtime benches");
        return;
    }

    let env = match ort::init().build() {
        Ok(e) => e,
        Err(err) => {
            println!("skipping {bench_name}: failed to init ORT environment ({err})");
            return;
        }
    };

    let cfg = ModelConfig {
        model_id: model_id.to_owned(),
        model_path: model_path.to_path_buf(),
        input_preset: preset,
        ep_config: EpChainConfig::default(),
    };

    let t_load = Instant::now();
    let mut adapter = match create_matting_adapter(&env, &cfg) {
        Ok(a) => a,
        Err(err) => {
            println!("skipping {bench_name}: failed to load model ({err})");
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
        data: Vec::with_capacity((spec.width * spec.height * 4) as usize),
        layout,
        pts_ns: 0,
    };

    if measure_warmup {
        let _ = adapter.infer_into(&input, layout, 0, &mut out);
        println!(
            "first_run_warmup ({model_id}, ep={}): {:?}",
            adapter.active_ep(),
            t_load.elapsed()
        );
    }

    c.bench_function(bench_name, |b| {
        let mut pts = 0u64;
        b.iter(|| {
            pts = pts.wrapping_add(16_666_667);
            adapter
                .infer_into(black_box(&input), layout, pts, black_box(&mut out))
                .expect("real model inference failed");
        });
    });
}

fn bench_optional_models(c: &mut Criterion) {
    let entries = [
        (
            "infer_birefnet_lite",
            BIREFNET_MODEL_ID,
            None,
            ModelInputPreset::M512,
            true,
        ),
        (
            "infer_rvm",
            RVM_MODEL_ID,
            Some("GREENCAM_RVM_ONNX"),
            ModelInputPreset::M512,
            false,
        ),
        (
            "infer_pp_mattingv2_512",
            PP_MATTINGV2_MODEL_ID,
            None,
            ModelInputPreset::M512,
            false,
        ),
        (
            "infer_pp_humansegv2_lite",
            PP_HUMANSEGV2_MODEL_ID,
            None,
            ModelInputPreset::M256,
            false,
        ),
    ];

    for (name, id, env_var, preset, warmup) in entries {
        if let Some(path) = resolve_real_model(id, env_var) {
            bench_real_model(c, name, id, &path, preset, warmup);
        } else {
            println!("skipping {name}: model {id}.onnx not found in local models dir");
        }
    }
}

criterion_group!(
    inference_matting,
    bench_preprocess_256,
    bench_preprocess_512,
    bench_preprocess_512_to_1024,
    bench_postprocess_mask_write,
    bench_optional_models
);
criterion_main!(inference_matting);
