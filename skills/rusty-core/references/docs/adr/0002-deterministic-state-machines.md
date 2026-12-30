# 2. Every function is a deterministic state machine

Date: 2026-12-23. Status: accepted.

## Context

The project promises the same bytes for the same scenario, and a core that can be paused, copied and
rewound. Neither can be added later: one stray clock read or unordered map breaks both.

## Decision

Core functions and simulated nodes expose `handle(input, &mut Ctx)` and do nothing else. A runtime owns
the clock, timers, randomness, transport and storage. All state serializes. CI compares checksums between
runs and between native and wasm builds from the first milestone.

## Consequences

- Any call flow, including timeouts and collisions, is a fast unit test.
- One event stream serves tests, datasets, the console and agents.
- Contributors cannot use `async` in function crates, and multi-step procedures take more code.
- One simulation runs on one thread. Using more cores means running more scenarios side by side.
- The guarantee covers simulation only. Upgrading a codec or a file writer can change the bytes, which is
  why the version is part of the promise.

## Alternatives

- **Async code with a simulated network.** Less code per procedure, but its state lives inside futures,
  which cannot be serialized or copied.
- **Snapshots of the whole process.** Needs operating system support that a browser and an unprivileged
  container do not have.
