//! Diagnostics Bar & Collapsible Drawer panel (M5 plan Task 10,
//! `ui-ux.md` §4.6).
//!
//! Pure presentation: reads [`UiViewModel`] + [`StringTable`] +
//! [`AppController`] read accessors + [`FoldedDiagnostics`] (Task 5) +
//! shell-supplied [`DiagnosticsBarData`], appends [`UiCommand`]s, and emits
//! panel-local [`DiagnosticsAction`]s for ops the frozen `UiCommand` set
//! cannot express. Zero inline user-facing string literals; zero pipeline or
//! `std::fs` calls.
//!
//! Layout: compact 28 px status strip (truncation priority: capture summary
//! → VRAM → UI Δ → gate pill always kept; clickable `Over` pill reveals the
//! heavier-layer detail) + collapsible 248 px drawer (`Timing | Engine |
//! Plugins` tabs at `< 1440 px`, 3 columns at `≥ 1440 px`).

use egui::{
    vec2, Align, Button, Frame, Id, Label, Layout, Margin, RichText, ScrollArea, Sense, Ui,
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
use crate::frontend::egui::theme;

/// Compact status-strip height (`ui-ux` §4.6).
pub const BAR_HEIGHT: f32 = 28.0;
/// Issues URL opened by the diagnostics-bar `? Help` button (matches `io_bar.rs`).
const HELP_DOCS_URL: &str = "https://github.com/nhtua/greencam/issues";
/// Expanded drawer height (`ui-ux` §4.6 + 3 extra rows of text).
pub const DRAWER_HEIGHT: f32 = 248.0;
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

/// Render the diagnostics bar (and the drawer below it when open) into
/// `ui` (`ui-ux` §4.6). The shell positions the strip at the window bottom.
///
/// UX-03: the status glyphs (● ▲ ✕ ▾ ▴) were fallback boxes in the
/// proportional font chain — the gate-pill status marks and the drawer
/// chevrons are painted vectors from [`theme`] now (see the Task 5 commit
/// message for the full inventory).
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
// Compact 28 px status strip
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
    Frame::new()
        .fill(theme::BG_CHROME)
        // UX-03: zero vertical margin — the 28 px chevron button IS the strip
        // height (`BAR_HEIGHT`), so the icon-only control keeps its ≥28×28
        // response rect without growing the strip.
        .inner_margin(Margin::symmetric(theme::spacing::SM as i8, 0))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), BAR_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let help = ui
                        .small_button(strings.get(StrKey::HelpButtonLabel))
                        .on_hover_text(strings.get(StrKey::HelpButtonTooltip));
                    if help.clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(HELP_DOCS_URL));
                    }
                    ui.add_space(theme::spacing::SM);
                    // Explicit truncation priority: capture summary → VRAM →
                    // UI Δ → gate pill always kept (`ui-ux` §4.6).
                    if let Some(summary) = &data.capture_summary {
                        ui.add(Label::new(summary.as_str()).truncate());
                    }
                    if let (Some(used), Some(total)) = (data.vram_used_mib, data.vram_total_mib) {
                        ui.weak(strings.vram_label(used, total));
                    }
                    if let Some(delta) = folded.ui_cpu_delta() {
                        let ms = delta.median_ns as f32 / 1_000_000.0;
                        ui.colored_label(theme::TEXT_SECONDARY, strings.ui_delta_label(ms));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // UX-03: painted chevron, ≥28×28 target, frozen name +
                        // visible tooltip (A11yExpand / A11yCollapse).
                        let chevron = theme::icon_button(
                            ui,
                            if drawer_open {
                                theme::Icon::ChevronUp
                            } else {
                                theme::Icon::ChevronDown
                            },
                            theme::TEXT_SECONDARY,
                            strings.get(if drawer_open {
                                StrKey::A11yCollapse
                            } else {
                                StrKey::A11yExpand
                            }),
                            strings.get(if drawer_open {
                                StrKey::A11yCollapse
                            } else {
                                StrKey::A11yExpand
                            }),
                        );
                        if chevron.clicked() {
                            actions.push(DiagnosticsAction::SetDrawerOpen { open: !drawer_open });
                        }
                        gate_pill(ui, vm, strings, folded, state, out);
                    });
                },
            );
        });

    // Heaviest-layer detail under the bar (revealed by clicking `Over`).
    if state.gate_pill_expanded {
        heaviest_detail(ui, vm, strings, ctrl, folded, actions);
    }
}

