#!/usr/bin/env python3
"""Simplify an ONNX model with onnxsim and fold static Pad nodes.

Ensures `onnx` and `onnxsim` are available (creating an isolated venv under
`$XDG_CACHE_HOME/greencam/onnxsim-venv` or `~/.cache/greencam/onnxsim-venv` if
needed), re-execs inside that venv, runs `onnxsim.simplify`, verifies the
output atomically, and prints unbuffered `[STEP N/4]` progress markers.
"""

from __future__ import annotations

import argparse
import heapq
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
    if os.name == "nt":
        local_app_data = os.environ.get("LOCALAPPDATA", "").strip()
        if local_app_data:
            return Path(local_app_data) / "greencam" / "GreenCam" / "cache" / "onnxsim-venv"
        return Path.home() / ".cache" / "greencam" / "onnxsim-venv"
    xdg_cache = os.environ.get("XDG_CACHE_HOME", "").strip()
    if xdg_cache:
        return Path(xdg_cache) / "greencam" / "onnxsim-venv"
    return Path.home() / ".cache" / "greencam" / "onnxsim-venv"


def venv_python_path(venv_dir: Path) -> Path:
    if os.name == "nt":
        return venv_dir / "Scripts" / "python.exe"
    return venv_dir / "bin" / "python"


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
    venv_python = venv_python_path(venv_dir)

    if venv_python.is_file() and venv_has_packages(venv_python):
        log(f"Reusing existing venv: {venv_dir}")
        return venv_python

    venv_dir.parent.mkdir(parents=True, exist_ok=True)
    has_pip = (
        venv_python.is_file()
        and subprocess.run(
            [str(venv_python), "-c", "import pip"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        ).returncode
        == 0
    )
    if not has_pip:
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
        [str(venv_python), "-m", "pip", "install", "--upgrade", "pip", "onnx", "onnxsim"],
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
    if os.name == "nt":
        raise SystemExit(subprocess.run(child_argv, env=env, check=False).returncode)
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


_QUANT_OPS = frozenset(
    {
        "QuantizeLinear",
        "DequantizeLinear",
        "DynamicQuantizeLinear",
        "ConvInteger",
        "MatMulInteger",
    }
)


def detect_model_precision(graph: object) -> str:
    """Detect effective model precision ('fp32', 'fp16', 'bf16', 'int8', or 'unknown')."""
    from onnx import TensorProto

    has_quant_ops = any(
        node.op_type in _QUANT_OPS or node.op_type.startswith("QLinear")
        for node in graph.node
    )

    counts = {"fp32": 0, "fp16": 0, "bf16": 0, "int8": 0}
    dtype_map = {
        TensorProto.FLOAT: "fp32",
        TensorProto.FLOAT16: "fp16",
        TensorProto.BFLOAT16: "bf16",
        TensorProto.INT8: "int8",
        TensorProto.UINT8: "int8",
    }
    for init in graph.initializer:
        key = dtype_map.get(init.data_type)
        if key is None:
            continue
        elems = 1
        for dim in init.dims:
            elems *= dim
        counts[key] += elems

    float_total = counts["fp32"] + counts["fp16"] + counts["bf16"]
    if has_quant_ops or (counts["int8"] > 0 and counts["int8"] > float_total):
        return "int8"
    if counts["fp16"] > 0 and counts["fp16"] >= counts["fp32"] and counts["fp16"] >= counts["bf16"]:
        return "fp16"
    if counts["bf16"] > 0 and counts["bf16"] >= counts["fp32"]:
        return "bf16"
    if counts["fp32"] > 0:
        return "fp32"

    io_counts = {"fp32": 0, "fp16": 0, "bf16": 0}
    for vi in (*graph.input, *graph.output):
        key = dtype_map.get(vi.type.tensor_type.elem_type)
        if key in io_counts:
            io_counts[key] += 1
    if io_counts["fp16"] > 0 and io_counts["fp16"] >= io_counts["fp32"] and io_counts["fp16"] >= io_counts["bf16"]:
        return "fp16"
    if io_counts["bf16"] > 0 and io_counts["bf16"] >= io_counts["fp32"]:
        return "bf16"
    if io_counts["fp32"] > 0:
        return "fp32"
    return "unknown"


def _node_all_inputs(node: object) -> set[str]:
    names = {n for n in node.input if n}
    for attr in node.attribute:
        subgraphs = ([attr.g] if attr.HasField("g") else []) + list(attr.graphs)
        for sg in subgraphs:
            sg_defined = {i.name for i in sg.input}
            sg_defined.update(init.name for init in sg.initializer)
            sg_defined.update(init.name for init in sg.sparse_initializer)
            for snode in sg.node:
                sg_defined.update(o for o in snode.output if o)
            for snode in sg.node:
                for inp in _node_all_inputs(snode):
                    if inp and inp not in sg_defined:
                        names.add(inp)
    return names


def topo_sort_graph(graph: object) -> int:
    """Stably topologically sort graph nodes (and nested subgraphs) in place.

    Fixes FP16-converted models (e.g. onnxconverter_common) that place Cast nodes
    like `graph_input_cast_0` after their consumers. Returns the number of node
    positions changed; leaves the graph untouched on already-sorted graphs,
    cycles, or dangling inputs so onnxsim reports the real validation error.
    """
    moved = 0
    nodes = list(graph.node)
    for node in nodes:
        for attr in node.attribute:
            if attr.HasField("g"):
                moved += topo_sort_graph(attr.g)
            for sg in attr.graphs:
                moved += topo_sort_graph(sg)

    available = {i.name for i in graph.input}
    available.update(init.name for init in graph.initializer)
    available.update(init.name for init in graph.sparse_initializer)

    producer_of: dict[str, int] = {}
    for idx, node in enumerate(nodes):
        for out in node.output:
            if out:
                producer_of[out] = idx

    indegree = [0] * len(nodes)
    dependents: list[list[int]] = [[] for _ in nodes]
    for idx, node in enumerate(nodes):
        seen_deps: set[int] = set()
        for inp in _node_all_inputs(node):
            if inp in available:
                continue
            prod = producer_of.get(inp)
            if prod is not None and prod != idx and prod not in seen_deps:
                seen_deps.add(prod)
                dependents[prod].append(idx)
                indegree[idx] += 1

    ready = [idx for idx, deg in enumerate(indegree) if deg == 0]
    heapq.heapify(ready)
    ordered: list[object] = []
    while ready:
        idx = heapq.heappop(ready)
        ordered.append(nodes[idx])
        for dep in dependents[idx]:
            indegree[dep] -= 1
            if indegree[dep] == 0:
                heapq.heappush(ready, dep)

    if len(ordered) != len(nodes):
        return moved

    graph_moved = sum(1 for a, b in zip(nodes, ordered) if a is not b)
    if graph_moved > 0:
        del graph.node[:]
        graph.node.extend(ordered)
        moved += graph_moved
    return moved


def is_ben3_onnx_graph(graph: object) -> bool:
    """Detect PramaLLC/BEN3 multi-mask ONNX graphs (DINOv3 RoPE + 3 mask heads + scores)."""
    has_rope = any("rope_embeddings" in node.name for node in graph.node)
    has_mask_head = any("mask_heads" in node.name for node in graph.node)
    out_names = {out.name for out in graph.output}
    return has_rope and (has_mask_head or {"masks", "scores"}.issubset(out_names))


def rewrite_ben3_static_single_mask(model: object, side: int) -> bool:
    """Rewrite a BEN3 multi-mask ONNX graph into static single-mask `[1, 1, side, side]`.

    1. Fixes dynamic batch and spatial dimensions to `[1, 3, side, side]`.
    2. Patches `mask_head/Constant_3` resize target to `[side, side]`.
    3. Replaces `/model/encoder/rope_embeddings/*` (which contains two `If` nodes and
       dynamic `Shape` chains that break `onnxsim` and MIGraphX) with precomputed static
       `cos`/`sin` float32 initializers of shape `[ph*pw, 64]`.
    4. Appends `ArgMax(scores, axis=1) -> Gather(masks, idx, axis=1)` to emit a single
       winning matte tensor `alpha` (`[1, 1, side, side]`).
    """
    import numpy as np
    from onnx import TensorProto, helper, numpy_helper

    if side <= 0 or side % 16 != 0:
        raise ValueError(f"BEN3 target side must be a positive multiple of 16, got {side}")

    graph = model.graph
    if not graph.input:
        raise ValueError("BEN3 ONNX model has no graph inputs")

    inp = graph.input[0]
    dims = inp.type.tensor_type.shape.dim
    if len(dims) != 4:
        raise ValueError(f"expected 4D NCHW input for BEN3, got {len(dims)}D")
    dims[0].ClearField("dim_param")
    dims[0].dim_value = 1
    dims[2].ClearField("dim_param")
    dims[2].dim_value = side
    dims[3].ClearField("dim_param")
    dims[3].dim_value = side

    for node in graph.node:
        if node.name == "/model/seg_head/mask_head/Constant_3":
            node.attribute[0].t.CopyFrom(
                numpy_helper.from_array(np.array([side, side], dtype=np.int64), name="")
            )

    # Replace dynamic RoPE subgraph (if present) with exact precomputed cos/sin constants.
    rope_nodes = [n for n in graph.node if "rope_embeddings" in n.name]
    if rope_nodes:
        inv_freq = None
        for node in rope_nodes:
            if node.op_type == "Constant" and node.name.endswith("Constant_18"):
                for attr in node.attribute:
                    if attr.HasField("t"):
                        inv_freq = numpy_helper.to_array(attr.t).astype(np.float32)
                        break
        if inv_freq is None:
            inv_freq = (1.0 / (100.0 ** (np.arange(16, dtype=np.float32) / 16.0))).reshape(
                1, 1, 16
            )

        ph = pw = side // 16
        coords_h = np.arange(0.5, ph, dtype=np.float32) / np.float32(ph)
        coords_w = np.arange(0.5, pw, dtype=np.float32) / np.float32(pw)
        yy, xx = np.meshgrid(coords_h, coords_w, indexing="ij")
        coords = np.stack([yy, xx], axis=-1).reshape(-1, 2)
        coords = np.float32(2.0) * coords - np.float32(1.0)
        angles = np.float32(2.0 * np.pi) * coords[:, :, None] * inv_freq
        angles = np.tile(angles.reshape(ph * pw, -1), (1, 2))
        cos_arr = np.cos(angles).astype(np.float32)
        sin_arr = np.sin(angles).astype(np.float32)

        cos_name = None
        sin_name = None
        for node in rope_nodes:
            if node.op_type == "Cast" and node.name.endswith("Cast_9") and node.output:
                cos_name = node.output[0]
            elif node.op_type == "Cast" and node.name.endswith("Cast_10") and node.output:
                sin_name = node.output[0]
        if cos_name and sin_name:
            kept = [n for n in graph.node if "rope_embeddings" not in n.name]
            del graph.node[:]
            graph.node.extend(kept)
            graph.initializer.append(numpy_helper.from_array(cos_arr, name=cos_name))
            graph.initializer.append(numpy_helper.from_array(sin_arr, name=sin_name))

    # Append ArgMax(scores) -> Gather(masks) when multi-mask outputs are present.
    out_names = [o.name for o in graph.output]
    if len(out_names) >= 2 and "masks" in out_names and "scores" in out_names:
        argmax_node = helper.make_node(
            "ArgMax",
            ["scores"],
            ["_ben3_best_idx"],
            name="/ben3_select/ArgMax",
            axis=1,
            keepdims=0,
        )
        gather_node = helper.make_node(
            "Gather",
            ["masks", "_ben3_best_idx"],
            ["alpha"],
            name="/ben3_select/Gather",
            axis=1,
        )
        graph.node.extend([argmax_node, gather_node])
        del graph.output[:]
        graph.output.append(
            helper.make_tensor_value_info("alpha", TensorProto.FLOAT, [1, 1, side, side])
        )

    del graph.value_info[:]
    return True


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
        "--ben3-side",
        type=int,
        default=None,
        help="Rewrite a BEN3 multi-mask ONNX graph into static single-mask [1,1,S,S] with precomputed RoPE",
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
        input_precision = detect_model_precision(model.graph)
        log(f"Loaded {input_path} ({initial_nodes} nodes)")
        log(f"Detected precision: {input_precision}")
        if args.ben3_side is not None or is_ben3_onnx_graph(model.graph):
            ben3_side = args.ben3_side if args.ben3_side is not None else 512
            rewrite_ben3_static_single_mask(model, ben3_side)
            log(
                f"Rewrote BEN3 graph to static {ben3_side}x{ben3_side} single-mask output "
                f"(precomputed RoPE, removed If/Shape control flow)"
            )
            overwrite_input_shapes = None
        elif args.rvm_side is not None:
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

        sorted_moves = topo_sort_graph(model.graph)
        if sorted_moves > 0:
            log(f"Topologically sorted {sorted_moves} node(s) before simplification")

        model_simp, ok = onnxsim.simplify(
            model,
            overwrite_input_shapes=overwrite_input_shapes,
            check_n=0,
        )
        if not ok:
            err("onnxsim.simplify reported failure (ok=False)")
            return 1

        output_precision = detect_model_precision(model_simp.graph)
        if output_precision != input_precision:
            log(f"Precision after simplification: {output_precision}")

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
