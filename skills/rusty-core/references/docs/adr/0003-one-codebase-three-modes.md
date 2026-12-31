# 3. One codebase, three modes

Date: 2026-12-23. Status: accepted.

## Context

Simulation needs one process and virtual time. Outside simulators need real sockets and real time. A
cluster needs separate processes with standard interfaces. Three implementations would drift apart.

## Decision

The same function crates run in all modes, and only the runtime around them changes. Functions call each
other through typed requests and responses that follow the operations of the 3GPP service specifications (TS 29.5xx).
In one process these are direct messages through the scheduler; in `distributed` mode they become HTTP/2.
Once that exists, a setting chooses the same HTTP/2 inside one process, which is slower but closer to a real core.
The order is `sim`, then `run`, then `distributed`.

## Consequences

- A bug found with an outside simulator can be replayed in simulation.
- Until `distributed` exists, no function can be exchanged with another project's, and the project must say so.
- Pause, step, snapshot and fork exist only in `sim`. Clients ask what a core supports.
- The NRF is of little use before `distributed`, so it waits until then.

## Alternatives

- **Separate services from the first day.** Standard, but early effort goes into plumbing and
  reproducibility is lost.
- **Simulation only.** Much simpler, but nobody independent would ever check our behavior.
