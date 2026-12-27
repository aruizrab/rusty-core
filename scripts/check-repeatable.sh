#!/usr/bin/env bash
# Run a ping through the core in three processes, one of them on wasm as in a browser, and
# compare every event and every file of the dataset. Then compare the radio model, which is the
# only part that uses fractions, on both platforms. Needs Node.js and
# wasm-bindgen-test-runner, which comes with wasm-bindgen-cli in the version of
# wasm-bindgen in Cargo.lock.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export RUN_LOG=$work/run.log

run() { # What to call the run, file of the test, its name, option for cargo...
  local name=$1 file=$2 test=$3 output
  shift 3
  output=$(cargo test --locked -p rusty-core-dataset --test "$file" "$@" "$test" 2>&1) ||
    { echo "error: the $name run failed" >&2; echo "$output" >&2; exit 1; }
  # A filter that matches nothing is a success for cargo.
  grep -q '1 passed' <<<"$output" ||
    { echo "error: the $name run did not test anything" >&2; echo "$output" >&2; exit 1; }
}

ping=(repeatable a_ping_gives_the_same_bytes_again)
radio=(radio the_radio_model_gives_the_same_levels)
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner

run 'first native' "${ping[@]}" # Writes the log.
[[ -s $RUN_LOG ]] || { echo 'error: the first run wrote no log' >&2; exit 1; }
run 'second native' "${ping[@]}"
run wasm "${ping[@]}" --target wasm32-unknown-unknown
run 'native radio' "${radio[@]}"
run 'wasm radio' "${radio[@]}" --target wasm32-unknown-unknown

# The command records the same files as the test. sha256sum names those that differ.
sed 's/^capture:$/&\n  tables: [parquet, jsonl]/' scenarios/one-ping.yaml >"$work/both.yaml" # As the test does.
cargo run --quiet --locked -- sim "$work/both.yaml" "$work/dataset" >/dev/null
sed -n 's/^file \(.*\) sha256:\(.*\)$/\2  \1/p' "$RUN_LOG" >"$work/checksums"
(cd "$work/dataset" && sha256sum --check --strict --quiet "$work/checksums") ||
  { echo 'error: rusty-core sim records other files than the test' >&2; exit 1; }

# host.json says when and where the run took place, so the test does not have it.
diff <(cut -c 67- "$work/checksums" | sort) \
  <(find "$work/dataset" -type f ! -name host.json -printf '%P\n' | sort) ||
  { echo 'error: rusty-core sim records a file that the test does not, or the reverse' >&2; exit 1; }

echo "Two native runs, one on wasm and rusty-core sim are the same: $(tail -n 1 "$RUN_LOG")"
