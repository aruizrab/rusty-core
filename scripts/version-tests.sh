#!/usr/bin/env bash
# Tests what a build says about its commit, by running the build script in small repositories.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
rustc --edition 2024 -o "$work/build" crates/portable/dataset/build.rs

# Nothing of the machine that runs this may matter.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=a GIT_AUTHOR_EMAIL=a@example.org
export GIT_COMMITTER_NAME=a GIT_COMMITTER_EMAIL=a@example.org
# In a hook, these are about the repository that the hook is for, which must not change.
mapfile -t variables < <(git rev-parse --local-env-vars)
unset "${variables[@]}"

expect() { # name, expected version, directory
  local found
  found=$(cd "$3/crates/portable/dataset" && CARGO_PKG_VERSION=1.2.3 "$work/build" |
    sed -n 's/^cargo:rustc-env=RUSTY_CORE_VERSION=//p')
  if [[ $found != "$2" ]]; then
    echo "FAIL $1: expected '$2', got '$found'" >&2
    exit 1
  fi
  echo "ok   $1"
}

repo=$work/repo
mkdir -p "$repo/crates/portable/dataset"
touch "$repo/crates/code.rs" "$repo/README.md" "$repo/Cargo.toml" "$repo/Cargo.lock"
expect "a build without a repository has only a version" 1.2.3 "$repo"

git -C "$repo" init --quiet
expect "neither does one without a commit" 1.2.3 "$repo"

git -C "$repo" add .
git -C "$repo" commit --quiet --message one
commit=$(git -C "$repo" rev-parse HEAD)
version=1.2.3+${commit:0:12}
expect "a build names its commit" "$version" "$repo"

echo text >"$repo/README.md"
expect "a text is not part of the program" "$version" "$repo"
echo code >"$repo/crates/code.rs"
expect "a changed file is noticed" "$version.modified" "$repo"
git -C "$repo" checkout --quiet crates/code.rs
touch "$repo/crates/new.rs"
expect "a new file is noticed" "$version.modified" "$repo"
git -C "$repo" config status.showUntrackedFiles no
expect "a new file is noticed also if the user hides them" "$version.modified" "$repo"
rm "$repo/crates/new.rs"

git -C "$repo" worktree add --quiet "$work/tree"
mkdir -p "$work/tree/crates/portable/dataset"
expect "a second working tree works too" "$version" "$work/tree"

mkdir -p "$repo/copy/crates/portable/dataset"
expect "a copy inside another repository does not name that one" 1.2.3 "$repo/copy"

mkdir -p "$work/archive/crates/portable/dataset"
GIT_DIR=$repo/.git GIT_WORK_TREE=$work/archive \
  expect "nor does a build inside a hook of another one" 1.2.3 "$work/archive"
GIT_WORK_TREE=$work/archive expect "nor does the working tree of a hook" "$version" "$repo"
GIT_INDEX_FILE=$work/none expect "what a hook commits does not matter" "$version" "$repo"

# Cargo has to notice when it needs to run the script again.
project=$work/project
package=$project/crates/portable/dataset
mkdir -p "$package/src"
cp crates/portable/dataset/build.rs "$package"
echo 'fn main() { println!("{}", env!("RUSTY_CORE_VERSION")); }' >"$package/src/main.rs"
printf '%s\n' '[package]' 'name = "try"' 'version = "1.2.3"' 'edition = "2024"' '[workspace]' \
  >"$package/Cargo.toml"
touch "$project/Cargo.toml"
echo /crates/portable/dataset/Cargo.lock >"$project/.gitignore"

commit_all() {
  git -C "$project" add .
  git -C "$project" commit --quiet --message "$1"
}
expect_built() { # name, end of the version
  local found commit
  found=$(cargo run --quiet --offline --manifest-path "$package/Cargo.toml" --target-dir "$work/target")
  commit=$(git -C "$project" rev-parse HEAD)
  if [[ $found != "1.2.3+${commit:0:12}$2" ]]; then
    echo "FAIL $1: found '$found' for the commit $commit" >&2
    exit 1
  fi
  echo "ok   $1"
}
git -C "$project" init --quiet
commit_all one
expect_built "a program names its commit" ""
echo text >"$project/README.md"
commit_all two
expect_built "the next build names the next commit" ""
git -C "$project" config core.logAllRefUpdates false
rm -r "$project/.git/logs"
git -C "$project" pack-refs --all
expect_built "nor does it need the log of Git" ""
git -C "$project" reset --quiet --soft HEAD~
expect_built "the next build notices another commit for the same files" ""
git -C "$project" reset --quiet --hard
expect_built "a build of the commit is clean again" ""
echo '// More.' >>"$package/src/main.rs"
expect_built "the next build notices a change" .modified
git -C "$project" add .
git -C "$project" restore --source HEAD --worktree .
expect_built "a staged change counts too" .modified
git -C "$project" restore --staged .
expect_built "the next build notices that it is not staged any more" ""
echo more >"$project/README.md"
commit_all three
git -C "$project" checkout --quiet --detach
expect_built "a program names a commit without a branch" ""
git -C "$project" reset --quiet --soft HEAD~
expect_built "the next build notices another commit without a branch" ""

# Git 2.45 and later can keep branches in another format, where the files above never change.
if git init --quiet --ref-format=reftable "$work/other" 2>/dev/null; then
  rm -r "$project/.git"
  mv "$work/other/.git" "$project"
  commit_all one
  echo more >>"$project/README.md"
  commit_all two
  expect_built "a program names its commit with branches in a reftable" ""
  git -C "$project" reset --quiet --soft HEAD~
  expect_built "the next build notices another commit in a reftable" ""

  commit_all two
  main=$project
  project=$work/linked
  package=$project/crates/portable/dataset
  git -C "$main" worktree add --quiet -b linked "$project"
  expect_built "a second working tree does too" ""
  git -C "$main" update-ref refs/heads/linked linked~
  expect_built "it notices that its branch moves from elsewhere" ""
else
  echo "skip branches in a reftable, which $(git --version) does not know"
fi
