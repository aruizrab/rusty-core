#!/usr/bin/env bash
# Push a commit to a branch of our workflows, and open its pull request or update the open one.
# Called by the scripts that run in GitHub Actions.
# Usage: scripts/open-pull-request.sh <commit> <branch> <base> <title> <file with the description>
set -euo pipefail

commit=${1:?} branch=${2:?} base=${3:?} title=${4:?} body=${5:?}
push() { git push --quiet --force origin "$commit:refs/heads/$branch"; }
# GitHub allows 65536 characters.
if (($(wc -c <"$body") > 60000)); then
  head -c 60000 "$body" | sed '$d' >"$body.short"
  echo "The rest is in the changelog." >>"$body.short"
  mv "$body.short" "$body"
fi
number=$(gh pr list --head "$branch" --base "$base" --state open --json number,isCrossRepository \
  --jq '[.[] | select(.isCrossRepository | not)][0].number // empty')
if [[ -n $number ]]; then
  # In this order, because the next run looks at the commit. If this stops in between, it does both again.
  gh pr edit "$number" --title "$title" --body-file "$body"
  push
else
  push
  gh pr create --head "$branch" --base "$base" --title "$title" --body-file "$body"
fi
