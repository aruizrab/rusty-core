#!/usr/bin/env bash
# Create the draft of a release with its files, in place of an earlier draft. It never
# publishes, and never touches a published release.
# Called by .github/workflows/release.yml.
# Usage: scripts/draft-release.sh <tag> <directory> <provenance bundle>
set -euo pipefail
cd "$(dirname "$0")/.."

tag=${1:?}
files=${2:?}
bundle=${3:?}
notes=$(mktemp)
trap 'rm -f "$notes"' EXIT

scripts/release-notes.sh "${tag#v}" >"$notes"
printf '\n---\n[How to verify a download](https://github.com/aruizrab/rusty-core/blob/%s/README.md#download-and-verify)\n' \
  "$tag" >>"$notes"
cp "$bundle" "$files/rusty-core-$tag.sigstore.json"

# Lists drafts too, unlike the API for one tag.
drafts=$(gh api --paginate "repos/$GITHUB_REPOSITORY/releases?per_page=100" |
  jq -r --arg tag "$tag" '.[] | select(.tag_name == $tag) | if .draft then .id else "published" end')
[[ $drafts != *published* ]] || { echo "error: $tag is already published" >&2; exit 1; }
for id in $drafts; do
  gh api --method DELETE "repos/$GITHUB_REPOSITORY/releases/$id"
done

options=(--draft --verify-tag --title "Rusty Core $tag" --notes-file "$notes")
[[ $tag != *-* ]] || options+=(--prerelease)
gh release create "$tag" "$files"/* "${options[@]}" --repo "$GITHUB_REPOSITORY"
