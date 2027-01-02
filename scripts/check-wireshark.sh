#!/usr/bin/env bash
# Have Wireshark dissect one message of every kind that crates/pure/codec writes.
# It knows Release 17 of the protocols, so it finds what a gNB, a phone or a UPF would.
# Needs tshark and text2pcap 4.2 or later.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Fails, and says why, if anything is wrong with the messages on standard input, one
# per line in hexadecimal digits. The argument is the protocol: ngap, xnap, nr-rrc,
# pfcp or gtp.
dissect() {
  local protocol=$1 transport sent understood
  local fault='_ws.expert'
  case $protocol in
    # The payload protocol identifier 60 is that of NGAP (TS 38.412 §7).
    # Each NAS message is sent twice, the second time with a code that protects it. For EAP, that is a
    # retransmission, which is worth a note to Wireshark.
    ngap)
      transport=(-S '38412,38412,60')
      fault='(_ws.expert && !(count(_ws.expert) == 1 && eap.retransmission))'
      ;;
    # That of XnAP, and its port (TS 38.422 §7).
    xnap) transport=(-S '38422,38422,61') ;;
    # Wireshark 4.2 only shows the octets of a HandoverPreparationInformation inside of NGAP and XnAP,
    # so it gets them on their own.
    nr-rrc) transport=(-l 252 -P nr-rrc.handoverpreparationinformation_msg) ;;
    # Wireshark 4.2 reads two octets of the CP Function Features and has a note on the
    # third, which TS 29.244 §8.2.58 has. Below is a check that no other octet has it.
    pfcp)
      transport=(-u '8805,8805')
      fault="($fault && !(count(_ws.expert) == 1 && pfcp.ie_data_not_decoded"
      fault+=' && pfcp.cp_function_features.psucc))'
      ;;
    gtp) transport=(-u '2152,2152') ;;
  esac
  sed 's/^/000000 /' >"$work/messages"
  text2pcap -q "${transport[@]}" "$work/messages" "$work/messages.pcap" 2>/dev/null
  # Without the option, Wireshark does not look inside messages whose header says
  # that they are ciphered, although NEA0 leaves them readable. With it, one that
  # is really encrypted gets a note, because what it holds is not a NAS message.
  local read=(tshark -r "$work/messages.pcap" -o nas-5gs.null_decipher:TRUE)
  "${read[@]}" -V >"$work/dissected" 2>/dev/null
  sent=$(grep -c . "$work/messages")
  understood=$("${read[@]}" -Y "$protocol && !$fault" 2>/dev/null | wc -l)
  if ((sent == 0 || sent != understood)); then
    echo "error: Wireshark has notes on $((sent - understood)) of $sent messages:" >&2
    "${read[@]}" -Y "!$protocol || $fault" \
      -T fields -e frame.number -e _ws.col.Info -e _ws.expert.message >&2 2>/dev/null
    return 1
  fi
  if awk '/^ *IE data not decoded/ && last !~ /PSUCC/ { found = 1 } { last = $0 } END { exit !found }' \
    "$work/dissected"; then
    echo 'error: Wireshark does not decode a part of an element' >&2
    return 1
  fi
  # Numbers without a name get no note. The codes of test networks have none, and
  # Wireshark has no name for an outer header that is IPv4 or IPv6, although TS
  # 29.244 §8.2.56 allows that.
  if grep -i 'unknown (' "$work/dissected" |
    grep -v 'Mobile \(Country\|Network\) Code\|Outer Header Creation Description: Unknown (768)' >&2; then
    echo 'error: Wireshark does not know these numbers' >&2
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
  '00 04 40 1e 00 00 03 00 0a 00 02 00 01 00 55 00 02 00 01 00 26 00 0b 0a 7e 02 42 e2 8a e6 01 34 2f 2f'; do
  if dissect ngap <<<"$bad" 2>/dev/null; then
    echo "error: Wireshark found nothing wrong with $bad" >&2
    exit 1
  fi
done

# The same for a heartbeat whose time is an octet short, one with an element of number
# 666, a PFCP message of type 63, a container that is longer than the packet, and an
# address of 5 octets. Two more have an extra octet after the time, one of them next to
# CP Function Features. Between gNBs: an element of number 999, and one that is cut off.
while read -r protocol bad; do
  if dissect "$protocol" <<<"$bad" 2>/dev/null; then
    echo "error: Wireshark found nothing wrong with $bad" >&2
    exit 1
  fi
done <<'BAD'
pfcp 20 01 00 0b 00 00 01 00 00 60 00 03 ee f4 50
pfcp 20 01 00 0c 00 00 01 00 02 9a 00 04 ee f4 50 80
pfcp 20 63 00 04 00 00 01 00
pfcp 20 01 00 0d 00 00 01 00 00 60 00 05 ee f4 50 80 00
pfcp 20 05 00 1c 00 00 01 00 00 3c 00 05 00 c0 00 02 01 00 60 00 05 ee f4 50 80 00 00 59 00 02 01 01
gtp 34 ff 00 08 01 02 03 04 00 00 00 85 03 10 09 00
xnap 00 06 00 14 00 00 03 00 49 00 02 00 01 00 4f 00 02 00 02 03 e7 40 01 00
xnap 00 06 00 0f 00 00 02 00 49 00 02 00 01 00 4f 00 05 00 02
gtp 32 1a 00 11 00 00 00 00 00 01 00 00 10 00 00 00 09 85 00 05 c0 00 02 01 00
BAD

cargo run --quiet --locked -p rusty-core-codec --example samples >"$work/signaling"
cargo run --quiet --locked -p rusty-core-codec --example user_traffic_samples >"$work/both"
sed -n 's/^ngap //p' "$work/signaling" >"$work/ngap"
# In the lists of refused slices of the samples, Wireshark 4.2 takes the number of elements as it is, although 0 means one
# there (TS 24.501 §9.11.3.75). Later versions know. So it gets one more in each, and checks all the rest.
right='68 23 02 10 01 41 02 00 ab cd 12 03 11 74 43 04 00 00 01 43 04 00 00 02 10 7f 43 04 00 00 03 00 43 04 00 00 04'
taken='68 23 03 10 01 41 02 00 ab cd 12 03 12 74 43 04 00 00 01 43 04 00 00 02 11 7f 43 04 00 00 03 01 43 04 00 00 04'
if ! grep -q "$right" "$work/ngap"; then
  echo 'error: the samples have other lists of refused slices than this script' >&2
  exit 1
fi
if ! tshark --version 2>/dev/null | grep -q '^TShark (Wireshark) 4\.2\.'; then
  taken=$right
fi
sed -i "s/$right/$taken/" "$work/ngap"
sed -n 's/^xnap //p' "$work/signaling" >"$work/xnap"
sed -n 's/^nr-rrc //p' "$work/signaling" >"$work/nr-rrc"
sed -n 's/^pfcp //p' "$work/both" >"$work/pfcp"
sed -n 's/^gtpu //p' "$work/both" >"$work/gtp"
for protocol in ngap xnap nr-rrc pfcp gtp; do
  dissect "$protocol" <"$work/$protocol"
  echo "Wireshark understands all $(wc -l <"$work/$protocol") messages of $protocol"
done
