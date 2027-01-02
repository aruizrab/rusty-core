#!/usr/bin/env bash
# Check that a commit changes exactly what one commit on main does that landed after a release branch was cut, and
# that it has the same title. Runs nothing of either.
# Called by scripts/check-release-branch.sh for what is on the branch, and by scripts/check-pull-request.sh before that.
# Needs the full history.
# Usage: scripts/check-pick.sh <branch> <commit before> <commit> <title, without the number that GitHub adds at the merge>
set -euo pipefail
cd "$(dirname "$0")/.."

branch=${1:?} before=${2:?} pick=${3:?} title=${4:?}
main=refs/remotes/origin/main # In full, because a tag named origin/main would come first.
fail() { echo "error: $1" >&2; exit 1; }

cut=$(git merge-base "$before" "$main")
later=$(git log --first-parent --format='%H %s' "$cut..$main")
original=$(TITLE=$title awk 'substr($0, index($0, " ") + 1) == ENVIRON["TITLE"] { print $1 }' <<<"$later")
# All fixes of advisories have this title, so the next release could not tell them apart.
[[ $title != 'Merge commit from fork' ]] || fail "$pick is the fix of an advisory, which needs a new branch"
[[ $original =~ ^[0-9a-f]+$ ]] ||
  fail "$pick needs the title of exactly one commit that landed on main after $branch was cut: $title"
tree=$(git merge-tree --write-tree --merge-base="$original^" "$before" "$original") ||
  fail "$pick is no exact pick of $original, which conflicts"
[[ $tree == "$(git rev-parse "$pick^{tree}")" ]] || fail "$pick is not an exact pick of $original"
