#!/usr/bin/env bash
# Break each rule of docs/adr/0006-crate-layers.md in a copy of the workspace
# and expect the checks to fail. Needs no network.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/crates/pure/probe/src" "$work/crates/portable" "$work/stubs"
cp -R scripts Cargo.toml rust-toolchain.toml clippy.toml "$work/"
cp crates/pure/clippy.toml crates/pure/allowed-dependencies.txt "$work/crates/pure/"
cp crates/portable/clippy.toml "$work/crates/portable/"
# Without its dependencies: some probes add their own table of that name.
awk '/^\[/ { skip = /dependencies/ } !skip' crates/pure/types/Cargo.toml |
  sed 's/rusty-core-types/probe/' >"$work/crates/pure/probe/Cargo.toml"
cd "$work"
sed -i 's|^members = .*|members = ["crates/pure/*", "crates/native/*"]|' Cargo.toml
export CARGO_TARGET_DIR=$work/target CARGO_NET_OFFLINE=true
cp crates/pure/probe/Cargo.toml manifest

crate() { # directory, name, extra manifest lines
  mkdir -p "$1/src"
  { sed "s/^name = .*/name = \"$2\"/" manifest; printf '%s\n' "${3:-}"; } >"$1/Cargo.toml"
  printf '//! Stub.\n#![no_std]\n' >"$1/src/lib.rs"
}
# Empty crates, some with the names of real ones.
# Always present: derive macros write such an `allow`, and only pure crates forbid it.
crate crates/native/tool tool
printf '//! Stub.\n/// Stub.\n#[allow(clippy::style, clippy::allow_attributes, reason = "a stub")]\npub fn stub() {}\n' >crates/native/tool/src/lib.rs
crate stubs/js-sys js-sys
crate stubs/tokio tokio
crate stubs/serde serde $'[dependencies]\ntokio = { path = "../tokio" }'
crate stubs/std serde
printf '//! Stub.\n' >stubs/std/src/lib.rs
printf '/// Stub.\npub fn stub() { std::thread::yield_now(); }\n' >>stubs/std/src/lib.rs
crate crates/portable/native native
printf '//! Stub.\n/// Stub.\npub use std::os::unix::process::parent_id;\n' >crates/portable/native/src/lib.rs
crate crates/common common
crate crates/portable/helper helper
crate crates/pure/amf rusty-core-amf
crate crates/pure/types rusty-core-types
# This one looks as if it came from crates.io.
mkdir -p vendor/unlisted/src .cargo
printf '[package]\nname = "unlisted"\nversion = "1.0.0"\n' >vendor/unlisted/Cargo.toml
printf '#![no_std]\n' >vendor/unlisted/src/lib.rs
echo '{"files":{}}' >vendor/unlisted/.cargo-checksum.json
printf '[source.crates-io]\nreplace-with = "vendor"\n[source.vendor]\ndirectory = "vendor"\n' >.cargo/config.toml
mv crates/pure/amf crates/pure/types stubs/ # Members only when a probe needs them.

probe() { # name, expected text in the output or "pass", code, extra manifest lines
  printf '//! Probe.\n%s\n' "$3" >crates/pure/probe/src/lib.rs
  { cat manifest; printf '%s\n' "${4:-}"; } >crates/pure/probe/Cargo.toml
  rm -f Cargo.lock
  cargo generate-lockfile --quiet
  local output result=pass
  output=$({ scripts/check-layers.sh . && cargo clippy --quiet --all-features -- -D warnings; } 2>&1) || result=fail
  if [[ $2 == pass && $result == pass ]] || [[ $2 != pass && $result == fail && $output == *"$2"* ]]; then
    echo "ok   $1"
  else
    printf 'FAIL %s: expected "%s", got %s\n%s\n' "$1" "$2" "$result" "$output" >&2
    exit 1
  fi
}
use_type() { printf '#![no_std]\n%s\n/// Probe.\npub fn probe(_: &%s) {}\n' "${2:-}" "$1"; }

