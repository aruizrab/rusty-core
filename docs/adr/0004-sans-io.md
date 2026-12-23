# 4. Protocol logic without I/O

Date: 2026-12-23. Status: accepted.

## Context

Most of a 5G core is state machines with timers, retransmissions and messages that cross each other. Logic
mixed with sockets and async tasks can only be tested by running everything, and timing bugs then show up
at random.

## Decision

Each function's logic is a synchronous state machine: an event goes in, and a list of effects comes out.
A thin async shell on Tokio performs the effects. Time and randomness are inputs.

## Consequences

- Every call flow, including timeouts and collisions, can be tested without a network or real waiting.
- The same entry point serves unit tests, fuzzing and replay of captured traffic.
- It takes more code than writing `await` inline, and contributors must learn the pattern.

## Alternatives

- **Async code throughout.** Shorter and familiar, but harder to test and to reason about when a procedure
  is cancelled halfway.
- **An actor framework.** Isolates state, but leaves I/O and time inside the logic.
