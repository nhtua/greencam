//! Diagnostics Bar & Collapsible Drawer panel (M5 plan Task 10,
//! `ui-ux.md` §4.6; 2027 Quiet Broadcast Desk Task 11).
//!
//! Pure presentation: reads [`UiViewModel`] + [`StringTable`] +
//! [`AppController`] read accessors + [`FoldedDiagnostics`] (Task 5) +
//! shell-supplied [`DiagnosticsBarData`], appends [`UiCommand`]s, and emits
//! panel-local [`DiagnosticsAction`]s for ops the frozen `UiCommand` set
//! cannot express. Zero inline user-facing string literals; zero pipeline or
//! `std::fs` calls.
//!
//! Layout: airy 32 pt status strip (truncation priority: capture summary
//! → VRAM → UI Δ → gate pill always kept; clickable `Over` pill reveals the
//! heavier-layer detail) + collapsible 288 pt drawer (`Timing | Engine |
//! Plugins` tabs via [`segmented_tabs`] at `< 1440 pt`, 3 elevated cards at
//! `≥ 1440 pt`) + opt-in sunken Logs well.

use egui::{
    pos2, vec2, Align, Button, Color32, CornerRadius, Frame, Id, Label, Layout, Margin, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, WidgetType,
};

use greencam_core::budget::SYSTEM_GATE_RAW_YUV_P95_NS;
use greencam_core::{LogChannel, LogLevel, StageId, StageSummary};
use greencam_plugin::manifest::PluginManifest;
use greencam_plugin::state::{PluginState, PluginTier};

use crate::app::command::UiCommand;
use crate::app::controller::AppController;
use crate::app::diagnostics::{CaptureClass, FoldedDiagnostics, GateStatus};
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::view_model::UiViewModel;
use crate::frontend::egui::theme::{self, ResolvedTheme, ThemePalette};
use crate::frontend::egui::widgets::{
    elevated_card, paint_outer_rim, paint_rounded_vertical_gradient, paint_soft_shadow,
    paint_top_catchlight, segmented_tabs, soft_shadow, sunken_well, tactile_painted_icon_button,
    ButtonTone, Elevation,
};

/// Compact status-strip height (`ui-ux` §4.6; 2027 redesign TD-7).
pub const BAR_HEIGHT: f32 = 32.0;
/// Issues URL opened by the diagnostics-bar `? Help` button (matches `io_bar.rs`).
const HELP_DOCS_URL: &str = "https://github.com/nhtua/greencam/issues";
/// Expanded drawer height (`ui-ux` §4.6 + extra room so the Logs bar is never clipped).
pub const DRAWER_HEIGHT: f32 = 288.0;
/// Scrollable monospace log area max height inside the expanded drawer when logs are enabled.
pub const LOG_VIEW_HEIGHT: f32 = 160.0;
/// Extra vertical space allocated to the drawer when the Log View is enabled.
pub const LOG_VIEW_EXTRA_HEIGHT: f32 = 216.0;
/// Responsive breakpoint: tabbed drawer below, 3 columns at/above.
pub const WIDE_BREAKPOINT: f32 = 1440.0;

/// Total expanded diagnostics height for the given log-view enabled state.
#[must_use]
pub const fn drawer_height(log_enabled: bool) -> f32 {
    if log_enabled {
        DRAWER_HEIGHT + LOG_VIEW_EXTRA_HEIGHT
    } else {
        DRAWER_HEIGHT
    }
}

/// Shell-supplied data for bar/drawer cells the frozen contracts don't
/// carry (capture summary, VRAM, pipeline cache, drops, timestamp source).
/// The Task 11 shell fills this from `StatusSnapshot`/runtime state — the
/// panel never touches the pipeline.
#[derive(Clone, Debug, Default)]
pub struct DiagnosticsBarData {
    /// Capture/decode summary, e.g. `"1080p60 YUYV · BT.709"` (preformatted
    /// by the shell; `None` hides the cell).
    pub capture_summary: Option<String>,
    /// VRAM used / total in MiB (mini-bar label).
    pub vram_used_mib: Option<f32>,
    pub vram_total_mib: Option<f32>,
    /// `true` → `GPU TIMESTAMP_QUERY` pill, `false` → CPU-estimate pill.
    pub timestamp_source_gpu: bool,
    /// PipelineCache occupancy `used / total`.
    pub pipeline_cache_used: Option<u32>,
    pub pipeline_cache_total: Option<u32>,
    /// Preview drops and 30 fps sheds counters (Engine tab).
    pub preview_drops: Option<u64>,
    pub fps_sheds: Option<u64>,
    /// Engine-tab inline amber warning.
    pub asset_budget_exceeded: bool,
}

/// Drawer tabs (frozen `DiagTab*` keys).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum DiagTab {
    #[default]
    Timing,
    Engine,
    Plugins,
}

/// Diagnostics operations the frozen `UiCommand` set cannot express. The
/// shell (Task 11) dispatches these; panel code never mutates the
/// controller itself (pure-presentation rule). The `Over`-pill layer
/// selection uses the frozen `UiCommand::SelectLayer` instead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DiagnosticsAction {
    /// `[Disable]` affordance on the heaviest-layer detail row
    /// (controller `set_layer_enabled`).
    DisableLayer { instance_id: u64 },
    /// Expand chevron / `Cmd/Ctrl+5`: persist the drawer open state
    /// (`DeviceViewPrefs::diagnostics_open`).
    SetDrawerOpen { open: bool },
    /// Open the Plugin Manager modal on the `Installed` tab.
    OpenPluginManager,
    /// Enable or disable live in-app log collection (default: disabled).
    SetLogEnabled { enabled: bool },
    /// Toggle a log severity level filter.
    SetLogLevel { level: LogLevel, enabled: bool },
    /// Toggle a log source channel filter.
    SetLogChannel { channel: LogChannel, enabled: bool },
    /// Clear currently buffered in-app logs.
    ClearLogs,
}

