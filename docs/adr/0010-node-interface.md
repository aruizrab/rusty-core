# 10. Nodes return effects, and one queue orders everything

Date: 2026-12-23. Status: accepted.

## Context

[ADR 2](0002-deterministic-state-machines.md) decides that every function is a state machine behind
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
  number of one counter.
- **The same counter numbers every event.** Sending and receiving a message are
  two events, and the second names the first as its cause. Setting a timer and
  its expiry work the same way. What a node does names the input it was handling.
- **Numbers do not depend on observers.** A node's report takes a number even if
  nobody listens. Otherwise watching a run would change its saved state.
- **Observers borrow events and cannot influence a run.** Nothing is copied or
  encoded unless a reader does it, and nodes do not build reports without one.
- **Observers get messages without their keys.** Messages serialize with their
  keys, because a snapshot needs them. So an observer gets a wrapper, `Observed`,
  that does not serialize and whose `Debug` hides keys. `without_keys` gives a copy
  with zeros for the keys, and `with_keys` is the explicit way to the original.
  Every message type has to say what its keys are, through `HideKeys`. Timers have
  to be `Copy`, which types that hold keys are not.
- **Messages take no time by themselves.** Delay and loss belong to hooks and to
  the radio model. A hook that changes, delays or drops a message is part of
  the runtime, between sending a message and queueing it. It is not an observer,
  because its state must be in snapshots.
- **What a hook does is an event.** It names as its cause the sending of the message, or the
  hook's event before it, and what arrives in the end names it. So the consequences of a
  fault can be found by following causes. A message lost with its connection names that loss.
- **Node identifiers come from the scenario**, not from the order of creation,
  and select a `ChaCha8` stream under the seed of the run. A new node leaves the
  random numbers of the others unchanged.

## Consequences

- A node learns nothing about the result of a send, as on a real network. [Limits](0022-limits-and-congestion.md#consequences)
  add three exceptions, all inside one device.
- Nodes that answer each other at once, or set timers without a delay, can keep
  virtual time still forever. Callers can limit the number of steps.
- A new node leaves the random numbers of others alone, but its messages can
  still change what they do.
- Numbers in the stream rise but have gaps, for example where a node was added or
  a timer to cancel was already gone.
- The compiler stops code that stores a message as it is. It cannot check that
  `without_keys` finds every key, nor that an event that a node reports has none.
  Tests and reviews have to.
- An NGAP message that cannot be read is stored as zeros, because nobody can say
  where it holds a key.
- RES\*, the answer of a phone, stays in the NAS message that carries it, because
  it crosses the radio in clear there. Between core functions it is hidden.
- An observer that stores a message pays for a copy, and for decoding it if it is
  NGAP.
- Changing the generator, the way streams are chosen or the order changes the
  output of every scenario.

## Alternatives

- **`Ctx` as a trait that acts at once.** Saves a small list per input, but makes
  every signature generic and every test need a fake runtime.
- **Boxed trait objects instead of an enum.** Easier to combine, but they cannot
  be restored from a snapshot without a registry of types.
- **Messages that do not serialize keys.** Nobody could store one by mistake, but
  a restored snapshot would lack the keys of messages under way.
- **A second set of types without keys.** The type would show what is missing, but
  each message would exist twice.
- **A counter in each observer.** Simpler nodes, but a snapshot would lose it, and
  two observers of one run could not refer to the same event.
- **One random generator for the run.** Less memory, but any change to one node
  changes all others.
