#!/usr/bin/env bash
# Print every license and notice file of the crates in one or more programs, word for word, and the comments in their
# code that name who has the copyright, because what we pass on has to come with them. deny.toml decides
# which licenses are allowed. Fails if a crate has none.
# Usage: scripts/crate-licenses.sh <target> <package>...
set -euo pipefail
target=${1:?} packages=("${@:2}")
: "${packages:?}"
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cargo metadata --locked --format-version 1 |
  jq -r '.packages[] | select(.source) | "\(.name) v\(.version)\t\(.manifest_path | rtrimstr("/Cargo.toml"))\t\(.repository // "")"' |
  LC_ALL=C sort >"$work/all"
# Crates of this workspace have their path here, and LICENSE covers them.
cargo tree --locked "${packages[@]/#/--package=}" --target "$target" --edges normal --prefix none --no-dedupe --format '{p}' |
  sed -E '/^$/d; / \(\//d; s/ \(proc-macro\)$//' | LC_ALL=C sort -u >"$work/used"
LC_ALL=C join -t $'\t' "$work/used" "$work/all" >"$work/crates"
[[ -s $work/crates && $(wc -l <"$work/crates") == $(wc -l <"$work/used") ]] ||
  { echo "error: did not find the source of each crate in ${packages[*]}" >&2; exit 1; }

not_code=(! -name '*.rs' ! -name '*.[chS]' ! -name '*.cc' ! -name '*.pl' ! -name '*.go' ! -name '*.py' ! -name '*.sh' ! -name '*.toml' ! -name '*.orig' ! -name '*.json')
not_tests=(! -path '*/tests/*' ! -path '*/benches/*' ! -path '*/examples/*')

# Equal texts are printed once, after the names of all crates that have them.
declare -A users=()
order=()
while IFS=$'\t' read -r crate directory repository; do
  licensed=false
  while IFS= read -r file; do
    grep -q '[^[:space:]]' "$file" || continue
    # Only a license at the top is that of the crate. Others can be for a part of it.
    name=${file#"$directory"/}
    [[ ! ${name,,} =~ ^((un)?licen[sc]e|copying)[^/]*$ ]] || licensed=true
    sum=$(sha256sum <"$file")
    sum=${sum%% *}
    [[ -n ${users[$sum]:-} ]] || { order+=("$sum"); cp "$file" "$work/$sum"; }
    users[$sum]+="  $crate: ${file#"$directory"/} $repository"$'\n'
  done < <({
    # By name, and by what they say, because some have other names, such as ACKNOWLEDGEMENTS.md.
    # tun-rs brings Wintun along, which only its builds for Windows contain.
    find "$directory" -type f ! -path '*/vendor/wintun-*' "${not_code[@]}" \
      \( -iname '*licen[sc]e*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname '*notice*' -o -iname 'authors*' \
      -o -iname 'patents*' -o -iname 'legal*' -o -iname '*third*party*' -o -iname '3rd*party*' -o -ipath '*licenses/*' -o -path '*/.reuse/*' \)
    find "$directory" -type f ! -path '*/vendor/wintun-*' "${not_code[@]}" "${not_tests[@]}" -print0 |
      xargs -0 -r grep --files-with-matches --binary-files=without-match --ignore-case --extended-regexp \
        'permission is hereby granted|permission to use, copy|redistribution and use in source' || true
  } | LC_ALL=C sort -u)
  # The same comment is often in many files, so awk prints each once. A comment is a block or a row of
  # lines, and in a text it is a paragraph. Assembly that a script made has its copyright only in the script.
  # shellcheck disable=SC2016 # Those are for awk.
  find "$directory" -type f \( -name '*.rs' -o -name '*.[chS]' -o -name '*.pl' -o -name '*.inc' -o -name '*.in' -o -name '*.md' \) \
    ! -path '*/vendor/wintun-*' "${not_tests[@]}" -print0 | LC_ALL=C sort -z |
    LC_ALL=C xargs -0 -r awk -v crate="$crate" '
      function finish() {
        low = tolower(text)
        if (text != "" && low ~ names && !(text in printed)) {
          printed[text]
          printf "\n  %s:\n%s", crate, text
        }
        text = ""; inside = 0
      }
      FNR == 1 {
        finish()
        row = "^[ \t]*//"
        if (FILENAME ~ /\.pl$/) row = "^[ \t]*#"
        if (FILENAME ~ /\.inc$/) row = "^[ \t]*;"
        names = "copyright|\\(c\\) *[12][0-9][0-9][0-9]"
        if (FILENAME ~ /\.md$/) {
          row = "[^ \t]"
          names = "copyright *(\\(c\\)|\302\251|[12][0-9][0-9][0-9])" # Texts speak of it without naming anybody.
        }
      }
      inside || /^[ \t]*\/\*/ { text = text $0 "\n"; inside = !/\*\//; if (!inside) finish(); next }
      $0 ~ row { text = text $0 "\n"; next }
      { finish() }
      END { finish() }' >>"$work/comments"
  $licensed || { echo "error: $crate has no license text" >&2; exit 1; }
done <"$work/crates"

echo "The crates below are in this build of ${packages[*]}. Each has the license and notice files that follow its name."
for sum in "${order[@]}"; do
  printf '\n%s\n%s\n' "================================================================================" "${users[$sum]}"
  cat "$work/$sum"
  echo
done
printf '\n%s\n%s\n' "================================================================================" \
  "Comments in the code of these crates that name who has the copyright:"
cat "$work/comments"
