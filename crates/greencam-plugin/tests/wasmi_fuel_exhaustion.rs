//! M7 exit test: `wasmi_fuel_exhaustion` (plan.md Task 6, spec.md §7).
//!
//! Verifies Tier-2 `wasmi` sandbox containment through `PluginRegistry` +
//! `PluginHost`:
//! 1. Infinite loop exhausts deterministic fuel (`150_000`) -> `PluginState::Trapped`,
//!    `trapped_count == 1`, `last_trap_reason` populated, sibling layer still executes.
//! 2. Bad `UpdateResult` magic -> `PluginState::Trapped`.
//! 3. Wrong `abi_version` -> `PluginState::Trapped`.
//! 4. `uniform_len > 65_536` -> `PluginState::Trapped` and `uniform_overrun_count == 1`.
//! 5. Linear memory growth past `4 MiB` -> `PluginState::Trapped`.
//! 6. Forbidden Wasm host import -> rejected at load with `RejectionReason::WasmInvalid`.
//! 7. `PluginRegistry::reset_trapped` + `PluginHost::sync_tier2_instances` recovers cleanly.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use greencam_core::{
    FrameContext, LayerKind, PipelineConfig, HOST_API_VERSION, UPDATE_RESULT_MAGIC,
    WASM_INPUT_HEADER_BYTES,
};
use greencam_plugin::state::{PluginState, PluginTier, RejectionReason};
use greencam_plugin::{PluginHost, PluginRegistry, PreparedLayer};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const INPUT_PTR: u32 = 0;
const INPUT_CAP: u32 = 4_096;
const OUTPUT_PTR: u32 = 4_096;
const OUTPUT_CAP: u32 = 4_096;
const INTERACTIVE_WGSL: &str = r#"
struct Params {
    value: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(2) var mask_tex: texture_2d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var out: VsOut;
    let x = f32((idx << 1u) & 2u);
    let y = f32(idx & 2u);
    out.pos = vec4<f32>(x * 2.0 - 1.0, y * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    let m = textureSample(mask_tex, linear_sampler, uv).r;
    return params.value * m;
}
"#;

struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "greencam-wasmi-exit-{}-{n}-{tag}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn write_tier2_pkg(&self, id: &str, wasm_bytes: &[u8]) -> PathBuf {
        let pkg = self.root.join(format!("{id}.gcplug"));
        fs::create_dir_all(pkg.join("shaders")).unwrap();
        let manifest = format!(
            r#"
id = "{id}"
version = "1.0.0"
api_version = 1
kind = "interactive"
wasm = "plugin.wasm"

[[shaders]]
name = "fx"
path = "shaders/fx.wgsl"
entry = "fs_main"
blend = "Additive"

[limits]
wasmi_fuel = 150000
linear_memory_bytes = 4194304
max_uniform_bytes = 64
"#
        );
        fs::write(pkg.join("manifest.toml"), manifest).unwrap();
        fs::write(pkg.join("shaders/fx.wgsl"), INTERACTIVE_WGSL).unwrap();
        fs::write(pkg.join("plugin.wasm"), wasm_bytes).unwrap();
        pkg
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn compile_wat(src: &str) -> Vec<u8> {
    wat::parse_str(src).expect("valid WAT")
}

fn plugin_wat(update_body: &str) -> Vec<u8> {
    let src = format!(
        r#"(module
            (memory (export "memory") 1)
            (func (export "gc_input_ptr") (result i32) (i32.const {INPUT_PTR}))
            (func (export "gc_input_cap") (result i32) (i32.const {INPUT_CAP}))
            (func (export "gc_output_ptr") (result i32) (i32.const {OUTPUT_PTR}))
            (func (export "gc_output_cap") (result i32) (i32.const {OUTPUT_CAP}))
            (func (export "gc_init") (result i32) (i32.const 0))
            (func (export "gc_update") (param $params_len i32) (result i32) {update_body})
        )"#
    );
    compile_wat(&src)
}

fn write_result_hdr(magic: u32, abi_version: u16, active: u16, uniform_len: u32) -> String {
    format!(
        r#"(i32.store (i32.const {OUTPUT_PTR}) (i32.const {magic}))
           (i32.store16 (i32.const {off_ver}) (i32.const {abi_version}))
           (i32.store16 (i32.const {off_act}) (i32.const {active}))
           (i32.store (i32.const {off_len}) (i32.const {uniform_len}))"#,
        off_ver = OUTPUT_PTR + 4,
        off_act = OUTPUT_PTR + 6,
        off_len = OUTPUT_PTR + 8,
    )
}

