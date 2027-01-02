# shellcheck shell=bash
# What scripts/release-tests.sh and scripts/release-branch-tests.sh share: a small repository in a temporary
# directory, with a local directory as its origin. Nothing reaches GitHub. They source this.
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

# Fails one request to GitHub, the one with the number in the file.
cat >"$work/bin/fail-once" <<'EOF'
#!/usr/bin/env bash
[[ -s $CALLS.fail ]] || exit 0
left=$(($(cat "$CALLS.fail") - 1))
if ((left)); then echo "$left" >"$CALLS.fail"; else : >"$CALLS.fail"; exit 1; fi
EOF
chmod +x "$work/bin/fail-once"

# A release has the date in its changelog, and midnight may come between two that have to be the same.
printf '#!/bin/sh\nexec "%s" --date=2026-01-01 "$@"\n' "$(command -v date)" >"$work/bin/date"
chmod +x "$work/bin/date"

# A gh that only notes what it is asked.
cat >"$work/bin/gh" <<'EOF'
#!/usr/bin/env bash
"${0%/*}/fail-once" || exit 1
echo "$*" | sed -E 's/ --body-file [^ ]+//' >>"$CALLS"
[[ ! -e $CALLS.offline || $* != *"$(cat "$CALLS.offline")"* ]] || exit 1
case "$1 $2" in
  'api '*/pulls/*) jq -r "$4" "$CALLS.pull.${2##*/}" ;;
  'api '*/check-runs*) if grep -qsF "$(cut -d / -f 5 <<<"$2")" "$CALLS.failed"; then echo failure; else echo success; fi ;;
  'pr list') # Each branch has a number of its own.
    head=$(sed -nE 's,.* --head ([^ ]+) .*,\1,p' <<<"$*")
    if [[ $head == automation/release ]]; then cat "$CALLS.number"; else cat "$CALLS.open.${head//\//-}" 2>/dev/null || true; fi ;;
  'api '*/release.yml/runs*) # The file has lines with a status and a title.
    { cat "$CALLS.building" 2>/dev/null || true; } |
      jq -Rn '{workflow_runs: [inputs | {status: split(" ")[0], display_title: sub("^[^ ]+ "; "")}]}' | jq -r "$4" ;;
  'api '*/actions/runs*) # The file has lines with a commit, a workflow, an event and a result.
    sha=$(sed -E 's/.*head_sha=([0-9a-f]+).*/\1/' <<<"$2") event=$(sed -nE 's/.*[?&]event=([a-z_]+).*/\1/p' <<<"$2")
    { cat "$CALLS.runs" 2>/dev/null || true; } | jq -Rrn --arg sha "$sha" --arg event "$event" '{workflow_runs: [inputs | split(" ")
      | select(.[0] == $sha and (.[2] == $event or $event == ""))
      | {path: ".github/workflows/\(.[1]).yml", event: .[2], status: "completed", conclusion: .[3]}]}' | jq -r "$4" ;;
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
run() { # script and its arguments, which leave main and all tags like the next run finds them
  : >"$CALLS"
  PATH=$work/bin:$PATH "scripts/$1" "${@:2}" >"$work/log" 2>&1 || echo failed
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
policy() { # head, author, branch, base, commit of the base, title, description. Prints why pr-policy refuses it, because any reason would do otherwise.
  if PR_TITLE=${6:-chore: release 0.2.0} PR_BODY=${7:-} PR_AUTHOR=$2 PR_BRANCH=$3 PR_IS_FORK=false PR_BASE=${4:-main} \
    BASE_SHA=${5:-main} HEAD_SHA=$1 PATH=$work/bin:$PATH scripts/check-pull-request.sh >"$work/log" 2>&1; then echo pass
  else sed -n 's/^::error:://p' "$work/log"; fi
}
only_by() { echo "Only scripts/$1 may write this pull request."; }
only_ours() { echo "Only our workflows may open a pull request from $1, and only into its own base."; }
versions() { sed -n 's/^version = "\(.*\)"/\1/p' | paste -sd ' '; }

