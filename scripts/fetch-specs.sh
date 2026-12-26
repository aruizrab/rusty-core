#!/usr/bin/env bash
# Download the 3GPP documents that docs/specs/documents.tsv lists, as ETSI
# publishes them, and turn them into text. They are copyrighted, so they go to a
# directory that Git ignores. Usage: scripts/fetch-specs.sh [--update]
#
# Without --update, a file that differs from its checksum is an error. With it, the
# checksums and the clause numbers in docs/specs are written anew: use it after
# changing a version or adding a document (with "-" as checksum).
# Needs curl and pdftotext (Debian and Ubuntu: poppler-utils).
set -euo pipefail
cd "$(dirname "$0")/.."

update=false
[[ ${1:-} != --update ]] || update=true
list=docs/specs/documents.tsv
out=target/specs
mkdir -p "$out" docs/specs/clauses

# 24.501 17.9.1 -> .../etsi_ts/124500_124599/124501/17.09.01_60/ts_124501v170901p.pdf
url() {
  local base=${1%-*} kind='ts' number major minor patch
  # Numbers from 800 on are Technical Reports.
  [[ ${1#*.} != [89]* ]] || kind='tr'
  number=1${base/./}
  # The part of a document in several parts has two digits: 38.101-1 is 13810101.
  [[ $1 != *-* ]] || number+=$(printf '%02d' "${1#*-}")
  IFS=. read -r major minor patch <<<"$2"
  printf 'https://www.etsi.org/deliver/etsi_%s/%s00_%s99/%s/%02d.%02d.%02d_60/%s_%sv%02d%02d%02dp.pdf\n' \
    "$kind" "${number:0:4}" "${number:0:4}" "$number" "$major" "$minor" "$patch" "$kind" "$number" "$major" "$minor" "$patch"
}

grep '^#' "$list" >"$out/documents.new"
while IFS=$'\t' read -r document version sum; do
  file=$out/$document-$version
  if [[ ! -e $file.pdf ]]; then
    echo "$document $version"
    curl -fsSL --retry 3 -o "$file.part" "$(url "$document" "$version")"
    mv "$file.part" "$file.pdf"
  fi
  actual=$(sha256sum "$file.pdf" | cut -d' ' -f1)
  if [[ $actual != "$sum" ]] && ! $update; then
    echo "error: $file.pdf has checksum $actual, not $sum" >&2
    exit 1
  fi
  pdftotext -layout "$file.pdf" "$file.txt"
  if $update; then
    scripts/clause-numbers.sh "$file.txt" >"docs/specs/clauses/$document.txt"
  fi
  printf '%s\t%s\t%s\n' "$document" "$version" "$actual" >>"$out/documents.new"
done < <(grep -v '^#' "$list")
if $update; then mv "$out/documents.new" "$list"; else rm "$out/documents.new"; fi
