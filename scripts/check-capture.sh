#!/usr/bin/env bash
# Record a ping through the core, gNBs that connect to each other and UPFs that do, and have Wireshark read the captures. Needs tshark 4.2
# or later.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# What Wireshark has to find in every packet of a file. Status 1 is a checksum that was
# checked and is right. The IP header and the packet of a user inside both have some.
declare -A good=(
  [n1]='nas-5gs'
  [n2]='ngap && sctp.checksum.status == 1'
  [n3]='gtp && icmp && all ip.checksum.status == 1 && all udp.checksum.status == 1 && all icmp.checksum.status == 1'
  [n4]='pfcp && ip.checksum.status == 1 && udp.checksum.status == 1'
  [n9]='gtp && all ip.checksum.status == 1 && all udp.checksum.status == 1'
  [n3-v6]='gtp && ipv6 && ip.checksum.status == 1 && all udp.checksum.status == 1'
  [n4-u]='gtp && icmpv6.checksum.status == 1 && ip.checksum.status == 1 && udp.checksum.status == 1'
  [xn]='xnap && sctp.checksum.status == 1'
  [xn-u]='gtp && ip.checksum.status == 1 && udp.checksum.status == 1'
)

# Fails, and says why, unless Wireshark finds this many messages and nothing wrong.
dissect() { # interface, file, expected number of messages, option for tshark...
  local filter=${good[$1]} file=$2 expected=$3 accepted
  shift 3
  local read=(tshark -r "$file" -o sctp.checksum:crc-32c -o ip.check_checksum:TRUE
    -o udp.check_checksum:TRUE "$@")
  accepted=$("${read[@]}" -Y "$filter && !_ws.expert" 2>/dev/null | wc -l)
  if ((expected == 0 || accepted != expected)); then
    echo "error: Wireshark accepts $accepted of $expected messages in $file:" >&2
    "${read[@]}" -T fields -e frame.number -e _ws.col.Info -e _ws.expert.message >&2 2>/dev/null
    return 1
  fi
}

# How many messages crossed an interface, from what the run in $2 printed.
count() { # interface, directory
  local messages
  case $1 in
    n1) messages='(gnb-1|phone-1) +sends (NAS message|radio connection request) to (gnb-1|phone-1)$' ;;
    n2) messages='(amf|gnb-1) +sends [A-Z].* octets\) to (amf|gnb-1)$' ;;
    n3) messages='(gnb-1|upf) +sends tunnel .* octets\) to (gnb-1|upf)$' ;;
    n4) messages='(smf|upf|central|edge|near-west) +sends [A-Z].* octets\) to (smf|upf|central|edge|near-west)$' ;;
    n4-u) messages='(smf|upf) +sends tunnel .* octets\) to (smf|upf)$' ;;
    n3-v6) messages='(gnb-1|upf) +sends tunnel .* octets\) to (gnb-1|upf)$' ;;
    n9) messages='(near-west|near-east|regional|central) +sends tunnel .* octets\) to (near-west|near-east|regional|central)$' ;;
    xn) messages='(west|middle|east) +sends [A-Z].* octets\) to (west|middle|east)$' ;;
    xn-u) messages='(west|middle|east) +sends .*tunnel.* octets\) to (west|middle|east)$' ;;
  esac
  grep -Ec "$messages" "$2.txt" || true # Zero is a number too, and an error later.
}

record() { # scenario, directory
  cargo run --quiet --locked -- sim "$1" "$2" >"$2.txt"
}

scenario=scenarios/one-ping.yaml
record "$scenario" "$work/encrypted"
total=0
for interface in n1 n2 n3 n4; do
  sent=$(count "$interface" "$work/encrypted")
  dissect "$interface" "$work/encrypted/$interface.pcapng" "$sent"
  total=$((total + sent))
done

# Only gNBs whose phones can move are connected to each other.
record scenarios/moving-phones.yaml "$work/moving"
between_gnbs=$(count xn "$work/moving")
dissect xn "$work/moving/xn.pcapng" "$between_gnbs"
forwarded=$(count xn-u "$work/moving")
dissect xn-u "$work/moving/xn-u.pcapng" "$forwarded"

record scenarios/chained-upfs.yaml "$work/chained"
between_upfs=$(count n9 "$work/chained")
dissect n9 "$work/chained/n9.pcapng" "$between_upfs"

# A UPF that lets some packets out earlier.
record scenarios/split-traffic.yaml "$work/split"
dissect n4 "$work/split/n4.pcapng" "$(count n4 "$work/split")"

