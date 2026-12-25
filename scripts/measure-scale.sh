#!/usr/bin/env bash
# Measure the scenario of the scale target, print one line of JSON with the results, and
# fail if it got much worse. docs/performance.md explains the numbers. Needs Linux and jq.
#
#   measure-scale.sh [phones]
set -euo pipefail
cd "$(dirname "$0")/.."

phones=${1:-100000}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cargo build --release --locked --example measure >&2
measure=target/release/examples/measure

# One after the other, so that they do not slow each other down.
"$measure" phones "$phones" >"$work/phones"
"$measure" phones "$phones" "$work/dataset" >"$work/recorded"
"$measure" messages "$phones" >"$work/messages"
"$measure" scheduler "$phones" >"$work/scheduler"

jq --null-input --compact-output \
  --arg commit "$(git rev-parse HEAD)" \
  --arg date "$(git show --no-patch --format=%cI HEAD)" \
  --arg processor "$(sed -n 's/^model name\s*: //p' /proc/cpuinfo | head -n 1)" \
  --slurpfile phones "$work/phones" --slurpfile recorded "$work/recorded" \
  --slurpfile messages "$work/messages" --slurpfile scheduler "$work/scheduler" \
  '{$commit, $date, $processor, phones: $phones[0], recorded: $recorded[0],
    messages: $messages[0], scheduler: $scheduler[0]}' | tee "$work/results"

# Where there is a target, it is the limit: 1 GiB is 10.48 KiB for each of 100,000 phones. The
# memory of a recorded run and the messages have limits a little above what they were when we
# set them. Lower those when they improve.
jq --raw-output '
  [ (select(.phones.microseconds_per_phone > 600) |
      "a phone takes \(.phones.microseconds_per_phone) microseconds, more than 600"),
    (select(.phones.kibibytes_per_phone > 10.48) |
      "a phone needs \(.phones.kibibytes_per_phone) KiB, more than 10.48"),
    (select(.recorded.microseconds_per_phone > 600) |
      "a recorded phone takes \(.recorded.microseconds_per_phone) microseconds, more than 600"),
    (select(.recorded.kibibytes_per_phone > 11.5) |
      "a recorded phone needs \(.recorded.kibibytes_per_phone) KiB, more than 11.5"),
    (select(.messages.messages_per_phone > 48) |
      "a phone needs \(.messages.messages_per_phone) messages, more than 48"),
    (select(.scheduler.inputs_per_second < 2000000) |
      "the scheduler delivers \(.scheduler.inputs_per_second) inputs per second, fewer than 2000000")
  ][] | "error: " + .' "$work/results" >"$work/errors"
cat "$work/errors" >&2
[[ ! -s $work/errors ]]
