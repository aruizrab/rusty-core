#!/usr/bin/env bash
# Put N2 and N3 between the core and the radio of UERANSIM into IPsec, as docs/run.md describes. Then check that phones
# can use the core, that nothing between the two goes unencrypted, and that the core hears nothing from others.
# Usage: scripts/check-ipsec.sh
# Needs Docker and a kernel that has SCTP and IPsec (the modules sctp, esp4, xfrm_user and nf_tables). Builds the images,
# and removes the containers. If something fails, what went over the network and what the programs printed is in
# target/ipsec.
set -euo pipefail
cd "$(dirname "$0")/.."

kept=target/ipsec
core=10.200.53.11
radio=10.200.53.20
server=10.200.53.30
export COMPOSE_FILE=compose.yaml:deploy/ipsec/compose.yaml
compose() { docker compose --profile ueransim "$@"; }
wire=rusty-core-wire-$$
remove() {
  docker rm --force "$wire" >/dev/null 2>&1 || true
  compose down --volumes --timeout 5
}
finish() {
  local status=$?
  if ((status != 0)); then
    compose logs --no-color >"$kept/log.txt" 2>&1 || true
    docker cp --quiet "$wire:/tmp/wire.pcap" "$kept" 2>/dev/null || true
    tail -n 100 "$kept/log.txt" >&2
    echo "error: $step failed. More is in $kept" >&2
  fi
  remove
  exit "$status"
}
ok() { echo "ok: $step"; }
wait_for() { # what, command...
  step=$1
  shift
  for _ in {1..30}; do
    ! "$@" >/dev/null 2>&1 || { ok; return; }
    sleep 1
  done
  return 1
}
in_phones() { compose exec --no-TTY phones "$@"; }
address_of() { # phone
  in_phones nr-cli "$1" -e ps-list | grep --only-matching --extended-regexp '\b10\.0\.[0-9.]+'
}
pings() { # phone
  local address
  address=$(address_of "$1") && in_phones ping -c 1 -W 1 -I "$address" "$server"
}
on_the_wire() { # filter for tcpdump
  docker exec "$wire" tcpdump -n -r /tmp/wire.pcap "$1" 2>/dev/null
}
is_not_on_the_wire() { # filter for tcpdump
  local found
  # Without the capture, there would be nothing either.
  [[ $(docker inspect --format '{{.State.Running}}' "$wire") == true ]]
  found=$(on_the_wire "$1")
  [[ -z $found ]] || { echo "$found" | head -n 20 >&2; return 1; }
}
# How many packets the firewall dropped.
dropped() { # container, in or out
  compose exec --no-TTY "$1" nft list chain inet radio_links "$2" |
    awk '/packets/ { for (i = 1; i < NF; i++) if ($i == "packets") sum += $(i + 1) } END { print sum }'
}
# A machine that has no certificate, at an address of its own.
stranger() { compose exec --no-TTY server "$@"; }

mkdir -p "$kept"
step="the start"
trap finish EXIT
compose build
# The capture sees what the containers send each other, so it has to be there before they do.
compose up --detach server
bridge=$(docker network inspect --format '{{slice .Id 0 12}}' "$(compose config --format json | python3 -c 'import json, sys; print(json.load(sys.stdin)["networks"]["radio"]["name"])')")
docker run --detach --name "$wire" --network host rusty-core-server \
  tcpdump -i "br-$bridge" -U -w /tmp/wire.pcap >/dev/null
compose up --detach

step="the certificates say what they are for (TS 33.310 §6.1.3)"
for end in "core-ipsec $core" "gnb-ipsec $radio"; do
  read -r container address <<<"$end"
  text=$(compose exec --no-TTY "$container" openssl x509 -in /etc/swanctl/x509/machine.pem -noout \
    -ext keyUsage,subjectAltName </dev/null)
  [[ $text == *"Key Usage: critical"*"Digital Signature"* && $text == *"IP Address:$address"* ]]
done
ok

# After a crash of its machine, that brings the link back. The log has the line only if the core's end did not wait for a
# packet.
connects_itself() { [[ $(compose logs --no-color core-ipsec) == *"initiating 'n2-n3'"* ]]; }
wait_for "the core's end connects as soon as it runs" connects_itself

phone=imsi-999700000000001
wait_for "a phone registers, opens a session and pings" pings "$phone"
step="it gets 1 MB by TCP"
address=$(address_of "$phone")
in_phones curl --silent --show-error --fail --max-time 30 --interface "$address" --output /dev/null "http://$server/data"
ok

step="everything between the core and the radio is encrypted"
between="host $core and host $radio"
(($(on_the_wire "$between and esp" | wc -l) > 100))
is_not_on_the_wire "ip and $between and not esp and not udp port 500 and not udp port 4500"
ok

step="the core hears nothing from a machine without a certificate"
before=$(dropped core-ipsec in)
if stranger socat -u OPEN:/dev/null "SCTP-CONNECT:$core:38412,connect-timeout=3" 2>/dev/null; then false; fi
stranger sh -c "echo stranger | socat -u - UDP-SENDTO:$core:2152"
after=$(dropped core-ipsec in)
((after >= before + 2)) || { echo "dropped $before before, $after after" >&2; false; }
is_not_on_the_wire "src host $core and sctp"
ok

step="nothing goes unencrypted without strongSwan either"
before=$(dropped gnb-ipsec out)
for end in core-ipsec gnb-ipsec; do
  compose exec --no-TTY "$end" sh -c "ip xfrm policy flush && ip xfrm state flush" # As if it had ended.
done
if pings "$phone" >/dev/null 2>&1; then false; fi
sleep 2
after=$(dropped gnb-ipsec out)
((after > before)) # Otherwise nobody tried.
is_not_on_the_wire "$between and (sctp or udp port 2152)"
ok

trap - EXIT
remove
