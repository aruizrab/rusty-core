#!/usr/bin/env bash
# Tests what the release workflows do with a release on a branch of its own, from its start until it is back on main.
# scripts/release-tests.sh has what such a branch may contain.
# shellcheck disable=SC2030,SC2031 # without_request changes these only for itself, on purpose.
set -euo pipefail
# shellcheck source=scripts/release-tests-repo.sh
source "$(dirname "$0")/release-tests-repo.sh"

did() { # script and its arguments. Prints what it changed on GitHub, or why it failed.
  local calls
  calls=$(run "$@" | { grep -E '^(pr (create|edit|close)|workflow) |^failed$' || true; } |
    sed -E 's,^workflow run release.yml --ref refs/heads/main --field tag=,build ,; s, --comment .*,,; s,^(pr .*) --title .*,\1,')
  if [[ $calls == *failed ]]; then { grep -oE '(::error::|error: ).*' "$work/log" || echo "failed: $(tail -n 1 "$work/log")"; } | tail -n 1 | sed -E 's/^(::error::|error: )//'; else paste -sd ';' <<<"$calls"; fi
}
went() { # script and its arguments. Notes in a file what it did, and what GitHub would answer after that.
  run "$@" >"$work/went"
  cat "$work/went" >>"$work/all"
  ! grep -q '^pr close' "$work/went" || : >"$CALLS.number"
  sed -nE 's/^pr create --head ([^ ]+) .*/\1/p' "$work/went" | while read -r head; do echo 9 >"$CALLS.open.${head//\//-}"; done
  git fetch -q --prune origin
}
without_request() ( # directory with a copy of everything, number or 0, script, its arguments. Prints what is there in the end.
  trap - EXIT
  local work=$1.$2 number=$2
  local -x CALLS=$work/calls
  cp -a "$1" "$work"
  shift 2
  cd "$work/main"
  git remote set-url origin "$work/origin"
  printf '#!/bin/sh\nexec "%s/bin/fail-once"\n' "$work" >"$work/origin/hooks/pre-receive"
  chmod +x "$work/origin/hooks/pre-receive"
  ((number == 0)) || echo "$number" >"$CALLS.fail"
  went "$@"
  if [[ -s $CALLS.fail ]]; then
    echo "it makes fewer requests"
    exit
  fi
  ((number == 0)) || sed -i '0,/^failed$/{/^failed$/d}' "$work/all" # Only this one may fail.
  if [[ $1 == start-release.sh && -n $(under_way) ]]; then went "$@" --version "$(under_way)"; else went "$@"; fi
  went update-release.sh # It follows each commit of main.
  { grep -E '^(pr (create|edit|close)|workflow) |^failed$' "$work/all" || true; } |
    sed -E 's/ --comment .*//; s/^pr (create --head|edit) ([^ ]+) .*/pr \1 \2/' | sort -u
  git -C "$work/origin" for-each-ref --format='%(refname) %(tree)'
)
# Lets each request to GitHub fail once, also each push, and runs the script again. Branches, tags, pull requests and
# builds have to end up as without a failure. Goes on beside the other tests, and the end of this file waits for it.
survives() { # name, script, its arguments
  local copy
  copy=$(mktemp -d "$work/copy.XXX")
  cp -a "$work/origin" "$work/main" "$work/bin" "$CALLS".* "$copy/"
  try_requests "$copy" "$@" &
  trying+=($!)
}
trying=()
try_requests() { # directory, name, script, its arguments
  trap - EXIT
  local copy=$1 name=$2 request=1 whole state n
  shift 2
  whole=$(without_request "$copy" 0 "$@")
  while :; do
    for n in {0..3}; do without_request "$copy" $((request + n)) "$@" >"$copy.end$n" & done
    wait
    for n in {0..3}; do
      state=$(cat "$copy.end$n")
      [[ $state != "it makes fewer requests" ]] || break 2
      [[ $state == "$whole" ]] || expect "$name (request $((request + n)))" "$whole" "$state"
    done
    request=$((request + 4))
  done
  expect "$name ($((request + n - 1)) requests)" true "$( ((request + n > 4)) && echo true)"
}
change() { # file, title. Lands on main.
  echo "$2" >>"$1"
  git add "$1"
  land "$2"
}
pick_policy() { # version, commit of main, title, and a command that changes it. Prints what pr-policy says before the merge.
  git checkout -q --detach "origin/release/$1"
  git cherry-pick "$2" >/dev/null
  "${@:4}"
  local head
  head=$(git rev-parse HEAD)
  policy "$head" somebody pick "release/$1" "$(of_branch "$1")" "$3" 'Closes #12' | sed "s/$head/it/"
  git checkout -q main
}
on_branch() { # version, title, number of its pull request, and a command that changes something
  git checkout -q --detach "origin/release/$1"
  "${@:4}"
  git add .
  git commit -q --allow-empty -m "$2 (#$3)"
  git push -q origin "HEAD:refs/heads/release/$1"
  jq -n --arg commit "$(git rev-parse HEAD)" --arg base "release/$1" \
    '{merged: true, merge_commit_sha: $commit, base: {ref: $base}}' >"$CALLS.pull.$3"
  git checkout -q main
}
pick() { # version, commit of main, number of its pull request
  on_branch "$1" "$(git show --no-patch --format=%s "$2")" "$3" git cherry-pick --no-commit "$2"
}
reset_branch() { # version, commit
  git push -q --force origin "$2:refs/heads/release/$1"
}
of_main() { git rev-parse origin/main; }
of_branch() { git rev-parse "origin/release/$1"; }
under_way() { scripts/release-under-way.sh | paste -sd ' '; }
update_branch() { did update-release-branch.sh "$1" "$(of_branch "$1")"; }
close_all() { rm -f "$CALLS".open.*; }

