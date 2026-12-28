#!/usr/bin/env bash
# Keep an issue's status label truthful. Called by .github/workflows/tracking.yml.
#   track-issue.sh normalize <issue> [label-just-added]
#   track-issue.sh set <issue> <status-label>
#   track-issue.sh clear <issue>
# After normalize and set it has the labels checked: GitHub starts no workflow
# for what a workflow changed.
set -euo pipefail

: "${GH_REPO:?set GH_REPO to owner/name}"
here=$(dirname "$0")
action=$1
issue=$2
label=${3:-}

statuses() {
  gh api "repos/$GH_REPO/issues/$issue/labels?per_page=100" \
    --jq '.[].name | select(startswith("status:"))'
}

# Remove every status label except the one given.
keep_only() {
  local current
  current=$(statuses)
  while IFS= read -r name; do
    [[ -z $name || $name == "$1" ]] && continue
    gh api --silent -X DELETE "repos/$GH_REPO/issues/$issue/labels/$(jq -rn --arg v "$name" '$v | @uri')"
  done <<<"$current"
}

set_status() {
  gh api --silent -X POST "repos/$GH_REPO/issues/$issue/labels" -f "labels[]=$1"
  keep_only "$1"
}

case $action in
  normalize)
    if [[ $label == status:* ]]; then
      keep_only "$label"
    elif [[ -z $label && -z $(statuses) ]]; then
      set_status status:triage
    fi
    ;;
  set) set_status "$label" ;;
  clear) keep_only "" ;;
  *) echo "unknown action: $action" >&2; exit 2 ;;
esac

# A failed check must not keep the other issues of a pull request from moving.
[[ $action == clear ]] || "$here/check-issue-labels.sh" "$issue" ||
  echo "::warning::could not check the labels of issue $issue"
