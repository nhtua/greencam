//! Plugin Manager (3-tab) and GIPHY GIF Search modals.
//!
//! Flat sibling of `modals.rs` so `string_table_lint` scans this file directly.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::app::command::{PluginManagerTab, UiCommand};
use crate::app::controller::AppController;
use crate::app::giphy::{
    DecodedThumbnail, DownloadedGif, GiphyItem, GiphyKind, GIF_GRID_COLUMNS, GIF_PAGE_SIZE,
    MAX_CONCURRENT_THUMBNAILS, MAX_REMOTE_PAGES,
};
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::port::{
    InstalledPluginSummaryView, PluginInstallPhase, PluginManagerView, PluginUpdateView,
    RepoPluginCandidateView,
};
use crate::app::view_model::UiViewModel;
use crate::frontend::egui::panels::{PanelIntent, PanelOut};
use crate::frontend::egui::theme;
use crate::frontend::egui::widgets::{
    elevated_card, segmented_tabs, sheet_frame, sunken_well, tactile_button,
    tactile_capsule_button, tactile_painted_icon_button, ButtonTone,
};
use greencam_plugin::catalog::github_direct::parse_public_github_url;
use greencam_plugin::catalog::{PluginListing, PluginSource, VerificationBadge};
use greencam_plugin::manifest::PluginManifest;
use greencam_plugin::state::PluginTier;

use super::modals::{
    icon_cache_key, monogram_for_name, resolve_plugin_icon, CachedPluginIcon, BACKDROP,
};

/// Stable modal id for the 3-tab `Plugin Manager` window.
#[must_use]
pub fn plugin_manager_modal_id() -> egui::Id {
    egui::Id::new("greencam.plugin_manager_modal")
}

fn pm_seen_id() -> egui::Id {
    plugin_manager_modal_id().with("seen")
}

fn pm_trigger_focus_id() -> egui::Id {
    plugin_manager_modal_id().with("trigger_focus")
}

fn pm_url_field_id() -> egui::Id {
    plugin_manager_modal_id().with("url_field")
}

fn pm_search_field_id() -> egui::Id {
    plugin_manager_modal_id().with("search_field")
}

fn pm_marketplace_cta_id() -> egui::Id {
    plugin_manager_modal_id().with("marketplace_cta")
}

fn pm_risk_checkbox_id() -> egui::Id {
    plugin_manager_modal_id().with("risk_ack_checkbox")
}

fn pm_uninstall_cancel_id() -> egui::Id {
    plugin_manager_modal_id().with("uninstall_cancel")
}

/// Reason why the pasted GitHub URL failed client-side validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidUrlKind {
    ReleaseOrTag,
    Generic,
}

/// Pending pre-download unverified-plugin warning target (State B).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingRiskAck {
    pub normalized_url: String,
    pub target_subpath: Option<String>,
}

/// Unread background-job status badge rendered on the `GitHub` tab.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GitHubUnreadBadge {
    #[default]
    None,
    Success,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PluginModalFocus {
    ActiveTabPrimary,
    RiskCheckbox,
    UninstallCancel,
}

/// Persistent UI state for the 3-tab `Plugin Manager` modal (`ui-ux.md` §§2–6).
pub struct PluginManagerModalState {
    pub open: bool,
    pub active_tab: PluginManagerTab,
    pub url_input: String,
    pub invalid_url: Option<InvalidUrlKind>,
    pub risk_ack: Option<PendingRiskAck>,
    pub risk_ack_checked: bool,
    pub selected_repo_job_id: Option<u64>,
    pub selected_repo_ids: BTreeSet<String>,
    pub search_query: String,
    pub pending_uninstall_id: Option<String>,
    pub expanded_details: BTreeSet<String>,
    pub logs_expanded: bool,
    pub unread_github: GitHubUnreadBadge,
    pub cancelled_notice: bool,
    pub dismissed_phase_revision: Option<u64>,
    last_seen_revision: u64,
    last_announced_phase: u8,
    was_update_checking: bool,
    pending_announcement: Option<(String, bool)>,
    focus_request: Option<PluginModalFocus>,
    icon_cache: HashMap<String, CachedPluginIcon>,
}

impl std::fmt::Debug for PluginManagerModalState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginManagerModalState")
            .field("open", &self.open)
            .field("active_tab", &self.active_tab)
            .field("url_input", &self.url_input)
            .field("invalid_url", &self.invalid_url)
            .field("risk_ack", &self.risk_ack)
            .field("risk_ack_checked", &self.risk_ack_checked)
            .field("selected_repo_job_id", &self.selected_repo_job_id)
            .field("selected_repo_ids", &self.selected_repo_ids)
            .field("search_query", &self.search_query)
            .field("pending_uninstall_id", &self.pending_uninstall_id)
            .field("unread_github", &self.unread_github)
            .field("cancelled_notice", &self.cancelled_notice)
            .field("icon_cache_len", &self.icon_cache.len())
            .finish()
    }
}

impl Default for PluginManagerModalState {
    fn default() -> Self {
        Self {
            open: false,
            active_tab: PluginManagerTab::Marketplace,
            url_input: String::new(),
            invalid_url: None,
            risk_ack: None,
            risk_ack_checked: false,
            selected_repo_job_id: None,
            selected_repo_ids: BTreeSet::new(),
            search_query: String::new(),
            pending_uninstall_id: None,
            expanded_details: BTreeSet::new(),
            logs_expanded: false,
            unread_github: GitHubUnreadBadge::None,
            cancelled_notice: false,
            dismissed_phase_revision: None,
            last_seen_revision: 0,
            last_announced_phase: 0,
            was_update_checking: false,
            pending_announcement: None,
            focus_request: None,
            icon_cache: HashMap::new(),
        }
    }
}

impl PluginManagerModalState {
    /// Opens the modal on `tab` (defaults to [`PluginManagerTab::Marketplace`]).
    pub fn open_on(&mut self, tab: Option<PluginManagerTab>) {
        let next_tab = tab.unwrap_or(PluginManagerTab::Marketplace);
        if self.active_tab != next_tab {
            self.switch_tab(next_tab);
        } else if next_tab == PluginManagerTab::GitHub {
            self.unread_github = GitHubUnreadBadge::None;
        }
        self.pending_uninstall_id = None;
        self.focus_request = Some(PluginModalFocus::ActiveTabPrimary);
        self.open = true;
    }

    /// Closes the modal without cancelling any in-flight background job.
    pub fn close(&mut self) {
        self.open = false;
        self.pending_uninstall_id = None;
    }

    /// Switches active tab; leaving `GitHub` clears any armed risk gate so a
    /// stale warning can never remain checked across tab switches.
    pub fn switch_tab(&mut self, tab: PluginManagerTab) {
        if self.active_tab == PluginManagerTab::GitHub && tab != PluginManagerTab::GitHub {
            self.clear_risk_ack();
        }
        if tab == PluginManagerTab::GitHub {
            self.unread_github = GitHubUnreadBadge::None;
        }
        self.active_tab = tab;
        self.pending_uninstall_id = None;
        self.focus_request = Some(PluginModalFocus::ActiveTabPrimary);
    }

    /// Clears the pre-download unverified-plugin risk gate.
    pub fn clear_risk_ack(&mut self) {
        self.risk_ack = None;
        self.risk_ack_checked = false;
    }

    /// Handles an edit to `url_input`, immediately invalidating any armed risk
    /// acknowledgment (prevents swapping Repo A for Repo B after ticking).
    pub fn on_url_edited(&mut self, view_revision: u64, phase: &PluginInstallPhase) {
        self.clear_risk_ack();
        self.invalid_url = None;
        self.cancelled_notice = false;
        if matches!(
            phase,
            PluginInstallPhase::Installed { .. } | PluginInstallPhase::Failed { .. }
        ) {
            self.dismissed_phase_revision = Some(view_revision);
        }
    }

    /// Validates `url_input` and either opens State B (`risk_ack`) or records
    /// an inline [`InvalidUrlKind`]. Never performs network I/O.
    pub fn try_arm_risk_ack(&mut self, target_subpath: Option<String>) -> bool {
        let trimmed = self.url_input.trim();
        if trimmed.is_empty() {
            self.invalid_url = Some(InvalidUrlKind::Generic);
            self.clear_risk_ack();
            return false;
        }
        match parse_public_github_url(trimmed) {
            Ok(parsed) => {
                self.invalid_url = None;
                self.cancelled_notice = false;
                self.risk_ack = Some(PendingRiskAck {
                    normalized_url: parsed.homepage_url,
                    target_subpath,
                });
                self.risk_ack_checked = false;
                self.focus_request = Some(PluginModalFocus::RiskCheckbox);
                true
            }
            Err(err) => {
                let is_release =
                    trimmed.contains("/releases/") || err.to_string().contains("release/tag");
                self.invalid_url = Some(if is_release {
                    InvalidUrlKind::ReleaseOrTag
                } else {
                    InvalidUrlKind::Generic
                });
                self.clear_risk_ack();
                false
            }
        }
    }

    /// Drains any pending AccessKit live-region announcement `(text, assertive)`.
    pub fn take_announcement(&mut self) -> Option<(String, bool)> {
        self.pending_announcement.take()
    }

    /// Number of cached icon textures currently held in memory.
    #[cfg(test)]
    pub(crate) fn cached_icon_count(&self) -> usize {
        self.icon_cache.len()
    }

    /// Synchronizes unread badges, multi-plugin candidate defaults, icon cache
    /// eviction, and AccessKit transition announcements even while closed.
    pub fn sync_view(
        &mut self,
        ctx: &egui::Context,
        view: &PluginManagerView,
        strings: &StringTable,
    ) {
        let _ = ctx;
        // Evict cached icons for uninstalled or upgraded plugins.
        self.icon_cache.retain(|id, entry| {
            view.installed_listings
                .iter()
                .any(|listing| &listing.id == id && icon_cache_key(listing) == entry.cache_key)
        });

        let phase_tag = phase_discriminant(&view.install_phase);
        let revision_changed = view.revision != self.last_seen_revision;
        let phase_changed = phase_tag != self.last_announced_phase || revision_changed;

        if phase_changed {
            match &view.install_phase {
                PluginInstallPhase::SelectingPlugins {
                    job_id, candidates, ..
                } => {
                    if self.selected_repo_job_id != Some(*job_id) {
                        self.selected_repo_job_id = Some(*job_id);
                        self.selected_repo_ids.clear();
                        for c in candidates {
                            if c.result.is_ok() {
                                self.selected_repo_ids.insert(c.id.clone());
                            }
                        }
                        self.pending_announcement = Some((
                            strings.plugin_a11y_found_candidates(candidates.len()),
                            false,
                        ));
                    }
                    self.dismissed_phase_revision = None;
                }
                PluginInstallPhase::Installed { items } => {
                    if !self.open || self.active_tab != PluginManagerTab::GitHub {
                        self.unread_github = GitHubUnreadBadge::Success;
                    }
                    if items.len() == 1 {
                        self.pending_announcement = Some((
                            strings.plugin_a11y_installed_single(&items[0].listing.name),
                            false,
                        ));
                    } else if items.len() > 1 {
                        self.pending_announcement =
                            Some((strings.plugin_a11y_installed_batch(items.len()), false));
                    }
                    self.selected_repo_job_id = None;
                    self.selected_repo_ids.clear();
                    if revision_changed {
                        self.dismissed_phase_revision = None;
                    }
                }
                PluginInstallPhase::Failed { error } => {
                    if !self.open || self.active_tab != PluginManagerTab::GitHub {
                        self.unread_github = GitHubUnreadBadge::Error;
                    }
                    self.pending_announcement = Some((error.clone(), true));
                    self.selected_repo_job_id = None;
                    self.selected_repo_ids.clear();
                    if revision_changed {
                        self.dismissed_phase_revision = None;
                    }
                }
                PluginInstallPhase::Cancelled => {
                    self.cancelled_notice = true;
                    self.pending_announcement =
                        Some((strings.get(StrKey::PluginCancelledNotice).to_owned(), false));
                    self.selected_repo_job_id = None;
                    self.selected_repo_ids.clear();
                }
                PluginInstallPhase::Downloading { .. }
                | PluginInstallPhase::Validating { .. }
                | PluginInstallPhase::Installing { .. } => {
                    self.cancelled_notice = false;
                    self.dismissed_phase_revision = None;
                }
                PluginInstallPhase::Idle => {
                    self.selected_repo_job_id = None;
                    self.selected_repo_ids.clear();
                }
            }
            self.last_seen_revision = view.revision;
            self.last_announced_phase = phase_tag;
        }

        let checking_now = view.update_check_in_flight.is_some();
        if self.was_update_checking && !checking_now {
            let updates = view
                .update_states
                .values()
                .filter(|s| matches!(s, PluginUpdateView::UpdateAvailable { .. }))
                .count();
            let text = if updates > 0 {
                strings.plugin_a11y_updates_available(updates)
            } else {
                strings.plugin_a11y_all_up_to_date().to_owned()
            };
            self.pending_announcement = Some((text, false));
        }
        self.was_update_checking = checking_now;
    }

