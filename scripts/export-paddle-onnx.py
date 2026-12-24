#!/usr/bin/env python3
"""Reproducible PaddleSeg (.pdparams) -> static-shape .onnx export + SHA-256 helper.

Supports the two Apache-2.0 PaddleSeg matting tiers from docs/design/02-inference-plane.md
(§3.2 / open item #17):
  - ppmattingv2-stdc1-human_512 (PP-MattingV2-STDC1, 512x512 NCHW, [-1, 1])
  - pp_humansegv2_lite_192x192 / pp_humansegv2_lite_256x256 (PP-HumanSegV2-Lite)

No model weights are stored in git. Run this script in an isolated Python environment with
`paddlepaddle`, `paddleseg`, and `paddle2onnx` installed to reproduce static-shape ONNX
artifacts and compute their pinned SHA-256 digests and exact byte sizes for catalog.rs.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import sys
from pathlib import Path

MODELS = {
    "pp_mattingv2_512": {
        "registry_id": "matting.pp_mattingv2.v1",
        "license": "Apache-2.0",
        "default_shape": [1, 3, 512, 512],
        "input_name": "img",
        "opset": 17,
        "notes": "PaddleSeg PP-MattingV2-STDC1 (human_512); normalize (x - 127.5) / 127.5.",
    },
    "pp_humansegv2_lite_256": {
        "registry_id": "matting.pp_humansegv2_lite.v1",
        "license": "Apache-2.0",
        "default_shape": [1, 3, 256, 256],
        "input_name": "x",
        "opset": 17,
        "notes": "PaddleSeg PP-HumanSegV2-Lite (256x256); normalize (x - 127.5) / 127.5.",
    },
    "pp_humansegv2_lite_192": {
        "registry_id": "matting.pp_humansegv2_lite.v1",
        "license": "Apache-2.0",
        "default_shape": [1, 3, 192, 192],
        "input_name": "x",
        "opset": 17,
        "notes": "PaddleSeg PP-HumanSegV2-Lite (192x192); normalize (x - 127.5) / 127.5.",
    },
}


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


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Export a PaddleSeg .pdparams checkpoint to static-shape ONNX and emit SHA-256."
    )
    parser.add_argument("--model", choices=sorted(MODELS), required=True)
    parser.add_argument("--config", type=Path, help="Path to PaddleSeg YAML config file")
    parser.add_argument("--weights", type=Path, help="Path to downloaded .pdparams checkpoint")
    parser.add_argument(
        "--paddleseg-export",
        type=Path,
        default=Path("tools/export.py"),
        help="Path to PaddleSeg tools/export.py (or matting/tools/export.py)",
    )
    parser.add_argument("--work-dir", type=Path, default=Path("build/paddle-export"))
    parser.add_argument("--out", type=Path, required=True, help="Output .onnx file path")
    parser.add_argument("--opset", type=int, help="Override ONNX opset version (default: 17)")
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
    return parser.parse_args()


def main() -> int:
    args = parse_args()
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

    if args.config is None or args.weights is None:
        print("error: --config and --weights are required unless --hash-only is set", file=sys.stderr)
        return 2

    opset = args.opset if args.opset is not None else int(spec["opset"])
    model_dir = args.work_dir / args.model
    commands = build_export_commands(
        config=args.config,
        weights=args.weights,
        model_dir=model_dir,
        onnx_out=args.out,
        shape=list(spec["default_shape"]),
        input_name=str(spec["input_name"]),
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
