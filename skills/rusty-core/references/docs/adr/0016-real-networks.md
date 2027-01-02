# 16. Phones reach real networks through ordinary sockets

Date: 2026-12-26. Status: accepted.

## Context

[ADR 4](0004-no-kernel-dependencies.md) says that packets of phones leave the core through ordinary sockets and
without privileges. A socket carries data and not packets, so something has to turn one into the other. And whatever a
phone sends then comes from the machine of the core, which can reach more than a stranger should: its own services, the
network around it, and the addresses at which clouds tell their machines secrets.

## Decision

- **The simulated host stays the default.** One line in the configuration opens real networks.
- **Each conversation of a phone has a connected socket.** A conversation is a pair of addresses and ports, or a pair of
  addresses and an identifier for pings. Only what this one host sends gets to the phone: the kernel sees to that for
  UDP, and the program for pings. Pings use the ICMP
  sockets that Linux has for normal users. Neither needs a network stack, because each packet stands alone.
- **Through sockets, TCP needs a stack in user space.** It ends the connection of the phone, and the kernel opens another one to the host.
  The phone is connected only once the host is, and what happens to one connection happens to the other.
  [smoltcp](https://github.com/smoltcp-rs/smoltcp) does it. It is maintained, needs no `unsafe` of ours, and has a switch to
  wait with the answer to the phone. Each connection has an instance of its own, so that a full or broken one cannot
  hold up others. The maintainer accepted its license, 0BSD, for it and for `managed`, on which it is built ([#29](https://github.com/aruizrab/rusty-core/issues/29)), and later for [every library](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/GOVERNANCE.md#merging).
  After a loss, it often waits a whole second before it sends a packet again. So the program watches the answers of the phone
  and has it send again after about two round trips, as IETF RFC 8985 suggests.
- **Only public addresses are open.** Closed are the special ranges of IETF RFC 6890, multicast, the address where Azure
  answers its machines, each address of the machine itself, and those of the listed gNBs. The configuration can open more. An entry opens a
  special range only if it lies inside it, so `0.0.0.0/0` does not open the network of the user or the secrets of a cloud.
- **The port of GTP-U is closed everywhere.** Packets of phones come from the address of the core, so a gNB would take
  a forged one for a packet of the UPF. Not every gNB is on a list.
- **With sockets, the number of conversations is limited**, for each phone and in total. If there are too many, one of the
  phones with the most gives up the one in which it was silent for longest.
- **A TUN device is an option**, for those who may configure the machine. Somebody else makes it, and the program only opens
  it, so it still needs no rights. It checks each packet as with sockets, so nobody depends on a firewall for that.
  Opening a device needs `unsafe`, which this repository forbids. [tun-rs](https://github.com/tun-rs/tun-rs) does it. It is
  maintained and widely used, while the smaller
  [tappers](https://github.com/pkts-rs/tappers) has had no release since November 2024.
- **The core does not know about this.** For the UPF, a data network is a node, simulated or
  [outside](0015-real-time.md). Its packets are events as all others.

## Consequences

- It runs in a container without any right. Where the kernel forbids pings to normal users, only pings are missing.
- With sockets, hosts see the address of the machine and not of the phone, and cannot begin a conversation.
- With sockets, everything that is in a packet but not in a socket gets lost: options, the hop limit and marks for priority. So
  `traceroute` does not work, and a phone does not hear that a host cannot be reached by a ping or UDP ([#393](https://github.com/aruizrab/rusty-core/issues/393)).
- With sockets, hosts see the TCP of the kernel and not that of the phone. What the phone knows to have arrived may still be on the
  way to the host.
- IPv6 is missing, as in the whole user plane so far.
- Nobody can tell from inside which public addresses lead back to the user's own network. Such a service has to be
  protected like from any stranger.

## Alternatives

- **Only a TUN device.** The kernel does all the work, for every protocol. But somebody needs the right to configure the
  network, which clusters often forbid.
- **Raw sockets.** They need the same right as our SCTP. The kernel would not know about these conversations, so it would
  answer their packets as mistakes and could use the same ports.
- **One socket for each port of a phone, for all hosts.** It would let phones find each other through a third host. But
  then strangers can send to a phone, and nothing here needs it.
- **Closing nothing, and leaving that to the firewall.** Most users would have none, and find out too late.
