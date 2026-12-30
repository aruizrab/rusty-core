#!/usr/bin/env bash
# Write the presets, with where their values come from, into docs/presets.md. A test checks that they are there.
# Usage: scripts/document-presets.sh
set -euo pipefail
cd "$(dirname "$0")/.."

page=docs/presets.md
new=$(mktemp)
trap 'rm -f "$new"' EXIT
sed '/^## The presets$/q' "$page" >"$new"
cargo build --quiet --package rusty-core
while read -r name _; do
  # shellcheck disable=SC2016 # The backquotes belong to the text.
  printf '\n### `%s`\n\n```yaml\n%s\n```\n' "$name" "$(cargo run --quiet --package rusty-core -- presets "$name")" >>"$new"
done < <(cargo run --quiet --package rusty-core -- presets)
cat "$new" >"$page"
