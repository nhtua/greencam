---
type: plan
summary: Dependency-ordered TDD implementation plan, 10 atomic tasks across 4 parallel waves, checkpoints, and M5b exit-gate checklist for Plugin Manager and extensible catalog architecture
status: approved
date: 2026-12-25
---

# Implementation Plan: M5b — Plugin Manager & Extensible Catalog Architecture

**Specs:** [`spec.md`](spec.md) · [`ui-ux.md`](ui-ux.md) · [`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) · **Roadmap authority:** [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 · **Process rules:** [`../../../AGENTS.md`](../../../AGENTS.md).

## 1. Overview

This plan breaks **M5b** into **10 atomic, dependency-ordered TDD tasks** (`Tasks 1–10`) across **4 parallel waves**. Task 1 locks the `zip` dependency (`Cargo.lock` license audit, zero GPL/AGPL), adds the optional backwards-compatible display metadata fields to `PluginManifest`, and freezes the `catalog` module's core trait/DTO types so Waves A–C run on strictly disjoint files. Every task follows `red → green → refactor` under `ponytail` discipline and maps to one buildable, formatted Conventional Commit.

---

## 2. Architecture Decisions

1. **Provider-driven multi-source catalog (`spec.md` §6.2):** `PluginListing` + `PluginCatalogProvider` + `CatalogRegistry` decouple the UI modal and installer from where plugins come from. `GitHubDirectProvider` (`Unverified`) ships active in M5b; `MarketplaceProvider` (`Verified`) ships as a tested, disabled-by-default v1 REST `/v1/plugins` contract adapter ready to connect to the Marketplace API later with zero UI/installer rewrite.
2. **Single pre-download risk gate + standalone auto-install / multi-plugin checkbox selection (`ui-ux.md` §3.2, `plugin-developer-guide.md` §2):** Zero network bytes transfer until the user explicitly acknowledges the pre-download unverified-plugin warning and clicks **`Download & Install`**. The worker downloads the public repository's `main` branch (falling back to `master` on `404`), extracts into `.staging/` under strict caps (32 MiB compressed / 64 MiB uncompressed / 512 entries / 32 plugins, zero symlinks/zip-slip), runs full `PluginRegistry::load_package` + `naga` loop lint, and either automatically completes the atomic move (standalone repo or single-plugin `[Update]`) or emits `SelectRepoPlugins` so the user ticks which plugins from a multi-plugin pack to install into `<user_data_dir>/plugins/`. Exact pinned release tags/assets are deferred to a later increment (`resolved_ref` is already preserved in `installed.toml`).
3. **Zero-restart hot-load & 1-frame-drain hot-uninstall (`spec.md` §6.4–§6.5):** Newly installed plugins load directly into `PluginRegistry` + `RenderEngine`. Uninstalling strips active `LayerInstance`s from `PipelineConfig`, waits 1 render frame boundary to release GPU/AI references, unregisters shader + evicts cached textures, and deletes the directory cleanly (Windows file-handle safe, 0 dropped frames).
4. **Network-blind runtime (`03` §6):** `PluginHost` and `PluginRegistry` never import HTTP/catalog types; all networking stays isolated in `greencam-plugin::{catalog, manager}` background worker threads.

---

## 3. Dependency Graph & Parallelization Map

```text
Task 1 (Foundation: Cargo.toml + Cargo.lock license audit for `zip`, additive PluginManifest
        display metadata + icon validation, bundled manifest enrichment, catalog core types)
   │
   ├──► Task 2 (plugin/catalog: GitHubDirectProvider URL parser + main/master resolver)  [Wave A — parallel]
   ├──► Task 3 (plugin/catalog: MarketplaceProvider v1 REST contract, DTOs & validator) [Wave A — parallel]
   ├──► Task 4 (plugin/manager: lockfile.rs + archive.rs HTTPS/zip-slip/caps/re-root)    [Wave A — parallel]
   └──► Task 5 (plugin/host + gpu: PluginRegistry insert/remove + GPU unregister/evict)  [Wave A — parallel]
           │
           ├── (after 2, 3, 4, 5) ──► Task 6 (plugin/manager: PluginManager worker + 2 named plugin exit tests) [Wave B — parallel]
           └── (after 1, 5)       ──► Task 7 (ui/app: StrKeys, UiCommand, AppEffect, Port, Controller)          [Wave B — parallel]
                                         │
                                         ├── (after 6, 7) ──► Task 8 (ui/app + main: PipelineSession hot-load/1-frame-drain + dual plugin dirs) [Wave C — parallel]
                                         └── (after 7)    ──► Task 9 (ui/egui: 3-tab Plugin Manager modal, detailed cards, triggers, a11y tests)  [Wave C — parallel]
                                                                 │
                                                                 └── (after 8, 9) ──► Task 10 (ui exit test `plugin_manager_hot_uninstall_active_layer` + full gates)
```

### Multi-Agent Parallel Execution Guide

* **Sequential Foundation (Coordinator Step):** **Task 1** adds `ureq`, `sha2`, `directories`, `serde_json`, and pure-Rust `zip` to `crates/greencam-plugin/Cargo.toml`, audits `Cargo.lock` for zero GPL/AGPL crates, extends `PluginManifest`, and defines `catalog/mod.rs` core types. Zero `Cargo.lock` conflicts occur in Waves A–C.
* **Parallel Wave A (4 disjoint agents):** **Tasks 2, 3, 4, 5** touch strictly disjoint modules (`catalog/github_direct.rs`, `catalog/marketplace.rs`, `manager/{lockfile,archive}.rs`, `host.rs + greencam-gpu`).
* **Parallel Wave B (2 disjoint agents):** **Tasks 6 and 7** implement `manager/mod.rs` + the two `greencam-plugin` exit tests and `greencam-ui/src/app/` commands/controller/keys concurrently.
* **Parallel Wave C (2 disjoint agents → Final Gate):** **Tasks 8 and 9** wire `PipelineSession` + `main.rs` and `frontend/egui/panels/` concurrently; **Task 10** lands the end-to-end hot-uninstall exit test and runs all local verification gates.

---

## 4. Ordered Task Breakdown

### Phase 1: Foundation Contracts, Manifest Metadata & Lockfile Audit

#### Task 1: Lock `zip` dependency, extend `PluginManifest` display metadata & freeze `catalog` core types

* **Commit prefix:** `feat(plugin):`
* **Dependencies:** None
* **Description:**
  1. Update `crates/greencam-plugin/Cargo.toml` to depend on `ureq` (`3`, `rustls`), `sha2` (`0.10`), `directories` (`6`), `serde_json` (`1`), and `zip` (`"9.0.5"`, `default-features = false`, `features = ["deflate-flate2"]`, MIT, MSRV `≤ 1.92` — clears late-2026 RUSTSEC advisories on `zip < 9.0.5`). Run `cargo fetch` + `cargo tree -p greencam-plugin` and audit `Cargo.lock` to verify zero GPL/AGPL crates.
  2. Add optional `#[serde(default)]` fields (`name`, `publisher`, `description`, `released_at`, `icon`, `homepage`) and validation rules (`MAX_ICON_BYTES = 64 KiB`, Gregorian calendar `YYYY-MM-DD` incl. leap years, `https://`, `resolve_package_path` for `icon`, non-control UTF-8) to `crates/greencam-plugin/src/manifest.rs` (placed after `validate_params` so M4's first-error ordering stays intact) + `host.rs` (`run_load_pipeline` icon size check). Preserve `#[serde(deny_unknown_fields)]` and `#[serde(skip)] pub trusted: bool`.
  3. Optionally enrich the 4 bundled manifests (`plugins/{green-backdrop,virtual-background,tint-color,image-sticker}.gcplug/manifest.toml`) with `name`, `publisher = "GreenCam"`, `description`, and `released_at`.
  4. Create `crates/greencam-plugin/src/catalog/mod.rs` (declaring `pub mod github_direct;` and `pub mod marketplace;` with empty stubs so Wave A Tasks 2 & 3 never collide on `mod.rs`) with frozen `AllowedHost`, tagged `PluginSource` (with `subpath: Option<String>` and `resolved_commit: Option<String>` on `GitHost`), `ProviderKind`, `VerificationBadge`, `PluginIconRef`, `PluginListing`, `CatalogSort`, `CatalogQuery`, `CatalogPage`, `ProviderCapabilities`, `InstallTarget`, `ResolvedArtifact`, `UpdateStatus`, `PluginManagerError`, `PluginCatalogProvider` trait (including `check_update`), and `CatalogRegistry`.
* **Acceptance criteria:**
  * [ ] All existing M4/M6 `greencam-plugin` tests pass unchanged (proving 100% manifest backwards compatibility).
  * [ ] Unit tests verify valid/invalid `name`, `publisher`, `description`, `released_at`, `icon` (size cap & path traversal), `homepage`, and rejection of author-asserted `trusted = true`.
  * [ ] `Cargo.lock` contains zero GPL/AGPL crates; `cfg_and_abi_gates` stays green.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin`
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `Cargo.lock`, `crates/greencam-plugin/Cargo.toml`, `crates/greencam-plugin/src/{lib.rs,manifest.rs,host.rs,catalog/mod.rs}`, `plugins/*/manifest.toml`
* **Estimated scope:** M

#### Checkpoint 1: Foundation Verified (after Task 1)

* [ ] All M0–M6 workspace tests pass unchanged
* [ ] Zero GPL/AGPL crates in `Cargo.lock`; `greencam-plugin` links `greencam-core` only
* [ ] `catalog/mod.rs` trait and DTO contracts frozen for Wave A

---

### Phase 2: Providers, Safe Archive Pipeline & GPU/Registry Seams (Parallel Wave A)

#### Task 2: Implement `GitHubDirectProvider` public URL parser, allowlist & `main`/`master` archive resolver

* **Commit prefix:** `feat(plugin):`
* **Dependencies:** Task 1 *(parallel with Tasks 3, 4, 5)*
* **Description:** Implement `crates/greencam-plugin/src/catalog/github_direct.rs` per [`spec.md`](spec.md) §6.2C:
  * Strict public HTTPS URL parser accepting public GitHub repository URLs (`https://github.com/<owner>/<repo>`, stripping optional `/` or `.git`, plus explicit `/tree/main` or `/tree/master` and `/archive/refs/heads/{main,master}.zip`); rejects plain HTTP (unless test loopback mode), credentials in URL, non-allowlisted hosts, and unsupported URL shapes with actionable error messages.
  * Resolves bare repo URLs to ordered candidates `("refs/heads/main", ".../archive/refs/heads/main.zip")` → `("refs/heads/master", ".../archive/refs/heads/master.zip")` so `PluginManager` downloads `main` and falls back to `master` on `404` with zero GitHub REST API calls.
  * Implements `fetch_branch_head_sha(repo, branch)` via Git Smart HTTP `info/refs?service=git-upload-pack` (`64 KiB` cap, strict pkt-line parser) and `GitHubDirectProvider::check_update(&source)` comparing `resolved_commit` against the upstream branch head SHA.
* **Acceptance criteria:**
  * [ ] Unit tests cover bare repo URLs, trailing `.git`/`/`, explicit `main`/`master` branch URLs, and rejection of HTTP/credential/non-allowlist/unsupported URLs with clear diagnostics.
  * [ ] `GitHubDirectProvider::capabilities()` reports `supports_direct_url = true`, `supports_listing = false`.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin --lib catalog::github_direct`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-plugin/src/catalog/github_direct.rs`
* **Estimated scope:** S (1 file)

#### Task 3: Implement prepared `MarketplaceProvider` v1 REST contract, DTOs & boundary validator

* **Commit prefix:** `feat(plugin):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 4, 5)*
* **Description:** Implement `crates/greencam-plugin/src/catalog/marketplace.rs` (code prep only, disabled in M5b — zero live HTTP calls) per [`spec.md`](spec.md) §6.2D:
  * `MarketplaceConfig { base_url: Option<String>, api_version: u32, enabled: bool }` (default `enabled = false`, `api_version = 1`).
  * Full v1 REST DTOs (`MarketplaceListResponse`, `MarketplacePaginationDto`, `MarketplacePluginDto`, `MarketplacePluginDetailDto`, `MarketplaceReleaseDto`, `MarketplaceErrorEnvelope`) and pure boundary validator `validate_marketplace_dto()` mapping valid entries into `PluginListing` with `verification: VerificationBadge::VerifiedMarketplace`.
  * `list()` and `resolve_install()` return `ProviderNotEnabled(ProviderKind::Marketplace)` while `enabled == false`.
* **Acceptance criteria:**
  * [ ] Offline unit tests validate canned Marketplace v1 JSON (`List`, `Detail`, `Release`, `ErrorEnvelope`) parsing into `PluginListing` (`Verified`), reject malformed/untrusted DTOs (bad id, non-HTTPS download URL, bad sha256, control chars), and assert zero network calls when disabled.
  * [ ] Registering `MarketplaceProvider` alongside `GitHubDirectProvider` in `CatalogRegistry` compiles cleanly.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin --lib catalog::`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-plugin/src/catalog/marketplace.rs`
* **Estimated scope:** S (1 file)

#### Task 4: Implement `installed.toml` lockfile & safe HTTPS + `.staging/` zip archive extractor

* **Commit prefix:** `feat(plugin):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 3, 5)*
* **Description:** Implement `crates/greencam-plugin/src/manager/{lockfile.rs, archive.rs}` per [`spec.md`](spec.md) §6.3A–B:
  1. `lockfile.rs`: `InstalledPluginRecord` (reading `sha256()` / `resolved_ref()` from `source` to prevent drift) & `InstalledPluginsLockfile` (`load`, `save_atomic` via `tmp` + `sync_all` + `rename` with symlink rejection, `upsert`, `remove`, `get`).
  2. `archive.rs`: streaming `ureq 3.6` (`max_redirects(0)`, `max_redirects_will_error(false)`, `http_status_as_error(false)`) download with manual `<= 5`-hop host-scoped allowlist (rejecting non-443, userinfo, fragment, IPv6 literals), `MAX_ARCHIVE_BYTES = 32 MiB`, incremental `Sha256`, cancel flag, and progress callback; manual `zip 9.0.5` extraction (never `ZipArchive::extract()`) using `enclosed_name()`, `unix_mode()` (allowing only `0 | 0o100000 | 0o040000`, stripping SUID/SGID), bounded `entry.take(remaining + 1)` (`<= 64 MiB` total, `<= 512` entries, `MAX_REPO_PLUGINS = 32`), rejecting `..`, `\`, `:`, NUL, Windows reserved names, duplicate/case-colliding paths, and discovering `1..=32` packages per [`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) §2.3 (root standalone OR depth-1 `<id>[.gcplug]/` / depth-2 `plugins/<id>[.gcplug]/`; rejecting mixed root+nested, manifests outside allowed paths, duplicate IDs, and `> 32` plugins) + `PluginRegistry::load_package()`.
* **Acceptance criteria:**
  * [ ] Unit tests cover lockfile round-trip + symlink refusal, zip-slip / symlink / zip-bomb / entry-cap rejection, standalone (root & wrapped) + multi-plugin (`plugins/` & flat) discovery, and rejection of 0 / >32 / mixed root+nested / duplicate-ID / out-of-location manifests.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin --lib manager::`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-plugin/src/manager/{lockfile.rs,archive.rs}`
* **Estimated scope:** M (2 files)

#### Task 5: Add runtime hot-load / remove on `PluginRegistry` & off-hot-path shader/asset release on `greencam-gpu`

* **Commit prefix:** `feat(gpu):`
* **Dependencies:** Task 1 *(parallel with Tasks 2, 3, 4)*
* **Description:** Implement the off-hot-path runtime seams for zero-restart install and TDR-safe hot-uninstall per [`spec.md`](spec.md) §6.4:
  1. `crates/greencam-plugin/src/host.rs`: track canonical `package_dir: PathBuf` per entry; add `PluginRegistry::insert_package(&mut self, pkg_dir: &Path)` (upserting `diagnostics` in-place on upgrade), `PluginRegistry::remove(&mut self, plugin_id: &str) -> bool`, and `PluginRegistry::package_dir(&self, plugin_id: &str) -> Option<&Path>`.
  2. `crates/greencam-gpu/src/compositor/mod.rs` & `recovery.rs`: add `LayerCompositor::unregister_plugin_shader(&mut self, plugin_id: &str) -> bool` and `RenderEngine::unregister_plugin_shader(&mut self, plugin_id: &str) -> bool` (removing from both active compositor and TDR recovery list). Convert `LayerCompositor::overlay_assets` to tombstone `Vec<Option<OverlayAsset>>` so eviction never shifts live `u32` slot indices.
  3. `crates/greencam-gpu/src/texture.rs` & `recovery.rs`: add `TextureManager::evict(&mut self, handle: &TextureHandle) -> bool` (matching `index` + `generation`, decrementing live VRAM counter) and `RenderEngine::evict_overlay_asset(&mut self, handle: &TextureHandle) -> bool` (removing matching `OverlayReg`, clearing tombstone slot, and updating `refresh_overlays()` to validate full `TextureHandle` + preserve slot indices across TDR rebuilds).
* **Acceptance criteria:**
  * [ ] Unit tests verify `PluginRegistry::insert_package` (new + upgrade upsert + rejection), `remove`, GPU `unregister_plugin_shader` + subsequent `encode_frame` without panic, and `evict_overlay_asset` preserving a second overlay's slot index across a simulated TDR `refresh_overlays()` rebuild.
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc` remains green (0 `create_*` in frame loop, 0 allocations).
* **Verification:**
  * [ ] `cargo test -p greencam-plugin --lib host::`
  * [ ] `cargo test -p greencam-gpu`
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc`
* **Files touched:** `crates/greencam-plugin/src/host.rs`, `crates/greencam-gpu/src/{compositor/mod.rs,texture.rs,recovery.rs}`
* **Estimated scope:** M (4 files)

#### Checkpoint 2: Wave A Complete (after Tasks 2, 3, 4, 5)

* [ ] Both catalog providers (`GitHubDirect` active, `Marketplace` v1 REST contract stub) compile and pass unit tests
* [ ] Safe archive extractor + lockfile + `PluginRegistry`/GPU hot-load & unregister seams pass unit tests
* [ ] `render_loop_alloc` and all M0–M6 tests remain green

---

### Phase 3: Background `PluginManager` Worker, Plugin Exit Tests & UI Core State (Parallel Wave B)

#### Task 6: Implement `PluginManager` background worker & both `greencam-plugin` M5b exit tests

* **Commit prefix:** `feat(plugin):`
* **Dependencies:** Tasks 2, 3, 4, 5 *(parallel with Task 7)*
* **Description:** Implement `crates/greencam-plugin/src/manager/mod.rs` and both named M5b plugin-crate exit tests per [`spec.md`](spec.md) §6.3C & §7:
  1. `manager/mod.rs`: `PluginManager` owning `CatalogRegistry`, `plugins_dir`, `bundled_ids`, active cancel flags, pending multi-plugin `.staging/` selections, `mpsc` event channel (`PluginManagerEvent` incl. `SelectRepoPlugins` & `RepoPluginCandidate`), `start_install_from_url(url, target_subpath)` (fetches `resolved_commit` best-effort, downloads `main` with `404` fallback to `master`, validates `1..=32` packages in `.staging/`, auto-completes standalone or targeted `[Update]` install, or emits `SelectRepoPlugins` for multi-plugin packs), `confirm_repo_selection(job_id, selected_ids)` / `discard_repo_selection(job_id)`, repo-deduplicated `start_check_updates` / `cancel_check_updates` (`MAX_UPDATE_CHECK_CONCURRENCY = 2`, stops queue on HTTP `429`/`403`), `cancel_install`, `finalize_uninstall`, `drain_events`, and `Drop` cleanup. Enforce network-blind `PluginHost` boundary.
  2. `tests/plugin_manager_install_reject_zipslip.rs`: named M5b exit test verifying zip-slip, symlinks, drive prefixes, NUL bytes, >32/64 MiB caps, >512 entries, >32 plugins, mixed root+nested / out-of-location / duplicate-ID manifests, bad WGSL loop, Tier-2 `wasm`, `api_version` mismatch, bundled-ID collision, and empty `.staging/` on every failure.
  3. `tests/plugin_manager_github_redirect_atomic.rs`: named M5b exit test using `std::net::TcpListener` verifying standalone repo → `main.zip` (and `404` → `master.zip` fallback) → 302 CDN redirect → `.staging/` extract/lint → automatic atomic move + `installed.toml` (`trusted = false`, `resolved_ref`, `resolved_commit`), multi-plugin repo (`plugins/a.gcplug`, `plugins/b.gcplug`, 1 invalid sibling) → `SelectRepoPlugins` → selective install of `a` with `subpath` recorded & `.staging/` cleaned, single-plugin `[Update]` via `target_subpath`, repo-deduplicated `info/refs` pkt-line `UpToDate`/`UpdateAvailable` checks, atomic assertion that concurrent update checks never exceed `2`, queue stop on HTTP `429`, disallowed redirect rejection, >5 hops rejection, backup-swap upgrade, and clean `.staging/` removal on cancel or `discard_repo_selection`.
* **Acceptance criteria:**
  * [ ] Both named exit tests pass 100% offline with zero leftover temp/staging files.
  * [ ] Source-scan check confirms all runtime modules (`host.rs`, `lint.rs`, `manifest.rs`, `state.rs`, `uniform.rs`) import zero HTTP/catalog/manager symbols.
* **Verification:**
  * [ ] `cargo test -p greencam-plugin --test plugin_manager_install_reject_zipslip`
  * [ ] `cargo test -p greencam-plugin --test plugin_manager_github_redirect_atomic`
  * [ ] `cargo test -p greencam-plugin`
* **Files touched:** `crates/greencam-plugin/src/{lib.rs,manager/mod.rs}`, `crates/greencam-plugin/tests/{plugin_manager_install_reject_zipslip.rs,plugin_manager_github_redirect_atomic.rs}`
* **Estimated scope:** M (4 files)

#### Task 7: Extend UI-framework-blind `greencam-ui/src/app/` for Plugin Manager commands, controller & `StringTable`

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 1, 5 *(parallel with Task 6)*
* **Description:** Extend `crates/greencam-ui/src/app/{keys.rs, i18n.rs, command.rs, effect.rs, port.rs, view_model.rs, controller.rs}` per [`spec.md`](spec.md) §6.5 & [`ui-ux.md`](ui-ux.md) §§3–6:
  * Add keyed `StrKey` entries + English strings for modal title, 3 tabs (`Marketplace`, `GitHub`, `Installed`), `Verified` / `Unverified` / `Bundled` badges, URL hint (`main`/`master`), verbatim pre-download unverified risk warning, acknowledgment checkbox, multi-plugin checkbox selection header/controls (`Select All`, `Select None`, `Install Selected (N)`, `Already installed`), completed install summary labels (single & batch), minimal Marketplace Coming Soon card, `[Check Updates]` / `Up to date` / `Update available` / rate-limit labels, uninstall confirmation (with/without active layer count), and error labels.
  * Add `PluginManagerTab`, `UiCommand` variants (`StartPluginInstall { url, target_subpath }`, `ConfirmRepoPluginSelection`, `DiscardRepoPluginSelection`, `CancelPluginInstall`, `UninstallPlugin`, `CheckPluginUpdates`, `CancelPluginUpdateCheck`), `AppEffect` variants, and `PipelinePort` default no-op methods (`poll_plugin_manager_view`, `plugin_manager_action`).
  * Add `AppController::unregister_manifest(&mut self, plugin_id: &str)` and `remove_layers_by_plugin(&mut self, plugin_id: &str) -> usize` (stripping active instances, clearing `selected_layer` if removed, marking Look `*` dirty if modified, and publishing updated `Arc<PipelineConfig>` immediately before uninstall drain).
  * Expose `PluginManagerView` on `UiViewModel` and `MockPipeline` recordings for headless testing.
* **Acceptance criteria:**
  * [ ] `cargo test -p greencam-ui --no-default-features` compiles and passes all new controller, command, and `ui_boundary_scan` tests (zero `egui`/`winit`/`rfd` leakage).
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features`
  * [ ] `cargo test -p greencam-ui --no-default-features --test ui_boundary_scan`
* **Files touched:** `crates/greencam-ui/src/app/{keys.rs,i18n.rs,command.rs,effect.rs,port.rs,view_model.rs,controller.rs}`
* **Estimated scope:** M

#### Checkpoint 3: Wave B Complete (after Tasks 6, 7)

* [ ] Both `greencam-plugin` M5b exit tests pass offline
* [ ] `greencam-ui --no-default-features` + `ui_boundary_scan` pass cleanly

---

### Phase 4: Pipeline Wiring, 3-Tab `egui` Modal & Final Exit Gate (Wave C → Task 10)

#### Task 8: Wire `PluginManager`, hot-load/upgrade, guarded 1-frame-drain hot-uninstall, `window.rs` sync & dual plugin dirs

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Tasks 6, 7 *(parallel with Task 9)*
* **Description:** Update `crates/greencam-ui/src/{app/pipeline.rs, frontend/egui/window.rs, main.rs}` per [`spec.md`](spec.md) §6.5:
  1. `main.rs`: when `--plugins-dir` is omitted, append deduplicated `PluginManager::default_plugins_dir()` after the bundled plugins directory so both bundled and user-installed plugins load on startup (bundled first, zero duplicate-dir rejections).
  2. `pipeline.rs`: instantiate `PluginManager` inside `PipelineSession::with_context` (accepting explicit temp `user_plugins_dir` in headless tests), track bundled plugin IDs, poll `drain_events()` non-blockingly into `PluginManagerView` (handling `SelectRepoPlugins`, batch `Installed { remaining_in_batch, .. }`, and bumping `revision`), hot-load newly installed or upgraded packages (`unregister_plugin_shader` + evict stale assets on upgrade → `registry.insert_package` → `register_filter_shader` without swallowing duplicates on upgrade), forward `ConfirmRepoPluginSelection` / `DiscardRepoPluginSelection`, and implement the guarded 1-frame-drain `pending_uninstalls` queue (verify `!self.config.layers.iter().any(|l| l.plugin_id == id)` → `tick_render` → `unregister_plugin_shader` + `evict_overlay_asset` → `registry.remove` → `plugin_manager.finalize_uninstall` with Windows sharing-violation retry).
  3. `window.rs`: dispatch `AppEffect` plugin-manager actions to `PipelinePort::plugin_manager_action` (matching M6's `ModelManagerAction` dispatch) and refresh `EguiFrontend.manifests` + `AppController` whenever `PluginManagerView.revision` bumps.
* **Acceptance criteria:**
  * [ ] Headless `PipelineSession` unit test proves hot-load and upgrade replace filter shaders without restart, and guarded hot-uninstall drains 1 frame before deleting files.
  * [ ] `main.rs` tests verify bundled dir precedes deduplicated user plugins dir when `--plugins-dir` is omitted, and explicit `--plugins-dir` still overrides.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --no-default-features`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/{app/pipeline.rs,frontend/egui/window.rs,main.rs}`
* **Estimated scope:** M (3 files)

#### Task 9: Build 3-tab `Plugin Manager` modal, detailed plugin cards & Layer Rail / Diagnostics triggers in `frontend/egui`

* **Commit prefix:** `feat(ui):`
* **Dependencies:** Task 7 *(parallel with Task 8)*
* **Description:** Implement the `egui` UI per [`ui-ux.md`](ui-ux.md) §§2–6:
  1. `theme.rs`: add `Icon::OpenExternal` (`↗`) and `Icon::ChevronRight` (`▸`) painted vector icons and add `BG_SURFACE` WCAG AA contrast assertions.
  2. `panels/modals.rs`: add `PluginManagerModalState` & `plugin_manager_modal(...)` with responsive width/height clamping (`1024×768` at `100%–200%` DPI), `BORDER_STRONG` modal/input strokes, `quit_modal`-style `trigger_focus_id` capture/return, live background-job badge on `GitHub` tab + persistent status strip, all 3 tabs (**`Marketplace`** first/default `Coming Soon` → **`GitHub`** URL installer with State C2 multi-plugin checkbox selector (`Select All`/`Select None`, disabled invalid/bundled-colliding rows, `Install Selected (N)`/`Cancel`) → **`Installed`** with **`[ Check Updates ]`** button, progress `Checking (1/N)… [Cancel]`, per-row `Up to date` / `Update available` + **`[ Update ]`** routing to `GitHub` risk gate with `target_subpath`), shared `plugin_list_item(...)` (premultiplied `from_rgba_premultiplied` cached icon evicted on uninstall/upgrade, `TEXT_PRIMARY` monogram fallback, 2-line description clamp, `Verified`/`Unverified`/`Bundled` badges, `horizontal_wrapped` action row), pre-download unverified risk warning (`url_input` edit invalidates `risk_ack_checked`, `Install` disabled while open, no double-Enter bypass), progress + monospace logs, single/batch completion & upgrade card, inline uninstall confirm (focus `Cancel`, `STATE_ERROR` on `Confirm Uninstall`), and `Escape` precedence.
  3. `panels/layer_stack.rs` & `panels/diagnostics.rs` & `panels/mod.rs`: add **`Manage Plugins`** button in Layer Rail Plugin Picker header and Diagnostics `Plugins` tab; wire `PanelIntent::OpenPluginManager(Option<PluginManagerTab>)` / `ClosePluginManager`.
  4. Add headless panel tests in `modals.rs` covering `1024×768` / `1440×900` × `1.0–2.0` scale, stale-URL risk reset, multi-plugin checkbox selection (`Select All`/`Select None`, disabled invalid row, `Install Selected (N)` disabled at `0`, `Escape` discard), completed/upgrade summary, uninstall confirm + `Escape` + focus return, and zero inline user-facing string literals.
* **Acceptance criteria:**
  * [ ] All `greencam-ui --all-features` panel, theme/WCAG, and modal tests pass.
  * [ ] Zero inline user-facing string literals in `modals.rs`, `layer_stack.rs`, or `diagnostics.rs`.
* **Verification:**
  * [ ] `cargo test -p greencam-ui --all-features`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
* **Files touched:** `crates/greencam-ui/src/frontend/egui/{theme.rs,panels/modals.rs,panels/layer_stack.rs,panels/diagnostics.rs,panels/mod.rs}`
* **Estimated scope:** M (5 files)

#### Task 10: Land `plugin_manager_hot_uninstall_active_layer` exit test & run all M5b verification gates

* **Commit prefix:** `test(ui):`
* **Dependencies:** Tasks 8, 9
* **Description:**
  1. Create `crates/greencam-ui/tests/plugin_manager_hot_uninstall_active_layer.rs` (named M5b exit test from [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3): spins up an offline local mock server with an explicit temp `user_plugins_dir`, verifying: (a) installing a `requires = ["matting"]` filter plugin → hot-load → 2 active `LayerInstance`s → upgrade replaces GPU shader → hot-uninstall strips layers, clears `selected_layer`, drops `active_capabilities` to `0`, drains 1 frame with 0 dropped frames / 0 GPU errors, unregisters shader, deletes dir, updates `installed.toml`; (b) installing 2 overlay plugins, uninstalling the first, verifying the second keeps its exact texture slot and survives a simulated TDR `refresh_overlays()` rebuild.
  2. Run every local verification gate from [`../../../AGENTS.md`](../../../AGENTS.md) and confirm zero regressions across M0–M6.
* **Acceptance criteria:**
  * [ ] `plugin_manager_hot_uninstall_active_layer` passes deterministically offline.
  * [ ] All workspace tests, clippy, fmt, boundary scans, `render_loop_alloc`, doc checks, and `rayloc scan --staged` pass.
* **Verification:**
  * [ ] `cargo fmt --all -- --check`
  * [ ] `cargo clippy --locked --all-targets --all-features -- -D warnings`
  * [ ] `cargo test --workspace`
  * [ ] `cargo test -p greencam-core --test cfg_and_abi_gates`
  * [ ] `cargo test -p greencam-gpu --test render_loop_alloc`
  * [ ] `cargo test -p greencam-ui --no-default-features --test ui_boundary_scan`
  * [ ] `python3 scripts/check-docs.py --strict`
  * [ ] `rayloc scan --staged`
* **Files touched:** `crates/greencam-ui/tests/plugin_manager_hot_uninstall_active_layer.rs`
* **Estimated scope:** S (1 file)

---

## 5. Risks & Mitigations

| Risk | Impact | Mitigation |
| :--- | :--- | :--- |
| GitHub release CDN 302 redirects to unlisted host or plain HTTP | High | Manual 5-hop redirect loop re-validates HTTPS port 443 + explicit host allowlist on every hop (`plugin_manager_github_redirect_atomic` tests allowed and disallowed hops). |
| Public GitHub repository uses `master` instead of `main` (or neither) | Medium | Automatic `main.zip` → `404` → `master.zip` fallback with zero REST API calls; if both `404`, surface a clear user-facing error naming `main`/`master` and public-repo requirement. |
| Zip-slip, symlinks, or spoofed-size zip bombs in untrusted archives | High | Extract strictly in `.staging/`, reject symlinks (`0o120000`), traversal, backslashes, and Windows drive prefixes before disk writes, and count actual decompressed bytes read against `64 MiB` cap (`plugin_manager_install_reject_zipslip`). |
| Windows open-file handle failure during hot-uninstall | High | Strip active `LayerInstance`s → wait 1 render frame boundary → drop GPU shader/assets & `PluginRegistry` entry → only then delete directory (`plugin_manager_hot_uninstall_active_layer`). |
| Unbounded icon images stalling UI thread or bloating RAM | Medium | Enforce `MAX_ICON_BYTES = 64 KiB` at manifest load, decode via `greencam_gpu::texture::decode_asset` + `ColorImage::from_rgba_premultiplied` off-hot-path once, cache keyed by `(plugin_id, version_or_sha256)`, and evict on uninstall/upgrade. |
| `zip` crate RUSTSEC advisories, MSRV, or transitive license drift | High | Pin `zip = "9.0.5"` (`default-features = false`, `features = ["deflate-flate2"]`, MIT, MSRV `≤ 1.92`, clearing RUSTSEC-2026-0367/0368/0369/0545/0546/0547/0548), never call `ZipArchive::extract()`, and audit `Cargo.lock` + `cargo tree` in Task 1. |
| Overlay slot shifting or TDR `refresh_overlays` breakage after eviction | High | Use tombstone `Vec<Option<OverlayAsset>>` in `LayerCompositor` and generation-checked `RenderEngine::evict_overlay_asset()` + `refresh_overlays()` (verified in Task 5 & Task 10). |

---

## 6. M5b Exit-Gate Checklist (`06-roadmap.md` §3)

* [ ] 3-tab `Plugin Manager` popup modal (**`Marketplace | GitHub | Installed`**, defaulting to `Marketplace` `Coming Soon`) renders detailed plugin list items (icon, name, publisher/developer, version, released date, description, `Verified` / `Unverified` / `Bundled` badges) with WCAG 2.1 AA tokens and zero inline string literals
* [ ] Public GitHub URL installation (`main` with `master` fallback) requires explicit pre-download unverified-plugin risk acknowledgment before any network download starts, validates in `.staging/` (zip-slip, 32/64 MiB & 512-entry caps, `manifest.toml`, `naga` loop lint), auto-completes standalone repos (1 plugin), and presents a checkbox selector for multi-plugin packs (2–32 plugins, [`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) §2) before moving selected plugins into `<user_data_dir>/plugins/` + `installed.toml` (`trusted = false`, `Unverified`, `subpath`)
* [ ] Extensible `PluginCatalogProvider` / `CatalogRegistry` architecture ships with active `GitHubDirectProvider` and compiled, unit-tested v1 REST `MarketplaceProvider` contract (disabled by default in M5b) ready to connect to the Marketplace API later
* [ ] Live hot-load (zero restart) and safe 1-frame-drain hot-uninstall run with **0 dropped frames**; `PluginHost` runtime sandbox stays 100% network-blind
* [ ] `[ Check Updates ]` on the `Installed` tab checks upstream commit SHAs via `info/refs` at `<= 2` concurrent requests, stops on HTTP `429`/`403` rate-limit, and routes `[ Update ]` through the pre-download risk gate
* [ ] All 3 named M5b exit tests pass offline: `plugin_manager_install_reject_zipslip`, `plugin_manager_github_redirect_atomic`, `plugin_manager_hot_uninstall_active_layer`
* [ ] All local gates clean: `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --workspace`, `cfg_and_abi_gates`, `render_loop_alloc`, `ui_boundary_scan`, `python3 scripts/check-docs.py --strict`, `rayloc scan --staged`
