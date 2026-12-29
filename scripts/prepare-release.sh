#!/usr/bin/env bash
# Set a version in Cargo.toml, both lock files and the pages that say how to get it, and write
# its section of the changelog: the text under Unreleased, the files in changelog/, which it removes,
# then the commits since the last release.
# Then make the skill for AI agents in skills/rusty-core again, from the documentation of this commit.
# The result depends only on the commit, its tags and the arguments.
# Usage: scripts/prepare-release.sh <version> <YYYY-MM-DD>
set -euo pipefail
cd "$(dirname "$0")/.."

version=${1:?}
date=${2:?}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$ && $date =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] ||
  { echo "error: '$version' is not a version, or '$date' not a date" >&2; exit 1; }
if grep -qF "## [$version]" CHANGELOG.md; then
  echo "error: the changelog already has $version" >&2
  exit 1
fi
[[ $(grep -cxF '## [Unreleased]' CHANGELOG.md) == 1 ]] ||
  { echo "error: the changelog needs one heading '## [Unreleased]'" >&2; exit 1; }

commits=$(scripts/release-commits.sh)
section=$(mktemp)
trap 'rm -f "$section"' EXIT
list=$(scripts/changelog-entries.sh)
if [[ -n $list ]]; then
  mapfile -t entries <<<"$list"
  awk 1 "${entries[@]}" >"$section" # Also ends a last line that has no end.
  echo >>"$section"
  rm "${entries[@]}"
fi
while IFS=: read -r kind heading; do
  titles=$(sed -n "s/^$kind\t//p" <<<"$commits")
  [[ -n $titles ]] || continue
  printf '### %s\n\n' "$heading"
  sed -E 's,\(#([0-9]+)\)$,([#\1](https://github.com/aruizrab/rusty-core/pull/\1)),; s/^/- /' <<<"$titles"
  echo
done >>"$section" <<'KINDS'
breaking:Breaking changes
feat:Features
fix:Fixes
perf:Performance
revert:Reverted
build:Dependencies and build
KINDS

# The text under Unreleased ends at the next version or at the links at the end.
awk -v heading="## [$version] - $date" -v section="$section" '
  function finish() {
    while ((getline line < section) > 0) print line
    on = 0
  }
  on && (/^## / || /^\[[^]]+\]: /) { finish() }
  { print }
  $0 == "## [Unreleased]" { printf "\n%s\n", heading; on = 1 }
  { empty = $0 == "" }
  END { if (on) { if (!empty) print ""; finish() } }
' CHANGELOG.md >CHANGELOG.md.new
mv CHANGELOG.md.new CHANGELOG.md
sed -i "/^\[Unreleased\]: /a [$version]: https://github.com/aruizrab/rusty-core/releases/tag/v$version" CHANGELOG.md

sed -i -E "s/^version = \".*\"$/version = \"$version\"/" Cargo.toml
# Only our crates have this name. The one of the fuzz targets has a version of its own.
sed -i -E "/^name = \"rusty-core(-.*)?\"$/ { /-fuzz\"$/! { n; s/^version = \".*\"$/version = \"$version\"/ } }" \
  Cargo.lock fuzz/Cargo.lock

# What people download, and the documentation that fits it. Links to other files of a version stay.
old='v[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?'
sed -i -E "s,^tag=$old,tag=v$version,
  s,(ghcr\.io/aruizrab/rusty-core:)$old,\1v$version,g
  s,(rusty-core/blob/)$old/docs/,\1v$version/docs/,g" \
  README.md docs/README.md docs/quick-start.md docs/container.md site/index.html

rm -rf skills/rusty-core
scripts/build-skill.sh --release skills/rusty-core
