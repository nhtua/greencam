//! Wave D Task 15 integration gate suite for the 2027 Quiet Broadcast Desk UI redesign.
//!
//! Verifies headless on every OS:
//! 1. Full render matrix across
//!    `(Light, Dark) × (Normal, ReduceTransparency, ReduceMotion) × (1024×768, 1280×800, 1440×900) × (1.0, 1.5, 2.0)`
//!    with zero panics, unclipped 32 pt bottom Diagnostics strip, opaque 16 pt
//!    viewport margin (`palette.bg_window`), and balanced pure-black stage letterbox.
//! 2. `AppearanceMode::{System, Light, Dark}` persistence round-trip, legacy `Wire`
//!    compatibility (missing `appearance` key → `System`), and live `apply_theme` switch.
//! 3. `PreviewPresenter` alpha-mode selection: `prefer_translucent = true` picks only
//!    `CompositeAlphaMode::PreMultiplied` (never `PostMultiplied`), falls back to
//!    `Opaque` when only `[Opaque, PostMultiplied]` are offered, and
//!    `prefer_translucent = false` always picks `Opaque`.

#![cfg(feature = "frontend-egui")]
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use egui::epaint::Shape;
use egui::{pos2, Color32, Context, RawInput, Rect, Vec2};
use greencam_core::{HostPlatform, SinkState};
use greencam_gpu::GpuContext;
use greencam_ui::app::controller::AppController;
use greencam_ui::app::persistence::{AppearanceMode, DeviceViewPrefs, SettingsStore};
use greencam_ui::app::port::MockPipeline;
use greencam_ui::frontend::egui::panels::diagnostics::{self, DiagnosticsBarData};
use greencam_ui::frontend::egui::panels::viewport::{CadencePill, VIEWPORT_CONTAINER_MARGIN};
use greencam_ui::frontend::egui::panels::{ShellData, ShellPass, StudioShell};
use greencam_ui::frontend::egui::theme;
use greencam_ui::surface::presenter::{
    build_surface_config_with_alpha, pick_alpha_mode, PreviewPresenter,
};
use wgpu::{CompositeAlphaMode, PresentMode, SurfaceCapabilities, TextureFormat, TextureUsages};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "greencam-redesign-2027-{}-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create tempdir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn controller(tag: &str) -> (TempDir, AppController) {
    let tmp = TempDir::new(tag);
    let ctrl = AppController::new(
        Box::new(MockPipeline::default()),
        SettingsStore::with_root(tmp.path()),
        HostPlatform::Linux,
    );
    (tmp, ctrl)
}

fn shell_data() -> ShellData {
    ShellData {
        cameras: Vec::new(),
        capture_modes: Vec::new(),
        sinks: Vec::new(),
        platform: HostPlatform::Linux,
        vcam_helper_available: false,
        camera_state: None,
        sink_state: SinkState::Ready,
        virtual_camera_live: false,
        preview: None,
        camera_selected: false,
        capture_dims: (1920, 1080),
        negotiated_codec: None,
        cadence: CadencePill::Idle,
        now_ms: 0,
        diag_data: DiagnosticsBarData::default(),
    }
}

fn collect_shapes<'a>(shapes: &'a [egui::epaint::ClippedShape], out: &mut Vec<&'a Shape>) {
    for clipped in shapes {
        collect_shape(&clipped.shape, out);
    }
}

fn collect_shape<'a>(shape: &'a Shape, out: &mut Vec<&'a Shape>) {
    out.push(shape);
    if let Shape::Vec(children) = shape {
        for child in children {
            collect_shape(child, out);
        }
    }
}

fn approx_rect(a: Rect, b: Rect, tol: f32) -> bool {
    (a.min.x - b.min.x).abs() <= tol
        && (a.min.y - b.min.y).abs() <= tol
        && (a.max.x - b.max.x).abs() <= tol
        && (a.max.y - b.max.y).abs() <= tol
}

