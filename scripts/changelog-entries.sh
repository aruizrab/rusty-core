#!/usr/bin/env bash
# Print the files with entries for the next release, sorted by name, or fail if one of them would
# break the changelog. changelog/README.md says how to write them.
# Usage: scripts/changelog-entries.sh
set -euo pipefail
cd "$(dirname "$0")/.."

shopt -s nullglob dotglob
files=()
for file in changelog/*; do
  [[ $file != changelog/README.md ]] || continue
  [[ ! -L $file && $file =~ ^changelog/[A-Za-z0-9][A-Za-z0-9._-]*\.md$ ]] ||
    { echo "error: $file is not a file with a name like 825.md" >&2; exit 1; }
  # Another heading or a link at the start of a line would end the section of the release.
  wrong=$(awk '(NR == 1 || !/^$/) && !/^- [^ ]/ && (NR == 1 || !/^  +[^ ]/) { print NR; exit }
    END { if (!NR) print 1 }' "$file")
  [[ -z $wrong ]] || { echo "error: $file:$wrong has to start with '- ', or with two spaces if the entry goes on" >&2; exit 1; }
  files+=("$file")
done
((${#files[@]} == 0)) || printf '%s\n' "${files[@]}" | LC_ALL=C sort -V
