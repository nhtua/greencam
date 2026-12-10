# GreenCam — how we work

Architecture is owned by `docs/greencam_architecture_design_document.md`: it explains *what* we
build and *why*. This file is only about *how* an agent works here. Read **§8** of the design doc
before touching capture, inference, compositing, or virtual-camera code — it records which claims
research verified and which were corrected. Read **§9** before touching anything that touches the OS:
capture backends, virtual-camera sinks, permissions, install steps. Do not re-litigate architecture
inside a PR.

## Repository structure (Rust)

The layout below is the **plan**: a crate directory appears in `crates/` only when its code lands,
and joins `[workspace] members` in the same commit.

* Cargo workspace at the repo root: `Cargo.toml` + `crates/{greencam-core, greencam-io,
  greencam-ai, greencam-plugin, greencam-gpu, greencam-ui}` + `plugins/` (first-party examples).
  Today: `greencam-core` only.
* One-way, acyclic dependencies: `greencam-ui` → {`io`, `ai`, `plugin`, `gpu`} → `greencam-core`.
  `greencam-core` must not know wgpu, ONNX, Wasm, cameras, or a display server.
* Platform code lives only in `greencam-io` behind the `Capture`/`Output` traits, split by
  `#[cfg(target_os)]`. No other crate links a platform framework directly. Design doc **§9** is the
  host-boundary contract (per-OS capture, virtual camera, named host states, the OS-blind rule).
* `docs/` holds design and research documents; `docs/greencam_architecture_design_document.md` owns
  the architecture. **Every** document lives under `docs/` with its metadata block — see
  **Documents and their metadata** below. `boneyard/docs/` belongs to the v1 app and its image
  links — leave it there.
* `boneyard/` is the frozen JS/BodyPix app: bug fixes only, never features. Every new capability
  is Rust.
* `netlify.toml` (repo root) publishes `boneyard/dist/` — the live v1 site. Deploy settings are in
  the repo, so anything that moves v1 files moves that file in the same commit.
* Model weights, ONNX runtimes, and captured frames are downloaded artifacts — never committed.

## Documents and their metadata

* **Every document lives under `docs/` and is tracked in git**, added in the same commit that
  creates it. No design doc, spec, plan, UI/UX sheet, research note, or decision record goes in the
  repo root, in `crates/`, in a chat log, or in an email. Root `README.md` and `AGENTS.md` are
  tool/app files and are exempt — `docs/README.md` is **not** exempt: it is a document, carries the
  block below, and is the process index of everything under `docs/`. A `docs/` subdirectory may carry
  its own `README.md` index (e.g. `docs/design/README.md` for the v2 stack); it carries a block too.
* **Every file under `docs/` opens with a 6-line metadata block**: nothing before line 1, keys
  lowercase in this order, one value per line, blank line 7, the `#` title on line 8.

  ```markdown
  ---
  type: architecture | spec | plan | ui-ux | research | process
  summary: one sentence — what this document decides
  status: drafting
  date: 2026-12-09
  ---
  ```

* `status` vocabulary — the pre-PR value is the author's, the rest are reserved:

  | Status | Who sets it | Meaning |
  | :--- | :--- | :--- |
  | `drafting` (or any free value the author writes) | author or agent, locally | pre-PR work; anything before a pull request |
  | `await-reviewing` | CI on merge, **only** when the PR carries the `submit-for-review` label | merged, but more people must read it before it enters development |
  | `approved` | CI on merge, when the PR has no `submit-for-review` label | accepted as authority; changing it takes an amendment |
  | `WIP` | human | **the feature the document describes is in progress — in development** (not a statement about the document being edited) |
  | `Done` | human | the feature it describes is in the mainline |
  | `Outdated` | **human only** | the document is no longer true; CI never sets it and never overwrites it |

* `date` is the **last material change** (`yyyy-mm-dd`, the UTC day). A material change, a status
  transition and the date bump go in the **same commit** — a document with a stale block is not done.
* `WIP` and `Done` describe the state of the **feature** the document describes; `drafting`,
  `await-reviewing` and `approved` describe the review state of the **document**. The plain-language
  legend lives in `docs/README.md`.
* `.github/workflows/docs-status.yml` is the only status CI writes: on a merge to `main`/`master` it
  sets `approved`, or `await-reviewing` when the pull request carries the `submit-for-review` label,
  and it bumps `date`. Documents that must pass through several people before development starts
  travel with that label. Humans own `WIP`, `Done` and `Outdated`.
* CI reads the PR's labels **when it runs** (at merge time), not as a snapshot: labels moved after a
  merge are picked up by the next run. Accepted trade-off — an edge case is corrected by hand, which
  is what the human-owned statuses are for. Do not build label-timestamp matching for it.
* Agents read the block **before** the body: it says what the document is for and whether it is
  allowed to change. `python3 scripts/check-docs.py` is the gate for the block (plus tables, links
  and line citations) — a missing or malformed block is a failed gate, not a style note.

## Skills to invoke (superpowers + ponytail)

Announce the skill you are using, and invoke it **before** exploring, planning, or editing.

| Situation | Skill |
| :--- | :--- |
| New feature, new behavior, new crate | `brainstorming` → `writing-plans` → `incremental-implementation` |
| Bug, test failure, dropped frames, "slower than yesterday" | `systematic-debugging` before any fix |
| Writing logic or fixing behavior | `test-driven-development` (red → green → refactor) |
| Choosing the size of a change | `ponytail` — smallest change that fully solves the task |
| Frame budget, allocation, throughput work | `rust-performance` |
| Starting isolated feature work | `using-git-worktrees` |
| Two or more independent tasks | `dispatching-parallel-agents` / `subagent-driven-development` |
| Reviewing a diff, yours or someone else's | `requesting-code-review` / `code-review-and-quality` |
| About to say "done" | `verification-before-completion` |

