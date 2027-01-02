#!/usr/bin/env bash
# Check that a commit can be released under a tag: it is on the branch of the release, or is a
# candidate made from there or from main, it is newer than all releases, scripts/prepare-release.sh made it, and CI
# passed. Whoever can push may have made the commit, so nothing of it runs before it is known to come from main.
# Needs the full history and the gh CLI.
# Usage: scripts/check-release.sh <tag> [commit] [--without-ci], which leaves out CI. Nothing may be signed after that
set -euo pipefail
cd "$(dirname "$0")/.."

tag=${1:?}
commit=$(git rev-parse --verify "${2:-HEAD}^{commit}")
fail() { echo "error: $1" >&2; exit 1; }

[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$ ]] || fail "'$tag' is not a tag of a release"
version=$(git show "$commit:Cargo.toml" | sed -nE 's/^version = "(.*)"$/\1/p')
[[ $tag == "v$version" ]] || fail "Cargo.toml has version $version, so the tag is v$version and not $tag"

# CI does not run on a candidate, which has the code of its parent.
tested=$commit
[[ $version != *-* ]] || tested=$(git rev-parse --verify "$commit^")
# In full, because a tag named origin/main would come first. A commit that came with a merge was never the state of main.
# An official release comes only from its branch.
if [[ $version != *-* ]] || ! grep -qxF "$tested" <<<"$(git rev-list --first-parent refs/remotes/origin/main)"; then
  branch=${version%-*}
  if ! git rev-parse --verify --quiet "refs/remotes/origin/release/$branch" >/dev/null; then
    [[ $version == *-* ]] || fail "there is no release/$branch, and a release comes only from there"
    fail "$tested is not on main"
  fi
  if [[ $version == *-* ]]; then
    scripts/check-release-branch.sh "$branch" "$tested"
  else
    scripts/check-release-branch.sh "$branch" "$commit^" "$commit"
  fi
fi
[[ $version != *-* ]] || ! git rev-parse --verify --quiet "refs/tags/v${version%-*}" >/dev/null ||
  fail "v${version%-*} is released, so it needs no more candidates"

# Otherwise an old commit of main could become the newest release, without the fixes since then. Those that
# were picked into another release are in it only if that one came back to main, with its changelog, before this
# one was cut from there. A pick of the way back does not count, because it brings only the changelog.
before=$(git show "$(git merge-base "$commit^" refs/remotes/origin/main):CHANGELOG.md")
others=$(git tag --list 'v*' | { grep -xE 'v[0-9]+\.[0-9]+\.[0-9]+' || true; } | { grep -vxF "$tag" || true; })
for other in $others; do
  [[ $(printf '%s\n' "$other" "v${version%-*}" | sort -V | tail -n 1) != "$other" ]] || fail "$other is not older than $tag"
  grep -qF "## [${other#v}] - " <<<"$before" || fail "$commit was made before $other came to main"
done

scripts/check-prepared.sh "$commit"
changelog=$(mktemp)
trap 'rm -f "$changelog"' EXIT
git show "$commit:CHANGELOG.md" >"$changelog"
scripts/release-notes.sh "$version" "$changelog" >/dev/null

[[ ${3:-} != --without-ci ]] || exit 0
results=$(gh api "repos/aruizrab/rusty-core/commits/$tested/check-runs?check_name=ci" \
  --jq '[.check_runs[] | select(.app.slug == "github-actions") | .conclusion // .status] | unique | join(" ")')
[[ $results == success ]] || fail "the check 'ci' of $tested has to pass first. It says: ${results:-nothing}"