    fn resolve_icon_texture(
        &mut self,
        ctx: &egui::Context,
        listing: &PluginListing,
    ) -> Option<egui::TextureHandle> {
        resolve_plugin_icon(&mut self.icon_cache, ctx, listing)
    }
}

fn phase_discriminant(phase: &PluginInstallPhase) -> u8 {
    match phase {
        PluginInstallPhase::Idle => 0,
        PluginInstallPhase::Downloading { .. } => 1,
        PluginInstallPhase::Validating { .. } => 2,
        PluginInstallPhase::SelectingPlugins { .. } => 3,
        PluginInstallPhase::Installing { .. } => 4,
        PluginInstallPhase::Installed { .. } => 5,
        PluginInstallPhase::Cancelled => 6,
        PluginInstallPhase::Failed { .. } => 7,
    }
}

fn truncate_description(desc: &str, max_chars: usize) -> String {
    let mut chars = desc.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let trimmed = collected.trim_end();
        format!("{trimmed}…")
    } else {
        collected
    }
}

fn short_branch_name(resolved_ref: &str) -> &str {
    resolved_ref
        .strip_prefix("refs/heads/")
        .unwrap_or(resolved_ref)
}

fn is_install_busy(phase: &PluginInstallPhase) -> bool {
    matches!(
        phase,
        PluginInstallPhase::Downloading { .. }
            | PluginInstallPhase::Validating { .. }
            | PluginInstallPhase::SelectingPlugins { .. }
            | PluginInstallPhase::Installing { .. }
    )
}

fn fallback_listing_from_manifest(
    manifest: &PluginManifest,
    bundled_ids: &[String],
) -> PluginListing {
    let bundled = manifest.trusted || bundled_ids.iter().any(|id| id == &manifest.id);
    let name = manifest
        .name
        .clone()
        .unwrap_or_else(|| crate::frontend::egui::panels::layer_stack::humanize(&manifest.id));
    let publisher = manifest.publisher.clone().unwrap_or_default();
    let description = manifest.description.clone().unwrap_or_default();
    let tier = if manifest.wasm.is_some() {
        PluginTier::Tier2Wasm
    } else {
        PluginTier::Tier1Declarative
    };
    PluginListing {
        id: manifest.id.clone(),
        name,
        publisher,
        version: manifest.version.clone(),
        released_at: manifest.released_at.clone(),
        description,
        icon: None,
        homepage_url: manifest.homepage.clone(),
        source: PluginSource::LocalPath {
            path: std::path::PathBuf::new(),
        },
        requires: manifest.requires.clone(),
        tier,
        verification: if bundled {
            VerificationBadge::Bundled
        } else {
            VerificationBadge::UnverifiedCommunity
        },
        sha256_prefix: None,
    }
}

fn effective_installed_listings(
    view: &PluginManagerView,
    manifests: &[PluginManifest],
) -> Vec<PluginListing> {
    let mut items = view.installed_listings.clone();
    for manifest in manifests {
        if !items.iter().any(|l| l.id == manifest.id) {
            items.push(fallback_listing_from_manifest(manifest, &view.bundled_ids));
        }
    }
    items
}

fn left_accent_card(
    ui: &mut egui::Ui,
    accent: egui::Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let palette = theme::palette_for(ui.ctx());
    let frame_resp = egui::Frame::new()
        .fill(palette.bg_surface_elevated)
        .stroke(egui::Stroke::new(1.0, palette.rim_outer))
        .corner_radius(theme::RADIUS_CARD)
        .inner_margin(egui::Margin {
            left: (theme::spacing::MD + 4.0) as i8,
            right: theme::spacing::MD as i8,
            top: theme::spacing::SM as i8 + 2,
            bottom: theme::spacing::SM as i8 + 2,
        })
        .show(ui, add_contents);
    let r = frame_resp.response.rect;
    let inset_y = 8.0_f32.min((r.height() * 0.25).max(0.0));
    let bar = egui::Rect::from_min_max(
        egui::pos2(r.min.x + 2.0, r.min.y + inset_y),
        egui::pos2(r.min.x + 5.0, r.max.y - inset_y),
    );
    ui.painter().rect_filled(bar, 2.0, accent);
}

fn paint_rounded_plugin_chip(
    ui: &mut egui::Ui,
    size: f32,
    name: &str,
    texture: Option<&egui::TextureHandle>,
) {
    let palette = theme::palette_for(ui.ctx());
    let (rect, _resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let radius = theme::RADIUS_WELL.min(size * 0.3);
    if let Some(tex) = texture {
        let painter = ui.painter_at(rect);
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        painter.image(tex.id(), rect, uv, egui::Color32::WHITE);
        painter.rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.0, palette.rim_outer),
            egui::StrokeKind::Inside,
        );
        return;
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, radius, palette.bg_sunken);
    painter.rect_stroke(
        rect,
        radius,
        egui::Stroke::new(1.0, palette.rim_outer),
        egui::StrokeKind::Inside,
    );
    if let Some(monogram) = monogram_for_name(name) {
        let font = egui::FontId::new(
            (size * 0.36).clamp(11.0, 15.0),
            egui::FontFamily::Proportional,
        );
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            monogram,
            font,
            palette.text_primary,
        );
    } else {
        theme::paint_icon(
            &painter,
            rect.shrink(size * 0.18),
            theme::Icon::Dot,
            palette.text_secondary,
        );
    }
}

fn icon_badge_pill(
    ui: &mut egui::Ui,
    icon: Option<theme::Icon>,
    text: &str,
    color: egui::Color32,
    tooltip: Option<&str>,
) {
    let pill_bg = egui::Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (0.14 * 255.0) as u8,
    );
    let resp = egui::Frame::new()
        .fill(pill_bg)
        .corner_radius(egui::CornerRadius::same(255))
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if let Some(ic) = icon {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(11.0, 11.0), egui::Sense::hover());
                    theme::paint_icon(&ui.painter_at(rect), rect, ic, color);
                }
                ui.label(
                    egui::RichText::new(text)
                        .font(theme::caption_font())
                        .color(color),
                );
            });
        })
        .response;
    if let Some(tip) = tooltip {
        let _ = resp.on_hover_text(tip);
    }
}

fn destructive_pill_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let palette = theme::palette_for(ui.ctx());
    let enabled = ui.is_enabled();
    let fill = if enabled {
        palette.state_error
    } else {
        palette.bg_surface_active
    };
    let fg = if enabled {
        egui::Color32::WHITE
    } else {
        palette.text_muted
    };
    ui.add(
        egui::Button::new(
            egui::RichText::new(label)
                .font(theme::medium_font())
                .color(fg),
        )
        .fill(fill)
        .stroke(egui::Stroke::NONE)
        .corner_radius(theme::RADIUS_WELL)
        .min_size(egui::vec2(theme::MIN_HIT_TARGET, 32.0)),
    )
}

const PLUGIN_ACTION_BTN_HEIGHT: f32 = 32.0;

/// Uniform `32 pt` 2.5D tactile button with an optional trailing vector icon
/// inside the button hit rect, mirroring `widgets/button.rs` chrome.
fn uniform_action_button(
    ui: &mut egui::Ui,
    label: &str,
    icon: Option<(theme::Icon, egui::Color32)>,
    tone: ButtonTone,
    capsule: bool,
) -> egui::Response {
    use crate::frontend::egui::widgets::gradient::{
        paint_focus_ring, paint_outer_rim, paint_rounded_vertical_gradient, paint_soft_shadow,
        paint_top_catchlight, scale_alpha, shade_color, soft_shadow, Elevation,
    };

    let palette = theme::palette_for(ui.ctx());
    let dark = theme::relative_luminance(palette.bg_window) < 0.5;
    let font = if tone == ButtonTone::Primary {
        theme::semibold_font()
    } else {
        theme::medium_font()
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, egui::Color32::PLACEHOLDER);

    let icon_size = 16.0;
    let icon_gap = 2.0;
    let icon_extra = if icon.is_some() {
        icon_gap + icon_size
    } else {
        0.0
    };
    let pad_x = theme::BUTTON_PADDING.x;
    let pad_right = if icon.is_some() { 10.0 } else { pad_x };
    let content_w = galley.size().x + icon_extra;
    let desired = egui::vec2(
        (pad_x + content_w + pad_right).max(theme::MIN_HIT_TARGET),
        PLUGIN_ACTION_BTN_HEIGHT,
    );
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let enabled = ui.is_enabled();
        let hovered = enabled && resp.hovered();
        let pressed = enabled && resp.is_pointer_button_down_on();
        let (top, bottom, rim, catchlight, fg) = match tone {
            ButtonTone::Primary => {
                let (mut t, mut b) = (palette.pine_grad_top, palette.pine_grad_bottom);
                if pressed {
                    t = shade_color(t, 0.90);
                    b = shade_color(b, 0.92);
                } else if hovered {
                    t = palette.accent_signal_hover;
                }
                let rim = if dark {
                    egui::Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x18)
                } else {
                    egui::Color32::from_rgba_unmultiplied(0x0B, 0x42, 0x2E, 0x6B)
                };
                let catch = if dark {
                    egui::Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x24)
                } else {
                    egui::Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x4D)
                };
                (t, b, rim, catch, egui::Color32::WHITE)
            }
            ButtonTone::Secondary => {
                let (mut t, mut b) = (palette.surface_grad_top, palette.surface_grad_bottom);
                if pressed {
                    t = palette.bg_surface_hover;
                    b = palette.bg_surface_hover;
                } else if hovered {
                    t = palette.bg_surface_elevated;
                    b = palette.bg_surface_hover;
                }
                (
                    t,
                    b,
                    palette.rim_outer,
                    palette.rim_specular,
                    palette.text_primary,
                )
            }
            ButtonTone::Warning => {
                let mut t = palette.state_warn;
                let mut b = shade_color(palette.state_warn, 0.84);
                if pressed {
                    t = shade_color(t, 0.90);
                    b = shade_color(b, 0.90);
                } else if hovered {
                    t = egui::Color32::from_rgb(
                        t.r().saturating_add(16),
                        t.g().saturating_add(12),
                        t.b().saturating_add(4),
                    );
                }
                (
                    t,
                    b,
                    egui::Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 0x33),
                    egui::Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 0x38),
                    egui::Color32::WHITE,
                )
            }
            ButtonTone::Ghost => {
                let fill = if pressed {
                    palette.bg_surface_active
                } else if hovered {
                    palette.bg_surface_hover
                } else {
                    egui::Color32::TRANSPARENT
                };
                let rim = if hovered || pressed {
                    palette.rim_outer
                } else {
                    egui::Color32::TRANSPARENT
                };
                (
                    fill,
                    fill,
                    rim,
                    egui::Color32::TRANSPARENT,
                    palette.text_primary,
                )
            }
        };

        let y_offset = if pressed { 0.5 } else { 0.0 };
        let draw_rect = rect.translate(egui::vec2(0.0, y_offset));
        let radius = if capsule {
            draw_rect.height() * 0.5
        } else {
            theme::RADIUS_WELL
        };
        let scale = |c: egui::Color32| {
            if enabled {
                c
            } else {
                scale_alpha(c, 0.5)
            }
        };
        let painter = ui.painter();
        if enabled && tone != ButtonTone::Ghost && !pressed {
            paint_soft_shadow(
                painter,
                draw_rect,
                radius,
                soft_shadow(&palette, Elevation::Low),
            );
        }
        paint_rounded_vertical_gradient(painter, draw_rect, radius, scale(top), scale(bottom));
        if rim.a() > 0 {
            paint_outer_rim(painter, draw_rect, radius, scale(rim));
        }
        if enabled && catchlight.a() > 0 {
            paint_top_catchlight(painter, draw_rect, radius, catchlight);
        }
        if resp.has_focus() {
            paint_focus_ring(painter, rect, radius, palette.focus_ring);
        }

        let start_x = draw_rect.left() + pad_x;
        let text_pos = egui::pos2(
            if icon.is_some() {
                start_x
            } else {
                draw_rect.center().x - galley.size().x * 0.5
            },
            draw_rect.center().y - galley.size().y * 0.5,
        );
        let text_w = galley.size().x;
        painter.galley(text_pos, galley, scale(fg));
        if let Some((ic, ic_color)) = icon {
            let ic_center = egui::pos2(
                start_x + text_w + icon_gap + icon_size * 0.5,
                draw_rect.center().y,
            );
            let ic_rect = egui::Rect::from_center_size(ic_center, egui::vec2(icon_size, icon_size));
            theme::paint_icon(&ui.painter_at(ic_rect), ic_rect, ic, scale(ic_color));
        }
    }
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    resp
}

fn icon_link_button(
    ui: &mut egui::Ui,
    label: &str,
    icon: theme::Icon,
    color: egui::Color32,
) -> egui::Response {
    uniform_action_button(ui, label, Some((icon, color)), ButtonTone::Ghost, false)
}

