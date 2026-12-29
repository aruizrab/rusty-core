#!/usr/bin/env bash
# Print CHANGELOG.md with the entries of the files in changelog/ below its text under Unreleased, sorted by
# name, or fail if one of them would break it. changelog/README.md says how to write them.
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
if ((${#files[@]} == 0)); then
  cat CHANGELOG.md
  exit
fi

mapfile -t files < <(printf '%s\n' "${files[@]}" | LC_ALL=C sort -V)
entries=$(awk 1 "${files[@]}") # Also ends a last line that has no end.
# The text under Unreleased ends at the next version or at the links at the end.
ENTRIES=$entries awk '
  function finish() {
    if (!text) print ""
    print ENVIRON["ENTRIES"]
    for (blank = blank ? blank : 1; blank; blank--) print ""
    on = 0
    done = 1
  }
  on && (/^## / || /^\[[^]]+\]: /) { finish() }
  on && /^$/ { blank++; next }
  on { for (; blank; blank--) print ""; text = 1 }
  { print }
  $0 == "## [Unreleased]" { on = 1 }
  END { if (on) finish(); if (!done) { print "error: the changelog has no heading for the entries" >"/dev/stderr"; exit 1 } }
' CHANGELOG.md
