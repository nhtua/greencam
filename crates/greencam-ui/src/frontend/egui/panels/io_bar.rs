//! Top I/O Bar (M5 plan Task 9;
//! [`ui-ux.md`](../../../../../../docs/modules/m5-desktop-ui/ui-ux.md) §4.1):
//! the slim 48 px bar — the reserved 32×32 logo slot, Camera selector,
//! `[⚙ Camera & Output]` popover
//! (capture mode/FPS, Resolution, Fit/Fill, Mirror toggles, UI Scale), Sink
//! selector, the unified Start/Stop/Stop-retrying CTA, the status tally
//! pill, and the retry countdown.
//!
//! Pure presentation: reads state from [`AppController`] accessors
//! ([`AppController::cta`], [`AppController::prefs`],
//! [`AppController::retry_countdown`], [`AppController::gpu_banner_phase`])
//! plus the shell-supplied [`IoBarCtx`] enumerations, and appends
//! [`UiCommand`]s / [`PanelIntent`]s to [`PanelOut`]. Zero inline
//! user-facing string literals (all copy via [`StringTable`]), zero
//! pipeline / `std::fs` calls.

use greencam_core::{DeniedBy, SinkState};
use greencam_io::RawCaptureFormat;

use crate::app::command::UiCommand;
use crate::app::controller::{AppController, Cta, GpuBannerPhase};
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::frontend::egui::panels::{PanelIntent, PanelOut};
use crate::frontend::egui::theme;

/// Fixed Top I/O Bar height (ui-ux §4.1: 48 px).
pub const IO_BAR_HEIGHT: f32 = 48.0;

/// UX-04: the logo slot reserved at the I/O bar's leading edge — 32×32 px,
/// identity chrome rather than a control group (ui-ux §4.1).
const LOGO_SLOT_SIZE: f32 = 32.0;

/// Embedded 128×128 RGBA app icon for the leading I/O-bar logo slot.
const LOGO_ICON_PNG: &[u8] = include_bytes!("../../../../assets/icon-128x128.png");
/// GitHub Issues URL opened by the top-bar Menu → Help item.
const HELP_ISSUES_URL: &str = "https://github.com/nhtua/greencam/issues";

/// One enumerated capture device for the Camera dropdown. The shell filters
/// GreenCam's own `v4l2loopback` output node (self-capture loopback guard,
/// ui-ux §4.1) and appends `Mock Camera (Synthetic)` — names arrive as data,
/// never panel literals.
#[derive(Clone, Debug)]
pub struct CameraOption {
    /// Stable device id (stored in `DeviceViewPrefs::camera_id`).
    pub id: String,
    /// Friendly name shown in the dropdown.
    pub name: String,
}

/// One enumerated output sink for the Sink dropdown; the shell lists
/// `Preview (In-App)` first, then platform virtual cameras (unready sinks
/// stay selectable, ui-ux §4.1).
#[derive(Clone, Debug)]
pub struct SinkOption {
    /// Stable sink id (stored in `DeviceViewPrefs::sink_id`).
    pub id: String,
    /// Friendly name shown in the dropdown.
    pub name: String,
}

/// One negotiated/requested capture format for the `Capture Mode & FPS`
/// popover section (ui-ux §4.1; e.g. 1080p60 Raw YUYV vs 1080p30 MJPG).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureModeOption {
    /// Requested frame rate.
    pub fps: u32,
    /// `true` = MJPG-compressed capture, `false` = raw YUYV.
    pub mjpg: bool,
}

/// Shell-supplied state the bar cannot derive from the view model alone
/// (device/sink enumeration lives in `greencam-io`; the frozen
/// `UiViewModel` carries none of it — see the Task 9 contract note in
/// [`super`]).
pub struct IoBarCtx<'a> {
    /// Enumerated capture devices (loopback-filtered by the shell).
    pub cameras: &'a [CameraOption],
    /// Negotiated/requested capture formats.
    pub capture_modes: &'a [CaptureModeOption],
    /// Output sinks, `Preview (In-App)` first.
    pub sinks: &'a [SinkOption],
    /// Current UI-facing sink state (drives the tally pill).
    pub sink_state: &'a SinkState,
    /// `true` while a virtual camera sink is actually live (drives the
    /// `● Virtual camera on` vs `○ Preview only` tally, ui-ux §4.1).
    pub virtual_camera_live: bool,
    /// Current `mirror_output` Look-draft value (the Look draft's mirror
    /// flag has no controller accessor yet — the shell supplies it).
    pub mirror_output: bool,
    /// Monotonic clock for the retry countdown.
    pub now_ms: u64,
    /// Finding 17 (ui-ux §4.1): negotiated capture dimensions — the dims
    /// half of the negotiated-mode row.
    pub capture_dims: (u32, u32),
    /// Finding 17 (ui-ux §4.1): the wire codec the device ACTUALLY
    /// negotiated — the codec half of the negotiated-mode row. `None` when
    /// the backend reports none (mock); the row is hidden, never invented.
    pub negotiated_codec: Option<RawCaptureFormat>,
}

/// The frozen-command mapping for the unified CTA (ui-ux §4.1 matrix):
/// only `"Stop retrying"` maps to a frozen [`UiCommand`]
/// ([`UiCommand::StopRetrying`]); Start/Stop are [`PanelIntent`]s the shell
/// translates into capture/output effects. `Starting…` is a transient
/// progress state (non-interactive) and `None` renders no button at all.
#[must_use]
pub fn cta_command(cta: Cta) -> Option<UiCommand> {
    match cta {
        Cta::StopRetrying => Some(UiCommand::StopRetrying),
        Cta::Start | Cta::Stop | Cta::Starting | Cta::None => None,
    }
}

/// Render the Top I/O Bar into `ui` (the shell places it as the first row
/// of the I/O region). Appends commands/intents to `out`. Returns the rect
/// of the reserved 32×32 logo slot at the leading edge (UX-04) — identity
/// chrome reserved for the real GreenCam asset, never a control.
pub fn io_bar(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
    out: &mut PanelOut,
) -> egui::Rect {
    let frame = egui::Frame::default()
        .fill(theme::BG_CHROME)
        .inner_margin(egui::vec2(theme::spacing::MD, 0.0));
    let logo_rect = frame
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), IO_BAR_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = theme::spacing::SM;
                    // UX-04: the reserved identity slot leads the bar — the
                    // camera selector is allocated strictly after it, so the
                    // selector can never fill it.
                    let logo = logo_slot(ui);
                    camera_selector(ui, controller, strings, ctx, out);
                    camera_output_popover(ui, controller, strings, ctx, out);
                    sink_selector(ui, controller, strings, ctx, out);
                    tools_menu(ui, strings, out);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        tally_pill(ui, controller, strings, ctx);
                        cta_button(ui, controller, strings, out);
                    });
                    logo.rect
                },
            )
            .inner
        })
        .inner;
    logo_rect
}

