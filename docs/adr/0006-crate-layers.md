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
  threads, clocks, `HashMap` and operating system randomness are out of reach
  of our own code. Only a dependency can bring them back.
- **`crates/portable`** may use the standard library but must compile for
  `wasm32-unknown-unknown`.
- **`crates/native`** is everything else.

Smaller checks cover what a `no_std` build lets through:

- `crates/pure/allowed-dependencies.txt` lists the external crates that pure
  crates may use directly. A crate can offer I/O or global state without the
  standard library, as `smoltcp` and `portable-atomic` do, so a person or agent
  has to look at each one.
- `scripts/check-layers.sh` rejects `async` in the source, async runtimes and
  the JavaScript bridge anywhere below a pure crate, and local crates outside
  the layers.
- `crates/pure/clippy.toml` forbids atomics, types needed to poll a future, and
  standard library types hidden from the wasm build by `cfg`.

`unsafe_code` and both Clippy lints are set to `forbid`, which an `allow` in the
code cannot undo. `scripts/check-layers-tests.sh` breaks each rule on purpose
and expects a failure.

Each function is its own crate, so that dependencies between functions are
visible in the manifests. Pure crates may depend only on `types`, `codec`,
`crypto` and `node`, so functions cannot reach each other or a runtime.

## Consequences

- One build proves both that a crate is pure and that it runs in a browser.
- `f64::ln` and similar functions are missing without `std`, which steers math to
  one bundled library, as reproducible results need.
- Dependencies of pure crates must support `no_std`. Good candidates sometimes
  will not. That code goes in `crates/portable`, or we choose another crate.
- Adding a dependency to a pure crate means editing a shared list.
- Two gaps remain for review. An allowed crate can start to do something
  forbidden in a later version. And Clippy sees only the configuration it runs
  in, so code behind `cfg` for release builds or another system is not checked.
  The comparison of checksums between runs is the last line of defense.

## Alternatives

- **Only lists of forbidden crates and types.** Works with `std`, but always
  misses the next one.
- **Dylint or a custom compiler lint.** Precise, but ties us to a nightly
  compiler.
