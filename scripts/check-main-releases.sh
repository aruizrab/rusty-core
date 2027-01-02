#!/usr/bin/env bash
# Fail if the changelog of main has a release without a tag. While a release is under way on a branch of its own,
# that can only come from a release pull request of main that was merged all the same. Nothing would ever release it,
# and it would stand below the release that comes back.
# Reads what was fetched last. Needs all tags.
# Usage: scripts/check-main-releases.sh
set -euo pipefail
cd "$(dirname "$0")/.."

landed=$(git show refs/remotes/origin/main:CHANGELOG.md | sed -nE 's/^## \[([0-9]+\.[0-9]+\.[0-9]+)\] - .*/\1/p')
for version in $landed; do
  git rev-parse --verify --quiet "refs/tags/v$version" >/dev/null || {
    echo "::error::main has $version without a tag, while a release is under way on a branch of its own. Revert what brought it to main" >&2
    exit 1
  }
done
