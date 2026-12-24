# Rusty Core

A 5G Core network written in Rust, built against the 3GPP specifications.

**Status: pre-alpha.** It runs a [scenario](docs/scenarios.md) in which simulated
gNBs connect to the AMF. Simulated phones ask to register, but the core does not
answer them yet.

## Build and run

Install [rustup](https://rustup.rs) and a C linker. Rustup installs the pinned
toolchain on first use.

```sh
git clone https://github.com/aruizrab/rusty-core.git
cd rusty-core
cargo run -- sim scenarios/one-gnb.yaml
cargo test --workspace
```

`sim` runs a whole scenario and prints what happens:

```text
0.000000000  gnb-1  sends NgSetupRequest (52 octets) to amf
0.000000000  amf    sends NgSetupResponse (45 octets) to gnb-1
0.000000000  amf    accepted gNB 000001/24 of network 999-70
0.000000000  gnb-1  connected to AMF amf
1.000000000  end: 1 of 1 gNBs connected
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
