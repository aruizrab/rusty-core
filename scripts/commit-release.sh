#!/usr/bin/env bash
# Commit a prepared version on top of the checked-out commit, without a branch.
# Called by the scripts that run in GitHub Actions.
# Usage: scripts/commit-release.sh <version>
set -euo pipefail
cd "$(dirname "$0")/.."

git checkout --quiet --detach
scripts/prepare-release.sh "$1" "$(date --utc +%F)"
git add skills/rusty-core # Files can be new.
git -c user.name='github-actions[bot]' -c user.email='41898282+github-actions[bot]@users.noreply.github.com' \
  commit --quiet --all --message "chore: release $1"