/// Performance gate pill: `● Performance OK — 7.1 of 11.5 ms budget` style,
/// clickable when `Over` (selects the heaviest enabled layer via the frozen
/// `UiCommand::SelectLayer`).
fn gate_pill(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    folded: &FoldedDiagnostics,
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
    // UX-03: painted status mark (filled dot / warning triangle / cross —
    // the ● ▲ ✕ glyphs were fallback boxes) beside the plain-text pill copy.
    let (icon, color) = match gate.status {
        GateStatus::Ok => (theme::Icon::Dot, theme::ACCENT_SIGNAL_TEXT),
        GateStatus::NearBudget => (theme::Icon::TriangleUp, theme::STATE_WARN_TEXT),
        GateStatus::OverBudget => (theme::Icon::Cross, theme::STATE_ERROR_TEXT),
    };
    let text = strings.gate_pill(gate.status, used_ms, budget_ms, class);
    // The whole pill (mark + text) is the click target when Over.
    let resp = ui
        .horizontal(|ui| {
            let mark = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover()).1;
            theme::paint_icon(&ui.painter_at(mark.rect), mark.rect, icon, color);
            ui.colored_label(color, text)
        })
        .response;

    if gate.status == GateStatus::OverBudget {
        let interact = ui.interact(resp.rect, Id::new("gate_pill"), Sense::click());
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
            ui.horizontal(|ui| {
                ui.weak(strings.heaviest_label(&name, ms));
                if ui
                    .small_button(strings.get(StrKey::ActionDisable))
                    .clicked()
                {
                    actions.push(DiagnosticsAction::DisableLayer {
                        instance_id: badge.instance_id,
                    });
                }
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Collapsible 188 px drawer
// ---------------------------------------------------------------------------

/// Expanded drawer: 3 tabs (`Timing | Engine | Plugins`) at `< 1440 px`,
/// 3 columns at `≥ 1440 px` (`ui-ux` §4.6). AccessKit announcements on
/// transitions are emitted by the shell (T11).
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
    let wide = ui.available_width() >= WIDE_BREAKPOINT;
    let stats_max_h = (DRAWER_HEIGHT - BAR_HEIGHT - 48.0).max(120.0);
    Frame::new()
        .fill(theme::BG_CHROME)
        .inner_margin(Margin::same(theme::spacing::SM as i8))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("greencam.diagnostics_drawer")
                .max_height(stats_max_h)
                .show(ui, |ui| {
                    if wide {
                        ui.columns(3, |columns| {
                            timing_tab(&mut columns[0], vm, strings, folded, data);
                            engine_tab(&mut columns[1], vm, strings, ctrl, data);
                            plugins_tab(
                                &mut columns[2],
                                vm,
                                strings,
                                ctrl,
                                manifests,
                                out,
                                actions,
                            );
                        });
                    } else {
                        ui.horizontal(|ui| {
                            for (tab, key) in [
                                (DiagTab::Timing, StrKey::DiagTabTiming),
                                (DiagTab::Engine, StrKey::DiagTabEngine),
                                (DiagTab::Plugins, StrKey::DiagTabPlugins),
                            ] {
                                if ui
                                    .selectable_label(state.tab == tab, strings.get(key))
                                    .clicked()
                                {
                                    state.tab = tab;
                                }
                            }
                        });
                        ui.separator();
                        match state.tab {
                            DiagTab::Timing => timing_tab(ui, vm, strings, folded, data),
                            DiagTab::Engine => engine_tab(ui, vm, strings, ctrl, data),
                            DiagTab::Plugins => {
                                plugins_tab(ui, vm, strings, ctrl, manifests, out, actions)
                            }
                        }
                    }
                });

            render_log_view(ui, strings, state, actions);
        });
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

/// Log View pinned at the very bottom of the expanded diagnostics drawer.
/// Modeled on the Model Manager activity log (`modals.rs`), with an explicit
/// Enable/Disable switch (default Disabled = zero collection), level filters
/// (Error/Info/Debug), and channel filters (AI/GPU/I/O/Plugins/UI/ORT).
fn render_log_view(
    ui: &mut Ui,
    strings: &StringTable,
    state: &mut DiagnosticsPanelState,
    actions: &mut Vec<DiagnosticsAction>,
) {
    let cfg = greencam_core::logging::config_snapshot();
    ui.separator();

    if !cfg.enabled {
        if !state.cached_log_text.is_empty() {
            state.cached_log_text.clear();
            state.cached_log_text.shrink_to_fit();
            state.cached_log_gen = 0;
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong(strings.get(StrKey::DiagLogsHeading));
            let _ = ui.selectable_label(true, strings.get(StrKey::DiagLogsDisable));
            if ui
                .selectable_label(false, strings.get(StrKey::DiagLogsEnable))
                .clicked()
            {
                actions.push(DiagnosticsAction::SetLogEnabled { enabled: true });
            }
            ui.weak(strings.get(StrKey::DiagLogsDisabledHint));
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
        ui.strong(strings.get(StrKey::DiagLogsHeading));
        if ui
            .selectable_label(false, strings.get(StrKey::DiagLogsDisable))
            .clicked()
        {
            actions.push(DiagnosticsAction::SetLogEnabled { enabled: false });
        }
        let _ = ui.selectable_label(true, strings.get(StrKey::DiagLogsEnable));

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add_enabled(
                    !state.cached_log_text.is_empty(),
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
                .add_enabled(
                    !state.cached_log_text.is_empty(),
                    Button::new(copy_label).small(),
                )
                .on_hover_text(strings.get(StrKey::ActionCopy))
                .clicked()
            {
                ui.ctx().copy_text(state.cached_log_text.clone());
                state.logs_copied_at = Some(now);
            }
        });
    });

    ui.horizontal_wrapped(|ui| {
        ui.weak(strings.get(StrKey::DiagLogsLevelsLabel));
        for level in LogLevel::ALL {
            let active = cfg.level_enabled(level);
            if ui
                .selectable_label(active, strings.get(log_level_key(level)))
                .clicked()
            {
                actions.push(DiagnosticsAction::SetLogLevel {
                    level,
                    enabled: !active,
                });
            }
        }
        ui.separator();
        ui.weak(strings.get(StrKey::DiagLogsChannelsLabel));
        for channel in LogChannel::ALL {
            let active = cfg.channel_enabled(channel);
            if ui
                .selectable_label(active, strings.get(log_channel_key(channel)))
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
    Frame::default()
        .fill(theme::BG_CHROME)
        .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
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
                            .text_color(theme::TEXT_SECONDARY)
                            .desired_width(f32::INFINITY)
                            .desired_rows(1)
                            .frame(Frame::NONE)
                            .margin(Margin::ZERO)
                            .interactive(true),
                    );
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
            timing_row(ui, strings, strings.get(key), summary, warn);
        } else if stage == StageId::Control && has_tier2 {
            timing_cells_row(ui, strings, strings.get(key), 0.0, 0.0, false);
        }
    }
    if let Some(summary) = folded.postprocess().or(vm.diagnostics.ai_postprocess) {
        timing_row(
            ui,
            strings,
            strings.get(StrKey::StagePostprocess),
            summary,
            false,
        );
    }
    if folded.ai_cpu_ep_fallback() || vm.diagnostics.ai_cpu_ep_fallback {
        ui.colored_label(
            theme::STATE_INFO_TEXT,
            strings.get(StrKey::AiStatusCpuFallback),
        );
    } else if vm.ai_telemetry.decoupled_30hz {
        ui.colored_label(
            theme::STATE_WARN_TEXT,
            strings.get(StrKey::DiagDecoupled30Hz),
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
        );
    }
    if let Some(summary) = folded.ui_cpu_delta() {
        timing_row(
            ui,
            strings,
            strings.get(StrKey::UiCpuDeltaLabel),
            summary,
            false,
        );
    }
    if let Some(summary) = folded.unattributed_gpu() {
        timing_row(
            ui,
            strings,
            strings.get(StrKey::UnattributedGpuLabel),
            summary,
            false,
        );
    }
    // Timestamp-source pill (OPEN-UI-10).
    let pill = if data.timestamp_source_gpu {
        StrKey::TimestampGpuPill
    } else {
        StrKey::TimestampCpuPill
    };
    ui.weak(strings.get(pill));
}

