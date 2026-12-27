<div align="center">

<h1><img src="docs/style/banner.webp" width="1000" alt="Rusty Core"></h1>

**A 5G core network with its phones and radios, in one program. Record any run as a dataset, and repeat it byte for byte.**

[![CI](https://img.shields.io/github/actions/workflow/status/aruizrab/rusty-core/ci.yml?branch=main&style=flat-square&label=CI&labelColor=1c1e21)](https://github.com/aruizrab/rusty-core/actions/workflows/ci.yml?query=branch%3Amain)
[![Security checks](https://img.shields.io/github/actions/workflow/status/aruizrab/rusty-core/security.yml?branch=main&style=flat-square&label=security&labelColor=1c1e21)](https://github.com/aruizrab/rusty-core/actions/workflows/security.yml?query=branch%3Amain)
[![Latest release](https://img.shields.io/github/v/release/aruizrab/rusty-core?style=flat-square&label=release&labelColor=1c1e21&color=a84616)](https://github.com/aruizrab/rusty-core/releases)
[![Rust version](https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Faruizrab%2Frusty-core%2Fmain%2FCargo.toml&query=%24.workspace.package.rust-version&style=flat-square&label=rust&suffix=%2B&labelColor=1c1e21&color=a84616)](Cargo.toml)
[![License](https://img.shields.io/github/license/aruizrab/rusty-core?style=flat-square&labelColor=1c1e21&color=a84616)](LICENSE)

[Quick start](docs/quick-start.md) · [Read the docs](docs/README.md) · [Roadmap](ROADMAP.md) · [Changelog](CHANGELOG.md)

</div>

Rusty Core simulates a whole 5G network: the core functions, the base stations (gNBs) and the phones. You
describe an experiment in a YAML file, and get what every node sent and did. It is for telecom
research, machine learning on network data, and tests.

> [!WARNING]
> **Pre-alpha, and not a production core.** Everything runs inside one simulation, so real phones and
> radios cannot connect yet. File formats still change between versions.

## What it does

- **Real messages.** Nodes exchange the bytes that the 3GPP specifications define: NAS, NGAP, PFCP and GTP-U.
  Wireshark opens the captures.
- **The same run every time.** The same scenario, seed and version give the same bytes. Time is virtual, so
  a run does not wait for the clock.
- **Datasets, not just logs.** [A recorded run](docs/datasets.md) has captures of N1, N2, N3 and N4 as the scenario asks,
  every event as Parquet, JSONL or both, measurements named after TS 28.552, and checksums.
- **Faults with labels.** [Scenarios](docs/scenarios.md#faults) can delay, drop or damage messages, and have phones that
  misbehave. The tables [label what follows from a fault](docs/datasets.md#labels), for training and judging detectors.
- **Large runs.** 100,000 phones on 50 gNBs register and open a data session in
  [less than 1 GiB of memory](docs/performance.md), on one processor core.
- **No kernel module.** It is one program that needs no special rights.

| Works today | Planned, not there yet |
|---|---|
| AMF, SMF, UPF, AUSF, UDM and NSSF | [Outside simulators such as UERANSIM connect](docs/goals.md#outside-simulators-connect-to-the-core) |
| Registration with 5G-AKA or EAP-AKA', and encrypted identities | [A web console for saved runs](docs/goals.md#a-saved-run-opens-in-the-browser) |
| IPv4 data sessions with traffic | [A live core in the browser](docs/goals.md#a-live-core-runs-in-the-browser) |
| Groups of phones, faults and misbehaving phones | [Phones that move between cells](docs/goals.md#phones-move-between-cells) |

The [roadmap](ROADMAP.md) has the rest.

## Try it

You need Git, [rustup](https://rustup.rs) and a C linker. Rustup installs the right version of Rust on first use.

```sh
git clone https://github.com/aruizrab/rusty-core.git
cd rusty-core
cargo run -- sim scenarios/one-ping.yaml runs/first
```

A phone registers, opens a data session and pings a host. This is how it ends:

```text
4.000000000  phone-1   sends IP packet (84 octets) to gnb-1
4.000000000  gnb-1     sends tunnel packet (100 octets) to upf
4.000000000  upf       sends IP packet (84 octets) to internet
4.000000000  internet  answered a ping from 10.0.0.1
...
5.000000000  end: 1 of 1 gNBs connected, 1 of 1 phones registered, 1 data sessions open, 2 pings answered
```

The dataset is now in `runs/first`. Without that name, the run is only printed. The [quick start](docs/quick-start.md) opens it in Wireshark, queries
it as a table and adds a fault.

## Download and verify

You can also run Rusty Core without building it. Each
[release](https://github.com/aruizrab/rusty-core/releases) has a static binary for Linux on x86-64
and ARM64, packed with the example scenarios.

Before you run it, check that it was built from this repository. This needs the
[GitHub CLI](https://cli.github.com), signed in to any account:

```sh
tag=v0.2.0 # The release that you downloaded.
ref=refs/heads/main
[ "$tag" != v0.2.0 ] || ref=refs/tags/v0.2.0 # It was signed for its tag, unlike later ones.
file=rusty-core-$tag-x86_64-unknown-linux-musl.tar.gz
gh attestation verify "$file" --repo aruizrab/rusty-core \
  --signer-workflow aruizrab/rusty-core/.github/workflows/release.yml \
  --source-ref "$ref"
```

It fails if someone changed the file, or if anything but the release workflow on our protected
branch `main` made it. It does not notice an older release under a new name, but
`./rusty-core --version` in the archive says which one it is. Add
`--predicate-type https://cyclonedx.org/bom` to check the signed list of the crates in it (SBOM).
`sha256sum --check --ignore-missing SHA256SUMS` finds a broken download, but does not show who made it.

## Documentation

The [documentation](docs/README.md) is in this repository, so each release has the one that fits it.

| To | Read |
|---|---|
| Try it | [Quick start](docs/quick-start.md) |
| Write your own experiment | [Scenarios](docs/scenarios.md) |
| Use the recorded data | [Datasets](docs/datasets.md) |
| Know how it is built | [Architecture](docs/architecture.md) |
| See where it goes | [Goals](docs/goals.md) and [roadmap](ROADMAP.md) |

## Help and contributing

- **Questions, bugs and ideas:** [open an issue](https://github.com/aruizrab/rusty-core/issues/new/choose).
- **Vulnerabilities:** [report them privately](SECURITY.md).
- **Changes:** start with the [contribution guide](CONTRIBUTING.md) and the [code of conduct](CODE_OF_CONDUCT.md).
  [Issues](https://github.com/aruizrab/rusty-core/issues) and
  [milestones](https://github.com/aruizrab/rusty-core/milestones) show what is planned, under way and done.

[@aruizrab](https://github.com/aruizrab) maintains the project. AI agents write most of the code, and
[another agent reviews every change](docs/review.md). [Governance](GOVERNANCE.md) says who decides what.

## License

[Apache License 2.0](LICENSE). It covers patents held by contributors. It does
not cover patents held by others on the 3GPP standards, and anyone who deploys
a 5G network should take their own advice on those.
[Why this license](docs/adr/0001-license.md).
