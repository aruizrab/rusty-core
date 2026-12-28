#!/usr/bin/env bash
# Let phones of outside simulators use the core: register, ping, use TCP and leave. With UERANSIM
# they are also refused and release a session, and with PacketRusher they come back.
# Usage: scripts/check-simulators.sh [ueransim] [packetrusher]
# Needs Docker and a kernel that has SCTP. Builds the images of these profiles of compose.yaml, and
# removes their containers. If something fails, what the core sent and got, and what the programs
# printed, is in target/simulators.
# The core uses the SCTP of the kernel, as compose.yaml says. To let it use its own, on a kernel
# without SCTP (needs KVM): COMPOSE_FILE=compose.yaml:deploy/core-in-vm/compose.yaml
set -euo pipefail
cd "$(dirname "$0")/.."

kept=target/simulators
server=10.200.53.30
compose() { docker compose --profile "$simulator" "$@"; }
capture=rusty-core-capture-$$
remove() {
  docker rm --force "$capture" >/dev/null 2>&1 || true
  compose down --timeout 5
}
finish() {
  local status=$?
  if ((status != 0)); then
    compose logs --no-color >"$kept/log.txt" 2>&1 || true
    docker cp --quiet "$capture:/tmp/core.pcap" "$kept" 2>/dev/null || true
    tail -n 100 "$kept/log.txt" >&2
    echo "error: $simulator: $step failed. More is in $kept" >&2
  fi
  remove
  exit "$status"
}

ok() { echo "ok: $simulator: $step"; }
# Tries it for half a minute.
wait_for() { # what, command...
  step=$1
  shift
  for _ in {1..30}; do
    ! "$@" >/dev/null 2>&1 || { ok; return; }
    sleep 1
  done
  return 1
}
core_says() { # text, how often at least
  [[ $(compose logs core-for-simulators | grep --count --fixed-strings "$1") -ge ${2:-1} ]]
}
in_phones() { compose exec --no-TTY "$phones" "$@"; }
# Both simulators give a phone a network device, and send what comes from its address through that.
address_of() { # phone
  "address_in_$simulator" "$1" | grep --only-matching --extended-regexp '\b10\.0\.[0-9.]+'
}
pings() { # phone
  local address
  # Without an address, ping would go to the server directly.
  address=$(address_of "$1") && in_phones ping -c 1 -W 1 -I "$address" "$server"
}
curl_from() { # address, arguments...
  in_phones curl --silent --show-error --fail --max-time 30 --interface "$@"
}
uses_tcp() { # phone
  local address arrived
  step="$1 gets 1 MB by TCP and sends it back"
  address=$(address_of "$1")
  curl_from "$address" --output /tmp/data "http://$server/data"
  arrived=$(curl_from "$address" --data-binary @/tmp/data "http://$server/cgi-bin/sum")
  [[ ${arrived%% *} == "$(compose exec --no-TTY server sha256sum /tmp/www/data | cut -d ' ' -f 1)" ]]
  ok
}
# Runs the command of docs/container.md that has this in it, exactly as it is there.
guide() { # text
  local command
  step="the command of the guide with '$1'"
  command=$(grep --fixed-strings -- "docker compose --profile $simulator exec" docs/container.md | grep --fixed-strings -- "$1")
  bash -c "$command" </dev/null
  ok
}
# How many packets for phones the core sends in two seconds. The type 255 is a G-PDU, a packet of a
# user (TS 29.281 §6.1).
packets_for_phones() {
  { docker exec "$capture" timeout 2 tcpdump -i eth0 -n 'src host 10.200.53.11 and udp dst port 2152 and udp[9] = 255' 2>/dev/null || true; } |
    grep --count UDP || true
}
# The server sends to the phone all the time, before and after the command.
stops_packets() { # phone, what the command does, command...
  local what=$2 address before after
  step=$what
  address=$(address_of "$1")
  shift 2
  compose exec --no-TTY --detach "$phones" socat -u SYSTEM:'echo start; sleep 60' "UDP4:$server:9000,bind=$address"
  sleep 1
  before=$(packets_for_phones)
  "$@"
  after=$(packets_for_phones)
  step="$what: $before packets for it in two seconds before, $after after"
  ((before >= 3 && after == 0))
  ok
}