fn timing_row(ui: &mut Ui, strings: &StringTable, label: &str, summary: StageSummary, warn: bool) {
    timing_cells_row(
        ui,
        strings,
        label,
        summary.median_ns as f32 / 1_000_000.0,
        summary.p95_ns as f32 / 1_000_000.0,
        warn,
    );
}

fn timing_cells_row(
    ui: &mut Ui,
    strings: &StringTable,
    label: &str,
    median_ms: f32,
    p95_ms: f32,
    warn: bool,
) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let text = strings.timing_cells(median_ms, p95_ms);
            if warn {
                ui.monospace(RichText::new(text).color(theme::STATE_WARN_TEXT));
            } else {
                ui.monospace(text);
            }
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
) {
    let prefs = ctrl.prefs();
    let active_model = vm
        .ai_telemetry
        .active_model_id
        .as_deref()
        .unwrap_or(prefs.model_id.as_str());
    engine_row(ui, strings.get(StrKey::DiagActiveModel), active_model);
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
    );
    if let Some(prefix) = &vm.ai_telemetry.active_model_sha256_prefix {
        engine_row(
            ui,
            strings.get(StrKey::DiagDigest),
            &format!("sha256:{prefix}"),
        );
    }
    engine_row(
        ui,
        strings.get(StrKey::EngineResolution),
        &prefs.output_resolution.to_string(),
    );
    engine_row(
        ui,
        strings.get(StrKey::EngineMirrorPreview),
        strings.get(if prefs.mirror_preview {
            StrKey::ToggleOn
        } else {
            StrKey::ToggleOff
        }),
    );
    engine_row(
        ui,
        strings.get(StrKey::EngineMirrorOutput),
        strings.get(StrKey::MirrorDivergentCaption),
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
    engine_row(ui, strings.get(StrKey::DiagActiveEp), &ep_value);
    let caps_value = if ctrl.effective_requires_matting() {
        format!("matting (lag {})", vm.ai_telemetry.mask_seq_lag)
    } else {
        strings.get(StrKey::AiCapabilitiesNone).to_owned()
    };
    engine_row(ui, strings.get(StrKey::DiagCapabilities), &caps_value);
    if vm.cpu_ep_clamped {
        engine_row(
            ui,
            strings.get(StrKey::DiagMaskClamp),
            strings.get(StrKey::M256ClampBadge),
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
        );
    }
    if let Some(err) = vm.ai_telemetry.last_error.as_deref() {
        ui.add(
            egui::Label::new(egui::RichText::new(err).color(theme::STATE_ERROR_TEXT))
                .wrap_mode(egui::TextWrapMode::Wrap),
        );
    }
    if let (Some(used), Some(total)) = (data.pipeline_cache_used, data.pipeline_cache_total) {
        engine_row(
            ui,
            strings.get(StrKey::PipelineCacheLabel),
            &format!("{used} / {total}"),
        );
    }
    if let Some(drops) = data.preview_drops {
        engine_row(
            ui,
            strings.get(StrKey::PreviewDropsLabel),
            &drops.to_string(),
        );
    }
    if let Some(sheds) = data.fps_sheds {
        engine_row(ui, strings.get(StrKey::FpsShedsLabel), &sheds.to_string());
    }
    if data.asset_budget_exceeded {
        ui.colored_label(
            theme::STATE_WARN_TEXT,
            strings.get(StrKey::AssetBudgetExceededLabel),
        );
    }
}

