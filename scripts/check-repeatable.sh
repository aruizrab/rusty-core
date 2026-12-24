#!/usr/bin/env bash
# Run a registration in three processes, one of them on wasm as in a browser, and
# compare every event and every file of the dataset. Needs Node.js and
# wasm-bindgen-test-runner, which comes with wasm-bindgen-cli in the version of
# wasm-bindgen in Cargo.lock.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export RUN_LOG=$work/run.log

run() { # What to call the run, option for cargo...
  local name=$1 output
  shift
  output=$(cargo test --locked -p rusty-core-dataset --test repeatable "$@" \
    a_registration_gives_the_same_bytes_again 2>&1) ||
    { echo "error: the $name run failed" >&2; echo "$output" >&2; exit 1; }
  # A filter that matches nothing is a success for cargo.
  grep -q '1 passed' <<<"$output" ||
    { echo "error: the $name run did not test anything" >&2; echo "$output" >&2; exit 1; }
}

run 'first native' # Writes the log.
[[ -s $RUN_LOG ]] || { echo 'error: the first run wrote no log' >&2; exit 1; }
run 'second native'
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
  run wasm --target wasm32-unknown-unknown

# The command records the same files as the test. sha256sum names those that differ.
cargo run --quiet --locked -- sim scenarios/one-registration.yaml "$work/dataset" >/dev/null
sed -n 's/^file \(.*\) sha256:\(.*\)$/\2  \1/p' "$RUN_LOG" >"$work/checksums"
(cd "$work/dataset" && sha256sum --check --strict --quiet "$work/checksums") ||
  { echo 'error: rusty-core sim records other files than the test' >&2; exit 1; }

# host.json says when and where the run took place, so the test does not have it.
diff <(cut -c 67- "$work/checksums" | sort) \
  <(find "$work/dataset" -type f ! -name host.json -printf '%P\n' | sort) ||
  { echo 'error: rusty-core sim records a file that the test does not, or the reverse' >&2; exit 1; }

echo "Two native runs, one on wasm and rusty-core sim are the same: $(tail -n 1 "$RUN_LOG")"
