#!/usr/bin/env bash
# Print the results of measure-scale.sh that earlier runs on main kept, one per line, oldest commit first.
# Runs on main overlap, so the newest file can lack the line of a run that ended just before it. So this
# puts together the newest twenty, and the next run keeps the result.
#
#   REPOSITORY=owner/name scale-history.sh
set -euo pipefail

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Others can use this name too, but only on their own branches.
ids=$(gh api "repos/$REPOSITORY/actions/artifacts?name=scale-history&per_page=100" --jq '
  [.artifacts[] | select(.expired | not) | select(.workflow_run |
    .head_branch == "main" and .head_repository_id == .repository_id)]
  | sort_by(.created_at) | reverse | .[:20][].id')
for id in $ids; do
  # Without one of them nothing is lost, because the others have nearly the same lines.
  if gh api "repos/$REPOSITORY/actions/artifacts/$id/zip" >"$work/zip" && unzip -p "$work/zip" scale.jsonl >"$work/file"; then
    cat "$work/file" >>"$work/lines"
  else
    echo "warning: cannot read the history in artifact $id" >&2
  fi
done
[[ -z $ids || -s $work/lines ]] || { echo "error: no history could be read" >&2; exit 1; }
touch "$work/lines"
jq --slurp --compact-output 'unique | sort_by(.date)[]' "$work/lines"
