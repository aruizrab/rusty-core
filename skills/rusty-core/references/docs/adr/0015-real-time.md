# 15. Real time uses the scheduler of the simulation

Date: 2026-12-26. Status: accepted.

## Context

In `run` mode the core works on the wall clock, and radios from outside connect to it
([ADR 3](0003-one-codebase-three-modes.md)). It has to order inputs, keep timers, number events, name their
causes, measure and record, as `sim` does. An async runtime with a task for each function is the usual way to
build a server.

## Decision

- **`run` is the scheduler of `sim`.** The program moves its time forward to that of a monotonic clock, waits
  for the next timer or the next packet, and hands in what arrives.
- **Nodes can be outside.** The program names groups of node identifiers. A message to such a node leaves the
  scheduler and waits to be sent. Its arrival is an event as for any other node, so captures, tables and
  measurements need no second version.
- **The source of random numbers is part of the type.** `sim` uses a seed, and `run` the operating system. A
  core that was built with one cannot draw from the other.
- **One thread runs all functions.** Other threads only read and write sockets and files.

## Consequences

- A fault found with an outside radio happens in the same code as in a simulation, and a recording of it has the
  same files.
- `run` cannot use more than one core of the processor for the functions. A simulation of 100,000 phones is
  faster than real time that way, but recording everything can take that lead away
  ([performance](../performance.md)). User traffic is the first thing that could need more.
- An input that takes long to handle delays all others. No function waits for anything while it handles one.
- The clock only decides when something is handled. A timer keeps the time for which it was set, also if the
  program gets to it a little later.
- Such a run cannot be repeated, because nobody can repeat what the radios outside did and when.

## Alternatives

- **An async runtime, with a task for each function.** Uses several cores. But it orders inputs in its own way,
  so everything that records and explains a run would exist twice, and a fault could depend on the mode.
- **Outside radios as nodes of our own that hold a socket.** Nodes would do I/O, which
  [ADR 2](0002-deterministic-state-machines.md) rules out.
- **A seed from the operating system.** A generator that starts from 256 random bits would be as good. Numbers
  straight from the system need no argument about that, and leave nothing in memory from which earlier ones
  follow. They cost a system call each, which does not matter at the rate at which phones register.
