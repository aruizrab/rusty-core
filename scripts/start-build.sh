#!/usr/bin/env bash
# Start the build of a tag that was made on a release branch, unless it is published or being built.
# Called by the scripts that run in GitHub Actions.
# Usage: scripts/start-build.sh <tag>
set -euo pipefail

tag=${1:?}
published=$(gh release list --exclude-drafts --limit 100 --json tagName --jq '.[].tagName')
if grep -qxF "$tag" <<<"$published"; then
  echo "$tag is published already"
  exit
fi
# The title is the run-name in release.yml.
running=$(gh api "repos/aruizrab/rusty-core/actions/workflows/release.yml/runs?event=workflow_dispatch&per_page=100" \
  --jq '.workflow_runs[] | select(.status != "completed") | .display_title')
if grep -qxF "Release $tag" <<<"$running"; then
  echo "$tag is being built already"
  exit
fi
# A tag starts nothing. The name is in full, because a tag could be called main.
gh workflow run release.yml --ref refs/heads/main --field "tag=$tag"
echo "$tag is being built" >>"$GITHUB_STEP_SUMMARY"
