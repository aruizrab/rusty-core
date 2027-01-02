# 25. IPsec outside of the program protects N2 and N3, and DTLS comes later

Date: 2026-12-30. Status: accepted. The maintainer decided to leave DTLS out for now.

## Context

What goes over N2, N3 and N4 has to be protected against reading, changes and replay (TS 33.501 §9.2, §9.3 and §9.9),
unless the place is physically secure. N2 carries keys of phones, and nothing in N2 and N3 proves who a gNB is. The
specification asks for this:

| Interface | IPsec with certificates | DTLS |
|---|---|---|
| N2, between gNB and AMF | Has to be supported. A gateway may end it on the side of the core | Has to be supported too, as in IETF RFC 6083 |
| N3, between gNB and UPF | The same | |
| N4 and N9, inside of the core | The same | |

Whether to use it is up to the operator. The core must not need a kernel module or special rights
([ADR 4](0004-no-kernel-dependencies.md)), and `unsafe` code is forbidden.

DTLS as in RFC 6083 has two problems. It limits a message to 16,384 octets, and it needs authenticated chunks
(IETF RFC 4895), which our own SCTP does not have. The IETF works on a
[successor](https://datatracker.ietf.org/doc/draft-ietf-tsvwg-sctp-dtls-chunk/) without that limit, which was a draft in
version 07 on the day of this decision.

Of the outside radios that the goals name, UERANSIM and PacketRusher have no DTLS. OCUDU has the one of RFC 6083 since
release 26.10, but [only between its own parts and to other gNBs](https://gitlab.com/ocudu/ocudu/-/tree/28e90928c728ccc2a13982007be309744198b529/configs/dtls)
(F1-C, E1 and Xn-C), not on N2. That is from its source on the day of this decision, nobody ran it.

## Decision

- **IPsec is the job of another program**, a gateway as the specification allows, not of ours. That meets what it asks of
  the core for IPsec on N2 and N3.
- **We ship and test one setup**, with strongSwan and the algorithms of TS 33.210 §5.3 and §5.4. It is in
  [`deploy/ipsec`](https://github.com/aruizrab/rusty-core/tree/v0.11.0-rc.1/deploy/ipsec), and [the guide](../run.md#links-to-other-machines) explains it. For every pull
  request, `scripts/check-ipsec.sh` connects UERANSIM through it.
- **`run` warns** if N2 or N3 leaves the machine, until the configuration says that something protects them. The core cannot
  see that itself.
- **DTLS on N2 is missing**, which is a [deviation](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/goals.md#where-the-plan-deviates) from TS 33.501 §9.2.
  [#1034](https://github.com/aruizrab/rusty-core/issues/1034) takes it up when the successor is an RFC, or when somebody has
  a radio that needs DTLS.
- **N4 and N9 need nothing yet**, because they stay inside of one process. Once they leave it, a gateway may protect them
  too, or the network of the cluster if it uses IPsec. [#301](https://github.com/aruizrab/rusty-core/issues/301) decides how.

## Consequences

- The core still needs no rights and no kernel module for this. The machine of the gateway does: strongSwan sets up the
  IPsec of the kernel.
- Whoever connects radios on other machines has one more program to set up, and a mistake there is not seen by the core. The
  firewall of the setup drops what is not in IPsec, so a mistake breaks the link instead of opening it.
- A radio that insists on DTLS cannot connect. We know of none. One without IPsec of its own needs a gateway on its side,
  as UERANSIM has it in our setup.
- Lists of revoked certificates are missing in our setup. An authority of the user's own can have them.

## Alternatives

- **DTLS as in RFC 6083 now.** It would follow the text of today. But our own SCTP would need
  authenticated chunks, our program would need access to those of the kernel, and the successor is meant to replace it.
  None of the three radios has it on N2, so an unmodified one could not test ours. OCUDU may be a small step away from
  that, because its N2 uses the same SCTP code as its links with DTLS.
- **IPsec in our program, in user space.** Much code that decides about security, for little use in research, while programs
  for it exist. It would also need a raw socket.
- **WireGuard.** Easier to set up, but 3GPP does not name it.
