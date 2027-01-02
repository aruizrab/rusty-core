#!/usr/bin/env bash
# After CI passed on a commit of main: if a release is published and not back on main, open the pull request that
# brings it back, and make it again on top of each later commit. Once it has landed, delete its branches.
# Called by .github/workflows/ci.yml.
set -euo pipefail
cd "$(dirname "$0")/.."

git fetch --quiet --prune --tags origin
open() { # branch: the number of its open pull request
  gh pr list --head "$1" --base main --state open --json number,isCrossRepository \
    --jq '[.[] | select(.isCrossRepository | not)][0].number // empty'
}
scripts/check-main-releases.sh
under_way=$(scripts/release-under-way.sh)
if [[ -n $under_way ]]; then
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
    scripts/open-pull-request.sh "$(git rev-parse HEAD)" "$branch" main "chore: bring $version back to main" "$body"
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