// ---------------------------------------------------------------------------
// Groups
// ---------------------------------------------------------------------------

/// Decodes and caches [`LOGO_ICON_PNG`] once per egui context (zero decode on
/// steady frames).
fn logo_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let key = egui::Id::new("greencam.io_bar.logo_texture");
    if let Some(handle) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return Some(handle);
    }
    let source =
        greencam_gpu::texture::AssetSource::EncodedPngBytes(std::sync::Arc::from(LOGO_ICON_PNG));
    let decoded =
        greencam_gpu::texture::decode_asset(&source, &greencam_gpu::limits::GpuLimits::default())
            .ok()?;
    let image = egui::ColorImage::from_rgba_premultiplied(
        [decoded.width as usize, decoded.height as usize],
        &decoded.pixels,
    );
    let handle = ctx.load_texture("greencam_logo", image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(key, handle.clone()));
    Some(handle)
}

/// UX-04: reserve the 32×32 logo slot at the bar's leading edge and paint the
/// GreenCam icon. Hover sense only — NOT a button (no action to bind). The
/// camera selector is allocated after this slot, so it can never fill it.
fn logo_slot(ui: &mut egui::Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(LOGO_SLOT_SIZE, LOGO_SLOT_SIZE),
        egui::Sense::hover(),
    );
    if let Some(texture) = logo_texture(ui.ctx()) {
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter_at(rect)
            .image(texture.id(), rect, uv, egui::Color32::WHITE);
    } else {
        let radius = ui.visuals().widgets.inactive.corner_radius;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, radius, theme::BG_SURFACE);
        painter.rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.0, theme::BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }
    response
}

/// UX-04: the selector's visible label + hover tooltip, zero-alloc. A
/// matched, non-empty name is shown in full (the 150 px combo truncates it)
/// and carried by the tooltip; a blank or missing match falls back to the
/// frozen placeholder — the combo is never blank.
#[must_use]
fn selector_label<'a>(
    strings: &StringTable,
    placeholder: StrKey,
    matched_name: Option<&'a str>,
) -> (&'a str, Option<&'a str>) {
    match matched_name.filter(|name| !name.is_empty()) {
        Some(name) => (name, Some(name)),
        None => (strings.get(placeholder), None),
    }
}

/// The Camera dropdown (ui-ux §4.1). UX-04: a missing match (nothing
/// selected, or a stale id) renders the frozen `Select camera` placeholder
/// — never a blank combo; the matched name truncates in the 150 px box with
/// the full name on hover.
fn camera_selector(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
    out: &mut PanelOut,
) {
    let selected = controller.prefs().camera_id.as_deref();
    let matched = ctx
        .cameras
        .iter()
        .find(|c| Some(c.id.as_str()) == selected)
        .map(|c| c.name.as_str());
    let (current, tooltip) = selector_label(strings, StrKey::SelectCamera, matched);
    let ir = egui::ComboBox::from_id_salt("greencam.camera")
        .selected_text(current)
        .wrap_mode(egui::TextWrapMode::Truncate)
        .width(150.0)
        .show_ui(ui, |ui| {
            for camera in ctx.cameras {
                let is_selected = Some(camera.id.as_str()) == selected;
                if ui
                    .selectable_label(is_selected, camera.name.clone())
                    .clicked()
                    && !is_selected
                {
                    out.intent(PanelIntent::SelectCamera(Some(camera.id.clone())));
                }
            }
        });
    if let Some(text) = tooltip {
        ir.response.on_hover_text(text);
    }
}

/// Finding 17 (ui-ux §4.1 "negotiated/requested format & rate"): the
/// negotiated-mode row text — `"{label}: {w}×{h} · {codec}"` using the codec
/// the device ACTUALLY negotiated. `None` codec yields `None`: the row is
/// hidden, never showing an invented codec (mock / codec-blind backend).
fn negotiated_row(
    strings: &StringTable,
    dims: (u32, u32),
    codec: Option<RawCaptureFormat>,
) -> Option<String> {
    let codec = codec?;
    let codec_label = match codec {
        RawCaptureFormat::Mjpg => strings.get(StrKey::CaptureCodecMjpg),
        _ => strings.get(StrKey::CaptureCodecRaw),
    };
    Some(format!(
        "{}: {}×{} · {}",
        strings.get(StrKey::CaptureNegotiatedLabel),
        dims.0,
        dims.1,
        codec_label
    ))
}