probe "a clean pure crate" pass "$(use_type u8)"
probe "a missing no_std" "must have the line #![no_std]" '/// Probe.
pub fn probe() {}'
probe "a conditional no_std" "must have the line #![no_std]" '#![cfg_attr(target_family = "wasm", no_std)]'
probe "std outside tests" "may use std only in tests" '#![no_std]
extern crate std;'
probe "std in tests" pass '#![no_std]
#[cfg(test)]
extern crate std;'
probe "code for one platform" "must not vary by platform" '#![no_std]
#[cfg(not(target_family = "wasm"))]
mod probe {}'
probe "code for Unix" "must not vary by platform" '#![no_std]
#[cfg(unix)]
mod probe {}'
probe "code for one way to panic" "must not vary by platform" '#![no_std]
#[cfg(panic = "unwind")]
mod probe {}'
probe "code selected by platform" "must not vary by platform" '#![no_std]
core::cfg_select! {
    unix => { mod probe {} }
    _ => {}
}'
probe "code for when a feature is off" "must not vary by platform" '#![no_std]
#[cfg(not(feature = "x"))]
mod probe {}'
probe "code for a feature outside tests" pass '#![no_std]
#[cfg(all(not(test), feature = "x"))]
mod probe {}' $'[features]\nx = []'
probe "names that start with target" pass '#![no_std]
/// Probe.
pub struct Handover {
    /// Probe.
    pub target_gnb: u8,
}'
probe "code outside src" "must keep its code under src" '#![no_std]
#[path = "../outside.rs"]
mod outside;'
probe "included code" "must keep its code under src" '#![no_std]
include!("../outside.rs");'
mkdir crates/pure/probe/real
printf '//! Real.\n#![no_std]\n' >crates/pure/probe/real/lib.rs
probe "a library outside src" "must have its library in src/lib.rs" "$(use_type u8)" \
  $'[lib]\npath = "real/lib.rs"'
rm -r crates/pure/probe/real
probe "code for one build type" "must not vary by platform" '#![no_std]
#[cfg(debug_assertions)]
mod probe {}'
probe "global state" "no global state" '#![no_std]
/// Probe.
pub static COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);'
probe "polling a future" "state machines are not async" "$(use_type "core::task::Context<'_>")"
probe "a set with much code" "which has less code" "$(use_type "alloc::collections::BTreeSet<u8>" 'extern crate alloc;')"
probe "an allow that undoes a rule" "incompatible with previous forbid" \
  "$(use_type core::sync::atomic::AtomicU8 '#![allow(clippy::disallowed_types)]')"
probe "unsafe code" "declaration of an \`unsafe\` function" '#![no_std]
/// Probe.
pub unsafe fn probe() {}'
probe "unsafe code behind an allow" "incompatible with previous forbid" '#![no_std]
#![allow(unsafe_code)]'
probe "awaiting a future" "must not use async" '#![no_std]
mod probe { x.await }'
probe "an async function" "must not use async" '#![no_std]
/// Probe.
pub async fn probe() -> u8 { core::future::ready(1).await }'
probe "an async function after a string with slashes" "must not use async" '#![no_std]
/// Probe.
pub const U: &str = "a://b"; async fn probe() {}'
probe "the word async in a comment" pass "$(use_type u8 '// An async fn { } is .await-ed elsewhere.')"

needs() { printf '[dependencies]\n%s = { path = "%s" }' "$1" "$2"; }
mv stubs/amf stubs/types crates/pure/
probe "a shared crate" pass "$(use_type u8)" "$(needs rusty-core-types ../types)"
probe "another function" "must not depend on rusty-core-amf" "$(use_type u8)" "$(needs rusty-core-amf ../amf)"
probe "a crate of a looser layer" "must not depend on helper" "$(use_type u8)" "$(needs helper ../../portable/helper)"
probe "a crate outside the layers" "not a known layer" "$(use_type u8)" "$(needs common ../../common)"
probe "an unlisted external crate" "unlisted, which is not in crates/pure/allowed-dependencies.txt" \
  "$(use_type u8)" $'[dependencies]\nunlisted = "1"'
probe "a dependency for one platform" "must not have dependencies for one platform: rusty-core-types" \
  "$(use_type u8)" $'[target.\'cfg(unix)\'.dependencies]\nrusty-core-types = { path = "../types" }'
probe "a dependency that needs std" "probe must compile for wasm32v1-none" \
  "$(use_type u8)" "$(needs serde ../../../stubs/std)"
probe "a portable crate that does not compile to wasm" "native must compile for wasm32-unknown-unknown" \
  "$(use_type u8)" "$(needs native ../../portable/native)"
probe "an async runtime behind another crate" "through its dependencies: tokio" \
  "$(use_type u8)" "$(needs serde ../../../stubs/serde)"
probe "the clock of JavaScript" "through its dependencies: js_sys" \
  "$(use_type u8)" "$(needs js-sys ../../../stubs/js-sys)"

echo 'fn main() {}' >crates/pure/probe/build.rs
probe "a build script" "must be a plain library, without: custom-build" "$(use_type u8)"
rm crates/pure/probe/build.rs
touch crates/pure/probe/clippy.toml
probe "its own Clippy rules" "must not replace crates/pure/clippy.toml" "$(use_type u8)"
rm crates/pure/probe/clippy.toml


