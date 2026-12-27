#!/usr/bin/env bash
# Do with a published release what the readme, docs/container.md and the quick start of that
# release tell its users, on the architecture of this machine. Best on a new one.
# Needs curl, a signed-in gh, Docker, tshark 4.2 or later and the client of DuckDB, and a clone
# with the tag. Releases before v0.3.0 have no image, and another way to verify.
# Usage: scripts/check-published.sh <tag>
set -euo pipefail
cd "$(dirname "$0")/.."

tag=${1:?}
arch=$(uname -m)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for file in README.md docs/container.md docs/quick-start.md; do
  git show "refs/tags/$tag:$file" >"$work/$(basename "$file")"
done

# Runs the first block of commands below a heading, for this release and architecture.
follow() { # file, heading, option for each verification...
  local block
  block=$(awk -v heading="## $2" '$0 == heading {found = 1} found && /^```$/ {exit} inside; found && /^```sh$/ {inside = 1}' "$work/$1")
  [[ $block == *"gh attestation verify "* ]] || { echo "error: $1 does not say how to verify" >&2; exit 1; }
  block=$(sed -E "s/^tag=v[^ ]*/tag=$tag/; s/(rusty-core:)v[^ ]*/\1$tag/; s/x86_64/$arch/" <<<"$block")
  block=${block/attestation verify/attestation verify ${3:-}}
  echo "$block"
  (cd "$work" && bash -euo pipefail -c "$block")
}

name=rusty-core-$tag-$arch-unknown-linux-musl
for file in "$name.tar.gz" SHA256SUMS; do
  curl --fail --silent --show-error --location --retry 3 --output "$work/$file" \
    "https://github.com/aruizrab/rusty-core/releases/download/$tag/$file"
done
(cd "$work" && sha256sum --check --ignore-missing SHA256SUMS)
follow README.md "Download and verify"
follow README.md "Download and verify" "--predicate-type https://cyclonedx.org/bom"

tar --extract --gzip --file "$work/$name.tar.gz" --directory "$work"
version=$("$work/$name/rusty-core" --version)
[[ $version == "rusty-core ${tag#v}+"* ]] || { echo "error: $tag has $version" >&2; exit 1; }
PROGRAM=$work/$name scripts/check-quick-start.sh "$work/quick-start.md"

image=ghcr.io/aruizrab/rusty-core:$tag
docker pull "$image"
follow container.md Verify
follow container.md Verify "--predicate-type https://cyclonedx.org/bom"
[[ $(docker run --rm "$image" --version) == "$version" ]] || { echo "error: the image has another program" >&2; exit 1; }
docker run --rm "$image" sim scenarios/one-ping.yaml | tail -n 1
latest=$(gh api repos/aruizrab/rusty-core/releases/latest --jq .tag_name)
if [[ $tag == "$latest" ]]; then # The newest official one.
  docker pull "${image%:*}:latest"
  [[ $(docker run --rm "${image%:*}:latest" --version) == "$version" ]] || { echo "error: the image latest is another version" >&2; exit 1; }
fi
echo "$tag works as its documentation says, on $arch"
