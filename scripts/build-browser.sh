#!/usr/bin/env bash
# Build the core for a browser: core.js for pages, and the worker with its wasm.
# Usage: scripts/build-browser.sh <directory>. Needs wasm-bindgen-cli in the version of
# wasm-bindgen in Cargo.lock.
set -euo pipefail
out=$(realpath -m "${1:?which directory should it go to?}")
cd "$(dirname "$0")/.."

target=$(cargo metadata --locked --no-deps --format-version 1 | jq -er .target_directory)
cargo build --locked --profile browser --package rusty-core-browser --target wasm32-unknown-unknown
# The names of functions are for debuggers only, and take a tenth of the download.
wasm-bindgen --target web --no-typescript --remove-name-section --out-dir "$out" \
  "$target/wasm32-unknown-unknown/browser/rusty_core_browser.wasm"
cp crates/portable/browser/web/*.js "$out"
