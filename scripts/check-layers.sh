#!/usr/bin/env bash
# Enforce the crate layers of docs/adr/0006-crate-layers.md, together with
# the clippy.toml of the layers. Usage: scripts/check-layers.sh [workspace directory]
set -euo pipefail
cd "${1:-$(dirname "$0")/..}"

# The only crates of this workspace that a pure crate may depend on.
shared='rusty-core-types rusty-core-codec rusty-core-crypto rusty-core-node rusty-core-radio'
# Never allowed below a pure crate, however indirectly: async runtimes, and the
# bridge to JavaScript, which offers a clock and random numbers.
runtimes='tokio|async_.*|futures.*|embassy_.*|embedded_io_async|smol|mio|pollster|js_sys|web_sys|wasm_bindgen.*'

# Conditions that make code differ between builds. CI builds with all features, so
# it never sees code for when a feature is off.
varies='\btarget_(abi|arch|endian|env|family|feature|has_atomic|os|pointer_width|vendor)\b|\bdebug_assertions\b'
varies+='|\bcfg_select!|\bcfg(_attr)?!?\(.*(\b(unix|windows|clippy|panic)\b|\bnot\([^)]*\bfeature\b)'

failed=0
fail() { echo "error: $1" >&2; failed=1; }
# Prints "file:line:code" without strings and comments.
code() {
  grep -rn --include='*.rs' '' "$1/src" | awk '{
    gsub(/\047"\047/, ""); gsub(/"([^"\\]|\\.)*"/, "\"\""); sub(/\/\/.*/, "")
    print
  }'
}
listed() { grep -Fxq -- "$1" <<<"$2"; }

allowed=$(grep -v '^#' crates/pure/allowed-dependencies.txt)
root=$(pwd -P)
# Every local crate, including those Cargo adds because another one names them.
metadata=$(cargo metadata --locked --format-version 1 --all-features)
crates=$(jq -r '.packages[] | select(.source == null) | [.name, .manifest_path] | @tsv' <<<"$metadata")

while IFS=$'\t' read -r name manifest; do
  dir=$(dirname "${manifest#"$root"/}")

  grep -A1 '^\[lints\]' "$manifest" | grep '^workspace = true' >/dev/null ||
    fail "$name must inherit the workspace lints"

  # `clippy::allow_attributes` does not look at attributes for a whole file.
  # shellcheck disable=SC2016 # The variables are Perl's.
  found=$(find "$dir" -name '*.rs' -print0 | xargs -0 perl -0777 -ne '
    while (/^[ \t]*(#!\[[^\]]*\ballow\s*\([^\]]*\])/mg) {
      my ($attribute, $start) = ($1, $-[1]);
      $attribute =~ s/"([^"\\]|\\.)*"//g;
      next if $attribute =~ /\bclippy::allow_attributes\b/;
      print "$ARGV:", 1 + (substr($_, 0, $start) =~ tr/\n//), "\n";
    }')
  [[ -z $found ]] || fail "$name must use #![expect] instead of #![allow]: $found"

  case $dir in
    crates/pure/*) layer=crates/pure target=wasm32v1-none ;;
    crates/portable/*) layer=crates/portable target=wasm32-unknown-unknown ;;
    crates/native/*) continue ;;
    *) fail "$name is in $dir, which is not a known layer"; continue ;;
  esac

  package=$(jq --arg name "$name" '.packages[] | select(.source == null and .name == $name)' <<<"$metadata")
  [[ ! -e $dir/clippy.toml && ! -e $dir/.clippy.toml ]] ||
    fail "$name must not replace $layer/clippy.toml"

  # Dependencies point from native to portable to pure, those of tests too.
  higher=crates/native/
  [[ $layer != crates/pure ]] || higher='crates/(native|portable)/'
  paths=$(jq -r --arg root "$root/" '.dependencies[].path // empty | ltrimstr($root)' <<<"$package")
  if bad=$(grep -E "^$higher" <<<"$paths" | paste -sd ' '); then
    fail "$name must not depend on a higher layer: $bad"
  fi

  # Lints for the code that ships. Tests may do all of this. An exception needs
  # `#[expect]` with a reason, except for `disallowed_types` in pure crates.
  lints=(-D clippy::print_stdout -D clippy::print_stderr)
  if [[ $layer == crates/pure ]]; then
    # `forbid` for the whole workspace would break derives that expand to an
    # `allow` of Clippy groups, as those of clap do.
    lints+=(-F clippy::disallowed_types -D clippy::panic -D clippy::unreachable)
  fi
  if [[ $name == rusty-core-codec ]]; then
    # It reads octets from strangers, and an index out of range panics.
    lints+=(-D clippy::indexing_slicing -D clippy::string_slice)
  fi

  if [[ $layer == crates/pure ]]; then
    # The wasm build proves nothing about code that only other builds see. So
    # `no_std` must be unconditional, `std` is for tests only, and code must not
    # vary by platform or build type.
    grep -Fxq '#![no_std]' "$dir/src/lib.rs" ||
      fail "$name must have the line #![no_std] in src/lib.rs"
    library=$(jq -r '.targets[] | select(.kind | index("lib")) | .src_path' <<<"$package")
    [[ $library == "$root/$dir/src/lib.rs" ]] ||
      fail "$name must have its library in src/lib.rs, not in $library"
    source=$(code "$dir")
    if found=$(awk '/extern +crate +std/ && !/#\[cfg\(test\)\]/ && previous !~ /#\[cfg\(test\)\]/ { print; n = 1 }
      { previous = $0 } END { exit !n }' <<<"$source"); then
      fail "$name may use std only in tests, after #[cfg(test)] extern crate std: $found"
    fi
    if found=$(grep -E "$varies" <<<"$source"); then
      fail "$name must not vary by platform or build type: $found"
    fi
    if found=$(grep -E '#!?\[path\b|\binclude!' <<<"$source"); then
      fail "$name must keep its code under src: $found"
    fi
    # Clippy has no lint for this.
    if found=$(grep -E '\basync (fn|move|unsafe|\{|\|)|\.await\b' <<<"$source"); then
      fail "$name must not use async: $found"
    fi

    targets=$(jq -r '[.targets[].kind[] | select(. | IN("lib", "test", "bench", "example") | not)] | join(" ")' <<<"$package")
    [[ -z $targets ]] || fail "$name must be a plain library, without: $targets"

    platforms=$(jq -r '[.dependencies[] | select(.kind != "dev" and .target != null) | .name] | join(" ")' <<<"$package")
    [[ -z $platforms ]] || fail "$name must not have dependencies for one platform: $platforms"

    dependencies=$(jq -r '.dependencies[] | select(.kind != "dev") | [.name, .path // ""] | @tsv' <<<"$package")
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

  cargo clippy --locked --quiet --lib --no-deps -p "$name" --all-features -- "${lints[@]}" ||
    fail "$name must pass Clippy with the lints of $layer"
done <<<"$crates"

exit "$failed"
