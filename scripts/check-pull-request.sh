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

# The pull requests of our workflows close no issue. Instead, nothing else may be in them. The scripts
# that check this come from main: see the workflow.
scripts=$(dirname "$0")
on_base() { git merge-base --is-ancestor "$HEAD_SHA^" "$BASE_SHA"; }
has() { git show "$1:CHANGELOG.md" | grep -F "## [$2] - " >/dev/null; }
makes() { has "$HEAD_SHA" "$1" && ! has "$HEAD_SHA^" "$1"; }
ours=false
[[ $PR_AUTHOR != 'github-actions[bot]' || $PR_IS_FORK != false ]] || ours=true
if [[ $ours == true && ${PR_BRANCH:-} == automation/release && ${PR_BASE:-main} == main ]]; then
  { under_way=$("$scripts/release-under-way.sh") && [[ -z $under_way ]]; } || fail "A release is under way on a branch of its own, so main makes none."
  { on_base && "$scripts/check-prepared.sh" "$HEAD_SHA"; } ||
    fail "Only scripts/update-release.sh may write this pull request."
elif [[ $ours == true && ${PR_BRANCH:-} == automation/release-* && ${PR_BASE:-main} == "release/${PR_BRANCH#automation/release-}" ]]; then
  { on_base && makes "${PR_BRANCH#automation/release-}" && "$scripts/check-prepared.sh" "$HEAD_SHA"; } ||
    fail "Only scripts/propose-release.sh may write this pull request."
elif [[ $ours == true && ${PR_BRANCH:-} == automation/back-* && ${PR_BASE:-main} == main ]]; then
  { on_base && makes "${PR_BRANCH#automation/back-}" && "$scripts/check-brought-back.sh" "$HEAD_SHA"; } ||
    fail "Only scripts/update-release.sh may write this pull request."
elif [[ $PR_IS_FORK == false && ${PR_BRANCH:-} =~ ^automation/(release|back)(-|$) ]]; then
  fail "Only our workflows may open a pull request from ${PR_BRANCH}, and only into its own base."
else
  if [[ ${PR_BASE:-main} == release/* ]]; then
    # Once it is merged, a mistake costs the whole branch.
    wrong=$("$scripts/check-pick.sh" "$PR_BASE" "$(git merge-base "$HEAD_SHA" "$BASE_SHA")" "$HEAD_SHA" "$PR_TITLE" 2>&1) ||
      fail "Only an exact pick from main may land on a release branch, with the whole title that it has there, also the number: ${wrong#error: }"
  fi
  [[ $PR_AUTHOR == 'dependabot[bot]' || -n $("$scripts/linked-issues.sh" <<<"${PR_BODY:-}") ]] ||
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
