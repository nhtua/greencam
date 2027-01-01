//! OS-blind state and geometry for the M10 macOS preview window.
//!
//! This module contains no window, platform, or UI-framework code. The shell
//! supplies `HostPlatform` and monitor/frame dimensions; the frontend supplies
//! presentability and coalesced frame-ready state.

use greencam_core::{AspectMode, HostPlatform, OutputOrientation, OutputPreset};
use greencam_gpu::compositor::PreviewSlot;
use greencam_gpu::targets::compute_aspect_uv_scale_offset;

/// The popup's OS window title (M10 spec §5.5).
pub const PREVIEW_WINDOW_TITLE: &str = "GreenCam Virtual Camera Preview";
/// The honest popup tally; this is not a virtual-camera sink state.
pub const PREVIEW_WINDOW_TALLY: &str = "Preview window on";

/// Preview-window output is available only on macOS when no real
/// virtual-camera sink exists. Other platforms retain their existing output.
#[must_use]
pub const fn uses_preview_window_output(platform: HostPlatform, has_vcam_sink: bool) -> bool {
    matches!(platform, HostPlatform::MacOs) && !has_vcam_sink
}

/// Initial logical popup size for an output preset, orientation, and primary monitor.
///
/// The preset is reduced uniformly when necessary to fit within 80% of the
/// monitor in both dimensions. Integer rounding is down so the result never
/// exceeds the clamp. `None` means the monitor has no usable 80% area.
#[must_use]
pub fn initial_window_size_for(
    preset: OutputPreset,
    orientation: OutputOrientation,
    monitor: (u32, u32),
) -> Option<(u32, u32)> {
    let (source_w, source_h) = preset.dimensions_for(orientation);
    let max_w = monitor.0 as u64 * 80 / 100;
    let max_h = monitor.1 as u64 * 80 / 100;
    if max_w == 0 || max_h == 0 {
        return None;
    }
    if source_w as u64 <= max_w && source_h as u64 <= max_h {
        return Some((source_w, source_h));
    }

    // Choose the limiting dimension, then derive the other from the source
    // aspect ratio. The branch condition keeps the derived value in bounds.
    if max_w * source_h as u64 <= max_h * source_w as u64 {
        let height = (source_h as u64 * max_w / source_w as u64).max(1) as u32;
        Some((max_w as u32, height))
    } else {
        let width = (source_w as u64 * max_h / source_h as u64).max(1) as u32;
        Some((width, max_h as u32))
    }
}

/// Initial logical popup size for a landscape output preset and primary monitor.
#[must_use]
pub fn initial_window_size(preset: OutputPreset, monitor: (u32, u32)) -> Option<(u32, u32)> {
    initial_window_size_for(preset, OutputOrientation::Landscape, monitor)
}

/// Initial popup size for an output preset and orientation, using the preset
/// unchanged when no monitor is usable.
///
/// A missing monitor means there is no clamp bound; it must not be replaced
/// with the preset dimensions and then clamped to 80% of themselves.
#[must_use]
pub fn initial_window_size_or_preset_for(
    preset: OutputPreset,
    orientation: OutputOrientation,
    monitor: Option<(u32, u32)>,
) -> (u32, u32) {
    monitor
        .and_then(|monitor| initial_window_size_for(preset, orientation, monitor))
        .unwrap_or_else(|| preset.dimensions_for(orientation))
}

/// Initial popup size for a landscape output preset, using the preset unchanged
/// when no monitor is usable.
#[must_use]
pub fn initial_window_size_or_preset(
    preset: OutputPreset,
    monitor: Option<(u32, u32)>,
) -> (u32, u32) {
    initial_window_size_or_preset_for(preset, OutputOrientation::Landscape, monitor)
}

/// Additional horizontal flip required by the popup's output orientation.
/// Compare is deliberately absent: it changes only the Studio viewport.
#[must_use]
pub const fn popup_output_flip(mirror_preview: bool, mirror_output: bool) -> bool {
    mirror_preview && !mirror_output
}

/// Fit transform `[scale_x, scale_y, offset_x, offset_y]` for the popup.
///
/// The transform uses the existing compositor math, but the popup shader must
/// not inherit its sRGB conversion. `None` indicates a zero-sized source or
/// destination, for which no surface should be presented.
#[must_use]
pub fn popup_fit_transform(
    source: (u32, u32),
    destination: (u32, u32),
    mirror_preview: bool,
    mirror_output: bool,
) -> Option<[f32; 4]> {
    if source.0 == 0 || source.1 == 0 || destination.0 == 0 || destination.1 == 0 {
        return None;
    }
    Some(compute_aspect_uv_scale_offset(
        source.0,
        source.1,
        destination.0,
        destination.1,
        AspectMode::Fit,
        popup_output_flip(mirror_preview, mirror_output),
    ))
}

/// Map a destination fullscreen-triangle UV to source texture UV.
///
/// Destination UV follows the existing fullscreen triangle convention: y=0
/// is the bottom and y=1 is the top. Source texture row 0 is the top, so the
/// vertical flip is explicit here rather than inherited accidentally.
#[must_use]
pub fn popup_source_uv(destination_uv: [f32; 2], transform: [f32; 4]) -> [f32; 2] {
    [
        destination_uv[0] * transform[0] + transform[2],
        (1.0 - destination_uv[1]) * transform[1] + transform[3],
    ]
}

/// The frame's compositor `preview_slot` is the popup's clean source.
/// Compare-hold changes only the main Studio viewport, never this selection.
#[must_use]
pub const fn popup_source_slot(frame_slot: PreviewSlot, _compare_hold: bool) -> PreviewSlot {
    frame_slot
}

/// Whether one rendered/coalesced arrival should be presented to the popup.
///
/// Presentable includes unfocused and occluded windows; minimization and an
/// unavailable surface still suppress presentation. The main governor is not
/// consulted here.
#[must_use]
pub const fn popup_presents_coalesced_arrival(
    frame_ready: bool,
    live: bool,
    minimized: bool,
    presentable: bool,
) -> bool {
    frame_ready && live && !minimized && presentable
}

/// Whether an expose/resize redraw should re-present the last composited slot.
/// This is independent of capture arrival, but has the same lifecycle gates.
#[must_use]
pub const fn popup_presents_repaint(
    repaint: bool,
    live: bool,
    minimized: bool,
    presentable: bool,
) -> bool {
    repaint && live && !minimized && presentable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portrait_initial_window_size_preserves_aspect_and_clamps_to_monitor() {
        let size = initial_window_size_for(
            OutputPreset::P720,
            OutputOrientation::Portrait,
            (1920, 1080),
        )
        .expect("usable monitor yields portrait popup size");
        assert_eq!(size, (486, 864));
        assert!(size.1 <= 864);
        assert_eq!(size.0 as u64 * 16, size.1 as u64 * 9);
        assert_eq!(
            initial_window_size_or_preset_for(
                OutputPreset::P720,
                OutputOrientation::Portrait,
                None
            ),
            (720, 1280)
        );
        assert_eq!(
            initial_window_size(OutputPreset::P720, (1920, 1080)),
            initial_window_size_for(
                OutputPreset::P720,
                OutputOrientation::Landscape,
                (1920, 1080)
            )
        );
        assert_eq!(
            initial_window_size_or_preset(OutputPreset::P720, None),
            (1280, 720)
        );
    }
}
