#!/usr/bin/env bash
# After CI passed on a commit of a release branch: if it is the official release, tag it and start its
# build. Otherwise, open or update the pull request that makes it.
# Called by .github/workflows/ci.yml, from a checkout of main, because this job can write.
# Usage: scripts/update-release-branch.sh <version> <commit>
set -euo pipefail
cd "$(dirname "$0")/.."

version=${1:?}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "release/$version is not the branch of a release"; exit; }
commit=$(git rev-parse --verify "${2:?}^{commit}")
git fetch --quiet --prune --tags origin
tip=$(git rev-parse --verify --quiet "refs/remotes/origin/release/$version" || true)
if [[ $tip != "$commit" ]]; then
  echo "release/$version has moved on, so its next run does this"
  exit
fi
if ! git show "$commit:CHANGELOG.md" | grep -F "## [$version] - " >/dev/null; then
  scripts/propose-release.sh "$version"
  exit
fi

tag=v$version
tagged=$(git rev-parse --verify --quiet "refs/tags/$tag^{commit}" || true)
if [[ -z $tagged ]]; then
  # With the tag, the release would count as over, and the way back would never be opened.
  landed=$(git show refs/remotes/origin/main:CHANGELOG.md)
  if grep -qF "## [$version] - " <<<"$landed"; then
    echo "::error::main has $version already, without a tag. Revert what brought it there, then run this again" >&2
    exit 1
  fi
  scripts/check-release.sh "$tag" "$commit"
  git push --quiet origin "$commit:refs/tags/$tag"
elif [[ $tagged != "$commit" ]]; then
  echo "::error::$tag is another commit than the release on release/$version" >&2
  exit 1
fi
scripts/start-build.sh "$tag"
