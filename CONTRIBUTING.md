# Contributing

Contributions are welcome. The project is at an early stage, so please agree on
an approach in an issue before writing a large change.

## Workflow

1. Find or [open an issue](https://github.com/aruizrab/rusty-core/issues/new/choose). A good one can be understood
   and checked without asking its author. [Tracking](docs/tracking.md) says what it needs, explains labels and status,
   and says when to comment.
2. Branch from `main`, or from your fork.
3. Open a pull request, as a draft while it is unfinished. Its description must
   say `Closes #N`. A draft gets only the quick checks.
4. Get the checks green. All of them run once the pull request is ready for review.
5. If the change alters what the program does, run it and try to break it. Then an
   agent that did not write it does the same. [Trying a change](docs/trying.md) says how.
6. An independent reviewer that did not work on the change
   [reviews it](docs/review.md). Resolve every comment.
7. It is squash-merged under the [merging rules](GOVERNANCE.md#merging). Nobody
   pushes to `main` directly.

## Build and run

You need Git, [rustup](https://rustup.rs) and a C linker, such as the one in `build-essential` on Ubuntu. Rustup
installs the right version of Rust on first use. With that, the first build takes a minute or more and about 3 GB.

```sh
git clone https://github.com/aruizrab/rusty-core.git
cd rusty-core
cargo run -- sim scenarios/one-ping.yaml runs/first
```

In the documentation, write `cargo run --` in place of `rusty-core`, and `cargo run --release --` for large runs.

## What a change needs

- **One purpose.** Split unrelated changes.
- **Tests.** New behavior and bug fixes come with automated tests. A change that
  adds major functionality without them is not accepted.
- **Documentation**, updated in the same pull request. If users
  need to know more than the title says, write it into a new file in
  [`changelog/`](changelog/README.md), not into `CHANGELOG.md`. A new interface or actor, or a secret in
  a new place, goes into the [threat model](docs/threat-model.md).
- **What a breaking change asks of users.** Its entry in `changelog/` says what they have to change in their files and
  scripts, and what happens if they do not, above all if nothing warns them.
- **Spec references**, where code follows a 3GPP rule. [How to write
  them](#references-to-specifications).
- **An ADR** in [`docs/adr`](docs/adr) for decisions that are costly to reverse.
- **No secrets, subscriber data or binaries.**

Titles of pull requests become commits on `main` and follow
[Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/):
`type(scope): summary`. Types are `feat`, `fix`, `docs`, `refactor`, `perf`,
`test`, `build`, `ci`, `chore` and `revert`. The scope is optional. Mark breaking
changes with `!`. The type decides the [next version](docs/releasing.md#version-and-changelog),
and titles of `feat`, `fix`, `perf`, `revert` and `build` become its changelog, so write them for users.

## References to specifications

A comment names the document and the clause: `TS 24.501 §5.5.1.2.4`. Cite the
most specific clause, next to the rule that it backs. Code that follows no 3GPP
rule needs no reference, so most helpers have none.

- Later clauses in the same comment may leave out the document. So may the rest of
  a file whose first `//!` comment names it.
- A whole annex is `Annex A`, and a part of it is `§A.7`.
- The document comes first, not `§5.4 of TS 24.501`, and both ends of a range are
  clauses: `§5.4 to §5.6`.
- Leave out the release. [`docs/specs/documents.tsv`](docs/specs/documents.tsv)
  sets it once, with the exact version of each document.

`scripts/check-specs.sh` checks that each clause in a `//` comment exists. Whether
it is the right one is for the author and the reviewer to check in the official
text, which `scripts/fetch-specs.sh` downloads to `target/specs`. To cite a new
document, add it to the list and run `scripts/fetch-specs.sh --update`. Paraphrase
the documents and never commit or paste their text, which is copyrighted.

## Checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
scripts/run-tests.sh          # All tests, side by side. Needs Linux and jq. `cargo test` runs the same one by one.
scripts/check-layers.sh
scripts/check-specs.sh        # After changing a reference to a specification.
cargo shear --deny-warnings    # Needs cargo-shear.
scripts/random-scenarios.py target/debug/rusty-core # After changing what phones, gNBs or the core do. Needs Linux.
scripts/check-layers-tests.sh # After changing a rule.
scripts/install-tests.sh      # After changing install.sh. Also with other shells: dash "busybox sh".
scripts/release-tests.sh      # After changing how versions and changelogs are made.
scripts/release-branch-tests.sh  # The same for the branch of a release.
scripts/version-tests.sh      # After changing crates/portable/dataset/build.rs.
scripts/isolated-tests.sh     # After changing scripts/isolated.sh. Also as root. Needs bubblewrap and Python.
scripts/check-repeatable.sh   # Needs Node.js and wasm-bindgen-cli.
scripts/check-browser.sh      # The same, and Chrome or Chromium.
scripts/check-site.sh         # After changing the landing page or the console. Needs the same, and npm.
scripts/check-wireshark.sh    # After changing the codec. Needs tshark.
scripts/check-capture.sh      # After changing what a run records. Needs tshark.
scripts/check-tables.sh       # The same. Needs Python with duckdb.
scripts/check-metrics.sh      # The same. Needs promtool, which is part of Prometheus.
scripts/check-dataset.sh      # The same. Needs tshark, jq, promtool and Python with duckdb.
scripts/check-quick-start.sh  # The same. Needs tshark and the client of DuckDB.
scripts/check-presets.sh      # After changing a preset.
scripts/check-skill.sh        # After changing user documentation or the skill. Needs Python with duckdb.
scripts/fuzz.sh               # After changing the codec, SCTP, the AMF or the UPF. Needs cargo-fuzz. See docs/fuzzing.md.
scripts/check-sctp.sh         # After changing SCTP or `run`. Needs Ubuntu, QEMU and what the script lists.
scripts/build-release-image.sh # After changing the Dockerfile or the script. Needs Docker, skopeo and archives of a release.
scripts/check-image.sh        # After changing the Dockerfile. Needs Docker.
scripts/check-compose.sh      # After changing it, compose.yaml or deploy/core. Needs Docker.
scripts/check-cluster.sh      # After changing it, deploy/batch or `batch`. Needs Docker, kind and kubectl.
scripts/check-simulators.sh   # After changing it, compose.yaml or deploy. Needs Docker and a kernel with SCTP.
scripts/check-ipsec.sh        # The same. Needs a kernel with IPsec too.
(cd console && npm run check)  # After changing the console or the control API. Needs Node.js.
scripts/measure-scale.sh      # After changing what a phone costs. Needs Linux, jq and valgrind.
```

CI also builds the documentation, checks dependencies with
[cargo-deny](https://embarkstudios.github.io/cargo-deny/), lints the scripts and
workflows, runs the tests of SCTP for 32 bits, and runs CodeQL.

## Where code goes

The directory of a crate decides its rules, and CI enforces them.
[ADR 6](docs/adr/0006-crate-layers.md) gives the reasons.

| Directory | For | Rules |
|---|---|---|
| `crates/pure` | Functions, simulated nodes, codecs, crypto, the scheduler | `no_std`. No I/O, clock, random source, async, global state or unordered map. Only [listed](crates/pure/allowed-dependencies.txt) external crates |
| `crates/portable` | Code that needs the standard library and runs in the browser | Compiles to `wasm32-unknown-unknown`. No files, sockets, threads, clock, environment or unordered map; a test that needs one says why with `#[expect]` |
| `crates/native` | The binary, sockets | None beyond the workspace lints |

The web console is in `console`, in TypeScript. [Its readme](console/README.md) says how to work on it.

A new crate copies the manifest of a neighbor. Import `BTreeMap` and `BTreeSet` from
`rusty_core_types::collections` everywhere, because they [have less code](docs/performance.md#a-map-of-our-own).
Clippy refuses those of the standard library. In a pure crate, use `alloc` for `Vec` and
`String`, and turn off the default features of dependencies that need `std`. Code
must not vary by platform or build type. Unit tests may use the standard library
after `#[cfg(test)] extern crate std;`. Pure crates depend only on `types`, `codec`,
`crypto`, `node` and `radio`, never on each other's functions or on a runtime.

Dependencies never point to a higher layer, not even those of tests.

[ADR 12](docs/adr/0012-code-checks.md) lists the lints and why we chose them. When
one is wrong about your code, write `#[expect(the_lint, reason = "why")]` on the
smallest item that needs it. `#[allow]` and exceptions without a reason fail, and so
does `#![allow]`. Where a lint fires in only some builds of the code, as `dead_code`
does in what tests share, add `clippy::allow_attributes` to an `#[allow]`.
Library code does not print, pure crates do not call `panic!`, and `pub` is only
for what other crates can use.

`unsafe` is forbidden in every crate. Only the maintainer can
grant an exception. A crate that must wrap the system first needs an ADR showing
that no well-tested library does the job, and then adds an exception for its name to `scripts/check-layers.sh`.

## Dependencies

Prefer the standard library, then a well-maintained crate. In the pull request,
say why a new dependency is worth it. It must come from crates.io, have a license
allowed in [`deny.toml`](deny.toml) and have no open advisory. Versions are
locked in `Cargo.lock`, GitHub Actions are pinned by commit, and Dependabot
proposes updates weekly. Packages from npm follow the same rules, with
`console/package-lock.json` and [checks of their own](console/README.md#packages).

The code of a dependency runs with your rights when you build. So let a new or updated one run first in CI or
with `scripts/isolated.sh`, as [Running the code of dependencies](docs/dependencies.md) says.

If the license is not on that list, the maintainer decides. Before you ask, add the
dependency on your branch and run `cargo deny --all-features check licenses`, so that
one question covers everything it brings along. For `fuzz/`, add
`--manifest-path fuzz/Cargo.toml` after `cargo deny`.

## Sign-off

Contributors certify the
[Developer Certificate of Origin](https://developercertificate.org), which says
you have the right to submit the work. Do so on each commit with
`git commit --signoff`. CI checks this on pull requests from forks.

You may use AI tools. You are responsible for what you submit: review it,
understand it, and sign it off yourself. An AI agent must not add a
`Signed-off-by` line. Work that agents do on branches in this repository is submitted
on the maintainer's behalf, and the maintainer answers for it.
