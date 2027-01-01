#!/usr/bin/env bash
# Open or update the pull request that makes the official release on a release branch.
# If the release has a feature or a breaking change, it waits for an introduction under Unreleased in the
# changelog, unless it is open already or --without-introduction is given.
# Called by the scripts that run in GitHub Actions, from a checkout of main.
# Usage: scripts/propose-release.sh <version> [--without-introduction]
set -euo pipefail
cd "$(dirname "$0")/.."

version=${1:?}
base=release/$version
branch=automation/release-$version # Only this script writes to it.
tip=$(git rev-parse --verify "refs/remotes/origin/$base")
# Before anything of the branch runs.
scripts/check-release-branch.sh "$version" "$tip"

number=$(gh pr list --head "$branch" --base "$base" --state open --json number,isCrossRepository \
  --jq '[.[] | select(.isCrossRepository | not)][0].number // empty')
if [[ -n $number && $(git rev-parse --verify --quiet "refs/remotes/origin/$branch^" || true) == "$tip" ]]; then
  echo "the release pull request is up to date"
  exit
fi

work=$(mktemp -d)
trap 'rm -rf "$work"; git worktree prune' EXIT
git worktree add --quiet --detach "$work/tree" "$tip"
next=$("$work/tree/scripts/next-version.sh")
[[ $next == "$version" ]] || {
  echo "::error::$base would be ${next:-no release} now. Give the branch up, as docs/releasing.md says" >&2
  exit 1
}
if [[ -z $number && ${2:-} != --without-introduction ]]; then
  kinds=$("$work/tree/scripts/release-commits.sh" | cut -f 1)
  text=$(git show "$tip:CHANGELOG.md" | awk '/^## / || /^\[[^]]+\]: / { on = 0 } on; $0 == "## [Unreleased]" { on = 1 }')
  if grep -qxE 'breaking|feat' <<<"$kinds" && [[ -z ${text//[[:space:]]/} ]]; then
    echo "$base needs an introduction under Unreleased in CHANGELOG.md before it can be released" >>"$GITHUB_STEP_SUMMARY"
    exit
  fi
fi

"$work/tree/scripts/commit-release.sh" "$version"
commit=$(git -C "$work/tree" rev-parse HEAD)
git push --quiet --force origin "$commit:refs/heads/$branch"
repository=https://github.com/aruizrab/rusty-core
{
  echo "**Merging this publishes v$version.** [GOVERNANCE.md]($repository/blob/main/GOVERNANCE.md#merging) says who may do that, and when."
  echo
  echo "1. Tap **Approve workflows to run** below, and wait until the checks have passed."
  echo "2. Tap **Squash and merge**, and keep the title. After about half an hour the release is on the [releases page]($repository/releases)."
  echo
  echo "This pull request changes only the version, the changelog and the skill for AI agents, and a check compares it with what the scripts make. It follows \`$base\` by itself, so do not edit it. [How releases work]($repository/blob/main/docs/releasing.md)"
  echo
  echo "---"
  echo
  git show "$commit:CHANGELOG.md" >"$work/changelog"
  scripts/release-notes.sh "$version" "$work/changelog"
} >"$work/body"
scripts/open-pull-request.sh "$branch" "$base" "chore: release $version" "$work/body"
