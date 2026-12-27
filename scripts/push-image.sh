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
if published=$(skopeo inspect --raw "docker://$image:$tag" 2>/dev/null | sha256sum) &&
  [[ sha256:${published%% *} != "$digest" ]]; then
  echo "error: $image:$tag exists already, and is another image" >&2
  exit 1
fi
skopeo copy --all --preserve-digests "oci-archive:$file" "docker://$image:$tag" >&2
echo "$digest"
