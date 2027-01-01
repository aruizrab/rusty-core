#!/usr/bin/env bash
# Check what a release branch has up to a commit, besides what it has from main: only exact picks of
# commits that landed on main after it was cut. If the commit is an official release, that one comes on top, and
# scripts/check-prepared.sh looks at it. All came through pull requests that were merged into the branch.
# The protection of the branch is not enough, because GitHub lets whoever can push create it with any commits.
# Runs nothing of the branch. Needs the full history and the gh CLI.
# Usage: scripts/check-release-branch.sh <version> <commit> [release on top]
set -euo pipefail
cd "$(dirname "$0")/.."

branch=release/${1:?}
tip=$(git rev-parse --verify "${2:?}^{commit}")
main=refs/remotes/origin/main # In full, because a tag named origin/main would come first.
fail() { echo "error: $1" >&2; exit 1; }
merged() { # commit
  local bases
  bases=$(gh api "repos/aruizrab/rusty-core/commits/$1/pulls" \
    --jq ".[] | select(.merged_at != null and .merge_commit_sha == \"$1\") | .base.ref")
  grep -qxF "$branch" <<<"$bases" || fail "$1 did not come through a pull request into $branch"
}

git merge-base --is-ancestor "${3:-$tip}" "refs/remotes/origin/$branch" || fail "${3:-$tip} is not on $branch"
cut=$(git merge-base "$tip" "$main")
later=$(git log --first-parent --format='%H %s' "$cut..$main")
for pick in $(git rev-list --reverse "$cut..$tip"); do
  [[ $(git rev-list --parents --max-count 1 "$pick" | wc -w) == 2 ]] || fail "$pick needs exactly one parent"
  # GitHub adds the number of the pull request to the title, which is that of the original.
  title=$(git show --no-patch --format=%s "$pick" | sed -E 's/ \(#[0-9]+\)$//')
  original=$(TITLE=$title awk 'substr($0, index($0, " ") + 1) == ENVIRON["TITLE"] { print $1 }' <<<"$later")
  [[ $original =~ ^[0-9a-f]+$ ]] ||
    fail "$pick needs the title of exactly one commit that landed on main after $branch was cut: $title"
  tree=$(git merge-tree --write-tree --merge-base="$original^" "$pick^" "$original") ||
    fail "$pick is no exact pick of $original, which conflicts"
  [[ $tree == "$(git rev-parse "$pick^{tree}")" ]] || fail "$pick is not an exact pick of $original"
  merged "$pick"
done
[[ -z ${3:-} ]] || merged "$3"