/// Persistent UI state for the Diagnostics panel (owned by the Task 11
/// shell across frames).
#[derive(Clone, Debug, Default)]
pub struct DiagnosticsPanelState {
    /// Active drawer tab (tabbed layout only).
    pub tab: DiagTab,
    /// `Over` gate pill expanded (heaviest-layer detail visible).
    pub gate_pill_expanded: bool,
    /// Shell-mirrored Log View enabled state (default: `false`), kept in sync
    /// with `greencam_core::logging::set_enabled` so layout/window-lock math
    /// stays per-shell and race-free across parallel headless tests.
    pub log_view_open: bool,
    /// Timestamp (egui input time) when the user clicked Copy in the log view (2 s feedback).
    pub logs_copied_at: Option<f64>,
    /// Last `greencam_core::logging::generation()` folded into `cached_log_text`.
    pub cached_log_gen: u64,
    /// Cached formatted log output so quiet frames do zero string allocations.
    pub cached_log_text: String,
}

fn chrome_fill(resolved: &ResolvedTheme) -> Color32 {
    if resolved.reduce_transparency {
        resolved.palette.chrome_opaque
    } else {
        resolved.palette.chrome_glass
    }
}

fn paint_top_hairline(ui: &Ui, rect: egui::Rect, color: Color32) {
    let ppp = ui.ctx().pixels_per_point();
    let hair = theme::physical_hairline(1.0, ppp);
    let y = theme::snap_to_physical(rect.top(), ppp);
    ui.painter().line_segment(
        [pos2(rect.left(), y), pos2(rect.right(), y)],
        Stroke::new(hair, color),
    );
}

fn gate_colors(
    ui: &Ui,
    palette: &ThemePalette,
    status: GateStatus,
) -> (theme::Icon, Color32, Color32) {
    let visuals = ui.visuals();
    match status {
        GateStatus::Ok => (
            theme::Icon::Dot,
            palette.accent_signal_text,
            palette.state_ok_bg,
        ),
        GateStatus::NearBudget => (
            theme::Icon::TriangleUp,
            visuals.warn_fg_color,
            palette.state_warn_bg,
        ),
        GateStatus::OverBudget => (
            theme::Icon::Cross,
            visuals.error_fg_color,
            palette.state_error_bg,
        ),
    }
}

/// Compact 2.5D pill button sized to fit inside the 32 pt strip while keeping
/// `label` as the AccessKit name and `height >= 24 pt`.
fn strip_pill_button(
    ui: &mut Ui,
    label: &str,
    tooltip: Option<&str>,
    height: f32,
    palette: &ThemePalette,
) -> egui::Response {
    let font = theme::medium_font();
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, palette.text_primary);
    let desired = vec2(
        (galley.size().x + theme::spacing::LG).max(theme::MIN_HIT_TARGET),
        height,
    );
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let pressed = resp.is_pointer_button_down_on();
        let y_offset = if pressed { 0.5 } else { 0.0 };
        let draw_rect = rect.translate(vec2(0.0, y_offset));
        let radius = draw_rect.height() * 0.5;
        let (top, bottom) = if pressed {
            (palette.bg_surface_hover, palette.bg_surface_hover)
        } else if hovered {
            (palette.bg_surface_elevated, palette.bg_surface_hover)
        } else {
            (palette.surface_grad_top, palette.surface_grad_bottom)
        };
        let painter = ui.painter();
        if !pressed {
            paint_soft_shadow(
                painter,
                draw_rect,
                radius,
                soft_shadow(palette, Elevation::Low),
            );
        }
        paint_rounded_vertical_gradient(painter, draw_rect, radius, top, bottom);
        paint_outer_rim(painter, draw_rect, radius, palette.rim_outer);
        paint_top_catchlight(painter, draw_rect, radius, palette.rim_specular);
        let text_pos = pos2(
            draw_rect.center().x - galley.size().x * 0.5,
            draw_rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, palette.text_primary);
    }
    let resp = if let Some(tip) = tooltip {
        resp.on_hover_text(tip)
    } else {
        resp
    };
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    resp
}

/// Capsule filter toggle pill used in the opt-in Logs bar.
fn filter_pill_toggle(
    ui: &mut Ui,
    label: &str,
    active: bool,
    palette: &ThemePalette,
) -> egui::Response {
    let fg = if active {
        palette.accent_signal_text
    } else {
        palette.text_secondary
    };
    let bg = if active {
        palette.state_ok_bg
    } else {
        palette.bg_surface
    };
    let stroke_color = if active {
        palette.accent_signal
    } else {
        palette.rim_outer
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::caption_font(), fg);
    let desired = vec2(galley.size().x + theme::spacing::MD, 22.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if ui.is_rect_visible(rect) {
        let radius = rect.height() * 0.5;
        let fill = if resp.hovered() && !active {
            palette.bg_surface_hover
        } else {
            bg
        };
        let painter = ui.painter();
        painter.rect_filled(rect, radius, fill);
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, stroke_color),
            StrokeKind::Inside,
        );
        let text_pos = pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, fg);
    }
    let enabled = ui.is_enabled();
    resp.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, enabled, active, label));
    resp
}

/// Compact rounded badge pill for mono status captions (e.g. timestamp source).
fn mono_caption_pill(ui: &mut Ui, text: &str, palette: &ThemePalette) {
    Frame::new()
        .fill(palette.bg_sunken)
        .stroke(Stroke::new(1.0, palette.border_subtle))
        .corner_radius(CornerRadius::same(99))
        .inner_margin(Margin::symmetric(theme::spacing::SM as i8, 3))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(theme::mono_font())
                    .color(palette.text_muted),
            );
        });
}

/// Render the diagnostics bar (and the drawer below it when open) into
/// `ui` (`ui-ux` §4.6). The shell positions the strip at the window bottom.
///
/// UX-03: the status glyphs (● ▲ ✕ ▾ ▴) were fallback boxes in the
/// proportional font chain — the gate-pill status marks and the drawer
/// chevrons are painted vectors from [`theme`] now.
#[allow(clippy::too_many_arguments)]
pub fn render(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    manifests: &[PluginManifest],
    folded: &FoldedDiagnostics,
    data: &DiagnosticsBarData,
    state: &mut DiagnosticsPanelState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<DiagnosticsAction>,
) {
    let drawer_open = ctrl.prefs().diagnostics_open;
    render_bar(
        ui,
        vm,
        strings,
        ctrl,
        folded,
        data,
        drawer_open,
        state,
        out,
        actions,
    );
    if drawer_open {
        render_drawer(
            ui, vm, strings, ctrl, manifests, folded, data, state, out, actions,
        );
    }
}