fn camera_output_popover(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
    out: &mut PanelOut,
) {
    let label = format!(
        "{} {}",
        strings.get(StrKey::GlyphSettings),
        strings.get(StrKey::IoBarCameraOutput)
    );
    ui.menu_button(label, |ui| {
        ui.spacing_mut().item_spacing.y = theme::spacing::XS;

        // Capture Mode & FPS (ui-ux §4.1, `05` §3).
        ui.small(egui::RichText::new(strings.get(StrKey::CaptureModeLabel)).weak());
        for mode in ctx.capture_modes {
            let codec = if mode.mjpg {
                strings.get(StrKey::CaptureCodecMjpg)
            } else {
                strings.get(StrKey::CaptureCodecRaw)
            };
            let mode_label = format!("{codec} · {} fps", mode.fps);
            let active = controller.prefs().capture_fps == mode.fps
                && controller.prefs().capture_mjpg == mode.mjpg;
            let mut selected = active;
            if ui.radio_value(&mut selected, true, mode_label).clicked() && !active {
                out.intent(PanelIntent::SetCaptureMode {
                    fps: mode.fps,
                    mjpg: mode.mjpg,
                });
            }
        }

        // Finding 17 (ui-ux §4.1 "negotiated/requested format & rate"): the
        // mode the device ACTUALLY negotiated — dims + wire codec, never the
        // requested one. Hidden when the backend reports no codec (mock), so
        // no invented codec is ever displayed.
        if let Some(row) = negotiated_row(strings, ctx.capture_dims, ctx.negotiated_codec) {
            ui.small(egui::RichText::new(row).weak());
        }

        ui.separator();

        // Output Resolution segmented 360p | 720p | 1080p.
        ui.small(egui::RichText::new(strings.get(StrKey::ResolutionLabel)).weak());
        ui.horizontal(|ui| {
            for resolution in [360_u32, 720, 1080] {
                let segment = format!("{resolution}p");
                let active = controller.prefs().output_resolution == resolution;
                let mut selected = active;
                if ui.radio_value(&mut selected, true, segment).clicked() && !active {
                    out.intent(PanelIntent::SetOutputResolution(resolution));
                }
            }
        });

        // Output fit — the OUTPUT-side preference
        // (`DeviceViewPrefs::aspect_fill`); UX-09 (Task 10) relabel:
        // labelled as output-side, never presented as preview-only zoom.
        // Fill crops, never stretches.
        ui.small(egui::RichText::new(strings.get(StrKey::OutputFitLabel)).weak());
        ui.horizontal(|ui| {
            for (fill, key) in [
                (false, StrKey::OutputFitContain),
                (true, StrKey::OutputFitCover),
            ] {
                let active = controller.prefs().aspect_fill == fill;
                let mut selected = active;
                if ui
                    .radio_value(&mut selected, true, strings.get(key))
                    .clicked()
                    && !active
                {
                    out.intent(PanelIntent::SetAspectFill(fill));
                }
            }
        });

        ui.separator();

        // Mirroring — the single canonical home (no duplicate in the bar).
        let mut mirror_preview = controller.prefs().mirror_preview;
        if ui
            .checkbox(
                &mut mirror_preview,
                strings.get(StrKey::MirrorPreviewToggle),
            )
            .changed()
            && mirror_preview != controller.prefs().mirror_preview
        {
            out.intent(PanelIntent::SetMirrorPreview(mirror_preview));
        }
        let mut mirror_output = ctx.mirror_output;
        if ui
            .checkbox(&mut mirror_output, strings.get(StrKey::MirrorOutputToggle))
            .changed()
            && mirror_output != ctx.mirror_output
        {
            out.intent(PanelIntent::SetMirrorOutput(mirror_output));
        }

        ui.separator();

        // UI Scale 100% | 125% | 150% | 200%.
        ui.small(egui::RichText::new(strings.get(StrKey::UiScaleLabel)).weak());
        ui.horizontal(|ui| {
            for scale in [1.0_f32, 1.25, 1.5, 2.0] {
                let percent = (scale * 100.0).round() as u32;
                let segment = format!("{percent}%");
                let active = (controller.prefs().ui_scale - scale).abs() < f32::EPSILON;
                let mut selected = active;
                if ui.radio_value(&mut selected, true, segment).clicked() && !active {
                    out.intent(PanelIntent::SetUiScale(scale));
                }
            }
        });
    });
}

/// The Output Sink dropdown (ui-ux §4.1). UX-04: same contract as the
/// camera selector — a missing match renders the frozen `Select output`
/// placeholder, never a blank combo; the matched name truncates with the
/// full name on hover.
fn sink_selector(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
    out: &mut PanelOut,
) {
    let selected = controller.prefs().sink_id.as_deref();
    let matched = ctx
        .sinks
        .iter()
        .find(|s| Some(s.id.as_str()) == selected)
        .map(|s| s.name.as_str());
    let (current, tooltip) = selector_label(strings, StrKey::SelectOutput, matched);
    let ir = egui::ComboBox::from_id_salt("greencam.sink")
        .selected_text(current)
        .wrap_mode(egui::TextWrapMode::Truncate)
        .width(150.0)
        .show_ui(ui, |ui| {
            for sink in ctx.sinks {
                let is_selected = Some(sink.id.as_str()) == selected;
                if ui
                    .selectable_label(is_selected, sink.name.clone())
                    .clicked()
                    && !is_selected
                {
                    out.intent(PanelIntent::SelectSink(Some(sink.id.clone())));
                }
            }
        });
    if let Some(text) = tooltip {
        ir.response.on_hover_text(text);
    }
}

/// Top-bar dropdown menu exposing Models, Plugins, Doctor (Install Dependencies),
/// and Help (GitHub Issues). Uses `ComboBox` so its triangle-down indicator and
/// framing match the adjacent Camera and Output dropdowns.
fn tools_menu(ui: &mut egui::Ui, strings: &StringTable, out: &mut PanelOut) {
    egui::ComboBox::from_id_salt("greencam.tools_menu")
        .selected_text(strings.get(StrKey::MenuTools))
        .width(84.0)
        .show_ui(ui, |ui| {
            if ui.button(strings.get(StrKey::MenuModels)).clicked() {
                out.intent(PanelIntent::OpenModelManager(None));
                ui.close();
            }
            if ui.button(strings.get(StrKey::MenuPlugins)).clicked() {
                out.intent(PanelIntent::OpenPluginManager(None));
                ui.close();
            }
            if ui
                .button(strings.get(StrKey::MenuDoctor))
                .on_hover_text(strings.get(StrKey::ActionInstallSystemDeps))
                .clicked()
            {
                out.intent(PanelIntent::LaunchVcamSetupHelper);
                ui.close();
            }
            ui.separator();
            if ui
                .button(strings.get(StrKey::MenuHelp))
                .on_hover_text(HELP_ISSUES_URL)
                .clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(HELP_ISSUES_URL));
                ui.close();
            }
        });
}

