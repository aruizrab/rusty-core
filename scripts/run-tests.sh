#!/usr/bin/env bash
# Run the tests, by default all of the workspace, in about half the time of `cargo test`. That starts one test program
# only when the one before it has ended, although most keep less than all processors busy. Here several run side by
# side, and the output of each comes when it has ended. Those of crates/native use real sockets, files and clocks,
# which others could disturb, so they run alone at the end. Needs Linux and jq.
# Usage: scripts/run-tests.sh [which packages, as options of cargo test]
set -euo pipefail
cd "$(dirname "$0")/.."

(($# > 0)) || set -- --workspace
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export work

# Cargo itself says which programs it would run, and that each needs the directory of its package.
cargo test "$@" --all-features --locked --no-run --message-format=json-render-diagnostics >"$work/messages"
jq -r 'select(.reason == "compiler-artifact" and .profile.test and .executable != null)
  | [.executable, (.manifest_path | rtrimstr("/Cargo.toml")), .target.name] | @tsv' "$work/messages" >"$work/programs"
awk -v work="$work" '{ print >(work (/\/crates\/native\// ? "/alone" : "/together")) }' "$work/programs"

run() { # program, its directory, its name
  local output began=$SECONDS status=0
  output=$(mktemp -p "$work")
  (cd "$2" && "$1") >"$output" 2>&1 || status=$?
  exec 9>>"$work/lock"
  flock 9 # So that two that end at once do not mix their lines.
  echo
  echo "$3 in ${2#"$PWD"/}, $((SECONDS - began)) s"
  cat "$output"
  ((status == 0)) || { echo "$3 in ${2#"$PWD"/} (exit code $status)" >>"$work/failed"; }
}
export -f run

side_by_side=$(($(nproc) > 2 ? $(nproc) - 1 : 1))
touch "$work/failed" "$work/alone" "$work/together"
tr '\t' '\n' <"$work/together" | xargs -r -d '\n' -n 3 -P "$side_by_side" bash -c 'run "$@"' -
tr '\t' '\n' <"$work/alone" | xargs -r -d '\n' -n 3 bash -c 'run "$@"' -
# Cargo fails if none of the packages has a library, and so no examples.
library=$(jq -s 'map(select(.reason == "compiler-artifact"))
  | (map(select(.profile.test).package_id) | unique) as $tested
  | any(.[]; .target.doctest and IN(.package_id; $tested[]))' "$work/messages")
if [[ $library != false ]]; then
  cargo test "$@" --all-features --locked --doc || echo "the examples in the documentation" >>"$work/failed"
fi

echo
if [[ -s $work/failed ]]; then
  echo "error: these tests failed, see above:" >&2
  cat "$work/failed" >&2
  exit 1
fi
echo "All tests of $(wc -l <"$work/programs") programs passed."
