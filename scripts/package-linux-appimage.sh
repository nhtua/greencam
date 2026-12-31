#!/usr/bin/env bash
# Package GreenCam as a self-contained Linux AppImage:
#   <out_dir>/GreenCam-<version>-<arch>.AppImage
#
# Layout inside AppDir:
#   AppRun                                    execs usr/bin/greencam "$@"
#   com.greencam.GreenCam.desktop             desktop entry (root + usr/share/applications)
#   usr/share/metainfo/com.greencam.GreenCam.appdata.xml  AppStream metadata
#   greencam.png / .DirIcon                   512x512 app icon (root + hicolor theme)
#   usr/bin/greencam                          stripped release binary (statically linked turbojpeg)
#   usr/lib/{libxkbcommon*,libxcb-xkb}.so.*   X11/Wayland keyboard runtime libs dlopened by winit
#   usr/share/greencam/plugins/*.gcplug       bundled first-party plugins (excludes wasm-src/)
#   usr/share/greencam/scripts/*.py           Model Manager helper scripts
#   usr/share/licenses/greencam/LICENSE       Apache-2.0 license
#
# Usage:
#   scripts/package-linux-appimage.sh [--out-dir dist] [--version 2.0.0] [--skip-build] [--bin PATH] [--stage-only DIR]
set -euo pipefail

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "package-linux-appimage.sh: Linux only" >&2
  exit 2
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

out_dir="$repo_root/dist"
version="${GREENCAM_VERSION:-}"
skip_build=0
bin_override=""
stage_only_dir=""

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
    --stage-only)
      [[ $# -ge 2 ]] || { echo "--stage-only requires a directory path" >&2; exit 2; }
      stage_only_dir="$2"
      shift 2
      ;;
    -h|--help)
      sed -n '2,16p' "${BASH_SOURCE[0]}"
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

check_max_glibc() {
  local elf_path="$1"
  [[ -n "${GREENCAM_MAX_GLIBC:-}" ]] || return 0
  local max_glibc
  max_glibc="$(readelf -W --version-info "$elf_path" \
    | { grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' || true; } \
    | sed 's/^GLIBC_//' | sort -uV | tail -n 1)"
  if [[ -n "$max_glibc" ]] && [[ "$(printf '%s\n%s\n' "$GREENCAM_MAX_GLIBC" "$max_glibc" | sort -V | tail -n 1)" != "$GREENCAM_MAX_GLIBC" ]]; then
    echo "error: $elf_path requires GLIBC_${max_glibc}, exceeding GREENCAM_MAX_GLIBC=${GREENCAM_MAX_GLIBC}" >&2
    exit 1
  fi
}

# Verify only core host C/GCC runtime libraries are dynamically linked so the
# AppImage stays portable without bundling fragile host graphics/media libraries.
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
    echo "error: $bin_path links non-base shared libraries not bundled in the AppImage:" >&2
    printf '  - %s\n' "${unexpected_libs[@]}" >&2
    exit 1
  fi
  check_max_glibc "$bin_path"
fi

if [[ -n "$stage_only_dir" ]]; then
  appdir="$stage_only_dir"
  rm -rf "$appdir"
  mkdir -p "$appdir"
else
  staging_root="$(mktemp -d)"
  trap 'rm -rf "$staging_root"' EXIT
  appdir="$staging_root/GreenCam.AppDir"
  mkdir -p "$appdir"
fi

mkdir -p \
  "$appdir/usr/bin" \
  "$appdir/usr/lib" \
  "$appdir/usr/share/greencam/plugins" \
  "$appdir/usr/share/greencam/scripts" \
  "$appdir/usr/share/applications" \
  "$appdir/usr/share/metainfo" \
  "$appdir/usr/share/icons/hicolor/512x512/apps" \
  "$appdir/usr/share/icons/hicolor/128x128/apps" \
  "$appdir/usr/share/licenses/greencam"

cp "$bin_path" "$appdir/usr/bin/greencam"
chmod 0755 "$appdir/usr/bin/greencam"
if [[ "${GREENCAM_NO_STRIP:-0}" != "1" ]] && command -v strip >/dev/null 2>&1; then
  strip --strip-unneeded "$appdir/usr/bin/greencam"
fi

# Bundle runtime-dlopened XKB libraries required by winit on minimal hosts
# (none are on the AppImage excludelist). Only activated by AppRun when missing
# from the host so newer host libxkbcommon versions are never shadowed.
arch="$(uname -m)"
case "$arch" in
  x86_64) ldconfig_arch="libc6,x86-64" ;;
  aarch64) ldconfig_arch="libc6,AArch64" ;;
  *) ldconfig_arch="libc6" ;;
esac
ldconfig_bin=""
if command -v ldconfig >/dev/null 2>&1; then
  ldconfig_bin="$(command -v ldconfig)"
elif [[ -x /sbin/ldconfig ]]; then
  ldconfig_bin="/sbin/ldconfig"