/// Renders the 3-tab `Plugin Manager` popup modal (`ui-ux.md` §§2–6):
/// `Marketplace` (default, Coming Soon) -> `GitHub` (URL installer, risk gate,
/// State C2 multi-plugin selector, State D summary) -> `Installed` (detailed
/// cards, search, update checks, inline two-step hot-uninstall).
pub fn plugin_manager_modal(
    ui: &mut egui::Ui,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    manifests: &[PluginManifest],
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    let ctx = ui.ctx().clone();
    if !state.open {
        ctx.data_mut(|d| d.remove_temp::<bool>(pm_seen_id()));
        if let Some(trigger) = ctx.data(|d| d.get_temp::<egui::Id>(pm_trigger_focus_id())) {
            ctx.data_mut(|d| d.remove::<egui::Id>(pm_trigger_focus_id()));
            ctx.memory_mut(|m| m.request_focus(trigger));
        }
        return;
    }
    theme::install_fonts(&ctx);

    state.sync_view(&ctx, &vm.plugin_manager, strings);

    let first_frame = !ctx
        .data(|d| d.get_temp::<bool>(pm_seen_id()))
        .unwrap_or(false);
    ctx.data_mut(|d| d.insert_temp(pm_seen_id(), true));

    if first_frame
        && ctx
            .data(|d| d.get_temp::<egui::Id>(pm_trigger_focus_id()))
            .is_none()
    {
        if let Some(focus) = ctx.memory(|m| m.focused()) {
            ctx.data_mut(|d| d.insert_temp(pm_trigger_focus_id(), focus));
        }
        state.focus_request = Some(PluginModalFocus::ActiveTabPrimary);
    }

    let screen = ctx.input(|i| i.content_rect());
    let viewport_w = screen.width().max(320.0);
    let viewport_h = screen.height().max(240.0);
    let target_w = (viewport_w - 32.0).clamp(320.0, 680.0);
    let min_w = target_w.min(560.0);
    let max_body_h = (viewport_h - 190.0).clamp(160.0, 400.0);
    let compact = target_w < 520.0;
    let icon_size = if compact { 32.0 } else { 40.0 };

    // Escape precedence (`ui-ux.md` §6): inline uninstall -> AwaitingRiskAck ->
    // SelectingPlugins (discards .staging/) -> close modal (keeps jobs alive).
    let mut close_requested = false;
    let escape_pressed = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let mut escape_handled_inner = false;
    if escape_pressed {
        if state.pending_uninstall_id.is_some() {
            state.pending_uninstall_id = None;
            escape_handled_inner = true;
        } else if state.risk_ack.is_some() {
            state.clear_risk_ack();
            escape_handled_inner = true;
        } else if state.active_tab == PluginManagerTab::GitHub {
            if let PluginInstallPhase::SelectingPlugins { job_id, .. } =
                &vm.plugin_manager.install_phase
            {
                out.command(UiCommand::DiscardRepoPluginSelection { job_id: *job_id });
                state.selected_repo_job_id = None;
                state.selected_repo_ids.clear();
                escape_handled_inner = true;
            } else {
                close_requested = true;
            }
        } else {
            close_requested = true;
        }
    }

    let listings = effective_installed_listings(&vm.plugin_manager, manifests);
    let installed_count = listings.len();

    let palette = theme::palette_for(&ctx);
    let modal = egui::Modal::new(plugin_manager_modal_id())
        .frame(sheet_frame(&ctx, None))
        .backdrop_color(BACKDROP)
        .show(&ctx, |ui| {
            ui.set_min_width(min_w);
            ui.set_max_width(target_w);

            // Header row: Title + Close [×]
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    let mut heading_font = theme::title_font();
                    heading_font.size = 16.0;
                    ui.heading(
                        egui::RichText::new(strings.get(StrKey::PluginModalTitle))
                            .font(heading_font)
                            .color(palette.text_primary),
                    );
                    ui.label(
                        egui::RichText::new(strings.get(StrKey::PluginModalSubtitle))
                            .font(theme::caption_font())
                            .color(palette.text_secondary),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    let close_label = strings.get(StrKey::A11yClose);
                    if tactile_painted_icon_button(
                        ui,
                        theme::Icon::Cross,
                        close_label,
                        close_label,
                        ButtonTone::Ghost,
                    )
                    .clicked()
                    {
                        close_requested = true;
                    }
                });
            });
            ui.add_space(theme::spacing::SM);

            // Fixed 3-tab bar: Marketplace -> GitHub -> Installed (N)
            pm_tab_bar(ui, strings, &vm.plugin_manager, installed_count, state);
            ui.add_space(theme::spacing::SM);

            // Persistent status strip above body when a GitHub job is active or
            // unread while viewing another tab.
            if state.active_tab != PluginManagerTab::GitHub {
                pm_background_status_strip(ui, strings, &vm.plugin_manager, state);
            }

            // Scrollable middle tab body.
            egui::ScrollArea::vertical()
                .id_salt("greencam.plugin_manager_body")
                .max_height(max_body_h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    match state.active_tab {
                        PluginManagerTab::Marketplace => {
                            pm_marketplace_tab(ui, strings, installed_count, state);
                        }
                        PluginManagerTab::GitHub => {
                            pm_github_tab(
                                ui,
                                &ctx,
                                strings,
                                &vm.plugin_manager,
                                icon_size,
                                compact,
                                state,
                                out,
                            );
                        }
                        PluginManagerTab::Installed => {
                            pm_installed_tab(
                                ui, &ctx, vm, strings, ctrl, &listings, icon_size, compact, state,
                                out,
                            );
                        }
                    }
                });

            ui.add_space(theme::spacing::SM);
            // Fixed footer: User plugins dir (on Installed) + Close.
            ui.horizontal_wrapped(|ui| {
                if state.active_tab == PluginManagerTab::Installed {
                    let dir_str = vm.plugin_manager.user_plugins_dir.display().to_string();
                    let label = format!(
                        "{} {dir_str}",
                        strings.get(StrKey::PluginUserPluginsDirLabel)
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&label)
                                .font(theme::caption_font())
                                .color(palette.text_muted),
                        )
                        .truncate(),
                    )
                    .on_hover_text(dir_str);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if tactile_button(
                        ui,
                        strings.get(StrKey::PluginModalClose),
                        ButtonTone::Secondary,
                    )
                    .clicked()
                    {
                        close_requested = true;
                    }
                });
            });
        });

    if let Some(target) = state.focus_request.take() {
        let id = match target {
            PluginModalFocus::ActiveTabPrimary => match state.active_tab {
                PluginManagerTab::Marketplace => pm_marketplace_cta_id(),
                PluginManagerTab::GitHub => pm_url_field_id(),
                PluginManagerTab::Installed => pm_search_field_id(),
            },
            PluginModalFocus::RiskCheckbox => pm_risk_checkbox_id(),
            PluginModalFocus::UninstallCancel => pm_uninstall_cancel_id(),
        };
        ctx.memory_mut(|m| m.request_focus(id));
    }

    let modal_closed = modal.backdrop_response.clicked()
        || (modal.should_close() && !escape_handled_inner && !first_frame);
    if close_requested || modal_closed {
        state.close();
        ctx.data_mut(|d| d.remove_temp::<bool>(pm_seen_id()));
        if let Some(trigger) = ctx.data(|d| d.get_temp::<egui::Id>(pm_trigger_focus_id())) {
            ctx.data_mut(|d| d.remove::<egui::Id>(pm_trigger_focus_id()));
            ctx.memory_mut(|m| m.request_focus(trigger));
        }
        out.intent(crate::frontend::egui::panels::PanelIntent::ClosePluginManager);
    }
}

fn pm_tab_bar(
    ui: &mut egui::Ui,
    strings: &StringTable,
    view: &PluginManagerView,
    installed_count: usize,
    state: &mut PluginManagerModalState,
) {
    let palette = theme::palette_for(ui.ctx());
    let in_flight = is_install_busy(&view.install_phase);
    let error_fg = ui.visuals().error_fg_color;
    let github_badge = if in_flight {
        Some((theme::Icon::Spinner, palette.state_info))
    } else {
        match state.unread_github {
            GitHubUnreadBadge::Success => Some((theme::Icon::Check, palette.accent_signal_text)),
            GitHubUnreadBadge::Error => Some((theme::Icon::Cross, error_fg)),
            GitHubUnreadBadge::None => None,
        }
    };

    let installed_label = strings.plugin_tab_installed_count(installed_count);
    let items = [
        (
            PluginManagerTab::Marketplace,
            strings.get(StrKey::PluginTabMarketplace),
        ),
        (
            PluginManagerTab::GitHub,
            strings.get(StrKey::PluginTabGitHub),
        ),
        (PluginManagerTab::Installed, installed_label.as_str()),
    ];
    let mut current = state.active_tab;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme::spacing::SM;
        if segmented_tabs(ui, &mut current, &items) {
            state.switch_tab(current);
        }
        if let Some((icon, color)) = github_badge {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
            theme::paint_icon(&ui.painter_at(rect), rect, icon, color);
        }
    });
}

fn pm_background_status_strip(
    ui: &mut egui::Ui,
    strings: &StringTable,
    view: &PluginManagerView,
    state: &mut PluginManagerModalState,
) {
    let palette = theme::palette_for(ui.ctx());
    let strip = match &view.install_phase {
        PluginInstallPhase::Downloading { .. } => Some((
            theme::Icon::Spinner,
            palette.state_info,
            strings.get(StrKey::PluginPhaseDownloadingTitle),
        )),
        PluginInstallPhase::Validating { .. } => Some((
            theme::Icon::Spinner,
            palette.state_info,
            strings.get(StrKey::PluginPhaseValidating),
        )),
        PluginInstallPhase::Installing { .. } => Some((
            theme::Icon::Spinner,
            palette.state_info,
            strings.get(StrKey::PluginPhaseInstalling),
        )),
        PluginInstallPhase::SelectingPlugins { .. } => Some((
            theme::Icon::Check,
            palette.state_info,
            strings.get(StrKey::PluginSelectTitle),
        )),
        PluginInstallPhase::Installed { .. }
            if state.unread_github == GitHubUnreadBadge::Success =>
        {
            Some((
                theme::Icon::Check,
                palette.accent_signal_text,
                strings.get(StrKey::PluginInstalledReadyTitle),
            ))
        }
        PluginInstallPhase::Failed { .. } if state.unread_github == GitHubUnreadBadge::Error => {
            Some((
                theme::Icon::Cross,
                ui.visuals().error_fg_color,
                strings.get(StrKey::PluginErrorTitle),
            ))
        }
        _ => None,
    };
    if let Some((icon, color, text)) = strip {
        sunken_well(ui, 8.0, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                theme::paint_icon(&ui.painter_at(rect), rect, icon, color);
                ui.colored_label(color, text);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if tactile_button(
                        ui,
                        strings.get(StrKey::PluginTabGitHub),
                        ButtonTone::Secondary,
                    )
                    .clicked()
                    {
                        state.switch_tab(PluginManagerTab::GitHub);
                    }
                });
            });
        });
        ui.add_space(theme::spacing::XS);
    }
}

