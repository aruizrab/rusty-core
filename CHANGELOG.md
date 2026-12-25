# Changelog

Notable changes to this project, in the format of
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). Entries that fix a
vulnerability name its CVE or advisory. [Releasing](docs/releasing.md#version-and-changelog)
says how a new section is made.

## [Unreleased]

The first release: a 5G core and its simulated phones and radios in one program, for Linux.
The same scenario and seed give the same run in the same version, byte for byte.

- Phones register with 5G-AKA, encrypted identities and protected signaling, open IPv4 data
  sessions, send traffic and leave again. AMF, SMF, UPF, AUSF and UDM serve them.
- A [scenario file](docs/scenarios.md) describes an experiment: groups of phones and their traffic,
  steps of single phones, faults, and phones that misbehave.
- `rusty-core sim` runs it, and can [record the run](docs/datasets.md): captures for Wireshark, every
  event as a table in JSONL and Parquet with labels for faults, and measurements after TS 28.552.
- 100,000 phones run and are recorded within our [targets for time and memory](docs/performance.md).
- Everything is simulated in one process. The core opens no sockets yet, so outside phones and
  radios cannot connect.

The [quick start](docs/quick-start.md) goes from here to a recorded run, and
[Download and verify](README.md#download-and-verify) shows how to check a file.

[Unreleased]: https://github.com/aruizrab/rusty-core/commits/main
