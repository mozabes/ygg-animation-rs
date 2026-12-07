#!/usr/bin/env bash
# Build the browser package into web/pkg (ES module + .wasm).
# Needs: rustup target add wasm32-unknown-unknown; cargo install wasm-bindgen-cli --version 0.2.130
set -euo pipefail
cd "$(dirname "$0")/.."
RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+simd128" cargo build --release --target wasm32-unknown-unknown -p ygg-web
wasm-bindgen --target web --out-dir web/pkg target/wasm32-unknown-unknown/release/ygg_web.wasm
ls -l web/pkg/ygg_web_bg.wasm
