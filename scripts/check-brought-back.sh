#!/usr/bin/env bash
# Check that a commit is exactly what scripts/bring-back.sh makes of its parent, so that nothing else gets
# to main with a release unseen. The scripts of the parent do the work.
# Does not ask whether CI passed on the release, because pull requests have no permission to.
# Needs the full history with its tags, and the gh CLI.
# Usage: scripts/check-brought-back.sh <commit>
set -euo pipefail
cd "$(dirname "$0")/.."

commit=$(git rev-parse --verify "${1:?}^{commit}")
fail() { echo "error: ${commit:0:12} $1" >&2; exit 1; }
[[ $(git rev-list --parents --max-count 1 "$commit" | wc -w) == 2 ]] || fail "needs exactly one parent"

versions() { git show "$1:CHANGELOG.md" | sed -nE 's/^## \[([0-9]+\.[0-9]+\.[0-9]+)\] - .*/\1/p' | sort; }
version=$(comm -13 <(versions "$commit^") <(versions "$commit"))
[[ $version =~ ^[0-9.]+$ ]] || fail "has to add one version to the changelog, not: ${version:-none}"

tree=$(mktemp -d)
trap 'git worktree remove --force "$tree"' EXIT
git worktree add --quiet --detach "$tree" "$commit^"
"$tree/scripts/bring-back.sh" "$version" --without-ci
git -C "$tree" add --all
git -C "$tree" diff --cached --exit-code "$commit" >&2 || fail "is not what scripts/bring-back.sh makes of its parent"