address_in_ueransim() { in_phones nr-cli "$1" -e ps-list; }
# Another phone in the same container, which the core does not let in.
is_refused() { # what, configuration, phone, what the phone has to say
  local printed
  step=$1
  printed=$(in_phones timeout 5 nr-ue -c "$2" -i "$3" 2>&1 || true)
  [[ $printed == *"$4"* && $printed != *MM-REGISTERED* ]] || { echo "$printed" >&2; return 1; }
  ok
}
release_session() { # phone
  in_phones nr-cli "$1" -e "ps-release 1"
  wait_for "the core ends the session" core_says " ended session 1 of a phone"
}
check_ueransim() {
  in_phones sh -c "sed 's/^key: .*/key: 00112233445566778899AABBCCDDEEFF/' /etc/ueransim/phone.yaml >/tmp/wrong-key.yaml"
  # One uses 5G-AKA and the other EAP-AKA'.
  is_refused "$first with a wrong key is refused" /tmp/wrong-key.yaml "$first" "Authentication Reject received"
  is_refused "$second with a wrong key is refused" /tmp/wrong-key.yaml "$second" "Authentication Reject received"
  is_refused "an unknown subscriber is refused" /etc/ueransim/phone.yaml imsi-999700000000009 \
    "Initial Registration failed [ILLEGAL_UE]"

  stops_packets "$first" "$first releases its session" release_session "$first"
  wait_for "$first opens another session" pings "$first"

  # After "deregister normal", UERANSIM registers again at once, but sometimes takes the end of its
  # old connection for the end of the new one, and then ignores what the core accepts.
  in_phones nr-cli "$second" -e "deregister disable-5g"
  wait_for "$second leaves" core_says " has 1 registered phones" 2 # The first time was at the start.
  wait_for "$first still pings" pings "$first"
  guide "deregister"
  wait_for "$first leaves too" core_says " has 0 registered phones"
}

# The name of the device ends with the last ten digits of the phone.
address_in_packetrusher() { in_phones ip -brief -4 address show dev "val${1: -10}"; }
control() { in_phones packetrusher control --socket /tmp/control --timeout 20s "$@"; }
check_packetrusher() {
  stops_packets "$first" "$first leaves" control --ue 1 --action deregister # It counts phones from 1.
  wait_for "the core knows that it left" core_says " has 1 registered phones" 2 # The first time was at the start.
  control --ue 1 --action register
  wait_for "$first registers again" pings "$first"
  wait_for "$second still pings" pings "$second"
  guide "deregister"
  wait_for "$first leaves again" core_says " has 1 registered phones" 3
}

[[ $# -gt 0 ]] || set -- ueransim packetrusher
mkdir -p "$kept"
for simulator; do
  case $simulator in
    ueransim) phones=phones first=imsi-999700000000001 second=imsi-999700000000002 ;;
    packetrusher) phones=packetrusher first=imsi-999700000000003 second=imsi-999700000000004 ;;
    *) echo "error: there is no simulator $simulator" >&2; exit 2 ;;
  esac
  step="the start"
  trap finish EXIT
  compose build
  # The capture has to be there first.
  compose up --detach core-for-simulators server
  docker run --detach --name "$capture" --network "container:$(compose ps --quiet core-for-simulators)" \
    rusty-core-server tcpdump -i eth0 -U -w /tmp/core.pcap >/dev/null
  compose up --detach

  for phone in "$first" "$second"; do
    wait_for "$phone registers, opens a session and pings" pings "$phone"
  done
  guide "ping -c"
  [[ $simulator != ueransim ]] || guide "curl"
  uses_tcp "$first"
  uses_tcp "$second"
  "check_$simulator"
  trap - EXIT
  remove
done