fn pm_marketplace_tab(
    ui: &mut egui::Ui,
    strings: &StringTable,
    installed_count: usize,
    state: &mut PluginManagerModalState,
) {
    let palette = theme::palette_for(ui.ctx());
    ui.add_space(theme::spacing::XS);
    elevated_card(ui, theme::CARD_PADDING, false, |ui| {
        ui.set_width(ui.available_width());
        ui.strong(
            egui::RichText::new(strings.get(StrKey::PluginMarketplaceComingSoonTitle))
                .font(theme::title_font())
                .color(palette.text_primary),
        );
        ui.add_space(theme::spacing::XS);
        ui.add(
            egui::Label::new(
                egui::RichText::new(strings.get(StrKey::PluginMarketplaceComingSoonBody))
                    .color(palette.text_secondary),
            )
            .wrap_mode(egui::TextWrapMode::Wrap),
        );
        ui.add_space(theme::spacing::MD);
        ui.horizontal_wrapped(|ui| {
            let cta_resp = tactile_capsule_button(
                ui,
                strings.get(StrKey::PluginMarketplaceInstallFromGitHub),
                ButtonTone::Primary,
            );
            if ui.ctx().memory(|m| m.focused()) == Some(pm_marketplace_cta_id()) {
                ui.ctx().memory_mut(|m| m.request_focus(cta_resp.id));
            }
            if cta_resp.clicked() {
                state.switch_tab(PluginManagerTab::GitHub);
            }
            if tactile_button(
                ui,
                &strings.plugin_view_installed_count(installed_count),
                ButtonTone::Secondary,
            )
            .clicked()
            {
                state.switch_tab(PluginManagerTab::Installed);
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn pm_github_tab(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    strings: &StringTable,
    view: &PluginManagerView,
    icon_size: f32,
    compact: bool,
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    let palette = theme::palette_for(ui.ctx());
    let busy = is_install_busy(&view.install_phase);
    let risk_open = state.risk_ack.is_some();

    ui.label(
        egui::RichText::new(strings.get(StrKey::PluginGitHubSectionTitle))
            .font(theme::caption_font())
            .color(palette.text_muted),
    );
    ui.add_space(theme::spacing::XS);

    let prev_url = state.url_input.clone();
    let mut submit_install = false;
    let mut validate_now = false;
    let pasted = ui
        .ctx()
        .input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));

    ui.horizontal(|ui| {
        let btn_reserve = 104.0;
        let field_w = (ui.available_width() - btn_reserve - 16.0).max(140.0);
        let edit_resp = sunken_well(ui, 6.0, |ui| {
            ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut state.url_input)
                    .id(pm_url_field_id())
                    .frame(egui::Frame::NONE)
                    .desired_width(field_w)
                    .hint_text(strings.get(StrKey::PluginGitHubUrlPlaceholder)),
            )
        })
        .inner;
        if edit_resp.changed() && state.url_input != prev_url {
            state.on_url_edited(view.revision, &view.install_phase);
        }
        if edit_resp.lost_focus() && !edit_resp.ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                submit_install = true;
            } else if !state.url_input.trim().is_empty() && state.risk_ack.is_none() {
                validate_now = true;
            }
        }
        if edit_resp.has_focus() && pasted {
            validate_now = true;
        }
        let install_enabled = !busy && !risk_open && !state.url_input.trim().is_empty();
        if ui
            .add_enabled_ui(install_enabled, |ui| {
                tactile_capsule_button(
                    ui,
                    strings.get(StrKey::PluginActionInstall),
                    ButtonTone::Primary,
                )
            })
            .inner
            .clicked()
        {
            submit_install = true;
        }
    });

    if submit_install && !busy && !risk_open {
        state.try_arm_risk_ack(None);
    } else if validate_now && !busy && !risk_open && !state.url_input.trim().is_empty() {
        let trimmed = state.url_input.trim();
        match parse_public_github_url(trimmed) {
            Ok(_) => state.invalid_url = None,
            Err(err) => {
                let is_release =
                    trimmed.contains("/releases/") || err.to_string().contains("release/tag");
                state.invalid_url = Some(if is_release {
                    InvalidUrlKind::ReleaseOrTag
                } else {
                    InvalidUrlKind::Generic
                });
            }
        }
    }

    ui.add(
        egui::Label::new(
            egui::RichText::new(strings.get(StrKey::PluginGitHubUrlHint))
                .font(theme::caption_font())
                .color(palette.text_muted),
        )
        .wrap_mode(egui::TextWrapMode::Wrap),
    );

    if let Some(kind) = state.invalid_url {
        ui.add_space(theme::spacing::XS);
        let msg_key = match kind {
            InvalidUrlKind::ReleaseOrTag => StrKey::PluginInvalidUrlReleaseHint,
            InvalidUrlKind::Generic => StrKey::PluginInvalidUrlGeneric,
        };
        ui.horizontal_wrapped(|ui| {
            let error_fg = ui.visuals().error_fg_color;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            theme::paint_icon(&ui.painter_at(rect), rect, theme::Icon::Cross, error_fg);
            ui.add(
                egui::Label::new(egui::RichText::new(strings.get(msg_key)).color(error_fg))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
        });
    }

    if state.cancelled_notice
        && state.risk_ack.is_none()
        && matches!(
            view.install_phase,
            PluginInstallPhase::Idle | PluginInstallPhase::Cancelled
        )
    {
        ui.add_space(theme::spacing::XS);
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            theme::paint_icon(
                &ui.painter_at(rect),
                rect,
                theme::Icon::Circle,
                palette.text_secondary,
            );
            ui.label(
                egui::RichText::new(strings.get(StrKey::PluginCancelledNotice))
                    .color(palette.text_secondary),
            );
        });
    }

    // State B: Pre-download unverified-plugin risk gate.
    if let Some(target) = state.risk_ack.clone() {
        ui.add_space(theme::spacing::SM);
        left_accent_card(ui, palette.state_warn, |ui| {
            let warn_fg = ui.visuals().warn_fg_color;
            ui.horizontal_wrapped(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                theme::paint_icon(&ui.painter_at(rect), rect, theme::Icon::TriangleUp, warn_fg);
                ui.strong(
                    egui::RichText::new(strings.get(StrKey::PluginRiskWarningTitle)).color(warn_fg),
                );
            });
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.plugin_risk_target(&target.normalized_url))
                        .font(theme::mono_font())
                        .color(palette.text_primary),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(theme::spacing::XS);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::PluginRiskWarningBody))
                        .color(palette.text_secondary),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(theme::spacing::XS);
            ui.horizontal_wrapped(|ui| {
                if icon_link_button(
                    ui,
                    strings.get(StrKey::PluginActionOpenRepository),
                    theme::Icon::OpenExternal,
                    palette.state_info,
                )
                .clicked()
                {
                    out.command(UiCommand::OpenExternalUrl(target.normalized_url.clone()));
                }
                ui.label(
                    egui::RichText::new(strings.get(StrKey::PluginRiskWarningSandboxNote))
                        .font(theme::caption_font())
                        .color(palette.text_muted),
                );
            });
            ui.add_space(theme::spacing::XS);
            ui.horizontal_wrapped(|ui| {
                let chk = ui.add(egui::Checkbox::new(
                    &mut state.risk_ack_checked,
                    strings.get(StrKey::PluginRiskWarningAckCheckbox),
                ));
                if ui.ctx().memory(|m| m.focused()) == Some(pm_risk_checkbox_id()) {
                    ui.ctx().memory_mut(|m| m.request_focus(chk.id));
                }
            });
            ui.add_space(theme::spacing::SM);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled_ui(state.risk_ack_checked, |ui| {
                        tactile_capsule_button(
                            ui,
                            strings.get(StrKey::PluginActionDownloadAndInstall),
                            ButtonTone::Primary,
                        )
                    })
                    .inner
                    .clicked()
                {
                    out.command(UiCommand::StartPluginInstall {
                        url: target.normalized_url,
                        target_subpath: target.target_subpath,
                    });
                    state.clear_risk_ack();
                    state.dismissed_phase_revision = None;
                }
                if tactile_button(
                    ui,
                    strings.get(StrKey::PluginActionCancel),
                    ButtonTone::Secondary,
                )
                .clicked()
                {
                    state.clear_risk_ack();
                }
            });
        });
        return;
    }

    let phase_dismissed = state.dismissed_phase_revision == Some(view.revision);
    match &view.install_phase {
        PluginInstallPhase::Downloading {
            job_id,
            downloaded_bytes,
            total_bytes,
        } => {
            ui.add_space(theme::spacing::SM);
            pm_progress_card(
                ui,
                strings,
                *job_id,
                Some((*downloaded_bytes, *total_bytes)),
                StrKey::PluginPhaseDownloadingTitle,
                true,
                &view.logs,
                out,
            );
        }
        PluginInstallPhase::Validating { job_id } => {
            ui.add_space(theme::spacing::SM);
            pm_progress_card(
                ui,
                strings,
                *job_id,
                None,
                StrKey::PluginPhaseValidating,
                true,
                &view.logs,
                out,
            );
        }
        PluginInstallPhase::Installing { job_id } => {
            ui.add_space(theme::spacing::SM);
            pm_progress_card(
                ui,
                strings,
                *job_id,
                None,
                StrKey::PluginPhaseInstalling,
                false,
                &view.logs,
                out,
            );
        }
        PluginInstallPhase::SelectingPlugins {
            job_id,
            repo,
            resolved_ref,
            candidates,
        } => {
            ui.add_space(theme::spacing::SM);
            pm_select_plugins_card(
                ui,
                strings,
                *job_id,
                repo,
                resolved_ref,
                candidates,
                icon_size,
                state,
                out,
            );
        }
        PluginInstallPhase::Installed { items } if !phase_dismissed && !items.is_empty() => {
            ui.add_space(theme::spacing::SM);
            pm_installed_summary_card(ui, ctx, strings, items, icon_size, compact, state, out);
        }
        PluginInstallPhase::Failed { error } if !phase_dismissed => {
            ui.add_space(theme::spacing::SM);
            pm_failed_card(ui, strings, error, &view.logs, view.revision, state);
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn pm_progress_card(
    ui: &mut egui::Ui,
    strings: &StringTable,
    job_id: u64,
    bytes: Option<(u64, u64)>,
    title_key: StrKey,
    cancel_enabled: bool,
    logs: &[String],
    out: &mut PanelOut,
) {
    let palette = theme::palette_for(ui.ctx());
    left_accent_card(ui, palette.state_info, |ui| {
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
            theme::paint_icon(
                &ui.painter_at(rect),
                rect,
                theme::Icon::Spinner,
                palette.state_info,
            );
            ui.strong(egui::RichText::new(strings.get(title_key)).color(palette.text_primary));
        });
        ui.add_space(theme::spacing::XS);
        let (frac, label) = match bytes {
            Some((dl, total)) if total > 0 => {
                let f = (dl as f32 / total as f32).clamp(0.0, 1.0);
                let pct = (f * 100.0).round() as u8;
                let dl_mb = dl as f32 / (1024.0 * 1024.0);
                let total_mb = total as f32 / (1024.0 * 1024.0);
                let branch = if logs.iter().any(|l| l.contains("master")) {
                    "master"
                } else {
                    "main"
                };
                (
                    f,
                    strings.plugin_downloading_progress(branch, dl_mb, total_mb, pct),
                )
            }
            Some((dl, _)) => {
                let dl_mb = dl as f32 / (1024.0 * 1024.0);
                (
                    0.35,
                    strings.plugin_downloading_progress("main", dl_mb, 0.0, 0),
                )
            }
            None => (0.65, strings.get(title_key).to_owned()),
        };
        ui.add(
            egui::ProgressBar::new(frac)
                .text(label)
                .fill(palette.accent_signal)
                .corner_radius(theme::RADIUS_WELL)
                .animate(true),
        );

        if !logs.is_empty() {
            ui.add_space(theme::spacing::XS);
            ui.label(
                egui::RichText::new(strings.get(StrKey::PluginLogsLabel))
                    .font(theme::caption_font())
                    .color(palette.text_muted),
            );
            pm_logs_box(ui, logs);
        }

        ui.add_space(theme::spacing::XS);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut btn = ui
                .add_enabled_ui(cancel_enabled, |ui| {
                    tactile_button(
                        ui,
                        strings.get(StrKey::PluginActionCancel),
                        ButtonTone::Secondary,
                    )
                })
                .inner;
            if !cancel_enabled {
                btn = btn.on_hover_text(strings.get(StrKey::PluginInstallCancelDisabledTooltip));
            }
            if btn.clicked() {
                out.command(UiCommand::CancelPluginInstall { job_id });
            }
        });
    });
}

fn pm_logs_box(ui: &mut egui::Ui, logs: &[String]) {
    let palette = theme::palette_for(ui.ctx());
    sunken_well(ui, theme::spacing::SM, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("greencam.plugin_manager_logs")
            .max_height(130.0)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for line in logs {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(line)
                                .font(theme::mono_font())
                                .color(palette.text_secondary),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
            });
    });
}

