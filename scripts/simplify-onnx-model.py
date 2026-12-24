#!/usr/bin/env python3
"""Simplify an ONNX model with onnxsim and fold static Pad nodes.

Ensures `onnx` and `onnxsim` are available (creating an isolated venv under
`$XDG_CACHE_HOME/greencam/onnxsim-venv` or `~/.cache/greencam/onnxsim-venv` if
needed), re-execs inside that venv, runs `onnxsim.simplify`, verifies the
output atomically, and prints unbuffered `[STEP N/4]` progress markers.
"""

from __future__ import annotations

import argparse
import importlib.util
import os
import subprocess
import sys
from pathlib import Path


def log(message: str) -> None:
    print(message, flush=True)


def err(message: str) -> None:
    print(f"error: {message}", file=sys.stderr, flush=True)


def default_venv_dir() -> Path:
    xdg_cache = os.environ.get("XDG_CACHE_HOME", "").strip()
    if xdg_cache:
        return Path(xdg_cache) / "greencam" / "onnxsim-venv"
    return Path.home() / ".cache" / "greencam" / "onnxsim-venv"


def parse_shape_specs(specs: list[str] | None) -> dict[str, list[int]] | None:
    if not specs:
        return None
    shapes: dict[str, list[int]] = {}
    for spec in specs:
        if ":" in spec:
            name, dims_raw = spec.rsplit(":", 1)
            name = name.strip()
            if not name:
                raise ValueError(f"invalid --shape value {spec!r}: empty input name")
        else:
            name = ""
            dims_raw = spec
        if not dims_raw.strip():
            raise ValueError(f"invalid --shape value {spec!r}: empty dimensions")
        dims: list[int] = []
        for token in dims_raw.split(","):
            token = token.strip()
            try:
                value = int(token)
            except ValueError as exc:
                raise ValueError(
                    f"invalid --shape value {spec!r}: dimension {token!r} is not an integer"
                ) from exc
            if value <= 0:
                raise ValueError(
                    f"invalid --shape value {spec!r}: dimension {value} must be positive"
                )
            dims.append(value)
        shapes[name] = dims
    return shapes


def has_onnx_and_onnxsim() -> bool:
    return (
        importlib.util.find_spec("onnx") is not None
        and importlib.util.find_spec("onnxsim") is not None
    )


