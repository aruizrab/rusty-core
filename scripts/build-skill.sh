#!/usr/bin/env bash
# Make the skill for AI agents in a new directory: skills/rusty-core.md as its SKILL.md, and in
# references/ what docs/README.md lists for users, at the same paths as in the repository.
# scripts/prepare-release.sh does this for each release. It runs nothing but this script, because
# jobs that can write to the repository use it.
# Usage: scripts/build-skill.sh <directory named rusty-core>
set -euo pipefail

[[ ! -e ${1:?} ]] || { echo "error: $1 exists already" >&2; exit 1; }
mkdir -p "$1/references"
skill=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."
references=$skill/references
export LC_ALL=C

version=$(sed -nE 's/^version = "(.*)"$/\1/p' Cargo.toml)
[[ -n $version ]] || { echo "error: Cargo.toml has no version" >&2; exit 1; }
sed "s/{version}/$version/g" skills/rusty-core.md >"$skill/SKILL.md"
cp LICENSE "$skill/LICENSE"

add() { # path of a file
  mkdir -p "$references/$(dirname "$1")"
  cp "$1" "$references/$1"
}

# A new page for users gets into the skill once docs/README.md lists it.
mapfile -t pages < <(awk '/^## / {on = /^## (Use|Understand) it$/} on' docs/README.md |
  grep -oE '\]\([^):#]+' | cut -c 3-)
((${#pages[@]})) || { echo "error: docs/README.md lists no pages for users" >&2; exit 1; }
files=(README.md CHANGELOG.md docs/README.md)
for page in "${pages[@]}"; do
  case $page in
    specs) files+=(docs/specs/documents.tsv) ;; # The lists of clauses are only for a check.
    *) if [[ -d docs/$page ]]; then files+=("docs/$page"/*.md); else files+=("docs/$page"); fi ;;
  esac
done
for file in "${files[@]}" scenarios/*.yaml crates/portable/control/proto/rusty_core/control/v1alpha1/control.proto; do
  add "$file"
done

# Links to what is not here lead to GitHub.
find "$references" -name '*.md' | sort | while read -r file; do
  directory=$(dirname "$file")
  { grep -oE '(\]\(|src=")[^)":# ]+[)"#]' "$file" || true; } | sed -E 's/^(\]\(|src=")//; s/.$//' | sort -u | while read -r link; do
    target=$(realpath -m "$directory/$link")
    [[ ! -e $target ]] || continue
    [[ $target == "$references"/* && -e ${target#"$references"/} ]] ||
      { echo "error: ${file#"$references"/} links to $link, which does not exist" >&2; exit 1; }
    from=$(sed 's/[].[*^$\/]/\\&/g' <<<"$link")
    kind=blob
    [[ ! -d ${target#"$references"/} ]] || kind=tree
    to=https://github.com/aruizrab/rusty-core/$kind/v$version/${target#"$references"/}
    sed -i -E "s|(\]\(\|src=\")$from([)\"#])|\1$to\2|g" "$file"
  done
done
