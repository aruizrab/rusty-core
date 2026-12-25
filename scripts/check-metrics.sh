#!/usr/bin/env bash
# Record a run with traffic and have promtool, which is part of Prometheus, read its
# measurements. PROMTOOL names another one than that in the path. The directory of a recorded
# run can be named instead.
set -euo pipefail
cd "$(dirname "$0")/.."
promtool=${PROMTOOL:-promtool}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

run=${1:-$work/run}
[[ -n ${1:-} ]] || cargo run --quiet --locked -- sim scenarios/traffic.yaml "$run" >/dev/null
"$promtool" tsdb create-blocks-from openmetrics "$run/metrics.txt" "$work/database" >/dev/null
mkdir "$work/database/wal" # The next command wants it, although nothing is in it.

# Each value with its time, both written in the same way, in the same order.
values() { awk '!/^#/ { printf "%s %.0f %.3f\n", $1, $2, $3 }' "$1" | LC_ALL=C sort; }
"$promtool" tsdb dump-openmetrics "$work/database" >"$work/dumped"
values "$run/metrics.txt" >"$work/written"
values "$work/dumped" >"$work/read"
[[ -s $work/written ]] || { echo "error: the run has no measurements" >&2; exit 1; }
if ! diff "$work/written" "$work/read" >"$work/difference"; then
  echo "error: Prometheus reads (>) something else than what the run wrote (<):" >&2
  head "$work/difference" >&2
  exit 1
fi
echo "Prometheus reads all $(wc -l <"$work/written") values"
