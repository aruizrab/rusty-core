#!/usr/bin/env bash
# Tests for the pull request scripts that need no network.
set -euo pipefail
cd "$(dirname "$0")/.."

expect() { # name, expected, actual
  if [[ $2 != "$3" ]]; then
    echo "FAIL $1: expected '$2', got '$3'" >&2
    exit 1
  fi
  echo "ok   $1"
}
linked() { scripts/linked-issues.sh <<<"$1" | paste -sd ' '; }
policy() { # title, body, author, fork
  if PR_TITLE=$1 PR_BODY=$2 PR_AUTHOR=$3 PR_IS_FORK=$4 BASE_SHA=${5:-HEAD} HEAD_SHA=HEAD \
    scripts/check-pull-request.sh >/dev/null; then echo pass; else echo fail; fi
}

expect "links are found, sorted and unique" "3 12" "$(linked $'Closes #12\nfixes #3, resolved: #12')"
expect "a mention is not a link" "" "$(linked 'See #4')"
expect "the unfilled template is not a link" "" "$(linked 'Closes #')"
expect "commented links are ignored" "" "$(linked '<!-- Closes #1 -->')"
expect "a good pull request passes" pass "$(policy 'feat(amf): add x' 'Closes #1' alex false)"
expect "a bad title fails" fail "$(policy 'Add x' 'Closes #1' alex false)"
expect "a missing issue fails" fail "$(policy 'fix: x' '' alex false)"
expect "dependabot needs no issue" pass "$(policy 'build: bump x' '' 'dependabot[bot]' false)"

repo=$(mktemp -d)
trap 'rm -rf "$repo"' EXIT
cp -R scripts "$repo/"
cd "$repo"
git init -q
git config user.name Dev
git config user.email dev@example.com
git config commit.gpgsign false
git commit -q --allow-empty -m base
base=$(git rev-parse HEAD)
git commit -q --allow-empty --signoff -m signed
expect "a signed-off fork commit passes" pass "$(policy 'fix: x' 'Closes #1' dev true "$base")"
git commit -q --allow-empty -m unsigned
expect "an unsigned fork commit fails" fail "$(policy 'fix: x' 'Closes #1' dev true "$base")"
