# 6. The compiler enforces the purity rules

Date: 2026-12-23. Status: accepted.

## Context

Functions and simulated nodes must not touch sockets, clocks, random sources,
global state or unordered maps, or a run is no longer reproducible. A list of
forbidden crates and types always misses the next one, above all inside
dependencies.

## Decision

The directory of a crate decides its rules.

- **`crates/pure`** is `no_std` and must compile, with all its dependencies, for
  `wasm32v1-none`. That target has no standard library, so sockets, files,
  threads, clocks, `HashMap` and operating system randomness do not exist there.
- **`crates/portable`** may use the standard library but must compile for
  `wasm32-unknown-unknown`.
- **`crates/native`** is everything else.

Two smaller checks cover what a `no_std` build lets through:

- `crates/pure/clippy.toml` forbids atomics, types needed to poll a future, and
  standard library types hidden from the wasm build by `cfg`.
- `scripts/check-layers.sh` rejects async runtimes anywhere in the dependency
  tree, and direct dependencies on unordered maps and lazy globals.

`unsafe_code` and both Clippy lints are set to `forbid`, which an `allow` in the
code cannot undo. `scripts/check-layers-tests.sh` breaks each rule on purpose
and expects a failure.

Each function is its own crate, so that dependencies between functions are
visible in the manifests. Functions do not depend on each other or on a runtime.

## Consequences

- One build proves both that a crate is pure and that it runs in a browser.
- `f64::ln` and similar functions are missing without `std`, which steers math to
  one bundled library, as reproducible results need.
- Dependencies of pure crates must support `no_std`. Good candidates sometimes
  will not. That code goes in `crates/portable`, or we choose another crate.
- The lists of crates and types in the smaller checks can go stale, and a
  dependency can still keep global state. Review has to catch that. The
  comparison of checksums between runs is the last line of defense.

## Alternatives

- **Only lists of forbidden crates and types.** Works with `std`, but fails open.
- **An allowlist of dependencies.** Fails closed, but every new dependency edits
  a shared list, and it says nothing about our own code.
- **Dylint or a custom compiler lint.** Precise, but ties us to a nightly
  compiler.
