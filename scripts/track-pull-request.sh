#!/usr/bin/env bash
# Mirror a pull request onto the issues it closes: move their status, and copy
# their type, area and priority labels and milestone to the pull request.
# Called by .github/workflows/tracking.yml with PR_* set from the event.
set -euo pipefail

: "${GH_REPO:?}" "${PR_NUMBER:?}" "${PR_STATE:?}" "${PR_DRAFT:?}" "${PR_MERGED:?}"
here=$(dirname "$0")

if [[ $PR_STATE == closed || $PR_DRAFT == true ]]; then
  status=status:in-progress
else
  status=status:in-review
fi

while IFS= read -r issue; do
  [[ -z $issue ]] && continue
  data=$(gh api "repos/$GH_REPO/issues/$issue")

  while IFS= read -r label; do
    [[ -z $label ]] && continue
    gh api --silent -X POST "repos/$GH_REPO/issues/$PR_NUMBER/labels" -f "labels[]=$label"
  done < <(jq -r '.labels[].name | select(test("^(type|area|priority):"))' <<<"$data")

  milestone=$(jq -r '.milestone.number // empty' <<<"$data")
  if [[ -n $milestone ]]; then
    gh api --silent -X PATCH "repos/$GH_REPO/issues/$PR_NUMBER" -F "milestone=$milestone"
  fi

  # A merge closes the issue, which clears its status.
  if [[ $PR_MERGED != true && $(jq -r .state <<<"$data") == open ]]; then
    "$here/track-issue.sh" set "$issue" "$status"
  fi
done < <("$here/linked-issues.sh" <<<"${PR_BODY:-}")
