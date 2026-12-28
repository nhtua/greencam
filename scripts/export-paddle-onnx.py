#!/usr/bin/env python3
"""Reproducible checkpoint -> static-shape .onnx export + SHA-256 helper.

Supports:
  - PaddleSeg (.pdparams, Apache-2.0) tiers from docs/design/02-inference-plane.md (§3.2 / #17):
    * pp_mattingv2_512 (PP-MattingV2-STDC1, 512x512 NCHW, [-1, 1])
    * pp_humansegv2_lite_192 / pp_humansegv2_lite_256 (PP-HumanSegV2-Lite)
  - PramaLLC/BEN3 (.pth / .safetensors + model.py, MIT + embedded Meta DINOv3) static single-mask exports:
    * ben3_1024 (1024x1024 NCHW, argmax(scores), precomputed RoPE, baked ImageNet norm)
    * ben3_512 (512x512 NCHW, argmax(scores), precomputed RoPE, baked ImageNet norm)
    * ben3_384 (384x384 NCHW, argmax(scores), precomputed RoPE, baked ImageNet norm)

Model Manager invokes this script automatically for verified BEN3 `.pth`/`.safetensors`
imports (creating an isolated CPU-PyTorch venv under `$XDG_CACHE_HOME/greencam/ben3-export-venv`
or `~/.cache/greencam/ben3-export-venv` if needed). No model weights are stored in git.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import inspect
import json
import os
import subprocess
import sys
import urllib.request
from pathlib import Path

BEN3_PINNED_REV = "4187bdda0c63b1d294a1d695f226b1ef683c4c8f"
BEN3_MODEL_PY_URL = f"https://raw.githubusercontent.com/PramaLLC/BEN3/{BEN3_PINNED_REV}/src/ben3/model.py"
PYTORCH_CPU_INDEX_URL = "https://download.pytorch.org/whl/cpu"

MODELS = {
    "pp_mattingv2_512": {
        "registry_id": "matting.pp_mattingv2.v1",
        "license": "Apache-2.0",
        "backend": "paddle",
        "default_shape": [1, 3, 512, 512],
        "input_name": "img",
        "opset": 17,
        "notes": "PaddleSeg PP-MattingV2-STDC1 (human_512); normalize (x - 127.5) / 127.5.",
    },
    "pp_humansegv2_lite_256": {
        "registry_id": "matting.pp_humansegv2_lite.v1",
        "license": "Apache-2.0",
        "backend": "paddle",
        "default_shape": [1, 3, 256, 256],
        "input_name": "x",
        "opset": 17,
        "notes": "PaddleSeg PP-HumanSegV2-Lite (256x256); normalize (x - 127.5) / 127.5.",
    },
    "pp_humansegv2_lite_192": {
        "registry_id": "matting.pp_humansegv2_lite.v1",
        "license": "Apache-2.0",
        "backend": "paddle",
        "default_shape": [1, 3, 192, 192],
        "input_name": "x",
        "opset": 17,
        "notes": "PaddleSeg PP-HumanSegV2-Lite (192x192); normalize (x - 127.5) / 127.5.",
    },
    "ben3_1024": {
        "registry_id": "custom",
        "license": "MIT+DINOv3",
        "backend": "pytorch_ben3",
        "default_shape": [1, 3, 1024, 1024],
        "input_name": "images",
        "opset": 17,
        "notes": "PramaLLC/BEN3 (static 1024x1024 single-mask argmax(scores), precomputed RoPE, baked ImageNet norm).",
    },
    "ben3_512": {
        "registry_id": "custom",
        "license": "MIT+DINOv3",
        "backend": "pytorch_ben3",
        "default_shape": [1, 3, 512, 512],
        "input_name": "images",
        "opset": 17,
        "notes": "PramaLLC/BEN3 (static 512x512 single-mask argmax(scores), precomputed RoPE, baked ImageNet norm; ~11.7 ms on MIGraphX FP16).",
    },
    "ben3_384": {
        "registry_id": "custom",
        "license": "MIT+DINOv3",
        "backend": "pytorch_ben3",
        "default_shape": [1, 3, 384, 384],
        "input_name": "images",
        "opset": 17,
        "notes": "PramaLLC/BEN3 (static 384x384 single-mask argmax(scores), precomputed RoPE, baked ImageNet norm).",
    },
}


def log(message: str) -> None:
    print(message, flush=True)


def default_ben3_venv_dir() -> Path:
    if os.name == "nt":
        local_app_data = os.environ.get("LOCALAPPDATA", "").strip()
        if local_app_data:
            return Path(local_app_data) / "greencam" / "GreenCam" / "cache" / "ben3-export-venv"
        return Path.home() / ".cache" / "greencam" / "ben3-export-venv"
    xdg_cache = os.environ.get("XDG_CACHE_HOME", "").strip()
    if xdg_cache:
        return Path(xdg_cache) / "greencam" / "ben3-export-venv"
    return Path.home() / ".cache" / "greencam" / "ben3-export-venv"


def venv_python_path(venv_dir: Path) -> Path:
    if os.name == "nt":
        return venv_dir / "Scripts" / "python.exe"
    return venv_dir / "bin" / "python"


def ben3_required_modules(weights: Path) -> tuple[str, ...]:
    mods = ["torch", "transformers", "PIL", "cv2", "onnx"]
    if weights.suffix.lower() == ".safetensors":
        mods.append("safetensors")
    return tuple(mods)


def has_ben3_packages(weights: Path) -> bool:
    return all(importlib.util.find_spec(mod) is not None for mod in ben3_required_modules(weights))


def venv_has_ben3_packages(venv_python: Path, weights: Path) -> bool:
    check_expr = ", ".join(ben3_required_modules(weights))
    result = subprocess.run(
        [str(venv_python), "-c", f"import {check_expr}"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    return result.returncode == 0


def ensure_ben3_venv(venv_dir: Path, weights: Path) -> Path:
    venv_python = venv_python_path(venv_dir)

    if venv_python.is_file() and venv_has_ben3_packages(venv_python, weights):
        log(f"Reusing existing BEN3 export venv: {venv_dir}")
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
        log(f"Creating BEN3 export virtual environment at {venv_dir}...")
        subprocess.run([sys.executable, "-m", "venv", str(venv_dir)], check=True)

    install_env = os.environ.copy()
    install_env["PYTHONUNBUFFERED"] = "1"
    log(f"Installing CPU PyTorch into {venv_dir}...")
    subprocess.run(
        [
            str(venv_python),
            "-m",
            "pip",
            "install",
            "--upgrade",
            "--index-url",
            PYTORCH_CPU_INDEX_URL,
            "torch",
        ],
        env=install_env,
        check=True,
    )
    log(f"Installing BEN3 export dependencies into {venv_dir}...")
    subprocess.run(
        [
            str(venv_python),
            "-m",
            "pip",
            "install",
            "--upgrade",
            "transformers>=4.56.0",
            "pillow",
            "opencv-python-headless",
            "onnx",
            "safetensors",
        ],
        env=install_env,
        check=True,
    )
    if not venv_has_ben3_packages(venv_python, weights):
        raise RuntimeError(f"failed to import BEN3 export dependencies in {venv_python}")
    return venv_python


def reexec_in_ben3_venv(venv_python: Path, orig_argv: list[str]) -> None:
    env = os.environ.copy()
    env["GREENCAM_BEN3_EXPORT_IN_VENV"] = "1"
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


def sha256_file(path: Path) -> tuple[str, int]:
    digest = hashlib.sha256()
    size = 0
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
            size += len(chunk)
    return digest.hexdigest(), size


def build_export_commands(
    config: Path,
    weights: Path,
    model_dir: Path,
    onnx_out: Path,
    shape: list[int],
    input_name: str,
    opset: int,
    paddleseg_export: Path,
) -> list[list[str]]:
    export_cmd = [
        sys.executable,
        str(paddleseg_export),
        "--config",
        str(config),
        "--model_path",
        str(weights),
        "--save_dir",
        str(model_dir),
        "--input_shape",
        *[str(dim) for dim in shape],
        "--without_argmax",
        "--with_softmax",
    ]
    onnx_cmd = [
        "paddle2onnx",
        "--model_dir",
        str(model_dir),
        "--model_filename",
        "model.pdmodel",
        "--params_filename",
        "model.pdiparams",
        "--save_file",
        str(onnx_out),
        "--opset_version",
        str(opset),
        "--enable_onnx_checker",
        "True",
        "--input_shape_dict",
        json.dumps({input_name: shape}),
    ]
    return [export_cmd, onnx_cmd]


def convert_onnx_mixed_fp16(model: object) -> object:
    """Convert compute-heavy Conv/Gemm/MatMul ops to FP16 while keeping norms, softmax, and I/O in FP32.

    Prevents InstanceNormalization/LayerNormalization FP16 variance overflow (`NaN` masks) on
    AMD MIGraphX while running tensor compute in fast FP16.
    """
    import numpy as np
    from onnx import TensorProto, helper, numpy_helper, shape_inference

    model = shape_inference.infer_shapes(model)
    graph = model.graph
    init_by_name = {i.name: i for i in graph.initializer}

    fp16_compute_ops = frozenset({"Conv", "Gemm", "MatMul"})
    fp16_passthrough_ops = frozenset(
        {
            "Add",
            "Sub",
            "Mul",
            "Div",
            "Erf",
            "Relu",
            "Gelu",
            "Tanh",
            "Reshape",
            "Transpose",
            "Concat",
            "Split",
            "Squeeze",
            "Unsqueeze",
            "Flatten",
            "Identity",
            "AveragePool",
            "GlobalAveragePool",
            "MaxPool",
            "Slice",
            "Pad",
            "Expand",
            "Resize",
        }
    )
    layout_data_only_ops = frozenset({"Pad", "Slice", "Reshape", "Split", "Resize"})

    consumers: dict[str, list[str]] = {}
    for node in graph.node:
        for inp in node.input:
            if inp:
                consumers.setdefault(inp, []).append(node.op_type)

    val_types: dict[str, int] = {}
    for vi in (*graph.input, *graph.output, *graph.value_info):
        et = vi.type.tensor_type.elem_type
        if et:
            val_types[vi.name] = et
    for init in graph.initializer:
        val_types[init.name] = init.data_type

    cast_to_fp16: dict[str, str] = {}
    cast_to_fp32: dict[str, str] = {}
    fp16_tensors: set[str] = set()
    converted_inits: set[str] = set()
    new_nodes: list[object] = []
    cast_idx = 0

    def ensure_fp16_init(name: str) -> str:
        if name in converted_inits:
            return name
        init = init_by_name[name]
        if init.data_type == TensorProto.FLOAT:
            arr = numpy_helper.to_array(init)
            arr16 = np.clip(arr, -65504.0, 65504.0).astype(np.float16)
            init.CopyFrom(numpy_helper.from_array(arr16, name=name))
            converted_inits.add(name)
            fp16_tensors.add(name)
        return name

    def as_fp16(name: str) -> str:
        nonlocal cast_idx
        if not name or name in fp16_tensors:
            return name
        if name in init_by_name and init_by_name[name].data_type == TensorProto.FLOAT:
            if all(
                op in fp16_compute_ops or op in fp16_passthrough_ops
                for op in consumers.get(name, [])
            ):
                return ensure_fp16_init(name)
            if name not in cast_to_fp16:
                arr16 = np.clip(
                    numpy_helper.to_array(init_by_name[name]), -65504.0, 65504.0
                ).astype(np.float16)
                new_name = f"{name}_fp16"
                new_init = numpy_helper.from_array(arr16, name=new_name)
                graph.initializer.append(new_init)
                init_by_name[new_name] = new_init
                converted_inits.add(new_name)
                fp16_tensors.add(new_name)
                cast_to_fp16[name] = new_name
            return cast_to_fp16[name]
        if val_types.get(name) != TensorProto.FLOAT:
            return name
        if name not in cast_to_fp16:
            out_name = f"__mp_f16_{cast_idx}"
            cast_idx += 1
            new_nodes.append(
                helper.make_node("Cast", [name], [out_name], to=TensorProto.FLOAT16)
            )
            cast_to_fp16[name] = out_name
            fp16_tensors.add(out_name)
        return cast_to_fp16[name]

    def as_fp32(name: str) -> str:
        nonlocal cast_idx
        if not name or name not in fp16_tensors:
            return name
        if name not in cast_to_fp32:
            out_name = f"__mp_f32_{cast_idx}"
            cast_idx += 1
            new_nodes.append(
                helper.make_node("Cast", [name], [out_name], to=TensorProto.FLOAT)
            )
            cast_to_fp32[name] = out_name
        return cast_to_fp32[name]

    for node in graph.node:
        op = node.op_type
        if op in fp16_compute_ops:
            new_inputs = [as_fp16(inp) for inp in node.input]
            del node.input[:]
            node.input.extend(new_inputs)
            new_nodes.append(node)
            for out in node.output:
                if out:
                    fp16_tensors.add(out)
        elif op in layout_data_only_ops:
            if node.input and node.input[0] in fp16_tensors:
                new_nodes.append(node)
                for out in node.output:
                    if out:
                        fp16_tensors.add(out)
            else:
                new_nodes.append(node)
        elif op in fp16_passthrough_ops:
            if any(inp in fp16_tensors for inp in node.input):
                new_inputs = [as_fp16(inp) for inp in node.input]
                del node.input[:]
                node.input.extend(new_inputs)
                new_nodes.append(node)
                for out in node.output:
                    if out:
                        fp16_tensors.add(out)
            else:
                new_nodes.append(node)
        else:
            new_inputs = [as_fp32(inp) for inp in node.input]
            del node.input[:]
            node.input.extend(new_inputs)
            new_nodes.append(node)

    for out_vi in graph.output:
        if out_vi.name in fp16_tensors:
            temp = f"{out_vi.name}_fp16_out"
            for node in new_nodes:
                for idx, out in enumerate(node.output):
                    if out == out_vi.name:
                        node.output[idx] = temp
            new_nodes.append(
                helper.make_node("Cast", [temp], [out_vi.name], to=TensorProto.FLOAT)
            )

    del graph.node[:]
    graph.node.extend(new_nodes)
    del graph.value_info[:]
    return model


def ensure_ben3_source(config: Path | None, venv_dir: Path) -> Path:
    if config is not None:
        return config
    cached = venv_dir / f"ben3_model-{BEN3_PINNED_REV[:12]}.py"
    if cached.is_file() and cached.stat().st_size > 0:
        log(f"Reusing cached BEN3 model.py: {cached}")
        return cached
    cached.parent.mkdir(parents=True, exist_ok=True)
    tmp = cached.with_suffix(".py.tmp")
    log(f"Downloading pinned BEN3 model.py ({BEN3_PINNED_REV[:12]}) from GitHub...")
    req = urllib.request.Request(BEN3_MODEL_PY_URL, headers={"User-Agent": "greencam"})
    with urllib.request.urlopen(req, timeout=60) as resp:
        data = resp.read()
    if b"class BEN3" not in data:
        raise RuntimeError("downloaded BEN3 model.py did not contain class BEN3")
    tmp.write_bytes(data)
    os.replace(tmp, cached)
    return cached


def ensure_transformers_in_venv(venv_dir: Path) -> None:
    if importlib.util.find_spec("transformers") is not None:
        return
    venv_python = venv_python_path(venv_dir)
    if not venv_python.is_file():
        raise RuntimeError(f"python not found in {venv_dir} to install transformers")
    log("Installing transformers>=4.56.0 for BEN3 DINOv3 encoder...")
    install_env = os.environ.copy()
    install_env["PYTHONUNBUFFERED"] = "1"
    subprocess.run(
        [str(venv_python), "-m", "pip", "install", "--upgrade", "transformers>=4.56.0"],
        env=install_env,
        check=True,
    )


def export_ben3_onnx(
    model_py: Path,
    weights: Path,
    onnx_out: Path,
    shape: list[int],
    input_name: str,
    opset: int,
    precision: str,
) -> None:
    """Export PramaLLC/BEN3 (.pth/.safetensors) to static single-mask ONNX with baked RoPE."""
    import importlib.util as _iu
    import numpy as np
    import onnx
    import torch

    side = int(shape[2])
    spec = _iu.spec_from_file_location("ben3_model_cached", model_py)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"failed to load BEN3 model source: {model_py}")
    module = _iu.module_from_spec(spec)
    spec.loader.exec_module(module)

    ben3 = module.BEN3(str(weights), image_size=side, device="cpu")
    ben3.model.eval()

    class _Ben3ExportWrapper(torch.nn.Module):
        def __init__(self, inner: module.BEN3) -> None:
            super().__init__()
            self.model = inner.model
            self.register_buffer("mean", inner._imagenet_mean)
            self.register_buffer("std", inner._imagenet_std)

        def forward(self, images: torch.Tensor) -> tuple[torch.Tensor, torch.Tensor]:
            logits, scores = self.model((images - self.mean) / self.std)
            return logits.sigmoid(), scores

    wrapper = _Ben3ExportWrapper(ben3).eval()
    dummy = torch.zeros(shape, dtype=torch.float32)

    onnx_out.parent.mkdir(parents=True, exist_ok=True)
    tmp_out = Path(f"{onnx_out}.tmp")
    export_kwargs: dict[str, object] = {
        "opset_version": opset,
        "do_constant_folding": True,
        "input_names": [input_name],
        "output_names": ["masks", "scores"],
    }
    if "dynamo" in inspect.signature(torch.onnx.export).parameters:
        export_kwargs["dynamo"] = False

    # Reuse the pure-ONNX BEN3 single-mask + static RoPE rewriter from simplify-onnx-model.py.
    simp_path = Path(__file__).resolve().parent / "simplify-onnx-model.py"
    simp_spec = _iu.spec_from_file_location("greencam_simplify_onnx", simp_path)
    if simp_spec is None or simp_spec.loader is None:
        raise RuntimeError(f"failed to load {simp_path}")
    simp_mod = _iu.module_from_spec(simp_spec)
    simp_spec.loader.exec_module(simp_mod)

    try:
        label = "FP16 mixed" if precision == "fp16" else "FP32 (recommended for MIGraphX native FP16)"
        log(f"[STEP 3/4] Exporting BEN3 static {side}x{side} {label} single-mask ONNX graph...")
        with torch.no_grad():
            torch.onnx.export(wrapper, dummy, str(tmp_out), **export_kwargs)
        exported = onnx.load(str(tmp_out))
        simp_mod.rewrite_ben3_static_single_mask(exported, side)
        if precision == "fp16":
            log("Converting Conv/MatMul/Gemm to FP16 (keeping norms, softmax, and I/O in FP32)...")
            exported = convert_onnx_mixed_fp16(exported)
        onnx.save(exported, str(tmp_out))
        log("[STEP 4/4] Finalizing exported BEN3 ONNX model...")
        os.replace(tmp_out, onnx_out)
    except Exception:
        if tmp_out.exists():
            tmp_out.unlink(missing_ok=True)
        raise


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Export a PaddleSeg (.pdparams) or BEN3 (.pth/.safetensors) checkpoint to static-shape ONNX and emit SHA-256."
    )
    parser.add_argument("--model", choices=sorted(MODELS), required=True)
    parser.add_argument(
        "--config",
        type=Path,
        help="Path to PaddleSeg YAML config file (optional BEN3 model.py override for ben3_384/ben3_512/ben3_1024)",
    )
    parser.add_argument(
        "--weights",
        type=Path,
        help="Path to downloaded .pdparams (PaddleSeg) or .pth/.safetensors (BEN3) checkpoint",
    )
    parser.add_argument(
        "--paddleseg-export",
        type=Path,
        default=Path("tools/export.py"),
        help="Path to PaddleSeg tools/export.py (or matting/tools/export.py)",
    )
    parser.add_argument("--work-dir", type=Path, default=Path("build/paddle-export"))
    parser.add_argument(
        "--venv-dir",
        type=Path,
        default=default_ben3_venv_dir(),
        help="Virtual environment directory for BEN3 PyTorch export",
    )
    parser.add_argument("--in-venv", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--out", type=Path, required=True, help="Output .onnx file path")
    parser.add_argument("--opset", type=int, help="Override ONNX opset version (default: 17)")
    parser.add_argument(
        "--precision",
        choices=["fp16", "fp32"],
        default="fp32",
        help="BEN3 export precision: fp32 (default; best for MIGraphX native FP16) or fp16 (mixed Conv/MatMul FP16 + FP32 norms/softmax)",
    )
    parser.add_argument(
        "--hash-only",
        type=Path,
        help="Skip export and only compute SHA-256 + byte size of an existing .onnx file",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print export commands without executing them",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    raw_argv = sys.argv[1:] if argv is None else argv
    args = parse_args(raw_argv)
    spec = MODELS[args.model]

    if args.hash_only is not None:
        if not args.hash_only.is_file():
            print(f"error: file not found: {args.hash_only}", file=sys.stderr)
            return 2
        digest, size = sha256_file(args.hash_only)
        print(
            json.dumps(
                {
                    "id": spec["registry_id"],
                    "license": spec["license"],
                    "file": str(args.hash_only),
                    "expected_sha256": digest,
                    "expected_size_bytes": size,
                    "shape": spec["default_shape"],
                },
                indent=2,
            )
        )
        return 0

    opset = args.opset if args.opset is not None else int(spec["opset"])
    shape = list(spec["default_shape"])
    input_name = str(spec["input_name"])

    if spec.get("backend") == "pytorch_ben3":
        if args.weights is None:
            print("error: --weights is required for BEN3 export unless --hash-only is set", file=sys.stderr)
            return 2
        if args.dry_run:
            print(
                f"pytorch_ben3 export: config={args.config or '<auto-BEN3.py>'} "
                f"weights={args.weights} shape={shape} input={input_name} "
                f"precision={args.precision} opset={opset} out={args.out}"
            )
            return 0
        if not args.weights.is_file():
            print(f"error: BEN3 weights not found: {args.weights}", file=sys.stderr)
            return 1
        in_venv = args.in_venv or os.environ.get("GREENCAM_BEN3_EXPORT_IN_VENV") == "1"
        if not in_venv:
            log("[STEP 1/4] Checking Python environment for BEN3 export...")
            log(f"Python: {sys.executable}")
            log("[STEP 2/4] Preparing BEN3 PyTorch export virtual environment...")
            if has_ben3_packages(args.weights):
                log("BEN3 export dependencies are already available in the current Python.")
            else:
                try:
                    venv_python = ensure_ben3_venv(args.venv_dir, args.weights)
                    reexec_in_ben3_venv(venv_python, raw_argv)
                except (OSError, RuntimeError, subprocess.CalledProcessError) as exc:
                    print(f"error: failed to prepare BEN3 export venv: {exc}", file=sys.stderr, flush=True)
                    return 1
                return 0
        elif not has_ben3_packages(args.weights):
            print(
                f"error: BEN3 export dependencies not importable under {sys.executable}",
                file=sys.stderr,
                flush=True,
            )
            return 1

        try:
            ensure_transformers_in_venv(args.venv_dir)
            ben3_py = ensure_ben3_source(args.config, args.venv_dir)
            export_ben3_onnx(
                model_py=ben3_py,
                weights=args.weights,
                onnx_out=args.out,
                shape=shape,
                input_name=input_name,
                opset=opset,
                precision=args.precision,
            )
        except Exception as exc:  # noqa: BLE001
            print(f"error: BEN3 export failed: {exc}", file=sys.stderr, flush=True)
            return 1
    else:
        if args.config is None or args.weights is None:
            print("error: --config and --weights are required unless --hash-only is set", file=sys.stderr)
            return 2
        model_dir = args.work_dir / args.model
        commands = build_export_commands(
            config=args.config,
            weights=args.weights,
            model_dir=model_dir,
            onnx_out=args.out,
            shape=shape,
            input_name=input_name,
            opset=opset,
            paddleseg_export=args.paddleseg_export,
        )

        if args.dry_run:
            for cmd in commands:
                print(" ".join(cmd))
            return 0

        model_dir.mkdir(parents=True, exist_ok=True)
        args.out.parent.mkdir(parents=True, exist_ok=True)

        for cmd in commands:
            print(f"+ {' '.join(cmd)}", flush=True)
            subprocess.run(cmd, check=True)

    digest, size = sha256_file(args.out)
    print(
        json.dumps(
            {
                "id": spec["registry_id"],
                "license": spec["license"],
                "file": str(args.out),
                "expected_sha256": digest,
                "expected_size_bytes": size,
                "shape": spec["default_shape"],
                "opset": opset,
                "notes": spec["notes"],
            },
            indent=2,
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
