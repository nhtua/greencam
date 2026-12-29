//! Headless M10 popup activation, geometry, orientation, and cadence tests.

use greencam_core::{HostPlatform, OutputPreset};
use greencam_gpu::compositor::PreviewSlot;
use greencam_ui::app::preview_window::{
    initial_window_size, initial_window_size_or_preset, popup_fit_transform, popup_output_flip,
    popup_presents_coalesced_arrival, popup_presents_repaint, popup_source_slot, popup_source_uv,
    uses_preview_window_output, PREVIEW_WINDOW_TALLY, PREVIEW_WINDOW_TITLE,
};
use greencam_ui::surface::{combine_presenter_sync, PresenterSync};

fn close(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 1e-4,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn activation_is_mac_os_without_a_real_vcam_sink() {
    for platform in [
        HostPlatform::Linux,
        HostPlatform::Windows,
        HostPlatform::Unknown,
    ] {
        assert!(!uses_preview_window_output(platform, false));
        assert!(!uses_preview_window_output(platform, true));
    }
    assert!(uses_preview_window_output(HostPlatform::MacOs, false));
    assert!(!uses_preview_window_output(HostPlatform::MacOs, true));
}

#[test]
fn initial_size_uses_preset_and_clamps_to_eighty_percent() {
    assert_eq!(
        initial_window_size(OutputPreset::P360, (1920, 1080)),
        Some((640, 360))
    );
    assert_eq!(
        initial_window_size(OutputPreset::P1080, (2560, 1440)),
        Some((1920, 1080))
    );
    assert_eq!(
        initial_window_size(OutputPreset::P1080, (1440, 900)),
        Some((1152, 648))
    );
    assert_eq!(
        initial_window_size(OutputPreset::P720, (1280, 720)),
        Some((1024, 576))
    );
    assert_eq!(
        initial_window_size(OutputPreset::P360, (500, 500)),
        Some((400, 225))
    );
    assert_eq!(initial_window_size(OutputPreset::P1080, (0, 1080)), None);
    assert_eq!(initial_window_size(OutputPreset::P1080, (1, 1)), None);
}

#[test]
fn missing_monitor_uses_the_preset_without_self_clamping() {
    assert_eq!(
        initial_window_size_or_preset(OutputPreset::P1080, None),
        (1920, 1080)
    );
    assert_eq!(
        initial_window_size_or_preset(OutputPreset::P1080, Some((0, 1080))),
        (1920, 1080)
    );
    assert_eq!(
        initial_window_size_or_preset(OutputPreset::P1080, Some((1440, 900))),
        (1152, 648)
    );
}

#[test]
fn fit_centers_source_and_marks_bars_outside_source_uv() {
    let transform = popup_fit_transform((1920, 1080), (1000, 1000), false, false).unwrap();
    let center = popup_source_uv([0.5, 0.5], transform);
    close(center[0], 0.5);
    close(center[1], 0.5);
    assert!(popup_source_uv([0.5, 1.0], transform)[1] < 0.0);
    assert!(popup_source_uv([0.5, 0.0], transform)[1] > 1.0);

    let pillarbox = popup_fit_transform((1000, 1000), (1920, 1080), false, false).unwrap();
    assert!(popup_source_uv([0.0, 0.5], pillarbox)[0] < 0.0);
    assert!(popup_source_uv([1.0, 0.5], pillarbox)[0] > 1.0);
    assert!(popup_fit_transform((0, 1080), (1000, 1000), false, false).is_none());
    assert!(popup_fit_transform((1920, 1080), (0, 1000), false, false).is_none());
}

#[test]
fn vertical_uv_and_horizontal_orientation_are_explicit() {
    let transform = popup_fit_transform((1920, 1080), (1920, 1080), false, false).unwrap();
    close(popup_source_uv([0.25, 1.0], transform)[1], 0.0);
    close(popup_source_uv([0.25, 0.0], transform)[1], 1.0);

    for (mirror_preview, mirror_output, expected) in [
        (false, false, false),
        (false, true, false),
        (true, false, true),
        (true, true, false),
    ] {
        assert_eq!(popup_output_flip(mirror_preview, mirror_output), expected);
    }

    let normal = popup_fit_transform((1920, 1080), (1000, 1000), false, false).unwrap();
    let flipped = popup_fit_transform((1920, 1080), (1000, 1000), true, false).unwrap();
    let left = popup_source_uv([0.0, 0.5], flipped);
    let right = popup_source_uv([1.0, 0.5], flipped);
    assert!(left[0] > right[0]);
    let both = popup_fit_transform((1920, 1080), (1000, 1000), true, true).unwrap();
    assert_eq!(both, normal);
}

#[test]
fn compare_does_not_replace_the_compositor_preview_slot() {
    for slot in [
        PreviewSlot::CameraBase,
        PreviewSlot::TargetA,
        PreviewSlot::TargetB,
    ] {
        assert_eq!(popup_source_slot(slot, false), slot);
        assert_eq!(popup_source_slot(slot, true), slot);
    }
}

#[test]
fn presentable_popup_presents_each_coalesced_arrival() {
    assert!(popup_presents_coalesced_arrival(true, true, false, true));
    assert!(!popup_presents_coalesced_arrival(false, true, false, true));
    assert!(!popup_presents_coalesced_arrival(true, false, false, true));
    assert!(!popup_presents_coalesced_arrival(true, true, true, true));
    assert!(!popup_presents_coalesced_arrival(true, true, false, false));
    // Focus/occlusion do not gate a presentable popup; the main governor is
    // deliberately not an input to this contract.
    assert!(popup_presents_coalesced_arrival(true, true, false, true));
}

#[test]
fn expose_redraw_uses_the_same_presentability_gates() {
    assert!(popup_presents_repaint(true, true, false, true));
    assert!(!popup_presents_repaint(false, true, false, true));
    assert!(!popup_presents_repaint(true, false, false, true));
    assert!(!popup_presents_repaint(true, true, true, true));
    assert!(!popup_presents_repaint(true, true, false, false));
}

#[test]
fn dual_presenter_sync_rebuilds_before_rebinding() {
    use PresenterSync::{DeviceRebuild, TargetRebind, UpToDate};

    assert_eq!(combine_presenter_sync(UpToDate, None), UpToDate);
    assert_eq!(
        combine_presenter_sync(TargetRebind, Some(UpToDate)),
        TargetRebind
    );
    assert_eq!(
        combine_presenter_sync(UpToDate, Some(TargetRebind)),
        TargetRebind
    );
    assert_eq!(
        combine_presenter_sync(TargetRebind, Some(DeviceRebuild)),
        DeviceRebuild
    );
    assert_eq!(
        combine_presenter_sync(DeviceRebuild, Some(TargetRebind)),
        DeviceRebuild
    );
}

#[test]
fn popup_strings_are_honest_and_stable() {
    assert_eq!(PREVIEW_WINDOW_TITLE, "GreenCam Virtual Camera Preview");
    assert_eq!(PREVIEW_WINDOW_TALLY, "Preview window on");
}
