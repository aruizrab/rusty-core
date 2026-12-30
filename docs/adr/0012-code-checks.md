# 12. What machines check about the code

Date: 2026-12-24. Status: accepted.

## Context

Agents write and maintain this code. A rule that only a reviewer knows is broken
sooner or later, so whatever a machine can judge should fail in CI. A check that
is often wrong does harm too: it teaches people to write exceptions. So each
candidate ran on the code we had, about 27,000 lines with tests, and was judged by what it
found.

## Decision

**Lints for all code** are in the workspace `Cargo.toml`. They add to
`clippy::all`, `clippy::pedantic`, `missing_docs`, `unsafe_code` and
`unwrap_used`.

| Lint | Why |
|---|---|
| `allow_attributes_without_reason` | An exception must say why |
| `allow_attributes` | `#[expect]` fails once it is no longer needed, `#[allow]` stays forever. The lint skips `#![allow]` for a whole file, so `scripts/check-layers.sh` looks for that |
| `unreachable_pub` | `pub` means that other crates can use it, so the interface of a crate can be read off |
| `let_underscore_must_use`, `unused_result_ok` | An error is not dropped without a reason |
| `iter_over_hash_type` | The order differs between runs |
| `todo`, `unimplemented`, `dbg_macro` | Unfinished work goes in an issue |
| `self_named_module_files` | One layout: a module with files of its own is `name/mod.rs` |

**Lints for code that ships**, but not for its tests, are in
`scripts/check-layers.sh`:

- Pure crates have no `panic!` or `unreachable!`. They return an error or an event.
- Pure and portable crates do not print. Only the program owns the terminal.
- The codec does not index or slice, because it reads octets from strangers and an
  index out of range panics.

**Architecture**, beyond ADR 6:

- Dependencies never point to a higher layer (native, then portable, then pure),
  not even those of tests.
- `crates/portable/clippy.toml` forbids files, sockets, threads, clocks, the
  environment and unordered maps. They compile to wasm, but fail in a browser or
  make runs differ.
- cargo-shear finds dependencies that nothing uses, and source files that belong
  to no module. It found two such dependencies.

`scripts/check-layers-tests.sh` breaks the rules of the scripts and of the
`clippy.toml` files on purpose.

## Rejected

The number is how often a lint fired outside of tests.

| Candidate | Reason |
|---|---|
| `expect_used` (15) | The message already says why it cannot fail. Reviewers judge whether that is true |
| `indexing_slicing` in every crate (27) | Outside the codec, nearly all are arrays of a fixed length |
| `arithmetic_side_effects` (40), `as_conversions` (26) | Mostly counters and constants. `pedantic` already covers casts that lose something |
| `wildcard_enum_match_arm` in every crate (15) | Ignoring all other messages is often what a state machine should do. Only `describe.rs` of the program turns it on, so that an event without words fails CI |
| `map_err_ignore` (25) | The codec turns the errors of its libraries into its own on purpose |
| `multiple_inherent_impl` (10) | The AMF splits one state machine over files by procedure |
| `redundant_pub_crate` (43) | Contradicts `unreachable_pub` |
| `exhaustive_enums` (53), `exhaustive_structs` (62) | For published libraries. Here a new variant should break every `match` |
| `missing_debug_implementations` (4) | Types that hold a whole run gain nothing from it |
| `missing_const_for_fn` (26), `absolute_paths` (34), `shadow_unrelated` (8), `renamed_function_params` (5) | Taste |
| `cognitive_complexity` | Found nothing. `too_many_lines`, in `pedantic`, already limits functions |
| A limit on the length of files | One long table is easier to read than three files. Reviewers judge |
| cargo-modules, for cycles between modules | 0.25.0 does not run with our stable toolchain. Modules of one small crate may also know each other. Cargo prevents cycles between crates |
| archaven and rustqual, for rules between modules | Our borders are crates, which the compiler enforces. archaven resolves names on its own and documents what it misses |
| cargo-machete | Searches with regular expressions. cargo-shear parses the code |
| cargo-semver-checks, cargo-public-api | Nothing is published yet |
| cargo-hack, for combinations of features | No crate has features yet |
| Dylint | Needs a nightly compiler, see ADR 6 |

## What is left to reviewers

- Does the code sit in the right crate and module, with one responsibility?
- Is protocol logic in a pure crate, not in the setup or the program?
- Does the interface of a crate show only what others need?
- Can `expect` and an index outside the codec really not fail? What about
  `assert!` and arithmetic on values from the network?
- Does a `_ =>` arm hide a message that should be handled or reported?
- Is the reason of an `#[expect]` true, and is its scope as small as it can be?
- Does an `#[allow]` that names `clippy::allow_attributes` or
  `clippy::allow_attributes_without_reason` have to be one? No check stops it.
- Do the types rule out invalid states, and do names say what things are?
- Does code repeat what another crate already offers?
- Does a file or a type do too much, whatever its length?
- Does a portable crate use something of `std` that a browser lacks and the list
  misses?

## Consequences

- `pub` in a private module becomes `pub(crate)`.
- The scripts run on `--lib`, so the program in `crates/native` has only the
  workspace lints.
- An update of Rust can make a lint stricter. That shows when `rust-toolchain.toml`
  changes, not by surprise.