#[allow(clippy::too_many_arguments)]
fn pm_select_plugins_card(
    ui: &mut egui::Ui,
    strings: &StringTable,
    job_id: u64,
    repo: &str,
    resolved_ref: &str,
    candidates: &[RepoPluginCandidateView],
    icon_size: f32,
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    let valid_ids: Vec<String> = candidates
        .iter()
        .filter(|c| c.result.is_ok())
        .map(|c| c.id.clone())
        .collect();
    let valid_count = valid_ids.len();
    let selected_count = valid_ids
        .iter()
        .filter(|id| state.selected_repo_ids.contains(*id))
        .count();

    let palette = theme::palette_for(ui.ctx());
    left_accent_card(ui, palette.state_info, |ui| {
        ui.strong(
            egui::RichText::new(strings.get(StrKey::PluginSelectTitle)).color(palette.text_primary),
        );
        ui.label(
            egui::RichText::new(strings.plugin_found_in_repo(
                candidates.len(),
                repo,
                short_branch_name(resolved_ref),
            ))
            .color(palette.text_secondary),
        );
        ui.add_space(theme::spacing::XS);
        ui.horizontal_wrapped(|ui| {
            if tactile_button(
                ui,
                strings.get(StrKey::PluginActionSelectAll),
                ButtonTone::Secondary,
            )
            .clicked()
            {
                for id in &valid_ids {
                    state.selected_repo_ids.insert(id.clone());
                }
            }
            if tactile_button(
                ui,
                strings.get(StrKey::PluginActionSelectNone),
                ButtonTone::Secondary,
            )
            .clicked()
            {
                state.selected_repo_ids.clear();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(
                        strings.plugin_selected_of_valid(selected_count, valid_count),
                    )
                    .font(theme::caption_font())
                    .color(palette.text_muted),
                );
            });
        });
        ui.add_space(theme::spacing::XS);

        for candidate in candidates {
            ui.push_id(&candidate.id, |ui| {
                sunken_well(ui, 10.0, |ui| {
                    ui.set_width(ui.available_width());
                    match &candidate.result {
                        Ok(listing) => {
                            let mut checked = state.selected_repo_ids.contains(&candidate.id);
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut checked, "").changed() {
                                    if checked {
                                        state.selected_repo_ids.insert(candidate.id.clone());
                                    } else {
                                        state.selected_repo_ids.remove(&candidate.id);
                                    }
                                }
                                paint_rounded_plugin_chip(
                                    ui,
                                    icon_size.min(36.0),
                                    &listing.name,
                                    None,
                                );
                                ui.vertical(|ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.strong(
                                            egui::RichText::new(&listing.name)
                                                .color(palette.text_primary),
                                        );
                                        let meta = match &listing.released_at {
                                            Some(date) => format!("v{} · {date}", listing.version),
                                            None => format!("v{}", listing.version),
                                        };
                                        ui.label(
                                            egui::RichText::new(meta)
                                                .font(theme::mono_font())
                                                .color(palette.text_secondary),
                                        );
                                    });
                                    if listing.requires.iter().any(|r| r == "matting") {
                                        icon_badge_pill(
                                            ui,
                                            None,
                                            strings.get(StrKey::PluginAiMattingBadge),
                                            palette.state_info,
                                            None,
                                        );
                                    }
                                    let desc = if listing.description.is_empty() {
                                        strings.get(StrKey::PluginNoDescription).to_owned()
                                    } else {
                                        truncate_description(&listing.description, 120)
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(desc).color(palette.text_secondary),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                    );
                                    if let Some(prev) = &candidate.previous_version {
                                        icon_badge_pill(
                                            ui,
                                            Some(theme::Icon::Dot),
                                            &strings.plugin_already_installed_update_version(prev),
                                            palette.state_info,
                                            None,
                                        );
                                    }
                                });
                            });
                        }
                        Err(reason) => {
                            let mut unchecked = false;
                            ui.horizontal(|ui| {
                                ui.add_enabled(false, egui::Checkbox::new(&mut unchecked, ""));
                                paint_rounded_plugin_chip(
                                    ui,
                                    icon_size.min(36.0),
                                    &candidate.id,
                                    None,
                                );
                                ui.vertical(|ui| {
                                    let title = format!(
                                        "{} {}",
                                        candidate.id,
                                        strings.get(StrKey::PluginDisabledRowSuffix)
                                    );
                                    ui.label(egui::RichText::new(title).color(palette.text_muted));
                                    ui.horizontal_wrapped(|ui| {
                                        let error_fg = ui.visuals().error_fg_color;
                                        let (rect, _) = ui.allocate_exact_size(
                                            egui::vec2(12.0, 12.0),
                                            egui::Sense::hover(),
                                        );
                                        theme::paint_icon(
                                            &ui.painter_at(rect),
                                            rect,
                                            theme::Icon::Cross,
                                            error_fg,
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(reason).color(error_fg),
                                            )
                                            .wrap_mode(egui::TextWrapMode::Wrap),
                                        );
                                    });
                                });
                            });
                        }
                    }
                });
                ui.add_space(theme::spacing::XS);
            });
        }

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled_ui(selected_count > 0, |ui| {
                    tactile_capsule_button(
                        ui,
                        &strings.plugin_install_selected_count(selected_count),
                        ButtonTone::Primary,
                    )
                })
                .inner
                .clicked()
            {
                let selected_ids: Vec<String> = candidates
                    .iter()
                    .filter(|c| c.result.is_ok() && state.selected_repo_ids.contains(&c.id))
                    .map(|c| c.id.clone())
                    .collect();
                out.command(UiCommand::ConfirmRepoPluginSelection {
                    job_id,
                    selected_ids,
                });
                state.selected_repo_job_id = None;
                state.selected_repo_ids.clear();
            }
            if tactile_button(
                ui,
                strings.get(StrKey::PluginActionCancel),
                ButtonTone::Secondary,
            )
            .clicked()
            {
                out.command(UiCommand::DiscardRepoPluginSelection { job_id });
                state.selected_repo_job_id = None;
                state.selected_repo_ids.clear();
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn pm_installed_summary_card(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    strings: &StringTable,
    items: &[InstalledPluginSummaryView],
    icon_size: f32,
    compact: bool,
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    let palette = theme::palette_for(ui.ctx());
    left_accent_card(ui, palette.accent_signal, |ui| {
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
            theme::paint_icon(
                &ui.painter_at(rect),
                rect,
                theme::Icon::Check,
                palette.accent_signal_text,
            );
            ui.strong(
                egui::RichText::new(strings.get(StrKey::PluginInstalledReadyTitle))
                    .color(palette.accent_signal_text),
            );
        });
        ui.add_space(theme::spacing::XS);

        if items.len() == 1 {
            let item = &items[0];
            let tex = state.resolve_icon_texture(ctx, &item.listing);
            ui.horizontal(|ui| {
                paint_rounded_plugin_chip(ui, icon_size, &item.listing.name, tex.as_ref());
                ui.vertical(|ui| {
                    let meta = match &item.listing.released_at {
                        Some(d) => format!("v{} · {d}", item.listing.version),
                        None => format!("v{}", item.listing.version),
                    };
                    if compact {
                        ui.strong(
                            egui::RichText::new(&item.listing.name).color(palette.text_primary),
                        );
                        ui.label(
                            egui::RichText::new(meta)
                                .font(theme::mono_font())
                                .color(palette.text_secondary),
                        );
                    } else {
                        ui.horizontal(|ui| {
                            ui.strong(
                                egui::RichText::new(&item.listing.name).color(palette.text_primary),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(meta)
                                            .font(theme::mono_font())
                                            .color(palette.text_secondary),
                                    );
                                },
                            );
                        });
                    }
                    if let Some(prev) = &item.previous_version {
                        ui.label(
                            egui::RichText::new(
                                strings.plugin_updated_from_to(prev, &item.listing.version),
                            )
                            .color(palette.accent_signal_text),
                        );
                    }
                    let publisher = if item.listing.publisher.is_empty() {
                        strings.get(StrKey::PluginUnknownDeveloper)
                    } else {
                        item.listing.publisher.as_str()
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(publisher)
                                .font(theme::caption_font())
                                .color(palette.text_secondary),
                        );
                        icon_badge_pill(
                            ui,
                            None,
                            strings.get(StrKey::PluginSourceGitHub),
                            palette.state_info,
                            None,
                        );
                        icon_badge_pill(
                            ui,
                            Some(theme::Icon::TriangleUp),
                            strings.get(StrKey::BadgeUnverified),
                            ui.visuals().warn_fg_color,
                            Some(strings.get(StrKey::BadgeUnverifiedTooltip)),
                        );
                    });
                    if !item.listing.description.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(truncate_description(
                                    &item.listing.description,
                                    if compact { 88 } else { 140 },
                                ))
                                .color(palette.text_secondary),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                });
            });
            ui.add_space(theme::spacing::SM);
            ui.horizontal_wrapped(|ui| {
                if tactile_capsule_button(
                    ui,
                    strings.get(StrKey::PluginActionAddLayer),
                    ButtonTone::Primary,
                )
                .clicked()
                {
                    out.intent(crate::frontend::egui::panels::PanelIntent::AddPluginLayer(
                        item.listing.id.clone(),
                    ));
                }
                if tactile_button(
                    ui,
                    strings.get(StrKey::PluginActionViewInInstalled),
                    ButtonTone::Secondary,
                )
                .clicked()
                {
                    state.switch_tab(PluginManagerTab::Installed);
                }
                if tactile_button(
                    ui,
                    strings.get(StrKey::PluginActionInstallAnother),
                    ButtonTone::Secondary,
                )
                .clicked()
                {
                    state.url_input.clear();
                    state.clear_risk_ack();
                    state.invalid_url = None;
                    state.cancelled_notice = false;
                    state.dismissed_phase_revision = Some(state.last_seen_revision);
                }
            });
        } else {
            let repo = match &items[0].listing.source {
                PluginSource::GitHost { repo, .. } => repo.as_str(),
                _ => strings.get(StrKey::PluginSourceGitHub),
            };
            ui.label(
                egui::RichText::new(strings.plugin_installed_batch_title(items.len(), repo))
                    .color(palette.text_primary),
            );
            ui.add_space(theme::spacing::XS);
            for item in items {
                let tex = state.resolve_icon_texture(ctx, &item.listing);
                ui.horizontal_wrapped(|ui| {
                    paint_rounded_plugin_chip(ui, 32.0, &item.listing.name, tex.as_ref());
                    ui.strong(egui::RichText::new(&item.listing.name).color(palette.text_primary));
                    ui.label(
                        egui::RichText::new(format!("v{}", item.listing.version))
                            .font(theme::mono_font())
                            .color(palette.text_secondary),
                    );
                    if let Some(prev) = &item.previous_version {
                        ui.label(
                            egui::RichText::new(
                                strings.plugin_updated_from_to(prev, &item.listing.version),
                            )
                            .font(theme::caption_font())
                            .color(palette.accent_signal_text),
                        );
                    }
                    if tactile_capsule_button(
                        ui,
                        strings.get(StrKey::PluginActionAddLayer),
                        ButtonTone::Primary,
                    )
                    .clicked()
                    {
                        out.intent(crate::frontend::egui::panels::PanelIntent::AddPluginLayer(
                            item.listing.id.clone(),
                        ));
                    }
                });
            }
            ui.add_space(theme::spacing::SM);
            ui.horizontal_wrapped(|ui| {
                if tactile_button(
                    ui,
                    strings.get(StrKey::PluginActionViewInInstalled),
                    ButtonTone::Secondary,
                )
                .clicked()
                {
                    state.switch_tab(PluginManagerTab::Installed);
                }
                if tactile_button(
                    ui,
                    strings.get(StrKey::PluginActionInstallAnother),
                    ButtonTone::Secondary,
                )
                .clicked()
                {
                    state.url_input.clear();
                    state.clear_risk_ack();
                    state.invalid_url = None;
                    state.cancelled_notice = false;
                    state.dismissed_phase_revision = Some(state.last_seen_revision);
                }
            });
        }
    });
}

fn pm_failed_card(
    ui: &mut egui::Ui,
    strings: &StringTable,
    error: &str,
    logs: &[String],
    revision: u64,
    state: &mut PluginManagerModalState,
) {
    let palette = theme::palette_for(ui.ctx());
    left_accent_card(ui, palette.state_error, |ui| {
        let error_fg = ui.visuals().error_fg_color;
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
            theme::paint_icon(&ui.painter_at(rect), rect, theme::Icon::Cross, error_fg);
            ui.strong(egui::RichText::new(strings.get(StrKey::PluginErrorTitle)).color(error_fg));
        });
        if error.to_ascii_lowercase().contains("bundled") {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(strings.get(StrKey::PluginErrorBundledCollision))
                        .color(palette.text_primary),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
        }
        ui.add(
            egui::Label::new(egui::RichText::new(error).color(error_fg))
                .wrap_mode(egui::TextWrapMode::Wrap),
        );
        if !logs.is_empty() {
            ui.add_space(theme::spacing::XS);
            ui.collapsing(strings.get(StrKey::PluginLogsLabel), |ui| {
                pm_logs_box(ui, logs);
            });
        }
        ui.add_space(theme::spacing::XS);
        ui.horizontal_wrapped(|ui| {
            if tactile_button(
                ui,
                strings.get(StrKey::PluginActionTryAgain),
                ButtonTone::Primary,
            )
            .clicked()
            {
                state.dismissed_phase_revision = Some(revision);
                state.focus_request = Some(PluginModalFocus::ActiveTabPrimary);
            }
            if tactile_button(
                ui,
                strings.get(StrKey::PluginActionDismiss),
                ButtonTone::Secondary,
            )
            .clicked()
            {
                state.dismissed_phase_revision = Some(revision);
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn pm_installed_tab(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    vm: &UiViewModel,
    strings: &StringTable,
    ctrl: &AppController,
    listings: &[PluginListing],
    icon_size: f32,
    compact: bool,
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    let palette = theme::palette_for(ui.ctx());
    let remote_count = listings
        .iter()
        .filter(|l| matches!(l.source, PluginSource::GitHost { .. }))
        .count();
    let community_count = listings
        .iter()
        .filter(|l| {
            l.verification != VerificationBadge::Bundled
                && !vm.plugin_manager.bundled_ids.iter().any(|b| b == &l.id)
        })
        .count();

    // Filter + Check Updates row.
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new(strings.get(StrKey::PluginFilterLabel))
                .font(theme::medium_font())
                .color(palette.text_secondary),
        );
        let filter_w = (ui.available_width() - 210.0).clamp(120.0, 290.0);
        sunken_well(ui, 6.0, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.search_query)
                    .id(pm_search_field_id())
                    .frame(egui::Frame::NONE)
                    .desired_width(filter_w)
                    .hint_text(strings.get(StrKey::PluginSearchPlaceholder)),
            );
        });
        if let Some((done, total)) = vm.plugin_manager.update_check_in_flight {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            theme::paint_icon(
                &ui.painter_at(rect),
                rect,
                theme::Icon::Spinner,
                palette.state_info,
            );
            ui.label(
                egui::RichText::new(strings.plugin_checking_progress(done, total))
                    .color(palette.state_info),
            );
            if tactile_button(
                ui,
                strings.get(StrKey::PluginActionCancel),
                ButtonTone::Secondary,
            )
            .clicked()
            {
                out.command(UiCommand::CancelPluginUpdateCheck);
            }
        } else if ui
            .add_enabled_ui(remote_count > 0, |ui| {
                tactile_button(
                    ui,
                    strings.get(StrKey::PluginActionCheckUpdates),
                    ButtonTone::Secondary,
                )
            })
            .inner
            .clicked()
        {
            out.command(UiCommand::CheckPluginUpdates);
        }
    });

    if vm.plugin_manager.update_rate_limited {
        ui.add_space(theme::spacing::XS);
        left_accent_card(ui, palette.state_warn, |ui| {
            let warn_fg = ui.visuals().warn_fg_color;
            ui.horizontal_wrapped(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                theme::paint_icon(&ui.painter_at(rect), rect, theme::Icon::TriangleUp, warn_fg);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(strings.get(StrKey::PluginUpdateRateLimited))
                            .color(warn_fg),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            });
        });
    }

    ui.add_space(theme::spacing::SM);

    let q = state.search_query.trim().to_ascii_lowercase();
    let filtered: Vec<&PluginListing> = listings
        .iter()
        .filter(|l| {
            q.is_empty()
                || l.name.to_ascii_lowercase().contains(&q)
                || l.publisher.to_ascii_lowercase().contains(&q)
                || l.id.to_ascii_lowercase().contains(&q)
        })
        .collect();

    if filtered.is_empty() && !q.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(strings.plugin_no_search_matches(state.search_query.trim()))
                    .color(palette.text_secondary),
            );
            if tactile_button(
                ui,
                strings.get(StrKey::PluginActionClearFilter),
                ButtonTone::Secondary,
            )
            .clicked()
            {
                state.search_query.clear();
            }
        });
        return;
    }

    for listing in filtered {
        let is_bundled = listing.verification == VerificationBadge::Bundled
            || vm
                .plugin_manager
                .bundled_ids
                .iter()
                .any(|b| b == &listing.id);
        let update_state = vm.plugin_manager.update_states.get(&listing.id);
        let traps = ctrl.gpu_trap_count(&listing.id);
        let active_layers = vm
            .layers
            .iter()
            .filter(|l| l.plugin_id == listing.id)
            .count();
        plugin_list_item(
            ui,
            ctx,
            strings,
            listing,
            is_bundled,
            update_state,
            traps,
            active_layers,
            icon_size,
            compact,
            state,
            out,
        );
        ui.add_space(theme::spacing::SM);
    }

    if community_count == 0 {
        ui.add_space(theme::spacing::XS);
        ui.add(
            egui::Label::new(
                egui::RichText::new(strings.get(StrKey::PluginNoCommunityPluginsCaption))
                    .font(theme::caption_font())
                    .color(palette.text_muted),
            )
            .wrap_mode(egui::TextWrapMode::Wrap),
        );
    }
}

