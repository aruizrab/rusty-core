#!/usr/bin/env bash
# Open a pull request of our workflows, or update the open one from that branch.
# Called by the scripts that run in GitHub Actions.
# Usage: scripts/open-pull-request.sh <branch> <base> <title> <file with the description>
set -euo pipefail

branch=${1:?} base=${2:?} title=${3:?} body=${4:?}
# GitHub allows 65536 characters.
if (($(wc -c <"$body") > 60000)); then
  head -c 60000 "$body" | sed '$d' >"$body.short"
  echo "The rest is in the changelog." >>"$body.short"
  mv "$body.short" "$body"
fi
number=$(gh pr list --head "$branch" --base "$base" --state open --json number,isCrossRepository \
  --jq '[.[] | select(.isCrossRepository | not)][0].number // empty')
if [[ -n $number ]]; then
  gh pr edit "$number" --title "$title" --body-file "$body"
else
  gh pr create --head "$branch" --base "$base" --title "$title" --body-file "$body"
fi
