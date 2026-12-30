#!/usr/bin/env bash
# Run the commands of the quick start and compare what they print with what it says. Needs
# tshark 4.2 or later and the command line client of DuckDB. Another file can be named, and with
# PROGRAM, the directory of an unpacked release, whose program and scenarios are used instead.
#
# Every sh block runs, in order and in the same shell. A text block has to be what the sh
# block before it printed, where "..." stands for anything. Other blocks are errors, so that
# none is left out by mistake.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
guide=$(realpath "${1:-$root/docs/quick-start.md}")

program=${PROGRAM:+$(realpath "$PROGRAM")}

export LC_ALL=C.UTF-8 # The guide has arrows and tables.
work=$(mktemp -d)
doing="read $guide"
finish() {
  rm -rf "$work"
  [[ -z $doing ]] || { echo "error: could not $doing" >&2; exit 1; } # Also after an exit 0.
}
trap finish EXIT
mkdir "$work/reader"
cd "$work/reader"

# The guide installs a release below the home directory, but the program to check is the one next to this script.
# Python and Rust still find what they have in the real one.
export PYTHONUSERBASE=${PYTHONUSERBASE:-$HOME/.local} CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export HOME=$work/home
# Without the toolchain file, rustup would take the default toolchain.
ln -s "$root/rust-toolchain.toml" .
curl() {
  local current=$HOME/.local/share/rusty-core/current
  [[ $* == *https://raw.githubusercontent.com/aruizrab/rusty-core/main/install.sh ]]
  mkdir -p "$current" "$HOME/.local/bin"
  cp -r "${program:-$root}/scenarios" "$current/"
  if [[ -n $program ]]; then
    ln -s "$program/rusty-core" "$HOME/.local/bin/"
    return
  fi
  printf '#!/bin/sh\nexec cargo run --quiet --locked --manifest-path "%s/Cargo.toml" -- "$@"\n' "$root" >"$HOME/.local/bin/rusty-core"
  chmod +x "$HOME/.local/bin/rusty-core"
}

# The guides up to v0.3.0 clone and build instead.
git() {
  mkdir rusty-core
  [[ -z $program ]] || { ln -s "$program/scenarios" rusty-core/; return; }
  ln -s "$root/scenarios" "$root/rust-toolchain.toml" rusty-core/
}
cargo() { # run, --, argument...
  [[ -z $program ]] || { "$program/rusty-core" "${@:3}"; return; }
  command cargo "$1" --quiet --locked --manifest-path "$root/Cargo.toml" "${@:2}"
}

compare() { # expected text
  local pattern
  pattern=$(sed 's/[^[:alnum:][:space:]]/\\&/g; s/\\\.\\\.\\\./*/g' <<<"$1")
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
      *) false ;;
    esac
    kind=''
  elif [[ -z $kind && $line =~ \`\`\`|~~~ ]]; then
    doing="read the block in line $((i + 1)) of $guide"
    false # Written in a way that the lines above do not know.
  else
    block+=$line$'\n'
  fi
done

doing="find commands in $guide"
((ran > 0))
doing="find the end of the last block in $guide"
[[ -z $kind ]]
doing=''
echo "All $ran blocks of commands in ${guide##*/} work and print what it says"