fn healthy_active_wasm() -> Vec<u8> {
    let body = format!(
        r#"{hdr}
           (f32.store (i32.const {p0}) (f32.const 1.0))
           (f32.store (i32.const {p1}) (f32.const 0.5))
           (f32.store (i32.const {p2}) (f32.const 0.0))
           (f32.store (i32.const {p3}) (f32.const 1.0))
           (i32.const 0)"#,
        hdr = write_result_hdr(UPDATE_RESULT_MAGIC, HOST_API_VERSION as u16, 1, 16),
        p0 = OUTPUT_PTR + 16,
        p1 = OUTPUT_PTR + 20,
        p2 = OUTPUT_PTR + 24,
        p3 = OUTPUT_PTR + 28,
    );
    plugin_wat(&body)
}

fn diag_of<'a>(
    registry: &'a PluginRegistry,
    id: &str,
) -> &'a greencam_plugin::state::PluginDiagnostics {
    registry
        .plugins()
        .iter()
        .find(|d| d.plugin_id == id)
        .unwrap_or_else(|| panic!("missing diagnostics for {id}"))
}

fn run_single_trap_case(tag: &str, bad_wasm: &[u8], expect_overrun: bool) {
    let tmp = TempDir::new(tag);
    tmp.write_tier2_pkg("bad-fx", bad_wasm);
    tmp.write_tier2_pkg("good-fx", &healthy_active_wasm());

    let mut registry = PluginRegistry::discover_from_dirs(&[tmp.root.as_path()]);
    assert_eq!(diag_of(&registry, "bad-fx").tier, PluginTier::Tier2Wasm);
    assert_eq!(diag_of(&registry, "good-fx").tier, PluginTier::Tier2Wasm);

    let bad_layer = registry.instantiate_layer("bad-fx", 1).expect("bad layer");
    let good_layer = registry
        .instantiate_layer("good-fx", 2)
        .expect("good layer");
    assert_eq!(bad_layer.kind, LayerKind::Interactive);
    assert_eq!(good_layer.kind, LayerKind::Interactive);

    let config = PipelineConfig {
        layers: vec![bad_layer, good_layer],
        ..Default::default()
    };

    let mut host = PluginHost::new(4);
    host.sync_tier2_instances(&mut registry, &config);
    assert_eq!(host.wasm_instance_count(), 2);

    let mut out = [PreparedLayer::default(); 2];
    let written = host.prepare_frame_with_ai(
        &registry,
        &FrameContext::default(),
        &config,
        None,
        None,
        &mut out,
    );
    assert_eq!(written, 2);
    assert!(!out[0].active, "{tag}: faulting plugin must emit inactive");
    assert!(out[1].active, "{tag}: sibling plugin must keep rendering");
    assert_eq!(out[1].uniform_len, 16);
    assert_eq!(
        f32::from_le_bytes(
            host.uniform_slice(out[1].uniform_slot.unwrap(), 16)[0..4]
                .try_into()
                .unwrap()
        ),
        1.0
    );

    host.apply_traps_to_registry(&mut registry, &config);
    assert_eq!(
        host.wasm_instance_count(),
        1,
        "{tag}: trapped store dropped while sibling remains live"
    );

    let diag = diag_of(&registry, "bad-fx");
    assert_eq!(diag.state, PluginState::Trapped, "{tag}: state == Trapped");
    assert_eq!(diag.trapped_count, 1, "{tag}: trapped_count == 1");
    assert!(
        diag.last_trap_reason.is_some(),
        "{tag}: last_trap_reason set"
    );
    assert_eq!(
        diag.uniform_overrun_count,
        u64::from(expect_overrun),
        "{tag}: uniform_overrun_count"
    );

    assert_eq!(diag_of(&registry, "good-fx").state, PluginState::Enabled);
}

#[test]
fn fuel_exhaustion_traps_plugin_and_isolates_sibling() {
    let spin_wasm = plugin_wat("(loop $spin (br $spin)) (i32.const 0)");
    run_single_trap_case("fuel", &spin_wasm, false);
}

#[test]
fn bad_magic_and_wrong_abi_version_trap_cleanly() {
    let bad_magic = plugin_wat(&format!(
        "{} (i32.const 0)",
        write_result_hdr(0xDEAD_BEEF, HOST_API_VERSION as u16, 1, 16)
    ));
    run_single_trap_case("bad-magic", &bad_magic, false);

    let bad_ver = plugin_wat(&format!(
        "{} (i32.const 0)",
        write_result_hdr(UPDATE_RESULT_MAGIC, 99, 1, 16)
    ));
    run_single_trap_case("bad-version", &bad_ver, false);
}

#[test]
fn uniform_len_above_max_traps_and_increments_overrun_counter() {
    let overrun_wasm = plugin_wat(&format!(
        "{} (i32.const 0)",
        write_result_hdr(UPDATE_RESULT_MAGIC, HOST_API_VERSION as u16, 1, 65_537)
    ));
    run_single_trap_case("uniform-overrun", &overrun_wasm, true);
}

