#!/usr/bin/env bash
# Build the landing page with its core, and the web console below it, ready to be served. Usage:
# scripts/build-site.sh <directory>, which must not exist or be empty. Needs Node.js with npm, and
# wasm-bindgen-cli in the version of wasm-bindgen in Cargo.lock.
set -euo pipefail
out=$(realpath -m "${1:?which directory should it go to?}")
cd "$(dirname "$0")/.."

mkdir -p "$out"
[ -z "$(ls -A "$out")" ] || { echo "error: $out is not empty" >&2; exit 1; }

scripts/build-browser.sh "$out/core"
cp site/*.html site/*.css site/*.js site/network.yaml "$out"
mkdir "$out/style"
cp -R docs/style/{tokens.css,mark.svg,head-wide.webp,head-narrow.webp,social-preview.jpg,fonts} "$out/style"
node site/build/record.mjs "$out"

npm --prefix console ci --no-audit --no-fund # .npmrc keeps packages from running code.
npm --prefix console run build
cp -R console/dist "$out/console"
mkdir "$out/console/core"
# Both pages use the same files, so a browser gets the core only once.
echo 'export * from "../../core/core.js";' >"$out/console/core/core.js"