touch "$CALLS.number"
git add .
land 'feat: add a (#1)'
scripts/commit-release.sh 0.2.0
git push -q origin HEAD:main HEAD:refs/tags/v0.2.0
git checkout -q -B main HEAD
git branch -q --set-upstream-to origin/main
expect "no release is under way" "" "$(under_way)"
expect "the last release has to be published first" "main says that 0.2.0 is the last release, and it is not published" \
  "$(: >"$CALLS.published"; did start-release.sh)"
echo v0.2.0 >"$CALLS.published"
expect "a release needs a change for users" "nothing changed for users since the last release" "$(did start-release.sh)"

# A release that only has a fix.
change g 'fix: mend g (#9)'
expect "a release without a feature needs no introduction" \
  "build v0.2.1-rc.1;pr create --head automation/release-0.2.1 --base release/0.2.1" "$(did start-release.sh)"
change b 'feat: add b (#2)'
pick 0.2.1 "$(of_main)" 39
expect "a pick that changes the version ends its branch" \
  "release/0.2.1 would be 0.3.0 now. Give the branch up, as docs/releasing.md says" "$(update_branch 0.2.1)"
expect "also for a candidate" "release/0.2.1 would be 0.3.0-rc.1 now. Give the branch up, as docs/releasing.md says" \
  "$(did start-release.sh --version 0.2.1)"
git push -q origin :refs/heads/release/0.2.1
git fetch -q --prune origin
expect "a branch can be given up" "" "$(under_way)"

# Which commit it is made from.
cut=$(of_main)
change c 'fix: mend c (#3)'
insecure=$(of_main)
change d 'fix: mend d (#4)'
failed=$(of_main)
echo "$failed" >"$CALLS.failed"
echo "$insecure security push failure" >"$CALLS.runs"
expect "a commit whose CI failed is refused" "$failed did not pass ci, Security and Cluster" "$(did start-release.sh --commit "$failed")"
expect "so is one that only failed Security" "$insecure did not pass ci, Security and Cluster" "$(did start-release.sh --commit "$insecure")"
for event in schedule workflow_dispatch; do
  printf '%s\n' "$insecure security push success" "$insecure cluster $event failure" "$insecure cluster $event success" >"$CALLS.runs"
  expect "so is one on which Cluster failed once ($event)" "$insecure did not pass ci, Security and Cluster" \
    "$(did start-release.sh --commit "$insecure")"
done
for question in check-runs actions/runs; do
  echo "$question" >"$CALLS.offline"
  expect "so is one about which GitHub does not answer ($question)" \
    "GitHub does not say what ran on $cut. Try again later" "$(did start-release.sh --commit "$cut")"