# Only phones with IPv6, so that every packet on N3 has it.
sed 's/^  slices:.*/&\n  session_types: [ipv6]/; s/^    do: open_session$/&\n    session_type: ipv6/' "$scenario" >"$work/ipv6.yaml"
record "$work/ipv6.yaml" "$work/ipv6"
for interface in n3-v6 n4-u n4; do
  dissect "$interface" "$work/ipv6/${interface%-v6}.pcapng" "$(count "$interface" "$work/ipv6")"
done

# Without encryption, Wireshark also sees what the phone and the core say.
sed 's/^  security:$/&\n    ciphering: nea0/' "$scenario" >"$work/nea0.yaml"
record "$work/nea0.yaml" "$work/readable"
readable=(-o nas-5gs.null_decipher:TRUE)
for interface in n1 n2; do
  dissect "$interface" "$work/readable/$interface.pcapng" "$(count "$interface" "$work/readable")" \
    "${readable[@]}"
done
# Security Mode Complete, Registration Accept and Registration Complete
# (TS 24.501 §9.7).
for type in 0x5e 0x42 0x43; do
  for interface in n1 n2; do
    tshark -r "$work/readable/$interface.pcapng" "${readable[@]}" \
      -Y "nas-5gs.mm.message_type == $type" 2>/dev/null | grep . >/dev/null ||
      { echo "error: no NAS message of type $type can be read on $interface" >&2; exit 1; }
  done
done

# With EAP-AKA', a request, a response and a success cross N1 and N2.
sed 's/^    gnb: gnb-1$/&\n    authentication: eap_aka_prime/' "$scenario" >"$work/eap.yaml"
record "$work/eap.yaml" "$work/eap"
for interface in n1 n2; do
  dissect "$interface" "$work/eap/$interface.pcapng" "$(count "$interface" "$work/eap")"
  codes=$(tshark -r "$work/eap/$interface.pcapng" -Y eap -T fields -e eap.code 2>/dev/null | xargs)
  [[ $codes == '1 2 3' ]] ||
    { echo "error: Wireshark finds EAP packets with the codes '$codes' on $interface" >&2; exit 1; }
done

# The decrypted copy needs neither keys nor an option. The severity of a comment is 0x100000. Every
# message has a type there, and not in the capture of what was sent.
open='nas-5gs.mm.message_type && !(_ws.expert.severity > 0x100000)'
messages() { # file, filter
  tshark -r "$1" -Y "$2" 2>/dev/null | wc -l
}
sent=$(count n1 "$work/encrypted")
for file in n1 n1-decrypted; do
  readable_now=$(messages "$work/encrypted/$file.pcapng" "$open")
  if [[ $file == n1 ]] && ((readable_now >= sent)); then
    echo "error: nothing on N1 is encrypted" >&2
    exit 1
  elif [[ $file == n1-decrypted ]] && ((readable_now != sent)); then
    echo "error: Wireshark reads $readable_now of $sent messages in the decrypted copy" >&2
    exit 1
  fi
done

# Make sure that this finds faults. On N1, another protocol is one. The others are in a message,
# where a change makes a checksum wrong: the name of the gNB, the data of a ping, the name of
# the data network and the network.
while read -r interface run from to; do
  LC_ALL=C sed "s/$from/$to/g" "$work/$run/$interface.pcapng" >"$work/damaged.pcapng"
  if cmp -s "$work/$run/$interface.pcapng" "$work/damaged.pcapng"; then
    echo "error: $interface.pcapng has no $from to change" >&2
    exit 1
  fi
  sent=$(count "$interface" "$work/$run")
  if dissect "$interface" "$work/damaged.pcapng" "$sent" 2>/dev/null; then
    echo "error: Wireshark did not notice a changed message in $interface.pcapng" >&2
    exit 1
  fi
done <<'END'
n1 encrypted nas-5gs nas-eps
n2 encrypted gnb-1 gnb-2
n3 encrypted \xA5\xA5 \xA5\xA6
n4 encrypted internet Internet
n9 chained \xA5\xA5 \xA5\xA6
n4-u ipv6 \x85\x00 \x85\x01
xn moving \x99\xF9\x07 \x99\xF9\x08
END

echo "Wireshark understands all $total messages of a ping on N1, N2, N3 and N4,"
echo "and all $between_gnbs between gNBs on Xn, with $forwarded more in tunnels,"
echo "and all $between_upfs between UPFs on N9,"
echo "and those of a phone with IPv6"
