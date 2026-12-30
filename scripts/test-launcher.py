#!/usr/bin/env python3
"""Parallel test launcher for GreenCam (local dev + git hooks).

Maps changed files to affected workspace crates / integration test targets and
executes them in parallel via `cargo nextest` (when installed) or a concurrent
test-binary worker pool (fallback when `cargo-nextest` is absent).

No third-party Python dependencies (stdlib only).
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass, field
import glob
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import threading
import time

ROOT = Path(__file__).resolve().parent.parent

# Static fallback workspace graph used only if `cargo metadata` cannot run
# (e.g., offline unit tests without cargo). Includes runtime + dev deps.
FALLBACK_DEPS: dict[str, set[str]] = {
    "greencam-core": set(),
    "greencam-ai": {"greencam-core"},
    "greencam-gpu": {"greencam-core"},
    "greencam-plugin": {"greencam-core", "greencam-gpu"},
    "greencam-io": {"greencam-core", "greencam-gpu", "greencam-plugin", "greencam-ai"},
    "greencam-ui": {
        "greencam-core",
        "greencam-ai",
        "greencam-gpu",
        "greencam-plugin",
        "greencam-io",
    },
}

# Crates/binaries that open wgpu/Vulkan devices; capped to 4 concurrent
# processes in fallback mode (mirroring `.config/nextest.toml` `[test-groups].gpu`).
# Running `greencam-ui` binaries with `--test-threads=1` in fallback mode also
# prevents AMD RADV VRAM OOM and intra-process global-logger races.
GPU_HEAVY_CRATES = {"greencam-gpu", "greencam-ui"}
GPU_HEAVY_BINARIES = {
    "fixture_declarative_proof_plugins",
    "fixture_tier2_proof_plugins",
    "matting_plugins_green_and_virtual_bg",
}

WORKSPACE_TRIGGER_FILES = {
    "Cargo.toml",
    "Cargo.lock",
    ".config/nextest.toml",
}

SCRIPT_CRATE_TRIGGERS: dict[str, tuple[str, str | None]] = {
    "scripts/bootstrap/MacOS.sh": ("greencam-io", "setup_helper"),
    "scripts/bootstrap/Windows.ps1": ("greencam-io", "setup_helper"),
    "scripts/simplify-onnx-model.py": ("greencam-ai", None),
    "scripts/export-paddle-onnx.py": ("greencam-ai", None),
}


@dataclass
class TestPlan:
    run_workspace: bool = False
    packages: set[str] = field(default_factory=set)
    # Integration test binaries: (crate_name, test_target_name)
    integration_tests: set[tuple[str, str]] = field(default_factory=set)
    # Crates where all integration tests should run (shared helper under tests/<dir>/)
    all_tests_packages: set[str] = field(default_factory=set)
    # Unit test filters inside a crate: (crate_name, filter_substring)
    unit_filters: set[tuple[str, str]] = field(default_factory=set)
    run_windows_vcam: bool = False
    ignored_files: list[str] = field(default_factory=list)

    def is_empty(self) -> bool:
        return not (
            self.run_workspace
            or self.packages
            or self.integration_tests
            or self.all_tests_packages
            or self.unit_filters
            or self.run_windows_vcam
        )


def normalize_rel(path: str) -> str:
    p = path.strip().replace("\\", "/")
    if p.startswith("./"):
        p = p[2:]
    return p


def load_workspace_graph(root: Path = ROOT) -> tuple[dict[str, str], dict[str, set[str]]]:
    """Return (dir_to_pkg, pkg_to_deps) from `cargo metadata --no-deps`."""
    try:
        proc = subprocess.run(
            ["cargo", "metadata", "--no-deps", "--format-version", "1"],
            cwd=root,
            capture_output=True,
            text=True,
            check=True,
        )
        data = json.loads(proc.stdout)
    except (OSError, subprocess.CalledProcessError, json.JSONDecodeError):
        dir_to_pkg = {f"crates/{name}": name for name in FALLBACK_DEPS}
        return dir_to_pkg, {k: set(v) for k, v in FALLBACK_DEPS.items()}

    workspace_ids = set(data.get("workspace_members", []))
    packages = [p for p in data.get("packages", []) if p.get("id") in workspace_ids]
    workspace_names = {p["name"] for p in packages}

    dir_to_pkg: dict[str, str] = {}
    deps: dict[str, set[str]] = {name: set() for name in workspace_names}
    for pkg in packages:
        name = pkg["name"]
        manifest_dir = Path(pkg["manifest_path"]).resolve().parent
        try:
            rel_dir = manifest_dir.relative_to(root.resolve()).as_posix()
        except ValueError:
            rel_dir = f"crates/{name}"
        dir_to_pkg[rel_dir] = name
        for dep in pkg.get("dependencies", []):
            dep_name = dep.get("name")
            if dep_name in workspace_names and dep_name != name:
                deps[name].add(dep_name)
    return dir_to_pkg, deps


def reverse_dependents(pkg: str, deps: dict[str, set[str]]) -> set[str]:
    """Compute pkg plus all transitive workspace reverse-dependents."""
    rev: dict[str, set[str]] = {name: set() for name in deps}
    for dependent, targets in deps.items():
        for target in targets:
            rev.setdefault(target, set()).add(dependent)

    visited: set[str] = set()
    stack = [pkg]
    while stack:
        cur = stack.pop()
        if cur in visited:
            continue
        visited.add(cur)
        stack.extend(rev.get(cur, ()))
    return visited


def plan_tests_for_files(
    files: list[str],
    dir_to_pkg: dict[str, str],
    deps: dict[str, set[str]],
    *,
    direct_only: bool = False,
) -> TestPlan:
    plan = TestPlan()
    crate_dirs = sorted(dir_to_pkg.items(), key=lambda kv: len(kv[0]), reverse=True)

    def add_crate_with_rdeps(pkg: str) -> None:
        if direct_only:
            plan.packages.add(pkg)
        else:
            plan.packages.update(reverse_dependents(pkg, deps))

    for raw in files:
        rel = normalize_rel(raw)
        if not rel:
            continue

        if rel in WORKSPACE_TRIGGER_FILES:
            plan.run_workspace = True
            continue

        if rel == "crates/greencam-io/windows-vcam" or rel.startswith(
            "crates/greencam-io/windows-vcam/"
        ):
            plan.run_windows_vcam = True
            continue

        if rel.startswith("plugins/"):
            # Proof plugins are exercised by greencam-plugin, greencam-io, and greencam-ui.
            for pkg in ("greencam-plugin", "greencam-io", "greencam-ui"):
                if pkg in deps:
                    add_crate_with_rdeps(pkg)
            continue

        if rel in SCRIPT_CRATE_TRIGGERS:
            pkg, unit_filter = SCRIPT_CRATE_TRIGGERS[rel]
            if pkg in deps:
                if unit_filter:
                    plan.unit_filters.add((pkg, unit_filter))
                else:
                    add_crate_with_rdeps(pkg)
            continue

        matched_crate = False
        for crate_dir, pkg in crate_dirs:
            prefix = crate_dir + "/"
            if not rel.startswith(prefix):
                continue
            matched_crate = True
            sub = rel[len(prefix) :]
            if sub.startswith("tests/"):
                rest = sub[len("tests/") :]
                # Top-level integration test file: crates/<pkg>/tests/<name>.rs
                if "/" not in rest and rest.endswith(".rs"):
                    plan.integration_tests.add((pkg, rest[:-3]))
                else:
                    # Shared helper module under tests/<subdir>/...
                    plan.all_tests_packages.add(pkg)
            elif sub.startswith("benches/") or sub.startswith("examples/"):
                plan.ignored_files.append(rel)
            elif (
                sub in ("Cargo.toml", "build.rs")
                or sub.startswith("src/")
                or sub.startswith("assets/")
                or sub.endswith(".wgsl")
            ):
                add_crate_with_rdeps(pkg)
            else:
                plan.ignored_files.append(rel)
            break

        if not matched_crate:
            plan.ignored_files.append(rel)

    # Deduplicate narrower targets already covered by a full package or workspace run.
    if plan.run_workspace:
        plan.packages.clear()
        plan.all_tests_packages.clear()
        plan.integration_tests.clear()
        plan.unit_filters.clear()
    else:
        plan.all_tests_packages -= plan.packages
        covered_tests = plan.packages | plan.all_tests_packages
        plan.integration_tests = {
            (pkg, test)
            for pkg, test in plan.integration_tests
            if pkg not in covered_tests
        }
        plan.unit_filters = {
            (pkg, flt) for pkg, flt in plan.unit_filters if pkg not in plan.packages
        }

    return plan


def detect_changed_files(
    *, staged: bool, base: str | None, explicit_files: list[str] | None, root: Path = ROOT
) -> list[str]:
    if explicit_files is not None:
        return explicit_files

    def git_lines(args: list[str]) -> list[str]:
        proc = subprocess.run(
            ["git", *args],
            cwd=root,
            capture_output=True,
            text=True,
            check=True,
        )
        return [line for line in proc.stdout.splitlines() if line.strip()]

    if staged:
        return git_lines(["diff", "--cached", "--name-only", "--diff-filter=ACMRD"])

    changed: set[str] = set()
    if base:
        changed.update(git_lines(["diff", "--name-only", f"{base}...HEAD"]))
        changed.update(git_lines(["diff", "--name-only", "HEAD"]))
    else:
        changed.update(git_lines(["diff", "--name-only", "HEAD"]))
    changed.update(git_lines(["ls-files", "--others", "--exclude-standard"]))
    return sorted(changed)


def has_nextest() -> bool:
    if shutil.which("cargo-nextest"):
        return True
    try:
        proc = subprocess.run(
            ["cargo", "nextest", "--version"],
            capture_output=True,
            text=True,
        )
        return proc.returncode == 0
    except OSError:
        return False


def prepare_env() -> dict[str, str]:
    """Pin Mesa lavapipe ICD on headless Linux (mirrors ci.yml Vulkan-Loader#2113 fix)."""
    env = os.environ.copy()
    if platform.system() != "Linux" or env.get("VK_DRIVER_FILES"):
        return env
    # Only pin lavapipe when no GPU render node is present (headless/container runner).
    if glob.glob("/dev/dri/renderD*"):
        return env
    arch = platform.machine()
    candidates = [
        f"/usr/share/vulkan/icd.d/lvp_icd.{arch}.json",
        "/usr/share/vulkan/icd.d/lvp_icd.amd64.json",
        "/usr/share/vulkan/icd.d/lvp_icd.json",
    ]
    for path in candidates:
        if os.path.isfile(path):
            env["VK_DRIVER_FILES"] = path
            break
    return env


def build_nextest_command(
    plan: TestPlan,
    *,
    jobs: int,
    partition: str | None = None,
    profile: str | None = None,
) -> list[str]:
    cmd = [
        "cargo",
        "nextest",
        "run",
        "--locked",
        "--test-threads",
        str(jobs),
        "--no-tests=pass",
    ]
    if profile:
        cmd.extend(["--profile", profile])
    if partition:
        cmd.extend(["--partition", partition])

    if plan.run_workspace:
        cmd.append("--workspace")
        return cmd

    all_pkgs = sorted(
        plan.packages
        | plan.all_tests_packages
        | {pkg for pkg, _ in plan.integration_tests}
        | {pkg for pkg, _ in plan.unit_filters}
    )
    for pkg in all_pkgs:
        cmd.extend(["-p", pkg])

    # When every selected package runs all its tests, no filterset is needed.
    if not (plan.all_tests_packages or plan.integration_tests or plan.unit_filters):
        return cmd

    clauses: list[str] = []
    for pkg in sorted(plan.packages):
        clauses.append(f"package({pkg})")
    for pkg in sorted(plan.all_tests_packages):
        clauses.append(f"(package({pkg}) & kind(test))")
    for pkg, test_name in sorted(plan.integration_tests):
        clauses.append(f"(package({pkg}) & binary(={test_name}))")
    for pkg, flt in sorted(plan.unit_filters):
        clauses.append(f"(package({pkg}) & test({flt}))")
    cmd.extend(["-E", " | ".join(clauses)])
    return cmd


def run_fallback_parallel(
    plan: TestPlan, *, jobs: int, env: dict[str, str], dry_run: bool, root: Path = ROOT
) -> int:
    """Compile targeted test binaries once, then execute binaries concurrently."""
    build_cmds: list[tuple[list[str], str | None]] = []
    if plan.run_workspace:
        build_cmds.append((["cargo", "test", "--locked", "--workspace", "--no-run"], None))
    else:
        if plan.packages:
            args = ["cargo", "test", "--locked", "--no-run"]
            for pkg in sorted(plan.packages):
                args.extend(["-p", pkg])
            build_cmds.append((args, None))
        for pkg in sorted(plan.all_tests_packages):
            build_cmds.append(
                (["cargo", "test", "--locked", "--no-run", "-p", pkg, "--tests"], None)
            )
        for pkg, test_name in sorted(plan.integration_tests):
            build_cmds.append(
                (
                    ["cargo", "test", "--locked", "--no-run", "-p", pkg, "--test", test_name],
                    None,
                )
            )
        for pkg, flt in sorted(plan.unit_filters):
            build_cmds.append(
                (["cargo", "test", "--locked", "--no-run", "-p", pkg, "--lib"], flt)
            )

    if dry_run:
        for cmd, flt in build_cmds:
            suffix = f" (filter: {flt})" if flt else ""
            print(f"[dry-run fallback] {' '.join(cmd)}{suffix}")
        print(f"[dry-run fallback] execute compiled test binaries concurrently (jobs={jobs})")
        return 0

    print(
        "note: cargo-nextest not found; using parallel binary runner "
        "(install: cargo install cargo-nextest --locked)",
        flush=True,
    )

    executables: list[tuple[str, str, str, str | None, str]] = []
    seen: set[tuple[str, str | None]] = set()
    for base_cmd, flt in build_cmds:
        proc = subprocess.run(
            [*base_cmd, "--message-format=json-render-diagnostics"],
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
        )
        if proc.returncode != 0:
            if proc.stderr:
                sys.stderr.write(proc.stderr)
            return proc.returncode
        for line in proc.stdout.splitlines():
            if not line.startswith("{"):
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            if msg.get("reason") != "compiler-artifact":
                continue
            exe = msg.get("executable")
            if not exe or not msg.get("profile", {}).get("test", False):
                continue
            key = (exe, flt)
            if key in seen:
                continue
            seen.add(key)
            manifest_path = Path(msg["manifest_path"])
            manifest_dir = str(manifest_path.parent)
            pkg_name = manifest_path.parent.name
            target_name = msg["target"]["name"]
            executables.append((pkg_name, target_name, exe, flt, manifest_dir))

    if not executables:
        print("No test binaries matched.")
        return 0

    gpu_sem = threading.Semaphore(min(4, max(1, jobs)))
    print(f"Running {len(executables)} test binaries in parallel (workers={jobs})...", flush=True)
    t0 = time.monotonic()

    def run_one(item: tuple[str, str, str, str | None, str]) -> tuple[str, int, float, str]:
        pkg_name, target_name, exe, flt, manifest_dir = item
        is_gpu = pkg_name in GPU_HEAVY_CRATES or target_name in GPU_HEAVY_BINARIES
        cmd = [exe]
        if flt:
            cmd.append(flt)
        if is_gpu:
            # Avoid intra-binary GPU thread contention when running multiple GPU binaries.
            cmd.append("--test-threads=1")
        sub_env = env.copy()
        sub_env["CARGO_MANIFEST_DIR"] = manifest_dir
        label = f"{pkg_name}::{target_name}" + (f" [{flt}]" if flt else "")
        start = time.monotonic()
        if is_gpu:
            with gpu_sem:
                res = subprocess.run(cmd, cwd=manifest_dir, env=sub_env, capture_output=True, text=True)
        else:
            res = subprocess.run(cmd, cwd=manifest_dir, env=sub_env, capture_output=True, text=True)
        return label, res.returncode, time.monotonic() - start, res.stdout + res.stderr

    failures: list[tuple[str, int, str]] = []
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        futures = [pool.submit(run_one, item) for item in executables]
        for fut in as_completed(futures):
            label, rc, dt, out = fut.result()
            status = "PASS" if rc == 0 else "FAIL"
            print(f"  [{status}] {label} ({dt:.2f}s)", flush=True)
            if rc != 0:
                failures.append((label, rc, out))

    elapsed = time.monotonic() - t0
    if failures:
        for label, rc, out in failures:
            print(f"\n--- FAILURE: {label} (exit {rc}) ---", file=sys.stderr)
            print(out, file=sys.stderr)
        print(
            f"\n{len(failures)}/{len(executables)} test binaries failed in {elapsed:.2f}s.",
            file=sys.stderr,
        )
        return 1

    print(f"All {len(executables)} test binaries passed in {elapsed:.2f}s.")
    return 0


def run_windows_vcam(*, dry_run: bool, env: dict[str, str], root: Path = ROOT) -> int:
    if platform.system() != "Windows":
        print("Skipping crates/greencam-io/windows-vcam tests (Windows-only crate).")
        return 0
    cmd = [
        "cargo",
        "test",
        "--locked",
        "--manifest-path",
        "crates/greencam-io/windows-vcam/Cargo.toml",
    ]
    if dry_run:
        print(f"[dry-run] {' '.join(cmd)}")
        return 0
    return subprocess.run(cmd, cwd=root, env=env).returncode


def print_plan_summary(plan: TestPlan, files: list[str] | None) -> None:
    if files is not None:
        print(f"Changed files ({len(files)}):")
        for f in files[:20]:
            print(f"  - {f}")
        if len(files) > 20:
            print(f"  ... (+{len(files) - 20} more)")
    if plan.run_workspace:
        print("Resolved test scope: full workspace")
        return
    parts: list[str] = []
    if plan.packages:
        parts.append(f"packages={sorted(plan.packages)}")
    if plan.all_tests_packages:
        parts.append(f"all-tests={sorted(plan.all_tests_packages)}")
    if plan.integration_tests:
        parts.append(
            "integration="
            + str([f"{p}::{t}" for p, t in sorted(plan.integration_tests)])
        )
    if plan.unit_filters:
        parts.append(
            "unit=" + str([f"{p}::{f}" for p, f in sorted(plan.unit_filters)])
        )
    if plan.run_windows_vcam:
        parts.append("windows-vcam=true")
    print(f"Resolved test scope: {', '.join(parts) if parts else 'none'}")


def run_self_test() -> int:
    dir_to_pkg = {f"crates/{name}": name for name in FALLBACK_DEPS}
    deps = {k: set(v) for k, v in FALLBACK_DEPS.items()}

    # 1. Docs-only change skips Rust tests.
    p = plan_tests_for_files(["docs/README.md", "README.md"], dir_to_pkg, deps)
    assert p.is_empty(), f"expected empty plan, got {p}"

    # 2. Single integration test file runs only that test binary.
    p = plan_tests_for_files(
        ["crates/greencam-gpu/tests/shader_compile.rs"], dir_to_pkg, deps
    )
    assert not p.run_workspace and not p.packages
    assert p.integration_tests == {("greencam-gpu", "shader_compile")}, p
    cmd = build_nextest_command(p, jobs=4)
    assert "-E" in cmd and "package(greencam-gpu) & binary(=shader_compile)" in cmd[-1], cmd

    # 3. Leaf crate src edit runs only that crate.
    p = plan_tests_for_files(["crates/greencam-ui/src/app/persistence.rs"], dir_to_pkg, deps)
    assert p.packages == {"greencam-ui"}, p

    # 4. Core crate src edit fans out to all reverse-dependents.
    p = plan_tests_for_files(["crates/greencam-core/src/frame.rs"], dir_to_pkg, deps)
    assert p.packages == set(FALLBACK_DEPS.keys()), p

    # 5. Direct-only limits core edit to greencam-core.
    p = plan_tests_for_files(
        ["crates/greencam-core/src/frame.rs"], dir_to_pkg, deps, direct_only=True
    )
    assert p.packages == {"greencam-core"}, p

    # 6. Plugin fixture edit triggers plugin + io + ui.
    p = plan_tests_for_files(
        ["plugins/tint-color.gcplug/manifest.toml"], dir_to_pkg, deps
    )
    assert p.packages == {"greencam-plugin", "greencam-io", "greencam-ui"}, p

    # 7. Root Cargo.toml triggers full workspace.
    p = plan_tests_for_files(["Cargo.toml"], dir_to_pkg, deps)
    assert p.run_workspace and not p.packages, p

    # 8. Windows-vcam is isolated from workspace packages.
    p = plan_tests_for_files(
        ["crates/greencam-io/windows-vcam/src/ipc.rs"], dir_to_pkg, deps
    )
    assert p.run_windows_vcam and not p.packages, p

    # 9. Bootstrap script triggers targeted setup_helper unit tests.
    p = plan_tests_for_files(["scripts/bootstrap/MacOS.sh"], dir_to_pkg, deps)
    assert p.unit_filters == {("greencam-io", "setup_helper")}, p

    # 10. Mixed crate src + integration test deduplicates cleanly.
    p = plan_tests_for_files(
        [
            "crates/greencam-ui/src/main.rs",
            "crates/greencam-ui/tests/preview_window.rs",
            "crates/greencam-core/tests/app_dirs_identity.rs",
        ],
        dir_to_pkg,
        deps,
    )
    assert p.packages == {"greencam-ui"}
    assert p.integration_tests == {("greencam-core", "app_dirs_identity")}
    cmd = build_nextest_command(p, jobs=4)
    assert "package(greencam-ui)" in cmd[-1]
    assert "package(greencam-core) & binary(=app_dirs_identity)" in cmd[-1]

    print("test-launcher self-test: 10/10 passed")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run affected GreenCam Rust tests in parallel."
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--staged",
        action="store_true",
        help="Inspect staged files.",
    )
    mode.add_argument(
        "--base",
        metavar="REF",
        help="Inspect files changed relative to git ref REF plus working tree.",
    )
    mode.add_argument(
        "--files",
        nargs="+",
        metavar="PATH",
        help="Inspect explicit workspace-relative file paths.",
    )
    mode.add_argument(
        "--all",
        action="store_true",
        help="Run the entire workspace test suite in parallel.",
    )
    mode.add_argument(
        "--self-test",
        action="store_true",
        help="Run internal unit tests for file-to-test mapping.",
    )
    parser.add_argument(
        "--direct-only",
        action="store_true",
        help="Only test directly touched crates without reverse-dependents.",
    )
    parser.add_argument(
        "-j",
        "--jobs",
        type=int,
        default=os.cpu_count() or 4,
        help="Parallel test workers (default: CPU count).",
    )
    parser.add_argument(
        "--partition",
        metavar="SPEC",
        help="Forward cargo-nextest --partition (e.g. hash:1/4).",
    )
    parser.add_argument(
        "--profile",
        metavar="NAME",
        help="Forward cargo-nextest --profile (e.g. ci).",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print resolved scope and commands without executing tests.",
    )
    args = parser.parse_args(argv)

    if args.self_test:
        return run_self_test()

    jobs = max(1, args.jobs)
    env = prepare_env()

    if args.all:
        plan = TestPlan(run_workspace=True)
        files = None
    else:
        files = detect_changed_files(
            staged=args.staged, base=args.base, explicit_files=args.files
        )
        if not files:
            print("No changed files detected; skipping tests.")
            return 0
        dir_to_pkg, deps = load_workspace_graph()
        plan = plan_tests_for_files(
            files, dir_to_pkg, deps, direct_only=args.direct_only
        )

    print_plan_summary(plan, files)
    if plan.is_empty():
        print("No Rust test targets affected by these changes.")
        return 0

    rc = 0
    has_ws_work = (
        plan.run_workspace
        or bool(plan.packages)
        or bool(plan.all_tests_packages)
        or bool(plan.integration_tests)
        or bool(plan.unit_filters)
    )
    if has_ws_work:
        if has_nextest():
            cmd = build_nextest_command(
                plan, jobs=jobs, partition=args.partition, profile=args.profile
            )
            if args.dry_run:
                print(f"[dry-run] {' '.join(cmd)}")
            else:
                print(f"Running: {' '.join(cmd)}", flush=True)
                rc = subprocess.run(cmd, cwd=ROOT, env=env).returncode
        else:
            if args.partition:
                print(
                    "error: --partition requires cargo-nextest "
                    "(install: cargo install cargo-nextest --locked)",
                    file=sys.stderr,
                )
                return 2
            rc = run_fallback_parallel(plan, jobs=jobs, env=env, dry_run=args.dry_run)

    if rc == 0 and plan.run_windows_vcam:
        rc = run_windows_vcam(dry_run=args.dry_run, env=env)

    return rc


if __name__ == "__main__":
    raise SystemExit(main())
