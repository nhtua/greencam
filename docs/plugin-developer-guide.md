---
type: spec
summary: Developer guide for creating GreenCam .gcplug plugins — standalone and multi-plugin GitHub repository layouts, manifest.toml reference, Tier-1 WGSL shader & asset contracts, Tier-2 interactive wasmi plugins, local testing, and publishing checklist
status: approved
date: 2026-12-26
---

# GreenCam Plugin Developer Guide & Repository Specification

**Audience:** Developers, shader authors, and creators building `.gcplug` plugins for GreenCam v2.
**Status:** Developer guide for **Tier-1 declarative `.gcplug` plugins** (WGSL filters, asset-backed filters, AI-matted backdrops, and PNG/JPEG/GIF overlays) and **Tier-2 interactive `wasmi` plugins** (`kind = "interactive"`, `wasm = "plugin.wasm"`).
**Companion M5b docs:** [`modules/m5b-plugin-manager/ui-ux.md`](modules/m5b-plugin-manager/ui-ux.md) (Plugin Manager UX), [`modules/m5b-plugin-manager/spec.md`](modules/m5b-plugin-manager/spec.md) (installer & provider architecture), [`modules/m5b-plugin-manager/plan.md`](modules/m5b-plugin-manager/plan.md) (implementation plan).
**Upstream contracts:** [`design/03-control-plane.md`](design/03-control-plane.md) (§2, §4, §6, §7, §12), [`../plugins/`](../plugins/) (first-party reference plugins).

---

## 1. Developer Experience Principles (Lean UX)

GreenCam's plugin packaging format is designed around three developer-experience goals:

1. **Zero build toolchain for Tier-1 plugins:** Authoring a WGSL filter or sticker overlay requires only `manifest.toml`, plain `.wgsl` text, and standard `.png`/`.jpg`/`.gif` files — no Rust compiler, no bundler, and no extra repo index file.
2. **One repo or a plugin pack — your choice:** Publish a single standalone plugin in its own GitHub repository, or group up to **32 plugins** inside one multi-plugin repository (`plugins/<id>.gcplug/`). GreenCam detects the layout automatically and lets users tick which plugins they want to install.
3. **Fail fast with clear errors:** Every manifest, asset limit, and WGSL lint rule runs locally when you launch GreenCam with `--plugins-dir` — identical to what runs inside `.staging/` when a user installs your repository via Plugin Manager.

---

## 2. How a Plugin Repository Looks

GreenCam's Plugin Manager installs directly from **public GitHub repositories** (`main` or `master` branch in M5b; pinned release tags follow in a later update). It supports two repository layouts with zero extra configuration files.

### 2.1 Layout A — Standalone Plugin Repository (Single Plugin)

When a repository contains **1 plugin**, GreenCam validates it in `.staging/` and installs it automatically after the user acknowledges the unverified-plugin warning. Both root-level and wrapped `.gcplug` folder shapes are accepted:

#### Shape A1 — Root-level `manifest.toml` (Simplest)

```text
greencam-neon-glow/                  # GitHub repository root
├── manifest.toml                    # id = "neon-glow"
├── shaders/
│   └── neon_glow.wgsl
├── assets/
│   └── icon.png                     # Optional plugin icon (<= 64 KiB PNG/JPEG)
├── README.md                        # Optional (ignored by installer)
└── LICENSE                          # Recommended (ignored by installer)
```

#### Shape A2 — Single `.gcplug` Folder

```text
greencam-neon-glow/
├── neon-glow.gcplug/                # Folder name must match `id` or `<id>.gcplug`
│   ├── manifest.toml                # id = "neon-glow"
│   ├── shaders/
│   │   └── neon_glow.wgsl
│   └── assets/
│       └── icon.png
├── README.md
└── LICENSE
```

### 2.2 Layout B — Multi-Plugin Repository (Plugin Pack / Monorepo)

When a repository contains **2 to 32 plugins**, GreenCam validates every plugin in `.staging/` and presents a **checkbox picker** in the Plugin Manager so users can tick the exact plugins they want to install (and later update individual plugins from the pack without reinstalling unselected siblings).

#### Shape B1 — `plugins/` Directory (Recommended — Matches GreenCam's Own Repo)

```text
my-greencam-pack/                    # GitHub repository root
├── plugins/
│   ├── neon-glow.gcplug/            # Folder name must match `id` or `<id>.gcplug`
│   │   ├── manifest.toml            # id = "neon-glow"
│   │   ├── shaders/
│   │   │   └── neon_glow.wgsl
│   │   └── assets/
│   │       └── icon.png
│   ├── retro-crt.gcplug/
│   │   ├── manifest.toml            # id = "retro-crt"
│   │   ├── shaders/
│   │   │   └── retro_crt.wgsl
│   │   └── assets/
│   │       └── icon.png
│   └── stream-badges.gcplug/
│       ├── manifest.toml            # id = "stream-badges"
│       └── assets/
│           ├── icon.png
│           ├── live.png
│           └── brb.gif
├── README.md
└── LICENSE
```

#### Shape B2 — Flat Top-Level `.gcplug` Folders

```text
my-greencam-pack/
├── neon-glow.gcplug/
│   ├── manifest.toml                # id = "neon-glow"
│   └── shaders/neon_glow.wgsl
├── retro-crt.gcplug/
│   ├── manifest.toml                # id = "retro-crt"
│   └── shaders/retro_crt.wgsl
├── README.md
└── LICENSE
```

