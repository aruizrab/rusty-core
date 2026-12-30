#!/usr/bin/env bash
# Print every license and notice file of the crates in a program, word for word, and the comments at
# the start of their code that name who has the copyright, because what we pass on has to come with
# them. deny.toml decides which licenses are allowed. Fails if a crate has none.
# Usage: scripts/crate-licenses.sh <package> <target>
set -euo pipefail
package=${1:?} target=${2:?}
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cargo metadata --locked --format-version 1 |
  jq -r '.packages[] | select(.source) | "\(.name) v\(.version)\t\(.manifest_path | rtrimstr("/Cargo.toml"))\t\(.repository // "")"' |
  LC_ALL=C sort >"$work/all"
# Crates of this workspace have their path here, and LICENSE covers them.
cargo tree --locked --package "$package" --target "$target" --edges normal --prefix none --no-dedupe --format '{p}' |
  sed -E '/ \(\//d; s/ \(proc-macro\)$//' | LC_ALL=C sort -u >"$work/used"
LC_ALL=C join -t $'\t' "$work/used" "$work/all" >"$work/crates"
[[ -s $work/crates && $(wc -l <"$work/crates") == $(wc -l <"$work/used") ]] ||
  { echo "error: did not find the source of each crate in $package" >&2; exit 1; }

# Equal texts are printed once, after the names of all crates that have them.
declare -A users=()
order=()
while IFS=$'\t' read -r crate directory repository; do
  licensed=false
  while IFS= read -r file; do
    [[ ${file##*/} == [Nn][Oo][Tt][Ii][Cc][Ee]* ]] || licensed=true
    sum=$(sha256sum <"$file")
    sum=${sum%% *}
    [[ -n ${users[$sum]:-} ]] || { order+=("$sum"); cp "$file" "$work/$sum"; }
    users[$sum]+="  $crate: ${file#"$directory"/} $repository"$'\n'
  # tun-rs brings Wintun along, which only its builds for Windows contain.
  done < <(find "$directory" -type f -size +0 ! -name '*.rs' ! -path '*/vendor/wintun-*' \
    \( -iname 'licen[sc]e*' -o -iname 'unlicense*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' \
    -o -ipath '*/licenses/*' \) | LC_ALL=C sort)
  # The same comment is often in many files, so awk prints each once. It is a block or a row of lines, and
  # starts in the first 30 lines.
  # shellcheck disable=SC2016 # Those are for awk.
  find "$directory" -type f \( -name '*.rs' -o -name '*.[chS]' \) ! -path '*/vendor/wintun-*' \
    ! -path '*/tests/*' ! -path '*/benches/*' ! -path '*/examples/*' -print0 | LC_ALL=C sort -z |
    LC_ALL=C xargs -0 -r awk -v crate="$crate" '
      function finish() {
        if (tolower(text) ~ /copyright/ && !(text in printed)) { printed[text]; printf "\n  %s:\n%s", crate, text }
        text = ""; inside = 0
      }
      FNR == 1 { finish() }
      FNR > 30 && text == "" { nextfile }
      inside || /^[ \t]*\/\*/ { text = text $0 "\n"; inside = !/\*\//; if (!inside) finish(); next }
      /^[ \t]*\/\// { text = text $0 "\n"; next }
      { finish() }
      END { finish() }' >>"$work/comments"
  $licensed || { echo "error: $crate has no license text" >&2; exit 1; }
done <"$work/crates"

echo "The crates below are in this build of $package. Each has the license and notice files that follow its name."
for sum in "${order[@]}"; do
  printf '\n%s\n%s\n' "================================================================================" "${users[$sum]}"
  cat "$work/$sum"
  echo
done
printf '\n%s\n%s\n' "================================================================================" \
  "Comments in the code of these crates that name who has the copyright:"
cat "$work/comments"
