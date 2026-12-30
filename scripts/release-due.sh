#!/usr/bin/env bash
# Keep an issue open while a new feature on main has waited for its release for more than two days,
# with a list of all that wait, and close it once they are released. Run on main by
# .github/workflows/release-due.yml. Needs the full history, its tags and the gh CLI.
# Usage: GH_REPO=owner/name scripts/release-due.sh
set -euo pipefail
cd "$(dirname "$0")/.."
: "${GH_REPO:?set GH_REPO to owner/name}"

# What GitHub calls the latest is published and official. A tag alone could be a release that failed.
last=$(gh api "repos/$GH_REPO/releases/latest" --jq .tag_name)
log=$(git log --first-parent --reverse --format='%ct%x09%s' "refs/tags/$last..HEAD")
waiting='' oldest=''
feature='^(feat(\([a-z0-9-]+\))?!?|[a-z]+(\([a-z0-9-]+\))?!): '
while IFS=$'\t' read -r time title; do
  [[ $title =~ $feature ]] || continue
  oldest=${oldest:-$time}
  waiting+="- $(date --utc --date="@$time" +%F): $title"$'\n'
done <<<"$log"

# Anyone can open an issue with this title, so only one from the workflow counts.
title='A release is due'
open=$(gh api "repos/$GH_REPO/issues?state=open&creator=github-actions%5Bbot%5D&per_page=100" \
  --jq "[.[] | select(.title == \"$title\")][0].number // empty")

if [[ -z $oldest ]] || (($(date +%s) - oldest <= 2 * 24 * 60 * 60)); then
  echo "nothing has waited for more than two days since $last"
  [[ -z $open ]] || gh api --silent -X PATCH "repos/$GH_REPO/issues/$open" -f state=closed -f state_reason=completed
  exit
fi
body="These changes have been on \`main\` since $last, and the first of them for more than two days. Make a [release candidate, and then the release](https://github.com/$GH_REPO/blob/main/docs/releasing.md). This issue follows \`main\` and closes itself after the release.

$waiting"
echo "$body"
if [[ -n $open ]]; then
  jq -n --arg body "$body" '{$body}' | gh api --silent -X PATCH "repos/$GH_REPO/issues/$open" --input -
else
  jq -n --arg title "$title" --arg body "$body" \
    '{$title, $body, labels: ["type:chore", "status:ready", "priority:high", "area:ci"]}' |
    gh api --silent -X POST "repos/$GH_REPO/issues" --input -
fi
