#!/usr/bin/env bash
# Copy the milestones in docs/goals.md to GitHub: each heading below "## Milestones"
# is a title, and the text below it the description. A missing milestone is created.
# Open milestones that are missing from the file are left alone, with a warning.
# Usage: GH_REPO=owner/name scripts/sync-milestones.sh
#        scripts/sync-milestones.sh --print [file]   One JSON object for each, and no change
set -euo pipefail

milestones() { # file
  jq -Rsc '
    ("\n" + .) | split("\n## Milestones\n")[1] // error("no milestones")
    | split("\n## ")[0] | split("\n### ")[1:]
    | if length == 0 then error("no milestones") else .[] end
    | {title: split("\n")[0], description: (split("\n")[1:] | join("\n") | gsub("^\\s+|\\s+$"; ""))}
    | if .description | test("\\]\\((?!https://)") then
        error("\(.title): a relative link does not work on GitHub") else . end
    | .description += "\n\n_A copy of [docs/goals.md](https://github.com/aruizrab/rusty-core/blob/main/docs/goals.md). Change it there._"
  ' "$1"
}

if [[ ${1:-} == --print ]]; then
  milestones "${2:-$(dirname "$0")/../docs/goals.md}"
  exit
fi
: "${GH_REPO:?set GH_REPO to owner/name}"
wanted=$(milestones "$(dirname "$0")/../docs/goals.md")
existing=$(gh api "repos/$GH_REPO/milestones?state=all&per_page=100")

while IFS= read -r milestone; do
  title=$(jq -r .title <<<"$milestone")
  number=$(jq -r --arg title "$title" '.[] | select(.title == $title) | .number' <<<"$existing")
  if [[ -n $number ]]; then
    gh api --silent -X PATCH "repos/$GH_REPO/milestones/$number" --input - <<<"$milestone"
  else
    gh api --silent -X POST "repos/$GH_REPO/milestones" --input - <<<"$milestone"
  fi
  echo "synced $title"
done <<<"$wanted"

jq -r --argjson wanted "$(jq -sc 'map(.title)' <<<"$wanted")" '
  .[] | select(.state == "open" and (.title | IN($wanted[]) | not))
  | "::warning::\(.title) is not in docs/goals.md. Was it renamed there?"' <<<"$existing"