// ---------------------------------------------------------------------------
// Airy 32 pt status strip
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn render_bar(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    folded: &FoldedDiagnostics,
    data: &DiagnosticsBarData,
    drawer_open: bool,
    state: &mut DiagnosticsPanelState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<DiagnosticsAction>,
) {
    let resolved = theme::resolved_theme(ui.ctx());
    let palette = resolved.palette;
    let bar_resp = Frame::new()
        .fill(chrome_fill(&resolved))
        // Zero vertical margin: `BAR_HEIGHT` (32 pt) accommodates the circular
        // 28×28 expand/collapse chevron with 2 pt top/bottom clearance.
        .inner_margin(Margin::symmetric(theme::spacing::MD as i8, 0))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), BAR_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let help = strip_pill_button(
                        ui,
                        strings.get(StrKey::HelpButtonLabel),
                        Some(strings.get(StrKey::HelpButtonTooltip)),
                        24.0,
                        &palette,
                    );
                    if help.clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(HELP_DOCS_URL));
                    }
                    ui.add_space(theme::spacing::SM);
                    // Explicit truncation priority: capture summary → VRAM →
                    // UI Δ → gate pill always kept (`ui-ux` §4.6).
                    if let Some(summary) = &data.capture_summary {
                        ui.add(
                            Label::new(
                                RichText::new(summary.as_str())
                                    .font(theme::mono_font())
                                    .color(palette.text_secondary),
                            )
                            .truncate(),
                        );
                    }
                    if let (Some(used), Some(total)) = (data.vram_used_mib, data.vram_total_mib) {
                        ui.add_space(theme::spacing::XS);
                        ui.label(
                            RichText::new(strings.vram_label(used, total))
                                .font(theme::mono_font())
                                .color(palette.text_muted),
                        );
                    }
                    if let Some(delta) = folded.ui_cpu_delta() {
                        ui.add_space(theme::spacing::XS);
                        let ms = delta.median_ns as f32 / 1_000_000.0;
                        ui.label(
                            RichText::new(strings.ui_delta_label(ms))
                                .font(theme::mono_font())
                                .color(palette.text_secondary),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // Circular 2.5D expand/collapse chevron (≥ 28×28 hit rect).
                        let chevron_label = strings.get(if drawer_open {
                            StrKey::A11yCollapse
                        } else {
                            StrKey::A11yExpand
                        });
                        let chevron = tactile_painted_icon_button(
                            ui,
                            if drawer_open {
                                theme::Icon::ChevronUp
                            } else {
                                theme::Icon::ChevronDown
                            },
                            chevron_label,
                            chevron_label,
                            ButtonTone::Secondary,
                        );
                        if chevron.clicked() {
                            actions.push(DiagnosticsAction::SetDrawerOpen { open: !drawer_open });
                        }
                        ui.add_space(theme::spacing::SM);
                        gate_pill(ui, vm, strings, folded, &palette, state, out);
                    });
                },
            );
        });
    paint_top_hairline(ui, bar_resp.response.rect, palette.border_subtle);

    // Heaviest-layer detail under the bar (revealed by clicking `Over`).
    if state.gate_pill_expanded {
        heaviest_detail(ui, vm, strings, ctrl, folded, &palette, actions);
    }
}

/// Performance gate pill: soft tinted capsule with painted status mark and
/// `Performance OK — X.X of 11.5 ms budget` copy (AM-25 capture-class ruler).
/// Clickable when `Over` (selects the heaviest enabled layer via the frozen
/// `UiCommand::SelectLayer`).
fn gate_pill(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    folded: &FoldedDiagnostics,
    palette: &ThemePalette,
    state: &mut DiagnosticsPanelState,
    out: &mut Vec<UiCommand>,
) {
    let gate = folded.gate();
    // The budget ruler names the capture class (AM-25: a gate is never
    // quoted without naming it); derive it from the frozen budget constant.
    let class = if gate.budget_ns == SYSTEM_GATE_RAW_YUV_P95_NS {
        CaptureClass::RawYuv
    } else {
        CaptureClass::Mjpg30Hz
    };
    let used_ms = gate.p95_ns as f32 / 1_000_000.0;
    let budget_ms = gate.budget_ns as f32 / 1_000_000.0;
    let (icon, fg, bg) = gate_colors(ui, palette, gate.status);
    let text = strings.gate_pill(gate.status, used_ms, budget_ms, class);
    // Soft tinted capsule pill (state_ok_bg / state_warn_bg / state_error_bg).
    let pill = Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, palette.rim_outer))
        .corner_radius(CornerRadius::same(99))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::spacing::XS;
                ui.label(RichText::new(text).font(theme::mono_font()).color(fg));
                let mark = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover()).1;
                theme::paint_icon(&ui.painter_at(mark.rect), mark.rect, icon, fg);
            });
        })
        .response;

    if gate.status == GateStatus::OverBudget {
        let interact = ui.interact(pill.rect, Id::new("gate_pill"), Sense::click());
        if interact.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if interact.clicked() {
            state.gate_pill_expanded = !state.gate_pill_expanded;
            if state.gate_pill_expanded {
                let enabled: Vec<u64> = vm
                    .layers
                    .iter()
                    .filter(|row| row.enabled)
                    .map(|row| row.instance_id)
                    .collect();
                if let Some(badge) = folded.heaviest_layer(&enabled) {
                    out.push(UiCommand::SelectLayer(Some(badge.instance_id)));
                }
            }
        }
    }
}

