#!/usr/bin/env bash
# Print the notes of a release: its section of the changelog.
# GitHub shows each line break of a release, and resolves no relative links in it, so
# wrapped lines are joined and links lead to the files at the tag. Blocks of code stay as they are.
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

notes=$(
  awk -v heading="$heading" '
    $0 == heading { on = 1; next }
    /^## / || /^\[[^]]+\]: / { on = 0 }
    !on { next }
    /^ *```/ { code = !code; print line; line = $0; next }
    code { print line; line = $0; next }
    /^ *$/ || /^#/ || /^ *[-*] / { print line; line = $0; next }
    line == "" || line ~ /^ *```$/ { print line; line = $0; next }
    { sub(/^ +/, ""); line = line " " $0 }
    END { print line }
  ' "$changelog" |
    sed -E "/./,\$!d; s,\]\(([^):#]+(#[^)]*)?)\),](${files}/\1),g"
)
grep -q '^ *[-*] ' <<<"$notes" || {
  echo "error: the changelog lists nothing for $version" >&2
  exit 1
}
echo "$notes"