/// The unified primary CTA (ui-ux §4.1): one button, four labels, state
/// driven by [`AppController::cta`]. `Cta::None` (the remediation-only
/// `PermissionDenied` / `GpuDeviceLost` states) renders NO button — the
/// remediation row / GPU banner carries the labelled action (UX-01 dead end
/// removed: never a blank disabled placeholder). `Cta::Starting` renders the
/// frozen `"Starting…"` label as a neutral, non-interactive progress state.
///
/// UX-03: the CTA marks (▶ ■ ✕ ↻) are painted vectors — the runtime font
/// chain covers ■ and ↻ but NOT ▶ or ✕ (both were fallback boxes), and a
/// mixed painted/glyph CTA row would be visually inconsistent, so all four
/// are painted. The §4.1 matrix labels (`▶ Start` …) keep their semantics.
fn cta_button(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    out: &mut PanelOut,
) {
    let cta = controller.cta();
    let Some(key) = cta.label_key() else {
        // UX-01: no label → no button at all (was: a blank disabled
        // placeholder). The Remediation Sub-Row / GPU banner owns the action.
        return;
    };
    let label = strings.get(key);
    let (icon, icon_color, button) = match cta {
        Cta::Start => (
            theme::Icon::Play,
            theme::ACCENT_SIGNAL_ON,
            egui::Button::new(egui::RichText::new(label).color(theme::ACCENT_SIGNAL_ON))
                .fill(theme::ACCENT_SIGNAL),
        ),
        Cta::Stop => (
            theme::Icon::StopSquare,
            theme::TEXT_SECONDARY,
            egui::Button::new(label)
                .fill(theme::BG_SURFACE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER_STRONG)),
        ),
        Cta::StopRetrying => (
            theme::Icon::Cross,
            theme::STATE_WARN_ON,
            egui::Button::new(egui::RichText::new(label).color(theme::STATE_WARN_ON))
                .fill(theme::STATE_WARN),
        ),
        Cta::Starting => (
            theme::Icon::Spinner,
            theme::TEXT_SECONDARY,
            egui::Button::new(label)
                .fill(theme::BG_SURFACE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER_STRONG)),
        ),
        Cta::None => return,
    };
    if cta == Cta::Starting {
        // Transient activation progress (UX-01): labelled, neutral, and
        // non-interactive — the next status poll resolves it to `Stop` (sink
        // live) or the failed state's presentation, so it is never a dead
        // end. Non-clickable keeps no Stop/Start command racing the
        // in-flight activation.
        let _ = theme::icon_text_button(ui, false, button, icon, icon_color, label);
        return;
    }
    let resp = theme::icon_text_button(ui, true, button, icon, icon_color, label);
    if resp.clicked() {
        match cta_command(cta) {
            Some(command) => out.command(command),
            None => match cta {
                Cta::Start => out.intent(PanelIntent::CtaStart),
                Cta::Stop => out.intent(PanelIntent::CtaStop),
                Cta::StopRetrying | Cta::Starting | Cta::None => {}
            },
        }
    }
}

/// The status tally pill (ui-ux §4.1 7-state matrix) + the retry countdown
/// (`state.info.text`; countdown ticks are never AccessKit-announced,
/// ui-ux §5).
///
/// UX-03: the tally marks are painted vectors — `●`/`▲`/`⊘` did not render in
/// the proportional font chain (fallback boxes) and `○`/`↻`/`⚠` would be
/// visually inconsistent beside them, so the whole set is painted.
fn tally_pill(
    ui: &mut egui::Ui,
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
) {
    let (glyph_key, label, color) = tally_for(controller, strings, ctx);
    let icon = tally_icon(glyph_key);
    ui.horizontal(|ui| {
        let mark = ui
            .allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover())
            .1;
        theme::paint_icon(&ui.painter_at(mark.rect), mark.rect, icon, color);
        ui.add(
            egui::Label::new(
                egui::RichText::new(label)
                    .color(color)
                    .font(theme::caption_font()),
            )
            .truncate(),
        );
    });
    if let Some(seconds) = controller.retry_countdown(ctx.now_ms) {
        ui.small(
            egui::RichText::new(strings.retry_countdown(seconds)).color(theme::STATE_INFO_TEXT),
        );
    }
}

/// UX-03: the painted mark for a tally glyph key (the pure [`tally_for`]
/// matrix decision is unchanged — only the rendering moved from font glyphs
/// to vector primitives).
#[must_use]
pub fn tally_icon(key: StrKey) -> theme::Icon {
    match key {
        StrKey::GlyphDot => theme::Icon::Dot,
        StrKey::GlyphCircle => theme::Icon::Circle,
        StrKey::GlyphWarn => theme::Icon::TriangleUp,
        StrKey::GlyphDenied => theme::Icon::Denied,
        StrKey::GlyphSpinner => theme::Icon::Spinner,
        // `⚠ GPU Recovered` — the painted warning triangle carries the same
        // semantics as the glyph it replaces.
        _ => theme::Icon::TriangleUp,
    }
}

/// Pure tally-pill decision (ui-ux §4.1 matrix): `(glyph key, label, color)`
/// for the current sink state, virtual-camera liveness, and GPU banner
/// phase. Split out so the 7-state matrix is unit-testable headless.
#[must_use]
pub fn tally_for(
    controller: &AppController,
    strings: &StringTable,
    ctx: &IoBarCtx<'_>,
) -> (StrKey, String, egui::Color32) {
    match ctx.sink_state {
        SinkState::Ready => {
            if controller.preview_window_live() {
                // M10 presentation is not a virtual-camera sink. Keep the
                // tally honest and independent of `ActiveSink`.
                (
                    StrKey::GlyphDot,
                    strings.get(StrKey::TallyPreviewWindowOn).to_owned(),
                    theme::ACCENT_SIGNAL_TEXT,
                )
            } else if ctx.virtual_camera_live {
                // UX-01 / M5 UX remediation Task 2: the live tally names the
                // sink through the frozen formatter (`"Virtual camera on —
                // <sink>"`); the plain key is the fallback when no live
                // identity is cached (headless fixtures drive `ctx` directly).
                let label = match controller.active_sink() {
                    Some(sink) => strings.tally_virtual_camera_on_sink(&sink.id),
                    None => strings.get(StrKey::TallyVirtualCameraOn).to_owned(),
                };
                (StrKey::GlyphDot, label, theme::ACCENT_SIGNAL_TEXT)
            } else {
                (
                    StrKey::GlyphCircle,
                    strings.get(StrKey::TallyPreviewOnly).to_owned(),
                    theme::TEXT_SECONDARY,
                )
            }
        }
        SinkState::PermissionDenied { denied_by, .. } => (
            StrKey::GlyphDenied,
            format!(
                "{} ({})",
                strings.get(StrKey::TallyPermissionDenied),
                denied_by_label(*denied_by)
            ),
            theme::STATE_ERROR_TEXT,
        ),
        SinkState::NeedsSystemInstall { .. } => (
            StrKey::GlyphWarn,
            strings.get(StrKey::TallyNeedsSystemInstall).to_owned(),
            theme::STATE_WARN_TEXT,
        ),
        SinkState::DeviceBusy => (
            StrKey::GlyphWarn,
            strings.get(StrKey::TallyCameraBusy).to_owned(),
            theme::STATE_WARN_TEXT,
        ),
        SinkState::DeviceLost => (
            StrKey::GlyphWarn,
            strings.get(StrKey::TallyDisconnected).to_owned(),
            theme::STATE_WARN_TEXT,
        ),
        SinkState::ProducerNotConnected => (
            StrKey::GlyphSpinner,
            strings.get(StrKey::TallyConnecting).to_owned(),
            theme::STATE_INFO_TEXT,
        ),
        SinkState::GpuDeviceLost => match controller.gpu_banner_phase() {
            GpuBannerPhase::Recovering => (
                StrKey::GlyphSpinner,
                strings.get(StrKey::BannerRecoveringGpu).to_owned(),
                theme::STATE_INFO_TEXT,
            ),
            GpuBannerPhase::Recovered => (
                StrKey::GlyphAlert,
                strings.get(StrKey::BannerGpuRecovered).to_owned(),
                theme::STATE_WARN_TEXT,
            ),
            GpuBannerPhase::Hidden => (
                StrKey::GlyphSpinner,
                strings.get(StrKey::TallyConnecting).to_owned(),
                theme::STATE_INFO_TEXT,
            ),
        },
    }
}

