#!/usr/bin/env bash
# Check that the checked-out commit can be released under a tag: the version and the
# changelog say so, it is on main, and CI passed there.
# Needs the full history, and the gh CLI unless the last check is skipped.
# Usage: scripts/check-release.sh <tag> [--skip-ci]
set -euo pipefail
cd "$(dirname "$0")/.."

tag=${1:?}
fail() { echo "error: $1" >&2; exit 1; }

version=$(cargo metadata --locked --no-deps --format-version 1 |
  jq -er '.packages[] | select(.name == "rusty-core").version')
[[ $tag == "v$version" ]] || fail "Cargo.toml has version $version, so the tag is v$version and not $tag"

scripts/release-notes.sh "$version" >/dev/null

commit=$(git rev-parse HEAD)
git merge-base --is-ancestor "$commit" origin/main || fail "$commit is not on main"

[[ ${2:-} == --skip-ci ]] && exit
results=$(gh api "repos/aruizrab/rusty-core/commits/$commit/check-runs?check_name=ci" \
  --jq '[.check_runs[] | select(.app.slug == "github-actions") | .conclusion // .status] | unique | join(" ")')
[[ $results == success ]] || fail "the check 'ci' of $commit has to pass first. It says: ${results:-nothing}"