done
rm "$CALLS.offline"
beside=$(git commit-tree -p "$cut" -m 'fix: hide it' "$cut^{tree}")
expect "and one that is not on main" "$beside is not on main" "$(did start-release.sh --commit "$beside")"
expect "a version that is not under way cannot go on" "no release 0.3.0 is under way, but none" "$(did start-release.sh --version 0.3.0)"
expect "nothing of this made a branch or a candidate" "" "$(git ls-remote origin 'refs/heads/release/*' 'refs/tags/v0.3*')"

# The start of a release. Main has an open release pull request. Runs for a pull request or of others do not count.
printf '%s\n' "$cut security push success" "$cut cluster pull_request failure" "$cut nightly push failure" \
  "$insecure security push failure" >"$CALLS.runs"
echo 7 >"$CALLS.number"
survives "a start that fails anywhere is finished by the next run" start-release.sh --without-introduction
expect "the newest commit that passed everything becomes a candidate" "pr close 7;build v0.3.0-rc.1" "$(did start-release.sh)"
: >"$CALLS.number"
expect "its branch is cut there" "$cut" "$(of_branch 0.3.0)"
expect "the candidate is on top of it" "$cut" "$(git rev-parse v0.3.0-rc.1^)"
expect "it says that the introduction is missing" 1 "$(GITHUB_STEP_SUMMARY=$work/summary did start-release.sh --version 0.3.0 >/dev/null
  grep -c 'needs an introduction' "$work/summary")"
rm "$CALLS.failed" "$CALLS.runs"
expect "the release is under way" 0.3.0 "$(under_way)"
expect "a second one cannot start" "the release 0.3.0 is under way. Give its version to go on with it" "$(did start-release.sh)"
expect "nor go on" "no release 0.4.0 is under way, but 0.3.0" "$(did start-release.sh --version 0.4.0)"
expect "main makes no candidate" "0.3.0 is under way on a branch of its own. Start its next candidate there" "$(did start-candidate.sh)"
expect "and no release pull request" "" "$(did update-release.sh)"
echo 8 >"$CALLS.number"
expect "it closes an open one" "pr close 8" "$(did update-release.sh)"
: >"$CALLS.number"
of_old_way=$(scripts/commit-release.sh 0.3.0; git rev-parse HEAD; git checkout -q main)
expect "and pr-policy refuses it" "A release is under way on a branch of its own, so main makes none." "$(policy "$of_old_way" 'github-actions[bot]' automation/release)"

without_tag='main has 0.3.0 without a tag, while a release is under way on a branch of its own. Revert what brought it to main'
git push -q origin "$of_old_way:refs/heads/main"
git merge -q --ff-only "$of_old_way"
expect "if it is merged all the same, main makes nothing of it" \
  "$without_tag; 0.3.0 and no tag" \
  "$(did update-release.sh); $(git fetch -q origin; under_way) and $(git ls-remote origin refs/tags/v0.3.0 | grep . || echo no tag)"
git reset -q --hard HEAD^
git push -q --force origin main

# Going on after a try that stopped halfway.
echo 'in_progress Release v0.3.0-rc.1' >"$CALLS.building"
expect "a candidate that is being built is not started again" "" "$(did start-release.sh --version 0.3.0)"
echo 'completed Release v0.3.0-rc.1' >"$CALLS.building"
expect "one whose build failed is" "build v0.3.0-rc.1" "$(did start-release.sh --version 0.3.0)"
rm "$CALLS.building"
expect "one whose build never started is" "build v0.3.0-rc.1" "$(did start-release.sh --version 0.3.0)"
echo v0.3.0-rc.1 >>"$CALLS.published"
expect "one that is published is not" "" "$(did start-release.sh --version 0.3.0)"
git push -q origin :refs/tags/v0.3.0-rc.1
git tag --delete v0.3.0-rc.1 >/dev/null
sed -i '$d' "$CALLS.published"
expect "one that was never tagged is made" "build v0.3.0-rc.1" "$(did start-release.sh --version 0.3.0)"
expect "no number is left out" "v0.3.0-rc.1" "$(git tag --list 'v0.3.0*')"
echo v0.3.0-rc.1 >>"$CALLS.published"
expect "a commit cannot be given for a branch" "release/0.3.0 goes on from its newest commit, so leave the commit out" \
  "$(did start-release.sh --version 0.3.0 --commit "$cut")"