#[test]
fn redesign_2027_headless_render_matrix() {
    assert_eq!(diagnostics::BAR_HEIGHT, 32.0);
    assert_eq!(VIEWPORT_CONTAINER_MARGIN, 16.0);

    let polarities = [("light", false), ("dark", true)];
    let a11y_modes = [
        ("normal", false, false),
        ("reduce_transparency", true, false),
        ("reduce_motion", false, true),
    ];
    let sizes = [(1024.0, 768.0), (1280.0, 800.0), (1440.0, 900.0)];
    let scales = [1.0_f32, 1.5, 2.0];

    let (_tmp, mut ctrl) = controller("matrix");
    let vm = ctrl.build_view_model(0);
    let data = shell_data();

    for (polarity_name, dark) in polarities {
        for (a11y_name, reduce_transparency, reduce_motion) in a11y_modes {
            for (width, height) in sizes {
                for scale in scales {
                    let label = format!("{polarity_name}/{a11y_name} {width}x{height}@{scale}");
                    let ctx = Context::default();
                    theme::apply_theme(&ctx, dark, reduce_transparency, reduce_motion);

                    let resolved = theme::resolved_theme(&ctx);
                    let palette = resolved.palette;
                    assert_eq!(
                        resolved.reduce_transparency, reduce_transparency,
                        "reduce_transparency mismatch at {label}"
                    );
                    assert_eq!(
                        resolved.reduce_motion, reduce_motion,
                        "reduce_motion mismatch at {label}"
                    );
                    assert_eq!(
                        palette.bg_window.a(),
                        255,
                        "bg_window viewport margin must be fully opaque at {label}"
                    );
                    assert_eq!(
                        palette.bg_viewport,
                        Color32::BLACK,
                        "stage backdrop must be pure black at {label}"
                    );

                    let mut input = RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            pos2(0.0, 0.0),
                            Vec2::new(width, height),
                        )),
                        ..Default::default()
                    };
                    input
                        .viewports
                        .entry(ctx.viewport_id())
                        .or_default()
                        .native_pixels_per_point = Some(scale);

                    let mut shell = StudioShell::new();
                    let mut pass = ShellPass::default();
                    let output = ctx.run_ui(input, |ui| {
                        shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
                    });

                    let mut shapes = Vec::new();
                    collect_shapes(&output.shapes, &mut shapes);

                    // Bottom Diagnostics strip: 32 pt tall, full width, unclipped inside viewport.
                    let expected_diag_fill = if reduce_transparency {
                        palette.chrome_opaque
                    } else {
                        palette.chrome_glass
                    };
                    let expected_diag_rect = Rect::from_min_max(
                        pos2(0.0, height - diagnostics::BAR_HEIGHT),
                        pos2(width, height),
                    );
                    let has_diag_bar = shapes.iter().any(|shape| match shape {
                        Shape::Rect(r) => {
                            r.fill == expected_diag_fill
                                && (r.rect.min.x - expected_diag_rect.min.x).abs() <= 0.5
                                && (r.rect.max.x - expected_diag_rect.max.x).abs() <= 0.5
                                && (r.rect.max.y - expected_diag_rect.max.y).abs() <= 0.5
                                && r.rect.height() >= diagnostics::BAR_HEIGHT - 0.5
                                && r.rect.max.y <= height + 0.5
                        }
                        _ => false,
                    });
                    assert!(
                        has_diag_bar,
                        "bottom Diagnostics strip ({} pt, unclipped) missing at {label}",
                        diagnostics::BAR_HEIGHT
                    );

                    // Stage & letterbox geometry.
                    let stage = pass
                        .viewport_stage_rect
                        .unwrap_or_else(|| panic!("missing viewport_stage_rect at {label}"));
                    let well = pass
                        .video_well
                        .unwrap_or_else(|| panic!("missing video_well at {label}"));
                    assert!(
                        stage.contains_rect(well),
                        "video_well {well:?} must stay inside stage {stage:?} at {label}"
                    );
                    let aspect = well.width() / well.height();
                    assert!(
                        (aspect - 16.0 / 9.0).abs() < 0.01,
                        "video_well aspect {aspect:.4} must stay 16:9 at {label}"
                    );
                    let dx = ((well.min.x - stage.min.x) - (stage.max.x - well.max.x)).abs();
                    let dy = ((well.min.y - stage.min.y) - (stage.max.y - well.max.y)).abs();
                    assert!(
                        dx * scale <= 1.0 && dy * scale <= 1.0,
                        "letterbox imbalance (dx={dx:.3}, dy={dy:.3}) exceeds 1 physical px at {label}"
                    );

                    // Pure-black stage fill.
                    let has_black_stage = shapes.iter().any(|shape| match shape {
                        Shape::Rect(r) => {
                            r.fill == Color32::BLACK && approx_rect(r.rect, stage, 1.0)
                        }
                        _ => false,
                    });
                    assert!(
                        has_black_stage,
                        "pure-black stage backdrop missing for {stage:?} at {label}"
                    );

                    // Opaque 16 pt outer viewport margin (`palette.bg_window`).
                    let outer_margin_rect = stage.expand(VIEWPORT_CONTAINER_MARGIN);
                    let has_opaque_margin = shapes.iter().any(|shape| match shape {
                        Shape::Rect(r) => {
                            r.fill == palette.bg_window
                                && r.rect.min.x <= stage.min.x - VIEWPORT_CONTAINER_MARGIN + 0.5
                                && r.rect.max.x >= stage.max.x + VIEWPORT_CONTAINER_MARGIN - 0.5
                                && r.rect.min.y <= stage.min.y - VIEWPORT_CONTAINER_MARGIN + 0.5
                                && r.rect.max.y >= stage.max.y + VIEWPORT_CONTAINER_MARGIN - 0.5
                        }
                        _ => false,
                    });
                    assert!(
                        has_opaque_margin,
                        "opaque 16 pt bg_window margin covering {outer_margin_rect:?} missing at {label}"
                    );

                    // Rounded corner cutout meshes match opaque `bg_window`.
                    let cutout_meshes = shapes
                        .iter()
                        .filter(|shape| match shape {
                            Shape::Mesh(mesh) => {
                                !mesh.vertices.is_empty()
                                    && mesh.vertices.iter().all(|v| v.color == palette.bg_window)
                            }
                            _ => false,
                        })
                        .count();
                    assert!(
                        cutout_meshes >= 4,
                        "expected 4 opaque bg_window corner cutout meshes, saw {cutout_meshes} at {label}"
                    );
                }
            }
        }
    }
}

