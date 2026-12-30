#!/usr/bin/env bash
# Build the core for a browser: core.js for pages, two workers with their wasm, one for a live core and one
# that records, and the licenses of what is in them.
# Usage: scripts/build-browser.sh <directory>. Needs wasm-bindgen-cli in the version of
# wasm-bindgen in Cargo.lock.
set -euo pipefail
out=$(realpath -m "${1:?which directory should it go to?}")
cd "$(dirname "$0")/.."

target=$(cargo metadata --locked --no-deps --format-version 1 | jq -er .target_directory)
programs=(rusty-core-browser rusty-core-browser-recorder)
cargo build --locked --profile browser --target wasm32-unknown-unknown "${programs[@]/#/--package=}"
# The names of functions are for debuggers only, and take a tenth of the download.
for program in "${programs[@]//-/_}"; do
  wasm-bindgen --target web --no-typescript --remove-name-section --out-dir "$out" \
    "$target/wasm32-unknown-unknown/browser/$program.wasm"
done
cp crates/portable/browser/web/*.js "$out"
# Whoever serves the wasm passes on the code in it, which has to come with its licenses.
mkdir -p "$out/licenses"
cp LICENSE "$out/licenses/rusty-core.txt"
scripts/crate-licenses.sh wasm32-unknown-unknown "${programs[@]}" >"$out/licenses/crates.txt"
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$out/licenses/rust-standard-library.html"
