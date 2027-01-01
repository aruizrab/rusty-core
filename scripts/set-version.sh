#!/usr/bin/env bash
# Set a version in Cargo.toml and both lock files, and on the pages that say how to get it.
# Called by the scripts that prepare a release and bring it back to main.
# Usage: scripts/set-version.sh <version> [--pages], which leaves out the first three
set -euo pipefail
cd "$(dirname "$0")/.."

version=${1:?}
if [[ ${2:-} != --pages ]]; then
  sed -i -E "s/^version = \".*\"$/version = \"$version\"/" Cargo.toml
  # Only our crates have this name. The one of the fuzz targets has a version of its own.
  sed -i -E "/^name = \"rusty-core(-.*)?\"$/ { /-fuzz\"$/! { n; s/^version = \".*\"$/version = \"$version\"/ } }" \
    Cargo.lock fuzz/Cargo.lock
fi

# What people download, and the documentation that fits it. Links to other files of a version stay.
old='v[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?'
sed -i -E "s,^tag=$old,tag=v$version,
  s,(ghcr\.io/aruizrab/rusty-core:)$old,\1v$version,g
  s,(rusty-core/blob/)$old/docs/,\1v$version/docs/,g" \
  README.md docs/README.md docs/quick-start.md docs/container.md site/index.html deploy/batch/job.yaml
