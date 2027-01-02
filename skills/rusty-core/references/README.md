<div align="center">

<h1><img src="https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/style/banner.webp" width="1000" alt="Rusty Core"></h1>

**A 3GPP 5G core, built in Rust for R&D and machine learning. Write a scenario, get a labeled dataset, and repeat it byte for byte.**

[![CI](https://img.shields.io/github/actions/workflow/status/aruizrab/rusty-core/ci.yml?branch=main&style=flat-square&label=CI&labelColor=1c1e21)](https://github.com/aruizrab/rusty-core/actions/workflows/ci.yml?query=branch%3Amain)
[![Security checks](https://img.shields.io/github/actions/workflow/status/aruizrab/rusty-core/security.yml?branch=main&style=flat-square&label=security&labelColor=1c1e21)](https://github.com/aruizrab/rusty-core/actions/workflows/security.yml?query=branch%3Amain)
[![Latest release](https://img.shields.io/github/v/release/aruizrab/rusty-core?style=flat-square&label=release&labelColor=1c1e21&color=a84616)](https://github.com/aruizrab/rusty-core/releases)
[![Rust version](https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Faruizrab%2Frusty-core%2Fmain%2FCargo.toml&query=%24.workspace.package.rust-version&style=flat-square&label=rust&suffix=%2B&labelColor=1c1e21&color=a84616)](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/Cargo.toml)
[![License](https://img.shields.io/github/license/aruizrab/rusty-core?style=flat-square&labelColor=1c1e21&color=a84616)](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/LICENSE)

**[Try it in your browser](https://aruizrab.github.io/rusty-core/)** · [Quick start](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/quick-start.md) · [Read the docs](docs/README.md) · [Roadmap](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/ROADMAP.md) · [Changelog](CHANGELOG.md)

</div>

## Why another 5G core?

A production core has to keep phones online. An experiment needs something else: to set the conditions, to see
everything that happens, and to do it again. Rusty Core is built for that. It is a 5G core with its own phones and
base stations (gNBs), for research, for testing, and for data to train AI and machine learning models on.

- **A whole network in one program.** One command starts the core, the gNBs and the phones. There is no kernel
  module, no database and no cluster to set up, and the [container image](docs/container.md) has about 25 MB.
- **Runs become datasets.** Get [every message and event](docs/datasets.md) as Parquet, captures for Wireshark, and
  measurements. Inject faults or phones that misbehave, and the data [labels what followed](docs/datasets.md#labels).
- **The same run every time.** The same scenario, seed and version give the same bytes. [Pause a run, step
  through it message by message, and save it](docs/playing.md) to go on later.
- **100,000 phones in under 1 GiB of memory.** That is what it takes to register them and open a data session for each,
  in [19 to 31 seconds](docs/performance.md) on one processor core. Recording everything takes about twice as long, and
  traffic needs more time and memory. `batch` runs [many scenarios and seeds](docs/scenarios.md#many-at-once) side by
  side, and a single run can have [up to 500,000 phones](docs/scenarios.md#groups) if you have the memory.
- **Real protocols.** NAS, NGAP, XnAP, PFCP and GTP-U messages are encoded as 3GPP specifies. The radio itself and the
  calls between core functions are not encoded yet. [UERANSIM and PacketRusher](docs/run.md), two simulators that others
  wrote, connect to the core in tests of every change.
- **Planned: AI agents at the controls.** An agent will inspect and operate the core through MCP, with the same actions as
  a person. This is a [later goal](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/goals.md#ai-agents-operate-the-core), and not there yet.

> [!WARNING]
> **Not for production.** Rusty Core is pre-alpha and made for labs. Do not give it real subscribers. File formats
> still change between versions.

## What works today

| On `main` | Planned, not there yet |
|---|---|
| AMF, SMF, UPF, AUSF, UDM, NSSF, PCF and [NSACF](docs/scenarios.md#slices-that-are-full) | [AI agents that operate the core](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/goals.md#ai-agents-operate-the-core) |
| Registration with 5G-AKA or EAP-AKA', and encrypted identities | [The web console for a core on your machine](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/goals.md#a-live-core-runs-in-the-browser) |
| IPv4 data sessions with traffic, also with [a flow of its own and a guaranteed rate](docs/scenarios.md#flows-of-their-own), which can [go first](docs/scenarios.md#who-goes-first-in-a-full-cell) | [Sessions that take a way through several UPFs](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/goals.md#traffic-takes-paths-through-several-upfs) |
| Phones that move, with handovers over Xn and N2, phones that use [two gNBs at once](docs/scenarios.md#two-gnbs-at-once), and [gNBs that fail](docs/scenarios.md#gnbs-that-fail) | [Phones that change their contract](https://github.com/aruizrab/rusty-core/issues/1077) |
| [Contracts](docs/scenarios.md#contracts) with rates and an amount of data, and [cells, links and core functions that get too much](docs/scenarios.md#limits-of-the-network) | [Comparing a run with a fork of it](https://github.com/aruizrab/rusty-core/issues/66) |
| Recorded runs, and a core in your browser, in a [web console](docs/console.md), where you can also [build a network by hand](docs/console.md#build-a-network) | [Charging, with prices and balances](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/goals.md#contracts-decide-speed-priority-and-cost) |
| Outside simulators, which [connect to the core](docs/run.md) and whose phones can reach [real networks](docs/run.md#real-networks) | [One container for each function, on Kubernetes](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/goals.md#the-core-runs-on-a-kubernetes-cluster) |

The [roadmap](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/ROADMAP.md) has the rest.

## Try it

[Without installing anything](https://aruizrab.github.io/rusty-core/), it runs in your browser. On your machine, you
need Linux on x86-64 or ARM64. This installs the newest [release](https://github.com/aruizrab/rusty-core/releases) in
your home directory, copies its example scenarios to where you are, and runs one:

```sh
curl -fsSL https://raw.githubusercontent.com/aruizrab/rusty-core/main/install.sh | sh
export PATH="$PATH:$HOME/.local/bin"
cp -r ~/.local/share/rusty-core/current/scenarios .
rusty-core sim scenarios/one-ping.yaml runs/first
```

[Installing](docs/install.md) says what the script changes and checks, how to remove it, and what else works. New terminals
find `rusty-core` without the second line.

A phone registers, opens a data session and pings a host. This is how it ends:

```text
4.000000000  phone-1   sends IP packet (84 octets) to gnb-1
4.000000000  gnb-1     sends tunnel packet (100 octets) to upf
4.000000000  upf       sends IP packet (84 octets) to internet
4.000000000  internet  answered a ping from 10.0.0.1
...
5.000000000  end: 1 of 1 gNBs connected, 1 of 1 phones registered, 1 data sessions open, 2 pings answered
```

The dataset is now in `runs/first`. Without that name, the run is only printed. The
[quick start](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/quick-start.md) opens it in Wireshark, queries it as a table and adds a fault.

There is also a [container image](docs/container.md). It should run on macOS and Windows with Docker too, but we have
not tried that, and there are no [programs for them](https://github.com/aruizrab/rusty-core/issues/242) yet. To change
Rusty Core, [build it from source](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/CONTRIBUTING.md#build-and-run).

## Download and verify

To do by hand what the [install script](docs/install.md) does, download an archive from the
[releases](https://github.com/aruizrab/rusty-core/releases). It holds a static program for Linux on x86-64 or ARM64, the example
scenarios and, after v0.3.0, a [skill for AI agents](docs/ai-agents.md).

Before you run it, check that it was built from this repository. This needs the
[GitHub CLI](https://cli.github.com), signed in to any account:

```sh
tag=v0.10.0-rc.1 # The release that you downloaded.
file=rusty-core-$tag-x86_64-unknown-linux-musl.tar.gz
gh attestation verify "$file" --repo aruizrab/rusty-core \
  --signer-workflow aruizrab/rusty-core/.github/workflows/release.yml \
  --source-ref refs/heads/main
```

It fails if someone changed the file, or if anything but the release workflow on our protected
branch `main` made it. It does not notice an older release under a new name, but
`./rusty-core --version` in the archive says which one it is. Add
`--predicate-type https://cyclonedx.org/bom` to check the signed list of the crates in it (SBOM).
`sha256sum --check --ignore-missing SHA256SUMS` finds a broken download, but does not show who made it.

The [container image](docs/container.md#verify) is signed in the same way. v0.2.0 was signed differently, as
[its readme](https://github.com/aruizrab/rusty-core/blob/v0.2.0/README.md#download-and-verify) says.

## Documentation

The [documentation](docs/README.md) is in this repository, so each release has the one that fits it.
[That of the newest release](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/README.md) is for the program
that you downloaded above. These links stay on the branch that you are reading, and `main` can be ahead:

| To | Read |
|---|---|
| Install, update or remove it | [Installing](docs/install.md) |
| Try it | [Quick start](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/quick-start.md) |
| Write your own experiment | [Scenarios](docs/scenarios.md) |
| Use the recorded data | [Datasets](docs/datasets.md) |
| Let your AI agent use it | [Skill for AI agents](docs/ai-agents.md) |
| Control runs from your own programs | [Control API](docs/control-api.md) |
| Know how it is built | [Architecture](docs/architecture.md) |
| See where it goes | [Goals](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/goals.md) and [roadmap](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/ROADMAP.md) |

## Help and contributing

- **Questions, bugs and ideas:** [open an issue](https://github.com/aruizrab/rusty-core/issues/new/choose).
- **Vulnerabilities:** [report them privately](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/SECURITY.md).
- **Changes:** start with the [contribution guide](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/CONTRIBUTING.md) and the [code of conduct](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/CODE_OF_CONDUCT.md).
  [Issues](https://github.com/aruizrab/rusty-core/issues) and
  [milestones](https://github.com/aruizrab/rusty-core/milestones) show what is planned, under way and done.

[@aruizrab](https://github.com/aruizrab) maintains the project. AI agents write most of the code, and
[another agent reviews every change](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/review.md). [Governance](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/GOVERNANCE.md) says who decides what.

## License

[Apache License 2.0](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/LICENSE). It covers patents held by contributors. It does
not cover patents held by others on the 3GPP standards, and anyone who deploys
a 5G network should take their own advice on those.
[Why this license](docs/adr/0001-license.md).

3GPP is a trademark of ETSI, registered for its members and the 3GPP Organizational Partners. Rust is a trademark of the
Rust Foundation. Rusty Core is independent, and neither affiliated with nor endorsed by any of them.
