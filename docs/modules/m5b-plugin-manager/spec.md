---
type: spec
summary: Implementation specification for M5b — Plugin Manager modal (Marketplace, GitHub, Installed), standalone and multi-plugin GitHub main/master installer with checkbox selection, archive safety and .staging/ lint gate, safe hot-uninstall, and extensible PluginCatalogProvider architecture for future Marketplace API
status: drafting
date: 2026-12-24
---

# Spec: M5b — Plugin Manager & Extensible Catalog Architecture (`greencam-plugin`, `greencam-ui`)

**Milestone:** M5b in [`../../design/06-roadmap.md`](../../design/06-roadmap.md) §3 (scheduled after M6, label preserved).
**Owner crates:** `greencam-plugin` (additive `catalog` + `manager` modules & `PluginRegistry` hot-load/remove methods) + minimal additive seams in `greencam-gpu` (off-hot-path shader unregister) and `greencam-ui` (`app/` state + `frontend/egui` `Plugin Manager` modal & `main.rs` dual plugin dir discovery).
**Upstream authority:** [`../../greencam_architecture_design_document.md`](../../greencam_architecture_design_document.md) (§3 Stage 3, §4, §6, §7, §10 AM-4, AM-21, AM-27, AM-29, AM-30, AM-32, AM-35), [`../../design/00-component-map.md`](../../design/00-component-map.md) (§1–§3), [`../../design/03-control-plane.md`](../../design/03-control-plane.md) (§2, §6, §7, §12), [`../../design/05-ui-and-virtual-camera.md`](../../design/05-ui-and-virtual-camera.md) (§3, §7, §8, §10), [`../../../AGENTS.md`](../../../AGENTS.md).
**Companion specs:** [`ui-ux.md`](ui-ux.md) (Lean UX & 3-tab modal UX), [`plan.md`](plan.md) (dependency-ordered parallel TDD implementation plan), [`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) (standalone & multi-plugin repository specification and first developer guide).

This specification is **implementation-ready** for downstream coding agents. It builds on completed **M0–M6**, preserves every frozen crate boundary and ABI contract, keeps the runtime plugin sandbox 100% network-blind, introduces zero GPL/AGPL dependencies, and alters no §5 render budget (`AM-11`).

---

## 1. Objective & Scope

### Objective

Deliver GreenCam's **Plugin Manager (`M5b`)** so users can safely install community `.gcplug` packages from public GitHub URLs and hot-uninstall them without restarting the app or dropping video frames, while laying down a clean, provider-driven catalog architecture ready to plug in the **Marketplace API** later:

1. **Public GitHub URL Installation (Active in M5b):**
   * Accepts public HTTPS GitHub repository URLs (`https://github.com/<owner>/<repo>`, plus optional `/tree/main` or `/tree/master`). Downloads the `main` branch archive (`archive/refs/heads/main.zip`), automatically falling back to `master` (`archive/refs/heads/master.zip`) on HTTP `404` — requiring zero GitHub API calls and avoiding unauthenticated API rate limits. (Exact pinned release tags/assets are deferred to a follow-up increment while preserving `resolved_ref` in `installed.toml`.)
   * Enforces an explicit **pre-download unverified-plugin warning** (GreenCam cannot verify the plugin; user must check the repository and accept risk before any network download starts).
   * Once the user acknowledges the risk and clicks **`Download & Install`**, streams the archive on a dedicated background worker thread (`ureq` + `rustls` + `zip` + `sha2`), extracts into `<user_plugins_dir>/.staging/<job_id>/` with strict zip-slip, symlink, and size caps (**32 MiB compressed / 64 MiB uncompressed / 512 entries / 32 plugins**), discovers **standalone** (1 plugin) or **multi-plugin** (`2..=32` plugins per [`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) §2) packages, and runs full `manifest.toml` + `api_version` + `naga` WGSL loop-lint validation. Each discovered plugin id is namespaced host-side as `<owner>-<repo>-<internal_id>` (lowercased, `<= 128` chars, staged manifest rewritten — §6.3B) so the same internal id from different repositories installs side-by-side instead of overwriting.
   * For a **standalone repo (1 plugin)** (or a single-plugin `[Update]` targeting a recorded `subpath`), **automatically completes** the atomic move into `<user_plugins_dir>/<id>.gcplug/` + `installed.toml` update (`trusted = false`) + live hot-load. For a **multi-plugin repo (`2..=32` plugins)**, emits `SelectRepoPlugins` so the user ticks which plugins to install (`confirm_repo_selection` moves only the chosen plugins and cleans `.staging/`, or `discard_repo_selection` cleans `.staging/`).
   * *Approved M5b scope rulings (recorded vs `03` §12 / AM-35):* (1) M5b targets public `main`/`master` branch archives first (pinned release tags/versions land later); (2) standalone repos auto-complete once `.staging/` validation passes after the mandatory pre-download risk acknowledgment, while multi-plugin repos present a checkbox picker for user selection. Every archive, allowlist, `.staging/` lint, `trusted = false`, and network-blind sandbox invariant remains enforced without exception.
2. **Detailed Plugin Metadata & Live Hot-Load / Safe Hot-Uninstall:**
   * Adds optional backwards-compatible display fields (`name`, `publisher`, `description`, `released_at`, `icon`, `homepage`) to `PluginManifest` so every plugin renders richly in the modal's detailed list.
   * Hot-loads newly installed plugins directly into `PluginRegistry` and `RenderEngine` (zero app restart).
   * Provides on-demand **`[Check Updates]`** on the `Installed` tab: checks installed GitHub plugins (`<= 2` concurrent requests to avoid throttling) by comparing their recorded commit SHA against the latest `main`/`master` head commit.
   * Hot-uninstalls user-installed plugins safely: strips active `LayerInstance`s from `PipelineConfig` → waits 1 frame boundary so GPU pipelines/textures and AI `requires[]` refcounts release cleanly → drops shader & cached assets → deletes directory and updates `installed.toml` (Windows file-handle safe, **0 dropped frames**).
3. **Extensible Multi-Source Catalog Architecture (Code Preparation for Marketplace):**
   * Introduces a source-agnostic `PluginListing` DTO, tagged `PluginSource` lockfile enum, paginated `CatalogQuery` / `CatalogPage`, `PluginCatalogProvider` trait, and `CatalogRegistry`.
   * Ships `GitHubDirectProvider` active (`Unverified`), plus a compile-checked, unit-tested **`MarketplaceProvider`** REST v1 contract adapter (`Verified`, disabled by default in M5b) ready to wire to the Marketplace backend API later with **zero UI redesign and zero installer/lockfile rewrites**.
4. **3-Tab `Plugin Manager` Popup Modal (`greencam-ui`):**
   * Mirrors M6's `AI Model Manager` `egui::Modal` shell with 3 tabs in fixed order (**`Marketplace | GitHub | Installed`**, opening on `Marketplace` by default), reusable detailed list cards (`Verified` for Marketplace, `Unverified` for GitHub, `Bundled` for first-party), live progress/logs, inline two-step uninstall confirmation, and WCAG 2.1 AA / `StringTable` compliance.

### Explicitly Out of Scope for M5b (Do NOT Implement)

* **Pinned GitHub Release tags/assets & arbitrary branch selection:** Deferred to a follow-up increment; M5b supports public `main` / `master` branches while keeping `resolved_ref` and `ResolvedArtifact` ready for tagged releases later.
* **Live Marketplace HTTP client or backend service:** `MarketplaceProvider` defines the typed v1 REST contract, config, and untrusted-boundary DTO validator only; the `Marketplace` tab shows **Coming Soon** and makes zero network requests in M5b.
* **GitHub Topics browsing / directory scraping:** Explicitly excluded — discovery belongs exclusively in the `Marketplace` tab, while `GitHub` is a direct repository URL installer only.
* **Private GitHub repositories / OAuth / Personal Access Tokens:** Public HTTPS repositories only.
* **Cryptographic plugin signing & trust root (`03` OPEN-7, post-1.0):** `manifest.trusted` stays strictly host-derived (`false` for all GitHub/community installs). `installed.toml` reserves `signature: Option<String>` for forward compatibility.
* **Tier-2 `wasmi` plugin execution (`M7`, v2.1):** Packages declaring `wasm = "..."` still fail staging validation with `RejectionReason::Tier2Unavailable` and are never installed into `plugins/` in M5b.

---

## 2. Tech Stack, Dependency Audit & Crate Boundaries

### Strict Crate Dependency Graph (FROZEN, `00-component-map.md` §3, `AM-29`, `AM-35`)

* `greencam-plugin` depends **only** on `greencam-core` within the workspace — **never** `greencam-io`, `greencam-ai`, `greencam-gpu`, or `greencam-ui`. Zero `wgpu` types, zero `#[cfg(target_os)]` (`cfg_scan_only_greencam_io` enforced).
* **Network-blind runtime invariant (`03` §6, `AM-35`):** `greencam-plugin::host::{PluginHost, PluginRegistry}` never imports `ureq`, `rustls`, or any catalog/HTTP type. Network code is confined strictly to `greencam-plugin::catalog` and `greencam-plugin::manager` (off-hot-path background threads only).
* `greencam-gpu` depends only on `greencam-core`; it gains an off-hot-path `unregister_plugin_shader` method with zero hot-loop impact (`render_loop_alloc` enforced).
* `greencam-ui` wires `{core, io, ai, plugin, gpu}`; `app/` and `surface/` remain 100% `egui`/`winit`/`rfd`-free (`ui_boundary_scan` enforced).

### Dependencies (`crates/greencam-plugin/Cargo.toml`)

| Dependency | Version / Features | License | MSRV | Lockfile Status & Justification |
| :--- | :--- | :--- | :--- | :--- |
| `greencam-core` | workspace path | Apache-2.0 | `1.92` | Existing workspace edge |
| `serde`, `toml`, `naga` | existing | MIT OR Apache-2.0 | `≤ 1.92` | Already direct deps of `greencam-plugin` |
| `ureq` | `"3"`, `default-features = false`, `features = ["rustls"]` | MIT OR Apache-2.0 | `≤ 1.92` | **Already locked (`3.6.0` via `greencam-ai`)** — 0 new transitive crates; sync HTTPS without `tokio` or OpenSSL (`AM-35`) |
| `sha2` | `"0.10"` | MIT OR Apache-2.0 | `≤ 1.92` | **Already locked (`0.10.9` via `greencam-ai`)** — streaming SHA-256 digest of downloaded archives |
| `directories` | `"6"` | MIT OR Apache-2.0 | `≤ 1.92` | **Already locked (`6.0.0` via `greencam-ai`/`greencam-ui`)** — OS user data dir (`<data_local_dir>/plugins`) |
| `serde_json` | `"1"` | MIT OR Apache-2.0 | `≤ 1.92` | **Already locked (`1.0.157`)** — Marketplace API JSON DTO deserialization (`MarketplaceProvider`) |
| `zip` | `"9.0.5"`, `default-features = false`, `features = ["deflate-flate2"]` | MIT | `≤ 1.92` (`1.88–1.89`) | **1 new pure-Rust crate** (reuses locked `flate2 1.1.11`); zero C/C++, zero GPL/AGPL; **must be `>= 9.0.5`** to clear late-2026 RUSTSEC advisories (`RUSTSEC-2026-0367/0368/0369/0545/0546/0547/0548`, including header consistency); never call `ZipArchive::extract()` directly |

* **License gate:** Task 1 runs `cargo fetch` and audits `Cargo.lock` to verify zero GPL/AGPL crates enter the dependency graph (`AGENTS.md`).
* **Offline tests:** Mock HTTP/redirect tests in `crates/greencam-plugin/tests/` use `std::net::TcpListener` (`ponytail` — 0 new dev deps, matching M6's `model_manager_download_verify.rs`).

---

## 3. End-to-End Architecture & Threading Model

```text
┌──────────────────────────────────────────────────────────────────────────────────────────┐
│ UI / RENDER THREAD (`greencam-ui` + `greencam-gpu` — Single GPU Submitter, AM-29)        │
│                                                                                          │
│  [Plugin Manager Modal (`modals.rs`)]  (3 tabs: Marketplace | GitHub | Installed)        │
│    │ emits UiCommand / PanelIntent (pure presentation, zero fs/net calls)                │
│    ▼                                                                                     │
│  [AppController (`app/controller.rs`)]                                                   │
│    ├─► Pre-download risk warning state (0 network calls before user confirms)            │
│    ├─► On Hot-Uninstall: strips active LayerInstances -> publishes new PipelineConfig    │
│    └─► Dispatches AppEffect -> PipelinePort::plugin_manager_action(...)                  │
│    ▼                                                                                     │
│  [PipelineSession (`app/pipeline.rs`)]                                                   │
│    ├─► Polls PluginManager::drain_events() (non-blocking mpsc::try_recv)                 │
│    ├─► On Installed: PluginRegistry::insert_package() + RenderEngine::register_filter... │
│    └─► On UninstallPending: waits 1 render tick -> RenderEngine::unregister_plugin...    │
│        + TextureManager evict + PluginRegistry::remove() -> finalize_uninstall()         │
│                                                                                          │
│  [PluginHost (`greencam-plugin::host`)]  ── 100% NETWORK-BLIND, ZERO ALLOC HOT LOOP      │
└───────────────────────────────┬──────────────────────────────────────────▲───────────────┘
                                │ PluginManager commands                   │ PluginManagerEvent
                                │ (StartInstall, ConfirmSelection,         │ (Progress, Log,
                                │  DiscardSelection, Cancel, Uninstall)    │  Validating, SelectRepoPlugins,
                                ▼                                          │  Installed, Failed)
┌──────────────────────────────────────────────────────────────────────────┴───────────────┐
│ PLUGIN MANAGER BACKGROUND WORKER THREAD (`greencam-plugin::manager`)                     │
│                                                                                          │
│  [CatalogRegistry (`greencam-plugin::catalog`)]                                          │
│    ├─► MarketplaceProvider   (PREPARED: v1 REST /v1/plugins contract stub; Verified)     │
│    └─► GitHubDirectProvider  (ACTIVE M5b: public repo URL -> main / master zip archive)  │
│                                                                                          │
│  [Installer Pipeline (`manager/archive.rs` + `manager/mod.rs`)]                          │
│    1. Strict HTTPS port-443 + host allowlist (re-checked across <= 5 manual redirects)   │
│       (tries refs/heads/main.zip, falls back to refs/heads/master.zip on 404)            │
│    2. Stream to .staging/<job>.zip.part (<= 32 MiB cap, streaming Sha256, cancelable)     │
│    3. Safe zip extract to .staging/<job>.extracted (no symlinks/zip-slip, <= 64 MiB,     │
│       <= 512 entries) -> discover 1..=32 manifests (standalone or multi-plugin pack)     │
│    4. Full PluginRegistry::load_package() on each discovered package (api_version,       │
│       schema, naga WGSL loop lint, bundled-ID collision guard)                           │
│    5. Standalone (1 plugin) or targeted [Update] -> auto-complete atomic move;           │
│       Multi-plugin (2..=32) -> emit SelectRepoPlugins -> move user-ticked plugins only   │
│       + atomic installed.toml lockfile write (tmp + sync_all + rename) -> emit Installed │
└──────────────────────────────────────────────────────────────────────────────────────────┘
```

### Why This Architecture Scales Cleanly to Marketplace

1. **Single UI DTO (`PluginListing`):** Both `Marketplace` and `Installed` render the exact same `PluginListing` struct via one shared `plugin_list_item` component. Neither `AppController` nor `modals.rs` parses raw Marketplace API responses.
2. **Provider Strategy (`PluginCatalogProvider`):** Fetching Marketplace listings and resolving downloads sit behind one trait registered in `CatalogRegistry`. Wiring the Marketplace API later is strictly additive inside `crates/greencam-plugin/src/catalog/marketplace.rs`.
3. **Immutable Installer & Lockfile Seam:** Whether a plugin comes from the `Marketplace` (`Verified`) or a pasted `GitHub` URL (`Unverified`), installation flows through the **exact same** `.staging/` archive validator, `naga` loop-lint gate, and tagged `installed.toml` lockfile.

---

## 4. Commands

All commands run from the workspace root:

```sh
# Format & lint gates
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings

# Compile-time decoupling, OS-blind & zero-alloc gates
cargo test -p greencam-core --test cfg_and_abi_gates
cargo test -p greencam-gpu --test render_loop_alloc
cargo test -p greencam-ui --no-default-features --test ui_boundary_scan

# Named M5b exit tests (100% offline, deterministic, all OS)
cargo test -p greencam-plugin --test plugin_manager_install_reject_zipslip
cargo test -p greencam-plugin --test plugin_manager_github_redirect_atomic
cargo test -p greencam-ui --no-default-features --test plugin_manager_hot_uninstall_active_layer

# Full workspace headless test suite
cargo test --workspace

# Launch desktop UI (opens Plugin Manager via "Manage Plugins" in Layer Rail)
cargo run -p greencam-ui --bin greencam -- --mock

# Doc & secret gates
python3 scripts/check-docs.py --strict
rayloc scan --staged
```

---

## 5. Project Structure

```text
crates/greencam-plugin/
├── Cargo.toml                                        # Add ureq (rustls), sha2, directories, serde_json, zip >=9.0.5 (deflate-flate2)
├── src/
│   ├── lib.rs                                        # Export catalog & manager modules alongside existing M4 exports
│   ├── manifest.rs                                   # Additive optional metadata: name, publisher, description, released_at, icon, homepage
│   ├── host.rs                                       # Additive PluginRegistry::insert_package(), remove(), package_dir(), is_bundled()
│   ├── catalog/
│   │   ├── mod.rs                                    # PluginListing, PluginSource, AllowedHost, CatalogQuery/Page, PluginCatalogProvider, CatalogRegistry
│   │   ├── github_direct.rs                          # ACTIVE M5b: public GitHub repo URL parser, main/master zipball resolution, host allowlist
│   │   └── marketplace.rs                            # PREPARED: MarketplaceProvider v1 REST /v1/plugins contract, DTOs, validator & config (disabled in M5b)
│   └── manager/
│       ├── mod.rs                                    # PluginManager worker, PluginManagerEvent (incl. SelectRepoPlugins), standalone auto-install, confirm/discard multi-plugin selection, cancel, finalize_uninstall
│       ├── lockfile.rs                               # InstalledPluginRecord & atomic InstalledPluginsLockfile (<user_plugins_dir>/installed.toml)
│       └── archive.rs                                # Streaming HTTPS (5-hop allowlist, 32 MiB cap, Sha256) + safe zip extract (64 MiB, 512 entries, 1..=32 standalone/multi-plugin discovery, zip-slip/symlink guard)
└── tests/
    ├── plugin_manager_install_reject_zipslip.rs      # Named M5b exit test: zip-slip, symlinks, drive prefixes, >32/64 MiB caps, bad WGSL/manifest cleanup
    └── plugin_manager_github_redirect_atomic.rs      # Named M5b exit test: mock HTTP/HTTPS redirect loop, allowlist, main->master fallback, auto-complete atomic install, installed.toml, trusted=false

crates/greencam-gpu/src/
├── compositor/mod.rs                                 # Additive LayerCompositor::unregister_plugin_shader(), tombstone Vec<Option<OverlayAsset>>, evict_overlay_asset_slot()
├── texture.rs                                        # Additive TextureManager::evict(&mut self, handle: &TextureHandle) -> bool (off hot path)
└── recovery.rs                                       # Additive RenderEngine::unregister_plugin_shader() & evict_overlay_asset() + generation-checked refresh_overlays()

crates/greencam-ui/src/
├── main.rs                                           # Append deduplicated PluginManager::default_plugins_dir() after bundled plugins dir when --plugins-dir is omitted
├── app/
│   ├── keys.rs                                       # Additive StrKey entries for Plugin Manager modal, 3 tabs, risk warning, completion summary, uninstall confirm
│   ├── i18n.rs                                       # English strings + formatters for all new StrKeys
│   ├── command.rs                                    # Additive PluginManagerTab, UiCommand variants (StartPluginInstall, ConfirmRepoPluginSelection, DiscardRepoPluginSelection, CancelPluginInstall, UninstallPlugin, CheckPluginUpdates, CancelPluginUpdateCheck)
│   ├── effect.rs                                     # Additive AppEffect variants forwarding plugin manager actions off frame tick
│   ├── port.rs                                       # Additive PluginManagerAction, PluginManagerView, PluginInstallPhase, PipelinePort::manifests() & default no-op methods
│   ├── view_model.rs                                 # Embed PluginManagerView + installed plugin listing projection
│   ├── controller.rs                                 # Additive unregister_manifest(), remove_layers_by_plugin() (clearing selected_layer), plugin manager command handlers
│   └── pipeline.rs                                   # Own PluginManager (injectable temp dir for tests), poll events, hot-load/upgrade shader replace, guarded 1-frame-drain hot-uninstall + GPU/asset eviction
├── frontend/egui/
│   ├── theme.rs                                      # Additive Icon::OpenExternal & Icon::ChevronRight + BG_SURFACE WCAG pair tests
│   ├── window.rs                                     # Dispatch AppEffect plugin-manager actions (matching M6 ModelManagerAction) & sync EguiFrontend.manifests on plugin revision bump
│   └── panels/
│       ├── modals.rs                                 # PluginManagerModalState, plugin_manager_modal (3 tabs), shared plugin_list_item + premultiplied icon texture cache (evicted on uninstall/upgrade)
│       ├── layer_stack.rs                            # Add "Manage Plugins" trigger in Plugin Picker header
│       ├── diagnostics.rs                            # Add "Manage Plugins" trigger in Diagnostics Plugins tab
│       └── mod.rs                                    # Wire PanelIntent::OpenPluginManager / ClosePluginManager + modal render slot
└── tests/
    └── plugin_manager_hot_uninstall_active_layer.rs  # Named M5b exit test: filter + 2 overlays + TDR refresh + AI matting refcount drop + upgrade shader replace + 0 dropped frames

plugins/
├── green-backdrop.gcplug/manifest.toml               # Optional additive display metadata (name, publisher, description, released_at)
├── virtual-background.gcplug/manifest.toml           # Optional additive display metadata
├── tint-color.gcplug/manifest.toml                   # Optional additive display metadata
└── image-sticker.gcplug/manifest.toml                # Optional additive display metadata
```

---

## 6. Detailed Module & Contract Specifications

### 6.1 Additive `PluginManifest` Display Metadata (`crates/greencam-plugin/src/manifest.rs`)

All new metadata fields carry `#[serde(default)]` so every M4/M6 manifest stays 100% valid without modification. `#[serde(deny_unknown_fields)]` and host-derived `#[serde(skip)] pub trusted: bool` remain untouched.

```rust
/// Maximum allowed file size for an optional manifest `icon` asset (`64 KiB`).
pub const MAX_ICON_BYTES: u64 = 64 * 1024;

// Additive optional fields on `PluginManifest`:
#[serde(default)]
pub name: Option<String>,        // 1..=64 visible UTF-8 chars, no control chars; fallback: humanize(&id)
#[serde(default)]
pub publisher: Option<String>,   // 1..=64 visible UTF-8 chars, no control chars
#[serde(default)]
pub description: Option<String>, // 1..=280 visible UTF-8 chars, no control chars (newlines normalized/rejected)
#[serde(default)]
pub released_at: Option<String>, // strict ASCII "YYYY-MM-DD" (calendar-validated)
#[serde(default)]
pub icon: Option<String>,        // package-relative path (PNG/JPEG only), validated by `resolve_package_path`
#[serde(default)]
pub homepage: Option<String>,    // optional "https://" URL, 1..=256 chars, no whitespace/control chars
```

* **Validation rules & ordering (in `validate_manifest` + `run_load_pipeline`):**
  * Metadata checks run **after** `validate_params` so M4's strict first-error ordering (`api_version` → `id`/`dir`/`version` → `wasm` → `requires` → `limits` → `shaders` → `assets` → `params`) stays 100% intact.
  * `name`, `publisher`, `description`: if `Some(s)`, reject empty/whitespace-only, length above cap, or any ASCII control char (`c.is_control()`).
  * `released_at`: if `Some(s)`, require exact 10-byte `YYYY-MM-DD` with real Gregorian calendar validation (days per month + leap-year February; rejects `2026-02-31` and `2026-04-31`).
  * `icon`: if `Some(rel)`, must have `.png`, `.jpg`, or `.jpeg` lowercase extension, must pass `resolve_package_path(pkg_root, rel)`, and file size must be `1..=MAX_ICON_BYTES` (`64 KiB`) — checked in `run_load_pipeline` alongside asset size checks.
  * `homepage`: if `Some(url)`, must start with `"https://"`, length `<= 256`, no whitespace/control chars.

---

### 6.2 Extensible Multi-Source Catalog Architecture (`crates/greencam-plugin/src/catalog/`)

#### A. Source-Agnostic Domain Types (`catalog/mod.rs`)

```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllowedHost {
    GitHub,
    GitLab,
}

/// Extensible provenance recorded in `installed.toml` (`03` §12, AM-35).
/// Tagged on `kind` so future sources add variants without breaking existing lockfiles.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginSource {
    LocalPath {
        path: PathBuf,
    },
    GitHost {
        host: AllowedHost,
        repo: String,         // "owner/repo" — also the GitHub id namespace prefix (§6.3B)
        #[serde(default)]
        subpath: Option<String>, // None for root standalone; Some("plugins/<id>.gcplug") or Some("<id>.gcplug") for folder/multi-plugin packages
        resolved_ref: String, // "refs/heads/main" | "refs/heads/master" in M5b (or pinned tag later)
        #[serde(default)]
        resolved_commit: Option<String>, // 40-char lowercase hex commit SHA recorded at install time
        asset_url: String,    // exact HTTPS archive URL downloaded
        sha256: String,       // 64 lowercase hex chars
    },
    /// Prepared for the future Marketplace backend API (`Verified`).
    Marketplace {
        endpoint: String,
        listing_id: String,
        channel: String, // e.g. "stable"
        resolved_version: String,
        download_url: String,
        sha256: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Installed,
    Marketplace,
    GitHubDirect,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationBadge {
    Bundled,
    VerifiedMarketplace, // plugins installed from Marketplace ("Verified")
    UnverifiedCommunity, // plugins installed from GitHub ("Unverified")
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum PluginIconRef {
    LocalFile(PathBuf),
    RemoteHttps(String), // reserved for future Marketplace catalog icons
}

/// Unified detailed plugin item rendered by all 3 modal tabs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PluginListing {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub released_at: Option<String>,
    pub description: String,
    pub icon: Option<PluginIconRef>,
    pub homepage_url: Option<String>,
    pub source: PluginSource,
    pub requires: Vec<String>,
    pub tier: PluginTier,
    pub verification: VerificationBadge,
    pub sha256_prefix: Option<String>,
}
```

#### B. Provider Strategy Trait & Pagination Contract (`api-and-interface-design`)

```rust
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CatalogSort {
    #[default]
    Popular,
    RecentlyUpdated,
    NameAsc,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogQuery {
    pub search: Option<String>,
    pub capability: Option<String>,
    pub sort: CatalogSort,
    pub page: u32,      // 1-based
    pub page_size: u32, // clamped 1..=50 (default 20)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatalogPage {
    pub items: Vec<PluginListing>,
    pub page: u32,
    pub page_size: u32,
    pub total_items: Option<u64>,
    pub has_next_page: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ProviderCapabilities {
    pub supports_listing: bool,
    pub supports_search: bool,
    pub supports_direct_url: bool,
    pub supports_signature_verification: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InstallTarget {
    DirectUrl(String),
    CatalogListing { provider: ProviderKind, listing_id: String, version: Option<String> },
}

/// Output of `resolve_install` before archive bytes are downloaded.
/// `candidates` holds ordered `(resolved_ref, archive_url)` pairs to attempt (in M5b:
/// `main` then `master` fallback for bare repo URLs; future pinned releases carry 1 exact URL).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedArtifact {
    pub host: AllowedHost,
    pub repo: String,
    pub candidates: Vec<(String, String)>,
    pub released_at: Option<String>,
    pub expected_sha256: Option<String>,
    pub signature: Option<String>,
    pub homepage_url: String,
    pub source_kind: ProviderKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateStatus {
    UpToDate,
    UpdateAvailable {
        latest_ref: String,
        latest_commit: Option<String>,
        latest_version: Option<String>,
    },
}

pub trait PluginCatalogProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn display_name(&self) -> &'static str;
    fn capabilities(&self) -> ProviderCapabilities;
    fn list(&self, query: &CatalogQuery) -> Result<CatalogPage, PluginManagerError>;
    fn resolve_install(&self, target: &InstallTarget) -> Result<ResolvedArtifact, PluginManagerError>;
    fn check_update(&self, source: &PluginSource) -> Result<UpdateStatus, PluginManagerError>;
}
```

`CatalogRegistry` owns `Vec<Box<dyn PluginCatalogProvider>>`, exposes `provider(kind)`, `list(kind, query)`, and `resolve_install(target)` — decoupling callers from concrete HTTP providers.

#### C. `GitHubDirectProvider` — Active M5b Provider (`catalog/github_direct.rs`)

1. **Strict URL Parser (`parse_public_github_url(raw: &str)`):**
   * Requires `https://` (no `http://` in production; `allow_http_for_test` allows loopback HTTP in offline tests only), no credentials (`user:pass@`), no query secrets, no `..` path segments.
   * Accepts public GitHub repository URLs:
     * **Bare Repo URL:** `https://github.com/<owner>/<repo>` (strips optional trailing `/` or `.git`) → produces ordered candidate archives:
       1. `("refs/heads/main", "https://github.com/<owner>/<repo>/archive/refs/heads/main.zip")`
       2. `("refs/heads/master", "https://github.com/<owner>/<repo>/archive/refs/heads/master.zip")`
     * **Explicit `main` or `master` branch URL:** `https://github.com/<owner>/<repo>/tree/main` or `https://github.com/<owner>/<repo>/tree/master` (or direct `/archive/refs/heads/{main,master}.zip`) → targets that single branch only.
   * **Zero GitHub API rate-limit exposure:** GitHub's archive URLs redirect (`302`) directly to `codeload.github.com/<owner>/<repo>/zip/refs/heads/<branch>` without consuming the 60 req/hr unauthenticated GitHub REST API quota.
   * **Commit-SHA lookup & update checks (`fetch_branch_head_sha`):** Uses Git Smart HTTP `GET https://github.com/<owner>/<repo>.git/info/refs?service=git-upload-pack` (already on `github.com` HTTPS port-443 allowlist, bounded `64 KiB` response cap, strict pkt-line parser) to read the 40-char commit SHA for `refs/heads/main` / `refs/heads/master` with zero `api.github.com` quota cost. Recorded into `PluginSource::GitHost.resolved_commit` at install time and compared in `check_update()`.
   * **Actionable Errors:**
     * `404` on both `main` and `master` → *"Repository not found, private, or has neither a `main` nor `master` branch (only public GitHub repositories are supported)."*
     * Release/tag URLs (`/releases/tag/...`, `/releases/download/...`) or non-`main`/`master` branch URLs → clear message explaining M5b downloads `main`/`master` and pinned release support arrives in a later update (while `ResolvedArtifact` and `PluginSource::GitHost` are already structured to accept pinned tags with zero breaking change).
2. **HTTPS Host Allowlist (Port 443 Only, Scoped per `AllowedHost`, Enforced on Every Redirect Hop `<= 5`):**
   * For `AllowedHost::GitHub`: exact lowercase ASCII host in `{ "github.com", "codeload.github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com" }` (never cross-host to `gitlab.com` or `api.github.com` during a GitHub archive download).
   * Reject IPv6 literals, non-443 ports, trailing-dot hostnames (`github.com.`), userinfo (`user@host`), CR/LF, fragments in `Location`, and HTTP downgrades (test mode allows loopback `127.0.0.1` / `::1` only).
   * Uses `ureq 3.6`'s exact manual redirect config: `ureq::Agent::config_builder().max_redirects(0).max_redirects_will_error(false).http_status_as_error(false).timeout_connect(...).timeout_per_read(...).build().new_agent()` (reusing `greencam-ai/src/manager.rs`'s proven redirect loop).

#### D. Prepared Marketplace Provider Architecture (Disabled in M5b — Zero Network Calls)

**`MarketplaceProvider` (`catalog/marketplace.rs` — Versioned REST v1 Contract):**
* Configured via `MarketplaceConfig { base_url: Option<String>, api_version: u32, enabled: bool }` (defaults to `enabled: false`, `api_version: 1`, `base_url: None` in M5b).
* Freezes a clean, contract-first v1 REST surface (`api-and-interface-design` compliant: plural nouns, pagination, uniform error envelope, additive optional fields, strict untrusted-boundary validation):
  * `GET {base_url}/v1/plugins?q=&capability=&sort=&page=&pageSize=` → `MarketplaceListResponse { data: Vec<MarketplacePluginDto>, pagination: MarketplacePaginationDto }`
  * `GET {base_url}/v1/plugins/{id}` → `MarketplacePluginDetailDto`
  * `GET {base_url}/v1/plugins/{id}/releases/{version}` → `MarketplaceReleaseDto { version, api_version, released_at, download_url, sha256, signature, size_bytes }`
  * Uniform error body: `MarketplaceErrorEnvelope { error: { code: String, message: String } }`
* Pure DTO boundary validator `validate_marketplace_dto(&dto, endpoint) -> Result<PluginListing, PluginManagerError>` maps validated entries into `PluginListing` with `verification: VerificationBadge::VerifiedMarketplace`, enforcing untrusted-data boundary checks (valid plugin `id`, `release.api_version == HOST_API_VERSION`, `size_bytes <= MAX_ARCHIVE_BYTES`, HTTPS port-443 `download_url` with no userinfo/fragment, 64-hex lowercase `sha256`, bounded UTF-8 lengths, no control chars) and unit-tested offline in M5b.
* Reserves `signature: Option<String>` on `MarketplaceReleaseDto` so post-1.0 cryptographic verification (`03` OPEN-7) plugs in with zero API breaking changes.
* When `enabled == false`: `capabilities().supports_listing == false`; `list()` and `resolve_install()` return `Err(PluginManagerError::ProviderNotEnabled(ProviderKind::Marketplace))`, and the UI renders **Coming Soon** with zero network requests.
* Adding live Marketplace support later requires only implementing the `ureq` calls inside `MarketplaceProvider` and enabling `MarketplaceConfig` — zero changes to modal layout, `PluginListItem`, `installed.toml`, or the `.staging/` installer pipeline.

---

### 6.3 Background Installer, Archive Safety & Lockfile (`crates/greencam-plugin/src/manager/`)

#### A. Storage & Atomic Lockfile (`manager/lockfile.rs`)

* **Default user plugins directory:** `ProjectDirs::from("", "", "GreenCam").data_local_dir().join("plugins")` (`$XDG_DATA_HOME/greencam/plugins/`, `~/Library/Application Support/greencam/plugins/`, `%LOCALAPPDATA%\greencam\plugins\`).
* **Lockfile (`<user_plugins_dir>/installed.toml`):**
  ```rust
  #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
  pub struct InstalledPluginRecord {
      pub id: String,
      pub version: String,
      pub name: Option<String>,
      pub publisher: Option<String>,
      pub released_at: Option<String>,
      pub description: Option<String>,
      /// Single source of truth for provenance (`resolved_ref`/`resolved_version` & `sha256`).
      pub source: PluginSource,
      pub signature: Option<String>, // always None in v2.0; reserved for post-1.0 signing
      pub installed_at: String,      // UTC YYYY-MM-DD
  }
  ```
  Helper accessors `record.sha256() -> Option<&str>` and `record.resolved_ref() -> Option<&str>` read directly from `record.source` so lockfile fields cannot drift.
* Atomic persistence (`installed.toml.tmp` → `write_all` + `sync_all` → `rename`, symlink-rejected — exact pattern proven in `greencam-ai/src/manager.rs`).

#### B. Safe Archive Streaming & Extraction (`manager/archive.rs`)

| Safety Rule | Constant / Enforcement |
| :--- | :--- |
| Compressed archive ceiling | `MAX_ARCHIVE_BYTES = 32 * 1024 * 1024` (`32 MiB`) — enforced mid-stream while downloading and before opening zip |
| Uncompressed total ceiling | `MAX_UNCOMPRESSED_BYTES = 64 * 1024 * 1024` (`64 MiB`) — enforced via bounded `entry.take(remaining + 1)` reads (never `read_to_end`, blocking spoofed central-directory zip bombs) |
| Entry count ceiling | `MAX_ARCHIVE_ENTRIES = 512` (supports multi-plugin packs cleanly while capping inode exhaustion) |
| Plugins per repository ceiling | `MAX_REPO_PLUGINS = 32` |
| Redirect limit & allowlist | Manual `ureq 3.6` redirect loop (`max_redirects(0)`, `MAX_REDIRECT_HOPS = 5`), re-validating HTTPS port 443 + host-scoped allowlist on every `Location` header |
| Path, mode & collision guard | Never call `ZipArchive::extract()`; use `ZipFile::enclosed_name()` + `ZipFile::unix_mode()`. Allow ONLY `mode & 0o170000 ∈ {0, 0o100000, 0o040000}` (rejecting symlinks, FIFOs, sockets, devices, and stripping all SUID/SGID/permission bits). Reject absolute paths, `..`, `\`, `:`, NUL bytes, Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`), duplicate entries, and case-insensitive path collisions BEFORE writing any byte to disk |
| Package discovery & normalization | Strips the single GitHub wrapper directory (`<repo>-<branch>/`) if all entries share one top-level folder, then scans the **entire** extracted tree for `manifest.toml` per [`../../plugin-developer-guide.md`](../../plugin-developer-guide.md) §2.3: **(1) Root standalone:** if `manifest.toml` exists at root, reject any nested `manifest.toml` anywhere in the archive and re-root into `.staging/<job_id>/<id>.gcplug/` (`subpath = None`); **(2) Folder / multi-plugin pack:** otherwise accept `manifest.toml` **only** at depth-1 `<id>[.gcplug]/manifest.toml` or depth-2 `plugins/<id>[.gcplug]/manifest.toml` (reject any `manifest.toml` at depth `>= 3` or outside `plugins/`, reject `0` or `> 32` manifests, reject duplicate `id`s within the repo, and record normalized `subpath`). Each discovered package is validated via `PluginRegistry::load_package()` (full schema + `api_version` + `requires[]` + `naga` loop lint + asset/icon caps). |
| GitHub id namespacing (host-applied) | For **GitHub-direct installs only**, the installer derives `namespaced_id = lowercase(owner) + "-" + lowercase(repo) + "-" + internal_id` from the resolved repo and **rewrites the staged copy's `manifest.toml` `id`** before `PluginRegistry::load_package()`; the namespaced id names the `.staging`/installed directory, `DiscoveredPackage.id`, and the `installed.toml` record. If the manifest `id` already starts with `<owner>-<repo>-`, the rewrite is skipped (no double prefix). The within-repo duplicate-id rejection and the bundled-collision guard run on the namespaced id (bundled ids carry exactly one hyphen, so a collision is structurally impossible — the explicit guard stays). Composites over the raised `128`-char id cap are rejected with an actionable error. Bundled and `LocalPath` plugins keep flat ids. Two developers can never collide: the same internal id from different repos installs side-by-side, the source repo's manifest is never touched, and `[Check Updates]` keeps tracking `source.repo` unchanged. |
| Bundled collision guard | Rejects installing any plugin whose `id` matches a read-only bundled plugin (`bundled_ids` set) so community packages can never shadow bundled first-party plugins. In a multi-plugin repo, colliding or invalid siblings are marked non-selectable with their error reason rather than blocking valid siblings (unless all candidates fail). |

#### C. `PluginManager` Worker & Auto-Complete Install Lifecycle (`manager/mod.rs`)

```rust
/// Maximum concurrent upstream update-check requests (prevents GitHub throttling).
pub const MAX_UPDATE_CHECK_CONCURRENCY: usize = 2;

/// Validated (or rejected) candidate discovered inside a multi-plugin repository archive.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepoPluginCandidate {
    pub id: String,
    pub subpath: String,
    pub result: Result<PluginListing, String>, // Err(reason) for invalid or bundled-colliding siblings
    pub previous_version: Option<String>,      // Some(v) if already installed in user plugins dir
}

pub enum PluginManagerEvent {
    Progress { job_id: u64, downloaded_bytes: u64, total_bytes: u64 },
    Validating { job_id: u64 },
    SelectRepoPlugins {
        job_id: u64,
        repo: String,
        resolved_ref: String,
        resolved_commit: Option<String>,
        candidates: Vec<RepoPluginCandidate>,
    },
    Installing { job_id: u64 },
    Log { job_id: u64, line: String },
    Installed {
        job_id: u64,
        record: InstalledPluginRecord,
        listing: PluginListing,
        package_dir: PathBuf,
        previous_version: Option<String>,
        remaining_in_batch: usize, // 0 for standalone or final selected plugin in a batch
    },
    Cancelled { job_id: u64 },
    Failed { job_id: u64, error: String },
    UpdateCheckProgress { completed: usize, total: usize },
    UpdateCheckItem { plugin_id: String, result: Result<UpdateStatus, String> },
    UpdateCheckFinished { rate_limited: bool },
}
```

* `PluginManager::new(plugins_dir, bundled_ids)` / `PluginManager::new_for_test(plugins_dir, bundled_ids)` (permits loopback HTTP for offline tests).
* `start_install_from_url(&mut self, raw_url: String, target_subpath: Option<String>) -> Result<u64, PluginManagerError>`: invoked strictly **after** the user acknowledges the pre-download risk warning in the UI. Validates URL via `GitHubDirectProvider::resolve_install`, spawns background thread (`gc-plug-dl-<job_id>`), fetches the branch head commit SHA (`info/refs`, best-effort) + downloads `main` (falling back to `master` on `404`), extracts into `.staging/<job_id>/`, verifies archive caps & zip-slip/symlinks, discovers `1..=32` packages, namespaces each package id host-side per §6.3B (rewriting the staged manifest), and runs `PluginRegistry::load_package()` + bundled-ID collision guard on each:
  * **Standalone repo (1 package) or targeted `[Update]` (`target_subpath.is_some()`):** **automatically completes** the atomic move `.staging/<job_id>/<id>.gcplug` → `<plugins_dir>/<id>.gcplug` (backup-swapping via `.staging/<job_id>.bak` on upgrade and rolling back on failure) + atomic `installed.toml` rewrite + deletes `.staging/<job_id>/` + emits `PluginManagerEvent::Installed { remaining_in_batch: 0, .. }`.
  * **Multi-plugin repo (`2..=32` packages, `target_subpath.is_none()`):** if 0 candidates are valid, deletes `.staging/<job_id>/` and emits `Failed`. Otherwise holds `.staging/<job_id>/` in a `PendingRepoSelection` map and emits `PluginManagerEvent::SelectRepoPlugins { job_id, repo, resolved_ref, resolved_commit, candidates }`.
* `confirm_repo_selection(&mut self, job_id: u64, selected_ids: Vec<String>) -> Result<(), PluginManagerError>`: looks up the pending staged selection for `job_id`, validates every selected `id` is a valid candidate (rejecting empty selections), atomically installs each chosen package into `<plugins_dir>/<id>.gcplug/` (with backup-swap on upgrade) + atomic `installed.toml` upsert (recording `subpath = Some(...)`), emits `PluginManagerEvent::Installed` per plugin with accurate `remaining_in_batch`, and unconditionally deletes `.staging/<job_id>/`.
* `discard_repo_selection(&mut self, job_id: u64)`: removes the pending staged selection for `job_id`, deletes `.staging/<job_id>/`, and emits `PluginManagerEvent::Cancelled { job_id }`.
* `start_check_updates(&mut self) -> Result<usize, PluginManagerError>` & `cancel_check_updates(&self)`: reads `installed.toml`, skips `LocalPath`/bundled plugins, **deduplicates upstream `info/refs` requests by `repo`** (so multiple plugins installed from the same multi-plugin pack share 1 HTTP request and fan out per-plugin `UpdateCheckItem` results), and checks remote repos with at most **`MAX_UPDATE_CHECK_CONCURRENCY = 2`** in-flight workers at a time. On HTTP `429`/`403` rate limit, stops the remaining queue and emits `UpdateCheckFinished { rate_limited: true }`.
* On cancellation, validation/network error, or `Drop`: unconditionally deletes any leftover `.staging/<job_id>*` artifacts (including any unconfirmed `PendingRepoSelection` directories) and joins worker threads cleanly.
* `finalize_uninstall(&mut self, plugin_id: &str) -> Result<(), PluginManagerError>`: called strictly **after** the render thread has completed 1 frame without `plugin_id` and dropped its GPU resources; validates `plugin_id`, rejects symlinks, removes `<plugins_dir>/<plugin_id>.gcplug` (or `<plugin_id>`), and atomically removes the entry from `installed.toml`.

---

### 6.4 Runtime Hot-Load & Safe Hot-Uninstall Seams (`greencam-plugin` & `greencam-gpu`)

1. **`PluginRegistry` additive methods (`crates/greencam-plugin/src/host.rs`):**
   * `pub fn insert_package(&mut self, pkg_dir: &Path) -> Result<&LoadedPlugin, RejectionReason>`: runs `run_load_pipeline(pkg_dir)` off the hot path; on upgrade, **upserts** (replaces in-place) both the `RegistryEntry` and `PluginDiagnostics` row for `id` (never pushing duplicate diagnostics rows), recording canonical `package_dir: PathBuf`.
   * `pub fn remove(&mut self, plugin_id: &str) -> bool`: removes the entry and diagnostics for `plugin_id` (no-op returning `false` if absent).
   * `pub fn package_dir(&self, plugin_id: &str) -> Option<&Path>`: returns the canonical directory of a loaded plugin (used to resolve `manifest.icon` and distinguish bundled vs user-installed plugins).
2. **`greencam-gpu` off-hot-path shader & tombstone overlay-asset release (TDR-safe!):**
   * `LayerCompositor::unregister_plugin_shader(&mut self, plugin_id: &str) -> bool` (`crates/greencam-gpu/src/compositor/mod.rs`): removes matching `PluginEntry` from `self.plugins` (dropping `RenderPipeline`, `uniform_ring`, and `filter_bind_groups`) — never called inside `frame_loop.rs`.
   * **Tombstone overlay slots:** Change `LayerCompositor::overlay_assets` from `Vec<OverlayAsset>` to `Vec<Option<OverlayAsset>>` with a freelist (or tombstone slot reuse) so evicting one plugin's overlay/filter assets **never shifts** surviving plugins' cached `u32` slot indices.
   * `RenderEngine::unregister_plugin_shader(&mut self, plugin_id: &str) -> bool` (`crates/greencam-gpu/src/recovery.rs`): removes from both `self.plugins` recovery list and `self.compositor`.
   * `TextureManager::evict(&mut self, handle: &TextureHandle) -> bool` (`crates/greencam-gpu/src/texture.rs`): drops cached `Texture` + `TextureView` matching both `index` and `generation` and decrements live VRAM usage counters.
   * `RenderEngine::evict_overlay_asset(&mut self, handle: &TextureHandle) -> bool` (`crates/greencam-gpu/src/recovery.rs`): removes matching `OverlayReg` (matching **both** `handle.index` and `handle.generation`), clears the tombstone slot in `LayerCompositor::overlay_assets`, and calls `self.textures.evict(handle)`. Update `refresh_overlays()` to check full `TextureHandle` (`index` + `generation`) and preserve exact slot indices across `GpuDeviceLost`/TDR rebuilds!
   * Zero changes to `frame_loop.rs` allocations; `render_loop_alloc` (`create_*` source scan + `countme`) stays 100% green.

---

### 6.5 `greencam-ui` Integration (`app/` + `frontend/egui/` + `main.rs`)

1. **Dual Plugin Directory Discovery (`crates/greencam-ui/src/main.rs`):**
   * When `--plugins-dir` is omitted, `parse_args` resolves `[bundled_plugins_dir, user_plugins_dir]` (deduplicated if canonical paths match, so bundled plugins never produce duplicate rejected rows; missing `user_plugins_dir` is skipped cleanly by `PluginRegistry::discover_from_dirs`). Bundled dir comes first so bundled IDs always take precedence.
   * `PipelineSession::new_headless_mock` (and test constructors) accept an explicit temp `user_plugins_dir` so tests never touch the developer's OS user data directory.
2. **UI-Framework-Blind `app/` Seam & `window.rs` Manifest Sync (`command.rs`, `effect.rs`, `port.rs`, `view_model.rs`, `controller.rs`, `pipeline.rs`, `window.rs`):**
   * `UiCommand`: `StartPluginInstall { url, target_subpath }`, `ConfirmRepoPluginSelection { job_id, selected_ids }`, `DiscardRepoPluginSelection { job_id }`, `CancelPluginInstall { job_id }`, `UninstallPlugin { plugin_id }`, `CheckPluginUpdates`, `CancelPluginUpdateCheck`.
   * `AppEffect`: matching side effects executed off the frame tick by **`frontend/egui/window.rs`** (matching M6's `ModelManagerAction` dispatch pattern — `surface/runtime.rs` stays focused on cadence/TDR) → `PipelinePort::plugin_manager_action(PluginManagerAction)`.
   * `PluginManagerView` (polled via `PipelinePort::poll_plugin_manager_view()`): carries `revision: u64`, `install_phase: PluginInstallPhase`, `logs: Vec<String>`, `installed_listings: Vec<PluginListing>`, `update_states: BTreeMap<String, PluginUpdateView>`, `update_check_in_flight: Option<(usize, usize)>`, `update_rate_limited: bool`, `user_plugins_dir: PathBuf`, `marketplace_enabled: bool`, `bundled_ids: Vec<String>`.
   * **Live `window.rs` manifest synchronization:** When `PluginManagerView.revision` bumps (after hot-load, upgrade, or hot-uninstall), `window.rs` refreshes `EguiFrontend.manifests` from `PipelinePort::manifests()` and syncs `AppController` (`register_manifest` / `unregister_manifest`), keeping the Layer Rail Plugin Picker, Inspector, and Diagnostics `Plugins` tab 100% live with zero stale ghosts.
   * **Safe Upgrade Shader Replacement:** On `PluginManagerEvent::Installed` for an already-registered `plugin_id` (upgrade), `PipelineSession` unregisters the old GPU shader (`engine.unregister_plugin_shader(&id)`) and evicts stale overlay/filter asset slots before calling `register_filter_shader` (without swallowing duplicate-id errors on upgrade) so upgraded WGSL shaders and uniform layouts take effect immediately.
   * **Safe 1-Frame-Drain Hot-Uninstall State Machine in `PipelineSession` (`pipeline.rs`):**
     * `pending_uninstalls: Vec<PendingUninstall { plugin_id: String, drain_frames_remaining: u8 }>`.
     * When `PluginManagerAction::Uninstall(plugin_id)` arrives:
       1. `AppController::remove_layers_by_plugin(&id)` strips every `LayerInstance` with `layer.plugin_id == plugin_id`, clears `selected_layer` if it pointed to a removed instance, marks the Look `*` dirty if layers were removed, and publishes the new `Arc<PipelineConfig>` (which also decrements `InferenceEngine`'s active capability bitmask!).
       2. `PipelineSession` pushes `PendingUninstall { plugin_id, drain_frames_remaining: 1 }`.
       3. Before decrementing `drain_frames_remaining` after a successful `tick_render()`, `PipelineSession` verifies `!self.config.layers.iter().any(|l| l.plugin_id == id)`. Once drained, it calls `engine.unregister_plugin_shader(&id)`, `engine.evict_overlay_asset(&handle)` for every cached asset handle of `&id`, `registry.remove(&id)`, and `plugin_manager.finalize_uninstall(&id)` (if Windows returns a transient sharing violation while `AssetWorker` finishes a read, stays queued to retry on the next tick instead of failing).
     * **Result:** 0 dropped frames, 0 GPU validation errors, 0 TDR slot corruption, 0 Windows file-lock errors!
3. **`frontend/egui/panels/modals.rs` (`plugin_manager_modal`):**
   * Pure presentation reading `UiViewModel`, `AppController`, `StringTable`, and `PluginManagerModalState` (UI-local state: `open`, `active_tab: PluginManagerTab`, `url_input: String`, `pending_target_subpath: Option<String>`, `risk_ack_url: Option<String>`, `risk_ack_checked: bool`, `selected_repo_ids: BTreeSet<String>` initialized to all valid candidates when `SelectingPlugins` arrives, `search_installed: String`, `pending_uninstall_id: Option<String>`, `unread_result: bool`).
   * Reusable `plugin_list_item(...)` renders icon (cached `egui::TextureHandle` decoded off-hot-path via `greencam_gpu::texture::decode_asset` + **`egui::ColorImage::from_rgba_premultiplied`**, keyed by `(plugin_id, version_or_sha256)` and evicted on uninstall/upgrade, or fallback painted monogram), name, publisher, version, released date, description (2-line clamp collapsed), badges, expandable details, and contextual actions.
   * Zero inline user-facing string literals (all copy via `StrKey` / `StringTable`).

---

## 7. Testing Strategy & Named M5b Exit Tests

| Test Target | Location | Verification Scope |
| :--- | :--- | :--- |
| `plugin_manager_install_reject_zipslip` *(named M5b exit test)* | `crates/greencam-plugin/tests/plugin_manager_install_reject_zipslip.rs` | Rejects `../evil`, `/abs/path`, `C:\win\path`, `:` ADS, Windows reserved names (`CON`, `NUL`, `COM1`), NUL bytes, Unix symlinks & non-regular modes (`0o120000`, FIFO, SUID), duplicate/case-colliding entries, zip-bomb `> 64 MiB` uncompressed (bounded `take`), archive `> 32 MiB` compressed, `> 512` entries, `0` or `> 32` plugins, mixed root + nested `manifest.toml`, `manifest.toml` at depth `>= 3` or outside `plugins/`, duplicate `id`s inside a multi-plugin repo, `api_version` mismatch, Tier-2 `wasm`, unbounded WGSL loop, bundled-ID collision, and a namespaced composite id over the `128`-char cap. Asserts `.staging/` is empty and `<plugins_dir>` is untouched on every rejection. |
| `plugin_manager_github_redirect_atomic` *(named M5b exit test)* | `crates/greencam-plugin/tests/plugin_manager_github_redirect_atomic.rs` | Local `TcpListener` mock server exercising standalone repo URL → `main.zip` (and `404` → `master.zip` fallback) → 302 redirect to allowed `codeload` host → streaming `sha256` → `.staging/` extract, re-root & lint → automatic atomic move into `<plugins_dir>` + `installed.toml` (`trusted = false`, valid `sha256`, `PluginSource::GitHost` with `resolved_commit`). Asserts the installed directory and the rewritten manifest carry the namespaced id `<owner>-<repo>-<internal>`, and that a second repository reusing the same internal id installs side-by-side. Also exercises a **multi-plugin repo** (`plugins/a.gcplug`, `plugins/b.gcplug`, plus 1 invalid `plugins/bad.gcplug`) → `SelectRepoPlugins` → user selects only `a` → verifies only `a` installs with `subpath = Some("plugins/a.gcplug")` and `.staging/` cleans up, single-plugin `[Update]` via `target_subpath`, repo-deduplicated `start_check_updates` issuing 1 `info/refs` request for 2 plugins from the same repo, atomic assertion that concurrent update checks never exceed `2`, queue stop on HTTP `429`, rejecting redirect to disallowed host, rejecting `> 5` redirects, rejecting plain HTTP / non-443 / userinfo / fragment in production mode, backup-swap upgrade of an existing user plugin, and clean `.staging/` removal on mid-stream cancel or `discard_repo_selection`. |
| `plugin_manager_hot_uninstall_active_layer` *(named M5b exit test)* | `crates/greencam-ui/tests/plugin_manager_hot_uninstall_active_layer.rs` | Headless `PipelineSession` (explicit temp `user_plugins_dir`) + `AppController`: (1) installs a `requires = ["matting"]` filter plugin → hot-loads → adds 2 `LayerInstance`s → renders → upgrades plugin (asserting new WGSL shader replaces old GPU pipeline) → hot-uninstalls (asserting active layers stripped, `selected_layer` cleared, `active_capabilities` drops to `0`, 1-frame drain completes with 0 errors/0 dropped frames, GPU shader unregistered, `PluginRegistry::get()` is `None`, dir deleted, `installed.toml` updated); (2) installs 2 overlay plugins, uninstalls the first, verifies the second retains its exact texture slot and survives a simulated TDR `refresh_overlays()` rebuild. |
| Provider contract & DTO unit tests | `crates/greencam-plugin/src/catalog/*.rs` | Offline tests for `GitHubDirectProvider` URL parsing (`main`/`master`) and `MarketplaceProvider` v1 REST DTOs (`List`/`Detail`/`Release`/`ErrorEnvelope`) → `PluginListing` (`Verified`) boundary validation + disabled status. |
| Modal UI, a11y & boundary tests | `crates/greencam-ui/src/frontend/egui/panels/modals.rs` + `tests/ui_boundary_scan.rs` | Headless `egui` tests across `1024×768` / `1440×900` × `1.0–2.0` scale verifying all 3 tabs, pre-download risk gate blocking network until checked, auto-install completion card, inline uninstall confirm + `Escape` precedence, focus return, zero inline literals, and `ui_boundary_scan` green under `--no-default-features`. |

---

## 8. Boundaries & Success Criteria

### Boundaries

* **Always:** Run `cargo fmt`, `cargo clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --workspace`, `cfg_and_abi_gates`, `render_loop_alloc`, `ui_boundary_scan`, `python3 scripts/check-docs.py --strict`, and `rayloc scan --staged`.
* **Ask first:** Adding any dependency beyond `zip`, changing any `greencam-core` frozen struct, enabling live network calls for `MarketplaceProvider`, or relaxing any archive/allowlist/trust rule.
* **Never:** Give `PluginHost` / WGSL / Wasm network access; mark unsigned GitHub/GitLab installs `trusted = true`; bypass the pre-download risk warning; skip `.staging/` zip-slip/cap/`naga` validation before moving into `plugins/`; call `create_*` or block on I/O inside `frame_loop.rs`; add `#[cfg(target_os)]` outside `greencam-io`; introduce GPL/AGPL crates.

### Success Criteria

1. Users can open `Plugin Manager` from the Layer Rail (defaulting to **`Marketplace`** `Coming Soon`), switch across all 3 tabs (`Marketplace`, `GitHub`, `Installed`), inspect rich plugin cards (icon, name, publisher, version, released date, description, `Verified` / `Unverified` / `Bundled` badges), install from a public GitHub `main`/`master` repo after acknowledging the pre-download risk warning (auto-completing for standalone repos, or selecting specific plugins via checkboxes for multi-plugin packs), immediately add installed plugins to the layer stack without restarting, hot-uninstall cleanly with **0 dropped frames**, and see GitHub-installed plugins keyed by their namespaced `<owner>-<repo>-<internal>` id so different repositories never collide.
2. `MarketplaceProvider` compiles with the full v1 REST contract (`List`/`Detail`/`Release`/`ErrorEnvelope`), config, and boundary validator tests so connecting the Marketplace API later requires zero UI layout, `installed.toml`, or installer pipeline changes.
3. All three named M5b exit tests and all workspace gates pass cleanly.