/// The machine-readable `DeniedBy` detail printed beside the tally
/// (`05` §5: beside the string, never inside it). Data, not copy.
fn denied_by_label(denied_by: DeniedBy) -> String {
    match denied_by {
        DeniedBy::Policy => "policy".to_owned(),
        DeniedBy::Tcc => "tcc".to_owned(),
        DeniedBy::Consent => "consent".to_owned(),
        DeniedBy::Portal => "portal".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::i18n::StringTable;
    use crate::app::persistence::SettingsStore;
    use crate::app::port::{ActiveSink, MockPipeline};
    use crate::frontend::egui::panels::testutil;
    use crate::surface::PortHandle;
    use greencam_core::{HostPlatform, SinkKind, SinkState};

    fn options() -> (Vec<CameraOption>, Vec<CaptureModeOption>, Vec<SinkOption>) {
        (
            vec![
                CameraOption {
                    id: "cam-0".into(),
                    name: "FaceTime HD Camera".into(),
                },
                CameraOption {
                    id: "mock".into(),
                    name: "Mock Camera (Synthetic)".into(),
                },
            ],
            vec![
                CaptureModeOption {
                    fps: 60,
                    mjpg: false,
                },
                CaptureModeOption {
                    fps: 30,
                    mjpg: true,
                },
            ],
            vec![
                SinkOption {
                    id: "preview".into(),
                    name: "Preview (In-App)".into(),
                },
                SinkOption {
                    id: "v4l2loopback".into(),
                    name: "v4l2loopback".into(),
                },
            ],
        )
    }

    fn ctx<'a>(
        cameras: &'a [CameraOption],
        modes: &'a [CaptureModeOption],
        sinks: &'a [SinkOption],
        state: &'a SinkState,
    ) -> IoBarCtx<'a> {
        IoBarCtx {
            cameras,
            capture_modes: modes,
            sinks,
            sink_state: state,
            virtual_camera_live: false,
            mirror_output: false,
            now_ms: 1_000,
            capture_dims: (1920, 1080),
            negotiated_codec: None,
        }
    }

    /// Finding 17: the negotiated-mode row reports the codec the device
    /// ACTUALLY negotiated; an unknown codec hides the row instead of
    /// inventing one.
    #[test]
    fn negotiated_row_reports_the_actual_codec() {
        let strings = StringTable::new();
        assert_eq!(
            negotiated_row(&strings, (1920, 1080), Some(RawCaptureFormat::Mjpg)).as_deref(),
            Some("Negotiated: 1920×1080 · MJPG")
        );
        assert_eq!(
            negotiated_row(&strings, (640, 360), Some(RawCaptureFormat::Nv12)).as_deref(),
            Some("Negotiated: 640×360 · Raw YUYV")
        );
        assert_eq!(negotiated_row(&strings, (1920, 1080), None), None);
    }

    /// Acceptance: the bar renders across the full size × scale matrix for
    /// every state in the 7-state matrix.
    #[test]
    fn renders_across_sizes_scales_and_states() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let states = [
            SinkState::Ready,
            SinkState::PermissionDenied {
                denied_by: DeniedBy::Policy,
                remediation: std::borrow::Cow::Borrowed(""),
            },
            SinkState::NeedsSystemInstall {
                remediation: std::borrow::Cow::Borrowed(""),
            },
            SinkState::DeviceBusy,
            SinkState::DeviceLost,
            SinkState::ProducerNotConnected,
            SinkState::GpuDeviceLost,
        ];
        for state in &states {
            let (_dir, controller, _shared) = testutil::controller(state.clone());
            let c = ctx(&cameras, &modes, &sinks, state);
            for (width, height) in testutil::SIZES {
                for scale in testutil::SCALES {
                    let mut out = PanelOut::default();
                    testutil::headless(width, height, scale, Vec::new(), |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            io_bar(ui, &controller, &strings, &c, &mut out);
                        });
                    });
                    // No commands yet: nothing was clicked.
                    assert!(out.commands.is_empty());
                }
            }
        }
    }

    /// The 7-state CTA/tally matrix is decided correctly (pure logic).
    #[test]
    fn tally_matrix_matches_ui_ux() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let cases: Vec<(SinkState, StrKey)> = vec![
            (SinkState::Ready, StrKey::GlyphCircle),
            (
                SinkState::PermissionDenied {
                    denied_by: DeniedBy::Consent,
                    remediation: std::borrow::Cow::Borrowed(""),
                },
                StrKey::GlyphDenied,
            ),
            (
                SinkState::NeedsSystemInstall {
                    remediation: std::borrow::Cow::Borrowed(""),
                },
                StrKey::GlyphWarn,
            ),
            (SinkState::DeviceBusy, StrKey::GlyphWarn),
            (SinkState::DeviceLost, StrKey::GlyphWarn),
            (SinkState::ProducerNotConnected, StrKey::GlyphSpinner),
            (SinkState::GpuDeviceLost, StrKey::GlyphSpinner),
        ];
        for (state, glyph) in &cases {
            let (_dir, controller, _shared) = testutil::controller(state.clone());
            let c = ctx(&cameras, &modes, &sinks, state);
            let (got_glyph, label, _color) = tally_for(&controller, &strings, &c);
            assert_eq!(&got_glyph, glyph, "{state:?}");
            assert!(!label.is_empty(), "{state:?}");
        }
        // Virtual-camera liveness flips Ready to the ● tally.
        let (_dir, controller, _shared) = testutil::controller(SinkState::Ready);
        let mut c = ctx(&cameras, &modes, &sinks, &SinkState::Ready);
        c.virtual_camera_live = true;
        let (glyph, label, _color) = tally_for(&controller, &strings, &c);
        assert_eq!(glyph, StrKey::GlyphDot);
        assert_eq!(label, strings.get(StrKey::TallyVirtualCameraOn));
    }

    /// Only `StopRetrying` maps to a frozen UiCommand; Start/Stop are
    /// shell-translated intents; `Starting…` is a transient non-interactive
    /// progress state (M5 UX remediation Task 2 / UX-01).
    #[test]
    fn cta_command_mapping() {
        assert!(matches!(
            cta_command(Cta::StopRetrying),
            Some(UiCommand::StopRetrying)
        ));
        assert!(cta_command(Cta::Start).is_none());
        assert!(cta_command(Cta::Stop).is_none());
        assert!(cta_command(Cta::Starting).is_none());
        assert!(cta_command(Cta::None).is_none());
        assert_eq!(Cta::Starting.label_key(), Some(StrKey::CtaStarting));
    }

    #[test]
    fn preview_window_tally_is_not_a_virtual_camera() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let (_dir, mut controller, _shared) = testutil::controller(SinkState::Ready);
        let c = ctx(&cameras, &modes, &sinks, &SinkState::Ready);

        controller.set_preview_window_live(true);
        let (glyph, label, _color) = tally_for(&controller, &strings, &c);
        assert_eq!(glyph, StrKey::GlyphDot);
        assert_eq!(label, "Preview window on");
        assert_ne!(label, strings.get(StrKey::TallyVirtualCameraOn));
        assert_eq!(controller.cta(), Cta::Stop);
        assert!(controller.active_sink().is_none());

        controller.set_preview_window_live(false);
        let (_glyph, label, _color) = tally_for(&controller, &strings, &c);
        assert_eq!(label, strings.get(StrKey::TallyPreviewOnly));
        assert_eq!(controller.cta(), Cta::Start);
    }

    /// UX-01 / M5 UX remediation Task 2: while a virtual camera is live, the
    /// tally names the sink through the frozen formatter
    /// (`"Virtual camera on — <sink>"`), driven by the controller's cached
    /// `active_sink()` identity — never the bare `"Virtual camera on"`.
    #[test]
    fn live_tally_names_the_sink() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let tmp = testutil::TempDir::new("tally-live-sink");
        let handle = PortHandle::new(MockPipeline {
            active_sink: Some(ActiveSink {
                id: "v4l2loopback".into(),
                kind: SinkKind::VirtualCamera,
                generation: 1,
            }),
            ..MockPipeline::default()
        });
        let mut controller = AppController::new(
            Box::new(handle),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );
        let _ = controller.build_view_model(1_000);
        assert_eq!(controller.cta(), Cta::Stop);

        let mut c = ctx(&cameras, &modes, &sinks, &SinkState::Ready);
        c.virtual_camera_live = true;
        let (glyph, label, _color) = tally_for(&controller, &strings, &c);
        assert_eq!(glyph, StrKey::GlyphDot);
        assert_eq!(label, strings.tally_virtual_camera_on_sink("v4l2loopback"));
        assert_eq!(label, "Virtual camera on — v4l2loopback");
    }

    /// A `DeviceBusy` status arms the retry backoff → the CTA becomes
    /// `"Stop retrying"`, whose click path emits the frozen command.
    #[test]
    fn busy_status_arms_stop_retrying_cta() {
        let busy = SinkState::DeviceBusy;
        let (_dir, mut controller, _shared) = testutil::controller(busy.clone());
        let _vm = controller.build_view_model(1_000);
        assert_eq!(controller.cta(), Cta::StopRetrying);
        assert!(matches!(
            cta_command(controller.cta()),
            Some(UiCommand::StopRetrying)
        ));
        // The countdown line is live while the backoff is armed.
        assert!(controller.retry_countdown(1_000).is_some());
    }

    // -------------------------------------------------------------------------
    // UX-04: reserved logo slot + explicit blank-selector placeholders
    // -------------------------------------------------------------------------

    /// One headless frame of the full bar on a fresh accesskit-enabled
    /// context; returns the frame output and the emitted panel outputs.
    fn render_bar(
        controller: &AppController,
        strings: &StringTable,
        c: &IoBarCtx<'_>,
        width: f32,
        height: f32,
        scale: f32,
    ) -> (egui::FullOutput, PanelOut) {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        ctx.enable_accesskit();
        let mut out = PanelOut::default();
        let frame = testutil::headless_in(&ctx, width, height, scale, Vec::new(), |ui| {
            io_bar(ui, controller, strings, c, &mut out);
        });
        (frame, out)
    }

    /// The rendered rect of the ComboBox whose AccessKit value equals
    /// `value` (these fixtures leave nothing selected → the frozen
    /// placeholders; a matched fixture passes its name).
    fn combo_rect(out: &egui::FullOutput, value: &str) -> egui::Rect {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        update
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == egui::accesskit::Role::ComboBox)
            .find(|(_, node)| node.value() == Some(value))
            .map(|(_, node)| node.bounds().expect("combo node has bounds"))
            .map(|b| {
                egui::Rect::from_two_pos(
                    egui::pos2(b.x0 as f32, b.y0 as f32),
                    egui::pos2(b.x1 as f32, b.y1 as f32),
                )
            })
            .expect("combo node found")
    }

    /// The AccessKit `value()` of every ComboBox node in a rendered frame —
    /// UX-04 assertions run against the rendered tree, so the placeholder
    /// must actually reach the screen, not just the decision function.
    fn combo_values(out: &egui::FullOutput) -> Vec<Option<&str>> {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        update
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == egui::accesskit::Role::ComboBox)
            .map(|(_, node)| node.value())
            .collect()
    }

    /// UX-04 acceptance: the logo slot is a 32×32 non-button rect at the
    /// bar's leading edge at every size × scale — and the camera selector
    /// is allocated strictly after it, so it can never fill the slot.
    #[test]
    fn ux04_logo_slot_is_32px_non_button_at_leading_edge() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let state = SinkState::Ready;
        let (_dir, controller, _shared) = testutil::controller(state.clone());
        let c = ctx(&cameras, &modes, &sinks, &state);

        // The slot in isolation: exact 32×32, hover-only — not a button
        // (the review allows one only with a real action; there is none).
        testutil::headless(1024.0, 768.0, 1.0, Vec::new(), |ui| {
            let resp = logo_slot(ui);
            assert_eq!(resp.rect.size(), egui::vec2(32.0, 32.0));
            assert!(
                !resp.sense.interactive(),
                "the logo slot must stay a non-interactive placeholder"
            );
            assert!(
                logo_texture(ui.ctx()).is_some(),
                "embedded icon-128x128.png must decode and cache"
            );
        });

        // Placement across every captured size × every acceptance scale.
        for (width, height) in [(1024.0, 768.0), (1440.0, 900.0), (932.0, 618.0)] {
            for scale in testutil::SCALES {
                let egui_ctx = egui::Context::default();
                theme::apply(&egui_ctx);
                egui_ctx.enable_accesskit();
                let content_left = std::cell::Cell::new(f32::NAN);
                let logo = std::cell::Cell::new(egui::Rect::ZERO);
                let frame =
                    testutil::headless_in(&egui_ctx, width, height, scale, Vec::new(), |ui| {
                        content_left.set(ui.min_rect().left());
                        logo.set(io_bar(
                            ui,
                            &controller,
                            &strings,
                            &c,
                            &mut PanelOut::default(),
                        ));
                    });
                let at = format!("{width}×{height} @ {scale}");
                assert_eq!(logo.get().size(), egui::vec2(32.0, 32.0), "{at}");
                // Leading edge: the slot starts exactly one frame margin
                // into the bar content — nothing renders before it.
                assert!(
                    (logo.get().left() - (content_left.get() + theme::spacing::MD)).abs() < 0.01,
                    "{at}: slot not at the leading edge: {:?} vs content left {}",
                    logo.get(),
                    content_left.get()
                );
                // The camera selector starts exactly one item spacing after
                // the slot: allocated after it, never filling it, and
                // vertically aligned with the bar's content row.
                let camera = combo_rect(&frame, "Select camera");
                assert!(
                    (camera.left() - (logo.get().right() + theme::spacing::SM)).abs() < 0.01,
                    "{at}: camera selector does not start after the slot: {camera:?} vs {:?}",
                    logo.get()
                );
                assert!(
                    (logo.get().center().y - camera.center().y).abs() < 0.01,
                    "{at}: slot not vertically aligned with the bar content"
                );
            }
        }
    }

    /// UX-04 acceptance: a blank selection renders the frozen placeholders —
    /// `Select camera` / `Select output` — never an empty combo; a stale id
    /// that matches nothing renders the placeholder too; a matched selection
    /// shows its friendly name. Asserted on the rendered AccessKit tree.
    #[test]
    fn ux04_blank_selection_renders_frozen_placeholders() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let state = SinkState::Ready;
        let c = ctx(&cameras, &modes, &sinks, &state);

        // Nothing selected (fresh controller): both combos show their
        // frozen placeholder.
        let (_dir, controller, _shared) = testutil::controller(state.clone());
        assert!(controller.prefs().camera_id.is_none());
        assert!(controller.prefs().sink_id.is_none());
        let (out, _bar_out) = render_bar(&controller, &strings, &c, 1024.0, 768.0, 1.0);
        let values = combo_values(&out);
        assert!(
            values.contains(&Some("Select camera")),
            "camera combo must show the frozen placeholder: {values:?}"
        );
        assert!(
            values.contains(&Some("Select output")),
            "sink combo must show the frozen placeholder: {values:?}"
        );
        assert!(
            !values.contains(&Some("")),
            "no combo may render blank: {values:?}"
        );

        // A stale id that matches no enumerated option renders the
        // placeholder too (the blank-combo regression UX-04 pins).
        let (_dir2, mut controller2, _shared2) = testutil::controller(SinkState::Ready);
        let mut prefs = controller2.prefs().clone();
        prefs.camera_id = Some("no-such-camera".to_owned());
        prefs.sink_id = Some("no-such-sink".to_owned());
        controller2
            .apply_device_prefs(prefs)
            .expect("persist prefs");
        let (out, _bar_out) = render_bar(&controller2, &strings, &c, 1024.0, 768.0, 1.0);
        let values = combo_values(&out);
        assert!(values.contains(&Some("Select camera")), "{values:?}");
        assert!(values.contains(&Some("Select output")), "{values:?}");
        assert!(!values.contains(&Some("")), "{values:?}");

        // A matched selection shows the friendly name instead.
        let (_dir3, mut controller3, _shared3) = testutil::controller(SinkState::Ready);
        let mut prefs = controller3.prefs().clone();
        prefs.camera_id = Some("cam-0".to_owned());
        prefs.sink_id = Some("preview".to_owned());
        controller3
            .apply_device_prefs(prefs)
            .expect("persist prefs");
        let (out, _bar_out) = render_bar(&controller3, &strings, &c, 1024.0, 768.0, 1.0);
        let values = combo_values(&out);
        assert!(
            values.contains(&Some("FaceTime HD Camera")),
            "camera combo must show the selected name: {values:?}"
        );
        assert!(
            values.contains(&Some("Preview (In-App)")),
            "sink combo must show the selected name: {values:?}"
        );
    }

    /// UX-04 acceptance: the selected name stays visible — the combo keeps
    /// its 150 px floor, a name far wider than the bar is truncated inside
    /// it (Truncate mode), and the full name rides the hover tooltip (the
    /// pure decision pins the tooltip: egui tooltips are not observable
    /// headlessly).
    #[test]
    fn ux04_selected_name_truncates_with_full_tooltip() {
        // The presentation decision: a matched non-empty name is shown in
        // full AND carried by the tooltip; a blank or missing match falls
        // back to the frozen placeholder with no tooltip.
        let strings = StringTable::new();
        let long = "Ultra Wide Master 9000 Mk II — Front Studio Camera".to_owned();
        assert_eq!(
            selector_label(&strings, StrKey::SelectCamera, Some(&long)),
            (long.as_str(), Some(long.as_str()))
        );
        assert_eq!(
            selector_label(&strings, StrKey::SelectCamera, None),
            ("Select camera", None)
        );
        assert_eq!(
            selector_label(&strings, StrKey::SelectOutput, Some("")),
            ("Select output", None)
        );

        let (cameras, modes, sinks) = options();
        let state = SinkState::Ready;

        // Rendered: the 150 px floor holds for a short name...
        let (_dir, mut controller, _shared) = testutil::controller(state.clone());
        let mut prefs = controller.prefs().clone();
        prefs.camera_id = Some("cam-0".to_owned());
        prefs.sink_id = Some("v4l2loopback".to_owned());
        controller.apply_device_prefs(prefs).expect("persist prefs");
        let c = ctx(&cameras, &modes, &sinks, &state);
        let (out, _bar_out) = render_bar(&controller, &strings, &c, 1024.0, 768.0, 1.0);
        let short = combo_rect(&out, "FaceTime HD Camera");
        assert!(
            (short.width() - 150.0).abs() < 0.5,
            "combo must keep its 150 px floor: {short:?}"
        );

        // ...and a name far wider than the bar truncates inside the bar
        // instead of expanding the combo (Truncate mode; Extend would grow
        // it past the window).
        let long_name = "L".repeat(400);
        let cameras_long = vec![CameraOption {
            id: "long".into(),
            name: long_name.clone(),
        }];
        let (_dir2, mut controller2, _shared2) = testutil::controller(SinkState::Ready);
        let mut prefs = controller2.prefs().clone();
        prefs.camera_id = Some("long".to_owned());
        controller2
            .apply_device_prefs(prefs)
            .expect("persist prefs");
        let c2 = ctx(&cameras_long, &modes, &sinks, &state);
        let (out, _bar_out) = render_bar(&controller2, &strings, &c2, 1024.0, 768.0, 1.0);
        let wide = combo_rect(&out, &long_name);
        assert!(
            wide.width() > 150.0 && wide.width() < 1024.0,
            "an overlong name must truncate inside the bar, not expand: {wide:?}"
        );
    }

    // -------------------------------------------------------------------------
    // UX-09 (Task 10): output-side fit relabel in the popover
    // -------------------------------------------------------------------------

    /// The bounds of the first node with the given role whose text equals
    /// `text` — controls carry text in `label`, Label-role widgets in
    /// `value` (accesskit convention, same as the shell tests' reader).
    fn node_rect(out: &egui::FullOutput, role: egui::accesskit::Role, text: &str) -> egui::Rect {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        update
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == role)
            .find(|(_, node)| node.label().or(node.value()) == Some(text))
            .map(|(_, node)| node.bounds().expect("node has bounds"))
            .map(|b| {
                egui::Rect::from_two_pos(
                    egui::pos2(b.x0 as f32, b.y0 as f32),
                    egui::pos2(b.x1 as f32, b.y1 as f32),
                )
            })
            .unwrap_or_else(|| panic!("no {role:?} node with text {text:?}"))
    }

    /// UX-09 (Task 10) acceptance: the Camera & Output popover's aspect
    /// control is labelled OUTPUT-side — the frozen `OutputFitLabel` section
    /// label plus the frozen "Fit (whole frame)" / "Fill (center-crop)"
    /// radios (never the bare "Fit"/"Fill" segment labels) — and clicking
    /// Fill emits the output-side `SetAspectFill(true)`. This popover path
    /// was never exercised by a test before Task 10.
    #[test]
    fn ux10_popover_aspect_fit_is_labelled_output_side() {
        let strings = StringTable::new();
        let (cameras, modes, sinks) = options();
        let state = SinkState::Ready;
        let (_dir, controller, _shared) = testutil::controller(state.clone());
        let c = ctx(&cameras, &modes, &sinks, &state);
        assert!(
            !controller.prefs().aspect_fill,
            "fresh controller starts on Fit (whole frame)"
        );

        // One context across frames: the popover's open state persists.
        let egui_ctx = egui::Context::default();
        theme::apply(&egui_ctx);
        egui_ctx.enable_accesskit();

        // Frame 1: the trigger button exists.
        let mut out1 = PanelOut::default();
        let frame1 = testutil::headless_in(&egui_ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            io_bar(ui, &controller, &strings, &c, &mut out1);
        });
        let trigger = node_rect(&frame1, egui::accesskit::Role::Button, "⚙ Camera & Output");

        // Frame 2: click the trigger — the popover opens in the same frame.
        let mut out2 = PanelOut::default();
        let frame2 = testutil::headless_in(
            &egui_ctx,
            1024.0,
            768.0,
            1.0,
            testutil::pointer_click(trigger.center()),
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut out2);
            },
        );
        // Output-side section label (frozen OutputFitLabel).
        let _section = node_rect(&frame2, egui::accesskit::Role::Label, "Output fit");
        let contain = node_rect(
            &frame2,
            egui::accesskit::Role::RadioButton,
            "Fit (whole frame)",
        );
        let cover = node_rect(
            &frame2,
            egui::accesskit::Role::RadioButton,
            "Fill (center-crop)",
        );
        assert!(
            contain.width() > 0.0 && cover.width() > 0.0,
            "both output-fit radios are rendered"
        );
        // The bare segment labels are gone from the popover.
        let update = frame2
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        for bare in ["Fit", "Fill"] {
            assert!(
                !update
                    .nodes
                    .iter()
                    .filter(|(_, node)| node.role() == egui::accesskit::Role::RadioButton)
                    .any(|(_, node)| node.label() == Some(bare)),
                "the bare {bare:?} segment label must be gone from the popover"
            );
        }

        // The pointer must ARRIVE over the radio in its own frame before the
        // click frame — a real pointer hovers before clicking; the
        // single-frame teleport is a headless artifact that egui's popup
        // hit-test does not register (verified empirically: hover-then-click
        // fires the intent, a same-frame move+press+release does not).
        let _hover = testutil::headless_in(
            &egui_ctx,
            1024.0,
            768.0,
            1.0,
            vec![egui::Event::PointerMoved(cover.center())],
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut PanelOut::default());
            },
        );

        // Click Fill (center-crop) — the output-side intent fires.
        let mut out3 = PanelOut::default();
        let _frame3 = testutil::headless_in(
            &egui_ctx,
            1024.0,
            768.0,
            1.0,
            testutil::pointer_click(cover.center()),
            |ui| {
                io_bar(ui, &controller, &strings, &c, &mut out3);
            },
        );
        assert!(
            out3.intents
                .iter()
                .any(|i| matches!(i, PanelIntent::SetAspectFill(true))),
            "clicking Fill (center-crop) emits the output-side intent: {:?}",
            out3.intents
        );
    }
}
