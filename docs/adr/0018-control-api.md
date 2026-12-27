# 18. One protobuf definition, answered without a network

Date: 2026-12-27. Status: accepted.

## Context

The console, scripts and agents need one contract for a core in a browser, on one's own machine and in a
cluster ([#52](https://github.com/aruizrab/rusty-core/issues/52)). The [architecture](../architecture.md#control-api)
already asks for one protobuf definition behind gRPC, REST, MCP and the messages to a Web Worker, with only
unary and server-streaming calls. Clients will depend on the names in it, and all of these ways to call it on how it is
answered, so both are costly to change.

## Decision

- **The definition is [`control.proto`](../../crates/portable/control/proto/rusty_core/control/v1alpha1/control.proto).**
  Its version is `v1alpha1` until the formats get their
  [promise](https://github.com/aruizrab/rusty-core/issues/214), so it can still change in every release.
- **A portable crate answers it, octets in and octets out.** `rusty-core-control` takes the name of a method and
  the octets of a request, and returns those of the answer. It has no socket, thread or clock. A server and a Web
  Worker only carry octets, so a new call changes neither, and all callers get the same answers.
- **Whoever owns it calls `advance` with the time that has passed**, and answers calls in between. Each time, only a
  limited number of inputs is handled and of intervals measured, and fewer if they lead to many events, so that a call does not wait for a long run. This works on
  the one thread of a browser, and with an ordinary thread in a server. The runs are those of `rusty-core-playback`
  ([ADR 17](0017-snapshots.md)), so the API has no rules of its own about time.
- **It holds several runs**, because a fork is a run of its own. Each has a name that is never used again.
- **Streams are pulled.** Each run keeps its newest events, up to a limit of memory. A stream is only a filter and a
  cursor, so a slow reader costs nothing. If it falls too far behind, it learns how many events it missed.
- **The cursor counts events.** Numbers of events have gaps, so they could not say how many were missed. A count is
  also the same in every repetition of a run.
- **An event is a row of the [event tables](0013-event-tables.md)**, made by the same code and with the same words. So
  what works on a dataset works on a live run, keys are left out in one place only, and one document
  describes both. What the tables hold as JSON stays JSON as text, since `google.protobuf.Struct` turns every number
  into a floating point number, which cannot hold 64 bits.
- **[prost](https://crates.io/crates/prost) makes the types, and [protox](https://crates.io/crates/protox) reads the
  definition**, while the crate is built. Both are Rust, so nobody has to install `protoc`, and the generated code is
  not in the repository.

## Consequences

- A run keeps the rows of its events also if nobody reads them, because somebody may ask later. That takes about as
  much time as recording it.
- A filter with a kind or an interface that no event can have is refused. Otherwise, a typing error would look
  like silence. Names are not checked, because a node that has the name can come later.
- Everybody waits while the core answers one call, so whatever a caller chooses the size of needs a limit. A scenario
  has many such numbers: phones, gNBs, which all can connect to each other, the lists of gNBs, faults, points on a way,
  and how often a phone turns. They are counted before the rest of the scenario is checked. What grows only while a run plays has a
  limit too: a run in which too many messages and timers wait fails.
- The compiler does not check that every call in the definition is answered. A test has to.
- What a core cannot do is missing in the capabilities of its first answer. The calls for it come into the definition
  together with the code that answers them.

## Alternatives

- **Code of tonic or connect-rust for each service.** It writes the server around typed functions. But both need an
  async runtime, which a browser build does not have, so there would be two ways to answer.
- **[buffa](https://crates.io/crates/buffa) instead of prost.** Newer, with JSON included. prost is what
  tonic and most other tools for gRPC in Rust work with.
- **Generated code in the repository.** The build would need two dependencies less. It could differ from the
  definition, and reviewers would have to read it.
- **Sending events to all who listen, as they happen.** Each slow reader needs a queue, and nobody could go on from
  where a connection broke.
