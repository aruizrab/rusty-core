#!/usr/bin/env bash
# Check that no preset of a release has changed since, as docs/adr/0021-phone-profiles.md promises. Release
# candidates count too. A test compares the checksums in the file with the presets.
# Usage: scripts/check-presets.sh [<remote>]
set -euo pipefail
cd "$(dirname "$0")/.."

checksums=crates/portable/scenario/presets/checksums.txt
# CI has only the last commit. A clone with the whole history has to keep it.
depth=()
[[ $(git rev-parse --is-shallow-repository) == false ]] || depth=(--depth 1)
git fetch --quiet "${depth[@]}" "${1:-origin}" 'refs/tags/v*:refs/tags/v*'
failed=
while read -r tag; do
  # Older releases have no presets.
  released=$(git show "$tag:$checksums" 2>/dev/null) || continue
  while read -r line; do
    grep -qxF "$line" "$checksums" || {
      echo "${line##* } is not as in $tag. Leave it as it was, and make a new version with the new values" >&2
      failed=1
    }
  done <<<"$released"
done < <(git tag --list 'v*')
[[ -z $failed ]]
