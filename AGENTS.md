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
  greencam-companion, greencam-ai, greencam-plugin, greencam-gpu, greencam-ui}` + `plugins/`
  (first-party examples).
* One-way, acyclic dependencies: `greencam-ui` → {`io`, `companion`, `ai`, `plugin`, `gpu`} →
  `greencam-core`. `greencam-core` must not know wgpu, ONNX, Wasm, cameras, or a display server.
* Platform code lives only in `greencam-io` behind the `Capture`/`Output` traits, split by
  `#[cfg(target_os)]`. No other crate links a platform framework directly. Design doc **§9** is the
  host-boundary contract (per-OS capture, virtual camera, named host states, the OS-blind rule).
* `docs/` holds design and research documents; `docs/greencam_architecture_design_document.md` owns
  the architecture. **Every** document lives under `docs/` with its metadata block — see
  **Documents** below. `boneyard/docs/` belongs to the v1 app and its image links — leave it there.
* `boneyard/` is the frozen JS/BodyPix app: bug fixes only, never features. Every new capability
  is Rust.
* `netlify.toml` (repo root) publishes `boneyard/dist/` — the live v1 site. Deploy settings are in
  the repo, so anything that moves v1 files moves that file in the same commit.
* Model weights, ONNX runtimes, and captured frames are downloaded artifacts — never committed.

## Documents

* Every document lives under `docs/`, tracked in git, added in the same commit that creates it.
  Root `README.md` and this file are tool/app files and are exempt; `docs/README.md` is **not**.
* **Before creating, changing, or committing anything under `docs/`, read
  [`docs/README.md`](docs/README.md).** It owns the rules in full: the metadata block, the status
  vocabulary and who sets each status, the `date` rule, what the `docs-status` workflow writes, and
  the doc gate. A document with a stale block is not done, and a missing or malformed block is a
  failed `python3 scripts/check-docs.py` gate, not a style note.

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

## Developer onboarding

1. Run your platform bootstrap script under `scripts/bootstrap/` (`ArchLinux.sh`, `Ubuntu.sh`,
   `MacOS.sh`, or `Windows.ps1`).
2. Install the git pre-commit hooks once per clone (activates `.pre-commit-config.yaml` for
   `rayloc` secret scanning and parallel affected-file tests):

```sh
pip install pre-commit   # or: brew install pre-commit / cargo install prek
pre-commit install       # once per clone (or: prek install)
```

3. *(Optional)* Install `cargo-nextest` (`cargo install cargo-nextest --locked`) for per-test
   process parallelism matching CI (`.config/nextest.toml`). When absent, `scripts/test-launcher.py`
   falls back to running matched test binaries concurrently.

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

## Version bumps

Update all of the following together in a `chore(release): bump version to X.Y.Z` commit:

1. `Cargo.toml` — `[workspace.package] version`
2. `crates/greencam-io/windows-vcam/Cargo.toml` — `[package] version` (excluded from the root workspace)
3. `packaging/linux/com.greencam.GreenCam.appdata.xml` — prepend a `<release version="X.Y.Z" date="YYYY-MM-DD">` entry
4. Regenerate both lockfiles so CI `--locked` checks pass:
   ```sh
   cargo update --workspace --offline
   cargo update --manifest-path crates/greencam-io/windows-vcam/Cargo.toml -p greencam-media-source --offline
   ```
   (Fallback without `--offline` if Cargo needs index metadata.)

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
python3 scripts/test-launcher.py   # parallel tests for changed files/crates only
cargo bench   # compare against the recorded baseline
python3 scripts/check-docs.py   # metadata block + tables + links + line citations on docs/**.md
rayloc scan --staged
```

* **Do not run the full test suite (`cargo test --workspace` or `scripts/test-launcher.py --all`)
  in every working session after code changes.** Rely on the `pre-commit` git hook (or run
  `python3 scripts/test-launcher.py` directly) to execute only the tests related to the changed
  files/crates in parallel.
* When only documentation files change (`docs/**`, `README.md`, `AGENTS.md`), both `pre-commit`
  and `scripts/test-launcher.py` skip Rust tests so feedback stays instant — run
  `python3 scripts/check-docs.py --strict` only.
* Reserve full-workspace runs (`python3 scripts/test-launcher.py --all`) for workspace-wide edits
  (`Cargo.toml`, `Cargo.lock`, `.config/nextest.toml`, `greencam-core`); GitHub Actions
  (`.github/workflows/ci.yml`) runs the full sharded OS matrix via `cargo-nextest` on PRs and
  `main`.

Capture, v4l2loopback, PipeWire, and camera-extension tests need real hardware: keep them behind
`#[ignore]`, put the exact setup command in the test's comment
(e.g. `sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`), and unit-test logic against mock
frames. Local gates still apply before pushing; CI runs the sharded test/lint workflow (`ci.yml`)
and the document status writer (`docs-status.yml`, see [`docs/README.md`](docs/README.md)).

## Boundaries

* No GPL/AGPL dependency enters the Apache-2.0 core: check the license of every new crate in the
  PR. No model weights are bundled in the repo or base installer; the Model Manager offers
  user-initiated direct downloads for permissive models (PP-MattingV2-STDC1, PP-HumanSegV2-Lite,
  Apache-2.0) and BEN3 (MIT + embedded Meta DINOv3 License, displayed transparently on its Model
  Manager card), while RVM (GPL-3.0) uses guided manual import only (no in-app download; AM-36).
* New dependency requires a PR note: license, MSRV, build-time cost, and why the workspace cannot
  do it.
* `unsafe` is confined to `greencam-io` platform modules, `greencam-gpu` HAL interop (`as_hal` /
  `create_texture_from_hal`) and the plugin FFI boundary, each block
  with a `// SAFETY:` line. Panics never cross `extern "C"` — `catch_unwind` at every boundary.
* Plugin ABI is plain `#[repr(C)]` with compile-time size assertions; plugins never touch raw frame
  memory.
* Do not extend `boneyard/`, and do not commit `dist/`, `node_modules/`, model weights, or `.env`.
