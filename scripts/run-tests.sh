#!/usr/bin/env bash
# Run all tests of the workspace in about half the time of `cargo test`, which starts one test program only when the
# one before it has ended, although most keep less than all processors busy. Here several run side by side, and the
# output of each comes when it has ended. Those of crates/native use real sockets, files and clocks, which others could
# disturb, so they run alone at the end. Needs jq.
# Usage: scripts/run-tests.sh
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export work

# Cargo itself says which programs it would run, and that each needs the directory of its package.
cargo test --workspace --all-features --locked --no-run --message-format=json >"$work/messages"
jq -r 'select(.reason == "compiler-artifact" and .profile.test and .executable != null)
  | [.executable, (.manifest_path | rtrimstr("/Cargo.toml")), .target.name] | @tsv' "$work/messages" >"$work/programs"
grep '/crates/native/' "$work/programs" >"$work/alone"
grep -v '/crates/native/' "$work/programs" >"$work/together"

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
touch "$work/failed"
tr '\t' '\n' <"$work/together" | xargs -d '\n' -n 3 -P "$side_by_side" bash -c 'run "$@"' -
tr '\t' '\n' <"$work/alone" | xargs -d '\n' -n 3 bash -c 'run "$@"' -
cargo test --workspace --all-features --locked --doc || echo "the examples in the documentation" >>"$work/failed"

echo
if [[ -s $work/failed ]]; then
  echo "error: these tests failed, see above:" >&2
  cat "$work/failed" >&2
  exit 1
fi
echo "All tests of $(wc -l <"$work/programs") programs passed."
