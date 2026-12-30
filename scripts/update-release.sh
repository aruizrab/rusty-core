#!/usr/bin/env bash
# After CI passed on a commit of main: if it is a release, tag it and start its build.
# Otherwise, make the release pull request again on top of it.
# Called by .github/workflows/ci.yml.
set -euo pipefail
cd "$(dirname "$0")/.."

branch=automation/release # Only this script writes to it.
version=$(sed -nE 's/^version = "(.*)"$/\1/p' Cargo.toml)
if [[ $version =~ ^[0-9.]+$ ]]; then
  tag=v$version
  tagged=$(git rev-parse --verify --quiet "refs/tags/$tag^{commit}" || true)
  if [[ -z $tagged ]] && scripts/check-prepared.sh HEAD; then
    scripts/check-release.sh "$tag"
    git push --quiet origin "HEAD:refs/tags/$tag"
    tagged=$(git rev-parse HEAD)
  elif [[ -z $tagged ]] && grep -qF "## [$version] - " CHANGELOG.md; then
    echo "::error::$version was merged but never released. docs/releasing.md says how to go on" >&2
    exit 1
  fi
  if [[ $tagged == "$(git rev-parse HEAD)" ]]; then
    published=$(gh release list --exclude-drafts --limit 100 --json tagName --jq '.[].tagName')
    # A tag starts nothing. An earlier try may have failed after it created the tag. The
    # name is in full, because a tag could be called main.
    grep -qxF "$tag" <<<"$published" || gh workflow run release.yml --ref refs/heads/main --field "tag=$tag"
    exit
  fi
fi

git fetch --quiet origin main
if [[ $(git rev-parse HEAD) != "$(git rev-parse refs/remotes/origin/main)" ]]; then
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
  echo "**Merging this publishes v$version.** [GOVERNANCE.md](https://github.com/$GITHUB_REPOSITORY/blob/main/GOVERNANCE.md#merging) says who may do that, and when."
  echo
  echo "1. Tap **Approve workflows to run** below, and wait until the checks have passed."
  echo "2. Tap **Squash and merge**. After about a quarter of an hour the release is on the [releases page](https://github.com/$GITHUB_REPOSITORY/releases)."
  echo
  echo "This pull request changes only the version, the changelog and the skill for AI agents, and a check compares it with what the scripts make. It follows \`main\` by itself, so do not edit it. [How releases work](https://github.com/$GITHUB_REPOSITORY/blob/main/docs/releasing.md)"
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
