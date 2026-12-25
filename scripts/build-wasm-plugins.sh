#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="${REPO_ROOT}/plugins/wasm-src/Cargo.toml"
OUT_DIR="${REPO_ROOT}/plugins/wasm-src/target/wasm32-unknown-unknown/release"
MAX_BYTES=65536

cargo build --manifest-path "${MANIFEST}" --locked --target wasm32-unknown-unknown --release

copy_wasm() {
    local crate_bin="$1"
    local plugin_dir="$2"
    local src="${OUT_DIR}/${crate_bin}"
    local dst="${REPO_ROOT}/plugins/${plugin_dir}/plugin.wasm"
    mkdir -p "$(dirname "${dst}")"
    cp "${src}" "${dst}"
    local size
    size=$(wc -c < "${dst}")
    if (( size > MAX_BYTES )); then
        echo "error: ${dst} is ${size} bytes (exceeds ${MAX_BYTES} byte limit)" >&2
        exit 1
    fi
    echo "built ${dst} (${size} bytes)"
}

copy_wasm "golden_aura.wasm" "golden-aura.gcplug"
copy_wasm "soap_bubble_play.wasm" "soap-bubble-play.gcplug"
