# 4. No required kernel modules or special kernel features

Date: 2026-12-23. Status: accepted, amended for N2 by [ADR 7](0007-sctp-backends.md).

## Context

A container image should run on any Linux node without preparing it. Some cores need a custom kernel
module on the host, such as the `gtp5g` module that
[PacketRusher](https://github.com/HewlettPackard/PacketRusher) also uses. Two less obvious dependencies
exist:

- **SCTP**, which carries N2, normally uses the kernel's `sctp` module. It is not always there. On Google
  Kubernetes Engine, nodes with Container-Optimized OS
  [do not support SCTP](https://docs.cloud.google.com/kubernetes-engine/docs/how-to/deploy-workloads-with-sctp),
  and other nodes must load the module.
- **eBPF/XDP and TUN devices**, the usual ways to forward packets quickly, need privileges, and eBPF also
  depends on the kernel version and configuration.

## Decision

Nothing we ship requires a kernel module, eBPF or a TUN device.

- **N2:** SCTP is implemented in user space over a raw IP socket. This needs the `NET_RAW` capability and
  no module. ADR 7 adds the kernel's SCTP for nodes where its module is loaded, because it breaks ours there.
- **N3 and N4:** ordinary UDP sockets.
- **N6:** a user space network stack that opens ordinary sockets for the traffic of phones, and needs no
  privileges. A TUN device is an optional alternative for those who can use one.

A quick test on a machine without kernel SCTP confirmed that a raw socket receives SCTP packets there and
that the kernel sends no rejection. ADR 7 has the results of full associations.

## Consequences

- The same SCTP code produces genuine transport bytes in simulation and in the browser.
- We take on a transport protocol, which is serious work. Existing Rust implementations were built for
  WebRTC and do not fit, as ADR 7 found.
- Some clusters forbid `NET_RAW`. There N2 cannot work this way, and the documentation must say so.
- Some cluster networks filter or cannot translate SCTP packets. We cannot fix that from a container.
- Outside simulators such as UERANSIM still need kernel SCTP on their own machine.
- User traffic will be much slower than with a kernel or DPDK forwarder. That is acceptable, because the
  product is the data and not the throughput.

## Alternatives

- **Require the kernel's SCTP module.** Far less code and well tested, but breaks the promise on nodes
  that lack it. ADR 7 uses it only where it is already there.
- **eBPF/XDP user plane.** Fast, but it is a privileged kernel dependency. It can only ever be an option.
