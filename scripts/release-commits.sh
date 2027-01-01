#!/usr/bin/env bash
# Print the commits since the last release that change something for users, one per line:
# breaking, feat, fix, perf, revert or build, a tab, and the title without its type.
# Other types change nothing in the program. GitHub gives a merge from the private fork of an advisory
# a title of its own, which counts as a fix. Release candidates do not count as releases.
# The last release is under HEAD, or came from a branch and is in the changelog of HEAD.
# Needs the full history and its tags.
# Usage: scripts/release-commits.sh [--last], which prints the last version instead
set -euo pipefail
cd "$(dirname "$0")/.."

listed=$(git show HEAD:CHANGELOG.md | sed -nE 's/^## \[([0-9]+\.[0-9]+\.[0-9]+)\] - .*/v\1/p')
last=$({ git tag --merged HEAD --list 'v*'; grep -xF "$listed" <<<"$(git tag --list 'v*')" || true; } |
  { grep -xE 'v[0-9]+\.[0-9]+\.[0-9]+' || true; } | sort -V | tail -n 1)
if [[ ${1:-} == --last ]]; then
  echo "${last#v}"
  exit
fi

commits=$(scripts/commits-since.sh "$last")
title='^([a-z]+)(\(([a-z0-9-]+)\))?(!?): (.+)$'
advisories=https://github.com/aruizrab/rusty-core/security/advisories
while IFS=$'\t' read -r _ line; do
  [[ $line != 'Merge commit from fork' ]] || line="fix: close a vulnerability, see the [advisories]($advisories)"
  [[ $line =~ $title ]] || continue
  type=${BASH_REMATCH[1]} scope=${BASH_REMATCH[3]} breaking=${BASH_REMATCH[4]} summary=${BASH_REMATCH[5]}
  [[ -z $breaking ]] || type=breaking
  case $type in
    breaking | feat | fix | perf | revert | build) printf '%s\t%s\n' "$type" "${scope:+**$scope:** }$summary" ;;
  esac
done <<<"$commits"