/// `"Heaviest: Tint Color (4.1 ms) [Disable]"` detail row.
fn heaviest_detail(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    folded: &FoldedDiagnostics,
    palette: &ThemePalette,
    actions: &mut Vec<DiagnosticsAction>,
) {
    let enabled: Vec<u64> = vm
        .layers
        .iter()
        .filter(|row| row.enabled)
        .map(|row| row.instance_id)
        .collect();
    if let Some(badge) = folded.heaviest_layer(&enabled) {
        if let Some(row) = vm
            .layers
            .iter()
            .find(|r| r.instance_id == badge.instance_id)
        {
            let name = ctrl.plugin_display_name(&row.plugin_id);
            let ms = badge.median_ns as f32 / 1_000_000.0;
            Frame::new()
                .fill(palette.state_error_bg)
                .inner_margin(Margin::symmetric(theme::spacing::MD as i8, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(strings.heaviest_label(&name, ms))
                                .font(theme::mono_font())
                                .color(ui.visuals().error_fg_color),
                        );
                        if strip_pill_button(
                            ui,
                            strings.get(StrKey::ActionDisable),
                            None,
                            24.0,
                            palette,
                        )
                        .clicked()
                        {
                            actions.push(DiagnosticsAction::DisableLayer {
                                instance_id: badge.instance_id,
                            });
                        }
                    });
                });
        }
    }
}

// ---------------------------------------------------------------------------
// Collapsible 288 pt drawer
// ---------------------------------------------------------------------------

/// Expanded drawer: 3 tabs (`Timing | Engine | Plugins`) via `segmented_tabs`
/// at `< 1440 pt`, 3 elevated cards at `≥ 1440 pt` (`ui-ux` §4.6). AccessKit
/// announcements on transitions are emitted by the shell (T11).
#[allow(clippy::too_many_arguments)]
fn render_drawer(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    manifests: &[PluginManifest],
    folded: &FoldedDiagnostics,
    data: &DiagnosticsBarData,
    state: &mut DiagnosticsPanelState,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<DiagnosticsAction>,
) {
    let resolved = theme::resolved_theme(ui.ctx());
    let palette = resolved.palette;
    let wide = ui.available_width() >= WIDE_BREAKPOINT;
    // Reserve explicit room for drawer inner margins, spacer + item spacing,
    // and the bottom Logs bar (sunken well padding + segmented control height)
    // so the Logs row is never clipped inside the expanded drawer.
    const LOGS_BAR_RESERVE: f32 = 84.0;
    let stats_max_h = (DRAWER_HEIGHT - BAR_HEIGHT - LOGS_BAR_RESERVE).max(120.0);
    let drawer_resp = Frame::new()
        .fill(chrome_fill(&resolved))
        .inner_margin(Margin::same(theme::spacing::SM as i8))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("greencam.diagnostics_drawer")
                .max_height(stats_max_h)
                .show(ui, |ui| {
                    if wide {
                        ui.columns(3, |columns| {
                            elevated_card(&mut columns[0], theme::spacing::MD, false, |ui| {
                                ui.label(
                                    RichText::new(strings.get(StrKey::DiagTabTiming))
                                        .font(theme::semibold_font())
                                        .color(palette.text_primary),
                                );
                                ui.add_space(theme::spacing::XS);
                                timing_tab(ui, vm, strings, folded, data, &palette);
                            });
                            elevated_card(&mut columns[1], theme::spacing::MD, false, |ui| {
                                ui.label(
                                    RichText::new(strings.get(StrKey::DiagTabEngine))
                                        .font(theme::semibold_font())
                                        .color(palette.text_primary),
                                );
                                ui.add_space(theme::spacing::XS);
                                engine_tab(ui, vm, strings, ctrl, data, &palette);
                            });
                            elevated_card(&mut columns[2], theme::spacing::MD, false, |ui| {
                                ui.label(
                                    RichText::new(strings.get(StrKey::DiagTabPlugins))
                                        .font(theme::semibold_font())
                                        .color(palette.text_primary),
                                );
                                ui.add_space(theme::spacing::XS);
                                plugins_tab(
                                    ui, vm, strings, ctrl, manifests, &palette, out, actions,
                                );
                            });
                        });
                    } else {
                        let tab_items = [
                            (DiagTab::Timing, strings.get(StrKey::DiagTabTiming)),
                            (DiagTab::Engine, strings.get(StrKey::DiagTabEngine)),
                            (DiagTab::Plugins, strings.get(StrKey::DiagTabPlugins)),
                        ];
                        segmented_tabs(ui, &mut state.tab, &tab_items);
                        ui.add_space(theme::spacing::SM);
                        elevated_card(ui, theme::spacing::MD, false, |ui| match state.tab {
                            DiagTab::Timing => timing_tab(ui, vm, strings, folded, data, &palette),
                            DiagTab::Engine => engine_tab(ui, vm, strings, ctrl, data, &palette),
                            DiagTab::Plugins => plugins_tab(
                                ui, vm, strings, ctrl, manifests, &palette, out, actions,
                            ),
                        });
                    }
                });

            ui.add_space(theme::spacing::SM);
            render_log_view(ui, strings, &palette, state, actions);
        });
    paint_top_hairline(ui, drawer_resp.response.rect, palette.border_subtle);
}

fn log_level_key(level: LogLevel) -> StrKey {
    match level {
        LogLevel::Error => StrKey::DiagLogsLevelError,
        LogLevel::Info => StrKey::DiagLogsLevelInfo,
        LogLevel::Debug => StrKey::DiagLogsLevelDebug,
    }
}

fn log_channel_key(channel: LogChannel) -> StrKey {
    match channel {
        LogChannel::Ai => StrKey::DiagLogsChannelAi,
        LogChannel::Gpu => StrKey::DiagLogsChannelGpu,
        LogChannel::Io => StrKey::DiagLogsChannelIo,
        LogChannel::Plugin => StrKey::DiagLogsChannelPlugin,
        LogChannel::Ui => StrKey::DiagLogsChannelUi,
        LogChannel::Ort => StrKey::DiagLogsChannelOrt,
        LogChannel::PluginGuest => StrKey::DiagLogsChannelPluginGuest,
    }
}

