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
- **TCP will need a stack in user space** that ends the connection of the phone, and opens one of its own to the host.
- **Only public addresses are open.** Closed are the special ranges of IETF RFC 6890, multicast, the address where Azure
  answers its machines, each address of the machine itself, and those of the listed gNBs. The configuration can open more. An entry opens a
  special range only if it lies inside it, so `0.0.0.0/0` does not open the network of the user or the secrets of a cloud.
- **The port of GTP-U is closed everywhere.** Packets of phones come from the address of the core, so a gNB would take
  a forged one for a packet of the UPF. Not every gNB is on a list.
- **The number of conversations is limited**, for each phone and in total. If there are too many, one of the
  phones with the most gives up the one in which it was silent for longest.
- **The core does not know about this.** For the UPF, a data network is a node, simulated or
  [outside](0015-real-time.md). Its packets are events as all others.

## Consequences

- It runs in a container without any right. Where the kernel forbids pings to normal users, only pings are missing.
- Hosts see the address of the machine and not of the phone, and cannot begin a conversation.
- Everything that is in a packet but not in a socket gets lost: options, the hop limit and marks for priority. So
  `traceroute` does not work, and a phone does not hear that a host cannot be reached ([#393](https://github.com/aruizrab/rusty-core/issues/393)).
- IPv6 is missing, as in the whole user plane so far.
- Nobody can tell from inside which public addresses lead back to the user's own network. Such a service has to be
  protected like from any stranger.

## Alternatives

- **A TUN device.** The kernel does all the work, and fast. But it needs the right to configure the network, and rules
  in the firewall to be safe. It comes as an option ([#29](https://github.com/aruizrab/rusty-core/issues/29)).
- **Raw sockets.** They need the same right as our SCTP. The kernel would not know about these conversations, so it would
  answer their packets as mistakes and could use the same ports.
- **One socket for each port of a phone, for all hosts.** It would let phones find each other through a third host. But
  then strangers can send to a phone, and nothing here needs it.
- **Closing nothing, and leaving that to the firewall.** Most users would have none, and find out too late.
