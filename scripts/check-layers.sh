#!/usr/bin/env bash
# Enforce the crate layers of docs/adr/0006-crate-layers.md, together with
# crates/pure/clippy.toml. Usage: scripts/check-layers.sh [workspace directory]
set -euo pipefail
cd "${1:-$(dirname "$0")/..}"

failed=0
fail() { echo "error: $1" >&2; failed=1; }

# Crates that could compile without the standard library and still break the
# rules: async runtimes, unordered maps and lazily set globals.
async='tokio|async-.*|futures.*|embassy-.*|smol|mio|cassette|pollster'
direct='hashbrown|ahash|foldhash|spin|once_cell|lazy_static|critical-section|getrandom'

for manifest in crates/*/*/Cargo.toml; do
  dir=${manifest%/Cargo.toml}
  layer=${dir#crates/} layer=${layer%%/*}
  name=$(sed -n 's/^name = "\(.*\)"/\1/p' "$manifest" | head -n 1)

  grep -A1 -Fx '[lints]' "$manifest" | grep -Fxq 'workspace = true' ||
    fail "$name must inherit the workspace lints"

  case $layer in
    pure) target=wasm32v1-none ;;
    portable) target=wasm32-unknown-unknown ;;
    native) continue ;;
    *) fail "$dir is not in a known layer"; continue ;;
  esac

  if [[ $layer == pure ]]; then
    [[ ! -e $dir/clippy.toml && ! -e $dir/.clippy.toml ]] ||
      fail "$name must not replace crates/pure/clippy.toml"
    tree() { cargo tree -p "$name" -e normal --all-features --target all --prefix none --format '{lib}' "$@"; }
    all=$(tree)
    near=$(tree --depth 1)
    bad=$({ grep -Ex "(${async//-/_})" <<<"$all"; grep -Ex "(${direct//-/_})" <<<"$near"; } | sort -u | paste -sd ' ') || true
    [[ -z $bad ]] || fail "$name must not depend on: $bad"
  fi

  # One crate at a time, so that one crate's features cannot hide another's gap.
  cargo build --quiet --lib -p "$name" --all-features --target "$target" ||
    fail "$name must compile for $target"
done

exit "$failed"
