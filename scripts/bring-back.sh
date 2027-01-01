#!/usr/bin/env bash
# Bring the version, the changelog and the skill of a release that was made on a branch of its own back to main,
# which is checked out. Changes files, and commits nothing.
# Fails if main changed what the release used, because nobody could say then what belongs to which version.
# The result depends only on the checked-out commit and the tag. Nothing of the tag runs before it is checked.
# Needs the full history with its tags, and the gh CLI.
# Usage: scripts/bring-back.sh <version> [--without-ci], which does not ask whether CI passed on the release
set -euo pipefail
cd "$(dirname "$0")/.."

version=${1:?}
fail() { echo "error: $1" >&2; exit 1; }
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "'$version' is not the version of a release"
tag=refs/tags/v$version # In full, because a branch can have the same name.
release=$(git rev-parse --verify --quiet "$tag^{commit}") || fail "there is no tag v$version"
scripts/check-release.sh "v$version" "$release" "${@:2}"
! grep -qF "## [$version]" CHANGELOG.md || fail "the changelog already has $version"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
section() { # start of its heading. It ends at the next version or at the links at the end.
  awk -v heading="$1" '/^## / || /^\[[^]]+\]: / { on = index($0, heading) == 1 } on'
}
git show "$release^:CHANGELOG.md" | section '## [Unreleased]' >"$work/used"
section '## [Unreleased]' <CHANGELOG.md >"$work/now"
diff --label "before v$version" --label main -u "$work/used" "$work/now" >&2 ||
  fail "the text under Unreleased is not what v$version was made from. Move what is new into a file in changelog/"

# In files of their own, what landed meanwhile is easy to tell from what was released.
used=$(git ls-tree -r --name-only "$release^" changelog/)
released=()
while IFS= read -r file; do
  [[ -n $file && $file != changelog/README.md ]] || continue
  blob=$(git rev-parse "$release^:$file")
  if [[ -e $file ]]; then
    [[ $(git hash-object "$file") == "$blob" ]] ||
      fail "$file was changed after v$version was made from it. Take it back, and write what is new into another file"
    released+=("$file")
  else
    for other in changelog/*; do
      [[ $(git hash-object "$other") != "$blob" ]] || fail "$other is $file, which v$version was made from. Give it its name back"
    done
  fi
done <<<"$used"
((${#released[@]} == 0)) || rm "${released[@]}"

git show "$release:CHANGELOG.md" | section "## [$version] - " >"$work/section"
awk -v section="$work/section" '
  /^## / || /^\[[^]]+\]: / { on = 0 }
  !on { print }
  $0 == "## [Unreleased]" {
    print ""
    while ((getline line < section) > 0) print line
    on = 1
  }
' CHANGELOG.md >"$work/changelog"
cat "$work/changelog" >CHANGELOG.md
sed -i "/^\[Unreleased\]: /a [$version]: https://github.com/aruizrab/rusty-core/releases/tag/v$version" CHANGELOG.md

# A higher version in Cargo.toml was chosen for the next release, see scripts/next-version.sh.
chosen=$(sed -nE 's/^version = "([0-9.]+).*"$/\1/p' Cargo.toml)
pages=()
[[ $(printf '%s\n' "$version" "$chosen" | sort -V | tail -n 1) == "$version" ]] || pages=(--pages)
scripts/set-version.sh "$version" "${pages[@]}"

rm -rf skills/rusty-core
git checkout --quiet "$release" -- skills/rusty-core
