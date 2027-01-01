#!/usr/bin/env bash
# After CI passed on a commit of main: if it is a release, tag it and start its build.
# Otherwise, make the release pull request again on top of it.
# While a release is under way on a branch of its own, do neither. Once that is published, open the pull request
# that brings it back to main, and make it again on top of each later commit.
# Called by .github/workflows/ci.yml.
set -euo pipefail
cd "$(dirname "$0")/.."

branch=automation/release # Only this script writes to it.
git fetch --quiet --prune --tags origin
open() { # branch: the number of its open pull request
  gh pr list --head "$1" --base main --state open --json number,isCrossRepository \
    --jq '[.[] | select(.isCrossRepository | not)][0].number // empty'
}
under_way=$(scripts/release-under-way.sh)
if [[ -n $under_way ]]; then
  old=$(open "$branch")
  [[ -z $old ]] || gh pr close "$old" --comment "${under_way//$'\n'/, } is made on a branch of its own instead."
  for version in $under_way; do
    ! grep -qF "## [$version] - " CHANGELOG.md || {
      echo "::error::main has $version already, but it is under way on a branch of its own. Revert what brought it here" >&2
      exit 1
    }
  done
  if [[ $(git rev-parse HEAD) != "$(git rev-parse refs/remotes/origin/main)" ]]; then
    echo "main has moved on, so its next run does the rest"
    exit
  fi
  published=$(gh release list --exclude-drafts --limit 100 --json tagName --jq '.[].tagName')
  for version in $under_way; do
    grep -qxF "v$version" <<<"$published" || continue
    branch=automation/back-$version # Only this script writes to it.
    if [[ -n $(open "$branch") && $(git rev-parse --verify --quiet "refs/remotes/origin/$branch^" || true) == "$(git rev-parse HEAD)" ]]; then
      echo "the pull request that brings $version back is up to date"
      exit
    fi
    git checkout --quiet --detach
    scripts/bring-back.sh "$version"
    git add --all
    git -c user.name='github-actions[bot]' -c user.email='41898282+github-actions[bot]@users.noreply.github.com' \
      commit --quiet --message "chore: bring $version back to main"
    git push --quiet --force origin "HEAD:refs/heads/$branch"
    body=$(mktemp)
    trap 'rm -f "$body"' EXIT
    {
      echo "v$version was made on a branch of its own and is published. This brings its version, its changelog and its skill for AI agents back to \`main\`. **No other release can start before that.**"
      echo
      echo "1. Tap **Approve workflows to run** below, and wait until the checks have passed. Merge nothing else meanwhile, because that makes this pull request again."
      echo "2. Tap **Squash and merge**."
      echo
      echo "A check compares it with what the scripts make. It follows \`main\` by itself, so do not edit it. [How releases work](https://github.com/$GITHUB_REPOSITORY/blob/main/docs/releasing.md)"
    } >"$body"
    scripts/open-pull-request.sh "$branch" main "chore: bring $version back to main" "$body"
    exit
  done
  exit
fi
# What came back to main needs its branches no more. The tag keeps the commits.
landed=$(git for-each-ref --format='%(refname:lstrip=4)' refs/remotes/origin/release/ | { grep -xE '[0-9]+\.[0-9]+\.[0-9]+' || true; })
for done in $landed; do
  for old in "automation/release-$done" "automation/back-$done" "release/$done"; do # That last one is what this looks for.
    # GitHub may have deleted them after the merge.
    ! git rev-parse --verify --quiet "refs/remotes/origin/$old" >/dev/null || git push --quiet origin --delete "refs/heads/$old"
  done
done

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
scripts/open-pull-request.sh "$branch" main "chore: release $version" "$body"