# What nobody reviewed on the branch stops everything, and does not run.
hide() { printf '#!/usr/bin/env bash\ntouch %q\n' "$work/ran" >scripts/next-version.sh; }
on_branch 0.3.0 'fix: hide it' 40 hide
hidden=$(of_branch 0.3.0)
refused="$hidden needs the title of exactly one commit that landed on main after release/0.3.0 was cut: fix: hide it"
expect "a hidden change makes no candidate" "$refused" "$(did start-release.sh --version 0.3.0)"
expect "and no release pull request" "$refused" "$(update_branch 0.3.0)"
expect "nothing of it ran" no "$([[ -e $work/ran ]] && echo yes || echo no)"
reset_branch 0.3.0 "$cut"

# A fix and the introduction are picked.
pick 0.3.0 "$insecure" 41
expect "a fix alone opens no release pull request" "" "$(update_branch 0.3.0)"
expect "an older commit of the branch does nothing" "" "$(did update-release-branch.sh 0.3.0 "$cut")"
of_branch 0.3.0 >"$CALLS.failed"
expect "the next candidate waits for CI of the branch" \
  "the check 'ci' of $(of_branch 0.3.0) has to pass first. It says: failure" "$(did start-release.sh --version 0.3.0)"
rm "$CALLS.failed"
expect "the next candidate has the fix" "build v0.3.0-rc.2" "$(did start-release.sh --version 0.3.0)"
expect "it is on top of it" "$(of_branch 0.3.0)" "$(git rev-parse v0.3.0-rc.2^)"
sed -i 's/^## \[Unreleased\]$/&\n\nThis release has b./' CHANGELOG.md
git add .
land 'docs: introduce 0.3.0 (#5)'
pick 0.3.0 "$(of_main)" 42
expect "the introduction opens it" "pr create --head automation/release-0.3.0 --base release/0.3.0" "$(update_branch 0.3.0)"
echo 9 >"$CALLS.open.automation-release-0.3.0"
expect "it is not made again without a change" "" "$(update_branch 0.3.0)"
proposed=$(git rev-parse origin/automation/release-0.3.0)
expect "it is on top of the branch" "$(of_branch 0.3.0)" "$(git rev-parse "$proposed^")"
expect "it has the introduction, the feature and the fix" "This release has b. - add b - mend c - mend g" \
  "$(git show "$proposed:CHANGELOG.md" | grep -oE '^This.*|^- (add b|mend .)' | paste -sd ' ')"
