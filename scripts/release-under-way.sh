#!/usr/bin/env bash
# Print the version of each release that is under way on a branch of its own: the branch exists, or the
# release has its tag, and main does not have its changelog yet. Meanwhile, main makes no other.
# Reads what was fetched last. Needs all branches and tags.
# Usage: scripts/release-under-way.sh
set -euo pipefail
cd "$(dirname "$0")/.."

landed=$(git show refs/remotes/origin/main:CHANGELOG.md | sed -nE 's/^## \[([0-9]+\.[0-9]+\.[0-9]+)\] - .*/\1/p')
versions=$(
  git for-each-ref --format='%(refname:lstrip=4)' 'refs/remotes/origin/release/'
  git for-each-ref --format='%(refname:lstrip=2)' 'refs/tags/v*' | sed 's/^v//'
)
grep -xE '[0-9]+\.[0-9]+\.[0-9]+' <<<"$versions" | sort -Vu | grep -vxF "$landed" || true
