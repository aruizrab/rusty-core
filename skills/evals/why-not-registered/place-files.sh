#!/usr/bin/env bash
# Records the scenario. Needs rusty-core in PATH.
set -eu
rusty-core sim "$(dirname "$0")/files/scenario.yaml" recording >/dev/null
