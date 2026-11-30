#!/usr/bin/env bash
# Build the OpenPRC WebAssembly module and its JS glue into web/pkg/.
# Requires: rustup target add wasm32-unknown-unknown
#           cargo install wasm-bindgen-cli --version 0.2.130
set -euo pipefail
cd "$(dirname "$0")/.."

PROFILE="${1:-release}"
FLAG=""; [ "$PROFILE" = "release" ] && FLAG="--release"

echo ">> cargo build ($PROFILE) for wasm32-unknown-unknown"
cargo build -p openprc-wasm $FLAG --target "wasm32-unknown-unknown"

WASM="target/wasm32-unknown-unknown/$PROFILE/openprc_wasm.wasm"
echo ">> wasm-bindgen -> web/pkg/"
rm -rf web/pkg && mkdir -p web/pkg
wasm-bindgen "$WASM" --out-dir web/pkg --target web --no-typescript

echo ">> done:"
ls -la web/pkg/
du -h web/pkg/*_bg.wasm
