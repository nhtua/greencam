#!/usr/bin/env bash
# Package GreenCam as a portable native Linux tarball (no FUSE/AppImage required):
#   <out_dir>/GreenCam-<version>-linux-<arch>.tar.gz
#
# Layout inside GreenCam-<version>-linux-<arch>/:
#   greencam                           stripped release binary (statically linked turbojpeg)
#   plugins/*.gcplug                   bundled first-party plugins (excludes wasm-src/)
#   scripts/*.py                       Model Manager helper scripts
#   com.greencam.GreenCam.desktop      desktop entry
#   greencam.png                       512x512 app icon
#   LICENSE                            Apache-2.0 license
#
# Note: targets x86_64-unknown-linux-gnu (not musl) because wgpu (Vulkan), winit
# (Wayland/X11), and ort (libonnxruntime.so) dlopen host glibc-linked drivers.
#
# Usage:
#   scripts/package-linux-tarball.sh [--out-dir dist] [--version 2.0.0] [--skip-build] [--bin PATH]
set -euo pipefail

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "package-linux-tarball.sh: Linux only" >&2
  exit 2
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

out_dir="$repo_root/dist"
version="${GREENCAM_VERSION:-}"
skip_build=0
bin_override=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out-dir)
      [[ $# -ge 2 ]] || { echo "--out-dir requires a path" >&2; exit 2; }
      out_dir="$2"
      shift 2
      ;;
    --version)
      [[ $# -ge 2 ]] || { echo "--version requires a value" >&2; exit 2; }
      version="$2"
      shift 2
      ;;
    --skip-build)
      skip_build=1
      shift
      ;;
    --bin)
      [[ $# -ge 2 ]] || { echo "--bin requires a path" >&2; exit 2; }
      bin_override="$2"
      skip_build=1
      shift 2
      ;;
    -h|--help)
      sed -n '2,17p' "${BASH_SOURCE[0]}"
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

version="${version#v}"
if [[ -z "$version" ]]; then
  version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
fi
[[ -n "$version" ]] || { echo "cannot determine version from GREENCAM_VERSION or Cargo.toml" >&2; exit 1; }

if [[ "$skip_build" -eq 0 ]]; then
  cargo build --locked --release -p greencam-ui
fi

if [[ -n "$bin_override" ]]; then
  bin_path="$bin_override"
else
  target_dir="$(cargo metadata --format-version 1 --no-deps \
    | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
  bin_path="$target_dir/release/greencam"
fi
[[ -x "$bin_path" ]] || { echo "missing release binary: $bin_path" >&2; exit 1; }

# Verify only core host C/GCC runtime libraries are dynamically linked.
if command -v readelf >/dev/null 2>&1; then
  unexpected_libs=()
  while IFS= read -r lib; do
    [[ -n "$lib" ]] || continue
    case "$lib" in
      libc.so.6|libm.so.6|libgcc_s.so.1|libpthread.so.0|libdl.so.2|librt.so.1|ld-linux-*.so.*)
        ;;
      *)
        unexpected_libs+=("$lib")
        ;;
    esac
  done < <(readelf -d "$bin_path" | sed -n 's/.*Shared library: \[\(.*\)\]/\1/p')
  if (( ${#unexpected_libs[@]} > 0 )); then
    echo "error: $bin_path links non-base shared libraries not bundled in the tarball:" >&2
    printf '  - %s\n' "${unexpected_libs[@]}" >&2
    exit 1
  fi
fi

arch="$(uname -m)"
bundle_name="GreenCam-${version}-linux-${arch}"
staging_root="$(mktemp -d)"
trap 'rm -rf "$staging_root"' EXIT
bundle_dir="$staging_root/$bundle_name"

mkdir -p "$bundle_dir/plugins" "$bundle_dir/scripts"

cp "$bin_path" "$bundle_dir/greencam"
chmod 0755 "$bundle_dir/greencam"
if [[ "${GREENCAM_NO_STRIP:-0}" != "1" ]] && command -v strip >/dev/null 2>&1; then
  strip --strip-unneeded "$bundle_dir/greencam"
fi

for plug in plugins/*.gcplug; do
  cp -R "$plug" "$bundle_dir/plugins/"
done
cp scripts/simplify-onnx-model.py scripts/export-paddle-onnx.py "$bundle_dir/scripts/"
cp packaging/linux/com.greencam.GreenCam.desktop "$bundle_dir/com.greencam.GreenCam.desktop"
cp crates/greencam-ui/assets/icon-512x512.png "$bundle_dir/greencam.png"
cp LICENSE "$bundle_dir/LICENSE"

mkdir -p "$out_dir"
out_path="$out_dir/${bundle_name}.tar.gz"
rm -f "$out_path"
tar -C "$staging_root" -czf "$out_path" "$bundle_name"

# Smoke-test extracted archive from outside the repo.
verify_dir="$staging_root/verify"
mkdir -p "$verify_dir"
tar -xzf "$out_path" -C "$verify_dir"
(cd "$verify_dir" && "./$bundle_name/greencam" --help >/dev/null)

echo "Built $out_path ($(du -h "$out_path" | cut -f1))"
