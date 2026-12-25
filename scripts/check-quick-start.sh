#!/usr/bin/env bash
# Run the commands of the quick start and compare what they print with what it says. Needs
# tshark 4.2 or later and the command line client of DuckDB. Another file can be named.
#
# Every sh block runs, in order and in the same shell. A text block has to be what the sh
# block before it printed, where "..." stands for anything.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
guide=$(realpath "${1:-$root/docs/quick-start.md}")

export LC_ALL=C.UTF-8 # The guide has arrows and tables.
work=$(mktemp -d)
doing="read $guide"
trap 'status=$?; rm -rf "$work"; ((status == 0)) || echo "error: could not $doing" >&2' EXIT
mkdir "$work/reader"
cd "$work/reader"

# The guide clones main and builds there, but the code to check is the one next to this script.
git() {
  mkdir rusty-core
  ln -s "$root/scenarios" rusty-core/scenarios
}
cargo() { # run, argument...
  command cargo "$1" --quiet --locked --manifest-path "$root/Cargo.toml" "${@:2}"
}

compare() { # expected text
  local pattern
  pattern=$(sed 's/[][*?\\]/\\&/g; s/\.\.\./*/g' <<<"$1")
  # shellcheck disable=SC2053 # It is a pattern.
  if [[ $(<"$work/printed") != $pattern ]]; then
    echo "The guide shows this (<), but the commands before it print that (>):" >&2
    diff <(echo "$1") "$work/printed" >&2
    return 1
  fi
}

mapfile -t lines <"$guide"
kind='' ran=0
for i in "${!lines[@]}"; do
  line=${lines[i]}
  if [[ -z $kind && $line == '```'?* ]]; then
    kind=${line#'```'} block=''
  elif [[ $line == '```' ]]; then
    doing="follow $guide up to line $((i + 1))"
    case $kind in
      sh)
        eval "$block" >"$work/printed" </dev/null
        ran=$((ran + 1))
        ;;
      text) compare "${block%$'\n'}" ;;
    esac
    kind=''
  else
    block+=$line$'\n'
  fi
done

doing="find commands in $guide"
((ran > 0))
echo "All $ran blocks of commands in ${guide##*/} work and print what it says"
