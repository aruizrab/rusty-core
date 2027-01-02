#!/usr/bin/env bash
# Fail if the changelog of main has a release without a tag, which somebody wrote there by hand. Nothing would ever
# release it, and it would stand below the release that comes back.
# Reads what was fetched last. Needs all tags.
# Usage: scripts/check-main-releases.sh
set -euo pipefail
cd "$(dirname "$0")/.."

landed=$(git show refs/remotes/origin/main:CHANGELOG.md | sed -nE 's/^## \[([0-9]+\.[0-9]+\.[0-9]+)\] - .*/\1/p')
for version in $landed; do
  git rev-parse --verify --quiet "refs/tags/v$version" >/dev/null || {
    echo "::error::main has $version without a tag, and releases come only from a branch of their own. Revert what brought it to main" >&2
    exit 1
  }
done