#[test]
fn appearance_mode_persistence_wire_compat_and_live_switch() {
    // Legacy settings.toml without `appearance` key loads cleanly as `System`.
    let legacy_dir = TempDir::new("wire-compat");
    let legacy_toml = r#"
schema_version = 1

[prefs]
capture_fps = 30
capture_mjpg = false
output_resolution = 1080
aspect_fill = false
mirror_preview = true
model_id = "matting.pp_humansegv2_lite.v1"
model_input = 256
ui_scale = 1.0
diagnostics_open = false
rail_widths = [280, 300]
browser_advisory_seen = false
check_for_updates = true
"#;
    fs::write(legacy_dir.path().join("settings.toml"), legacy_toml)
        .expect("write legacy settings.toml");

    let store = SettingsStore::with_root(legacy_dir.path());
    let (loaded, issue) = store.load_settings();
    assert!(
        issue.is_none(),
        "missing `appearance` key must not trigger a load issue: {issue:?}"
    );
    assert_eq!(
        loaded.appearance,
        AppearanceMode::System,
        "missing `appearance` key must default to AppearanceMode::System"
    );

    // Round-trip all three AppearanceMode variants.
    for mode in [
        AppearanceMode::System,
        AppearanceMode::Light,
        AppearanceMode::Dark,
    ] {
        let dir = TempDir::new("roundtrip");
        let rt_store = SettingsStore::with_root(dir.path());
        let prefs = DeviceViewPrefs {
            appearance: mode,
            ..DeviceViewPrefs::default()
        };
        rt_store.save_settings(&prefs).expect("save_settings");
        let (reloaded, rt_issue) = rt_store.load_settings();
        assert!(rt_issue.is_none(), "unexpected load issue: {rt_issue:?}");
        assert_eq!(reloaded.appearance, mode);
    }

    // Live apply_theme switch across polarities and accessibility flags.
    let ctx = Context::default();
    theme::apply_theme(&ctx, false, false, false);
    let light = theme::resolved_theme(&ctx);
    assert_eq!(light.palette, theme::ThemePalette::light());
    assert!(!light.reduce_transparency);
    assert!(!light.reduce_motion);

    theme::apply_theme(&ctx, true, true, true);
    let dark = theme::resolved_theme(&ctx);
    assert_eq!(dark.palette, theme::ThemePalette::dark());
    assert!(dark.reduce_transparency);
    assert!(dark.reduce_motion);
    assert_ne!(light.palette.bg_window, dark.palette.bg_window);

    theme::apply_theme(&ctx, false, false, true);
    let switched_back = theme::resolved_theme(&ctx);
    assert_eq!(switched_back.palette, theme::ThemePalette::light());
    assert!(!switched_back.reduce_transparency);
    assert!(switched_back.reduce_motion);
}