### 2.3 Repository Discovery & Archive Packaging Rules

GreenCam enforces strict, deterministic discovery rules when extracting a GitHub repository archive:

| Rule | Limit / Requirement | Reason |
| :--- | :--- | :--- |
| Allowed `manifest.toml` locations | Root (`manifest.toml`), depth-1 folder (`<id>.gcplug/manifest.toml` or `<id>/manifest.toml`), or depth-2 under `plugins/` (`plugins/<id>.gcplug/manifest.toml` or `plugins/<id>/manifest.toml`). Do **not** mix a root `manifest.toml` with nested manifests. | Zero ambiguity; prevents hidden or accidental manifests in `docs/` or `examples/` from breaking install. |
| Directory name match | Every non-root plugin folder must be named `<id>` or `<id>.gcplug` matching `manifest.id` verbatim. (Root-level standalone repos are re-rooted automatically to `<id>.gcplug/` at install time.) | Matches `PluginRegistry` discovery rules (`manifest.rs`). |
| Unique IDs | Every plugin `id` in a multi-plugin repository must be unique, and must not collide with GreenCam's bundled first-party IDs (`tint-color`, `image-sticker`, `green-backdrop`, `virtual-background`, `golden-aura`, `soap-bubble-play`). Cross-repository collisions are resolved automatically: at install time GreenCam namespaces every GitHub-direct id as `<owner>-<repo>-<internal_id>` (§3.1), so the same internal id from two different repositories installs side-by-side. | Prevents shadowing bundled plugins, overwriting siblings, or overwriting another developer's plugin. |
| Plugins per repository | `1..=32` (`MAX_REPO_PLUGINS = 32`). | Keeps staging validation fast and checkbox lists scannable. |
| Repository archive caps | Compressed `.zip` `<= 32 MiB`, total uncompressed `<= 64 MiB`, total archive entries `<= 512`. | Protects users from zip bombs and huge downloads. |
| Forbidden archive contents | No symlinks, FIFOs, sockets, device files, SUID/SGID bits, `..` traversal, absolute paths, backslashes (`\`), colons (`:`), NUL bytes, Windows reserved names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`), or case-colliding paths (`Icon.png` + `icon.png`). | Cross-OS safety (Linux, macOS, Windows). |
| Default branch (M5b) | Publish on public **`main`** or **`master`** branch (`main` is tried first, then `master`). | M5b downloads branch archives without requiring GitHub Releases yet. |

> **Tip for repo size:** Keep large raw design files (`.psd`, `.xcf`, `.blend`, uncompressed video) out of your plugin repository so the archive stays well under the `32 MiB` compressed / `64 MiB` uncompressed ceilings.

### 2.4 Official Example Repository