Ponytail is the default on every coding task here. Its one exception is non-negotiable: **never
make a change smaller by dropping measurement, the per-frame budget, or the plugin ABI.**

## Git workflow

* One worktree per feature. Prefer `tools.opencode.worktree_create` then `session.move` into it;
  fallback is `git worktree add ../greencam-<name> -b feat/<short-name> origin/main`. Run
  `git worktree list` before removing anything, and never remove a worktree you did not create
  without confirmation.
* Branch prefixes: `feat/`, `fix/`, `spike/`. A `spike/` branch may be deleted — its deliverable is
  a written conclusion appended to the design doc, not a merged branch.
* Commit messages: history here is mostly plain sentences (`fix a misplaced semicolon so model
  reloads only when needed`); adopt Conventional Commits going forward (`feat:`, `fix:`, `chore:`),
  one commit per plan task, each one buildable and formatted. No secrets, no generated artifacts,
  no "wip".
* Keep `main` linear: `git rebase origin/main`, integrate through a PR, never force-push `main`.
* Do not use `[skip ci]`. The one workflow CI runs (`docs-status`) is the rule that keeps document
  status honest, and the local gates below are the code gates; skipping CI on a docs commit is
  silently skipping the status rule.
* PRs that touch the hot path must include measured frame-time numbers before and after. No
  numbers, no merge.

## Rust performance discipline

* Measure on the current branch **before** optimizing: `cargo bench` (criterion in `benches/`) and
  per-stage frame-time histograms (capture → preprocess → inference → composite → output). Report
  median *and* p95, not a single run.
* Nothing allocates in the render loop: no `Vec::new()`, no per-frame texture/buffer/bind-group/
  pipeline creation, no `format!`, no clone of frame data. Pre-size and reuse the ping-pong targets.
* Frames move GPU → GPU. Whole-frame copies through Rust slices are banned; per-frame CPU contact
  is ingest staging, the 3-slot mapped readback ring, and one model-input-sized readback (§3 Stage 2,
  196,608 B at 256² / 786,432 B at 512²) for the inference plane. A 1080p CPU frame copy is a bug.
* Gates are median **and** p95 per stage; the system gate is total active frame time p95 ≤ 11.5 ms
  (§5). A milestone may not pass on mock frames beyond M2. `cargo bench` has no baseline until the
  first hot-path crate lands at M1: no baseline, no merge.
* Profile, then change one thing, then re-measure. LTO, `codegen-units`, `target-cpu`, and PGO are
  the last 5% — apply them only after a profile names a hot function.
* A stage over its §5 budget is a design-doc change with a written number. Never quietly
  re-baseline the budget, and never disable a check to get green.

## Secrets in git history — rayloc

rayloc (`nhtua/rayloc`) is the repo's secret scanner; it scans staged diffs and blocks commits.

```sh
curl -fsSL https://raw.githubusercontent.com/nhtua/rayloc/main/install.sh | sh   # → ~/.local/bin
rayloc hook install          # run once per clone; respects core.hooksPath and linked worktrees
rayloc scan --staged         # what the hook runs
rayloc scan --diff main      # everything staged + unstaged vs main
rayloc scan .                # whole directory
```

* False positive → `rayloc accept <ID>` (writes the ID to `.rayloc.yaml`; never paste the secret
  value into a shell command). Line-level: `# rayloc:ignore`. Fixtures/snapshots: `.raylocignore`.
* Exit codes: `0` clean, `1` findings, `2` config error **or incomplete scan** — a `2` is not a pass.
* rayloc does not support Windows: on that platform, run scans from the Linux/macOS side.

## Verification gates

"Done" means the commands ran and their output is in the report:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --workspace
cargo bench   # compare against the recorded baseline
python3 scripts/check-docs.py   # metadata block + tables + links + line citations on docs/**.md
rayloc scan --staged
```

Capture, v4l2loopback, PipeWire, and camera-extension tests need real hardware: keep them behind
`#[ignore]`, put the exact setup command in the test's comment
(e.g. `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`), and unit-test logic against mock
frames. CI in this repo is exactly one workflow — `docs-status`, the document status writer (see
**Documents and their metadata**). Every code gate is still local: a gate skipped locally ships
unverified, and a green CI tab is not a code gate.

## Boundaries

* No GPL/AGPL dependency enters the Apache-2.0 core: check the license of every new crate in the
  PR. RVM (GPL-3.0) weights stay out-of-tree and user-loaded; MODNet (Apache-2.0) ships by default.
* New dependency requires a PR note: license, MSRV, build-time cost, and why the workspace cannot
  do it.
* `unsafe` is confined to `greencam-io` platform modules, `greencam-gpu` HAL interop (`as_hal` /
  `create_texture_from_hal`) and the plugin FFI boundary, each block
  with a `// SAFETY:` line. Panics never cross `extern "C"` — `catch_unwind` at every boundary.
* Plugin ABI is plain `#[repr(C)]` with compile-time size assertions; plugins never touch raw frame
  memory.
* Do not extend `boneyard/`, and do not commit `dist/`, `node_modules/`, model weights, or `.env`.
