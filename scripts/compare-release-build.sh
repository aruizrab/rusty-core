#!/usr/bin/env bash
# Compare the static program that users download with one from a plain `cargo build`, and fail if it is much
# slower or larger. Its C library and its memory allocator are others, and docs/performance.md says
# what that costs. Prints a line of JSON for each. Needs Linux, musl-gcc, GNU time and jq.
#
#   compare-release-build.sh [rounds]
set -euo pipefail
cd "$(dirname "$0")/.."

rounds=${1:-6}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
target=$(uname -m)-unknown-linux-musl

cargo build --release --locked --package rusty-core >&2
cargo build --release --locked --package rusty-core --target "$target" >&2
declare -A programs=([source]=target/release/rusty-core [release]=target/$target/release/rusty-core)

# User packets of many sizes, phones that move and faults. They take most of the time of a usual run.
cat >"$work/scenario.yaml" <<'END'
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_macro, measure_every: 500ms}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 600, y: 0}}
phones: {}
groups:
  walkers:
    count: 400
    first_supi: imsi-999700000001001
    gnbs: [west, east]
    open_session_after: 500ms
    points: [{x: 50, y: 10}, {x: 550, y: 10}]
    mobility: {model: path, speed: 5m/s}
    traffic:
      data:
        every: {each_time: {from: 0s, to: 10s}}
        uplink: {packets: 5, octets: 200}
        downlink: {packets: 20, octets: 1200}
timeline:
  arrive: {at: 1s, who: walkers, do: register, over: 30s}
  lossy: {at: 60s, for: 20s, who: {interface: n2}, do: drop, chance: "2%"}
capture: {interfaces: []}
stop: {at: 90s}
END

# In turns, because the speed of a machine changes while others use it, too.
for ((round = 0; round < rounds; round++)); do
  for build in "${!programs[@]}"; do
    for runs in 1 4; do
      env time --format "$build $runs %U %S %M" --output "$work/times" --append \
        "${programs[$build]}" batch --seeds "1-$runs" --jobs "$runs" "$work/scenario.yaml" >/dev/null
    done
  done
done

# The fastest round is the one that others disturbed least.
jq --raw-input --slurp --compact-output '
  [split("\n")[] | select(. != "") | split(" ") | {build: .[0], runs: (.[1] | tonumber),
    seconds: ((.[2] | tonumber) + (.[3] | tonumber)), mebibytes: ((.[4] | tonumber) / 1024 | floor)}]
  | group_by(.build, .runs)[]
  | {build: .[0].build, runs: .[0].runs, seconds: (map(.seconds) | min), mebibytes: (map(.mebibytes) | max)}
' "$work/times" | tee "$work/results"

# When this was written, the release took 0.92 to 0.95 times the time, and 1.10 to 1.18 times the memory. Before
# issue 1089, it was up to 1.37 times and nearly twice.
jq --raw-output --slurp '
  group_by(.runs)[] | (.[] | select(.build == "source")) as $source | .[] | select(.build == "release") |
  (select(.seconds > 1.1 * $source.seconds) |
    "\(.runs) at once take \(.seconds) s, more than 1.1 times the \($source.seconds) s of a build from source"),
  (select(.mebibytes > 1.3 * $source.mebibytes) |
    "\(.runs) at once need \(.mebibytes) MiB, more than 1.3 times the \($source.mebibytes) MiB of a build from source")
' "$work/results" | sed 's/^/error: /' >"$work/errors"
cat "$work/errors" >&2
[[ ! -s $work/errors ]]
