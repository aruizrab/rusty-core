#!/usr/bin/env bash
# Print the notes of a release: its section of the changelog.
# GitHub shows each line break of a release, and resolves no relative links in it, so
# wrapped lines are joined and links lead to the files at the tag. Blocks of code between fences stay as they are.
# Usage: scripts/release-notes.sh <version> [changelog]
set -euo pipefail

version=${1:?}
changelog=${2:-$(dirname "$0")/../CHANGELOG.md}
files=https://github.com/aruizrab/rusty-core/blob/v$version

heading=$(grep -F "## [$version]" "$changelog" || true)
[[ $heading =~ ^'## ['[^]]+'] - '[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] || {
  echo "error: the changelog needs one heading '## [$version] - YYYY-MM-DD'" >&2
  exit 1
}

# Lines of code get a mark, \001, so that sed leaves their links alone.
notes=$(
  awk -v heading="$heading" '
    $0 == heading { on = 1; next }
    /^## / || /^\[[^]]+\]: / { on = 0 }
    !on { next }
    fence != "" {
      print "\001" $0
      end = $0
      sub(/[ \t\r]+$/, "", end)
      if (end !~ /^ *(`+|~+)$/) next
      match(end, /[`~]/)
      if (RSTART <= limit && index(end, fence) == RSTART) { fence = ""; closed = 1 }
      next
    }
    /^ *([-*] +|[0-9]+[.)] +)?(```+[^`]*|~~~+.*)$/ {
      if (!closed) print line
      closed = 0
      match($0, /```+|~~~+/)
      fence = substr($0, RSTART, RLENGTH)
      limit = RSTART + 3 # Indented more, it is part of the code.
      print "\001" $0
      next
    }
    closed { line = $0; closed = 0; next }
    /^ *$/ || /^#/ || /^ *[-*] / { print line; line = $0; next }
    line == "" { print line; line = $0; next }
    { sub(/^ +/, ""); line = line " " $0 }
    END {
      if (fence != "") {
        print "error: a block of code in the changelog does not end" > "/dev/stderr"
        exit 1
      }
      if (!closed) print line
    }
  ' "$changelog" |
    sed -E "/./,\$!d; /^\x01/ { s///; b; }; s,\]\(([^):#]+(#[^)]*)?)\),](${files}/\1),g"
)
grep -q '^ *[-*] ' <<<"$notes" || {
  echo "error: the changelog lists nothing for $version" >&2
  exit 1
}
echo "$notes"
