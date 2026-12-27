#!/usr/bin/env bash
# Upload the container image of a release under its version, and print its digest. Never replaces
# another image of that version. Uploading the same one again changes nothing.
# Called by .github/workflows/release.yml. Needs skopeo, signed in to the registry.
# Usage: scripts/push-image.sh <file of the image> <name in the registry> <tag>
set -euo pipefail

file=${1:?}
image=${2:?}
tag=${3:?}

digest=$(skopeo inspect --raw "oci-archive:$file" | sha256sum)
digest=sha256:${digest%% *}
errors=$(mktemp)
trap 'rm -f "$errors"' EXIT
if published=$(skopeo inspect --raw "docker://$image:$tag" 2>"$errors" | sha256sum); then
  [[ sha256:${published%% *} == "$digest" ]] ||
    { echo "error: $image:$tag exists already, and is another image" >&2; exit 1; }
# Only these say that there is none. GitHub forbids to read a package that does not exist yet, and one
# that we may not read, we may not write either.
elif ! grep --quiet --extended-regexp 'manifest unknown|name unknown|denied|403 \(Forbidden\)' "$errors"; then
  cat "$errors" >&2
  echo "error: cannot tell whether $image:$tag exists, so nothing was uploaded" >&2
  exit 1
fi
skopeo copy --all --preserve-digests "oci-archive:$file" "docker://$image:$tag" >&2
echo "$digest"
