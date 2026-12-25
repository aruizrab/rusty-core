#!/usr/bin/env bash
# After CI passed on a commit of main: if it is a release, tag it and start its build.
# Otherwise, make the release pull request again on top of it.
# Called by .github/workflows/ci.yml.
set -euo pipefail
cd "$(dirname "$0")/.."

branch=automation/release # Only this script writes to it.
version=$(sed -nE 's/^version = "(.*)"$/\1/p' Cargo.toml)
if [[ $version =~ ^[0-9.]+$ && -z $(git tag --list "v$version") ]] && scripts/check-prepared.sh HEAD; then
  scripts/check-release.sh "v$version"
  git push --quiet origin "HEAD:refs/tags/v$version"
  # A tag that a workflow creates starts no other workflow.
  gh workflow run release.yml --ref "v$version"
  exit
fi

git fetch --quiet origin main
if [[ $(git rev-parse HEAD) != "$(git rev-parse origin/main)" ]]; then
  echo "main has moved on, so its next run does this"
  exit
fi
version=$(scripts/next-version.sh)
[[ -n $version ]] || { echo "nothing changed for users since the last release"; exit; }

scripts/commit-release.sh "$version"
git push --quiet --force origin "HEAD:refs/heads/$branch"
body=$(mktemp)
trap 'rm -f "$body"' EXIT
{
  echo "**Merging this publishes v$version.** Only the maintainer does that."
  echo
  echo "1. Tap **Approve workflows to run** below, and wait until the checks have passed."
  echo "2. Tap **Squash and merge**. After about half an hour the release is on the [releases page](https://github.com/$GITHUB_REPOSITORY/releases)."
  echo
  echo "This pull request changes only the version and the changelog, and a check compares it with what the scripts make. It follows \`main\` by itself, so do not edit it. [How releases work](https://github.com/$GITHUB_REPOSITORY/blob/main/docs/releasing.md)"
  echo
  echo "---"
  echo
  scripts/release-notes.sh "$version"
} >"$body"
# GitHub allows 65536 characters.
if (($(wc -c <"$body") > 60000)); then
  head -c 60000 "$body" | sed '$d' >"$body.short"
  echo "The rest is in the changelog." >>"$body.short"
  mv "$body.short" "$body"
fi

title="chore: release $version"
number=$(gh pr list --head "$branch" --base main --state open --json number,isCrossRepository \
  --jq '[.[] | select(.isCrossRepository | not)][0].number // empty')
if [[ -n $number ]]; then
  gh pr edit "$number" --title "$title" --body-file "$body"
else
  gh pr create --head "$branch" --base main --title "$title" --body-file "$body"
fi
