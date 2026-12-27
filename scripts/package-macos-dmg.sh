#!/usr/bin/env bash
# Package GreenCam.app into a compressed macOS disk image:
#   <out_dir>/GreenCam-<version>-macos-<arch>.dmg
#
# Reuses scripts/macos-dev-app.sh (release, locked, stripped, ad-hoc signed) and
# stages GreenCam.app alongside an /Applications symlink for drag-and-drop install.
# No Apple Developer ID notarization yet (M10).
#
# Usage:
#   scripts/package-macos-dmg.sh [--out-dir dist] [--version 2.0.0] [--app PATH]
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "package-macos-dmg.sh: macOS only" >&2
  exit 2
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

out_dir="$repo_root/dist"
version="${GREENCAM_VERSION:-}"
app_override=""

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
    --app)
      [[ $# -ge 2 ]] || { echo "--app requires a path" >&2; exit 2; }
      app_override="$2"
      shift 2
      ;;
    -h|--help)
      sed -n '2,11p' "${BASH_SOURCE[0]}"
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

if [[ -n "$app_override" ]]; then
  app="$app_override"
else
  GREENCAM_APP_PROFILE=release \
    GREENCAM_CARGO_LOCKED=1 \
    GREENCAM_STRIP=1 \
    GREENCAM_VERSION="$version" \
    "$repo_root/scripts/macos-dev-app.sh"
  target_dir="$(cargo metadata --format-version 1 --no-deps \
    | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
  app="$target_dir/GreenCam.app"
fi

[[ -d "$app" && -x "$app/Contents/MacOS/greencam" ]] || { echo "missing app bundle: $app" >&2; exit 1; }
codesign --verify --deep --strict "$app"
"$app/Contents/MacOS/greencam" --help >/dev/null

staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT
ditto "$app" "$staging/GreenCam.app"
ln -s /Applications "$staging/Applications"

arch="$(uname -m)"
mkdir -p "$out_dir"
dmg_path="$out_dir/GreenCam-${version}-macos-${arch}.dmg"
rm -f "$dmg_path"

# macOS 13+ background scanners (XProtect/Spotlight/DiskArbitration) occasionally
# cause transient "Resource busy" failures in hdiutil create on CI runners.
attempt=1
max_attempts=5
until hdiutil create \
  -volname "GreenCam" \
  -srcfolder "$staging" \
  -ov \
  -format UDZO \
  -imagekey zlib-level=9 \
  "$dmg_path"; do
  if (( attempt >= max_attempts )); then
    echo "hdiutil create failed after $max_attempts attempts" >&2
    exit 1
  fi
  echo "hdiutil create failed (attempt $attempt/$max_attempts); retrying in 3s..." >&2
  rm -f "$dmg_path"
  sleep 3
  attempt=$((attempt + 1))
done

# shortcut: ad-hoc signature only, upgrade to Developer ID signing + notarytool in M10.
codesign --force --sign - "$dmg_path"
hdiutil verify "$dmg_path"

echo "Built $dmg_path ($(du -h "$dmg_path" | cut -f1))"
