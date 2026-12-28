#!/usr/bin/env bash
# Build the binary for a target and put what a release has for it in a directory: an
# archive with the binary, the licenses, the scenarios and the skill for AI agents, and an SBOM.
# The target has to run on this machine, because the binary is tried.
# Needs cargo-about, cargo-cyclonedx and musl-gcc, and rust-std for the target.
# Usage: scripts/package-release.sh <target> <directory>
set -euo pipefail

target=${1:?}
mkdir -p "${2:?}"
output=$(cd "$2" && pwd)
cd "$(dirname "$0")/.."
root=$PWD
SOURCE_DATE_EPOCH=$(git show -s --format=%ct HEAD) # So the time of the build is in no file.
export SOURCE_DATE_EPOCH

crate=crates/native/rusty-core/Cargo.toml
version=$(cargo metadata --locked --no-deps --format-version 1 |
  jq -er '.packages[] | select(.name == "rusty-core").version')
name=rusty-core-v$version-$target
work=$(mktemp -d)
sbom=$name.cdx # cargo-cyclonedx adds .json, and writes one file into each crate.
trap 'rm -rf "$work"; find "$root/crates" -name "$sbom.json" -delete' EXIT

messages=$(cargo build --release --locked --package rusty-core --target "$target" \
  --message-format json-render-diagnostics)
binary=$(jq -er 'select(.reason == "compiler-artifact" and .target.name == "rusty-core").executable // empty' <<<"$messages")

mkdir "$work/$name"
cp -R "$binary" LICENSE CHANGELOG.md scenarios "$work/$name/"
scripts/build-skill.sh --release "$work/$name/skills/rusty-core"
cargo about generate --config .github/release/about.toml --manifest-path "$crate" --locked --fail \
  --target "$target" --output-file "$work/$name/THIRD-PARTY-CRATES.txt" .github/release/notices.hbs
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$work/$name/RUST-STANDARD-LIBRARY.html"
# Rust links its own copy of musl into the binary, and ships no license text for it. The
# text here comes from the source of that version. libunwind, which it also links, asks
# for no notice in binaries (Apache-2.0 WITH LLVM-exception).
musl=1.2.5
grep --quiet --text --fixed-strings "$musl" \
  "$(rustc --print sysroot)/lib/rustlib/$target/lib/self-contained/libc.a" ||
  { echo "error: Rust no longer links musl $musl, so its license text needs an update" >&2; exit 1; }
cp ".github/release/musl-$musl-COPYRIGHT.txt" "$work/$name/MUSL-LIBC.txt"
# The crate of the memory allocator has C code from Microsoft, but ships only the license of its bindings.
cp .github/release/mimalloc-LICENSE.txt "$work/$name/MIMALLOC.txt"
tar --create --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner \
  --mode=u=rwX,go=rX --directory "$work" "$name" | gzip --no-name --best >"$output/$name.tar.gz"

cargo cyclonedx --manifest-path "$crate" --format json --spec-version 1.5 --target "$target" \
  --no-build-deps --override-filename "$sbom" --quiet
# cargo-cyclonedx also lists crates that only features of tests bring in. Leave those out,
# and fail if a crate that is in the binary is not listed.
cargo tree --locked --package rusty-core --target "$target" --edges normal --prefix none --no-dedupe |
  sed -E 's/^([^ ]+) v([^ ]+).*/\1 \2/' | sort -u >"$work/crates"
# With SOURCE_DATE_EPOCH, cargo-cyclonedx writes no serial number, but actions/attest refuses
# an SBOM without one. So make a UUID (version 8) from the archive, the same in each build.
hash=$(sha256sum <"$output/$name.tar.gz")
serial=urn:uuid:${hash:0:8}-${hash:8:4}-8${hash:12:3}-8${hash:15:3}-${hash:18:12}
jq --rawfile crates "$work/crates" --arg serial "$serial" '
  ($crates | split("\n") | map(select(. != ""))) as $shipped
  | def id: "\(.name) \(.version)";
  ([.components[] | select(id | IN($shipped[]) | not)."bom-ref"]) as $extra
  | .serialNumber = $serial
  | .components |= map(select(."bom-ref" | IN($extra[]) | not))
  | .dependencies |= map(select(.ref | IN($extra[]) | not)
      | if .dependsOn then .dependsOn -= $extra else . end)
  | ($shipped - [(.metadata.component, .components[]) | id]) as $missing
  | if $missing == [] then . else error("the SBOM lacks \($missing)") end
' "$(dirname "$crate")/$sbom.json" >"$output/$sbom.json"
# What actions/attest asks for, checked here because it signs only releases.
jq -e '.bomFormat == "CycloneDX" and .specVersion
  and (.serialNumber // "" | test("^urn:uuid:[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$"))' \
  "$output/$sbom.json" >/dev/null || { echo "error: the SBOM cannot be signed" >&2; exit 1; }

# Try what users get, not what cargo built.
mkdir "$work/try"
tar --extract --gzip --file "$output/$name.tar.gz" --directory "$work/try"
cd "$work/try/$name"
commit=$(git -C "$root" rev-parse HEAD)
[[ $(./rusty-core --version) == "rusty-core $version+${commit:0:12}" ]] ||
  { echo "error: the binary is not $version of $commit but $(./rusty-core --version)" >&2; exit 1; }
./rusty-core sim scenarios/one-ping.yaml | tail -n 1
# It listens on N2 and N3 only after it has read both files, so this needs no rights.
printed=$(./rusty-core run missing.yaml keys.yaml 2>&1 || true)
[[ $printed == "missing.yaml: "* ]] || { echo "error: the binary lacks the command run: $printed" >&2; exit 1; }
