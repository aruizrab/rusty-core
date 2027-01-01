#!/usr/bin/env bash
# Print the commits of HEAD that the release under a tag does not have, newest first, one per line:
# the time in seconds, a tab, and the title. Without a tag, print all.
# A release can come from a branch that was cut from main, with commits picked from there. Each pick has the title of
# the original and the number of its own pull request, such as "fix: mend a (#12) (#15)". So what was
# picked is left out on main, and the last number is taken off what never landed there.
# Needs the full history and its tags.
# Usage: scripts/commits-since.sh [tag]
set -euo pipefail
cd "$(dirname "$0")/.."

range=HEAD
released=''
if [[ -n ${1:-} ]]; then
  cut=$(git merge-base "refs/tags/$1" HEAD)
  range=$cut..HEAD
  released=$(git log --first-parent --format=%s "$cut..refs/tags/$1" | sed -E 's/ \(#[0-9]+\)$//')
fi
picks=$(git rev-list HEAD --not refs/remotes/origin/main) # In full, because a tag named origin/main would come first.
git log --first-parent --format='%H %ct %s' "$range" | PICKS=$picks RELEASED=$released awk '
  BEGIN {
    for (i = split(ENVIRON["PICKS"], lines, "\n"); i > 0; i--) picked[lines[i]]
    for (i = split(ENVIRON["RELEASED"], lines, "\n"); i > 0; i--) released[lines[i]]
  }
  {
    title = substr($0, length($1 $2) + 3)
    if ($1 in picked && title ~ / \(#[0-9]+\) \(#[0-9]+\)$/) sub(/ \(#[0-9]+\)$/, "", title)
  }
  !(title in released) { print $2 "\t" title }'
