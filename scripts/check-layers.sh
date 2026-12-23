#!/usr/bin/env bash
# Enforce the crate layers of docs/adr/0006-crate-layers.md, together with
# crates/pure/clippy.toml. Usage: scripts/check-layers.sh [workspace directory]
set -euo pipefail
cd "${1:-$(dirname "$0")/..}"

# The only crates of this workspace that a pure crate may depend on.
shared='rusty-core-types rusty-core-codec rusty-core-crypto rusty-core-node'
# Never allowed below a pure crate, however indirectly: async runtimes, and the
# bridge to JavaScript, which offers a clock and random numbers.
runtimes='tokio|async_.*|futures.*|embassy_.*|embedded_io_async|smol|mio|pollster|js_sys|web_sys|wasm_bindgen.*'

failed=0
fail() { echo "error: $1" >&2; failed=1; }
listed() { grep -Fxq -- "$1" <<<"$2"; }

allowed=$(grep -v '^#' crates/pure/allowed-dependencies.txt)
root=$(pwd -P)
# Every local crate, including those Cargo adds because another one names them.
crates=$(cargo metadata --locked --format-version 1 --all-features |
  jq -r '.packages[] | select(.source == null) | [.name, .manifest_path] | @tsv')

while IFS=$'\t' read -r name manifest; do
  dir=$(dirname "${manifest#"$root"/}")

  grep -A1 '^\[lints\]' "$manifest" | grep -q '^workspace = true' ||
    fail "$name must inherit the workspace lints"

  case $dir in
    crates/pure/*) target=wasm32v1-none ;;
    crates/portable/*) target=wasm32-unknown-unknown ;;
    crates/native/*) continue ;;
    *) fail "$name is in $dir, which is not a known layer"; continue ;;
  esac

  if [[ $dir == crates/pure/* ]]; then
    [[ ! -e $dir/clippy.toml && ! -e $dir/.clippy.toml ]] ||
      fail "$name must not replace crates/pure/clippy.toml"

    # Clippy has no lint for this. Comments are skipped.
    if found=$(grep -rnE --include='*.rs' '^([^/]|/[^/])*(\basync (fn|move|unsafe|\{|\|)|\.await\b)' "$dir"); then
      fail "$name must not use async: $found"
    fi

    dependencies=$(cargo metadata --locked --format-version 1 --no-deps | jq -r --arg name "$name" \
      '.packages[] | select(.name == $name) | .dependencies[] | select(.kind != "dev") | [.name, .path // ""] | @tsv')
    while IFS=$'\t' read -r dependency path; do
      if [[ -n $path ]]; then
        listed "$dependency" "${shared// /$'\n'}" ||
          fail "$name must not depend on $dependency, only on: $shared"
      elif [[ -n $dependency ]]; then
        listed "$dependency" "$allowed" ||
          fail "$name depends on $dependency, which is not in crates/pure/allowed-dependencies.txt"
      fi
    done <<<"$dependencies"

    tree=$(cargo tree --locked -p "$name" -e normal --all-features --target all --prefix none --format '{lib}')
    if bad=$(grep -Ex "($runtimes)" <<<"$tree" | sort -u | paste -sd ' '); then
      fail "$name must not reach these crates through its dependencies: $bad"
    fi
  fi

  # One crate at a time, so that one crate's features cannot hide another's gap.
  cargo build --locked --quiet --lib -p "$name" --all-features --target "$target" ||
    fail "$name must compile for $target"
done <<<"$crates"

exit "$failed"
