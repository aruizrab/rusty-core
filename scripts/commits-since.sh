#!/usr/bin/env bash
# Print the commits of HEAD that the release under a tag does not have, newest first, one per line:
# the time in seconds, a tab, and the title. Without a tag, print all.
# A release can come from a branch that was cut from main, with commits picked from there. Each pick has the title of
# the original and the number of its own pull request, such as "fix: mend a (#12) (#15)". So what was
# picked is left out on main, and on the branch the last number is taken off.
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
git log --first-parent --format='%ct%x09%s' "$range" | sed -E 's/( \(#[0-9]+\)) \(#[0-9]+\)$/\1/' |
  RELEASED=$released awk '
    BEGIN { count = split(ENVIRON["RELEASED"], titles, "\n"); for (i = 1; i <= count; i++) released[titles[i]] }
    { title = substr($0, index($0, "\t") + 1) }
    !(title in released)'