fn engine_row(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.weak(value);
        });
    });
}

/// Plugins tab: Tier-1/Tier-2 health rows from `vm.diagnostics.plugin_diagnostics`
/// (with `manifests` fallback for any plugin not yet polled), displaying tier,
/// trust badge, runtime state (`Active` / `Idle (0 ms GPU)` / `Trapped`),
/// trap & overrun counters, `last_trap_reason`, and `[Reset & Re-enable]`.
fn plugins_tab(
    ui: &mut Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    manifests: &[PluginManifest],
    out: &mut Vec<UiCommand>,
    actions: &mut Vec<DiagnosticsAction>,
) {
    ui.horizontal_wrapped(|ui| {
        if ui
            .small_button(strings.get(StrKey::PluginActionManage))
            .clicked()
        {
            actions.push(DiagnosticsAction::OpenPluginManager);
        }
        if ui
            .small_button(strings.get(StrKey::ActionInstallSystemDeps))
            .clicked()
        {
            out.push(UiCommand::LaunchSystemSetup);
        }
    });
    for diag in &vm.diagnostics.plugin_diagnostics {
        let tier_key = match diag.tier {
            PluginTier::Tier1Declarative => StrKey::PluginTier1Wgsl,
            PluginTier::Tier2Wasm => StrKey::PluginTier2Wasm,
        };
        ui.horizontal_wrapped(|ui| {
            ui.monospace(diag.plugin_id.as_str());
            ui.weak(strings.get(tier_key));
            if diag.trusted {
                ui.colored_label(theme::ACCENT_SIGNAL_TEXT, strings.get(StrKey::BadgeBundled));
            } else {
                ui.weak(strings.get(StrKey::BadgeUnverified));
            }
            match &diag.state {
                PluginState::Enabled => {
                    let is_idle = vm
                        .layers
                        .iter()
                        .any(|r| r.plugin_id == diag.plugin_id && r.enabled && r.is_idle_zero_gpu);
                    if is_idle {
                        ui.colored_label(theme::TEXT_MUTED, strings.get(StrKey::Tier2IdleZeroGpu));
                    } else {
                        ui.colored_label(
                            theme::ACCENT_SIGNAL_TEXT,
                            strings.get(StrKey::ModelStateActive),
                        );
                    }
                }
                PluginState::Disabled => {
                    ui.weak(strings.get(StrKey::ToggleOff));
                }
                PluginState::Trapped => {
                    ui.colored_label(
                        theme::STATE_ERROR_TEXT,
                        strings.get(StrKey::PluginBadgeTrapped),
                    );
                }
                PluginState::Rejected(reason) => {
                    ui.colored_label(
                        theme::STATE_ERROR_TEXT,
                        format!("{}: {reason}", strings.get(StrKey::PluginBadgeRejected)),
                    );
                }
            }
            if diag.tier == PluginTier::Tier2Wasm
                || diag.trapped_count > 0
                || diag.uniform_overrun_count > 0
            {
                ui.weak(format!(
                    "{}: {} · {}: {}",
                    strings.get(StrKey::PluginDiagTraps),
                    diag.trapped_count,
                    strings.get(StrKey::PluginDiagOverruns),
                    diag.uniform_overrun_count,
                ));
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
                Label::new(RichText::new(reason).color(theme::STATE_ERROR_TEXT))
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
            ui.monospace(manifest.id.as_str());
            ui.weak(strings.get(tier_key));
            if manifest.trusted {
                ui.colored_label(theme::ACCENT_SIGNAL_TEXT, strings.get(StrKey::BadgeBundled));
            }
            let traps = ctrl.gpu_trap_count(&manifest.id);
            if traps > 0 {
                ui.colored_label(theme::STATE_ERROR_TEXT, traps.to_string());
            }
        });
    }
}