/// Shared detailed plugin list card rendered across `Installed` (and future
/// `Marketplace` listings) (`ui-ux.md` §3.3).
#[allow(clippy::too_many_arguments)]
pub fn plugin_list_item(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    strings: &StringTable,
    listing: &PluginListing,
    is_bundled: bool,
    update_state: Option<&PluginUpdateView>,
    traps: u32,
    active_layers: usize,
    icon_size: f32,
    compact: bool,
    state: &mut PluginManagerModalState,
    out: &mut PanelOut,
) {
    let palette = theme::palette_for(ctx);
    let tex = state.resolve_icon_texture(ctx, listing);
    let expanded = state.expanded_details.contains(&listing.id);
    let confirm_open = state.pending_uninstall_id.as_deref() == Some(listing.id.as_str());

    ui.push_id(&listing.id, |ui| {
        elevated_card(ui, theme::ROW_PADDING, false, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                paint_rounded_plugin_chip(ui, icon_size, &listing.name, tex.as_ref());
                ui.vertical(|ui| {
                    let meta = match &listing.released_at {
                        Some(date) => format!("v{} · {date}", listing.version),
                        None => format!("v{}", listing.version),
                    };
                    if compact {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&listing.name)
                                    .font(theme::semibold_font())
                                    .color(palette.text_primary),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&listing.name);
                        ui.label(
                            egui::RichText::new(meta)
                                .font(theme::mono_font())
                                .color(palette.text_secondary),
                        );
                    } else {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&listing.name)
                                        .font(theme::semibold_font())
                                        .color(palette.text_primary),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&listing.name);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(meta)
                                            .font(theme::mono_font())
                                            .color(palette.text_secondary),
                                    );
                                },
                            );
                        });
                    }

                    // Publisher + trust/source/tier/capability/state badges.
                    let publisher = if !listing.publisher.is_empty() {
                        listing.publisher.as_str()
                    } else if let PluginSource::GitHost { repo, .. } = &listing.source {
                        repo.split('/')
                            .next()
                            .unwrap_or_else(|| strings.get(StrKey::PluginUnknownDeveloper))
                    } else if is_bundled {
                        "GreenCam"
                    } else {
                        strings.get(StrKey::PluginUnknownDeveloper)
                    };
                    let tier_key = match listing.tier {
                        PluginTier::Tier1Declarative => StrKey::PluginTier1Wgsl,
                        PluginTier::Tier2Wasm => StrKey::PluginTier2Wasm,
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(publisher)
                                .font(theme::caption_font())
                                .color(palette.text_secondary),
                        );
                        icon_badge_pill(
                            ui,
                            None,
                            strings.get(tier_key),
                            palette.text_secondary,
                            None,
                        );
                        match listing.verification {
                            VerificationBadge::Bundled => {
                                icon_badge_pill(
                                    ui,
                                    None,
                                    strings.get(StrKey::BadgeBundled),
                                    palette.state_info,
                                    None,
                                );
                            }
                            VerificationBadge::VerifiedMarketplace => {
                                icon_badge_pill(
                                    ui,
                                    Some(theme::Icon::Check),
                                    strings.get(StrKey::BadgeVerified),
                                    palette.accent_signal_text,
                                    Some(strings.get(StrKey::BadgeVerifiedTooltip)),
                                );
                            }
                            VerificationBadge::UnverifiedCommunity => {
                                icon_badge_pill(
                                    ui,
                                    None,
                                    strings.get(StrKey::PluginSourceGitHub),
                                    palette.state_info,
                                    None,
                                );
                                icon_badge_pill(
                                    ui,
                                    Some(theme::Icon::TriangleUp),
                                    strings.get(StrKey::BadgeUnverified),
                                    ui.visuals().warn_fg_color,
                                    Some(strings.get(StrKey::BadgeUnverifiedTooltip)),
                                );
                            }
                        }
                        if listing.requires.iter().any(|r| r == "matting") {
                            icon_badge_pill(
                                ui,
                                None,
                                strings.get(StrKey::PluginAiMattingBadge),
                                palette.state_info,
                                None,
                            );
                        }
                        if traps > 0 {
                            icon_badge_pill(
                                ui,
                                Some(theme::Icon::TriangleUp),
                                strings.get(StrKey::PluginBadgeTrapped),
                                ui.visuals().warn_fg_color,
                                None,
                            );
                        }
                    });

                    // 2-line description clamp.
                    let desc = if listing.description.is_empty() {
                        strings.get(StrKey::PluginNoDescription).to_owned()
                    } else {
                        truncate_description(&listing.description, if compact { 88 } else { 140 })
                    };
                    ui.add(
                        egui::Label::new(egui::RichText::new(desc).color(palette.text_secondary))
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );

                    // Per-row update status (GitHub-installed plugins).
                    if let Some(status) = update_state {
                        match status {
                            PluginUpdateView::Checking => icon_badge_pill(
                                ui,
                                Some(theme::Icon::Spinner),
                                strings.get(StrKey::PluginUpdateChecking),
                                palette.state_info,
                                None,
                            ),
                            PluginUpdateView::UpToDate => icon_badge_pill(
                                ui,
                                Some(theme::Icon::Check),
                                strings.get(StrKey::PluginUpdateUpToDate),
                                palette.text_secondary,
                                None,
                            ),
                            PluginUpdateView::UpdateAvailable { .. } => icon_badge_pill(
                                ui,
                                Some(theme::Icon::Dot),
                                strings.get(StrKey::PluginUpdateAvailable),
                                palette.accent_signal_text,
                                None,
                            ),
                            PluginUpdateView::Failed(reason) => icon_badge_pill(
                                ui,
                                Some(theme::Icon::TriangleUp),
                                strings.get(StrKey::PluginUpdateCheckFailed),
                                ui.visuals().warn_fg_color,
                                Some(reason.as_str()),
                            ),
                            PluginUpdateView::Idle => {}
                        }
                    }
                });
            });

            ui.add_space(theme::spacing::SM);
            // Action row: uniform 32 pt tactile buttons centered on one baseline
            // with 8 pt spacing, wrapping cleanly at narrow modal widths.
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), PLUGIN_ACTION_BTN_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing =
                        egui::vec2(theme::spacing::SM, theme::spacing::SM);
                    ui.spacing_mut().interact_size.y = PLUGIN_ACTION_BTN_HEIGHT;
                    let details_icon = if expanded {
                        theme::Icon::ChevronDown
                    } else {
                        theme::Icon::ChevronRight
                    };
                    if uniform_action_button(
                        ui,
                        strings.get(StrKey::DetailsDisclosure),
                        Some((details_icon, palette.text_secondary)),
                        ButtonTone::Secondary,
                        false,
                    )
                    .clicked()
                    {
                        if expanded {
                            state.expanded_details.remove(&listing.id);
                        } else {
                            state.expanded_details.insert(listing.id.clone());
                        }
                    }
                    if let Some(url) = &listing.homepage_url {
                        if uniform_action_button(
                            ui,
                            strings.get(StrKey::PluginActionOpenRepo),
                            Some((theme::Icon::OpenExternal, palette.state_info)),
                            ButtonTone::Secondary,
                            false,
                        )
                        .clicked()
                        {
                            out.command(UiCommand::OpenExternalUrl(url.clone()));
                        }
                    }
                    if uniform_action_button(
                        ui,
                        strings.get(StrKey::PluginActionAddLayer),
                        None,
                        ButtonTone::Primary,
                        true,
                    )
                    .clicked()
                    {
                        out.intent(crate::frontend::egui::panels::PanelIntent::AddPluginLayer(
                            listing.id.clone(),
                        ));
                    }
                    if matches!(update_state, Some(PluginUpdateView::UpdateAvailable { .. })) {
                        if let PluginSource::GitHost { repo, subpath, .. } = &listing.source {
                            if uniform_action_button(
                                ui,
                                strings.get(StrKey::PluginActionUpdate),
                                None,
                                ButtonTone::Primary,
                                true,
                            )
                            .clicked()
                            {
                                let repo_url = format!("https://github.com/{repo}");
                                state.switch_tab(PluginManagerTab::GitHub);
                                state.url_input = repo_url;
                                state.try_arm_risk_ack(subpath.clone());
                            }
                        }
                    }
                    if is_bundled {
                        ui.add_enabled_ui(false, |ui| {
                            uniform_action_button(
                                ui,
                                strings.get(StrKey::BadgeBundled),
                                None,
                                ButtonTone::Secondary,
                                false,
                            );
                        });
                    } else if uniform_action_button(
                        ui,
                        strings.get(StrKey::PluginActionUninstall),
                        None,
                        ButtonTone::Secondary,
                        false,
                    )
                    .clicked()
                    {
                        state.pending_uninstall_id = Some(listing.id.clone());
                        state.focus_request = Some(PluginModalFocus::UninstallCancel);
                    }
                },
            );

            if expanded {
                ui.add_space(theme::spacing::SM);
                sunken_well(ui, 10.0, |ui| {
                    ui.set_width(ui.available_width());
                    if !listing.description.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&listing.description)
                                    .font(theme::caption_font())
                                    .color(palette.text_secondary),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                    ui.label(
                        egui::RichText::new(listing.id.as_str())
                            .font(theme::mono_font())
                            .color(palette.text_muted),
                    );
                    let tier_key = match listing.tier {
                        PluginTier::Tier1Declarative => StrKey::PluginTier1Wgsl,
                        PluginTier::Tier2Wasm => StrKey::PluginTier2Wasm,
                    };
                    ui.label(
                        egui::RichText::new(strings.get(tier_key))
                            .font(theme::caption_font())
                            .color(palette.text_muted),
                    );
                    if let PluginSource::GitHost { resolved_ref, .. } = &listing.source {
                        let branch_line = format!(
                            "{}: {}",
                            strings.get(StrKey::PluginDetailsBranch),
                            resolved_ref
                        );
                        ui.label(
                            egui::RichText::new(branch_line)
                                .font(theme::mono_font())
                                .color(palette.text_muted),
                        );
                    }
                    if let Some(sha) = &listing.sha256_prefix {
                        let sha_line =
                            format!("{}: sha256:{sha}", strings.get(StrKey::PluginDetailsSha256));
                        ui.label(
                            egui::RichText::new(sha_line)
                                .font(theme::mono_font())
                                .color(palette.text_muted),
                        );
                    }
                });
            }

            if confirm_open {
                ui.add_space(theme::spacing::SM);
                left_accent_card(ui, palette.state_warn, |ui| {
                    let prompt = if active_layers > 0 {
                        strings.plugin_uninstall_confirm_with_layers(&listing.name, active_layers)
                    } else {
                        strings.plugin_uninstall_confirm_no_layers(&listing.name)
                    };
                    ui.horizontal_wrapped(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                        theme::paint_icon(
                            &ui.painter_at(rect),
                            rect,
                            theme::Icon::TriangleUp,
                            ui.visuals().warn_fg_color,
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(prompt).color(palette.text_primary),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    });
                    ui.add_space(theme::spacing::XS);
                    ui.horizontal_wrapped(|ui| {
                        if destructive_pill_button(
                            ui,
                            strings.get(StrKey::PluginActionConfirmUninstall),
                        )
                        .clicked()
                        {
                            out.command(UiCommand::UninstallPlugin {
                                plugin_id: listing.id.clone(),
                            });
                            state.pending_uninstall_id = None;
                            state.pending_announcement =
                                Some((strings.plugin_a11y_uninstalled(&listing.name), false));
                        }
                        let cancel_resp = tactile_button(
                            ui,
                            strings.get(StrKey::PluginActionCancel),
                            ButtonTone::Secondary,
                        );
                        if ui.ctx().memory(|m| m.focused()) == Some(pm_uninstall_cancel_id()) {
                            ui.ctx().memory_mut(|m| m.request_focus(cancel_resp.id));
                        }
                        if cancel_resp.clicked() {
                            state.pending_uninstall_id = None;
                        }
                    });
                });
            }
        });
    });
}

