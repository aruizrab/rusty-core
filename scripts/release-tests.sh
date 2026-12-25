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

# A gh that only notes what it is asked, and a cargo that only knows the version.
cat >"$work/bin/gh" <<'EOF'
#!/usr/bin/env bash
echo "$*" | sed -E 's/ --body-file [^ ]+//' >>"$CALLS"
case "$1 $2" in
  api*) echo success ;;
  'pr list') cat "$CALLS.number" ;;
esac
EOF
cat >"$work/bin/cargo" <<'EOF'
#!/usr/bin/env bash
sed -nE 's/^version = "(.*)"$/{"packages": [{"name": "rusty-core", "version": "\1"}]}/p' Cargo.toml
EOF
chmod +x "$work/bin/gh" "$work/bin/cargo"

package() { printf '[[package]]\nname = "%s"\nversion = "%s"\n' "$1" "$2"; }
printf '[workspace.package]\nversion = "0.2.0-dev"\n' >Cargo.toml
{ package rusty-core 0.2.0-dev; package rusty 0.2.0-dev; } >Cargo.lock
{ package rusty-core-types 0.2.0-dev; package rusty-core-fuzz 0.0.0; } >fuzz/Cargo.lock
printf '%s\n' '# Changelog' '' '## [Unreleased]' '' 'Text.' '' '[Unreleased]: https://example.com' >CHANGELOG.md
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
policy() { # head, author, branch
  if PR_TITLE='chore: release 0.2.0' PR_BODY='' PR_AUTHOR=$2 PR_BRANCH=$3 PR_IS_FORK=false \
    BASE_SHA=HEAD HEAD_SHA=$1 scripts/check-pull-request.sh >/dev/null 2>&1; then echo pass; else echo fail; fi
}
versions() { sed -n 's/^version = "\(.*\)"/\1/p' | paste -sd ' '; }

git add .
land 'docs: start'
: >"$CALLS.number"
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

### Features

- **amf:** add a ([#1](https://github.com/aruizrab/rusty-core/pull/1))

### Fixes

- mend b ([#2](https://github.com/aruizrab/rusty-core/pull/2))" "$(scripts/release-notes.sh 0.2.0 "$work/changelog")"
expect "it sets the version of our crates only" "0.2.0 0.2.0-dev 0.2.0 0.0.0" \
  "$({ git show "$release:Cargo.lock"; git show "$release:fuzz/Cargo.lock"; } | versions)"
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
expect "a change in it is noticed" fail "$(policy "$changed" 'github-actions[bot]' automation/release)"

expect "a candidate is tagged and built" "workflow run release.yml --ref v0.2.0-rc.1" \
  "$(run start-candidate.sh | tail -n 1)"
expect "candidates are numbered" "workflow run release.yml --ref v0.2.0-rc.2" "$(run start-candidate.sh | tail -n 1)"
expect "a candidate is what the scripts make" pass "$(prepared v0.2.0-rc.1)"
expect "a candidate knows its version" 0.2.0-rc.1 "$(git show v0.2.0-rc.1:Cargo.toml | versions)"
expect "a candidate leaves main alone" 0.2.0-dev "$(versions <Cargo.toml)"

git merge -q --squash "$release" >/dev/null
land 'chore: release 0.2.0 (#7)'
expect "a merged release is tagged and built" "workflow run release.yml --ref v0.2.0" \
  "$(run update-release.sh | tail -n 1)"
expect "its tag is on main" "$(git rev-parse HEAD)" "$(git rev-parse 'v0.2.0^{commit}')"
expect "it is not released twice" "" "$(run update-release.sh)"
expect "a candidate without changes is refused" failed "$(run start-candidate.sh)"
land 'fix: mend c (#8)'
expect "a fix is a patch" 0.2.1 "$(scripts/next-version.sh)"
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

- mend c ([#8](https://github.com/aruizrab/rusty-core/pull/8))" "$(scripts/release-notes.sh 0.3.0 CHANGELOG.md)"
git checkout -q -- .
git tag v1.0.0
land 'feat!: change f (#11)'
expect "a breaking change after 1.0 is a major version" 2.0.0 "$(scripts/next-version.sh)"