# What pr-policy says about a pick before it lands.
only_picks='Only an exact pick from main may land on a release branch, with the whole title that it has there, also the number: it'
more() { echo x >>c; git commit -q --all --message 'fix: hide it'; }
on_main=$(git show --no-patch --format=%s "$failed")
expect "a pick may land" pass "$(pick_policy 0.3.0 "$failed" "$on_main" true)"
expect "but not without the number in its title" \
  "$only_picks needs the title of exactly one commit that landed on main after release/0.3.0 was cut: ${on_main% (*}" \
  "$(pick_policy 0.3.0 "$failed" "${on_main% (*}" true)"
expect "and not with more in it" "$only_picks is not an exact pick of $(git rev-parse "$failed")" "$(pick_policy 0.3.0 "$failed" "$on_main" more)"
pick 0.3.0 "$failed" 43
survives "an update of the release pull request that fails anywhere is finished" update-release-branch.sh 0.3.0 "$(of_branch 0.3.0)"
expect "another pick updates it" "pr edit 9" "$(update_branch 0.3.0)"

# What pr-policy says about it.
proposed=$(git rev-parse origin/automation/release-0.3.0)
bot='github-actions[bot]'
base=$(of_branch 0.3.0)
by_policy() { policy "$1" "$2" "$3" "$4" "$base"; }
expect "it needs no issue" pass "$(by_policy "$proposed" "$bot" automation/release-0.3.0 release/0.3.0)"
expect "but not with an older version" "$(only_by propose-release.sh)" "$(by_policy "$proposed" "$bot" automation/release-0.2.0 release/0.2.0)"
expect "but only for its own branch" "$(only_ours automation/release-0.3.0)" "$(by_policy "$proposed" "$bot" automation/release-0.3.0 main)"
expect "and with its own version" "$(only_by propose-release.sh)" "$(by_policy "$proposed" "$bot" automation/release-0.4.0 release/0.4.0)"
expect "the one of main only for main" "$(only_ours automation/release)" "$(by_policy "$proposed" "$bot" automation/release release/0.3.0)"
expect "and from our workflows" "$(only_ours automation/release-0.3.0)" "$(by_policy "$proposed" somebody automation/release-0.3.0 release/0.3.0)"
alter() { # commit. Prints one that also changes a file.
  git checkout -q --detach "$1"
  echo x >>c
  git commit -q --all --amend --no-edit
  git rev-parse HEAD
  git checkout -q main
}
changed=$(alter "$proposed")
expect "and with nothing else" "$(only_by propose-release.sh)" "$(by_policy "$changed" "$bot" automation/release-0.3.0 release/0.3.0)"
expect "and on top of its branch" "$(only_by propose-release.sh)" "$(policy "$proposed" "$bot" automation/release-0.3.0 release/0.3.0 "$cut")"

# Main has another version, from a release pull request that was merged all the same.
another=$(sed 's/^## \[0\.2\.0\] - /## [0.4.0] - 2026-01-01\n\n&/' CHANGELOG.md >"$work/changed"; cp "$work/changed" CHANGELOG.md
  git commit -q --all --message 'chore: release 0.4.0 (#47)'; git rev-parse HEAD)
git push -q origin "$another:refs/heads/main"
expect "another version that main has is noticed at once" "${without_tag/0.3.0/0.4.0}" "$(did update-release.sh)"
git reset -q --hard HEAD^
git push -q --force origin main
git fetch -q origin

# The release is merged, built and published.
merge() { # version, title, number of the pull request, its commit
  on_branch "$1" "$2" "$3" git read-tree -u --reset "$4"
}
merge 0.3.0 'chore: release 0.3.0' 44 "$proposed"
release=$(of_branch 0.3.0)
expect "the commit before it does nothing any more" "" "$(did update-release-branch.sh 0.3.0 "$release^")"
before=$(of_main)
expect "nor one that is gone, because the branch was given up" "" "$(did update-release-branch.sh 0.3.0 "${release//[1-9a-f]/0}")"
on_top=$(git show "$before:CHANGELOG.md" | sed '0,/^## \[/s//## [0.3.0] - 2026-01-01\n\n&/' >CHANGELOG.md
  git commit -q --all --message 'chore: release 0.3.0 (#46)'; git rev-parse HEAD)
git push -q origin "$on_top:refs/heads/main"
expect "nor does one that main has already" \
  "$without_tag" "$(update_branch 0.3.0)"
expect "so it gets no tag" "" "$(git ls-remote origin refs/tags/v0.3.0)"
git reset -q --hard "$before"
git push -q --force origin main
git fetch -q origin
mv "$CALLS.pull.44" "$CALLS.pull.45"
echo '{}' >"$CALLS.pull.44"
expect "a release that no pull request brought gets no tag" \
  "$release did not come through a pull request into release/0.3.0" "$(update_branch 0.3.0)"
expect "really not" "" "$(git ls-remote origin refs/tags/v0.3.0)"
mv "$CALLS.pull.45" "$CALLS.pull.44"
survives "a release that fails anywhere is finished" update-release-branch.sh 0.3.0 "$release"
expect "the merged release is tagged and built" "build v0.3.0" "$(update_branch 0.3.0)"
expect "the tag is the merged commit" "$release" "$(git ls-remote origin refs/tags/v0.3.0 | cut -f 1)"
echo 'queued Release v0.3.0' >"$CALLS.building"
expect "its build is started once" "" "$(update_branch 0.3.0)"
rm "$CALLS.building"
expect "but again if it never started" "build v0.3.0" "$(update_branch 0.3.0)"
expect "it has no more candidates" "0.3.0 is merged, so it needs no more candidates" "$(did start-release.sh --version 0.3.0)"
expect "it does not come back to main before it is published" "" "$(did update-release.sh)"
echo v0.3.0 >>"$CALLS.published"
expect "after that, nothing of it is built" "" "$(update_branch 0.3.0)"
git update-ref -d refs/remotes/origin/release/0.3.0
expect "a release without its branch is under way until it is back" "0.3.0" "$(under_way)"
git fetch -q origin
change e 'feat: add e (#6)'

# The way back.
git checkout -q --detach origin/main^
expect "an older commit of main does not bring it back" "" "$(did update-release.sh)"
expect "the newest does" "pr create --head automation/back-0.3.0 --base main" "$(did update-release.sh)"
echo 10 >"$CALLS.open.automation-back-0.3.0"
expect "once" "" "$(did update-release.sh)"
change f 'docs: say f (#7)'
survives "a way back that fails anywhere is finished" update-release.sh
expect "and again after each change" "pr edit 10" "$(did update-release.sh)"
back=$(git rev-parse origin/automation/back-0.3.0)
expect "its pull request needs no issue" pass "$(policy "$back" "$bot" automation/back-0.3.0)"
expect "but only for main" "$(only_ours automation/back-0.3.0)" "$(policy "$back" "$bot" automation/back-0.3.0 release/0.3.0)"
expect "and with its own version" "$(only_by update-release.sh)" "$(policy "$back" "$bot" automation/back-0.4.0)"
expect "and from our workflows" "$(only_ours automation/back-0.3.0)" "$(policy "$back" somebody automation/back-0.3.0)"
changed=$(alter "$back")
expect "and with nothing else" "$(only_by update-release.sh)" "$(policy "$changed" "$bot" automation/back-0.3.0)"
expect "and on top of main" "$(only_by update-release.sh)" "$(policy "$back" "$bot" automation/back-0.3.0 main "$cut")"
git read-tree -u --reset "$back"
land 'chore: bring 0.3.0 back to main (#8)'
close_all
of_main >"$CALLS.failed"
expect "until CI passed on that, no other release can start" \
  "it, the newest commit that fits, lacks the changelog of 0.3.0. Wait until the checks have passed on a later one" \
  "$(did start-release.sh | sed 's/^[0-9a-f]*, /it, /')"
expect "the try leaves no branch" "" "$(git ls-remote origin refs/heads/release/0.4.0)"
rm "$CALLS.failed"
expect "it is no longer under way once it has landed" "" "$(under_way)"
survives "what follows on main is finished, wherever it fails" update-release.sh
# shellcheck disable=SC2016 # Git calls it with the name of a branch.
printf '#!/bin/sh\n[ "$1" != refs/heads/automation/back-0.3.0 ]\n' >"$work/origin/hooks/update"
chmod +x "$work/origin/hooks/update"
did update-release.sh >/dev/null
expect "its branch stays until all others are gone" "$release" "$(git ls-remote origin refs/heads/release/0.3.0 | cut -f 1)"
rm "$work/origin/hooks/update"
expect "main makes its own release pull request again" "pr create --head automation/release --base main" "$(did update-release.sh)"
expect "its branches are gone" "" "$(git ls-remote origin 'refs/heads/*0.3.0')"
expect "the tag is not" "$release" "$(git ls-remote origin refs/tags/v0.3.0 | cut -f 1)"
expect "what landed since the cut comes next" "add e" \
  "$(git show origin/automation/release:CHANGELOG.md | sed -n '/^## \[0.4.0\]/,/^## \[0.3.0\]/p' | grep -oE '(add|mend) .' | paste -sd ' ')"
expect "the release right after the fix of a vulnerability needs no introduction" \
  "build v0.4.0-rc.1;pr create --head automation/release-0.4.0 --base release/0.4.0" "$(did start-release.sh --without-introduction)"
echo 11 >"$CALLS.open.automation-release-0.4.0"
change h 'fix: mend h (#10)'
pick 0.4.0 "$(of_main)" 46
expect "its pull request follows the branch, also without one" "pr edit 11" "$(update_branch 0.4.0)"

for pid in "${trying[@]}"; do wait "$pid"; done
