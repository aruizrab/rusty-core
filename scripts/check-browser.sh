#!/usr/bin/env bash
# Use the core in a headless browser as a page does, compare its datasets with those of
# rusty-core sim, and hold the limits in crates/portable/browser/tests/limits.json. Needs
# Node.js, wasm-bindgen-cli in the version of wasm-bindgen in Cargo.lock, and Chrome or Chromium,
# whose program can be given in CHROME.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
scenario=scenarios/first-dataset.yaml

scripts/build-browser.sh "$work/site"
cargo build --locked --release --quiet --package rusty-core
core=$(cargo metadata --locked --no-deps --format-version 1 | jq -er .target_directory)/release/rusty-core

"$core" sim "$scenario" "$work/whole" >/dev/null
printf 'to 10\nsave %s\n' "$work/snapshot.json" | "$core" play "$scenario" "$work/part" >/dev/null 2>&1

node crates/portable/browser/tests/run.mjs "$work"
# Somebody added something to this run in the browser.
"$core" restore "$work/changed.json" "$work/changed" </dev/null >/dev/null 2>&1

for name in whole part changed; do
  mkdir "$work/browser-$name"
  tar --extract --file "$work/$name.tar" --directory "$work/browser-$name" --strip-components 1
  # host.json says when and where the run took place, so a browser does not write it.
  diff --recursive --brief --exclude host.json "$work/$name" "$work/browser-$name" ||
    { echo "error: the browser records other files than rusty-core for the $name run" >&2; exit 1; }
  # The checksum of a dataset is that of its manifest.
  [ "$(sha256sum <"$work/$name/manifest.json")" = "$(cat "$work/$name.sum")  -" ] ||
    { echo "error: the browser gives another checksum than rusty-core for the $name run" >&2; exit 1; }
done
echo 'The browser records the same files as rusty-core.'
