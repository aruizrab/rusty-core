#!/usr/bin/env bash
# Measure the scenario of the scale target, print one line of JSON with the results, and
# fail if it got much worse. docs/performance.md explains the numbers. Needs Linux, jq and
# valgrind.
#
#   measure-scale.sh [phones]
set -euo pipefail
cd "$(dirname "$0")/.."

phones=${1:-100000}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cargo build --release --locked --example measure >&2
measure=target/release/examples/measure

# A run on a shared machine can take half as long again as an equal one before it, but never less
# time than the work needs. So one that misses the target of 600 microseconds gets two more tries,
# and the fastest counts.
#
#   run_phones <result> [directory]
run_phones() {
  local result=$1
  shift
  for _ in 1 2 3; do
    rm -rf "$@"
    "$measure" phones "$phones" "$@" >"$work/try"
    cat "$work/try" >&2
    cat "$work/try" >>"$work/tries"
    jq --exit-status '.microseconds_per_phone <= 600' "$work/try" >/dev/null && break
  done
  jq --slurp 'min_by(.microseconds_per_phone)' "$work/tries" >"$result"
  rm "$work/tries"
}

# One after the other, so that they do not slow each other down.
run_phones "$work/phones"
run_phones "$work/recorded" "$work/dataset"
"$measure" messages "$phones" >"$work/messages"
"$measure" scheduler "$phones" >"$work/scheduler"

# Times depend on the machine and on what else it does. How many instructions a run takes does
# not, so this finds more work for each phone. It does not see waiting for memory or the disk, or
# what only many phones make slower. Valgrind needs 50 times as long, so there are
# fewer phones. The limit below is for this number of them.
counted=1000
valgrind --tool=callgrind --callgrind-out-file="$work/callgrind" --log-file="$work/valgrind" \
  "$measure" phones "$counted" "$work/counted" >/dev/null || { cat "$work/valgrind" >&2; exit 1; }
instructions=$(sed -n 's/^totals: //p' "$work/callgrind")
[[ $instructions =~ ^[1-9][0-9]*$ ]] || { echo "error: valgrind counted nothing" >&2; exit 1; }

jq --null-input --compact-output \
  --arg commit "$(git rev-parse HEAD)" \
  --arg date "$(git show --no-patch --format=%cI HEAD)" \
  --arg processor "$(sed -n 's/^model name\s*: //p' /proc/cpuinfo | head -n 1)" \
  --argjson instructions "$((instructions / counted))" \
  --slurpfile phones "$work/phones" --slurpfile recorded "$work/recorded" \
  --slurpfile messages "$work/messages" --slurpfile scheduler "$work/scheduler" \
  '{$commit, $date, $processor, phones: $phones[0],
    recorded: ($recorded[0] + {instructions_per_phone: $instructions}),
    messages: $messages[0], scheduler: $scheduler[0]}' | tee "$work/results"
cat "$work/results" >&2

# The targets are the limits of the times and the memory, recorded or not: 60 s are 600
# microseconds and 1 GiB is 10.48 KiB for each of 100,000 phones. The instructions and the
# messages have limits a little above what they were when we set them. Lower those when they
# improve.
jq --raw-output '
  [ (select(.phones.microseconds_per_phone > 600) |
      "a phone takes \(.phones.microseconds_per_phone) microseconds, more than 600"),
    (select(.phones.kibibytes_per_phone > 10.48) |
      "a phone needs \(.phones.kibibytes_per_phone) KiB, more than 10.48"),
    (select(.recorded.instructions_per_phone > 5900000) |
      "a recorded phone takes \(.recorded.instructions_per_phone) instructions, more than 5900000"),
    (select(.recorded.microseconds_per_phone > 600) |
      "a recorded phone takes \(.recorded.microseconds_per_phone) microseconds, more than 600"),
    (select(.recorded.kibibytes_per_phone > 10.48) |
      "a recorded phone needs \(.recorded.kibibytes_per_phone) KiB, more than 10.48"),
    (select(.messages.messages_per_phone > 48) |
      "a phone needs \(.messages.messages_per_phone) messages, more than 48"),
    (select(.scheduler.inputs_per_second < 2000000) |
      "the scheduler delivers \(.scheduler.inputs_per_second) inputs per second, fewer than 2000000")
  ][] | "error: " + .' "$work/results" >"$work/errors"
cat "$work/errors" >&2
[[ ! -s $work/errors ]]
