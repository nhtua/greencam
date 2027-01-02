//! Reusable zero-extra-pass 2.5D tactile widget kit (`DESIGN.md` §1, §5; TD-3).
//!
//! All widgets paint purely with `egui` / `epaint` primitives and
//! vertex-colored `epaint::Mesh` fills — zero new WGSL pipelines, zero
//! per-frame texture allocations, zero inline user-facing string literals,
//! and strict `unsafe_code = "forbid"`.

pub mod button;
pub mod card;
pub mod gradient;
pub mod sheet;
pub mod slider;
pub mod tabs;
pub mod toggle;

pub use button::{
    tactile_button, tactile_capsule_button, tactile_icon_button, tactile_painted_icon_button,
    ButtonTone,
};
pub use card::{elevated_card, sunken_well};
pub use gradient::{
    build_rounded_vertical_gradient_mesh, lerp_premultiplied, paint_focus_ring,
    paint_inner_top_shadow, paint_outer_rim, paint_rounded_vertical_gradient, paint_soft_shadow,
    paint_top_catchlight, soft_shadow, Elevation, CORNER_SEGMENTS,
};
pub use sheet::{pill_dropdown, sheet_container, sheet_frame};
pub use slider::{
    tactile_slider, tactile_slider_f32, SliderConfig, TactileSliderResponse, CLAMP_HINT_SECONDS,
    SLIDER_VALUE_GAP, SLIDER_VALUE_PILL_H, SLIDER_VALUE_PILL_W,
};
pub use tabs::segmented_tabs;
pub use toggle::{
    pill_toggle, pill_toggle_progress, TOGGLE_HEIGHT, TOGGLE_KNOB_SIZE, TOGGLE_WIDTH,
};