#[test]
fn linear_memory_growth_past_four_mib_traps_cleanly() {
    let oom_wasm = plugin_wat(&format!(
        r#"(if (i32.eq (memory.grow (i32.const 64)) (i32.const -1))
              (then (unreachable)))
           {}
           (i32.const 0)"#,
        write_result_hdr(UPDATE_RESULT_MAGIC, HOST_API_VERSION as u16, 0, 0)
    ));
    run_single_trap_case("memory-oom", &oom_wasm, false);
}

#[test]
fn forbidden_host_import_rejected_at_load() {
    let tmp = TempDir::new("import");
    let import_wasm = compile_wat(
        r#"(module
            (import "env" "clock" (func $clock (result i64)))
            (memory (export "memory") 1)
            (func (export "gc_input_ptr") (result i32) (i32.const 0))
            (func (export "gc_input_cap") (result i32) (i32.const 4096))
            (func (export "gc_output_ptr") (result i32) (i32.const 4096))
            (func (export "gc_output_cap") (result i32) (i32.const 4096))
            (func (export "gc_init") (result i32) (i32.const 0))
            (func (export "gc_update") (param i32) (result i32) (i32.const 0))
        )"#,
    );
    tmp.write_tier2_pkg("evil-import", &import_wasm);

    let registry = PluginRegistry::discover_from_dirs(&[tmp.root.as_path()]);
    let diag = diag_of(&registry, "evil-import.gcplug");
    assert_eq!(diag.tier, PluginTier::Tier2Wasm);
    assert!(
        matches!(
            diag.state,
            PluginState::Rejected(RejectionReason::WasmInvalid(_))
        ),
        "expected WasmInvalid, got {:?}",
        diag.state
    );
    assert!(registry.get("evil-import").is_none());
}

#[test]
fn reset_trapped_and_sync_tier2_instances_recovers_plugin() {
    let tmp = TempDir::new("recover");
    // Traps on frame 1 (spins while global flag == 0), succeeds after reset because
    // a fresh Wasm store resets mutable state? Instead use a module that reads
    // `params_len` / `frame.width` (`input[16..20]`): traps when width == 0,
    // succeeds when width > 0!
    let conditional_wasm = plugin_wat(&format!(
        r#"(if (i32.eqz (i32.load (i32.const {w_off})))
              (then (loop $spin (br $spin))))
           {hdr}
           (f32.store (i32.const {p0}) (f32.const 0.75))
           (i32.const 0)"#,
        w_off = INPUT_PTR + 16,
        hdr = write_result_hdr(UPDATE_RESULT_MAGIC, HOST_API_VERSION as u16, 1, 16),
        p0 = OUTPUT_PTR + 16,
    ));
    let _ = WASM_INPUT_HEADER_BYTES;
    tmp.write_tier2_pkg("flaky-fx", &conditional_wasm);

    let mut registry = PluginRegistry::discover_from_dirs(&[Path::new(&tmp.root)]);
    let layer = registry.instantiate_layer("flaky-fx", 42).expect("layer");
    let config = PipelineConfig {
        layers: vec![layer],
        ..Default::default()
    };

    let mut host = PluginHost::new(2);
    host.sync_tier2_instances(&mut registry, &config);
    assert_eq!(host.wasm_instance_count(), 1);

    // Frame 1: width == 0 triggers infinite-loop fuel exhaustion.
    let mut out = [PreparedLayer::default(); 1];
    host.prepare_frame_with_ai(
        &registry,
        &FrameContext {
            width: 0,
            ..FrameContext::default()
        },
        &config,
        None,
        None,
        &mut out,
    );
    assert!(!out[0].active);
    host.apply_traps_to_registry(&mut registry, &config);
    assert_eq!(diag_of(&registry, "flaky-fx").state, PluginState::Trapped);
    assert_eq!(diag_of(&registry, "flaky-fx").trapped_count, 1);
    assert_eq!(host.wasm_instance_count(), 0);

    // Reset & re-enable, then re-sync instances.
    assert!(registry.reset_trapped("flaky-fx"));
    assert!(!registry.reset_trapped("flaky-fx"));
    assert_eq!(diag_of(&registry, "flaky-fx").state, PluginState::Enabled);
    assert_eq!(diag_of(&registry, "flaky-fx").last_trap_reason, None);
    assert_eq!(diag_of(&registry, "flaky-fx").trapped_count, 1);

    host.sync_tier2_instances(&mut registry, &config);
    assert_eq!(host.wasm_instance_count(), 1);

    // Frame 2: width == 640 succeeds cleanly.
    host.prepare_frame_with_ai(
        &registry,
        &FrameContext {
            width: 640,
            height: 360,
            ..FrameContext::default()
        },
        &config,
        None,
        None,
        &mut out,
    );
    assert!(out[0].active);
    assert_eq!(out[0].uniform_len, 16);
    assert_eq!(
        f32::from_le_bytes(
            host.uniform_slice(out[0].uniform_slot.unwrap(), 16)[0..4]
                .try_into()
                .unwrap()
        ),
        0.75
    );
}
