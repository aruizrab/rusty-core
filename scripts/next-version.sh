#!/usr/bin/env bash
# Print the version of the next release, from the types of the commits since the last one.
# Prints nothing if nothing changed for users.
# A version in Cargo.toml that is higher counts, so a pull request can choose one, for
# example with 1.0.0-dev.
# Needs the full history and its tags.
# Usage: scripts/next-version.sh [--candidate]
set -euo pipefail
cd "$(dirname "$0")/.."

last=$(scripts/release-commits.sh --last)
kinds=$(scripts/release-commits.sh | cut -f 1 | sort -u)
[[ -n $kinds ]] || exit 0

IFS=. read -r major minor patch <<<"${last:-0.0.0}"
if grep -qx breaking <<<"$kinds" && ((major > 0)); then
  version=$((major + 1)).0.0
elif grep -qxE 'breaking|feat' <<<"$kinds"; then
  version=$major.$((minor + 1)).0 # Before 1.0, this is also for breaking changes.
else
  version=$major.$minor.$((patch + 1))
fi

chosen=$(sed -nE 's/^version = "([0-9.]+).*"$/\1/p' Cargo.toml)
version=$(printf '%s\n' "$version" "$chosen" | sort -V | tail -n 1)

if [[ ${1:-} == --candidate ]]; then
  number=$(git tag --list "v$version-rc.*" | sed 's/.*-rc\.//' | sort -n | tail -n 1)
  version=$version-rc.$((${number:-0} + 1))
fi
echo "$version"
