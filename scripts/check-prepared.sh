#!/usr/bin/env bash
# Check that a commit is exactly what scripts/prepare-release.sh makes of its parent, so
# that nothing else gets into a release unseen. The scripts of the parent do the work.
# Needs the full history and its tags.
# Usage: scripts/check-prepared.sh <commit>
set -euo pipefail
cd "$(dirname "$0")/.."

commit=$(git rev-parse --verify "${1:?}^{commit}")
fail() { echo "error: ${commit:0:12} $1" >&2; exit 1; }
[[ $(git rev-list --parents --max-count 1 "$commit" | wc -w) == 2 ]] || fail "needs exactly one parent"

version=$(git show "$commit:Cargo.toml" | sed -nE 's/^version = "(.*)"$/\1/p')
heading=$(git show "$commit:CHANGELOG.md" | grep -F "## [$version] - ") || fail "has no changelog for $version"

tree=$(mktemp -d)
trap 'git worktree remove --force "$tree"' EXIT
git worktree add --quiet --detach "$tree" "$commit^"
candidate=()
[[ $version != *-rc.* ]] || candidate=(--candidate)
expected=$("$tree/scripts/next-version.sh" "${candidate[@]}")
# Later candidates may exist already, so only the version before the number has to agree.
[[ ${version%-rc.*} == "${expected%-rc.*}" ]] || fail "has version $version instead of ${expected:-none}"
"$tree/scripts/prepare-release.sh" "$version" "${heading##* - }"
git -C "$tree" add --all
git -C "$tree" diff --cached --exit-code "$commit" >&2 || fail "is not what scripts/prepare-release.sh makes of its parent"
