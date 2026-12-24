---
type: process
summary: Index and agent handoff guide for M5b (Plugin Manager modal, public GitHub URL installer, safe hot-uninstall, and extensible multi-source catalog architecture)
status: drafting
date: 2026-12-24
---

# M5b — Plugin Manager & Extensible Catalog Architecture (`greencam-plugin`, `greencam-ui`)

This directory holds the Lean UX & visual UI/UX design specification, software architecture & contract specification, and dependency-ordered TDD implementation plan for **M5b** (label kept while scheduled after M6 in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3). Repo-wide document rules live in [`../../README.md`](../../README.md); contributor gates and engineering boundaries live in [`../../../AGENTS.md`](../../../AGENTS.md).

## Documents

| File | Type | Purpose |
| :--- | :--- | :--- |
| [`ui-ux.md`](ui-ux.md) | `ui-ux` | Lean UX assumptions, hypotheses, experiment ladder, and toolkit-agnostic Studio Dark modal design: 3-tab `Plugin Manager` popup (`Marketplace \| GitHub \| Installed`), detailed plugin list row anatomy (icon, name, publisher/developer, version, released date, description, `Verified` / `Unverified` / `Bundled` badges), pre-download unverified-plugin risk gate with auto-complete install, live progress/logs, safe hot-uninstall confirmation, and WCAG 2.1 AA accessibility |
| [`spec.md`](spec.md) | `spec` | Implementation-ready M5b contract spec: additive optional display metadata on `PluginManifest`, extensible `PluginCatalogProvider` / `CatalogRegistry` architecture (active `GitHubDirectProvider` targeting public `main`/`master` branch with pinned releases deferred, plus full v1 REST `MarketplaceProvider` contract stub ready for the Marketplace API), background HTTPS + `zip` installer (`ureq` + `rustls` + `zip` + `sha2`), `.staging/` zip-slip/zip-bomb/lint validation with atomic auto-install, `installed.toml` lockfile, `PluginRegistry` + `RenderEngine` live hot-load & 1-frame-drain hot-uninstall, `greencam-ui` modal wiring, and M5b exit tests |
| [`plan.md`](plan.md) | `plan` | Dependency-ordered TDD implementation plan (10 atomic tasks across 4 parallel waves), checkpoints, risk mitigations, and M5b exit-gate checklist |
| [`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) | `spec` | First GreenCam plugin developer guide & repository specification: standalone and multi-plugin GitHub repo layouts, `manifest.toml` reference, Tier-1 WGSL shader & asset contracts, copy-paste templates, local testing, and publishing checklist |

## Reading order for implementing agents

1. [`../../../AGENTS.md`](../../../AGENTS.md) — workspace boundaries, crate dependency rules (`greencam-plugin` → `greencam-core` only), `ponytail` discipline, license boundaries (no GPL/AGPL in core), and local verification gates.
2. [`../../design/06-roadmap.md`](../../design/06-roadmap.md) — M5b milestone row, named exit tests (`plugin_manager_install_reject_zipslip`, `plugin_manager_github_redirect_atomic`, `plugin_manager_hot_uninstall_active_layer`), and `AM-11` gate rules.
3. [`ui-ux.md`](ui-ux.md) — Lean UX validation targets, 3-tab modal layout, detailed list item anatomy, pre-download risk warning flow, and WCAG 2.1 AA / `StringTable` rules.
4. [`spec.md`](spec.md) — exact `greencam-plugin`, `greencam-gpu`, and `greencam-ui` contracts, security & network-blind sandbox guarantees, future Marketplace API provider seam, and exit-test specifications.
5. [`plan.md`](plan.md) — task-by-task execution order, parallel wave assignments, per-task acceptance criteria, and verification commands.
6. [`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) — canonical standalone and multi-plugin GitHub repository layouts, discovery rules, and Tier-1 plugin authoring reference.

Upstream authority if a question arises:
[`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§3 Stage 3, §4, §6, §7, §10 AM-4, AM-21, AM-27, AM-29, AM-30, AM-32, AM-35),
[`../../design/00-component-map.md`](../../design/00-component-map.md) (§1–§3),
[`../../design/03-control-plane.md`](../../design/03-control-plane.md) (§2, §6, §7, §12),
[`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) (§3, §7, §8, §10),
[`../m5-desktop-ui/ui-ux.md`](../m5-desktop-ui/ui-ux.md) (§1–§5), and
[`../m6-ai-inference/ui-ux.md`](../m6-ai-inference/ui-ux.md) (§3.3–§6).