/// Log View pinned at the bottom of the expanded diagnostics drawer inside a
/// `sunken_well`, with a `Disable | Enable` segmented control (default
/// Disabled = zero collection), pill filter toggles, and a sunken monospace
/// log well.
fn render_log_view(
    ui: &mut Ui,
    strings: &StringTable,
    palette: &ThemePalette,
    state: &mut DiagnosticsPanelState,
    actions: &mut Vec<DiagnosticsAction>,
) {
    let cfg = greencam_core::logging::config_snapshot();
    let toggle_items = [
        (false, strings.get(StrKey::DiagLogsDisable)),
        (true, strings.get(StrKey::DiagLogsEnable)),
    ];

    sunken_well(ui, theme::spacing::SM, |ui| {
        if !cfg.enabled {
            if !state.cached_log_text.is_empty() {
                state.cached_log_text.clear();
                state.cached_log_text.shrink_to_fit();
                state.cached_log_gen = 0;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(strings.get(StrKey::DiagLogsHeading))
                        .font(theme::semibold_font())
                        .color(palette.text_primary),
                );
                let mut log_enabled = false;
                if segmented_tabs(ui, &mut log_enabled, &toggle_items) && log_enabled {
                    actions.push(DiagnosticsAction::SetLogEnabled { enabled: true });
                }
                ui.label(
                    RichText::new(strings.get(StrKey::DiagLogsDisabledHint))
                        .color(palette.text_muted),
                );
            });
            return;
        }

        let current_gen = greencam_core::logging::generation();
        if current_gen != state.cached_log_gen {
            let (gen, text) = greencam_core::logging::snapshot_text();
            state.cached_log_gen = gen;
            state.cached_log_text = text;
        }

        let now = ui.ctx().input(|i| i.time);
        let copied_feedback = if let Some(at) = state.logs_copied_at {
            let remaining = 2.0 - (now - at);
            if remaining > 0.0 {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64(remaining));
                true
            } else {
                state.logs_copied_at = None;
                false
            }
        } else {
            false
        };

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(strings.get(StrKey::DiagLogsHeading))
                    .font(theme::semibold_font())
                    .color(palette.text_primary),
            );
            let mut log_enabled = true;
            if segmented_tabs(ui, &mut log_enabled, &toggle_items) && !log_enabled {
                actions.push(DiagnosticsAction::SetLogEnabled { enabled: false });
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let has_logs = !state.cached_log_text.is_empty();
                if ui
                    .add_enabled(
                        has_logs,
                        Button::new(strings.get(StrKey::DiagLogsClear)).small(),
                    )
                    .clicked()
                {
                    actions.push(DiagnosticsAction::ClearLogs);
                }
                let copy_label = strings.get(if copied_feedback {
                    StrKey::FeedbackCopied
                } else {
                    StrKey::ActionCopy
                });
                if ui
                    .add_enabled(has_logs, Button::new(copy_label).small())
                    .on_hover_text(strings.get(StrKey::ActionCopy))
                    .clicked()
                {
                    ui.ctx().copy_text(state.cached_log_text.clone());
                    state.logs_copied_at = Some(now);
                }
            });
        });

        ui.add_space(theme::spacing::XS);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(strings.get(StrKey::DiagLogsLevelsLabel))
                    .font(theme::caption_font())
                    .color(palette.text_muted),
            );
            for level in LogLevel::ALL {
                let active = cfg.level_enabled(level);
                if filter_pill_toggle(ui, strings.get(log_level_key(level)), active, palette)
                    .clicked()
                {
                    actions.push(DiagnosticsAction::SetLogLevel {
                        level,
                        enabled: !active,
                    });
                }
            }
            ui.separator();
            ui.label(
                RichText::new(strings.get(StrKey::DiagLogsChannelsLabel))
                    .font(theme::caption_font())
                    .color(palette.text_muted),
            );
            for channel in LogChannel::ALL {
                let active = cfg.channel_enabled(channel);
                if filter_pill_toggle(ui, strings.get(log_channel_key(channel)), active, palette)
                    .clicked()
                {
                    actions.push(DiagnosticsAction::SetLogChannel {
                        channel,
                        enabled: !active,
                    });
                }
            }
        });

        ui.add_space(theme::spacing::XS);
        Frame::new()
            .fill(palette.bg_sunken)
            .stroke(Stroke::new(1.0, palette.border_subtle))
            .corner_radius(CornerRadius::same(theme::RADIUS_THUMB as u8))
            .inner_margin(theme::spacing::SM)
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("greencam.diagnostics_logs")
                    .max_height(LOG_VIEW_HEIGHT)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let mut view_text = if state.cached_log_text.is_empty() {
                            strings.get(StrKey::DiagLogsEmptyHint)
                        } else {
                            state.cached_log_text.as_str()
                        };
                        ui.add(
                            egui::TextEdit::multiline(&mut view_text)
                                .id_salt("greencam.diagnostics_logs_text")
                                .font(theme::mono_font())
                                .text_color(palette.text_secondary)
                                .desired_width(f32::INFINITY)
                                .desired_rows(1)
                                .frame(Frame::NONE)
                                .margin(Margin::ZERO)
                                .interactive(true),
                        );
                    });
            });
    });
}

/// Timing tab: 300-frame rolling median & p95 per stage, separated totals,
/// and the timestamp-source pill (`ui-ux` §4.6).
fn timing_tab(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    folded: &FoldedDiagnostics,
    data: &DiagnosticsBarData,
    palette: &ThemePalette,
) {
    const STAGES: [(StageId, StrKey); StageId::COUNT] = [
        (StageId::Capture, StrKey::StageCapture),
        (StageId::Unpack, StrKey::StageUnpack),
        (StageId::Preprocess, StrKey::StagePreprocess),
        (StageId::Inference, StrKey::StageInference),
        (StageId::Control, StrKey::StageControlWasm),
        (StageId::Composite, StrKey::StageComposite),
        (StageId::Pack, StrKey::StagePack),
        (StageId::Output, StrKey::StageOutput),
    ];
    let has_tier2 = vm
        .diagnostics
        .plugin_diagnostics
        .iter()
        .any(|d| d.tier == PluginTier::Tier2Wasm);
    for (stage, key) in STAGES {
        let summary = if stage == StageId::Control {
            folded.stage(stage).or(vm.diagnostics.control_stage)
        } else {
            folded.stage(stage)
        };
        if let Some(summary) = summary {
            let warn = stage == StageId::Control && summary.p95_ns > 500_000;
            timing_row(ui, strings, strings.get(key), summary, warn, palette);
        } else if stage == StageId::Control && has_tier2 {
            timing_cells_row(ui, strings, strings.get(key), 0.0, 0.0, false, palette);
        }
    }
    if let Some(summary) = folded.postprocess().or(vm.diagnostics.ai_postprocess) {
        timing_row(
            ui,
            strings,
            strings.get(StrKey::StagePostprocess),
            summary,
            false,
            palette,
        );
    }
    if folded.ai_cpu_ep_fallback() || vm.diagnostics.ai_cpu_ep_fallback {
        ui.label(RichText::new(strings.get(StrKey::AiStatusCpuFallback)).color(palette.state_info));
    } else if vm.ai_telemetry.decoupled_30hz {
        ui.label(
            RichText::new(strings.get(StrKey::DiagDecoupled30Hz)).color(ui.visuals().warn_fg_color),
        );
    }
    ui.separator();
    if let Some(summary) = folded.total_active() {
        timing_row(
            ui,
            strings,
            strings.get(StrKey::TotalActiveLabel),
            summary,
            false,
            palette,
        );
    }
    if let Some(summary) = folded.ui_cpu_delta() {
        timing_row(
            ui,
            strings,
            strings.get(StrKey::UiCpuDeltaLabel),
            summary,
            false,
            palette,
        );
    }
    if let Some(summary) = folded.unattributed_gpu() {
        timing_row(
            ui,
            strings,
            strings.get(StrKey::UnattributedGpuLabel),
            summary,
            false,
            palette,
        );
    }
    ui.add_space(theme::spacing::XS);
    // Timestamp-source pill (OPEN-UI-10).
    let pill = if data.timestamp_source_gpu {
        StrKey::TimestampGpuPill
    } else {
        StrKey::TimestampCpuPill
    };
    mono_caption_pill(ui, strings.get(pill), palette);
}

