# 24. A phone with two gNBs keeps its signaling at the first

Date: 2026-12-28. Status: accepted.

## Context

The goal "Phones use two gNBs at once" asks for a second gNB that the first one adds, changes, swaps
and releases over Xn, and for traffic through either of them or split by flow. TS 37.340 allows many
ways to do that. Which one we take decides what the gNBs, the phone, the SMF and the recording look
like, so it is costly to change.

The simulated radio has no layers. A phone and a gNB exchange whole messages and whole IP packets.

## Decision

**What the second gNB carries**

- A flow is at one gNB at a time. The second gNB has a tunnel of its own from the UPF for the flows
  that it carries. TS 37.340 calls that a bearer that ends at the second gNB and uses only its radio
  (§4.2.2).
- No flow is split packet by packet, and the first gNB does not pass packets on, except those under
  way while a flow changes sides.

**Who talks to whom**

- All signaling of the phone goes through the first gNB. So does what the second one says to the
  phone.
- Only the first gNB talks to the AMF about the phone. The core sees one phone at one place, and a
  second tunnel for some of its flows.
- The phone sends packets of a flow to the gNB that has the flow. It accepts packets from both.

**What the phone can do**

- The phone says whether it can use two gNBs when it connects, and each gNB tells the next one in a
  handover (TS 38.331 §11.2.2). A gNB never asks one that cannot. Which bands go together is left
  out, because the radio model does not depend on it.

**What each gNB keeps**

- The first one keeps, for each second gNB of a phone, the numbers that name the phone on Xn, the
  sessions there, and the procedure under way. Phones without a second gNB have none of that.
- The second one keeps the phone as a guest, apart from its own phones. A guest has sessions and
  tunnels like any phone, but no connection to the AMF. The same gNB can be the first of one phone
  and the second of another.
- A guest takes a place in the cell, as a connected phone does (ADR 22). A full cell takes no guest. So
  it also refuses to become the first gNB of its own guest, which then stays as it is.
- Each try to add a second gNB has a new number at the first one, as each handover has. So an answer
  that comes late is never taken for that to another try.

**Procedures**

- One procedure at a time for each phone. What the core changes meanwhile waits for its end, however
  it ends. The first gNB refuses what the second asks for while it has a request of its own open,
  for which TS 38.423 §8.3.3.4 has an example.
- A new session is always at the first gNB, also if it has the number of an ended one that was at the
  second. If the second gNB cannot do what the core changed in a session, it has to stop.
- The second gNB gets the limit for all sessions of the phone when it is asked, and does not hear of
  a new one. No gNB limits the traffic of a phone yet.
- To end the second gNB always goes first, and nobody can refuse it. TS 38.423 §8.3.6.3 would allow
  a refusal.
- A handover of the phone goes before anything about its second gNB (§8.3.4.4 and §8.3.5.4). So the
  first gNB does not ask the core to send packets elsewhere while it prepares one. If it asked before that,
  the SMF does both, one after the other.
- A swap adds the new second gNB before it releases the old one (TS 37.340 §10.5.2). If the new one
  does not take the phone, the old one stays.
  The first gNB decides about every swap. TS 37.340 §7.2 leaves that to the second one if both are
  on the same channel, which would then send an `S-NODE CHANGE REQUIRED`. That is simpler here,
  because phones report only to their first gNB.
- Each request that is not answered ends by a timer at the side that sent it. The second gNB also
  has a timer until the phone has arrived. So either gNB forgets the phone without the help of the
  other.
- No message says which request it answers, and a repeated request to change sessions looks like a new
  one. So if a gNB gets an answer about sessions that it does not wait for, the two may not agree any
  more, and it ends the second gNB for that phone. Nothing tries to repair it.
- One lost, repeated or late message about sessions never leaves the two with different sessions. Two
  about the same change can, until the second gNB is ended. SCTP delivers each message once and in
  order (RFC 9260 §1), so only faults that a scenario asks for can do that.
- If a UPF does not know the tunnel of a session any more, only the gNB that sends there notices it. TS
  23.527 §5.3.3.1 leaves out what a second gNB does then. It gives the session back (§8.3.4), and the
  first one finds out with the next packet and tells the core.

**Packets when a session changes sides**

- The core learns the new tunnel only when the phone has arrived at the second gNB, or when the
  second gNB has agreed to give the session back. It gets one request at a time for each phone. What
  changes meanwhile waits, and then only the last state counts.
- Until the core sends to the new tunnel, the old gNB passes packets on in a tunnel over Xn. The end
  marker of the UPF closes that tunnel, so the phone gets its packets in order (TS 37.340 §10.2.2,
  §10.3.2 and §10.4.2).
- A session that comes back gets a new tunnel at the first gNB. In the old one, late packets for the
  second gNB could not be told from new ones for the first.
- In a swap, packets go from the old second gNB to the new one through the first (TS 37.340
  §10.5.2). So the two need no tunnel between them.
- The first gNB tells a second one to forget the phone only when the core has moved all tunnels away
  from it, or when the phone is gone. Without that word, the second one forgets the phone after 40
  seconds, so that packets still get through if one message between the first gNB and the core is lost. If two in a
  row are, the phone can get nothing from then on until the core answers.
