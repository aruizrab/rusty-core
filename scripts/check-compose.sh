#!/usr/bin/env bash
# Start the profiles of compose.yaml and check that they work: that the core waits for radios, and
# that a phone of UERANSIM reaches a host through it. The second needs a kernel that has SCTP.
# Usage: scripts/check-compose.sh [profile...]
# Needs Docker, builds the images that are missing, and removes the containers of these profiles.
set -euo pipefail
cd "$(dirname "$0")/.."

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
  compose up --detach
  case $profile in
    core) wait_for "the core waits for radios" logs_say core " n2        using " ;;
    ueransim)
      wait_for "a phone reaches a host" compose exec --no-TTY phones ping -c 1 -W 1 -I uesimtun0 198.51.100.1
      ;;
    *) echo "error: there is no profile $profile" >&2; exit 2 ;;
  esac
  compose down --timeout 5
done