# Rules for one kind of crate. Each is broken in a crate that the probe needs only
# for its tests, or that sits beside it.
probe "a panic" "\`panic\` should not be present" '#![no_std]
/// Probe.
pub fn probe() { panic!("no") }'
probe "a panic in tests" pass '#![no_std]
#[cfg(test)]
mod tests { #[test] fn probe() { panic!("no") } }'
probe "code that should never run" "usage of the \`unreachable!\` macro" '#![no_std]
/// Probe.
pub fn probe() { unreachable!() }'
probe "an expected panic with a reason" pass '#![no_std]
/// Probe.
///
/// # Panics
///
/// Always.
pub fn probe() {
    #[expect(clippy::panic, reason = "a probe")]
    { panic!("no") }
}'
probe "a test that needs a higher layer" "probe must not depend on a higher layer: crates/portable/native" \
  "$(use_type u8)" $'[dev-dependencies]\nnative = { path = "../../portable/native" }'

beside() { # directory, name, probe name, expected text or "pass", code, extra manifest lines
  crate "$1" "$2" "${6:-}"
  printf '//! Stub.\n%s\n' "$5" >"$1/src/lib.rs"
  cp Cargo.toml workspace
  sed -i "s|^members = \[|&\"$1\", |" Cargo.toml
  probe "$3" "$4" "$(use_type u8)"
  mv workspace Cargo.toml
  rm -r "$1"
}
index='#![no_std]
/// Stub.
#[must_use]
pub fn stub(octets: &[u8]) -> u8 { octets[0] }'
beside crates/pure/codec rusty-core-codec "an index in the codec" "indexing may panic" "$index"
beside crates/pure/other other "an index elsewhere" pass "$index"
portable() { beside crates/portable/probe portable "$@"; }
portable "a clean portable crate" pass '/// Stub.
pub fn stub(_: &std::collections::VecDeque<u8>) {}'
portable "printing in a library" "use of \`println!\`" '/// Stub.
pub fn stub() { println!(); }'
portable "printing errors in a library" "use of \`eprintln!\`" '/// Stub.
pub fn stub() { eprintln!(); }'
portable "a file in a library" "a browser has no files" '/// Stub.
pub fn stub(_: &std::fs::File) {}'
portable "a clock in a library" "use virtual time" '/// Stub.
pub fn stub(_: std::time::Instant) {}'
portable "an unordered map in a library" "its order differs between runs" '/// Stub.
pub fn stub(_: &std::collections::HashMap<u8, u8>) {}'
portable "a map with much code" "which has less code" '/// Stub.
pub fn stub(_: &std::collections::BTreeMap<u8, u8>) {}'
portable "a function that reads the environment" "a browser has no environment" '/// Stub.
#[must_use]
pub fn stub() -> bool { std::env::var("X").is_ok() }'

mkdir -p crates/portable/probe
touch crates/portable/probe/clippy.toml
portable "its own Clippy rules in a portable crate" \
  "portable must not replace crates/portable/clippy.toml" ''
portable "a dependency on the program" "portable must not depend on a higher layer: crates/native/tool" \
  '' $'[dependencies]\ntool = { path = "../../native/tool" }'
beside crates/pure/codec rusty-core-codec "a slice of text in the codec" "indexing into a string may panic" '#![no_std]
/// Stub.
#[must_use]
pub fn stub(text: &str) -> &str { &text[1..] }'
nested() { beside crates/pure/probe/inner inner "$@"; }
nested "a crate deeper in a layer" pass '#![no_std]'
nested "async in a crate deeper in a layer" "inner must not use async" '#![no_std]
/// Stub.
pub async fn stub() {}'
nested "a panic in a crate deeper in a layer" "\`panic\` should not be present" '#![no_std]
/// Stub.
pub fn stub() { panic!("no") }'

probe "an exception without a reason" "attribute without specifying a reason" '#![no_std]
#[expect(dead_code)]
fn probe() {}'
probe "an exception that no longer applies" "this lint expectation is unfulfilled" '#![no_std]
/// Probe.
#[expect(dead_code, reason = "a probe")]
pub fn probe() {}'
probe "an allow instead of an expect" "#[allow] attribute found" '#![no_std]
#[allow(dead_code, reason = "a probe")]
fn probe() {}'
probe "an allow for a whole file" "probe must use #![expect] instead of #![allow]: crates/pure/probe/src/lib.rs:4" '#![no_std]

#![allow(
    dead_code,
    reason = "a probe"
)]'
probe "an allow for a whole file without a reason" "probe must use #![expect]" '#![no_std]
#![allow(clippy::allow_attributes_without_reason, dead_code)]'
probe "an allow whose reason names the lint" "probe must use #![expect]" '#![no_std]
#![allow(dead_code, reason = "not clippy::allow_attributes")]'
probe "an allow that says it has to be one" pass '#![no_std]
#![allow(clippy::allow_attributes, dead_code, reason = "a probe")]'

sed -i '/^\[lints\]/,$d' manifest
probe "a crate without the workspace lints" "must inherit the workspace lints" "$(use_type u8)"
