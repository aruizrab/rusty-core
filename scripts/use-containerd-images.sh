#!/usr/bin/env bash
# Give the Docker of a GitHub runner the image store of containerd, the default of new
# installations. Only that one keeps images for several architectures and caches in a directory.
# Restarts Docker, so it is not for your own machine.
set -euo pipefail

sudo touch /etc/docker/daemon.json
settings=$(jq --slurp '(.[0] // {}) * {features: {"containerd-snapshotter": true}}' /etc/docker/daemon.json)
sudo tee /etc/docker/daemon.json <<<"$settings"
sudo systemctl restart docker
