#!/usr/bin/env bash
# Create or update the labels in .github/labels.json. A label's optional "from"
# names an old label to rename, which keeps it on existing issues.
# Labels missing from the file are left alone.
# Usage: GH_REPO=owner/name scripts/sync-labels.sh
set -euo pipefail

: "${GH_REPO:?set GH_REPO to owner/name}"
cd "$(dirname "$0")/.."

existing=$(gh api "repos/$GH_REPO/labels?per_page=100" --jq '.[].name')
has() { grep -Fxq -- "$1" <<<"$existing"; }
encode() { jq -rn --arg v "$1" '$v | @uri'; }

while IFS= read -r label; do
  name=$(jq -r .name <<<"$label")
  from=$(jq -r '.from // empty' <<<"$label")
  fields=(-f "color=$(jq -r .color <<<"$label")" -f "description=$(jq -r .description <<<"$label")")
  if has "$name"; then
    gh api --silent -X PATCH "repos/$GH_REPO/labels/$(encode "$name")" "${fields[@]}"
  elif [[ -n $from ]] && has "$from"; then
    gh api --silent -X PATCH "repos/$GH_REPO/labels/$(encode "$from")" -f "new_name=$name" "${fields[@]}"
  else
    gh api --silent -X POST "repos/$GH_REPO/labels" -f "name=$name" "${fields[@]}"
  fi
  echo "synced $name"
done < <(jq -c '.[]' .github/labels.json)