// ---------------------------------------------------------------------------
// GIPHY GIF Search modal
// ---------------------------------------------------------------------------

/// Active tab in the GIPHY GIF Search modal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GifModalTab {
    #[default]
    Gifs,
    Stickers,
    Downloaded,
}

const GIF_MODAL_WIDTH: f32 = 640.0;
const GIF_GRID_MAX_HEIGHT: f32 = 300.0;
const GIF_TILE_WIDTH: f32 = 114.0;
const GIF_TILE_HEIGHT: f32 = 98.0;
const GIF_TILE_GAP: f32 = 8.0;
const GIF_THUMB_CACHE_CAP: usize = 120;

/// UI state for the GIPHY GIF Search modal (pure presentation; HTTP and disk
/// I/O live on background threads in `window.rs` + `app/giphy.rs`).
#[derive(Default)]
pub struct GifSearchModalState {
    pub open: bool,
    pub target: Option<(u64, String)>,
    pub tab: GifModalTab,
    pub query: String,
    pub active_query: String,
    pub kind: GiphyKind,
    pub results: Vec<GiphyItem>,
    pub visible_count: usize,
    pub downloaded: Vec<DownloadedGif>,
    pub downloaded_visible_count: usize,
    pub downloaded_refresh_needed: bool,
    pub delete_mode: bool,
    pub selected_for_delete: HashSet<String>,
    pub loaded_pages: u8,
    pub has_more_remote: bool,
    pub searching: bool,
    pub loading_more: bool,
    pub downloading_id: Option<String>,
    pub error: Option<String>,
    pub search_generation: u64,
    pub focus_search: bool,
    thumbnails: HashMap<String, Option<egui::TextureHandle>>,
    thumbnails_in_flight: HashSet<String>,
}

impl std::fmt::Debug for GifSearchModalState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GifSearchModalState")
            .field("open", &self.open)
            .field("target", &self.target)
            .field("query", &self.query)
            .field("active_query", &self.active_query)
            .field("kind", &self.kind)
            .field("results_len", &self.results.len())
            .field("visible_count", &self.visible_count)
            .field("loaded_pages", &self.loaded_pages)
            .field("searching", &self.searching)
            .field("loading_more", &self.loading_more)
            .field("downloading_id", &self.downloading_id)
            .field("error", &self.error)
            .finish()
    }
}

impl GifSearchModalState {
    /// Opens the modal targeting `(instance_id, param_name)`.
    pub fn open_for(&mut self, instance_id: u64, param_name: String) {
        self.open = true;
        self.target = Some((instance_id, param_name));
        self.error = None;
        self.downloading_id = None;
        self.focus_search = self.tab != GifModalTab::Downloaded;
        self.downloaded_refresh_needed = true;
        self.delete_mode = false;
        self.selected_for_delete.clear();
        if self.visible_count == 0 {
            self.visible_count = GIF_PAGE_SIZE;
        }
        if self.downloaded_visible_count == 0 {
            self.downloaded_visible_count = GIF_PAGE_SIZE;
        }
    }

    /// Replaces the cached list of locally downloaded GIFs.
    pub fn apply_downloaded_list(&mut self, items: Vec<DownloadedGif>) {
        self.downloaded = items;
        self.downloaded_refresh_needed = false;
        if self.downloaded_visible_count == 0 {
            self.downloaded_visible_count = GIF_PAGE_SIZE;
        }
    }

    /// Closes the modal without discarding cached thumbnail textures.
    pub fn close(&mut self) {
        self.open = false;
        self.downloading_id = None;
        self.delete_mode = false;
        self.selected_for_delete.clear();
    }

    /// Starts a fresh page-0 search and returns the new generation token.
    pub fn begin_search(&mut self, query: String, kind: GiphyKind) -> u64 {
        self.search_generation = self.search_generation.saturating_add(1);
        self.active_query = query;
        self.kind = kind;
        self.results.clear();
        self.visible_count = GIF_PAGE_SIZE;
        self.loaded_pages = 0;
        self.has_more_remote = true;
        self.searching = true;
        self.loading_more = false;
        self.downloading_id = None;
        self.error = None;
        self.thumbnails_in_flight.clear();
        self.search_generation
    }

    /// Marks the next remote page fetch in flight for the current query.
    pub fn begin_load_more(&mut self) -> u64 {
        self.loading_more = true;
        self.error = None;
        self.search_generation
    }

    /// Marks `id` as currently downloading so duplicate clicks are ignored.
    pub fn begin_download(&mut self, id: &str) {
        self.downloading_id = Some(id.to_owned());
        self.error = None;
    }

    /// Applies one background search response (ignores stale generations).
    pub fn apply_search_result(
        &mut self,
        generation: u64,
        page: u8,
        result: Result<Vec<GiphyItem>, String>,
    ) {
        if generation != self.search_generation {
            return;
        }
        self.searching = false;
        self.loading_more = false;
        match result {
            Ok(items) => {
                let mut existing: HashSet<String> =
                    self.results.iter().map(|i| i.id.clone()).collect();
                let mut added_any = false;
                for item in items {
                    if existing.insert(item.id.clone()) {
                        self.results.push(item);
                        added_any = true;
                    }
                }
                self.loaded_pages = self.loaded_pages.max(page.saturating_add(1));
                self.has_more_remote = added_any && self.loaded_pages < MAX_REMOTE_PAGES;
                self.error = None;
            }
            Err(err) => {
                self.error = Some(err);
            }
        }
    }

    /// Uploads a decoded preview thumbnail texture into egui's atlas.
    pub fn apply_thumbnail(
        &mut self,
        ctx: &egui::Context,
        id: String,
        decoded: Option<DecodedThumbnail>,
    ) {
        self.thumbnails_in_flight.remove(&id);
        let handle = decoded.and_then(|thumb| {
            if thumb.width == 0 || thumb.height == 0 {
                return None;
            }
            let image = egui::ColorImage::from_rgba_premultiplied(
                [thumb.width as usize, thumb.height as usize],
                &thumb.rgba_premultiplied,
            );
            Some(ctx.load_texture(
                format!("greencam.giphy_thumb.{id}"),
                image,
                egui::TextureOptions::LINEAR,
            ))
        });
        if self.thumbnails.len() >= GIF_THUMB_CACHE_CAP && !self.thumbnails.contains_key(&id) {
            let active_ids: HashSet<&str> = self.results.iter().map(|i| i.id.as_str()).collect();
            self.thumbnails
                .retain(|cached_id, _| active_ids.contains(cached_id.as_str()));
            if self.thumbnails.len() >= GIF_THUMB_CACHE_CAP {
                self.thumbnails.clear();
            }
        }
        self.thumbnails.insert(id, handle);
    }

    /// Handles completion of downloading the clicked GIF.
    pub fn apply_download_result(&mut self, result: Result<(), String>) {
        self.downloading_id = None;
        match result {
            Ok(()) => self.close(),
            Err(err) => self.error = Some(err),
        }
    }
}

/// Stable modal id for the GIPHY GIF Search window.
#[must_use]
pub fn gif_search_modal_id() -> egui::Id {
    egui::Id::new("greencam.gif_search_modal")
}

fn gif_search_input_id() -> egui::Id {
    gif_search_modal_id().with("search_input")
}

