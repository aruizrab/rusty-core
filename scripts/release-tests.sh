#!/usr/bin/env bash
# Tests versions, changelogs and what the release workflows do, in a small repository in a
# temporary directory, with a local directory as its origin. Nothing reaches GitHub.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/main/fuzz"
cp -R scripts "$work/main/"
cd "$work/main"

# Nothing of the machine that runs this may matter, and no credentials may be used.
unset GH_TOKEN GITHUB_TOKEN
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=a GIT_AUTHOR_EMAIL=a@example.org
export GIT_COMMITTER_NAME=a GIT_COMMITTER_EMAIL=a@example.org
export GITHUB_REPOSITORY=o/r GITHUB_STEP_SUMMARY=/dev/null CALLS=$work/calls

expect() { # name, expected, actual
  if [[ $2 != "$3" ]]; then
    echo "FAIL $1: expected '$2', got '$3'" >&2
    exit 1
  fi
  echo "ok   $1"
}

# A gh that only notes what it is asked.
cat >"$work/bin/gh" <<'EOF'
#!/usr/bin/env bash
echo "$*" | sed -E 's/ --body-file [^ ]+//' >>"$CALLS"
case "$1 $2" in
  'api '*/pulls/*) jq -r "$4" "$CALLS.pull.${2##*/}" ;;
  'api '*/check-runs*) if grep -qsF "$(cut -d / -f 5 <<<"$2")" "$CALLS.failed"; then echo failure; else echo success; fi ;;
  'pr list') cat "$CALLS.number" ;;
  'release list') cat "$CALLS.published" ;;
  workflow*) [[ ! -e $CALLS.broken ]] ;;
esac
EOF
chmod +x "$work/bin/gh"

package() { printf '[[package]]\nname = "%s"\nversion = "%s"\n' "$1" "$2"; }
printf '[workspace.package]\nversion = "0.2.0-dev"\n' >Cargo.toml
{ package rusty-core 0.2.0-dev; package rusty 0.2.0-dev; } >Cargo.lock
{ package rusty-core-types 0.2.0-dev; package rusty-core-fuzz 0.0.0; } >fuzz/Cargo.lock
printf '%s\n' '# Changelog' '' '## [Unreleased]' '' 'Text.' '' '[Unreleased]: https://example.com' >CHANGELOG.md
# Entries in files of their own, one without an end of its last line.
mkdir changelog
echo 'How to write them.' >changelog/README.md
printf '%s\n' '- Entry of 10,' '  which goes on.' >changelog/10.md
printf '%s\n' '- Entry of 9.' '- Another.' | head -c -1 >changelog/9.md
# Pages that say how to get the newest release, and one link to another version that stays.
mkdir -p docs site deploy/batch
printf '%s\n' 'tag=v0.1.0 # That one.' '[a](https://github.com/aruizrab/rusty-core/blob/v0.1.0/docs/a.md)' \
  '[b](https://github.com/aruizrab/rusty-core/blob/v0.1.0/README.md)' >README.md
echo 'tag=v0.1.0-rc.3' >docs/quick-start.md
echo 'Pull ghcr.io/aruizrab/rusty-core:v0.1.0, or latest.' >docs/container.md
echo '<a href="https://github.com/aruizrab/rusty-core/blob/v0.1.0/docs/a.md">' >site/index.html
echo 'image: ghcr.io/aruizrab/rusty-core:v0.1.0' >deploy/batch/job.yaml
# What the skill for AI agents is made of.
mkdir -p docs skills scenarios crates/portable/control/proto/rusty_core/control/v1alpha1
touch LICENSE scenarios/a.yaml crates/portable/control/proto/rusty_core/control/v1alpha1/control.proto
printf '%s\n' '## Use it' '- [A](a.md)' '## Follow and change it' '- [B](b.md)' >docs/README.md
echo 'See [b](b.md#c), [this](README.md) and [that](https://example.org/b.md).' >docs/a.md
echo B >docs/b.md
echo 'For {version}.' >skills/rusty-core.md
git init -q --bare "$work/origin"
git init -q -b main
git remote add origin "$work/origin"

land() { # title
  git commit -q --allow-empty -m "$1"
  git push -q origin main
}
run() { # script, which leaves main and all tags like the next run finds them
  : >"$CALLS"
  PATH=$work/bin:$PATH "scripts/$1" >"$work/log" 2>&1 || echo failed
  git checkout -q main
  git fetch -q --tags origin
  cat "$CALLS"
}
prepared() { # commit
  if scripts/check-prepared.sh "$1" >/dev/null 2>&1; then echo pass; else echo fail; fi
}
released() { # tag, commit
  : >"$CALLS"
  if PATH=$work/bin:$PATH scripts/check-release.sh "$1" "$2" 2>"$work/log"; then echo pass; else sed 's/^error: //' "$work/log"; fi
}
policy() { # head, author, branch
  if PR_TITLE='chore: release 0.2.0' PR_BODY='' PR_AUTHOR=$2 PR_BRANCH=$3 PR_IS_FORK=false \
    BASE_SHA=main HEAD_SHA=$1 scripts/check-pull-request.sh >/dev/null 2>&1; then echo pass; else echo fail; fi
}
versions() { sed -n 's/^version = "\(.*\)"/\1/p' | paste -sd ' '; }

