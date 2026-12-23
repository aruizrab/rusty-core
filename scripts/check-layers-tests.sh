#!/usr/bin/env bash
# Break each rule of docs/adr/0006-crate-layers.md in a copy of the workspace
# and expect the checks to fail. Needs no network.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/crates/pure/probe/src" "$work/stubs"
cp -R scripts Cargo.toml rust-toolchain.toml clippy.toml "$work/"
cp crates/pure/clippy.toml "$work/crates/pure/"
sed 's/rusty-core-types/probe/' crates/pure/types/Cargo.toml >"$work/crates/pure/probe/Cargo.toml"
cd "$work"
sed -i 's|^members = .*|members = ["crates/pure/*"]|' Cargo.toml
export CARGO_TARGET_DIR=$work/target CARGO_NET_OFFLINE=true
cp crates/pure/probe/Cargo.toml manifest

for name in tokio hashbrown; do # Empty crates with the real names.
  mkdir -p "stubs/$name/src"
  printf '[package]\nname = "%s"\nedition = "2024"\n' "$name" >"stubs/$name/Cargo.toml"
  printf '#![no_std]\n' >"stubs/$name/src/lib.rs"
done

probe() { # name, expected text in the output or "pass", code, extra manifest lines
  printf '//! Probe.\n%s\n' "$3" >crates/pure/probe/src/lib.rs
  { cat manifest; printf '%s\n' "${4:-}"; } >crates/pure/probe/Cargo.toml
  local output result=pass
  output=$({ scripts/check-layers.sh . && cargo clippy --quiet --all-features -- -D warnings; } 2>&1) || result=fail
  if [[ $2 == pass && $result == pass ]] || [[ $2 != pass && $result == fail && $output == *"$2"* ]]; then
    echo "ok   $1"
  else
    printf 'FAIL %s: expected "%s", got %s\n%s\n' "$1" "$2" "$result" "$output" >&2
    exit 1
  fi
}
hidden='#[cfg(not(target_family = "wasm"))] extern crate std;'
use_type() { printf '#![no_std]\n%s\n%s\n/// Probe.\npub fn probe(_: &%s) {}\n' "${2:-}" "${3:-}" "$1"; }

probe "a clean pure crate" pass "$(use_type u8)"
probe "the standard library" "can't find crate for \`std\`" '/// Probe.
pub fn probe() { std::thread::yield_now(); }'
probe "a clock hidden by cfg" "time comes from Ctx" \
  "$(use_type std::time::Instant "$hidden" '#[cfg(not(target_family = "wasm"))]')"
probe "a random source hidden by cfg" "randomness comes from Ctx" \
  "$(use_type std::hash::RandomState "$hidden" '#[cfg(not(target_family = "wasm"))]')"
probe "an unordered map hidden by cfg" "use BTreeMap" \
  "$(use_type 'std::collections::HashMap<u8, u8>' "$hidden" '#[cfg(not(target_family = "wasm"))]')"
probe "global state" "no global state" '#![no_std]
/// Probe.
pub static COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);'
probe "polling a future" "state machines are not async" "$(use_type "core::task::Context<'_>")"
probe "an allow that undoes a rule" "incompatible with previous forbid" \
  "$(use_type core::sync::atomic::AtomicU8 '#![allow(clippy::disallowed_types)]')"
probe "unsafe code" "declaration of an \`unsafe\` function" '#![no_std]
/// Probe.
pub unsafe fn probe() {}'
probe "an async runtime" "must not depend on: tokio" "$(use_type u8)" '[dependencies]
tokio = { path = "../../../stubs/tokio" }'
probe "an unordered map crate" "must not depend on: hashbrown" "$(use_type u8)" '[dependencies]
hashbrown = { path = "../../../stubs/hashbrown" }'

sed -i '/^\[lints\]/,$d' manifest
probe "a crate without the workspace lints" "must inherit the workspace lints" "$(use_type u8)"
