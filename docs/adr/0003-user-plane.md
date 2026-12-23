# 3. A separate user plane, in user space first and eBPF later

Date: 2026-12-23. Status: accepted.

## Context

The UPF handles every user packet and needs elevated privileges. The fast options on Linux are eBPF/XDP
and DPDK. In a [2026 comparison on one UPF](https://arxiv.org/html/2608.14589), AF_XDP and DPDK were
close at two workers (6.47 and 5.56 million 64-byte packets per second), while ordinary AF_PACKET sockets
managed 0.25 million. DPDK pulled ahead only with more workers, and it needs a dedicated network card.

## Decision

The UPF is a separate process controlled over PFCP. Its first datapath is a plain user space loop with a
UDP socket and a TUN device. An eBPF/XDP datapath written with [aya](https://github.com/aya-rs/aya) comes
in v0.5.0 behind the same internal interface. DPDK is not planned.

## Consequences

- The first datapath runs on any Linux machine and is easy to debug, but it will be slow.
- The simple datapath stays as the reference that the fast one is tested against.
- The comparison above measured AF_XDP sockets, not packet forwarding inside the kernel, so it suggests
  but does not prove what v0.5.0 will reach. We publish only numbers we measure ourselves.

## Alternatives

- **eBPF from the start.** Avoids building two datapaths, but makes every early bug harder to find.
- **Reuse an existing UPF.** Remains possible because N4 is standard, and is useful as an interoperability
  test.
