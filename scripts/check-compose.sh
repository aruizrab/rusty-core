#!/usr/bin/env bash
# Start the profiles of compose.yaml and check that they work: that the core waits for radios, and
# that both phones of UERANSIM reach a host through it. The second needs a kernel that has SCTP.
# Usage: scripts/check-compose.sh [profile...]
# Needs Docker, builds the images, and removes the containers of these profiles.
set -euo pipefail
cd "$(dirname "$0")/.."

shared=$(docker compose --profile "*" config --images | sort | uniq --repeated)
if [[ -n $shared ]]; then
  echo "error: several services build an image with the same name, which fails now and then: $shared" >&2
  exit 1
fi

compose() { docker compose --profile "$profile" "$@"; }
# Tries it for a minute.
wait_for() { # what, command...
  local what=$1
  shift
  for _ in {1..60}; do
    ! "$@" >/dev/null 2>&1 || { echo "$profile: $what"; return; }
    sleep 1
  done
  compose ps --all >&2
  compose logs >&2
  echo "error: $profile: not so: $what" >&2
  exit 1
}
logs_say() { # service, text
  local logs
  logs=$(compose logs "$1")
  [[ $logs == *"$2"* ]]
}
trap 'compose down --timeout 5' EXIT

[[ $# -gt 0 ]] || set -- core ueransim
for profile; do
  compose up --build --detach
  case $profile in
    core) wait_for "the core waits for radios" logs_say core " n2        using " ;;
    ueransim)
      for device in uesimtun0 uesimtun1; do
        wait_for "a phone reaches a host by $device" compose exec --no-TTY phones ping -c 1 -W 1 -I "$device" 198.51.100.1
      done
      ;;
    *) echo "error: there is no profile $profile" >&2; exit 2 ;;
  esac
  compose down --timeout 5
done
