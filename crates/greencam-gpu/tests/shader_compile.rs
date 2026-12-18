//! Task 7 shader-compilation gate (plan §4 Task 7, spec §5.7).
//!
//! Every built-in compositor WGSL module must, at startup (never on the frame
//! loop): parse + validate cleanly under `naga 31`, expose the entry points the
//! `LayerCompositor` binds, satisfy the house loop-lint discipline (`lint.rs`,
//! AM-21), and compile into a `wgpu::ShaderModule` on `GpuContext::new_headless()`.
//! These are the same checks the compositor performs once per module before the
//! first frame, so a regression here fails before any pixel test runs.

use std::borrow::Cow;
use std::path::PathBuf;

use greencam_gpu::{limits::GpuLimits, lint::validate_plugin_wgsl, GpuContext};

/// Every built-in shader module: file name and the `(entry point, stage)` pairs
/// the compositor pipelines must find. `filter_builtin` carries two fragment
/// entry points: `fs_main` (fused pixel-local color ops + scope) and `fs_blur`
/// (quarter-res separable background blur).
const SHADERS: &[(&str, &[(&str, naga::ShaderStage)])] = &[
    (
        "person_cutout.wgsl",
        &[
            ("vs_main", naga::ShaderStage::Vertex),
            ("fs_main", naga::ShaderStage::Fragment),
        ],
    ),
    (
        "filter_builtin.wgsl",
        &[
            ("vs_main", naga::ShaderStage::Vertex),
            ("fs_main", naga::ShaderStage::Fragment),
            ("fs_blur", naga::ShaderStage::Fragment),
        ],
    ),
    (
        "overlay_batch.wgsl",
        &[
            ("vs_main", naga::ShaderStage::Vertex),
            ("fs_main", naga::ShaderStage::Fragment),
        ],
    ),
];

fn shader_source(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("shaders")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn naga_parses_and_validates_every_builtin_shader() {
    for (name, expected_entries) in SHADERS {
        let source = shader_source(name);
        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|e| panic!("naga parse {name}: {e}"));
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("naga validate {name}: {e}"));
        for (entry_name, stage) in *expected_entries {
            assert!(
                module
                    .entry_points
                    .iter()
                    .any(|entry| entry.name == *entry_name && entry.stage == *stage),
                "{name} is missing entry point {entry_name} ({stage:?})"
            );
        }
    }
}

#[test]
fn builtin_shaders_pass_the_loop_lint_gate() {
    // Built-ins obey the same AM-21 discipline plugins do: no `while`, no
    // unbounded/runtime-bounded loops (`filter_builtin.wgsl::fs_blur` runs a
    // constant-bound separable-blur loop).
    let limits = GpuLimits::default();
    for (name, _) in SHADERS {
        let source = shader_source(name);
        let validated =
            validate_plugin_wgsl(&source, &limits).unwrap_or_else(|e| panic!("lint {name}: {e:?}"));
        assert!(
            !validated.entry_points().is_empty(),
            "{name} exposed no entry points to the linter"
        );
    }
}

#[test]
fn builtin_shaders_compile_into_wgpu_modules_headless() {
    let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
    for (name, _) in SHADERS {
        let source = shader_source(name);
        let _module = ctx
            .device()
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(*name),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(source.as_str())),
            });
    }
}
