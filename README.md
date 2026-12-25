# Rusty Core

A 5G Core network written in Rust, built against the 3GPP specifications.

**Status: pre-alpha.** It runs a [scenario](docs/scenarios.md) in which simulated
gNBs connect to the core, and simulated phones register, open a data session and get
answers to their pings from a simulated data network. The messages are real: NAS, NGAP,
PFCP and GTP-U. It is not a production core.

**New here?** The [quick start](docs/quick-start.md) records a run, opens it in Wireshark and
queries it as a table.

## Build and run

Install [rustup](https://rustup.rs) and a C linker. Rustup installs the pinned
toolchain on first use.

```sh
git clone https://github.com/aruizrab/rusty-core.git
cd rusty-core
cargo run -- sim scenarios/one-ping.yaml
cargo test --workspace
```

`sim` runs a whole scenario and prints what happens. This is how it ends:

```text
4.000000000  phone-1   sends IP packet (84 octets) to gnb-1
4.000000000  gnb-1     sends tunnel packet (100 octets) to upf
4.000000000  upf       sends IP packet (84 octets) to internet
4.000000000  internet  answered a ping from 10.0.0.1
4.000000000  internet  sends IP packet (84 octets) to upf
4.000000000  upf       sends tunnel packet (100 octets) to gnb-1
4.000000000  gnb-1     sends IP packet (84 octets) to phone-1
4.000000000  phone-1   got the answer of 198.51.100.1 to a ping in data session 1 after 0ns
5.000000000  end: 1 of 1 gNBs connected, 1 of 1 phones registered, 1 data sessions open, 2 pings answered
```

Name a new directory, and the run is also
[recorded](docs/datasets.md) there, with captures that Wireshark opens:

```sh
cargo run -- sim scenarios/one-ping.yaml runs/first
```

## Download and verify

There is no release yet, so build from source. Each release will have
static binaries for Linux on x86-64 and ARM64 under
[Releases](https://github.com/aruizrab/rusty-core/releases). Before you run one, check
that it was built from this repository. This needs the
[GitHub CLI](https://cli.github.com), signed in to any account:

```sh
tag=v0.2.0 # The release that you downloaded.
file=rusty-core-$tag-x86_64-unknown-linux-musl.tar.gz
gh attestation verify "$file" --repo aruizrab/rusty-core \
  --signer-workflow aruizrab/rusty-core/.github/workflows/release.yml \
  --source-ref "refs/tags/$tag"
```

It fails if someone changed the file, or if anything but our release workflow made it for
that tag. Add `--predicate-type https://cyclonedx.org/bom` to check the signed list of
the crates in it (SBOM). `sha256sum --check --ignore-missing SHA256SUMS` finds a broken
download, but does not show who made it.

## Where things are

- **Progress:** [milestones](https://github.com/aruizrab/rusty-core/milestones)
  and [issues](https://github.com/aruizrab/rusty-core/issues). They are the
  only record of what is planned, under way and done.
  [How tracking works](docs/tracking.md).
- **Direction:** [goals](docs/goals.md), [roadmap](ROADMAP.md) and
  [architecture](docs/architecture.md).
- **Code:** [`crates`](crates), sorted by
  [what each crate may do](CONTRIBUTING.md#where-code-goes).
- **Questions and bugs:** [open an issue](https://github.com/aruizrab/rusty-core/issues/new/choose).
- **Security:** [threat model](docs/threat-model.md), and how to
  [report a vulnerability privately](SECURITY.md).
- **Contributing:** [contribution guide](CONTRIBUTING.md) and
  [code of conduct](CODE_OF_CONDUCT.md).
- **Decisions and roles:** [ADRs](docs/adr) and [governance](GOVERNANCE.md).
- **Speed and memory:** [measured](docs/performance.md) with 100,000 phones.
- **Releases:** [changelog](CHANGELOG.md) and [how they are made](docs/releasing.md).

## License

[Apache License 2.0](LICENSE). It covers patents held by contributors. It does
not cover patents held by others on the 3GPP standards, and anyone who deploys
a 5G network should take their own advice on those.
[Why this license](docs/adr/0001-license.md).