fi
[[ -n "$ldconfig_bin" ]] || { echo "error: ldconfig not found; cannot locate runtime libraries to bundle" >&2; exit 1; }
for lib in libxkbcommon-x11.so.0 libxkbcommon.so.0 libxcb-xkb.so.1; do
  lib_src="$("$ldconfig_bin" -p | awk -v name="$lib" -v arch="($ldconfig_arch)" '!found && $1 == name && $2 == arch { print $4; found = 1 }')"
  if [[ -z "$lib_src" || ! -r "$lib_src" ]]; then
    echo "error: required runtime library not found: $lib ($ldconfig_arch); install libxkbcommon-x11-0 libxkbcommon0 libxcb-xkb1" >&2
    exit 1
  fi
  cp -L "$lib_src" "$appdir/usr/lib/$lib"
  chmod 0755 "$appdir/usr/lib/$lib"
  if command -v readelf >/dev/null 2>&1; then
    check_max_glibc "$appdir/usr/lib/$lib"
  fi
done

for plug in plugins/*.gcplug; do
  cp -R "$plug" "$appdir/usr/share/greencam/plugins/"
done
cp scripts/simplify-onnx-model.py scripts/export-paddle-onnx.py "$appdir/usr/share/greencam/scripts/"
cp LICENSE "$appdir/usr/share/licenses/greencam/LICENSE"

desktop_src="packaging/linux/com.greencam.GreenCam.desktop"
cp "$desktop_src" "$appdir/usr/share/applications/com.greencam.GreenCam.desktop"
cp "$desktop_src" "$appdir/com.greencam.GreenCam.desktop"
cp packaging/linux/com.greencam.GreenCam.appdata.xml \
  "$appdir/usr/share/metainfo/com.greencam.GreenCam.appdata.xml"

cp crates/greencam-ui/assets/icon-512x512.png "$appdir/usr/share/icons/hicolor/512x512/apps/greencam.png"
cp crates/greencam-ui/assets/icon-128x128.png "$appdir/usr/share/icons/hicolor/128x128/apps/greencam.png"
cp crates/greencam-ui/assets/icon-512x512.png "$appdir/greencam.png"
ln -s greencam.png "$appdir/.DirIcon"

cat >"$appdir/AppRun" <<EOF
#!/usr/bin/env sh
set -eu
HERE="\$(dirname "\$(readlink -f "\$0")")"
ldconfig_bin=""
if command -v ldconfig >/dev/null 2>&1; then
  ldconfig_bin="\$(command -v ldconfig)"
elif [ -x /sbin/ldconfig ]; then
  ldconfig_bin="/sbin/ldconfig"
fi
has_lib() {
  [ -n "\$ldconfig_bin" ] && "\$ldconfig_bin" -p 2>/dev/null | grep -qE "^[[:space:]]*\$1 \\(${ldconfig_arch}\\) => "
}
if ! has_lib 'libxkbcommon-x11\\.so\\.0' || ! has_lib 'libxkbcommon\\.so\\.0' || ! has_lib 'libxcb-xkb\\.so\\.1'; then
  export LD_LIBRARY_PATH="\$HERE/usr/lib\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}"
fi
exec "\$HERE/usr/bin/greencam" "\$@"
EOF
chmod 0755 "$appdir/AppRun"

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$appdir/com.greencam.GreenCam.desktop"
fi
if command -v appstreamcli >/dev/null 2>&1; then
  appstreamcli validate-tree --no-net "$appdir"
fi
"$appdir/AppRun" --help >/dev/null

if [[ -n "$stage_only_dir" ]]; then
  echo "Staged Linux AppDir at $appdir (v$version)"
  exit 0
fi

appimagetool_bin="${APPIMAGETOOL:-}"
if [[ -z "$appimagetool_bin" ]]; then
  if command -v appimagetool >/dev/null 2>&1; then
    appimagetool_bin="$(command -v appimagetool)"
  else
    echo "appimagetool not found on PATH (set APPIMAGETOOL=/path/to/appimagetool-x86_64.AppImage)" >&2
    exit 1
  fi
fi
[[ -x "$appimagetool_bin" ]] || { echo "appimagetool is not executable: $appimagetool_bin" >&2; exit 1; }

mkdir -p "$out_dir"
out_path="$out_dir/GreenCam-${version}-${arch}.AppImage"
rm -f "$out_path"

# Containers and GitHub-hosted runners often lack FUSE; extract-and-run works everywhere.
if [[ -z "${APPIMAGE_EXTRACT_AND_RUN:-}" ]] && [[ ! -r /dev/fuse || ! -w /dev/fuse ]]; then
  export APPIMAGE_EXTRACT_AND_RUN=1
fi

ARCH="$arch" "$appimagetool_bin" --no-appstream "$appdir" "$out_path"
chmod 0755 "$out_path"

# Headless smoke test of the packed AppImage.
APPIMAGE_EXTRACT_AND_RUN=1 "$out_path" --help >/dev/null

echo "Built $out_path ($(du -h "$out_path" | cut -f1))"
