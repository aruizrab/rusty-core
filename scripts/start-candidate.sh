#!/usr/bin/env bash
# Tag a release candidate of the checked-out commit of main, and start its build.
# Called by .github/workflows/start-candidate.yml.
set -euo pipefail
cd "$(dirname "$0")/.."

under_way=$(scripts/release-under-way.sh | paste -sd ' ')
[[ -z $under_way ]] || { echo "::error::$under_way is under way on a branch of its own. Start its next candidate there" >&2; exit 1; }
version=$(scripts/next-version.sh --candidate)
[[ -n $version ]] || { echo "::error::nothing changed for users since the last release" >&2; exit 1; }
scripts/commit-release.sh "$version"
scripts/check-release.sh "v$version"
git push --quiet origin "HEAD:refs/tags/v$version"
# A tag starts nothing. The name is in full, because a tag could be called main.
gh workflow run release.yml --ref refs/heads/main --field "tag=v$version"
echo "v$version is being built" >>"$GITHUB_STEP_SUMMARY"
