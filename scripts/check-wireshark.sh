#!/usr/bin/env bash
# Have Wireshark dissect one message of every kind that crates/pure/codec writes.
# It knows Release 17 of NGAP and NAS, so it finds what a gNB or a phone would.
# Needs tshark and text2pcap 4.2 or later.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Fails, and says why, if anything is wrong with the NGAP messages on standard
# input, one per line in hexadecimal digits.
dissect() {
  local sent understood
  sed 's/^/000000 /' >"$work/messages"
  # The payload protocol identifier 60 is that of NGAP (TS 38.412 §7).
  text2pcap -q -S 38412,38412,60 "$work/messages" "$work/messages.pcap" 2>/dev/null
  # Without the option, Wireshark does not look inside messages whose header says
  # that they are ciphered, although NEA0 leaves them readable.
  local read=(tshark -r "$work/messages.pcap" -o nas-5gs.null_decipher:TRUE)
  "${read[@]}" -V >"$work/dissected" 2>/dev/null
  sent=$(grep -c . "$work/messages")
  understood=$("${read[@]}" -Y 'ngap && !_ws.expert' 2>/dev/null | wc -l)
  if ((sent == 0 || sent != understood)); then
    echo "error: Wireshark has notes on $((sent - understood)) of $sent messages:" >&2
    "${read[@]}" -Y '!ngap || _ws.expert' \
      -T fields -e frame.number -e _ws.col.Info -e _ws.expert.message >&2 2>/dev/null
    return 1
  fi
  # Numbers without a name get no note. The codes of test networks have none.
  if grep -i 'unknown (' "$work/dissected" | grep -v 'Mobile \(Country\|Network\) Code' >&2; then
    echo 'error: Wireshark does not know these numbers' >&2
    return 1
  fi
  if grep -q 'Encrypted data' "$work/dissected"; then
    echo 'error: Wireshark cannot read a message without its key' >&2
    return 1
  fi
}

# First make sure that this finds faults: a Downlink NAS Transport with an element
# of number 999, one with a NAS message of type FF, one with an extra octet after a
# NAS message, one that is cut off, and one with an encrypted NAS message.
for bad in \
  '00 04 40 1c 00 00 04 00 0a 00 02 00 01 00 55 00 02 00 01 00 26 00 04 03 7e 00 43 03 e7 40 01 00' \
  '00 04 40 17 00 00 03 00 0a 00 02 00 01 00 55 00 02 00 01 00 26 00 04 03 7e 00 ff' \
  '00 04 40 19 00 00 03 00 0a 00 02 00 01 00 55 00 02 00 01 00 26 00 06 05 7e 00 5b 01 00' \
  '00 04 40 17 00 00 03 00 0a 00 02 00 01 00 55 00 02' \
  '00 04 40 1f 00 00 03 00 0a 00 02 00 01 00 55 00 02 00 01 00 26 00 0b 0a 7e 02 42 e2 8a e6 01 34 2f 2f'; do
  if dissect <<<"$bad" 2>/dev/null; then
    echo "error: Wireshark found nothing wrong with $bad" >&2
    exit 1
  fi
done

cargo run --quiet --locked -p rusty-core-codec --example samples >"$work/samples"
dissect <"$work/samples"
echo "Wireshark understands all $(wc -l <"$work/samples") messages"
