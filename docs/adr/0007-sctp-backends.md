# 7. Our own SCTP in user space, and the kernel's where it is loaded

Date: 2026-12-23. Status: accepted.

## Context

N2 runs over SCTP. [ADR 4](0004-no-kernel-dependencies.md) says that
no kernel module may be required, so SCTP runs in user space over a raw IP socket. This record amends
that decision for N2: user space alone is not enough. A full association had never been tested. [Issue #9](https://github.com/aruizrab/rusty-core/issues/9) tested it
against the SCTP of a stock Ubuntu kernel (6.8) in a virtual machine.

**It works where the kernel has no SCTP.** On a host built without it, a container with only `NET_RAW`
completed associations in both roles, exchanged an NG Setup request and response, and echoed 1,000
messages of 3,000 bytes, also with 3% of packets dropped in each direction.

**It does not work where the kernel's SCTP module is loaded.** The kernel sees the same packets, finds no
association of its own and answers with ABORT. New associations are refused, and loading the module cut a
running one at once. The module acts on every container of the node. Any program can cause this: on a
GitHub runner, a pod without privileges loaded the module just by opening an SCTP socket. Kubernetes
[describes the same conflict](https://www.kubernetes.dev/resources/keps/614/) and concludes that the two
cannot share a node.

## Decision

**1. Support both transports and choose at startup.**

| Order | Condition | Transport | Needs |
|---|---|---|---|
| 1 | The module is loaded (`/proc/net/sctp` exists) | Kernel | No privileges |
| 2 | A raw socket can be opened | User space | `NET_RAW` |
| 3 | An SCTP socket can be opened, which may load the module | Kernel | No privileges |
| 4 | None of these | None: N2 to outside radios is unavailable, and the error says why | |

Trying the kernel comes third because it can load the module, which would break other user space SCTP on
the node. If the module appears later, N2 moves to the kernel transport and radios have to reconnect.

**2. Write our own subset of SCTP** as a state machine without I/O, instead of extending a library.

| | `sctp-proto` 0.11.0 | `dcsctp` 0.1.18 | Our prototype |
|---|---|---|---|
| Association with the kernel, both roles | Yes | Yes | Yes |
| Sends NGAP's payload identifier, 60 | No, sends 58 | Yes | Yes |
| Accepts a peer that lists two addresses | No | Yes, ignores the second | Yes |
| Continues when one of two paths fails | Not reached | No | Yes, in both roles |
| Time comes from the caller | As `Instant`, which cannot be created in the browser | Yes | Yes |
| Random numbers | One source per process | One source per thread | Part of its state |
| State can be saved at any moment | No | Only when idle enough, and it closes the socket | Plain data |
| Size without tests | About 13,000 lines | About 13,000 lines | 864 lines, incomplete |

The first four rows were tested, the others come from reading the code.

[TS 38.412 clause 7](https://itecspec.com/spec/3gpp-38-412-7-transport-layer) requires an endpoint to
support a peer with several addresses. Neither library has a notion of paths, and that touches
retransmission, congestion control and heartbeats, so adding it means maintaining a fork of code made
for WebRTC. Neither keeps its state in a form we can snapshot, which our state machines must allow.

`dcsctp` is the better of the two. It is the fallback if our own turns out harder than expected, and a
second implementation to test against until then.

## What each cluster needs

[sctp.md](../sctp.md) lists it.

## Consequences

- No module is ever required, but N2 is not independent of the node: where the kernel has no SCTP
  **and** the cluster forbids `NET_RAW`, outside radios cannot attach. The simulated radio is unaffected.
- The core must use the kernel transport on nodes where another program uses kernel SCTP.
- We maintain a transport protocol: [#85](https://github.com/aruizrab/rusty-core/issues/85). Choosing the
  transport is [#86](https://github.com/aruizrab/rusty-core/issues/86).
- The kernel does not always fill in SCTP checksums between containers on one machine. The module is
  loaded in that case, so the order above avoids the problem.
- With the timer defaults of RFC 9260, switching paths takes about a minute. Ours will be configurable.
- In CI, simulators can use the kernel's SCTP: GitHub's `ubuntu-24.04` runner has the module. Testing our
  user space SCTP needs the simulator in its own virtual machine, and the runner offers `/dev/kvm`.

## Not tested

- UERANSIM, PacketRusher and srsRAN or OCUDU. The peer was a small program of ours on the kernel's SCTP.
- A pod against a kernel peer outside its cluster. In Kubernetes (kind), both ends were user space, pod to
  pod and through a Service. After the module was loaded there, one short association still completed,
  because the kernel's ABORT carried a bad checksum. That is luck and not a reason to rely on it.
- Managed clusters, OpenShift, other container runtimes and other network plugins.
- Long runs and high rates.

Since then our own SCTP is written ([#85](https://github.com/aruizrab/rusty-core/issues/85)), in `crates/pure/sctp`.
`scripts/check-sctp.sh` tests it in CI against the kernel of Ubuntu 24.04 in both roles, over IPv4 and IPv6, with
10% of packets lost, with one of several addresses failing, and with a restart of either side. Hostile input is
covered by tests and fuzzing.

The choice is written too ([#86](https://github.com/aruizrab/rusty-core/issues/86)), in `crates/native/transport`.
The same script tests all four rows of the table above, moving to the kernel while running, and a normal user with
and without `NET_RAW`. For the sockets it uses two libraries, so that we need no `unsafe`:

- **`rustix`** for the raw sockets. It is widely used, and also raises the capability.
- **`lksctp`** 0.3.0 for the kernel's SCTP. It is new and has few users, but it is small, depends only on `libc`,
  and reports every event that we need with several addresses. The others we looked at miss some of that or need an
  async runtime. Only one file of ours uses it, and the tests cover that file against a real kernel.

With the kernel, each association gets a socket and a thread of its own. Otherwise all of them would share the
buffer for sending, and one peer that takes nothing could stop N2 for everybody.

## Alternatives

- **User space only.** Breaks on every node where something has loaded the module.
- **Kernel only.** Breaks on nodes without the module, such as Google's Container-Optimized OS, which
  [does not support SCTP](https://docs.cloud.google.com/kubernetes-engine/docs/how-to/deploy-workloads-with-sctp).
- **Block the kernel's ABORT with a firewall rule.** Needs `NET_ADMIN`, a stronger privilege.
- **SCTP inside UDP (RFC 6951).** Needs no privileges, but the radio has to support it too.
