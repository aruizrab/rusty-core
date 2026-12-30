#!/usr/bin/env bash
# Build the landing page and the console, use both in a headless browser as a visitor does, and compare
# a dataset that the landing page records with that of rusty-core sim. Needs the same as scripts/check-browser.sh.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

scripts/build-site.sh "$work/site"
cargo build --locked --release --quiet --package rusty-core
core=$(cargo metadata --locked --no-deps --format-version 1 | jq -er .target_directory)/release/rusty-core

SITE=$work/site node --test site/tests/run.test.mjs
mkdir "$work/saved"
node site/tests/run.mjs "$work/site" "$work/saved"

node site/tests/console.mjs "$work/site" "$work/console"
SITE=$work/site node --test site/tests/console.test.mjs

"$core" sim "$work/saved/network.yaml" "$work/dataset" >/dev/null
# The checksum of a dataset is that of its manifest.
[ "$(sha256sum <"$work/dataset/manifest.json")" = "$(cat "$work/saved/network.sum")  -" ] ||
  { echo 'error: the page gives another checksum than rusty-core for the same scenario' >&2; exit 1; }
echo 'The page records the same dataset as rusty-core.'
