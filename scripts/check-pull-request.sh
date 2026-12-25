#!/usr/bin/env bash
# Enforce the pull request rules in CONTRIBUTING.md.
# Called by .github/workflows/pull-request.yml with PR_* set from the event.
set -euo pipefail

: "${PR_TITLE:?}" "${PR_AUTHOR:?}" "${PR_IS_FORK:?}" "${BASE_SHA:?}" "${HEAD_SHA:?}"
failed=0
fail() { echo "::error::$1"; failed=1; }

title='^(feat|fix|docs|refactor|perf|test|build|ci|chore|revert)(\([a-z0-9-]+\))?!?: .+'
[[ $PR_TITLE =~ $title ]] ||
  fail "Title must follow Conventional Commits, for example 'feat(amf): handle registration request'."

# The release pull request closes no issue. Instead, nothing else may be in it. The scripts
# that check this come from main: see the workflow.
if [[ $PR_AUTHOR == 'github-actions[bot]' && $PR_IS_FORK == false && ${PR_BRANCH:-} == automation/release ]]; then
  { git merge-base --is-ancestor "$HEAD_SHA^" "$BASE_SHA" && "$(dirname "$0")/check-prepared.sh" "$HEAD_SHA"; } ||
    fail "Only scripts/update-release.sh may write this pull request."
elif [[ $PR_AUTHOR != 'dependabot[bot]' && -z $("$(dirname "$0")/linked-issues.sh" <<<"${PR_BODY:-}") ]]; then
  fail "Link the issue this closes in the description, for example 'Closes #12'."
fi

# Contributors certify the DCO on every commit. The maintainer answers for
# branches in this repository.
if [[ $PR_IS_FORK == true ]]; then
  while IFS= read -r sha; do
    [[ -z $sha ]] && continue
    author=$(git show -s --format='%an <%ae>' "$sha")
    signers=$(git show -s --format='%(trailers:key=Signed-off-by,valueonly)' "$sha")
    grep -Fxiq -- "$author" <<<"$signers" ||
      fail "Commit $sha has no Signed-off-by matching its author. Run: git rebase --signoff $BASE_SHA"
  done < <(git rev-list --no-merges "$BASE_SHA..$HEAD_SHA")
fi

exit "$failed"
