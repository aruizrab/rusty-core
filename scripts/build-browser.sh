#!/usr/bin/env bash
# Build the core for a browser: core.js for pages, two workers with their wasm, one for a live core and one
# that records, packed too, what unpacks them, and the licenses of what is in them.
# Usage: scripts/build-browser.sh <directory>. Needs Node.js, and wasm-bindgen-cli in the
# version of wasm-bindgen in Cargo.lock.
set -euo pipefail
out=$(realpath -m "${1:?which directory should it go to?}")
cd "$(dirname "$0")/.."
command -v node >/dev/null || { echo "error: Node.js is missing, which packs the programs" >&2; exit 1; }

target=$(cargo metadata --locked --no-deps --format-version 1 | jq -er .target_directory)
programs=(rusty-core-browser rusty-core-browser-recorder rusty-core-unpack)
cargo build --locked --profile browser --target wasm32-unknown-unknown "${programs[@]/#/--package=}"
# The names of functions are for debuggers only, and take a tenth of the download.
for program in "${programs[@]//-/_}"; do
  wasm-bindgen --target web --no-typescript --remove-name-section --out-dir "$out" \
    "$target/wasm32-unknown-unknown/browser/$program.wasm"
done
cp crates/portable/browser/web/*.js "$out"
# Servers such as GitHub Pages do not send Brotli, so the page gets the core packed and unpacks it
# itself (unpack.js). The plain files stay for when that fails.
# shellcheck disable=SC2016 # Those are for Node.js.
node -e 'const fs = require("node:fs"), zlib = require("node:zlib");
for (const file of process.argv.slice(1)) fs.writeFileSync(`${file}.brotli`, zlib.brotliCompressSync(fs.readFileSync(file)));
' "$out"/rusty_core_browser{,_recorder}_bg.wasm
# Whoever serves the wasm passes on the code in it, which has to come with its licenses.
mkdir -p "$out/licenses"
cp LICENSE "$out/licenses/rusty-core.txt"
scripts/crate-licenses.sh wasm32-unknown-unknown "${programs[@]}" >"$out/licenses/crates.txt"
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$out/licenses/rust-standard-library.html"
