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
  `wasm32-unknown-unknown`. [ADR 12](0012-code-checks.md) adds what it must not
  use, because much of the library compiles to wasm but fails in a browser.
- **`crates/native`** is everything else.

Smaller checks cover what a `no_std` build lets through:

- `crates/pure/allowed-dependencies.txt` lists the external crates that pure
  crates may use directly. A crate can offer I/O or global state without the
  standard library, as `smoltcp` and `portable-atomic` do, so a person or agent
  has to look at each one.
- `scripts/check-layers.sh` requires an unconditional `no_std`, allows `std` only
  in tests, and rejects code or dependencies that vary by platform or build
  type. Without this, a native build could do what the wasm build cannot see.
- It also rejects `async`, async runtimes and the JavaScript bridge anywhere
  below a pure crate, build scripts, and local crates outside the layers.
- `crates/pure/clippy.toml` forbids atomics and the types needed to poll a future.

`unsafe_code` is set to `forbid`, and so is the Clippy lint in pure crates. An
`allow` in the code cannot undo that. `scripts/check-layers-tests.sh` breaks each rule on purpose
and expects a failure.

Each function is its own crate, so that dependencies between functions are
visible in the manifests. Pure crates may depend only on `types`, `codec`,
`crypto`, `node` and, since 2026-12-26, `radio`, so functions cannot reach each other or a runtime.
`radio` is a library like `crypto`: formulas without a state machine.

## Consequences

- One build proves both that a crate is pure and that it runs in a browser.
- `f64::ln` and similar functions are missing without `std`, which steers math to
  one bundled library, as reproducible results need.
- Dependencies of pure crates must support `no_std`. Good candidates sometimes
  will not. That code goes in `crates/portable`, or we choose another crate.
- Adding a dependency to a pure crate means editing a shared list.
- The source checks read lines, not syntax. They catch honest mistakes, not
  someone who sets out to defeat them, for example with a macro.
- Memory addresses differ between runs, and nothing stops a pure crate from
  reading one. State machines must not use them, for example as an identifier.
- An allowed crate can start to do something forbidden in a later version. Review
  has to catch that, and the comparison of checksums between runs is the last
  line of defense.

## Alternatives

- **Only lists of forbidden crates and types.** Works with `std`, but always
  misses the next one.
- **Dylint or a custom compiler lint.** Precise, but ties us to a nightly
  compiler.
