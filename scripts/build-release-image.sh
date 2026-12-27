#!/usr/bin/env bash
# Build the container image of a release, for x86-64 and ARM64, from the archives that
# scripts/package-release.sh made. So the image has the same programs and license texts.
# Needs Docker with the image store of containerd (scripts/use-containerd-images.sh), and skopeo.
# Usage: scripts/build-release-image.sh <directory of the archives> <file for the image> <commit>
# Leaves the image in Docker too, as rusty-core-release.
set -euo pipefail

archives=$(cd "${1:?}" && pwd)
output=$(realpath "${2:?}")
commit=${3:?}
cd "$(dirname "$0")/.."

image=rusty-core-release
work=$(mktemp -d)
container=$image-$$
trap 'docker rm --force "$container" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
fail() { echo "error: $1" >&2; exit 1; }

declare -A targets=([amd64]=x86_64-unknown-linux-musl [arm64]=aarch64-unknown-linux-musl)
version=
for arch in "${!targets[@]}"; do
  files=("$archives"/rusty-core-v*-"${targets[$arch]}.tar.gz")
  [[ ${#files[@]} == 1 && -f ${files[0]} ]] || fail "there has to be one archive for ${targets[$arch]}"
  name=$(basename "${files[0]}" "-${targets[$arch]}.tar.gz")
  [[ ${version:=$name} == "$name" ]] || fail "the archives are of $version and $name"
  mkdir -p "$work/program/$arch"
  tar --extract --gzip --file "${files[0]}" --directory "$work/program/$arch" --strip-components 1
done
version=${version#rusty-core-v}

# Without the unsigned provenance of Docker, because release.yml signs one.
docker buildx build --platform linux/amd64,linux/arm64 --build-context "program=$work/program" \
  --label "org.opencontainers.image.version=$version" --label "org.opencontainers.image.revision=$commit" \
  --provenance=false --tag "$image" --output "type=oci,dest=$output" .
docker load --quiet --input "$output"

# What came out has to be what is in the archives.
platforms=$(skopeo inspect --raw "oci-archive:$output" | jq -r '[.manifests[].platform | "\(.os)/\(.architecture)"] | sort | join(" ")')
[[ $platforms == "linux/amd64 linux/arm64" ]] || fail "the image is for $platforms"
for arch in "${!targets[@]}"; do
  docker create --platform "linux/$arch" --name "$container" "$image" >/dev/null
  mkdir "$work/$arch"
  docker export "$container" | tar --extract --directory "$work/$arch" --no-same-owner
  docker rm "$container" >/dev/null
  while IFS= read -r -d '' file; do
    cmp "$work/program/$arch/$file" "$work/$arch/$file" || fail "$file for $arch is not that of the archive"
  done < <(cd "$work/program/$arch" && find . -type f -print0)
done
echo "the image is $version for $platforms"
