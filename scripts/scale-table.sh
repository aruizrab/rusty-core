#!/usr/bin/env bash
# Print results of measure-scale.sh, one per line on standard input, as a table in Markdown
# with the newest first.
set -euo pipefail

jq --raw-output --slurp '
  "| Commit | Date | Time per phone | Recorded | Instructions, recorded | Memory per phone | Recorded | Messages per phone | Scheduler inputs per second | Processor |",
  "|---|---|---|---|---|---|---|---|---|---|",
  (reverse[] | [
    .commit[:7],
    .date[:10],
    "\(.phones.microseconds_per_phone) µs",
    "\(.recorded.microseconds_per_phone) µs",
    .recorded.instructions_per_phone // "",
    "\(.phones.kibibytes_per_phone) KiB",
    "\(.recorded.kibibytes_per_phone) KiB",
    .messages.messages_per_phone,
    .scheduler.inputs_per_second,
    .processor
  ] | "| \(map(tostring) | join(" | ")) |")'
