#!/usr/bin/env bash
# Build the second design of the landing page. Usage: scripts/build-site-forge.sh <directory>, which must not exist or be
# empty. It takes the core, the scenario and what reads the events from the first design, so it needs the same.
set -euo pipefail
out=$(realpath -m "${1:?which directory should it go to?}")
cd "$(dirname "$0")/.."

mkdir -p "$out"
[ -z "$(ls -A "$out")" ] || { echo "error: $out is not empty" >&2; exit 1; }

scripts/build-browser.sh "$out/core"
cp site/{control,run,faults}.js site/network.yaml site-forge/*.{html,css,js,woff2} "$out"
mkdir "$out/style"
cp -R docs/style/{tokens.css,mark.svg,head-wide.webp,head-narrow.webp,fonts} "$out/style"
node site/build/record.mjs "$out"
