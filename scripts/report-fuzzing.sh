#!/usr/bin/env bash
# Open an issue with an encrypted report of scripts/fuzz-night.sh, or add it to the one
# that is still open. An edit notifies nobody, so the same finding is announced only once.
# Usage: scripts/report-fuzzing.sh <report> <address of the run>
set -euo pipefail
: "${GH_REPO:?set GH_REPO to owner/name}"
# Whatever ran in the job that fuzzes could have written this, and it is posted for others to read.
if grep -qvxE -e '-----(BEGIN|END) AGE ENCRYPTED FILE-----|[A-Za-z0-9+/=]+' "$1"; then
  echo "The report is not encrypted, so it is not posted." >&2
  exit 1
fi
title='Nightly fuzzing found a problem'
section="### $2

\`\`\`text
$(cat "$1")
\`\`\`"

# Anyone can open an issue with this title, so only one from the workflow counts.
open=$(gh api "repos/$GH_REPO/issues?state=open&creator=github-actions%5Bbot%5D&per_page=100" \
  --jq "[.[] | select(.title == \"$title\")][0] // empty | {number, body}")
if [[ -z $open ]]; then
  body="Input from the network can crash the core or break a rule that a fuzz target checks. What was found is encrypted below, because this may be a vulnerability. [How to read and fix it](https://github.com/$GH_REPO/blob/main/docs/fuzzing.md#when-something-was-found). Please do not post an input that shows the problem here.

$section"
  jq -n --arg title "$title" --arg body "$body" \
    '{$title, $body, labels: ["type:bug", "status:triage", "priority:high", "area:security", "area:ci"]}' |
    gh api --silent -X POST "repos/$GH_REPO/issues" --input -
  exit
fi
number=$(jq .number <<<"$open")
body="$(jq -r .body <<<"$open")

$section"
if ((${#body} > 65000)); then
  echo "Issue #$number has no room for another report. Once it is fixed, the next night finds what is left."
  exit
fi
jq -n --arg body "$body" '{$body}' | gh api --silent -X PATCH "repos/$GH_REPO/issues/$number" --input -
