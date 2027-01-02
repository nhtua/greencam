#!/usr/bin/env bash
# Build a development app bundle at <cargo target dir>/GreenCam.app (M8 spec §8.2; findings UI-5, AI-3).
#
# Layout:
#   Contents/MacOS/greencam                   release binary (debug with GREENCAM_APP_PROFILE=debug)
#   Contents/Resources/scripts/{simplify-onnx-model,export-paddle-onnx}.py  Model Manager helper scripts
#   Contents/Resources/plugins/*.gcplug       bundled first-party plugins (wasm-src/ is source, excluded)
#   Contents/Resources/AppIcon.icns          app icon from crates/greencam-ui/assets/icon-512x512.png
#   Contents/Resources/Credits.html          About panel description
#   Contents/Info.plist                       bundle id com.greencam.GreenCam (D7) + camera/display keys
#
# Signed ad hoc (`codesign -s -`) so TCC attributes camera access to GreenCam, not the terminal.
# No notarization (M10).
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "macos-dev-app.sh: macOS only" >&2
  exit 2
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

profile="${GREENCAM_APP_PROFILE:-release}"
cargo_args=(-p greencam-ui)
if [[ "${GREENCAM_CARGO_LOCKED:-0}" == "1" ]]; then
  cargo_args+=(--locked)
fi
case "$profile" in
  release) cargo build --release "${cargo_args[@]}" ;;
  debug) cargo build "${cargo_args[@]}" ;;
  *)
    echo "GREENCAM_APP_PROFILE must be 'release' or 'debug', got '$profile'" >&2
    exit 2
    ;;
esac

target_dir="$(cargo metadata --format-version 1 --no-deps \
  | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
bin_name="greencam"
bin_path="$target_dir/$profile/$bin_name"
[[ -x "$bin_path" ]] || { echo "missing binary: $bin_path" >&2; exit 1; }

version="${GREENCAM_VERSION:-}"
version="${version#v}"
if [[ -z "$version" ]]; then
  version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
fi
[[ -n "$version" ]] || { echo "cannot read workspace version from Cargo.toml" >&2; exit 1; }
bundle_version="${version%%[-+]*}"
[[ -n "$bundle_version" ]] || bundle_version="$version"

app="$target_dir/GreenCam.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/scripts" "$app/Contents/Resources/plugins"

cp "$bin_path" "$app/Contents/MacOS/$bin_name"
if [[ "${GREENCAM_STRIP:-0}" == "1" && "$profile" == "release" ]]; then
  strip -x "$app/Contents/MacOS/$bin_name"
fi
cp scripts/simplify-onnx-model.py scripts/export-paddle-onnx.py "$app/Contents/Resources/scripts/"
for plug in plugins/*.gcplug; do
  cp -R "$plug" "$app/Contents/Resources/plugins/"
done
find "$app/Contents/Resources" -name .DS_Store -delete

# App icon: every iconset size from the 512 px source (sips and iconutil ship with macOS).
icon_src="crates/greencam-ui/assets/icon-512x512.png"
iconset="$(mktemp -d)/AppIcon.iconset"
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$icon_src" --out "$iconset/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  if ((double <= 512)); then
    sips -z "$double" "$double" "$icon_src" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
  fi
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/AppIcon.icns"
rm -rf "$(dirname "$iconset")"

app_description="Virtual green backdrop, backgrounds, and live effects for OBS and calls"

cat >"$app/Contents/Resources/Credits.html" <<EOF
<!DOCTYPE html>
<html>
<head><meta charset="utf-8"><style>
body { font-family: -apple-system, sans-serif; font-size: 11px; text-align: center; margin: 0; background: transparent; color: #1d1d1f; }
@media (prefers-color-scheme: dark) { body { color: #f5f5f7; } }
</style></head>
<body>$app_description</body>
</html>
EOF

cat >"$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>com.greencam.GreenCam</string>
  <key>CFBundleName</key>
  <string>GreenCam OSS</string>
  <key>CFBundleGetInfoString</key>
  <string>$app_description</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.video</string>
  <key>CFBundleExecutable</key>
  <string>$bin_name</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>$version</string>
  <key>CFBundleVersion</key>
  <string>$bundle_version</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>NSCameraUsageDescription</key>
  <string>GreenCam uses the camera to show and process your video.</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
</dict>
</plist>
EOF

plutil -lint "$app/Contents/Info.plist"
codesign -s - --force "$app"
codesign -dv "$app" 2>&1

echo
echo "Built $app ($profile, v$version). Launch with:"
echo "  open $app"
