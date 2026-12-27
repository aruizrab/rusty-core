#!/usr/bin/env bash
# Publish a release with its files. It is a draft until all files are there, because GitHub
# does not allow changes afterwards. Replaces the draft of an earlier try, and never
# touches a published release. The tag has to name the commit that was checked and built.
# Called by .github/workflows/release.yml.
# Usage: scripts/publish-release.sh <tag> <commit> <directory> <provenance bundle>
set -euo pipefail
cd "$(dirname "$0")/.."

tag=${1:?}
commit=${2:?}
files=${3:?}
bundle=${4:?}
notes=$(mktemp)
changelog=$(mktemp)
trap 'rm -f "$notes" "$changelog"' EXIT

check_tag() { # Someone may have moved it.
  git fetch --quiet --depth 1 origin "refs/tags/$tag"
  local tagged
  tagged=$(git rev-parse 'FETCH_HEAD^{commit}')
  [[ $tagged == "$commit" ]] || { echo "error: $tag names $tagged now, and not $commit" >&2; exit 1; }
}

check_tag
git show "$commit:CHANGELOG.md" >"$changelog"
scripts/release-notes.sh "${tag#v}" "$changelog" >"$notes"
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
check_tag # Again, because the upload takes time.
gh release edit "$tag" --draft=false --repo "$GITHUB_REPOSITORY"
