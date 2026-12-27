#!/usr/bin/env bash
# Start the profile `core` of compose.yaml and check that the core waits for radios.
# scripts/check-simulators.sh checks the other profiles.
# Usage: scripts/check-compose.sh
# Needs Docker, builds the image, and removes the container of this profile.
set -euo pipefail
cd "$(dirname "$0")/.."

compose() { docker compose --profile core "$@"; }
trap 'compose down --timeout 5' EXIT

compose up --build --detach
for _ in {1..60}; do
  logs=$(compose logs core)
  [[ $logs != *" n2        using "* ]] || { echo "the core waits for radios"; exit; }
  sleep 1
done
compose ps --all >&2
compose logs >&2
echo "error: the core does not wait for radios" >&2
exit 1