fn timing_row(
    ui: &mut Ui,
    strings: &StringTable,
    label: &str,
    summary: StageSummary,
    warn: bool,
    palette: &ThemePalette,
) {
    timing_cells_row(
        ui,
        strings,
        label,
        summary.median_ns as f32 / 1_000_000.0,
        summary.p95_ns as f32 / 1_000_000.0,
        warn,
        palette,
    );
}

fn timing_cells_row(
    ui: &mut Ui,
    strings: &StringTable,
    label: &str,
    median_ms: f32,
    p95_ms: f32,
    warn: bool,
    palette: &ThemePalette,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).color(palette.text_secondary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let text = strings.timing_cells(median_ms, p95_ms);
            let color = if warn {
                ui.visuals().warn_fg_color
            } else {
                palette.text_primary
            };
            ui.label(RichText::new(text).font(theme::mono_font()).color(color));
        });
    });
}

/// Engine tab: prefs-backed rows + live AI telemetry + shell-supplied runtime cells.
fn engine_tab(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    data: &DiagnosticsBarData,
    palette: &ThemePalette,
) {
    let prefs = ctrl.prefs();
    let active_model = vm
        .ai_telemetry
        .active_model_id
        .as_deref()
        .unwrap_or(prefs.model_id.as_str());
    engine_row(
        ui,
        strings.get(StrKey::DiagActiveModel),
        active_model,
        palette,
    );
    let model_input_label = match vm.ai_telemetry.active_model_input_size {
        Some((w, h)) if (w, h) != (prefs.model_input, prefs.model_input) => {
            format!("{} (model {w}×{h})", prefs.model_input)
        }
        _ => prefs.model_input.to_string(),
    };
    engine_row(
        ui,
        strings.get(StrKey::EngineModelInput),
        &model_input_label,
        palette,
    );
    if let Some(prefix) = &vm.ai_telemetry.active_model_sha256_prefix {
        engine_row(
            ui,
            strings.get(StrKey::DiagDigest),
            &format!("sha256:{prefix}"),
            palette,
        );
    }
    engine_row(
        ui,
        strings.get(StrKey::EngineResolution),
        &prefs.output_resolution.to_string(),
        palette,
    );
    engine_row(
        ui,
        strings.get(StrKey::EngineMirrorPreview),
        strings.get(if prefs.mirror_preview {
            StrKey::ToggleOn
        } else {
            StrKey::ToggleOff
        }),
        palette,
    );
    engine_row(
        ui,
        strings.get(StrKey::EngineMirrorOutput),
        strings.get(StrKey::MirrorDivergentCaption),
        palette,
    );
    let ep_value = if vm.ai_telemetry.model_loading {
        strings.get(StrKey::AiStatusLoading).to_owned()
    } else {
        match vm.ai_telemetry.active_ep {
            Some(ep) => ep.to_string(),
            None if !vm.ai_telemetry.gpu_provider_available => {
                strings.get(StrKey::DiagNoGpuProvider).to_owned()
            }
            None => strings.get(StrKey::EpNoneM5).to_owned(),
        }
    };
    engine_row(ui, strings.get(StrKey::DiagActiveEp), &ep_value, palette);
    let caps_value = if ctrl.effective_requires_matting() {
        strings.matting_lag(vm.ai_telemetry.mask_seq_lag)
    } else {
        strings.get(StrKey::AiCapabilitiesNone).to_owned()
    };
    engine_row(
        ui,
        strings.get(StrKey::DiagCapabilities),
        &caps_value,
        palette,
    );
    if vm.cpu_ep_clamped {
        engine_row(
            ui,
            strings.get(StrKey::DiagMaskClamp),
            strings.get(StrKey::M256ClampBadge),
            palette,
        );
    }
    if let Some(warmup_ms) = vm.ai_telemetry.warmup_ms {
        engine_row(
            ui,
            strings.get(StrKey::DiagLastWarmup),
            &format!(
                "{warmup_ms:.0} ms ({})",
                strings.get(StrKey::DiagWarmupExcluded)
            ),
            palette,
        );
    }
    if let Some(err) = vm.ai_telemetry.last_error.as_deref() {
        ui.add(
            egui::Label::new(egui::RichText::new(err).color(ui.visuals().error_fg_color))
                .wrap_mode(egui::TextWrapMode::Wrap),
        );
    }
    if let (Some(used), Some(total)) = (data.pipeline_cache_used, data.pipeline_cache_total) {
        engine_row(
            ui,
            strings.get(StrKey::PipelineCacheLabel),
            &format!("{used} / {total}"),
            palette,
        );
    }
    if let Some(drops) = data.preview_drops {
        engine_row(
            ui,
            strings.get(StrKey::PreviewDropsLabel),
            &drops.to_string(),
            palette,
        );
    }
    if let Some(sheds) = data.fps_sheds {
        engine_row(
            ui,
            strings.get(StrKey::FpsShedsLabel),
            &sheds.to_string(),
            palette,
        );
    }
    if data.asset_budget_exceeded {
        ui.label(
            RichText::new(strings.get(StrKey::AssetBudgetExceededLabel))
                .color(ui.visuals().warn_fg_color),
        );
    }
}

