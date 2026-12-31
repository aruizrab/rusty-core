#!/usr/bin/env bash
# Fuzz every target of fuzz/ for some seconds, 60 by default, starting from the
# messages that the tests use. Needs cargo-fuzz. Usage: scripts/fuzz.sh [seconds]
# FUZZ_JOBS says how many run at a time, 2 by default.
#
# A finding ends up in fuzz/artifacts. Add its octets to a test when you fix it.
set -euo pipefail
cd "$(dirname "$0")/.."
seconds=${1:-60}

# The first word of a line names the target, the rest is the message.
{
  cargo run --quiet --locked -p rusty-core-codec --example samples
  cargo run --quiet --locked -p rusty-core-codec --example samples -- long
  grep -v '^#' crates/pure/codec/tests/fixtures/ngap.tsv | cut -f3 | sed 's/^/ngap /'
  grep -v '^#' crates/pure/codec/tests/fixtures/nas.tsv | cut -f3 | sed 's/^/nas /'
  grep -v '^#' crates/pure/codec/tests/fixtures/nas.tsv | cut -f4 | sed 's/^/nas /'
  grep -v '^#' crates/pure/codec/tests/fixtures/sm.tsv | cut -f3 | sed 's/^/session /'
  # The transfers of a setup request and its response, from two of those messages.
  echo 'session 0000040082000a0c3b9aca00303b9aca00008b000a01f07f000007000066a600860001000088000700010000091c40'
  echo 'session 0003e07f000001000000010001'
  # EAP-AKA': a challenge, its answer, a wrong sequence number and a notification.
  zeros=00000000000000000000000000000000
  echo "eap 01070000 32010000 01050000$zeros 02050000$zeros 18010001 17020003 61626300 0b050000$zeros"
  echo "eap 02070000 32010000 03030040 0000000000000000 0b050000$zeros 18010001"
  echo 'eap 02070000 32040000 0404 0000000000000000000000000000 18010001'
  echo 'eap 01080000 320c0000 0c014000'
  cargo run --quiet --locked -p rusty-core-codec --example user_traffic_samples
  # What a phone tells a host that should begin a stream of traffic.
  echo 'gtpu 02000000012a05f2000000000218711a00000000000000000002000000000000000000010000000000000001000000000000000500000000000000000000000000000000c800000000000000000000000000000000bcd9dbb49673066b0000000000000000000000003b9aca000000000df8475800000000000000000001'
  # Chunks of SCTP: INIT with two addresses, DATA, SACK with a run and a duplicate, and
  # ABORT with a cause.
  echo 'sctp 010000240000000700004e20000400040000000100050008c00002020006001420010db8000000000000000000000002'
  echo 'sctp 0003001400000001000000000000003c01020304'
  echo 'sctp 0300001800000001000040000001000100020003 00000001'
  echo 'sctp 06000008000c0004'
  # Steps of a peer: messages out of order, an acknowledgement, a pause and a goodbye.
  echo 'sctp_association 0060080001000000010010 6008000000000000 0010 0c0400000100 04040001ffff 0a020400 0600 0e00'
  # Two messages of ours, then a packet full of acknowledgements and two full of goodbyes.
  echo 'sctp_association 00 0c0400000064 0c0400000064 3f1403000014ffffffff000040000001000000020002 3f080700000800000001 3f080700000800000001'
  # A peer that refuses, then opens an association with one more address, and is silent.
  # The second time, that address answers a test, and gets data that was lost.
  address='01 0f0406000004 8908 00050008c0020000 0800 0a02ffff'
  echo "sctp_association $address"
  echo "sctp_association $address 8f10 05000010 0001000c 43901a0bf9e9e1a1 8c0400000064 0a02ffff 0a02ffff 0a02ffff"
  grep -v '^#' crates/pure/codec/tests/fixtures/pfcp.tsv | cut -f2 | sed 's/^/pfcp /'
  # Attacks on the AMF and the UPF: the first messages pass, and the next one comes 1000 times
  # with other numbers, or changed. The run has 39 messages to the AMF, and 6 on N3 and 15 on N4.
  passed=
  for number in {1..39}; do
    echo "amf $passed 07 0000 0b"
    ((number > 6)) || echo "upf 00 $passed 07 0000 06"
    ((number > 15)) || echo "upf 01 $passed 04 0808 0102"
    passed+=' 00'
  done
  # One flood after the other, for what remembers only a little of each message.
  floods=$(printf ' 07 0000 0b%.0s' {1..5})
  echo "amf 00 00 $floods"
  # Strangers that arrive last, while no answer about them does.
  echo "amf 000001000101 $(printf '00%.0s' {1..13}) 0700000b 0000000000 0700000b 000000 $(printf '01%.0s' {1..1500})"
  echo "upf 00 ${floods//0b/06}"
} | while read -r target message; do
  seeds=fuzz/corpus/$target
  mkdir -p "$seeds"
  # Turns "7e00" and "7e 00" into "\x7e\x00", which printf writes as octets.
  escaped=$(tr -d ' ' <<<"$message" | sed 's/../\\x&/g')
  printf '%b' "$escaped" >"$seeds/$(sha256sum <<<"$message" | cut -c1-16)"
done

# No sanitizer: they need a nightly compiler, and without unsafe code they find
# little. The targets themselves measure the memory that decoding takes.
# Each target uses one processor. A failure of one does not stop
# the others, and still fails the script.
run_target() {
  set -o pipefail
  # NGAP splits what is longer than 16,383 octets into fragments. Other targets do without
  # such long inputs, which are slow.
  max_len=4096
  [[ $1 != ngap ]] || max_len=20000
  cargo fuzz run --sanitizer none "$1" -- \
    -max_total_time="$seconds" -max_len="$max_len" -timeout=5 -print_final_stats=1 2>&1 | sed -u "s/^/$1: /" || {
    echo "$1: failed"
    return 1
  }
}
export -f run_target
export seconds
cargo fuzz build --sanitizer none
(cd fuzz && cargo fuzz list) | xargs -P "${FUZZ_JOBS:-2}" -I{} bash -c 'run_target {}'