def venv_has_packages(venv_python: Path) -> bool:
    result = subprocess.run(
        [str(venv_python), "-c", "import onnx, onnxsim"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    return result.returncode == 0


def ensure_venv_with_packages(venv_dir: Path) -> Path:
    venv_python = venv_dir / "bin" / "python"
    venv_pip = venv_dir / "bin" / "pip"

    if venv_python.is_file() and venv_has_packages(venv_python):
        log(f"Reusing existing venv: {venv_dir}")
        return venv_python

    venv_dir.parent.mkdir(parents=True, exist_ok=True)
    if not venv_python.is_file() or not venv_pip.is_file():
        log(f"Creating virtual environment at {venv_dir}...")
        sys.stdout.flush()
        subprocess.run(
            [sys.executable, "-m", "venv", str(venv_dir)],
            check=True,
        )

    log(f"Installing onnx and onnxsim into {venv_dir}...")
    sys.stdout.flush()
    install_env = os.environ.copy()
    install_env["PYTHONUNBUFFERED"] = "1"
    subprocess.run(
        [str(venv_pip), "install", "--upgrade", "pip", "onnx", "onnxsim"],
        env=install_env,
        check=True,
    )

    if not venv_has_packages(venv_python):
        raise RuntimeError(
            f"failed to import onnx and onnxsim in {venv_python} after installation"
        )
    return venv_python


def reexec_in_venv(venv_python: Path, orig_argv: list[str]) -> None:
    env = os.environ.copy()
    env["GREENCAM_ONNXSIM_IN_VENV"] = "1"
    env["PYTHONUNBUFFERED"] = "1"
    child_argv = [str(venv_python), "-u", str(Path(__file__).resolve()), *orig_argv]
    if "--in-venv" not in orig_argv:
        child_argv.append("--in-venv")
    log(f"Re-executing under {venv_python}...")
    sys.stdout.flush()
    sys.stderr.flush()
    os.execve(str(venv_python), child_argv, env)


def parse_const_f32_specs(specs: list[str] | None) -> dict[str, float] | None:
    if not specs:
        return None
    consts: dict[str, float] = {}
    for spec in specs:
        if "=" not in spec:
            raise ValueError(
                f"invalid --const-f32 value {spec!r}: expected NAME=VALUE"
            )
        name, val_raw = spec.split("=", 1)
        name = name.strip()
        if not name:
            raise ValueError(
                f"invalid --const-f32 value {spec!r}: empty input name"
            )
        try:
            value = float(val_raw.strip())
        except ValueError as exc:
            raise ValueError(
                f"invalid --const-f32 value {spec!r}: {val_raw!r} is not a float"
            ) from exc
        consts[name] = value
    return consts


def freeze_f32_inputs(model: object, consts: dict[str, float]) -> int:
    """Replace named float32 graph inputs with constant initializers."""
    from onnx import TensorProto, helper

    frozen = 0
    for name, value in consts.items():
        idx = next(
            (i for i, inp in enumerate(model.graph.input) if inp.name == name),
            None,
        )
        if idx is None:
            raise ValueError(f"--const-f32 input {name!r} not found in graph inputs")
        inp = model.graph.input[idx]
        elem_type = inp.type.tensor_type.elem_type
        if elem_type != TensorProto.FLOAT:
            raise ValueError(
                f"--const-f32 input {name!r} has elem_type={elem_type}, expected FLOAT (1)"
            )
        dims = [d.dim_value or 1 for d in inp.type.tensor_type.shape.dim]
        count = 1
        for d in dims:
            count *= d
        init = helper.make_tensor(
            name=name,
            data_type=TensorProto.FLOAT,
            dims=dims,
            vals=[value] * count,
        )
        del model.graph.input[idx]
        model.graph.initializer.append(init)
        frozen += 1
    return frozen


def trim_empty_pad_constant_value(graph: object) -> int:
    """Remove empty optional 3rd input ('') on Pad nodes for ORT MIGraphX EP."""
    trimmed = 0
    for node in graph.node:
        if node.op_type == "Pad" and len(node.input) == 3 and node.input[2] == "":
            del node.input[2]
            trimmed += 1
    return trimmed


def count_dynamic_pad_nodes(graph: object) -> int:
    initializer_names = {init.name for init in graph.initializer}
    return sum(
        1
        for node in graph.node
        if node.op_type == "Pad"
        and len(node.input) > 1
        and node.input[1]
        and node.input[1] not in initializer_names
    )


def apply_rvm_static_config(model: object, side: int, input_path: Path) -> tuple[dict[str, list[int]], dict[str, float]]:
    """Derive static RVM input shapes and downsample_ratio freeze value."""
    ratio = 1.0 if side <= 256 else 0.5
    backbone = int(round(side * ratio))
    input_names = {inp.name for inp in model.graph.input}

    shapes: dict[str, list[int]] = {}
    if "src" in input_names:
        shapes["src"] = [1, 3, side, side]

    # Detect ResNet50 vs MobileNetV3 recurrent channel widths.
    is_resnet50 = "resnet50" in input_path.name.lower()
    channels = [16, 32, 64, 128] if is_resnet50 else [16, 20, 40, 64]
    if not is_resnet50:
        for inp in model.graph.input:
            if inp.name == "r2i":
                shape = inp.type.tensor_type.shape.dim
                if len(shape) == 4 and shape[1].dim_value == 32:
                    channels = [16, 32, 64, 128]
                    break
        else:
            # Inspect r2i consumers or matching Conv output channels if dynamic.
            for init in model.graph.initializer:
                if len(init.dims) == 4 and init.dims[0] == 128 and "layer4" in init.name:
                    channels = [16, 32, 64, 128]
                    break

    for idx, ch in enumerate(channels, start=1):
        name = f"r{idx}i"
        if name not in input_names:
            continue
        inp = next(i for i in model.graph.input if i.name == name)
        dims = inp.type.tensor_type.shape.dim
        has_dynamic = any(d.dim_value <= 0 for d in dims)
        if has_dynamic:
            div = 1 << idx
            shapes[name] = [1, ch, max(1, backbone // div), max(1, backbone // div)]

    consts: dict[str, float] = {}
    if "downsample_ratio" in input_names:
        consts["downsample_ratio"] = ratio
    return shapes, consts


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Simplify an ONNX model using onnxsim and verify the output."
    )
    parser.add_argument(
        "--input",
        type=Path,
        required=True,
        help="Path to the input .onnx model file",
    )
    parser.add_argument(
        "--output",
        type=Path,
        required=True,
        help="Path to write the simplified .onnx model file",
    )
    parser.add_argument(
        "--shape",
        action="append",
        default=None,
        metavar="[NAME:]D0,D1,...",
        help="Static input shape override (repeatable), e.g. 1,3,512,512 or input_image:1,3,512,512",
    )
    parser.add_argument(
        "--const-f32",
        action="append",
        default=None,
        metavar="NAME=VALUE",
        help="Freeze a float32 graph input into a constant initializer (repeatable), e.g. downsample_ratio=0.5",
    )
    parser.add_argument(
        "--rvm-side",
        type=int,
        choices=[256, 512],
        default=None,
        help="Automatically freeze RVM inputs (src, r1i..r4i, downsample_ratio) for the given square preset",
    )
    parser.add_argument(
        "--venv-dir",
        type=Path,
        default=default_venv_dir(),
        help="Virtual environment directory for onnx/onnxsim "
        "(default: $XDG_CACHE_HOME/greencam/onnxsim-venv or ~/.cache/greencam/onnxsim-venv)",
    )
    parser.add_argument(
        "--in-venv",
        action="store_true",
        help=argparse.SUPPRESS,
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    raw_argv = sys.argv[1:] if argv is None else argv
    args = parse_args(raw_argv)
    in_venv = args.in_venv or os.environ.get("GREENCAM_ONNXSIM_IN_VENV") == "1"

    input_path: Path = args.input
    output_path: Path = args.output
    tmp_path = Path(f"{output_path}.tmp")

    try:
        overwrite_input_shapes = parse_shape_specs(args.shape)
        const_f32_inputs = parse_const_f32_specs(args.const_f32)
    except ValueError as exc:
        err(str(exc))
        return 1

    if not input_path.is_file():
        err(f"input model not found: {input_path}")
        return 1

    if not in_venv:
        log("[STEP 1/4] Checking Python environment...")
        log(f"Python: {sys.executable}")

        log("[STEP 2/4] Preparing onnxsim virtual environment...")
        if has_onnx_and_onnxsim():
            log("onnx and onnxsim are already available in the current Python.")
        else:
            try:
                venv_python = ensure_venv_with_packages(args.venv_dir)
                reexec_in_venv(venv_python, raw_argv)
            except (OSError, RuntimeError, subprocess.CalledProcessError) as exc:
                err(f"failed to prepare onnxsim virtual environment: {exc}")
                return 1
            return 0
    elif not has_onnx_and_onnxsim():
        err(f"onnx/onnxsim not importable after re-exec under {sys.executable}")
        return 1

    try:
        log("[STEP 3/4] Simplifying ONNX graph and folding static Pad nodes...")
        import onnx
        import onnxsim

        model = onnx.load(str(input_path))
        initial_nodes = len(model.graph.node)
        log(f"Loaded {input_path} ({initial_nodes} nodes)")
        if args.rvm_side is not None:
            rvm_shapes, rvm_consts = apply_rvm_static_config(
                model, args.rvm_side, input_path
            )
            if rvm_shapes:
                overwrite_input_shapes = {**(overwrite_input_shapes or {}), **rvm_shapes}
            if rvm_consts:
                const_f32_inputs = {**(const_f32_inputs or {}), **rvm_consts}
        if const_f32_inputs:
            frozen = freeze_f32_inputs(model, const_f32_inputs)
            log(f"Froze {frozen} float32 input(s): {const_f32_inputs}")
        if overwrite_input_shapes and "" in overwrite_input_shapes:
            if not model.graph.input:
                err("cannot resolve unnamed --shape: model has no graph inputs")
                return 1
            first_input_name = model.graph.input[0].name
            unnamed_dims = overwrite_input_shapes.pop("")
            overwrite_input_shapes.setdefault(first_input_name, unnamed_dims)
        if overwrite_input_shapes:
            log(f"Applying shape overrides: {overwrite_input_shapes}")

        model_simp, ok = onnxsim.simplify(
            model,
            overwrite_input_shapes=overwrite_input_shapes,
            check_n=0,
        )
        if not ok:
            err("onnxsim.simplify reported failure (ok=False)")
            return 1

        trimmed_pads = trim_empty_pad_constant_value(model_simp.graph)
        final_nodes = len(model_simp.graph.node)
        dynamic_pad_nodes = count_dynamic_pad_nodes(model_simp.graph)
        log(f"Nodes after simplification: {final_nodes}")
        log(f"Trimmed empty Pad constant_value inputs: {trimmed_pads}")
        log(f"Remaining dynamic Pad nodes (pads not in initializer): {dynamic_pad_nodes}")

        log("[STEP 4/4] Writing and verifying simplified ONNX model...")
        output_path.parent.mkdir(parents=True, exist_ok=True)
        onnx.save(model_simp, str(tmp_path))

        verified = onnx.load(str(tmp_path))
        if not verified.HasField("graph"):
            err(f"verification failed: {tmp_path} has no ONNX graph")
            tmp_path.unlink(missing_ok=True)
            return 1

        os.replace(tmp_path, output_path)
        final_size = output_path.stat().st_size
        log(f"Wrote {output_path} ({final_size} bytes)")
        log("DONE")
        return 0
    except Exception as exc:  # noqa: BLE001
        if tmp_path.exists():
            try:
                tmp_path.unlink()
            except OSError as cleanup_exc:
                err(f"failed to remove temporary file {tmp_path}: {cleanup_exc}")
        err(str(exc))
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