fn engine_row(ui: &mut Ui, label: &str, value: &str, palette: &ThemePalette) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).color(palette.text_secondary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(value)
                    .font(theme::mono_font())
                    .color(palette.text_muted),
            );
        });
    });
}

/// Plugins tab: Tier-1/Tier-2 health rows from `vm.diagnostics.plugin_diagnostics`
/// (with `manifests` fallback for any plugin not yet polled), displaying tier,
/// trust badge, runtime state (`Active` / `Idle (0 ms GPU)` / `Trapped`),
/// trap & overrun counters, `last_trap_reason`, and `[Reset & Re-enable]`.
#[allow(clippy::too_many_arguments)]
fn plugins_tab(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    manifests: &[PluginManifest],
    palette: &ThemePalette,
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<DiagnosticsAction>,
) {
    ui.horizontal_wrapped(|ui| {
        if strip_pill_button(
            ui,
            strings.get(StrKey::PluginActionManage),
            None,
            26.0,
            palette,
        )
        .clicked()
        {
            actions.push(DiagnosticsAction::OpenPluginManager);
        }
        if strip_pill_button(
            ui,
            strings.get(StrKey::ActionInstallSystemDeps),
            None,
            26.0,
            palette,
        )
        .clicked()
        {
            out.push(UiCommand::LaunchSystemSetup);
        }
    });
    ui.add_space(theme::spacing::XS);
    for diag in &vm.diagnostics.plugin_diagnostics {
        let tier_key = match diag.tier {
            PluginTier::Tier1Declarative => StrKey::PluginTier1Wgsl,
            PluginTier::Tier2Wasm => StrKey::PluginTier2Wasm,
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(diag.plugin_id.as_str())
                    .font(theme::mono_font())
                    .color(palette.text_primary),
            );
            ui.label(RichText::new(strings.get(tier_key)).color(palette.text_muted));
            if diag.trusted {
                ui.label(
                    RichText::new(strings.get(StrKey::BadgeBundled))
                        .color(palette.accent_signal_text),
                );
            } else {
                ui.label(
                    RichText::new(strings.get(StrKey::BadgeUnverified)).color(palette.text_muted),
                );
            }
            match &diag.state {
                PluginState::Enabled => {
                    let is_idle = vm
                        .layers
                        .iter()
                        .any(|r| r.plugin_id == diag.plugin_id && r.enabled && r.is_idle_zero_gpu);
                    if is_idle {
                        ui.label(
                            RichText::new(strings.get(StrKey::Tier2IdleZeroGpu))
                                .color(palette.text_muted),
                        );
                    } else {
                        ui.label(
                            RichText::new(strings.get(StrKey::ModelStateActive))
                                .color(palette.accent_signal_text),
                        );
                    }
                }
                PluginState::Disabled => {
                    ui.label(
                        RichText::new(strings.get(StrKey::ToggleOff)).color(palette.text_muted),
                    );
                }
                PluginState::Trapped => {
                    ui.label(
                        RichText::new(strings.get(StrKey::PluginBadgeTrapped))
                            .color(ui.visuals().error_fg_color),
                    );
                }
                PluginState::Rejected(reason) => {
                    ui.label(
                        RichText::new(format!(
                            "{}: {reason}",
                            strings.get(StrKey::PluginBadgeRejected)
                        ))
                        .color(ui.visuals().error_fg_color),
                    );
                }
            }
            if diag.tier == PluginTier::Tier2Wasm
                || diag.trapped_count > 0
                || diag.uniform_overrun_count > 0
            {
                ui.label(
                    RichText::new(format!(
                        "{}: {} · {}: {}",
                        strings.get(StrKey::PluginDiagTraps),
                        diag.trapped_count,
                        strings.get(StrKey::PluginDiagOverruns),
                        diag.uniform_overrun_count,
                    ))
                    .font(theme::mono_font())
                    .color(palette.text_muted),
                );
            }
            if diag.state == PluginState::Trapped {
                let btn_text = strings.get(StrKey::PluginResetAndReenable);
                let btn = ui.add(Button::new(btn_text).small());
                let plugin_name = ctrl.plugin_display_name(&diag.plugin_id);
                let a11y_label = format!("{btn_text} {plugin_name}");
                let btn_enabled = btn.enabled();
                btn.widget_info(move || egui::WidgetInfo {
                    typ: egui::WidgetType::Button,
                    enabled: btn_enabled,
                    label: Some(a11y_label.clone()),
                    current_text_value: None,
                    prev_text_value: None,
                    selected: None,
                    value: None,
                    text_selection: None,
                    hint_text: None,
                });
                if btn.clicked() {
                    out.push(UiCommand::ResetTrappedPlugin(diag.plugin_id.clone()));
                }
            }
        });
        if let Some(reason) = diag.last_trap_reason.as_deref() {
            ui.add(
                Label::new(RichText::new(reason).color(ui.visuals().error_fg_color))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
        }
    }
    for manifest in manifests {
        if vm
            .diagnostics
            .plugin_diagnostics
            .iter()
            .any(|d| d.plugin_id == manifest.id)
        {
            continue;
        }
        let tier_key = if manifest.wasm.is_some() {
            StrKey::PluginTier2Wasm
        } else {
            StrKey::Tier1Wgsl
        };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(manifest.id.as_str())
                    .font(theme::mono_font())
                    .color(palette.text_primary),
            );
            ui.label(RichText::new(strings.get(tier_key)).color(palette.text_muted));
            if manifest.trusted {
                ui.label(
                    RichText::new(strings.get(StrKey::BadgeBundled))
                        .color(palette.accent_signal_text),
                );
            }
            let traps = ctrl.gpu_trap_count(&manifest.id);
            if traps > 0 {
                ui.label(
                    RichText::new(traps.to_string())
                        .font(theme::mono_font())
                        .color(ui.visuals().error_fg_color),
                );
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, RawInput, Rect};
    use greencam_core::HostPlatform;

    use crate::app::diagnostics::{DiagnosticsAggregator, FrameSample};
    use crate::app::persistence::SettingsStore;
    use crate::app::port::MockPipeline;

    fn make_ctrl(tag: &str) -> (AppController, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("greencam-diag-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let ctrl = AppController::new(
            Box::new(MockPipeline::default()),
            SettingsStore::with_root(&dir),
            HostPlatform::Linux,
        );
        (ctrl, dir)
    }

    fn make_folded(p95_ns: u32) -> FoldedDiagnostics {
        let mut agg = DiagnosticsAggregator::new();
        let mut stage_ns = [0_u32; StageId::COUNT];
        stage_ns[StageId::Composite.index()] = p95_ns / 2;
        let sample = FrameSample {
            stage_ns: &stage_ns,
            total_active_ns: p95_ns,
            ui_cpu_delta_ns: Some(200_000),
            unattributed_gpu_ns: 0,
            layers: &[],
            timing_source: crate::app::diagnostics::TimingSourceKind::GpuTimestampQuery,
        };
        for _ in 0..5 {
            agg.record_frame(sample);
        }
        agg.fold(std::time::Instant::now(), CaptureClass::RawYuv)
            .clone()
    }

    #[test]
    fn bar_height_is_32_and_drawer_height_scales_with_logs() {
        assert_eq!(BAR_HEIGHT, 32.0);
        assert_eq!(drawer_height(false), DRAWER_HEIGHT);
        assert_eq!(drawer_height(true), DRAWER_HEIGHT + LOG_VIEW_EXTRA_HEIGHT);
    }

    #[test]
    fn renders_cleanly_in_light_and_dark_themes_collapsed_and_expanded() {
        let (mut ctrl, dir) = make_ctrl("themes");
        let strings = StringTable::new();
        let data = DiagnosticsBarData {
            capture_summary: Some("1080p60 YUYV".to_owned()),
            vram_used_mib: Some(64.0),
            vram_total_mib: Some(4096.0),
            timestamp_source_gpu: true,
            ..Default::default()
        };

        for dark in [false, true] {
            for reduce_transparency in [false, true] {
                for open in [false, true] {
                    let mut prefs = ctrl.prefs().clone();
                    prefs.diagnostics_open = open;
                    ctrl.apply_device_prefs(prefs).expect("prefs");
                    let vm = ctrl.build_view_model(1);
                    let folded = make_folded(6_200_000);
                    let ctx = Context::default();
                    theme::apply_theme(&ctx, dark, reduce_transparency, false);
                    let mut state = DiagnosticsPanelState::default();
                    let mut out = Vec::new();
                    let mut actions = Vec::new();
                    let width = if open { 1480.0 } else { 1024.0 };
                    let input = RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 600.0))),
                        ..Default::default()
                    };
                    let frame = ctx.run_ui(input, |ui| {
                        render(
                            ui,
                            &vm,
                            &strings,
                            &ctrl,
                            &[],
                            &folded,
                            &data,
                            &mut state,
                            &mut out,
                            &mut actions,
                        );
                    });
                    assert!(!frame.shapes.is_empty());
                    assert!(out.is_empty());
                    assert!(actions.is_empty());
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gate_pill_colors_adapt_to_status_and_polarity() {
        for dark in [false, true] {
            let ctx = Context::default();
            theme::apply_theme(&ctx, dark, false, false);
            let palette = theme::palette_for(&ctx);
            let _ = ctx.run_ui(RawInput::default(), |ui| {
                let (_, _, ok_bg) = gate_colors(ui, &palette, GateStatus::Ok);
                let (_, _, warn_bg) = gate_colors(ui, &palette, GateStatus::NearBudget);
                let (_, _, err_bg) = gate_colors(ui, &palette, GateStatus::OverBudget);
                assert_eq!(ok_bg, palette.state_ok_bg);
                assert_eq!(warn_bg, palette.state_warn_bg);
                assert_eq!(err_bg, palette.state_error_bg);
            });
        }
    }

    #[test]
    fn chevron_button_meets_28px_hit_target_and_emits_toggle() {
        let (mut ctrl, dir) = make_ctrl("chevron");
        let vm = ctrl.build_view_model(1);
        let strings = StringTable::new();
        let folded = make_folded(5_000_000);
        let data = DiagnosticsBarData::default();
        let ctx = Context::default();
        theme::apply_theme(&ctx, false, false, false);
        ctx.enable_accesskit();
        let mut state = DiagnosticsPanelState::default();
        let mut out = Vec::new();
        let mut actions = Vec::new();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 400.0))),
            ..Default::default()
        };
        let frame = ctx.run_ui(input, |ui| {
            render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &[],
                &folded,
                &data,
                &mut state,
                &mut out,
                &mut actions,
            );
        });
        let expand_label = strings.get(StrKey::A11yExpand);
        let update = frame
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit");
        let node = update
            .nodes
            .iter()
            .find_map(|(_, n)| (n.label() == Some(expand_label)).then_some(n))
            .expect("expand button");
        let bounds = node.bounds().expect("bounds");
        assert!(bounds.width() >= theme::MIN_HIT_TARGET as f64 - 0.5);
        assert!(bounds.height() >= theme::MIN_HIT_TARGET as f64 - 0.5);

        let center = pos2(
            (bounds.x0 + bounds.x1) as f32 * 0.5,
            (bounds.y0 + bounds.y1) as f32 * 0.5,
        );
        let click_in = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 400.0))),
            events: vec![
                egui::Event::PointerMoved(center),
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let _ = ctx.run_ui(click_in, |ui| {
            render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &[],
                &folded,
                &data,
                &mut state,
                &mut out,
                &mut actions,
            );
        });
        let release_in = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 400.0))),
            events: vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let _ = ctx.run_ui(release_in, |ui| {
            render(
                ui,
                &vm,
                &strings,
                &ctrl,
                &[],
                &folded,
                &data,
                &mut state,
                &mut out,
                &mut actions,
            );
        });
        assert_eq!(
            actions,
            vec![DiagnosticsAction::SetDrawerOpen { open: true }]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
