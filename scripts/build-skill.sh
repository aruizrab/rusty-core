#!/usr/bin/env bash
# Make the skill for AI agents in a new directory: skills/rusty-core.md as its SKILL.md, and in
# references/ what docs/README.md lists for users, at the same paths as in the repository.
# With --release, it is for the release that this commit makes or is, and otherwise for a program
# built from this commit. It runs nothing that a build made, because jobs that can write to the
# repository use it.
# Usage: scripts/build-skill.sh [--release] <directory named rusty-core>
set -euo pipefail

released=false
if [[ ${1:-} == --release ]]; then released=true; shift; fi
[[ $# == 1 && $1 != -* ]] || { echo "usage: scripts/build-skill.sh [--release] <directory>" >&2; exit 2; }
[[ ! -e $1 ]] || { echo "error: $1 exists already" >&2; exit 1; }
mkdir -p "$1/references"
skill=$(cd "$1" && pwd -P)
trap 'status=$?; ((status == 0)) || rm -rf "$skill"' EXIT # An agent would find half a skill.
cd "$(dirname "$0")/.."
references=$skill/references
export LC_ALL=C

release=$(sed -nE 's/^version = "(.*)"$/\1/p' Cargo.toml)
[[ -n $release ]] || { echo "error: Cargo.toml has no version" >&2; exit 1; }
if $released; then
  version=$release kind=release ref=v$release
else
  # An archive of the source can be inside another repository.
  [[ $(git rev-parse --show-cdup 2>/dev/null || echo none) == "" ]] ||
    { echo "error: Git does not know the commit, so nobody could say which program the skill fits. Use a clone" >&2; exit 1; }
  ref=$(git rev-parse --short=12 HEAD)
  version=$release+$ref kind=clone
fi
# Between {if release} or {if clone} and {end} is what only one of them says.
awk -v kind="$kind" '/^\{if [a-z]+\}$/ {skip = $0 != "{if " kind "}"; next} /^\{end\}$/ {skip = 0; next} !skip' skills/rusty-core.md |
  sed "s/{version}/$version/g; s/{release}/$release/g" >"$skill/SKILL.md"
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
scripts/changelog-entries.sh >"$references/CHANGELOG.md"

# Links to what is not here lead to GitHub.
find "$references" -name '*.md' | sort | while read -r file; do
  directory=$(dirname "$file")
  { grep -oE '(\]\(|src=")[^)":# ]+[)"#]' "$file" || true; } | sed -E 's/^(\]\(|src=")//; s/.$//' | sort -u | while read -r link; do
    target=$(realpath -m "$directory/$link")
    [[ ! -e $target ]] || continue
    [[ $target == "$references"/* && -e ${target#"$references"/} ]] ||
      { echo "error: ${file#"$references"/} links to $link, which does not exist" >&2; exit 1; }
    from=$(sed 's/[].[*^$\/]/\\&/g' <<<"$link")
    type=blob
    [[ ! -d ${target#"$references"/} ]] || type=tree
    to=https://github.com/aruizrab/rusty-core/$type/$ref/${target#"$references"/}
    sed -i -E "s|(\]\(\|src=\")$from([)\"#])|\1$to\2|g" "$file"
  done
done
