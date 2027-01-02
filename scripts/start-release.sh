#!/usr/bin/env bash
# Start a release on a branch of its own, cut from main, and make its first candidate. With the version of the
# release that is under way, make the next candidate of its branch, or finish what an earlier try left out.
# Called by .github/workflows/start-release.yml, from the newest main, because this job can write.
# Needs all branches and tags, and the gh CLI.
# Usage: scripts/start-release.sh [--commit <commit>] [--version <version>] [--without-introduction]
set -euo pipefail
cd "$(dirname "$0")/.."

fail() { echo "::error::$1" >&2; exit 1; }
commit='' version='' without=()
while (($#)); do
  case $1 in
    --commit) commit=${2-}; shift 2 ;;
    --version) version=${2-}; shift 2 ;;
    --without-introduction) without=("$1"); shift ;;
    *) fail "unknown option: $1" ;;
  esac
done
main=refs/remotes/origin/main # In full, because a tag named origin/main would come first.
git fetch --quiet --prune --tags origin
under_way=$(scripts/release-under-way.sh | paste -sd ' ')

trees=$(mktemp -d)
cleanup() {
  rm -rf "$trees"
  git worktree prune
}
trap cleanup EXIT
checkout() { # commit, name of the directory. Its scripts may run, so it must be known to come from main.
  git worktree add --quiet --detach "$trees/$2" "$1"
}
qualifies() { # commit of main
  local checks others unknown="GitHub does not say what ran on $1. Try again later" # No answer is no pass.
  checks=$(gh api "repos/aruizrab/rusty-core/commits/$1/check-runs?check_name=ci" \
    --jq '[.check_runs[] | select(.app.slug == "github-actions") | .conclusion // .status] | unique | join(" ")') || fail "$unknown"
  # These two do not count for the check "ci", and do not run for every commit. Each run counts, also an older
  # one and one started by hand or by the schedule, but none for a pull request, which can come from a fork.
  others=$(gh api "repos/aruizrab/rusty-core/actions/runs?head_sha=$1&per_page=100" --jq '[.workflow_runs[] |
    select(.event | IN("push", "schedule", "workflow_dispatch")) |
    select(.path == ".github/workflows/security.yml" or .path == ".github/workflows/cluster.yml") | .conclusion // .status] | unique | join(" ")') || fail "$unknown"
  [[ $checks == success && ( -z $others || $others == success ) ]]
}

if [[ -n $version ]]; then
  [[ -z $commit ]] || fail "release/$version goes on from its newest commit, so leave the commit out"
  [[ $under_way == "$version" ]] || fail "no release $version is under way, but ${under_way:-none}"
  tip=$(git rev-parse --verify --quiet "refs/remotes/origin/release/$version") || fail "$version has its tag, but no branch any more. docs/releasing.md says how to go on"
  ! git show "$tip:CHANGELOG.md" | grep -F "## [$version] - " >/dev/null || fail "$version is merged, so it needs no more candidates"
else
  [[ -z $under_way ]] || fail "the release $under_way is under way. Give its version to go on with it"
  last=$(git show "$main:CHANGELOG.md" | sed -nE 's/^## \[([0-9]+\.[0-9]+\.[0-9]+)\] - .*/\1/p' | sort -V | tail -n 1)
  published=$(gh release list --exclude-drafts --limit 100 --json tagName --jq '.[].tagName')
  if [[ -n $last ]] && ! grep -qxF "v$last" <<<"$published"; then
    fail "main says that $last is the last release, and it is not published"
  fi
  commits=$(git rev-list --first-parent "$main")
  if [[ -n $commit ]]; then
    tip=$(git rev-parse --verify --quiet "$commit^{commit}") || fail "there is no commit $commit"
    grep -qxF "$tip" <<<"$commits" || fail "$tip is not on main"
    qualifies "$tip" || fail "$tip did not pass ci, Security and Cluster"
  else
    tip=''
    for candidate in $(head -n 20 <<<"$commits"); do
      if qualifies "$candidate"; then tip=$candidate; break; fi
    done
    [[ -n $tip ]] || fail "none of the newest 20 commits of main passed ci, Security and Cluster"
  fi
  [[ -z $last ]] || git show "$tip:CHANGELOG.md" | grep -F "## [$last] - " >/dev/null ||
    fail "$tip, the newest commit that fits, lacks the changelog of $last. Wait until the checks have passed on a later one"
  checkout "$tip" cut
  version=$("$trees/cut/scripts/next-version.sh")
  [[ -n $version ]] || fail "nothing changed for users since the last release"
fi

# Before anything of the branch runs.
[[ -z $under_way ]] || scripts/check-release-branch.sh "$version" "$tip"
made=''
for candidate in $(git tag --list "v$version-rc.*"); do
  [[ $(git rev-parse "refs/tags/$candidate^") != "$tip" ]] || made=$candidate
done
if [[ -z $made ]]; then
  checkout "$tip" candidate
  next=$("$trees/candidate/scripts/next-version.sh" --candidate)
  [[ ${next%-rc.*} == "$version" ]] ||
    fail "release/$version would be ${next:-no release} now. Give the branch up, as docs/releasing.md says"
  "$trees/candidate/scripts/commit-release.sh" "$next"
  candidate=$(git -C "$trees/candidate" rev-parse HEAD)
else
  next=${made#v}
  candidate=$(git rev-parse "refs/tags/$made^{commit}")
fi
scripts/check-release.sh "v$next" "$candidate"

# Only now, because a branch from which nothing can be released would stop main and every other try.
if [[ -z $under_way ]]; then
  git push --quiet origin "$tip:refs/heads/release/$version"
  git fetch --quiet origin
  old=$(gh pr list --head automation/release --base main --state open --json number,isCrossRepository \
    --jq '[.[] | select(.isCrossRepository | not)][0].number // empty')
  [[ -z $old ]] || gh pr close "$old" --comment "$version is made on the branch \`release/$version\` instead."
fi
if [[ -z $made ]]; then
  made=v$next
  git push --quiet origin "$candidate:refs/tags/$made"
fi
scripts/start-build.sh "$made"
scripts/propose-release.sh "$version" "${without[@]}"
