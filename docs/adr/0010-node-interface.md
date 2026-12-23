# 10. Nodes return effects, and one queue orders everything

Date: 2026-12-23. Status: accepted.

## Context

ADR 2 decides that every function is a state machine behind
`handle(input, &mut Ctx)`. Every function will be written against that interface,
and the order of deliveries becomes part of the bytes of every dataset. Both are
costly to change later.

## Decision

- **`Ctx` records effects.** Sends, timers and events become a list that the
  runtime applies after `handle` returns. The same node runs on any runtime, and
  a test can read the list.
- **The `Node` trait requires serialization** of the node, its messages and its
  timers. State that cannot be saved does not compile.
- **A runtime holds one node type.** A mixed simulation uses an enum of nodes,
  and `Ctx::delegate` converts the effects of the inner node.
- **Inputs are delivered by time, then by request.** Each request takes the next
  number of one counter. That number also identifies the input, so that events
  can name their cause.
- **Messages take no time by themselves.** Delay and loss belong to the hooks of
  the event bus and to the radio model.
- **Node identifiers come from the scenario**, not from the order of creation,
  and select a `ChaCha8` stream under the seed of the run. A new node leaves the
  random numbers of the others unchanged.

## Consequences

- A node learns nothing about the result of a send, as on a real network.
- Nodes that answer each other at once, or set timers without a delay, can keep
  virtual time still forever. Callers can limit the number of steps.
- A new node leaves the random numbers of others alone, but its messages can
  still change what they do.
- Changing the generator, the way streams are chosen or the order changes the
  output of every scenario.

## Alternatives

- **`Ctx` as a trait that acts at once.** Saves a small list per input, but makes
  every signature generic and every test need a fake runtime.
- **Boxed trait objects instead of an enum.** Easier to combine, but they cannot
  be restored from a snapshot without a registry of types.
- **One random generator for the run.** Less memory, but any change to one node
  changes all others.
