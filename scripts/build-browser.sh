#!/usr/bin/env bash
# Build the core for a browser: core.js for pages, and two workers with their wasm, one for a live
# core and one that records.
# Usage: scripts/build-browser.sh <directory>. Needs wasm-bindgen-cli in the version of
# wasm-bindgen in Cargo.lock.
set -euo pipefail
out=$(realpath -m "${1:?which directory should it go to?}")
cd "$(dirname "$0")/.."

target=$(cargo metadata --locked --no-deps --format-version 1 | jq -er .target_directory)
cargo build --locked --profile browser --target wasm32-unknown-unknown \
  --package rusty-core-browser --package rusty-core-browser-recorder
# The names of functions are for debuggers only, and take a tenth of the download.
for program in rusty_core_browser rusty_core_browser_recorder; do
  wasm-bindgen --target web --no-typescript --remove-name-section --out-dir "$out" \
    "$target/wasm32-unknown-unknown/browser/$program.wasm"
done
cp crates/portable/browser/web/*.js "$out"
