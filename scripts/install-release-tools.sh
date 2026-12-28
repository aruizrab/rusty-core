#!/usr/bin/env bash
# Install what scripts/package-release.sh needs besides Rust. Building it takes about 150 seconds,
# so .github/workflows/release-tools.yml keeps the programs for the trial builds of pull requests.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo install cargo-about --version 0.9.3 --features cli --locked
cargo install cargo-cyclonedx --version 0.5.10 --locked
