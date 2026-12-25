#!/usr/bin/env bash
# Build the binary for a target and put what a release has for it in a directory: an
# archive with the binary, the licenses and the scenarios, and an SBOM.
# The target has to run on this machine, because the binary is tried.
# Needs cargo-about and cargo-cyclonedx, and rust-std for the target.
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

messages=$(cargo build --release --locked --package rusty-core --target "$target" --message-format json)
binary=$(jq -er 'select(.reason == "compiler-artifact" and .target.name == "rusty-core").executable // empty' <<<"$messages")

mkdir "$work/$name"
cp -R "$binary" LICENSE CHANGELOG.md scenarios "$work/$name/"
cargo about generate --config .github/release/about.toml --manifest-path "$crate" --locked --fail \
  --target "$target" --output-file "$work/$name/THIRD-PARTY-CRATES.txt" .github/release/notices.hbs
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$work/$name/RUST-STANDARD-LIBRARY.html"
tar --create --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner \
  --mode=u=rwX,go=rX --directory "$work" "$name" | gzip --no-name --best >"$output/$name.tar.gz"

cargo cyclonedx --manifest-path "$crate" --format json --spec-version 1.5 --target "$target" \
  --no-build-deps --override-filename "$sbom" --quiet
cp "$(dirname "$crate")/$sbom.json" "$output/"
jq -e --arg version "$version" '.metadata.component.version == $version and (.components | length > 0)' \
  "$output/$sbom.json" >/dev/null || { echo 'error: the SBOM does not describe this version' >&2; exit 1; }

# Try what users get, not what cargo built.
mkdir "$work/try"
tar --extract --gzip --file "$output/$name.tar.gz" --directory "$work/try"
cd "$work/try/$name"
[[ $(./rusty-core --version) == "rusty-core $version" ]] ||
  { echo 'error: the binary reports another version' >&2; exit 1; }
./rusty-core sim scenarios/one-ping.yaml | tail -n 1
