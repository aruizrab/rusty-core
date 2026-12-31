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
- **A change is a piece of a scenario** ([#182](https://github.com/aruizrab/rusty-core/issues/182)), whose times count from
  now, and not a call for each kind of action. So whatever scenarios learn, live runs learn too, and one document describes both. The
  timeline reports the change, so it is an event, and everything that follows has it as its cause.
  Only `copies` is not in scenarios, because there, somebody can copy the text of a group. A program that shows a run
  may not have that text.
- **The cursor counts events.** Numbers of events have gaps, so they could not say how many were missed. A count is
  also the same in every repetition of a run.
- **An event is a row of the [event tables](0013-event-tables.md)**, made by the same code and with the same words. So
  what works on a dataset works on a live run, keys are left out in one place only, and one document
  describes both. What the tables hold as JSON stays JSON as text, since `google.protobuf.Struct` turns every number
  into a floating point number, which cannot hold 64 bits.
- **What the scenario does has a call of its own.** An agent that is to find a fault must not read that it was injected, so
  `StreamEvents` leaves out all in which the scenario acts, and gives the last visible event as the `cause`. An absent `cause`
  would point to the messages that a fault struck. A field in the request would not do: programs that run agents can block
  a tool, but not a value of one of its fields.
- **[prost](https://crates.io/crates/prost) makes the types, and [protox](https://crates.io/crates/protox) reads the
  definition**, while the crate is built. Both are Rust, so nobody has to install `protoc`, and the generated code is
  not in the repository.

- **One program for gRPC and REST, on one port, made from the definition while it runs.** `rusty-core-server` finds each
  call in the definition, whose options (`google.api.http`) say how it looks in REST. It passes octets on for gRPC, with
  [tonic](https://crates.io/crates/tonic), and translates JSON for REST, with
  [prost-reflect](https://crates.io/crates/prost-reflect). A call to come needs no change there.
- **The command `call` is a client of REST, made from the same definition** ([#786](https://github.com/aruizrab/rusty-core/issues/786)).
  Its calls, their fields and even their explanations come from there, so a call to come needs no change in it. It has no action of its
  own. REST and not gRPC, because the answers are JSON already, and it needs no library that the server does not have.
- **JSON has the names of the definition**, such as `time_ns`, and not `timeNs`. They are those of the datasets, and
  every reader of protobuf's JSON takes both.
- **One secret token for all, and nothing without it**, not even which calls exist. Listening beyond the machine needs
  TLS 1.3, by [rustls](https://crates.io/crates/rustls) with the cryptography of AWS-LC. That is in C and assembler,
  which our own code is not. It is the default of rustls, and its other choice, ring, has no key exchange that resists
  quantum computers and is deprecated there.
- **An address is always accepted as `Host`, a name only if it is configured.** A website can give its own name the
  address of the core, but cannot choose what an address means.

## Consequences

- Building the program needs a C compiler, and for the static binaries one for musl.

- A run keeps the rows of its events also if nobody reads them, because somebody may ask later. That takes about as
  much time as recording it.
- A filter with a kind or an interface that no event can have is refused. Otherwise, a typing error would look
  like silence. Names are not checked, because a node that has the name can come later.
- Everybody waits while the core answers one call, so whatever a caller chooses the size of needs a limit. A scenario
  has many such numbers: phones, gNBs, which all can connect to each other, the lists of gNBs, faults, points on a way,
  and how often a phone turns. They are counted before the rest of the scenario is checked. What grows only while a run plays has a
  limit too: a run in which too many messages and timers wait fails.
- The compiler does not check that every call in the definition is answered. A test has to.
- Every way to a core offers the calls of the definition and has no action of its own: gRPC, REST, the commands `call` and
  `play`, and the pages. `crates/native/rusty-core/tests/ways.rs` lists the ways, and what each leaves out with the reason.
  It fails if one lacks a call without a reason or makes one that is not in the definition, if whoever only passes calls
  on names one itself, or if a file that uses the API is in no way. It reads the source text, so it does not find
  everything.
- The engine does not know files, so whoever owns it gives it something that records, or a reason why it does not.
  The server records in a directory of its configuration and chooses the names, because a caller who could choose a path could
  write anywhere. `play` has commands of its own for that, since its user owns the machine.
- What a core cannot do is missing in the capabilities of its first answer. The calls for it come into the definition
  together with the code that answers them.

## Alternatives

- **Code of tonic or connect-rust for each service.** It writes the server around typed functions. But both need an
  async runtime, which a browser build does not have, so there would be two ways to answer.
- **[buffa](https://crates.io/crates/buffa) instead of prost.** Newer, with JSON included. prost is what
  tonic and most other tools for gRPC in Rust work with.
- **Code generated for REST**, as grpc-gateway does it. Another step of the build, and one more place that has to
  know each call. Translating by the definition costs time for each call, which is little next to what a run does.
- **Two ports, or a proxy for REST.** Two things to configure and to protect.
- **Listening without TLS beyond the machine, if asked for.** Behind a proxy on the same machine it is not needed, and
  anywhere else it shows the token.
- **Generated code in the repository.** The build would need two dependencies less. It could differ from the
  definition, and reviewers would have to read it.
- **Sending events to all who listen, as they happen.** Each slow reader needs a queue, and nobody could go on from
  where a connection broke.
