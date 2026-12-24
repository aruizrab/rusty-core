# Rusty Core

A 5G Core network written in Rust, built against the 3GPP specifications.

**Status: pre-alpha.** It runs a [scenario](docs/scenarios.md) in which simulated
gNBs connect to the core, and simulated phones register, open a data session and get
answers to their pings from a simulated data network. The messages are real: NAS, NGAP,
PFCP and GTP-U.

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

## Where things are

- **Progress:** [milestones](https://github.com/aruizrab/rusty-core/milestones)
  and [issues](https://github.com/aruizrab/rusty-core/issues). They are the
  only record of what is planned, under way and done.
  [How tracking works](docs/tracking.md).
- **Code:** [`crates`](crates), sorted by
  [what each crate may do](CONTRIBUTING.md#where-code-goes).
- **Questions and bugs:** [open an issue](https://github.com/aruizrab/rusty-core/issues/new/choose).
- **Vulnerabilities:** [report them privately](SECURITY.md).
- **Contributing:** [contribution guide](CONTRIBUTING.md) and
  [code of conduct](CODE_OF_CONDUCT.md).
- **Decisions and roles:** [ADRs](docs/adr) and [governance](GOVERNANCE.md).
- **Releases:** [changelog](CHANGELOG.md).

## License

[Apache License 2.0](LICENSE). It covers patents held by contributors. It does
not cover patents held by others on the 3GPP standards, and anyone who deploys
a 5G network should take their own advice on those.
[Why this license](docs/adr/0001-license.md).