#[test]
fn presenter_alpha_mode_selection_and_opaque_fallback() {
    // Pure selection matrix.
    assert_eq!(
        pick_alpha_mode(
            &[
                CompositeAlphaMode::Opaque,
                CompositeAlphaMode::PreMultiplied
            ],
            true,
        ),
        CompositeAlphaMode::PreMultiplied
    );
    assert_eq!(
        pick_alpha_mode(
            &[
                CompositeAlphaMode::Opaque,
                CompositeAlphaMode::PreMultiplied,
                CompositeAlphaMode::PostMultiplied,
            ],
            true,
        ),
        CompositeAlphaMode::PreMultiplied
    );
    assert_eq!(
        pick_alpha_mode(
            &[
                CompositeAlphaMode::Opaque,
                CompositeAlphaMode::PostMultiplied,
            ],
            true,
        ),
        CompositeAlphaMode::Opaque
    );
    assert_eq!(
        pick_alpha_mode(&[CompositeAlphaMode::PostMultiplied], true),
        CompositeAlphaMode::Opaque
    );
    assert_eq!(
        pick_alpha_mode(
            &[
                CompositeAlphaMode::Opaque,
                CompositeAlphaMode::PreMultiplied,
            ],
            false,
        ),
        CompositeAlphaMode::Opaque
    );
    assert_eq!(
        pick_alpha_mode(&[CompositeAlphaMode::PreMultiplied], false),
        CompositeAlphaMode::Opaque
    );

    let cfg = build_surface_config_with_alpha(
        TextureFormat::Bgra8Unorm,
        PresentMode::Fifo,
        1280,
        800,
        pick_alpha_mode(
            &[
                CompositeAlphaMode::Opaque,
                CompositeAlphaMode::PreMultiplied,
            ],
            true,
        ),
    );
    assert_eq!(cfg.alpha_mode, CompositeAlphaMode::PreMultiplied);

    // End-to-end through PreviewPresenter with headless GPU.
    let gpu = GpuContext::new_headless().expect("headless GPU adapter + device");
    let mut presenter = PreviewPresenter::new(gpu.device().clone(), gpu.queue().clone(), None);

    let mut caps = SurfaceCapabilities {
        formats: vec![TextureFormat::Bgra8Unorm],
        format_capabilities: Vec::new(),
        present_modes: vec![PresentMode::Fifo],
        alpha_modes: vec![
            CompositeAlphaMode::Opaque,
            CompositeAlphaMode::PreMultiplied,
        ],
        usages: TextureUsages::RENDER_ATTACHMENT,
    };
    presenter
        .select_and_configure_with_alpha(&caps, (1280, 800), true)
        .expect("configure translucent");
    assert!(presenter.is_translucent());

    // `prefer_translucent = false` always picks Opaque.
    presenter
        .select_and_configure_with_alpha(&caps, (1280, 800), false)
        .expect("configure opaque");
    assert!(!presenter.is_translucent());

    // Only `[Opaque, PostMultiplied]` offered → falls back to Opaque.
    caps.alpha_modes = vec![
        CompositeAlphaMode::Opaque,
        CompositeAlphaMode::PostMultiplied,
    ];
    presenter
        .select_and_configure_with_alpha(&caps, (1280, 800), true)
        .expect("configure post-multiplied fallback");
    assert!(!presenter.is_translucent());
}