git add .
land 'docs: start'
touch "$CALLS.number" "$CALLS.published"
expect "a change that users do not notice is no release" "" "$(run update-release.sh)"
land 'feat(amf): add a (#1)'
land 'fix: mend b (#2)'
expect "the version that Cargo.toml chose counts" 0.2.0 "$(scripts/next-version.sh)"
expect "a release pull request is opened" "pr create --head automation/release --base main --title chore: release 0.2.0" \
  "$(run update-release.sh | tail -n 1)"
echo 7 >"$CALLS.number"
expect "it is updated after that" "pr edit 7 --title chore: release 0.2.0" "$(run update-release.sh | tail -n 1)"
git fetch -q origin
release=$(git rev-parse origin/automation/release)
git show "$release:CHANGELOG.md" >"$work/changelog"
expect "it has the text and the commits in the changelog" "Text.
- Entry of 9.
- Another.
- Entry of 10, which goes on.

### Features

- **amf:** add a ([#1](https://github.com/aruizrab/rusty-core/pull/1))

### Fixes

- mend b ([#2](https://github.com/aruizrab/rusty-core/pull/2))" "$(scripts/release-notes.sh 0.2.0 "$work/changelog")"
expect "it removes the files with entries" changelog/README.md "$(git ls-tree -r --name-only "$release" changelog/)"
expect "it sets the version of our crates only" "0.2.0 0.2.0-dev 0.2.0 0.0.0" \
  "$({ git show "$release:Cargo.lock"; git show "$release:fuzz/Cargo.lock"; } | versions)"
expect "it names itself where people learn how to get it" 'tag=v0.2.0 # That one.
[a](https://github.com/aruizrab/rusty-core/blob/v0.2.0/docs/a.md)
[b](https://github.com/aruizrab/rusty-core/blob/v0.1.0/README.md)
tag=v0.2.0
Pull ghcr.io/aruizrab/rusty-core:v0.2.0, or latest.
<a href="https://github.com/aruizrab/rusty-core/blob/v0.2.0/docs/a.md">
image: ghcr.io/aruizrab/rusty-core:v0.2.0' \
  "$(for file in README.md docs/quick-start.md docs/container.md site/index.html deploy/batch/job.yaml; do git show "$release:$file"; done)"
expect "it has the skill for its version" "For 0.2.0." "$(git show "$release:skills/rusty-core/SKILL.md")"
expect "with the pages for users only" "docs/README.md docs/a.md" \
  "$(git ls-tree -r --name-only "$release:skills/rusty-core/references" docs/ | paste -sd ' ')"
expect "whose links lead to them or to GitHub" \
  'See [b](https://github.com/aruizrab/rusty-core/blob/v0.2.0/docs/b.md#c), [this](README.md) and [that](https://example.org/b.md).' \
  "$(git show "$release:skills/rusty-core/references/docs/a.md")"
expect "it is what the scripts make" pass "$(prepared "$release")"
expect "another commit is not" fail "$(prepared HEAD)"
expect "it needs no issue" pass "$(policy "$release" 'github-actions[bot]' automation/release)"
expect "one of another author does" fail "$(policy "$release" alex automation/release)"
expect "one from another branch does" fail "$(policy "$release" 'github-actions[bot]' other)"
changed=$(
  git checkout -q "$release"
  echo '# more' >>Cargo.toml
  git commit -q --amend --all --no-edit
  git rev-parse HEAD
  git checkout -q main
)
expect "a change under it is noticed" fail "$(
  git checkout -q --detach
  git commit -q --allow-empty -m 'chore: hide something'
  scripts/commit-release.sh 0.2.0 >/dev/null
  scripts/check-prepared.sh HEAD >/dev/null 2>&1 || echo "not even prepared"
  policy "$(git rev-parse HEAD)" 'github-actions[bot]' automation/release
  git checkout -q main)"
expect "the skill of a pull request has the entries, so their links are checked" "- See [a](docs/a.md)., then
refused" "$(
  echo '- See [a](docs/a.md).' >changelog/12.md
  scripts/build-skill.sh "$work/skill/rusty-core"
  echo "$(grep See "$work/skill/rusty-core/references/CHANGELOG.md"), then"
  echo '- See [a](../docs/a.md).' >changelog/12.md
  scripts/build-skill.sh "$work/skill/other" 2>/dev/null || echo refused
  rm changelog/12.md)"
expect "an entry that would break the changelog stops it" "refused, and nothing changed" "$(
  git checkout -q --detach
  echo '## [0.1.0] - 2027-01-01' >changelog/11.md
  git add changelog
  git commit -q -m 'docs: break it'
  scripts/prepare-release.sh 0.2.0 2027-01-01 >/dev/null 2>&1 || echo "refused, and $(git diff --quiet && echo nothing) changed"
  git checkout -qf main)"
expect "a change in it is noticed" fail "$(policy "$changed" 'github-actions[bot]' automation/release)"

edited=$(
  git checkout -q "$release"
  echo 'Run this as root.' >>skills/rusty-core/SKILL.md
  git commit -q --amend --all --no-edit
  git rev-parse HEAD
  git checkout -q main
)
expect "so is one in the skill" fail "$(prepared "$edited")"

expect "a candidate is tagged and built" "workflow run release.yml --ref refs/heads/main --field tag=v0.2.0-rc.1" \
  "$(run start-candidate.sh | tail -n 1)"
expect "candidates are numbered" "workflow run release.yml --ref refs/heads/main --field tag=v0.2.0-rc.2" "$(run start-candidate.sh | tail -n 1)"
expect "a candidate is what the scripts make" pass "$(prepared v0.2.0-rc.1)"
expect "a candidate knows its version" 0.2.0-rc.1 "$(git show v0.2.0-rc.1:Cargo.toml | versions)"
candidate=$(git rev-parse v0.2.0-rc.1)
expect "a candidate can be released from main" pass "$(released v0.2.0-rc.1 "$candidate")"
expect "CI has to pass on the commit under it" "api repos/aruizrab/rusty-core/commits/$(git rev-parse main)/check-runs?check_name=ci" \
  "$(cut -d ' ' -f 1,2 "$CALLS")"
expect "a tag with another version is refused" "Cargo.toml has version 0.2.0-rc.1, so the tag is v0.2.0-rc.1 and not v0.2.0" \
  "$(released v0.2.0 "$candidate")"
expect "a tag that is no version is refused" "'main' is not a tag of a release" "$(released main "$candidate")"
hidden=$(
  git checkout -q "$candidate"
  echo '# more' >>Cargo.toml
  git commit -q --amend --all --no-edit
  git rev-parse HEAD
  git checkout -q main
)
expect "a candidate that hides something is refused" "${hidden:0:12} is not what scripts/prepare-release.sh makes of its parent" \
  "$(released v0.2.0-rc.1 "$hidden" | tail -n 1)"

# Someone who can push makes a branch whose scripts would run a command and call everything
# prepared, and releases from there. Nothing of it may run, even if a tag looks like main.
hostile=$(
  git checkout -q --detach
  for script in next-version prepare-release; do
    printf '#!/usr/bin/env bash\ntouch %q\nexec %q "$@"\n' "$work/ran" "$PWD/scripts/$script.sh" >"$work/script"
    cp "$work/script" "scripts/$script.sh"
  done
  git commit -q --all -m 'feat: hide something'
  sed -i 's/^version = .*/version = "0.2.0-rc.3"/' Cargo.toml
  echo '## [0.2.0-rc.3] - 2027-01-31' >>CHANGELOG.md
  git commit -q --all -m 'chore: release 0.2.0-rc.3'
  git rev-parse HEAD
  git checkout -q main
)
refused="$(git rev-parse "$hostile^") is not on main"
expect "a candidate from another branch is refused" "$refused" "$(released v0.2.0-rc.3 "$hostile")"
git tag origin/main "$hostile"
expect "a tag that looks like main does not help it" "$refused" "$(released v0.2.0-rc.3 "$hostile")"
git tag -d origin/main >/dev/null
expect "none of its code ran" no "$([[ -e $work/ran ]] && echo yes || echo no)"
expect "a candidate leaves main alone" 0.2.0-dev "$(versions <Cargo.toml)"

git merge -q --squash "$release" >/dev/null
land 'chore: release 0.2.0 (#7)'
touch "$CALLS.broken"
expect "a build that does not start is noticed" failed "$(run update-release.sh | head -n 1)"
rm "$CALLS.broken"
expect "a merged release is tagged, and built on the next try" "workflow run release.yml --ref refs/heads/main --field tag=v0.2.0" \
  "$(run update-release.sh | tail -n 1)"
expect "a merged release can be released from main" pass "$(released v0.2.0 'v0.2.0^{commit}')"
expect "after that, its candidates cannot" "v0.2.0 is released, so it needs no more candidates" "$(released v0.2.0-rc.1 "$candidate")"
expect "a changed one cannot" "$changed is not on main" "$(released v0.2.0 "$changed")"
echo v0.2.0 >"$CALLS.published"
expect "its tag is on main" "$(git rev-parse HEAD)" "$(git rev-parse 'v0.2.0^{commit}')"
expect "it is not released twice" "release list --exclude-drafts --limit 100 --json tagName --jq .[].tagName" \
  "$(run update-release.sh)"
expect "a candidate without changes is refused" failed "$(run start-candidate.sh)"
land 'Merge commit from fork'
expect "a merge from the private fork of an advisory is a patch" 0.2.1 "$(scripts/next-version.sh)"
land 'fix: mend c (#8)'
expect "a fix is a patch" 0.2.1 "$(scripts/next-version.sh)"
land 'revert: mend c (#12)'
expect "taking something back is a patch too" 0.2.1 "$(scripts/next-version.sh)"
land 'feat: add d (#9)'
expect "a feature is a minor version" 0.3.0 "$(scripts/next-version.sh)"
land 'refactor!: change e (#10)'
expect "a breaking change before 1.0 is one too" 0.3.0 "$(scripts/next-version.sh)"
scripts/prepare-release.sh 0.3.0 2027-01-31
expect "a release has only what is new" "### Breaking changes

- change e ([#10](https://github.com/aruizrab/rusty-core/pull/10))

### Features

- add d ([#9](https://github.com/aruizrab/rusty-core/pull/9))

### Fixes

- mend c ([#8](https://github.com/aruizrab/rusty-core/pull/8))
- close a vulnerability, see the [advisories](https://github.com/aruizrab/rusty-core/security/advisories)

### Reverted

- mend c ([#12](https://github.com/aruizrab/rusty-core/pull/12))" "$(scripts/release-notes.sh 0.3.0 CHANGELOG.md)"
git checkout -q -- .

# A release that is never published is taken back: first one that has a tag because only its
# build fails, then one without because its CI fails.
run update-release.sh >/dev/null
git merge -q --squash origin/automation/release >/dev/null
land 'chore: release 0.3.0 (#16)'
run update-release.sh >/dev/null
expect "a release whose build fails has a tag" "$(git rev-parse HEAD)" "$(git rev-parse 'v0.3.0^{commit}')"
git push -q origin :refs/tags/v0.3.0
git tag -d v0.3.0 >/dev/null
git revert --no-commit HEAD
land 'fix: mend i (#17)'
expect "after its tag is deleted, the version comes again" "pr edit 7 --title chore: release 0.3.0" \
  "$(run update-release.sh | tail -n 1)"
run update-release.sh >/dev/null
git merge -q --squash origin/automation/release >/dev/null
land 'chore: release 0.3.0 (#13)'
land 'fix: mend g (#14)'
expect "a release that was left out is noticed" failed "$(run update-release.sh)"
git revert --no-commit HEAD~
land 'fix: mend h (#15)'
expect "after it is taken back, the next one has everything" "pr edit 7 --title chore: release 0.3.0" \
  "$(run update-release.sh | tail -n 1)"
git fetch -q origin
git show origin/automation/release:CHANGELOG.md >"$work/changelog"
expect "with what was in it" "add d mend h mend g mend i mend c" "$(scripts/release-notes.sh 0.3.0 "$work/changelog" |
  sed -nE 's/^- ((add|mend) .) .*#(9|8|14|15|17)\].*/\1/p' | paste -sd ' ')"

# A release from a branch of its own, while main goes on.
git checkout -q main
sed -i 's/^## \[Unreleased\]$/&\n\nThis release has k./' CHANGELOG.md
echo '- Entry of 20.' >changelog/20.md
echo '- Entry of 19.' >changelog/19.md
git add .
land 'docs: introduce the next release'
git push -q origin main:refs/heads/release/0.3.0
before=$(git rev-parse HEAD)
change() { # file, title
  echo "$2" >>"$1"
  git add "$1"
  land "$2"
}
change later 'feat: add k (#20)'
skipped=$(git rev-parse HEAD)
change mended 'fix: mend l (#21)'
on_branch() { # commit under it, title, and a command that changes something
  git checkout -q --detach "$1"
  "${@:3}"
  git add .
  git commit -q --allow-empty -m "$2"
  git push -q --force origin HEAD:refs/heads/release/0.3.0
  git rev-parse HEAD
  git checkout -q main
}
merged() { # commit, the number of its pull request into the branch, and another answer of GitHub
  jq -n --arg commit "$1" '{merged: true, merge_commit_sha: $commit, base: {ref: "release/0.3.0"}}' | jq "${3:-.}" >"$CALLS.pull.$2"
}
prepare() { # commit, version
  git checkout -q --detach "$1"
  scripts/commit-release.sh "$2" >/dev/null
  git rev-parse HEAD
  git checkout -q main
}
candidate() { # commit under it, version
  released "v$2-rc.1" "$(prepare "$1" "$2-rc.1")" | tail -n 1
}
official() { # commit under it, version, and a command that changes something. Leaves the release in $work/release.
  git checkout -q --detach "$(prepare "$1" "$2")"
  "${@:3}"
  git add .
  git commit -q --amend -m "chore: release $2 (#28)"
  git rev-parse HEAD >"$work/release"
  git checkout -q main
  git push -q --force origin "$(<"$work/release"):refs/heads/release/$2"
  merged "$(<"$work/release")" 28 ".base.ref = \"release/$2\""
  released "v$2" "$(<"$work/release")" | tail -n 1
}
try_branch() { # commit under a candidate and under a release, which have to get the same answer
  local answer other
  answer=$(candidate "$1" 0.3.0)
  other=$(official "$1" 0.3.0)
  [[ $answer == "$other" ]] || answer="a candidate gets '$answer', and a release '$other'"
  echo "$answer"
}
mend() { echo 'fix: mend l (#21)' >>mended; }
pick=$(on_branch "$before" 'fix: mend l (#21) (#22)' mend)
merged "$pick" 22
git tag origin/main "$before"
git tag origin/release/0.3.0 "$before"
expect "what is on a release branch can be released, whatever tags there are" pass "$(try_branch "$pick")"
git tag --force origin/main "$pick" >/dev/null
expect "it lists a pick once, with the number of the original" "- mend l ([#21](https://github.com/aruizrab/rusty-core/pull/21))" \
  "$(git show "$(prepare "$pick" 0.3.0-rc.1):CHANGELOG.md" | grep 'mend l')"
git tag --delete origin/main origin/release/0.3.0 >/dev/null
echo "$pick" >"$CALLS.failed"
expect "a candidate needs a passed CI of the commit under it" \
  "the check 'ci' of $pick has to pass first. It says: failure" "$(candidate "$pick" 0.3.0)"
official "$pick" 0.3.0 true >/dev/null
cp "$work/release" "$CALLS.failed"
expect "a release needs one of its own" "the check 'ci' of $(<"$work/release") has to pass first. It says: failure" \
  "$(released v0.3.0 "$(<"$work/release")")"
rm "$CALLS.failed"
alone="$pick did not come through a pull request into release/0.3.0"
merged "$before" 22
expect "a pick from another pull request is refused" "$alone" "$(try_branch "$pick")"
merged "$pick" 22 '.base.ref = "other"'
expect "so is one that went into another branch" "$alone" "$(try_branch "$pick")"
merged "$pick" 22 '.merged = false'
expect "or that was never merged" "$alone" "$(try_branch "$pick")"
merged "$pick" 22
git push -q origin :refs/heads/release/0.3.0
git fetch -q --prune origin
expect "a pick needs its branch" "$pick is not on main" "$(candidate "$pick" 0.3.0)"
git push -q origin "$before:refs/heads/release/0.3.0"
expect "and has to be on it" "$pick is not on release/0.3.0" "$(candidate "$pick" 0.3.0)"

# What else someone who can push could put on a release branch, even with a pull request. None of it may run.
hide() {
  mend
  cp "$work/script" scripts/next-version.sh
}
bad() { # title, command
  local commit
  commit=$(on_branch "$before" "$1" "$2")
  merged "$commit" 22
  try_branch "$commit" | sed "s/$commit/it/"
}
needs='it needs the title of exactly one commit that landed on main after release/0.3.0 was cut'
expect "a pick that hides something is refused" "it is not an exact pick of $(git rev-parse main)" "$(bad 'fix: mend l (#21) (#22)' hide)"
expect "so is a pick without its change" "it is not an exact pick of $(git rev-parse main)" "$(bad 'fix: mend l (#21) (#22)' true)"
expect "a commit that never landed is refused" "$needs: fix: hide it" "$(bad 'fix: hide it (#22)' hide)"
expect "so is a pick under another title" "$needs: feat: mend l (#21)" "$(bad 'feat: mend l (#21) (#22)' mend)"
expect "and one of a commit from before the cut" "$needs: fix: mend h (#15)" "$(bad 'fix: mend h (#15) (#22)' true)"
merge=$(
  tree=$(on_branch "$before" 'fix: mend l (#21) (#22)' mend)
  git commit-tree -p "$before" -p "$skipped" -m 'fix: mend l (#21) (#22)' "$tree^{tree}"
)
git push -q --force origin "$merge:refs/heads/release/0.3.0"
merged "$merge" 22
expect "a merge on the branch is refused" "$merge needs exactly one parent" "$(try_branch "$merge")"
only_hide() { cp "$work/script" scripts/next-version.sh; }
hidden=$(on_branch "$before" 'fix: hide it (#31)' only_hide)
merged "$hidden" 31
pick=$(on_branch "$hidden" 'fix: mend l (#21) (#22)' mend)
merged "$pick" 22
expect "a bad commit under a good pick is refused" "$needs: fix: hide it" "$(try_branch "$pick" | sed "s/$hidden/it/")"
pick=$(on_branch "$before" 'fix: mend l (#21) (#22)' mend)
merged "$pick" 22
hidden=$(on_branch "$pick" 'fix: hide it (#31)' only_hide)
merged "$hidden" 31
expect "so is one on top of a good pick" "$needs: fix: hide it" "$(try_branch "$hidden" | sed "s/$hidden/it/")"
expect "a release that hides something is refused" "it is not what scripts/prepare-release.sh makes of its parent" \
  "$(official "$before" 0.3.0 only_hide | sed 's/^[0-9a-f]* /it /')"
expect "none of it ran" no "$([[ -e $work/ran ]] && echo yes || echo no)"

# Commits that could be taken for others: two with one title, one that came with a merge, and the fix of an advisory.
change twice 'fix: mend m (#24)'
change twice 'fix: mend m (#24)'
git checkout -q -b fork "$before"
git commit -q --allow-empty -m 'fix: mend n (#25)'
git checkout -q main
git merge -q --no-ff -m 'Merge commit from fork' fork
git push -q origin main
twice() { echo 'fix: mend m (#24)' >>twice; }
expect "a pick of one of two commits with its title is refused" "$needs: fix: mend m (#24)" "$(bad 'fix: mend m (#24) (#22)' twice)"
expect "so is one of a commit that came with a merge" "$needs: fix: mend n (#25)" "$(bad 'fix: mend n (#25) (#22)' true)"
expect "and the fix of an advisory" "it is the fix of an advisory, which needs a new branch" "$(bad 'Merge commit from fork (#22)' true)"
expect "a candidate of a commit that came with a merge is refused" "$(git rev-parse fork) is not on main" \
  "$(candidate fork 0.3.1)"
git push -q --force origin fork:refs/heads/release/0.3.0
forked=$(on_branch fork 'fix: mend l (#21) (#22)' mend)
merged "$forked" 22
expect "so is a release branch that was cut there" \
  "release/0.3.0 was cut at $(git rev-parse fork), which main never was at" "$(try_branch "$forked")"
change unnumbered 'fix: mend q'
unnumbered() { echo 'fix: mend q' >>unnumbered; }
expect "a pick of a commit without a number keeps its own" "- mend q ([#22](https://github.com/aruizrab/rusty-core/pull/22))" \
  "$(git show "$(prepare "$(on_branch "$before" 'fix: mend q (#22)' unnumbered)" 0.3.0-rc.1):CHANGELOG.md" | grep 'mend q')"
change mended 'fix: mend o (#12) (#26)'
by_hand() { echo 'fix: mend o (#12) (#26)' >>mended; }
expect "a pick whose conflict was solved by hand is refused" "it is no exact pick of $(git rev-parse main), which conflicts" \
  "$(bad 'fix: mend o (#12) (#26) (#22)' by_hand)"

pick=$(on_branch "$before" 'fix: mend l (#21) (#22)' mend)
merged "$pick" 22
second=$(on_branch "$pick" 'fix: mend o (#12) (#26) (#27)' by_hand)
merged "$second" 27
release=$(
  git checkout -q --detach "$(prepare "$second" 0.3.0)"
  git commit -q --amend -m 'chore: release 0.3.0 (#28)'
  git rev-parse HEAD
  git checkout -q main
)
merged "$release" 28
expect "a release that is not on its branch is refused, even if its parent is" "$release is not on release/0.3.0" \
  "$(released v0.3.0 "$release")"
git push -q origin "$release:refs/heads/release/0.3.0"
merged "$second" 28
expect "a release without a pull request is refused" "$release did not come through a pull request into release/0.3.0" \
  "$(released v0.3.0 "$release")"
merged "$release" 28
expect "a release from its branch is not" pass "$(released v0.3.0 "$release")"
git tag v0.3.0 "$release"
expect "it can be checked again once it has its tag" pass "$(released v0.3.0 "$release")"
expect "until it came back to main, main cannot be released" "$(git rev-parse main) was made before v0.3.0 came to main" \
  "$(released v0.4.0-rc.1 "$(prepare main 0.4.0-rc.1)" | sed "s/^[0-9a-f]*/$(git rev-parse main)/")"

# The way back of that release, after other changes landed.
expect_back() { # name, what it says instead of bringing it back
  expect "$1" "$2" "$(bring_back 0.3.0)"
}
bring_back() { # arguments. Prints a commit on top of main, or the last line of why there is none.
  if PATH=$work/bin:$PATH scripts/bring-back.sh "$@" >/dev/null 2>"$work/log"; then
    git add .
    git commit -q -m "chore: bring $1 back"
    git rev-parse HEAD
    git reset -q --hard origin/main
  else
    git reset -q --hard
    tail -n 1 "$work/log" | sed 's/^error: //'
  fi
}
brought_back() { # commit
  if PATH=$work/bin:$PATH scripts/check-brought-back.sh "$1" >/dev/null 2>"$work/log"; then echo pass; else
    sed -n '$s/^error: //p' "$work/log" | sed "s/^${1:0:12} /it /"
  fi
}
changed() { # commit to change, and a command that does
  git checkout -q --detach "$1"
  "${@:2}"
  git add .
  git commit -q --amend --no-edit
  git rev-parse HEAD
  git checkout -q main
}
git tag --delete v0.3.0 >/dev/null
git branch v0.3.0
expect_back "a version without a tag does not come back, even if a branch is called like it" "there is no tag v0.3.0"
git branch --quiet -D v0.3.0
official "$before" 0.3.0 only_hide >/dev/null
hidden=$(<"$work/release")
git tag v0.3.0 "$hidden"
expect_back "nor one that hides something" "${hidden:0:12} is not what scripts/prepare-release.sh makes of its parent"
expect "and nothing of it ran" no "$([[ -e $work/ran ]] && echo yes || echo no)"
git tag --force v0.3.0 "$release" >/dev/null
git push -q --force origin "$release:refs/heads/release/0.3.0"
merged "$release" 28
expect "nor a candidate" "'0.3.0-rc.1' is not the version of a release" "$(bring_back 0.3.0-rc.1)"
echo '- Entry of 50.' >changelog/50.md
sed -i 's/Entry of 9/Entry of nine/' CHANGELOG.md
git add .
land 'docs: tell more (#50)'
back=$(bring_back 0.3.0)
expect "a release comes back to main" pass "$(brought_back "$back")"
expect "with its section as it is in the tag, and the rest as it is on main" \
  "$(git show v0.3.0:CHANGELOG.md | sed 's/Entry of 9/Entry of nine/')" "$(git show "$back:CHANGELOG.md")"
expect "it has the text and the entries of the release" "This release has k. Entry of 19. Entry of 20. Entry of nine." \
  "$(git show "$back:CHANGELOG.md" | grep -oE 'This release.*|Entry of (19|20|50|nine)\.' | paste -sd ' ')"
expect "entries that landed meanwhile wait for the next one" "changelog/50.md changelog/README.md" \
  "$(git ls-tree -r --name-only "$back" changelog/ | paste -sd ' ')"
expect "it changes nothing else" "CHANGELOG.md Cargo.lock Cargo.toml README.md changelog deploy docs fuzz site skills" \
  "$(git diff --name-only main "$back" | cut -d / -f 1 | sort -u | LC_ALL=C sort | paste -sd ' ')"
expect "the version and the pages are those of the tag" "" \
  "$(git diff --name-only "$back" v0.3.0 -- Cargo.toml Cargo.lock fuzz README.md docs site deploy)"
expect "so is the skill" "$(git rev-parse v0.3.0:skills/rusty-core)" "$(git rev-parse "$back:skills/rusty-core")"
echo "$release" >"$CALLS.failed"
expect_back "CI has to have passed" "the check 'ci' of $release has to pass first. It says: failure"
expect "only pull requests cannot ask that" pass "$(brought_back "$back")"
rm "$CALLS.failed"
merged "$release" 28 '.merged = false'
expect "they ask the rest" "$release did not come through a pull request into release/0.3.0" "$(brought_back "$back")"
merged "$release" 28
differs="it is not what scripts/bring-back.sh makes of its parent"
expect "more than that is refused" "$differs" "$(brought_back "$(changed "$back" mend)")"
expect "also in the changelog" "$differs" "$(brought_back "$(changed "$back" sed -i 's/has k/has no k/' CHANGELOG.md)")"
expect "less is too" "$differs" "$(brought_back "$(changed "$back" git checkout -q main -- Cargo.toml)")"
expect "and what brings no version" "it has to add one version to the changelog, not: none" \
  "$(brought_back "$(changed "$back" git checkout -q main -- CHANGELOG.md)")"
expect "and a merge" "it needs exactly one parent" \
  "$(brought_back "$(git commit-tree -p main -p "$release" -m 'chore: bring 0.3.0 back' "$back^{tree}")")"

# What main changed meanwhile, and the release used.
on_main() { # a command that changes main for one try
  "$@"
  git add .
  git commit -q -m 'docs: change what was released'
  bring_back 0.3.0
  git reset -q --hard origin/main
}
expect "another text under Unreleased stops it" \
  "the text under Unreleased is not what v0.3.0 was made from. Move what is new into a file in changelog/" \
  "$(on_main sed -i 's/has k/has k and more/' CHANGELOG.md)"
expect "so does another entry that was released" \
  "changelog/20.md was changed after v0.3.0 was made from it. Take it back, and write what is new into another file" \
  "$(on_main sed -i 's/20/21/' changelog/20.md)"
expect "one that is gone does not" "chore: bring 0.3.0 back" "$(git show --no-patch --format=%s "$(on_main rm changelog/20.md)")"
expect "what the skill no longer has goes" "$(git rev-parse v0.3.0:skills/rusty-core)" \
  "$(git rev-parse "$(on_main touch skills/rusty-core/references/old.md):skills/rusty-core")"
versions_after() { # version that main chose
  local back
  back=$(on_main sed -i "s/^version = .*/version = \"$1\"/" Cargo.toml)
  echo "$(git show "$back:Cargo.toml" | versions) $(git show "$back:docs/quick-start.md")"
}
expect "a higher version that main chose stays" "1.0.0-dev tag=v0.3.0" "$(versions_after 1.0.0-dev)"
expect "the same one is done" "0.3.0 tag=v0.3.0" "$(versions_after 0.3.0-dev)"
git reset -q --hard "$back"
git commit -q --amend -m 'chore: bring 0.3.0 back (#23)'
git push -q origin main
back=$(git rev-parse HEAD)
expect_back "it comes back once" "the changelog already has 0.3.0"
expect "the next release knows the last one" 0.3.0 "$(scripts/release-commits.sh --last)"
git tag --delete v0.3.0 >/dev/null
expect "but not one without a tag" 0.2.0 "$(scripts/release-commits.sh --last)"
git tag v0.3.0 "$release"
expect "and has only what that one lacks" "fix	mend q
fix	close a vulnerability, see the [advisories](https://github.com/aruizrab/rusty-core/security/advisories)
fix	mend m (#24)
fix	mend m (#24)
feat	add k (#20)" "$(scripts/release-commits.sh)"
for make in candidate official; do
  expect "$make: an older main is refused" "v0.3.0 is not older than it" \
    "$("$make" "$skipped" 0.2.1 | sed -E 's/v0\.2\.1(-rc\.1)?$/it/')"
  expect "$make: also with a higher version, because it lacks what was picked" "it was made before v0.3.0 came to main" \
    "$("$make" "$skipped" 0.4.0 | sed 's/^[0-9a-f]* /it /')"
done
git tag v0.10.0
expect "it has to be newer than every release" "v0.10.0 is not older than v0.4.0-rc.1" "$(candidate main 0.4.0)"
git tag --delete v0.10.0 >/dev/null
git tag v0.2.5
expect "and to have every one in the changelog" "it was made before v0.2.5 came to main" \
  "$(candidate main 0.4.0 | sed 's/^[0-9a-f]* /it /')"
git tag --delete v0.2.5 >/dev/null
git checkout -q --detach "$skipped"
git cherry-pick -X theirs "$back" >/dev/null
git commit -q --amend -m 'chore: bring 0.3.0 back (#23) (#29)'
skipped=$(git rev-parse HEAD)
git push -q --force origin "$skipped:refs/heads/release/0.4.0"
git checkout -q main
merged "$skipped" 29 '.base.ref = "release/0.4.0"'
git tag origin/main "$skipped"
expect "also if only the way back is picked onto it" "it was made before v0.3.0 came to main" \
  "$(candidate "$skipped" 0.4.0 | sed 's/^[0-9a-f]* /it /')"
git tag --delete origin/main >/dev/null
land 'fix: mend p (#12) (#30)'
expect "a title on main keeps both of its numbers" "fix	mend p (#12) (#30)" "$(scripts/release-commits.sh | head -n 1)"
expect "main can be released again" pass "$(candidate main 0.4.0)"

git tag v1.0.0
land 'feat!: change f (#11)'
expect "a breaking change after 1.0 is a major version" 2.0.0 "$(scripts/next-version.sh)"

# A skopeo that knows one image in the registry, or fails as it is told.
cat >"$work/bin/skopeo" <<'EOF'
#!/usr/bin/env bash
case "$*" in
  'inspect --raw oci-archive:'*) echo new ;;
  'inspect --raw docker://r/i:v1') [[ ! -s $CALLS.error ]] || { cat "$CALLS.error" >&2; exit 1; }; cat "$CALLS.image" ;;
  copy*) echo "$*" >>"$CALLS" ;;
esac
EOF
chmod +x "$work/bin/skopeo"
upload() { # what the registry has, how it fails
  : >"$CALLS"
  echo "$1" >"$CALLS.image"
  printf %s "$2" >"$CALLS.error"
  PATH=$work/bin:$PATH scripts/push-image.sh image.tar r/i v1 2>"$work/log" || echo refused
  cat "$CALLS"
}
uploaded="sha256:$(echo new | sha256sum | cut -d ' ' -f 1)
copy --all --preserve-digests oci-archive:image.tar docker://r/i:v1"
expect "the image of a new version is uploaded" "$uploaded" "$(upload '' 'reading manifest v1 in r/i: manifest unknown')"
expect "also the first of all" "$uploaded" \
  "$(upload '' 'Requesting bearer token: invalid status code from registry 403 (Forbidden)')"
expect "in whichever way the registry says so" "$uploaded" "$(upload '' 'denied: permission_denied: read_package')"
expect "and the same one again" "$uploaded" "$(upload new '')"
expect "another image of a version is not" refused "$(upload old '')"
expect "nor one while the registry fails" refused "$(upload old 'received unexpected HTTP status: 500 Internal Server Error')"
