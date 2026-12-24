#!/usr/bin/env bash
# Record a registration and have Wireshark read the capture. Needs tshark 4.2 or
# later.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Fails, and says why, unless Wireshark finds this many messages and nothing wrong.
dissect() { # file, expected number of messages, option for tshark...
  local file=$1 expected=$2 good
  shift 2
  local read=(tshark -r "$file" -o sctp.checksum:crc-32c "$@")
  # Status 1 is a checksum that was checked and is right.
  good=$("${read[@]}" -Y 'ngap && sctp.checksum.status == 1 && !_ws.expert' 2>/dev/null | wc -l)
  if ((expected == 0 || good != expected)); then
    echo "error: Wireshark accepts $good of $expected messages in $file:" >&2
    "${read[@]}" -T fields -e frame.number -e _ws.col.Info -e _ws.expert.message >&2 2>/dev/null
    return 1
  fi
}

# Records scenario $1 in directory $2 and prints how many messages crossed N2.
record() {
  cargo run --quiet --locked -- sim "$1" "$2" | grep -Ec 'sends .* octets\) to (amf|gnb-)'
}

scenario=scenarios/one-registration.yaml
sent=$(record "$scenario" "$work/encrypted")
dissect "$work/encrypted/n2.pcapng" "$sent"

# Without encryption, Wireshark also sees what the phone and the core say.
sed 's/^  security:$/&\n    ciphering: nea0/' "$scenario" >"$work/nea0.yaml"
sent=$(record "$work/nea0.yaml" "$work/readable")
readable=(-o nas-5gs.null_decipher:TRUE)
dissect "$work/readable/n2.pcapng" "$sent" "${readable[@]}"
# Security Mode Complete, Registration Accept and Registration Complete
# (TS 24.501 §9.7).
for type in 0x5e 0x42 0x43; do
  tshark -r "$work/readable/n2.pcapng" "${readable[@]}" \
    -Y "nas-5gs.mm.message_type == $type" 2>/dev/null | grep . >/dev/null ||
    { echo "error: no NAS message of type $type can be read" >&2; exit 1; }
done

# Make sure that this finds faults. The gNB says its name in the first message, so
# changing it makes a checksum wrong.
LC_ALL=C sed 's/gnb-1/gnb-2/g' "$work/readable/n2.pcapng" >"$work/damaged.pcapng"
if dissect "$work/damaged.pcapng" "$sent" "${readable[@]}" 2>/dev/null; then
  echo 'error: Wireshark did not notice a changed message' >&2
  exit 1
fi

echo "Wireshark understands all $sent messages of a registration"
