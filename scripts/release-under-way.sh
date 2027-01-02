#!/usr/bin/env bash
# Print the version of each release that is under way on a branch of its own: the branch exists, or the
# release has its tag. It is over once it has its tag and main has its changelog. The changelog alone can only
# come from somebody who wrote it there by hand. Meanwhile, no other release can start, and main makes no candidate.
# Reads what was fetched last. Needs all branches and tags.
# Usage: scripts/release-under-way.sh
set -euo pipefail
cd "$(dirname "$0")/.."

tagged=$(git for-each-ref --format='%(refname:lstrip=2)' 'refs/tags/v*' | sed 's/^v//')
landed=$(git show refs/remotes/origin/main:CHANGELOG.md | sed -nE 's/^## \[([0-9]+\.[0-9]+\.[0-9]+)\] - .*/\1/p')
over=$(grep -xF "$landed" <<<"$tagged" || true)
branches=$(git for-each-ref --format='%(refname:lstrip=4)' 'refs/remotes/origin/release/')
grep -xE '[0-9]+\.[0-9]+\.[0-9]+' <<<"$branches"$'\n'"$tagged" | sort -Vu | grep -vxF "$over" || true