For a tested, working repository you can paste directly into **Plugin Manager → `GitHub`**, see [`https://github.com/nhtua/greencam-plugins`](https://github.com/nhtua/greencam-plugins). It uses **Shape B1** (`plugins/<id>.gcplug/`) with an AI-matted Tier-1 filter plugin (`snowy.gcplug`):

```text
greencam-plugins/                    # https://github.com/nhtua/greencam-plugins (main)
├── plugins/
│   └── snowy.gcplug/                # id = "snowy", kind = "filter", requires = ["matting"]
│       ├── manifest.toml
│       ├── shaders/
│       │   └── snowy.wgsl
│       └── assets/
│           └── icon.png
├── docs/                            # Optional design notes (ignored by installer)
├── AGENTS.md                        # Optional contributor rules (ignored by installer)
├── README.md                        # Explains effects & install steps for users
└── LICENSE                          # MIT
```

* Because it currently holds 1 plugin under `plugins/snowy.gcplug/`, Plugin Manager validates and installs it automatically after the unverified-plugin acknowledgement. Adding a second `plugins/<other-id>.gcplug/` folder switches it automatically to the multi-plugin checkbox picker (§2.2).
* Installed IDs are namespaced by the host to `nhtua-greencam-plugins-snowy` (§3.1).

---

## 3. `manifest.toml` Complete Reference

GreenCam parses `manifest.toml` with **strict schema validation (`deny_unknown_fields`)**: any typo or unknown key rejects the plugin immediately.

### 3.1 Top-Level Fields

| Field | Required | Type & Rules | Purpose |
| :--- | :--- | :--- | :--- |
| `id` | **Yes** | `1..=128` chars in `[a-z0-9_.-]`, no leading/trailing `.`, no `..` | Stable unique plugin slug within your repository (e.g., `"neon-glow"`). GitHub installs rewrite it host-side to `<owner>-<repo>-<id>` (lowercased, `<= 128` chars total) in the installed copy — keep the internal id short to leave room for the prefix, and set `name` for a friendly display title. |
| `version` | **Yes** | Minimal SemVer `major.minor.patch` (optional `-prerelease` / `+build`), `1..=64` chars | Plugin display version (e.g., `"1.0.0"`). |
| `api_version` | **Yes** | `u32`, must equal **`1`** (`HOST_API_VERSION`) | Host ABI compatibility check. |
| `name` | Optional | `1..=64` UTF-8 chars, no control chars | Human-readable title in Plugin Manager & Layer Stack (defaults to humanized `id`). |
| `publisher` | Optional | `1..=64` UTF-8 chars, no control chars | Developer or studio name shown in Plugin Manager (falls back to GitHub owner). |
| `description` | Optional | `1..=280` UTF-8 chars, no control chars | Short summary shown on plugin cards (clamped to 2 lines in list, full text in Details). |
| `released_at` | Optional | Exact Gregorian `YYYY-MM-DD` (e.g., `"2026-12-24"`) | Release date displayed in Plugin Manager header. |
| `icon` | Optional | Relative `/`-separated path inside package (`.png`, `.jpg`, or `.jpeg`), `<= 64 KiB` | `40×40` card icon in Plugin Manager (square `128×128` PNG recommended; falls back to 2-letter monogram). |
| `homepage` | Optional | `"https://..."` URL, `1..=256` chars | Optional docs/repository link. |
| `kind` | Optional | `"filter"` \| `"overlay"` \| `"interactive"` (inferred from `wasm`/`shaders`/`assets` if omitted) | `"filter"` requires exactly 1 shader (and optional assets); `"overlay"` requires `>= 1` asset and 0 shaders; `"interactive"` requires `wasm`, exactly 1 shader, and `assets = []` in M7 (§7). |
| `requires` | Optional | Array of capability names: `[]` or `["matting"]` (future: `"hands"`, `"face"`, `"pose"`) | Activates GreenCam's AI Inference Plane on demand (**0 ms** when your layer is disabled). |
| `wasm` | Optional | Package-relative `/`-separated `.wasm` path (lowercase extension, `8 B..=4 MiB` untrusted) | Enables **Tier-2 interactive `wasmi` execution** (§7). Required for `kind = "interactive"` (inferred if `kind` is omitted); rejected on `"filter"` and `"overlay"`. |
| `limits` | Optional | `[limits]` table (`wasmi_fuel`, `linear_memory_bytes`, `max_uniform_bytes`, `max_shader_passes`, `max_assets`, `max_asset_bytes`) | Optional tighter self-imposed caps (must be within host untrusted ceilings; see §7.1 for Tier-2 bounds). |

> **Never write `trusted = true` in `manifest.toml`.** Trust is strictly host-derived (`#[serde(skip)]`); writing `trusted` in TOML fails parsing immediately.

### 3.2 `[[shaders]]` (Required for `kind = "filter"`)

| Field | Required | Allowed Values | Notes |
| :--- | :--- | :--- | :--- |
| `name` | **Yes** | Non-empty string | Logical shader pass name. |
| `path` | **Yes** | Package-relative `/`-separated `.wgsl` path | Must stay inside package root (no symlinks/`..`). |
| `entry` | **Yes** | Fragment entry point name (e.g., `"fs_main"`) | Must exist as `@fragment` in the WGSL file. |
| `vertex_entry` | Optional | Vertex entry point name (default `"vs_main"`) | Must exist as `@vertex` in the WGSL file. |
| `scale` | Optional | `0.25` \| `0.5` \| `1.0` (default `1.0`) | Pass resolution multiplier (lower scale saves GPU time on heavy blur/glow passes). |
| `scope` | Optional | `"All"` \| `"BackgroundOnly"` \| `"ForegroundOnly"` (default `"All"`) | Default mask scope (`0 = All`, `1 = BackgroundOnly`, `2 = ForegroundOnly`). |
| `blend` | Optional | `"Replace"` for `filter`; `"Additive"` \| `"SrcOver"` \| `"Replace"` (default `"SrcOver"`) for `interactive` | Tier-1 filters always composite with `Replace`. Tier-2 `Additive`/`SrcOver` render in-place with **0 swaps** (§7.3). |

* Untrusted host ceiling: **`1` shader** for Tier-1 `filter` (host untrusted ceiling `<= 2` passes).

### 3.3 `[[assets]]` (Required for `kind = "overlay"`, Optional for `kind = "filter"`)

| Field | Required | Allowed Values | Notes |
| :--- | :--- | :--- | :--- |
| `name` | **Yes** | Unique non-empty string | Referenced by `choice` param `"asset"`. |
| `kind` | **Yes** | `"png"` \| `"jpeg"` \| `"gif"` (`"lut"` not yet enabled) | Animated GIFs automatically populate `uniforms.asset_slice` per frame. |
| `path` | **Yes** | Package-relative `/`-separated path | Must be `<= 32 MiB` per file and `<= 16` assets per untrusted plugin. |

### 3.4 `[[params]]` (Auto-Generates the Dynamic Inspector UI)

Parameters must have unique lowercase names (`[a-z0-9_-]{1,64}`) and **contiguous `index` values `0..params.len()`** (no gaps, no duplicates). Total params `<= 64`.

| `kind` | Required Fields | WGSL Type & `std140` Size / Align | Inspector Widget |
| :--- | :--- | :--- | :--- |
| `"slider"` | `name`, `index`, `default`, `min`, `max` (`min <= default <= max`) | `f32` (4 B / align 4) | Slider |
| `"toggle"` | `name`, `index`, `default` (`bool`) | `u32` (`0u` or `1u`, 4 B / align 4) | Checkbox |
| `"choice"` | `name`, `index`, `default` (`0..options.len()`), `options` (`1..=64` non-empty strings) | `i32` (4 B / align 4) | Dropdown / segmented control |
| `"color"` | `name`, `index`, `default` (`[r, g, b, a]` each `0.0..=1.0`) | `vec4<f32>` (16 B / align 16) | HSV / HEX Color picker |
| `"vec2"` | `name`, `index`, `default`, `min`, `max` (`[x, y]`) | `vec2<f32>` (8 B / align 8) | 2D pad (paired `position` + `size` also enable live Viewport Gizmo drag!) |
| `"file"` | `name`, `index`, optional `extensions` (default `["png","jpg","jpeg","gif"]`) | **0 uniform bytes** (host-resolved!) | Native file picker (`<= 1` `file` param per plugin; requires `overlay` or asset-backed `filter`) |

* **Special convention for `"asset"` choice:** On `overlay` or asset-backed `filter` plugins, a `choice` param named `"asset"` must list only names declared in `[[assets]]`.
* **Special convention for `preset_color` + `color`:** A `choice` param named `"preset_color"` whose last option is `"Custom"` paired with a `color` param automatically switches `preset_color` to `"Custom"` when the user edits the color picker (see `plugins/green-backdrop.gcplug`).

---

## 4. Tier-1 WGSL Shader Contract & Lint Gate

Every Tier-1 `filter` shader runs on `wgpu` (`naga` WGSL) with a frozen uniform header and binding layout.

### 4.1 Frozen Bindings

* **`@group(0)` (Required on every `filter` shader):**
  * `@binding(0) var<uniform> uniforms: MyUniforms;` — `Tier1UniformHeader` (`32 B`) followed by your non-`file` params in `index` order under WGSL `std140` alignment (total struct size rounded up to a multiple of `16 B`, ceiling **`65,536 B`**).
  * `@binding(1) var src_tex: texture_2d<f32>;` — Current ping-pong frame (`Rgba8Unorm`, **sRGB-encoded**).
  * `@binding(2) var cam_tex: texture_2d<f32>;` — Clean, unmodified camera frame (`Rgba8Unorm`, sRGB-encoded).
  * `@binding(3) var mask_tex: texture_2d<f32>;` — Output-aligned person matting silhouette (`R8Unorm`, `0.0` = background, `1.0` = foreground; valid when `requires = ["matting"]` or `scope != 0u`).
  * `@binding(4) var linear_sampler: sampler;` — Filtering non-comparison sampler.
* **`@group(1)` (Optional — allowed ONLY when `[[assets]]` is non-empty):**
  * `@binding(0) var asset_tex: texture_2d_array<f32>;` — Selected bundled or custom PNG/JPEG/GIF (`Rgba8UnormSrgb`, premultiplied — hardware decodes to linear RGB on sample; sample slice `uniforms.asset_slice`).
  * `@binding(1) var asset_sampler: sampler;` — Filtering non-comparison sampler.

### 4.2 Canonical 32-Byte `Tier1UniformHeader`

Copy these exact 8 fields at the top of your uniform struct (`offset 0..32`):

```wgsl
struct MyPluginUniforms {
    // --- Tier1UniformHeader (32 bytes, frozen) ---
    dt_sec: f32,          // 0..4   frame delta seconds
    time_sec: f32,        // 4..8   monotonic time seconds
    width: f32,           // 8..12  output width in pixels
    height: f32,          // 12..16 output height in pixels
    opacity: f32,         // 16..20 layer opacity [0.0..=1.0]
    scope: u32,           // 20..24 0 = All, 1 = BackgroundOnly, 2 = ForegroundOnly
    matte_threshold: f32, // 24..28 shared Cutout Edge threshold [0.0..=1.0]
    asset_slice: u32,     // 28..32 GIF frame index for @group(1) asset_tex (0 otherwise)
    // --- Your non-`file` [[params]] follow in `index` order (std140) ---
}
```

### 4.3 `naga` Security & Performance Lint Rules

Every WGSL file is statically checked at load time before reaching the GPU:

* **No `while` loops** (`WHILE_NOT_ALLOWED`).
* **Constant-bounded loops only** (`LOOP_UNBOUNDED`): every `for` / `loop` (including nested loops) must use a constant-initialized `i32`/`u32` counter, constant upper bound `<= 1024`, and literal `+ 1` step. Prefer zero-loop shaders whenever possible!
* **Constant arrays `<= 1024` elements** (`ARRAY_OVER_LIMIT`); no runtime-sized arrays.
* **No storage buffers or storage textures** (`STORAGE_FORBIDDEN`).
* **No comparison samplers** (`COMPARISON_SAMPLER_FORBIDDEN`).
* **Color-space rule:** Decode `src_tex`/`cam_tex` via `srgb_to_linear`, blend in linear space, and re-encode via `linear_to_srgb` before returning `@location(0) vec4<f32>`. Sample textures using `let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);`.

---

## 5. Starter Templates (Copy-Paste Ready)

### 5.1 Example 1 — Standalone Filter Plugin (`vignette`)

**`manifest.toml`:**
```toml
id = "studio-vignette"
version = "1.0.0"
api_version = 1
name = "Studio Vignette"
publisher = "Your Name"
description = "Soft radial edge darkening for studio camera framing."
released_at = "2026-12-24"
icon = "assets/icon.png"
kind = "filter"
requires = []

[[shaders]]
name = "vignette"
path = "shaders/vignette.wgsl"
entry = "fs_main"
vertex_entry = "vs_main"
scale = 1.0
scope = "All"
blend = "Replace"

[[params]]
name = "strength"
kind = "slider"
index = 0
default = 0.45
min = 0.0
max = 1.0

[[params]]
name = "softness"
kind = "slider"
index = 1
default = 0.50
min = 0.05
max = 1.0
```

**`shaders/vignette.wgsl`:**
```wgsl
struct VignetteUniforms {
    dt_sec: f32,
    time_sec: f32,
    width: f32,
    height: f32,
    opacity: f32,
    scope: u32,
    matte_threshold: f32,
    asset_slice: u32,
    // Params in index order (std140 -> 48 B total)
    strength: f32,
    softness: f32,
}

@group(0) @binding(0) var<uniform> uniforms: VignetteUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var linear_sampler: sampler;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let hi = pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) * 1.055 - 0.055;
    let lo = c * 12.92;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

const TRIANGLE_XY: array<vec2<f32>, 3> = array<vec2<f32>, 3>(
    vec2<f32>(0.0, 0.0),
    vec2<f32>(2.0, 0.0),
    vec2<f32>(0.0, 2.0),
);

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    let xy = TRIANGLE_XY[index];
    var out: VertexOut;
    out.position = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = xy;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    let src = textureSample(src_tex, linear_sampler, uv);
    let src_lin = srgb_to_linear(src.rgb);

    let dist = length((uv - vec2<f32>(0.5)) * vec2<f32>(2.0));
    let vig = smoothstep(1.2, max(1.2 - uniforms.softness, 0.01), dist);
    let amount = clamp(uniforms.strength * uniforms.opacity, 0.0, 1.0);
    let out_lin = mix(src_lin, src_lin * vig, amount);
    return vec4<f32>(linear_to_srgb(out_lin), src.a);
}
```

### 5.2 Example 2 — Sticker Overlay Plugin (Zero WGSL Required)

**`manifest.toml`:**
```toml
id = "stream-badges"
version = "1.0.0"
api_version = 1
name = "Stream Badges"
publisher = "Your Name"
description = "Draggable PNG and animated GIF status badges with custom file support."
released_at = "2026-12-24"
icon = "assets/icon.png"
kind = "overlay"
requires = []

[[assets]]
name = "live"
kind = "png"
path = "assets/live.png"

[[assets]]
name = "brb"
kind = "gif"
path = "assets/brb.gif"

[[params]]
name = "asset"
kind = "choice"
index = 0
default = 0
options = ["live", "brb"]

[[params]]
name = "position"
kind = "vec2"
index = 1
default = [0.75, 0.05]
min = [0.0, 0.0]
max = [1.0, 1.0]

[[params]]
name = "size"
kind = "vec2"
index = 2
default = [0.20, 0.20]
min = [0.01, 0.01]
max = [1.0, 1.0]

[[params]]
name = "opacity"
kind = "slider"
index = 3
default = 1.0
min = 0.0
max = 1.0

[[params]]
name = "visible"
kind = "toggle"
index = 4
default = true

[[params]]
name = "custom_file"
kind = "file"
index = 5
extensions = ["png", "jpg", "jpeg", "gif"]
```

### 5.3 More Reference Plugins

* **Official external plugin repository (tested with Plugin Manager):** [`nhtua/greencam-plugins`](https://github.com/nhtua/greencam-plugins) — `plugins/snowy.gcplug/` (AI-matted 3-layer snow WGSL filter with `assets/icon.png`)
* **Color filter (no AI):** [`plugins/tint-color.gcplug/manifest.toml`](../plugins/tint-color.gcplug/manifest.toml) + [`tint.wgsl`](../plugins/tint-color.gcplug/shaders/tint.wgsl)
* **AI matting chroma backdrop:** [`plugins/green-backdrop.gcplug/manifest.toml`](../plugins/green-backdrop.gcplug/manifest.toml) + [`green_backdrop.wgsl`](../plugins/green-backdrop.gcplug/shaders/green_backdrop.wgsl)
* **AI matting + `@group(1)` image/GIF virtual background:** [`plugins/virtual-background.gcplug/manifest.toml`](../plugins/virtual-background.gcplug/manifest.toml) + [`virtual_background.wgsl`](../plugins/virtual-background.gcplug/shaders/virtual_background.wgsl)
* **Overlay sticker pack with GIF & custom file:** [`plugins/image-sticker.gcplug/manifest.toml`](../plugins/image-sticker.gcplug/manifest.toml)
* **Tier-2 interactive `wasmi` proof plugins (§7):** [`plugins/golden-aura.gcplug/`](../plugins/golden-aura.gcplug/manifest.toml) (`Additive`, 0 swaps) and [`plugins/soap-bubble-play.gcplug/`](../plugins/soap-bubble-play.gcplug/manifest.toml) (`SrcOver`, 0 swaps)

---

## 6. Local Testing & Publishing Checklist

### 6.1 Test Locally Before Pushing to GitHub

Point GreenCam at the parent folder holding your `<id>.gcplug/` directory (or `plugins/` inside a multi-plugin pack):

```sh
# Test against the built-in synthetic mock camera (no webcam needed)
greencam --mock --plugins-dir /path/to/my-greencam-pack/plugins

# Or from a source checkout:
cargo run -p greencam-ui --bin greencam -- --mock --plugins-dir /path/to/my-greencam-pack/plugins
```

Open the **Diagnostics** drawer → **`Plugins`** tab to confirm your plugin shows **`Enabled`** (zero `Rejected` reasons) and check its per-layer GPU pass time (ms) against GreenCam's `1.5–2.5 ms` composite budget.

### 6.1.1 Debugging Locally with GreenCam Logs

GreenCam ships with a zero-overhead in-app **Logs** view at the very bottom of the expanded **Diagnostics** drawer (click the bottom-right chevron or press `Ctrl/Cmd+5`). Logging is **Disabled by default** so steady-state frames do zero log formatting or collection.

**In-App Log View (UI):**
1. Expand the bottom **Diagnostics** drawer (`Ctrl/Cmd+5`) and switch **Logs** from **`Disable`** to **`Enable`**.
2. Select severity levels (**`Error`**, **`Info`**, **`Debug`**) and source channels:
   * **`Plugins`**: host-side plugin discovery (`Debug`), manifest/WGSL-lint/Wasm load rejections (`Error`), Wasm traps (`Error`), and `[Reset & Re-enable]` events (`Info`).
   * **`GPU`**: WGSL shader registration errors and GPU device-loss TDR quarantine / unquarantine events.
   * **`Plugin Guest`** *(off by default)*: opt-in logs emitted from inside Tier-2 Wasm plugins via `env::gc_log` (prefixed with `[<plugin_id>]`).
3. Use **`Copy`** to copy logs for issue reports and **`Clear`** to reset the buffer. Switching back to **`Disable`** immediately stops collection and clears buffered lines.

**Terminal / Headless Debugging (`GREENCAM_LOG`):**
To mirror logs to `stderr` from startup (useful for inspecting load-time manifest, WGSL lint, or `gc_init` errors before opening the drawer), set `GREENCAM_LOG`:

```sh
# Show host plugin + GPU diagnostics and Tier-2 Wasm guest logs on stderr
GREENCAM_LOG=plugin=debug,gpu=info,plugin-guest=debug \
  cargo run -p greencam-ui --bin greencam -- --mock --plugins-dir /path/to/my-greencam-pack/plugins

# Show all app channels at Info level (excludes ORT and Plugin Guest unless named explicitly)
GREENCAM_LOG=info greencam --mock --plugins-dir ./plugins
```

**Debugging Tier-1 WGSL vs Tier-2 Wasm Plugins:**
* **WGSL shaders** execute on the GPU and cannot emit print strings from shader code. Debug them using **`Plugins`** + **`GPU`** channels (which report exact `naga` lint IDs such as `WHILE_NOT_ALLOWED`, `LOOP_UNBOUNDED`, `BINDING_OUTSIDE_GROUP_0`, shader registration errors, and TDR quarantines) plus the `--mock` camera preview.
* **Tier-2 Wasm plugins** can call the optional sandboxed `greencam_wasm_abi::log_str` helper (or import `env::gc_log` directly; see §7.2) and view output in **`Plugin Guest`** or `GREENCAM_LOG=plugin-guest=debug`.

### 6.2 Pre-Publish Checklist (GitHub)

* [ ] Repository is **public** on `github.com`, pushes to **`main`** or **`master`**, and sets the GitHub repository topic **`greencam-plugin`** so users can discover it easily on GitHub.
* [ ] Layout follows §2.1 (standalone) or §2.2 (multi-plugin pack, `<= 32` plugins, no mixed root + nested manifests).
* [ ] Every `manifest.toml` sets `api_version = 1`, valid SemVer `version`, unique short `[a-z0-9_.-]` `id` (no collision with bundled IDs; the `<owner>-<repo>-` prefix is added at install time and the composite must stay `<= 128` chars), and no `trusted` field.
* [ ] Optional `icon` is PNG/JPEG `<= 64 KiB`; each asset `<= 32 MiB` (`<= 16` assets per plugin); entire repo archive `<= 32 MiB` compressed / `<= 64 MiB` uncompressed / `<= 512` files.
* [ ] No symlinks, no `..`/backslash paths, no Windows reserved filenames, and no case-colliding filenames.
* [ ] Tested live in GreenCam (`Enabled`, zero shader lint errors, smooth FPS) and includes a `README.md` + `LICENSE` so users inspecting your repository before accepting the Unverified warning can audit your code easily.

### 6.3 How Users Install & Update Your Repository

1. User opens **Plugin Manager → `GitHub`**, pastes `https://github.com/<you>/<repo>`, clicks **`Install`**, and reviews & acknowledges the Unverified warning.
2. **Standalone repo:** GreenCam downloads, validates, and installs your plugin automatically.
3. **Multi-plugin repo:** GreenCam validates all plugins in the repo and displays a checkbox list so the user can tick and install only the plugins they want.
4. **Updates:** When you push a new commit to `main`/`master`, users clicking **`[ Check Updates ]`** in the **`Installed`** tab see **`● Update available`** and can update individual plugins cleanly.

---

## 7. Tier-2 Interactive (`wasmi`) Plugins

Tier-2 plugins execute a stateful, deterministic, sandboxed WebAssembly module via pure-Rust `wasmi` once per active frame to drive dynamic shader uniforms from live matting silhouettes. Disabled or unloaded layers drop their `wasmi::Store` immediately (**0 CPU, 0 RAM, 0 GPU, 0 AI**), and returning `active = 0` skips the GPU pass completely (**0.0 ms GPU bandwidth**).

### 7.1 `manifest.toml` Tier-2 Fields & Ceilings

Set `kind = "interactive"` (also inferred when `wasm` is set and `kind` is omitted) and `wasm = "plugin.wasm"`. Combining `wasm` with `kind = "filter"` or `kind = "overlay"` rejects at load time.

| Field / Limit | Requirement / Bounds | Notes |
| :--- | :--- | :--- |
| `kind` | `"interactive"` (optional if `wasm` is set) | Requires `wasm`, exactly `1` `[[shaders]]` entry, and `assets = []` in M7 (`@group(1)` textures are deferred). |
| `wasm` | Package-relative `/`-separated path | Must use lowercase `.wasm` extension; binary size `8 B..=4 MiB` untrusted (`8 MiB` trusted). |
| `[[shaders]].blend` | `"Additive"` \| `"SrcOver"` \| `"Replace"` | Defaults to `"SrcOver"` when omitted. Baked at shader registration (read-only in Inspector). |
| `assets` | `[]` (must be empty in M7) | Non-empty `[[assets]]` on interactive plugins is rejected cleanly at load time. |
| `[limits].wasmi_fuel` | `1..=150_000` (untrusted; `500_000` trusted) | Per-call fuel budget reset before `gc_init` and each `gc_update`. |
| `[limits].linear_memory_bytes` | `65_536..=4_194_304` (`4 MiB` untrusted; `8 MiB` trusted) | Enforced against initial pages and `wasmi::StoreLimits` growth. |
| `[limits].max_uniform_bytes` | `16..=65_536`, multiple of `16` | Caps the Wasm **output** shader uniform block (decoupled from `[[params]]` layout size). |

### 7.2 Frozen Wasm Guest ABI & Sandbox Guarantees

* **Restricted-import sandbox:** Guest code has no filesystem, network, clock, thread, or WASI access. All host imports are rejected at load time (`RejectionReason::WasmInvalid`) **except** one optional developer-logging import: `env::gc_log(level: i32, ptr: i32, len: i32) -> ()` (level `0` = Error, `1` = Info, `2` = Debug). Existing zero-import modules remain valid; calling `env::gc_log` is a zero-allocation no-op unless the user explicitly enables the **`Plugin Guest`** channel (or `GREENCAM_LOG=plugin-guest=...`). When enabled, messages are bounds-checked, truncated to `256 B`, control-character sanitized, host-prefixed with `[<plugin_id>]`, and capped at `4` logs per `gc_init` / `gc_update` call.
* **Isolation & recovery:** Each enabled `LayerInstance` owns an isolated `wasmi::Store` backed by a shared 64-entry LRU compiled-module cache. Fuel exhaustion, traps, non-zero return codes, invalid `UpdateResult` headers, or uniform overruns transition the plugin to `PluginState::Trapped` without affecting sibling layers; users recover via **`[Reset & Re-enable]`**.

Optional host import (only needed if your Wasm plugin emits developer logs):

```rust
use greencam_wasm_abi::{log_str, LOG_LEVEL_DEBUG, LOG_LEVEL_ERROR, LOG_LEVEL_INFO};

// Inside gc_init or gc_update (no-op on native `cargo test` and when Plugin Guest logs are off):
log_str(LOG_LEVEL_INFO, "bubble simulation initialized");
log_str(LOG_LEVEL_DEBUG, "spawned bubble");
log_str(LOG_LEVEL_ERROR, "unexpected param state");
```

Required guest exports validated once at load time:

| Export | Exact Signature | Host Validation & Contract |
| :--- | :--- | :--- |
| `memory` | `Memory` | Initial pages `× 65,536 <= linear_memory_bytes`; growth capped by `StoreLimits`. |
| `gc_input_ptr` | `() -> u32` | Byte offset of static input buffer in guest linear memory. |
| `gc_input_cap` | `() -> u32` | Must satisfy `cap >= 2_928 + param_layout.total_bytes`. |
| `gc_output_ptr` | `() -> u32` | Byte offset of static output buffer (`UpdateResult` + pad + uniform payload). |
| `gc_output_cap` | `() -> u32` | Must satisfy `cap >= 16`. |
| `gc_init` | `() -> i32` | Called once per `LayerInstance` with fresh fuel; `0` = ok, non-zero = trap. |
| `gc_update` | `(params_len: u32) -> i32` | Called once per active frame with fresh fuel; `0` = ok, non-zero = trap. |

#### Input & Output Memory Layouts (`#[repr(C)]`, Little-Endian, y-Down UVs)

All normalized UVs use **y-down** coordinates (`v = 0.0` at top, `v = 1.0` at bottom) in output-preset space, matching `mask_tex`.

* **Input buffer at `gc_input_ptr()`:**
  * `0..2928` — `WasmUpdateInputHeader` (`2,928 B`, align `8`):
    * `0..24`: `frame: FrameContext` (`24 B`).
    * `24..32`: `instance_seed: u64` (stable `LayerInstance::instance_id` for deterministic PRNG seeding).
    * `32..2392`: `silhouette: SilhouetteFrame` (`2,360 B`, align `8`) — `summary: SilhouetteSummary` (`56 B`, offsets `0..56` relative: `valid: u32`, `coverage: f32`, `bbox_uv: [f32; 4]`, `centroid_uv: [f32; 2]`, `motion_energy: f32`, `grid_width: u32 = 64`, `grid_height: u32 = 36`, `_pad: u32`, `pts_ns: u64`) followed by `grid: [u8; 2_304]` (`56..2360` relative, row-major `64×36`, row `0` = top, soft alpha `0..=255`).
    * `2392..2928`: `tracking: WasmTrackingInput` (`536 B`, reserved and zero-filled in M7).
  * `2928..2960` — `Tier1UniformHeader` (`32 B`, identical to §4.2: `dt_sec`, `time_sec`, `width`, `height`, `opacity`, `scope`, `matte_threshold`, `asset_slice`).
  * `2960..(2928 + params_len)` — Validated/clamped `[[params]]` in `index` order at `std140` offsets (`2928 + slot.offset`); `params_len` equals `ParamLayout::total_bytes` (`>= 32`, multiple of `16`).
* **Output buffer at `gc_output_ptr()`:**
  * `0..12` — `UpdateResult { magic, abi_version, active, uniform_len }` (`12 B`; `magic = 0x5255_4347`, `abi_version = 1`).
  * `12..16` — `4 B` padding (`WASM_OUTPUT_HEADER_BYTES = 16`).
  * `16..(16 + uniform_len)` — Shader uniform payload (when `active != 0`, `uniform_len` must be non-zero; host zero-pads up to the next `16 B` multiple and verifies it fits within `output_cap` and `max_uniform_bytes`). Returning `active == 0` skips the GPU pass (**0.0 ms**).

### 7.3 Interactive WGSL Shader Contracts

Tier-2 shaders enforce the same Stage A/B `naga` lint rules as §4.3 (no `while`, constant-bounded loops `<= 1024`, no storage buffers/textures, no comparison samplers) and allow **`@group(0)` only** (`@group(1)` rejects with `BINDING_OUTSIDE_GROUP_0`). Fullscreen triangle fragment shaders must flip Y:

```wgsl
let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
```

| `blend` Mode | Target & Swaps | `@group(0)` Bindings | Hardware `BlendState` |
| :--- | :--- | :--- | :--- |
| `"Additive"` | `targets[*current].srgb_view` (`LoadOp::Load`, **0 swaps**) | **4 bindings max:** `0: uniform` (req), `1: cam_tex` (opt), `2: mask_tex` (opt), `3: linear_sampler` (opt). **No `src_tex`.** | Color `(One, One, Add)`, Alpha `(Zero, One, Add)` |
| `"SrcOver"` | `targets[*current].srgb_view` (`LoadOp::Load`, **0 swaps**) | **4 bindings max:** `0: uniform` (req), `1: cam_tex` (opt), `2: mask_tex` (opt), `3: linear_sampler` (opt). **No `src_tex`.** | Premultiplied Color `(One, OneMinusSrcAlpha, Add)`, Alpha `(One, OneMinusSrcAlpha, Add)` |
| `"Replace"` | `targets[1 - *current].view` (`LoadOp::Clear(BLACK)`, **1 swap**) | **5 bindings** (identical to Tier-1 §4.1): `uniforms`, `src_tex`, `cam_tex`, `mask_tex`, `linear_sampler`. | `None` (replace) |

### 7.4 `wasm32-unknown-unknown` Build Checklist

* [ ] Install the target once: `rustup target add wasm32-unknown-unknown`.
* [ ] Keep guest crates inside the standalone [`plugins/wasm-src/`](../plugins/wasm-src/) workspace (excluded from root `Cargo.toml`, `no_std`, zero external deps, sharing `greencam-wasm-abi` and `Cargo.lock`).
* [ ] Run native guest unit tests (no `wasm32` target needed): `cargo test --manifest-path plugins/wasm-src/Cargo.toml`.
* [ ] Build reproducibly with [`scripts/build-wasm-plugins.sh`](../scripts/build-wasm-plugins.sh) (`--locked --target wasm32-unknown-unknown --release`, `opt-level = "s"`, `lto = true`, `panic = "abort"`) and copy each `.wasm` to `plugins/<id>.gcplug/plugin.wasm` (`<= 64 KiB` recommended; host ceiling `4 MiB` untrusted).
* [ ] Confirm only zero imports (or optional `env::gc_log`), sufficient `gc_input_cap` / `gc_output_cap`, and `Control (Wasm)` timing well within budget (benchmark gate: `median <= 0.5 ms` and `p95 <= 0.5 ms` across 8 active plugins).
* [ ] Launch with `GREENCAM_LOG=plugin=debug,plugin-guest=debug` or enable **Diagnostics → Logs** (`Plugins` / `Plugin Guest`) with `--mock --plugins-dir ...` and verify **Diagnostics → `Plugins`** shows `Tier 2 Wasm` enabled with zero traps (`Idle (0 ms GPU)` when inactive).

### 7.5 Tier-2 Reference Plugins

* **Golden Aura (`Additive`, 0 swaps, contour glow):** [`plugins/golden-aura.gcplug/manifest.toml`](../plugins/golden-aura.gcplug/manifest.toml) · [`golden_aura.wgsl`](../plugins/golden-aura.gcplug/shaders/golden_aura.wgsl) · [`src/lib.rs`](../plugins/wasm-src/golden-aura/src/lib.rs)
* **Soap Bubble Play (`SrcOver`, 0 swaps, silhouette bounce/pop physics):** [`plugins/soap-bubble-play.gcplug/manifest.toml`](../plugins/soap-bubble-play.gcplug/manifest.toml) · [`soap_bubbles.wgsl`](../plugins/soap-bubble-play.gcplug/shaders/soap_bubbles.wgsl) · [`src/lib.rs`](../plugins/wasm-src/soap-bubble-play/src/lib.rs)