/// Renders the GIPHY GIF Search modal: search input, GIFs/Stickers toggle,
/// 5-column thumbnail grid showing 15 items initially with scroll-to-load-more,
/// click-to-download selection, and GIPHY attribution.
pub fn gif_search_modal(
    ui: &mut egui::Ui,
    strings: &StringTable,
    state: &mut GifSearchModalState,
    out: &mut PanelOut,
) {
    if !state.open {
        return;
    }
    theme::install_fonts(ui.ctx());

    let palette = theme::palette_for(ui.ctx());
    let modal = egui::Modal::new(gif_search_modal_id())
        .frame(sheet_frame(ui.ctx(), None))
        .backdrop_color(BACKDROP)
        .show(ui.ctx(), |ui| {
            ui.set_min_width(GIF_MODAL_WIDTH);
            ui.set_max_width(GIF_MODAL_WIDTH);
            ui.spacing_mut().item_spacing.y = theme::spacing::SM;

            // Header row: title + sunken GIFs / Stickers / Downloaded tabs.
            let mut submit_search = false;
            if state.downloaded_refresh_needed {
                state.downloaded_refresh_needed = false;
                out.intent(PanelIntent::RefreshDownloadedGifs);
            }
            ui.horizontal(|ui| {
                let mut heading_font = theme::title_font();
                heading_font.size = 16.0;
                ui.heading(
                    egui::RichText::new(strings.get(StrKey::GifModalTitle))
                        .font(heading_font)
                        .color(palette.text_primary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let tab_items = [
                        (GifModalTab::Gifs, strings.get(StrKey::GifModalTabGifs)),
                        (
                            GifModalTab::Stickers,
                            strings.get(StrKey::GifModalTabStickers),
                        ),
                        (
                            GifModalTab::Downloaded,
                            strings.get(StrKey::GifModalTabDownloaded),
                        ),
                    ];
                    let mut current_tab = state.tab;
                    if segmented_tabs(ui, &mut current_tab, &tab_items) {
                        state.tab = current_tab;
                        match current_tab {
                            GifModalTab::Gifs => {
                                state.kind = GiphyKind::Gifs;
                                state.delete_mode = false;
                                state.selected_for_delete.clear();
                                if !state.query.trim().is_empty() {
                                    submit_search = true;
                                }
                            }
                            GifModalTab::Stickers => {
                                state.kind = GiphyKind::Stickers;
                                state.delete_mode = false;
                                state.selected_for_delete.clear();
                                if !state.query.trim().is_empty() {
                                    submit_search = true;
                                }
                            }
                            GifModalTab::Downloaded => {
                                state.error = None;
                                state.downloaded_visible_count = GIF_PAGE_SIZE;
                                out.intent(PanelIntent::RefreshDownloadedGifs);
                            }
                        }
                    }
                });
            });

            // Search input + Fresh Pine capsule Search button (remote GIPHY tabs only).
            if state.tab != GifModalTab::Downloaded {
                ui.horizontal(|ui| {
                    let edit = sunken_well(ui, 6.0, |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut state.query)
                                .id(gif_search_input_id())
                                .frame(egui::Frame::NONE)
                                .hint_text(strings.get(StrKey::GifModalSearchHint))
                                .desired_width(GIF_MODAL_WIDTH - 132.0),
                        )
                    })
                    .inner;
                    if state.focus_search {
                        state.focus_search = false;
                        ui.ctx().memory_mut(|m| m.request_focus(edit.id));
                    }
                    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_search = true;
                    }
                    let can_submit = !state.query.trim().is_empty() && !state.searching;
                    if ui
                        .add_enabled_ui(can_submit, |ui| {
                            tactile_capsule_button(
                                ui,
                                strings.get(StrKey::GifModalSearchButton),
                                ButtonTone::Primary,
                            )
                        })
                        .inner
                        .clicked()
                    {
                        submit_search = true;
                    }
                });

                if submit_search {
                    let trimmed = state.query.trim().to_owned();
                    if !trimmed.is_empty() {
                        out.intent(PanelIntent::SubmitGifSearch {
                            query: trimmed,
                            kind: state.kind,
                            page: 0,
                        });
                    }
                }
            }

            if let Some(err) = state.error.as_deref() {
                ui.add(
                    egui::Label::new(egui::RichText::new(err).color(ui.visuals().warn_fg_color))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
            }

            if state.downloading_id.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.colored_label(palette.state_info, strings.get(StrKey::GifModalDownloading));
                });
            }

            if state.tab == GifModalTab::Downloaded {
                if !state.downloaded.is_empty() {
                    elevated_card(ui, 10.0, false, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if state.delete_mode {
                                ui.label(
                                    egui::RichText::new(strings.get(StrKey::GifModalDeleteHint))
                                        .color(palette.text_secondary),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if tactile_button(
                                            ui,
                                            strings.get(StrKey::GifModalDeleteCancel),
                                            ButtonTone::Secondary,
                                        )
                                        .clicked()
                                        {
                                            state.delete_mode = false;
                                            state.selected_for_delete.clear();
                                        }
                                        let can_confirm = !state.selected_for_delete.is_empty();
                                        if ui
                                            .add_enabled_ui(can_confirm, |ui| {
                                                destructive_pill_button(
                                                    ui,
                                                    strings.get(StrKey::GifModalDeleteOk),
                                                )
                                            })
                                            .inner
                                            .clicked()
                                        {
                                            let ids: Vec<String> =
                                                state.selected_for_delete.drain().collect();
                                            for id in &ids {
                                                state.thumbnails.remove(id);
                                            }
                                            state.delete_mode = false;
                                            out.intent(PanelIntent::DeleteDownloadedGifs(ids));
                                        }
                                    },
                                );
                            } else {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if tactile_button(
                                            ui,
                                            strings.get(StrKey::GifModalDelete),
                                            ButtonTone::Secondary,
                                        )
                                        .clicked()
                                        {
                                            state.delete_mode = true;
                                            state.selected_for_delete.clear();
                                        }
                                    },
                                );
                            }
                        });
                    });
                } else if state.delete_mode {
                    state.delete_mode = false;
                    state.selected_for_delete.clear();
                }

                let mut want_load_more = false;
                let mut clicked_local: Option<std::path::PathBuf> = None;
                let mut toggled_delete_id: Option<String> = None;
                let mut to_load_local: Vec<(String, std::path::PathBuf)> = Vec::new();
                let shown = state.downloaded_visible_count.min(state.downloaded.len());
                let has_more_local = shown < state.downloaded.len();

                let scroll_output = egui::ScrollArea::vertical()
                    .id_salt("greencam.gif_downloaded_grid")
                    .max_height(GIF_GRID_MAX_HEIGHT)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if state.downloaded.is_empty() {
                            ui.label(
                                egui::RichText::new(strings.get(StrKey::GifModalNoDownloaded))
                                    .color(palette.text_muted),
                            );
                        } else {
                            let mut in_flight_budget = MAX_CONCURRENT_THUMBNAILS
                                .saturating_sub(state.thumbnails_in_flight.len());
                            ui.spacing_mut().item_spacing = egui::vec2(GIF_TILE_GAP, GIF_TILE_GAP);
                            for row in state.downloaded[..shown].chunks(GIF_GRID_COLUMNS) {
                                ui.horizontal(|ui| {
                                    for item in row {
                                        let tex =
                                            state.thumbnails.get(&item.id).and_then(Option::as_ref);
                                        let known = state.thumbnails.contains_key(&item.id);
                                        let loading_thumb =
                                            state.thumbnails_in_flight.contains(&item.id);
                                        if !known && !loading_thumb && in_flight_budget > 0 {
                                            in_flight_budget -= 1;
                                            to_load_local
                                                .push((item.id.clone(), item.path.clone()));
                                        }
                                        let delete_check = state
                                            .delete_mode
                                            .then(|| state.selected_for_delete.contains(&item.id));
                                        let resp = paint_gif_tile(
                                            ui,
                                            &item.id,
                                            1.0,
                                            tex,
                                            loading_thumb || !known,
                                            false,
                                            delete_check,
                                        );
                                        if resp.clicked() {
                                            if state.delete_mode {
                                                toggled_delete_id = Some(item.id.clone());
                                            } else {
                                                clicked_local = Some(item.path.clone());
                                            }
                                        }
                                    }
                                });
                            }
                            ui.add_space(theme::spacing::XS);
                            if has_more_local
                                && tactile_button(
                                    ui,
                                    strings.get(StrKey::GifModalLoadMore),
                                    ButtonTone::Secondary,
                                )
                                .clicked()
                            {
                                want_load_more = true;
                            }
                        }
                    });

                if let Some(id) = toggled_delete_id {
                    if !state.selected_for_delete.remove(&id) {
                        state.selected_for_delete.insert(id);
                    }
                }

                for (id, path) in to_load_local {
                    state.thumbnails_in_flight.insert(id.clone());
                    out.intent(PanelIntent::RequestLocalGifThumbnail { id, path });
                }

                if !state.downloaded.is_empty() {
                    let max_scroll =
                        (scroll_output.content_size.y - scroll_output.inner_rect.height()).max(0.0);
                    let near_bottom = scroll_output.state.offset.y > 0.0
                        && max_scroll > 0.0
                        && scroll_output.state.offset.y >= (max_scroll - 48.0).max(0.0);
                    if (want_load_more || near_bottom) && has_more_local {
                        state.downloaded_visible_count =
                            state.downloaded_visible_count.saturating_add(GIF_PAGE_SIZE);
                    }
                }

                if let Some(path) = clicked_local {
                    if let Some((instance_id, param_name)) = state.target.clone() {
                        out.intent(PanelIntent::SelectDownloadedGif {
                            instance_id,
                            param_name,
                            path,
                        });
                    }
                }
            } else {
                // Scrollable 5-column remote GIPHY results grid.
                let mut want_load_more = false;
                let mut clicked_item: Option<GiphyItem> = None;
                let mut to_fetch: Vec<(String, String, String)> = Vec::new();
                let shown = state.visible_count.min(state.results.len());
                let has_more_buffered = shown < state.results.len();
                let can_fetch_next_remote =
                    state.has_more_remote && !state.loading_more && state.error.is_none();

                let scroll_output = egui::ScrollArea::vertical()
                    .id_salt("greencam.gif_search_grid")
                    .max_height(GIF_GRID_MAX_HEIGHT)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if state.searching {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(strings.get(StrKey::GifModalSearching));
                            });
                        } else if state.results.is_empty() {
                            let empty_key = if state.active_query.is_empty() {
                                StrKey::GifModalPromptEmpty
                            } else {
                                StrKey::GifModalNoResults
                            };
                            ui.label(
                                egui::RichText::new(strings.get(empty_key))
                                    .color(palette.text_muted),
                            );
                        } else {
                            let mut in_flight_budget = MAX_CONCURRENT_THUMBNAILS
                                .saturating_sub(state.thumbnails_in_flight.len());
                            ui.spacing_mut().item_spacing = egui::vec2(GIF_TILE_GAP, GIF_TILE_GAP);
                            for row in state.results[..shown].chunks(GIF_GRID_COLUMNS) {
                                ui.horizontal(|ui| {
                                    for item in row {
                                        let tex =
                                            state.thumbnails.get(&item.id).and_then(Option::as_ref);
                                        let known = state.thumbnails.contains_key(&item.id);
                                        let loading_thumb =
                                            state.thumbnails_in_flight.contains(&item.id);
                                        if !known && !loading_thumb && in_flight_budget > 0 {
                                            in_flight_budget -= 1;
                                            to_fetch.push((
                                                item.id.clone(),
                                                item.preview_url.clone(),
                                                item.fallback_preview_url.clone(),
                                            ));
                                        }
                                        let is_downloading = state.downloading_id.as_deref()
                                            == Some(item.id.as_str());
                                        let resp = paint_gif_tile(
                                            ui,
                                            &item.title,
                                            item.aspect_ratio,
                                            tex,
                                            loading_thumb || !known,
                                            is_downloading,
                                            None,
                                        );
                                        if resp.clicked() && state.downloading_id.is_none() {
                                            clicked_item = Some(item.clone());
                                        }
                                    }
                                });
                            }

                            ui.add_space(theme::spacing::XS);
                            if state.loading_more {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(
                                        egui::RichText::new(
                                            strings.get(StrKey::GifModalLoadingMore),
                                        )
                                        .color(palette.text_muted),
                                    );
                                });
                            } else if (has_more_buffered || can_fetch_next_remote)
                                && tactile_button(
                                    ui,
                                    strings.get(StrKey::GifModalLoadMore),
                                    ButtonTone::Secondary,
                                )
                                .clicked()
                            {
                                want_load_more = true;
                            }
                        }
                    });

                for (id, preview_url, fallback_url) in to_fetch {
                    state.thumbnails_in_flight.insert(id.clone());
                    out.intent(PanelIntent::RequestGifThumbnail {
                        id,
                        preview_url,
                        fallback_url,
                    });
                }

                if !state.searching && !state.results.is_empty() {
                    let max_scroll =
                        (scroll_output.content_size.y - scroll_output.inner_rect.height()).max(0.0);
                    let near_bottom = scroll_output.state.offset.y > 0.0
                        && max_scroll > 0.0
                        && scroll_output.state.offset.y >= (max_scroll - 48.0).max(0.0);
                    if want_load_more || near_bottom {
                        if has_more_buffered {
                            state.visible_count = state.visible_count.saturating_add(GIF_PAGE_SIZE);
                        }
                        let next_shown = state.visible_count.min(state.results.len());
                        if next_shown >= state.results.len()
                            && can_fetch_next_remote
                            && !state.active_query.is_empty()
                        {
                            out.intent(PanelIntent::SubmitGifSearch {
                                query: state.active_query.clone(),
                                kind: state.kind,
                                page: state.loaded_pages,
                            });
                        }
                    }
                }

                if let Some(item) = clicked_item {
                    if let Some((instance_id, param_name)) = state.target.clone() {
                        out.intent(PanelIntent::SelectGif {
                            instance_id,
                            param_name,
                            item,
                        });
                    }
                }
            }

            ui.add_space(theme::spacing::XS);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(strings.get(StrKey::GifModalAttribution))
                        .font(theme::caption_font())
                        .color(palette.text_muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if tactile_button(
                        ui,
                        strings.get(StrKey::GifModalClose),
                        ButtonTone::Secondary,
                    )
                    .clicked()
                    {
                        out.intent(PanelIntent::CloseGifSearch);
                    }
                });
            });
        });

    if modal.should_close() {
        out.intent(PanelIntent::CloseGifSearch);
    }
}

fn paint_gif_tile(
    ui: &mut egui::Ui,
    title: &str,
    aspect_ratio: f32,
    texture: Option<&egui::TextureHandle>,
    loading: bool,
    downloading: bool,
    delete_check: Option<bool>,
) -> egui::Response {
    let palette = theme::palette_for(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(GIF_TILE_WIDTH, GIF_TILE_HEIGHT),
        egui::Sense::click(),
    );
    let painter = ui.painter_at(rect);
    let radius = theme::RADIUS_WELL;
    painter.rect_filled(rect, radius, palette.bg_sunken);
    let ticked = delete_check == Some(true);
    let border_color = if ticked {
        palette.state_error
    } else if downloading || resp.hovered() {
        palette.accent_signal
    } else {
        palette.rim_outer
    };
    painter.rect_stroke(
        rect,
        radius,
        egui::Stroke::new(
            if ticked || resp.hovered() || downloading {
                1.5
            } else {
                1.0
            },
            border_color,
        ),
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink(3.0);
    if let Some(tex) = texture {
        let tex_size = tex.size_vec2();
        let aspect = if tex_size.y > 0.0 {
            tex_size.x / tex_size.y
        } else {
            aspect_ratio.max(0.25)
        };
        let (draw_w, draw_h) = if inner.width() / inner.height() > aspect {
            (inner.height() * aspect, inner.height())
        } else {
            (inner.width(), inner.width() / aspect)
        };
        let img_rect = egui::Rect::from_center_size(inner.center(), egui::vec2(draw_w, draw_h));
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        painter.image(tex.id(), img_rect, uv, egui::Color32::WHITE);
    } else if loading {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.centered_and_justified(|ui| {
            ui.spinner();
        });
    } else {
        painter.text(
            inner.center(),
            egui::Align2::CENTER_CENTER,
            title,
            theme::body_font(),
            palette.text_secondary,
        );
    }

    if downloading {
        painter.rect_filled(rect, radius, egui::Color32::from_black_alpha(140));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        child.centered_and_justified(|ui| {
            ui.spinner();
        });
    }

    if let Some(checked) = delete_check {
        let box_size = 18.0;
        let box_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - box_size - 6.0, rect.top() + 6.0),
            egui::vec2(box_size, box_size),
        );
        let fill = if checked {
            palette.state_error
        } else {
            egui::Color32::from_black_alpha(170)
        };
        let stroke = if checked {
            palette.state_error
        } else {
            palette.text_secondary
        };
        painter.rect_filled(box_rect, 4.0, fill);
        painter.rect_stroke(
            box_rect,
            4.0,
            egui::Stroke::new(1.5, stroke),
            egui::StrokeKind::Inside,
        );
        if checked {
            let p1 = egui::pos2(box_rect.left() + 4.0, box_rect.center().y + 0.5);
            let p2 = egui::pos2(box_rect.center().x - 1.0, box_rect.bottom() - 4.5);
            let p3 = egui::pos2(box_rect.right() - 3.5, box_rect.top() + 4.5);
            painter.line_segment([p1, p2], egui::Stroke::new(2.0, egui::Color32::WHITE));
            painter.line_segment([p2, p3], egui::Stroke::new(2.0, egui::Color32::WHITE));
        }
    }

    resp.on_hover_text(title)
}
