# Rusty Core

A 5G Core network written in Rust, built against the 3GPP specifications.

**Status: pre-alpha.** No network function works yet. The binary can only check
[scenario files](docs/scenarios.md), which describe an experiment.

## Build and run

Install [rustup](https://rustup.rs) and a C linker. Rustup installs the pinned
toolchain on first use.

```sh
git clone https://github.com/aruizrab/rusty-core.git
cd rusty-core
cargo run -- validate scenarios/one-phone.yaml
cargo test --workspace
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