- A second gNB can lose a session again before the core was asked to send packets there, or because the core
  refused. Then the UPF sends it no end marker, so the first gNB does, behind the last packet that it passes on.
  Without that, packets would wait a second for it.
- The first gNB says only once where it wants the packets of a session, whatever message that is in. So a second
  gNB always notes it, also if it has stopped or gone on to something else since.
- If a phone leaves its second gNB before the first one has said where it wants the packets, as when it is
  handed over to that same gNB, they wait there until it has.
- If the core refuses to send packets to the second gNB, the session goes back. If it refuses to
  send them back to the first, that one asks up to three times, a second apart, and then gives up.
- If the core does not answer, the first gNB asks again every 30 seconds. It never takes silence for a
  refusal, because the core may have moved the packets. If they were to go to the second gNB, the session
  goes back after three times. For packets that have to come back, the first gNB asks until it gets an
  answer. Until then it takes them in each tunnel that the session has had, and for 40 seconds also those that
  the second gNB still gets. A refusal does not end that, because it does not say in which of them they
  come.
- An answer has to name all sessions of the request (TS 38.413 §8.2.5.2). If it does not, it belongs to
  another request, and the first gNB goes on waiting. Requests have no numbers, so if a scenario delays a
  copy of a request until after a later one, the core takes the copy for the newest wish. The packets then
  go to the wrong gNB. SCTP does not let that happen.

**Quiet phones**

- Only the first gNB lets a phone go that sends and gets nothing. It cannot see the packets at the
  second one, which therefore says when the phone is quiet there and when not any more (TS 38.423
  §8.3.11).

**Keys**

- The key for the second gNB comes from that of the first and a counter (TS 33.501 §6.10.3 and Annex
  A.16). The counter goes up with each try, also with one that fails, and starts again when the
  first gNB gets a new key. That never happens while the phone has a second gNB, so no message
  changes the key of a guest. The second gNB refuses one that wants to.
- The phone proves to the second gNB that it has the key, in the same way as after a handover. So
  only a phone with a place on the map can use two gNBs, because the others have no keys for the
  radio.

**When something is lost**

- If the phone loses the second gNB, it tells the first, which takes the traffic back (TS 37.340
  §7.7).
- If it loses the first, it connects anew, and the second gNB lets it go. It does not ask for help
  through the second one, which TS 37.340 §7.7 leaves optional.

**Who decides**

- The first gNB decides, from what the phone reports or a step of the timeline says. The second one
  asks for a change only if a step says so, if it cannot serve the phone any longer, or if the phone
  did not come.
- The phone reports gNBs that it hears better than a limit (event A4, TS 38.331 §5.5.4.5), a second gNB that
  it hears worse than another limit (A2, §5.5.4.3), and gNBs that it hears clearly better than the second one. That
  is the inequality of A3 (§5.5.4.4) with the second gNB as the serving one. 3GPP leaves the limits to the
  network, so a scenario can set them.
- All sessions of the phone go to its second gNB, because nothing says yet which should stay, and a second gNB
  without any has no use. A session that opens later stays at the first one.

## Consequences

- A session with one flow can use either gNB, but not both. To split it needs sessions with several
  flows (#1053).
- The recording shows the real way of each packet, because each tunnel ends where the flow is.
- A flow that changes sides changes its tunnel in the UPF. The core has to take part in that, as in
  a handover, and packets under way need the same care.
- Packets from the phone can overtake each other when a session changes sides, because the two ways
  to the UPF differ in length. Nothing puts them in order again.
- A packet that the phone sends to the second gNB in the moment in which it has to leave it can get
  lost, if the core and the gNBs are faster than the radio (#1194).
- If an end marker gets lost, packets in the new tunnel wait up to a second. If messages between the
  gNBs get lost, a few packets can get lost too. A few can come too late if the core refuses a new
  tunnel.
- A phone can lose what it gets from its second gNB if it is quiet for so long that the first one lets it rest at
  the same moment. The word that it is not quiet any more takes the way between the gNBs once.
- More throughput for one flow, and sending each packet twice for reliability, are impossible.
  Either would need a model of the radio layers, which would have to say that it is one.
- A gNB has two kinds of phones. Code that asks whether a phone is here has to say which kind it
  means.
- 4G with 5G (EN-DC) can use the same roles, but other messages.

## Alternatives

- **Tunnels that end at the first gNB,** which passes packets on over Xn. The core would notice
  nothing, and it needs no change of the tunnel. But the goal wants the core to send traffic to
  either gNB, and the recording would show only a detour.
- **Split bearers.** They are what most networks use for speed. Without radio layers, the share of
  each gNB would be made up.
- **Signaling over the second gNB too** (SRB3, split SRB). It saves a step for some changes, and
  helps when the first gNB is lost. It doubles the ways that a message can take, for little that
  shows in the data.
- **A guest as a normal connection.** Less code at first, but each place that talks to the AMF would
  have to leave guests out, and forgetting one would be a fault in the core.
- **The second gNB decides about changes itself,** from reports that the phone sends to it. Real
  networks do so within its own cells. A simulated gNB has only one cell.
