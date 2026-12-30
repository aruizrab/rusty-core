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
other=
trap 'if [[ $other ]]; then pkill --parent "$other" || true; fi; rm -rf "$work"' EXIT

cargo build --release --locked --example measure >&2
measure=target/release/examples/measure

# One after the other, so that they do not slow each other down.
"$measure" phones "$phones" >"$work/phones"
"$measure" phones "$phones" "$work/dataset" >"$work/recorded"
"$measure" messages "$phones" >"$work/messages"
"$measure" scheduler "$phones" >"$work/scheduler"
"$measure" traffic 1000 "$work/packets" >"$work/traffic"

# Times depend on the machine and on what else it does. How many instructions a run takes does
# not, so this finds more work for each phone. It does not see waiting for memory or the disk, or
# what only many phones make slower. Valgrind needs 50 times as long, so there are
# fewer phones. The limits below are for these numbers of them.
counted=1000
counted_traffic=100
count() { # name, arguments of measure
  valgrind --tool=callgrind --callgrind-out-file="$work/$1.callgrind" --log-file="$work/$1.valgrind" \
    "$measure" "${@:2}" "$work/$1.dataset" >"$work/$1.json" || { cat "$work/$1.valgrind" >&2; return 1; }
  sed -n 's/^totals: //p' "$work/$1.callgrind" >"$work/$1.instructions"
  grep --quiet --extended-regexp '^[1-9][0-9]*$' "$work/$1.instructions" ||
    { echo "error: valgrind counted nothing" >&2; return 1; }
}
# Other programs that run do not change these numbers, so both at once.
count phones phones "$counted" &
other=$!
count traffic traffic "$counted_traffic"
wait "$other"
other=

jq --null-input --compact-output \
  --arg commit "$(git rev-parse HEAD)" \
  --arg date "$(git show --no-patch --format=%cI HEAD)" \
  --arg processor "$(sed -n 's/^model name\s*: //p' /proc/cpuinfo | head -n 1)" \
  --argjson instructions "$(($(<"$work/phones.instructions") / counted))" \
  --argjson traffic_instructions "$(($(<"$work/traffic.instructions") / $(jq .packets "$work/traffic.json")))" \
  --slurpfile phones "$work/phones" --slurpfile recorded "$work/recorded" \
  --slurpfile messages "$work/messages" --slurpfile scheduler "$work/scheduler" \
  --slurpfile traffic "$work/traffic" \
  '{$commit, $date, $processor, phones: $phones[0],
    recorded: ($recorded[0] + {instructions_per_phone: $instructions}),
    messages: $messages[0], scheduler: $scheduler[0],
    traffic: ($traffic[0] + {instructions_per_packet: $traffic_instructions})}' | tee "$work/results"
cat "$work/results" >&2

# The targets are the limits of the times and the memory, recorded or not: 60 s are 600
# microseconds and 1 GiB is 10.48 KiB for each of 100,000 phones. The instructions, the
# messages and the memory with traffic have limits a little above what they were when we set
# them. Lower those when they improve.
jq --raw-output '
  [ (select(.phones.microseconds_per_phone > 600) |
      "a phone takes \(.phones.microseconds_per_phone) microseconds, more than 600"),
    (select(.phones.kibibytes_per_phone > 10.48) |
      "a phone needs \(.phones.kibibytes_per_phone) KiB, more than 10.48"),
    (select(.recorded.instructions_per_phone > 5100000) |
      "a recorded phone takes \(.recorded.instructions_per_phone) instructions, more than 5100000"),
    (select(.recorded.microseconds_per_phone > 600) |
      "a recorded phone takes \(.recorded.microseconds_per_phone) microseconds, more than 600"),
    (select(.recorded.kibibytes_per_phone > 10.48) |
      "a recorded phone needs \(.recorded.kibibytes_per_phone) KiB, more than 10.48"),
    (select(.messages.messages_per_phone > 48) |
      "a phone needs \(.messages.messages_per_phone) messages, more than 48"),
    (select(.scheduler.inputs_per_second < 2000000) |
      "the scheduler delivers \(.scheduler.inputs_per_second) inputs per second, fewer than 2000000"),
    (select(.traffic.instructions_per_packet > 148000) |
      "a recorded packet takes \(.traffic.instructions_per_packet) instructions, more than 148000"),
    (select(.traffic.mebibytes_at_peak > 60) |
      "1,000 recorded phones with traffic need \(.traffic.mebibytes_at_peak) MiB, more than 60")
  ][] | "error: " + .' "$work/results" >"$work/errors"
cat "$work/errors" >&2
[[ ! -s $work/errors ]]
