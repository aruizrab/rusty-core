#!/usr/bin/env bash
# Say in a comment what labels an open issue lacks once it is past triage, as
# docs/tracking.md asks, and take the comment away when nothing is missing.
# Called by .github/workflows/issue-labels.yml, and by scripts/track-issue.sh,
# because GitHub starts no workflow for what a workflow changed.
# Usage: GH_REPO=owner/name scripts/check-issue-labels.sh <issue>
set -euo pipefail

: "${GH_REPO:?set GH_REPO to owner/name}"
issue=$1
marker='<!-- issue-labels -->'

data=$(gh api "repos/$GH_REPO/issues/$issue")
defined=$(jq -c '[.[].name]' "$(dirname "$0")/../.github/labels.json")
problems=$(jq -r --argjson defined "$defined" '
  [.labels[].name] as $names
  | def count(prefix): [$names[] | select(startswith(prefix))] | length;
    if .state != "open" or has("pull_request")
      # With both, tracking has not yet taken the other status away.
      or ($names | index("status:triage")) or count("status:") == 0
    then empty
    else
      (if count("type:") != 1 then "- exactly one `type:` label" else empty end),
      (if count("priority:") != 1 then "- exactly one `priority:` label" else empty end),
      (if count("area:") == 0 then "- at least one `area:` label" else empty end),
      # GitHub makes up a label that the file does not have, without saying so.
      ($names - $defined | .[] | "- a label of `.github/labels.json` in place of `\(.)`")
    end' <<<"$data")

# Anyone can write the marker, so only a comment of the workflow counts.
comments=$(gh api --paginate "repos/$GH_REPO/issues/$issue/comments?per_page=100" \
  --jq ".[] | select(.user.login == \"github-actions[bot]\" and (.body | startswith(\"$marker\"))) | .id")

if [[ -z $problems ]]; then
  # Two runs at once can each have written one.
  for comment in $comments; do
    gh api --silent -X DELETE "repos/$GH_REPO/issues/comments/$comment"
  done
  exit 0
fi

comment=${comments%%$'\n'*}
body="$marker
This issue is past triage, so it needs, as [tracking](https://github.com/$GH_REPO/blob/main/docs/tracking.md#issues) says:

$problems"
if [[ -z $comment ]]; then
  gh api --silent -X POST "repos/$GH_REPO/issues/$issue/comments" -f "body=$body"
else
  gh api --silent -X PATCH "repos/$GH_REPO/issues/comments/$comment" -f "body=$body"
fi
