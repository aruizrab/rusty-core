#!/usr/bin/env bash
# Fuzz every target of fuzz/ for some seconds, 60 by default, starting from the
# messages that the tests use. Needs cargo-fuzz. Usage: scripts/fuzz.sh [seconds]
#
# A finding ends up in fuzz/artifacts. Add its octets to a test when you fix it.
set -euo pipefail
cd "$(dirname "$0")/.."
seconds=${1:-60}

# The first word of a line names the target, the rest is the message.
{
  cargo run --quiet --locked -p rusty-core-codec --example samples | sed 's/^/ngap /'
  grep -v '^#' crates/pure/codec/tests/fixtures/ngap.tsv | cut -f3 | sed 's/^/ngap /'
  grep -v '^#' crates/pure/codec/tests/fixtures/nas.tsv | cut -f3 | sed 's/^/nas /'
  grep -v '^#' crates/pure/codec/tests/fixtures/nas.tsv | cut -f4 | sed 's/^/nas /'
  grep -v '^#' crates/pure/codec/tests/fixtures/sm.tsv | cut -f3 | sed 's/^/session /'
  # The transfers of a setup request and its response, from two of those messages.
  echo 'session 0000040082000a0c3b9aca00303b9aca00008b000a01f07f000007000066a600860001000088000700010000091c40'
  echo 'session 0003e07f000001000000010001'
  cargo run --quiet --locked -p rusty-core-codec --example user_traffic_samples
  grep -v '^#' crates/pure/codec/tests/fixtures/pfcp.tsv | cut -f2 | sed 's/^/pfcp /'
} | while read -r target message; do
  seeds=fuzz/corpus/$target
  mkdir -p "$seeds"
  # Turns "7e00" and "7e 00" into "\x7e\x00", which printf writes as octets.
  escaped=$(tr -d ' ' <<<"$message" | sed 's/../\\x&/g')
  printf '%b' "$escaped" >"$seeds/$(sha256sum <<<"$message" | cut -c1-16)"
done

# No sanitizer: they need a nightly compiler, and without unsafe code they find
# little. The targets themselves measure the memory that decoding takes.
for target in $(cd fuzz && cargo fuzz list); do
  cargo fuzz run --sanitizer none "$target" -- \
    -max_total_time="$seconds" -max_len=4096 -timeout=5 -print_final_stats=1
done
