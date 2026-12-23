# Architecture

This is the intended design. Nothing here is implemented yet. The reasons behind the main choices are in
the [decision records](adr/).

## Baseline

- 5G standalone only, on Linux.
- Specification text: 3GPP Release 19, the latest frozen release. Implemented behavior: the basic
  procedures that have existed since Release 15. Later features are added one at a time, by issue.

## Functions

| Function | Role in Rusty Core | From |
|---|---|---|
| AMF | Terminates signaling from radios (N2) and phones (N1); registration, mobility | v0.1.0 |
| AUSF, UDM, UDR | Authentication and subscriber data, stored in an embedded database | v0.1.0 |
| SMF | Data sessions, IP addresses, control of the UPF | v0.2.0 |
| UPF | Forwards user traffic between the radio (N3) and the data network (N6) | v0.2.0 |
| NRF | Discovery and access tokens, needed only when functions run separately | v0.4.0 |
| PCF | Dynamic policy; until it exists the SMF applies local policy, which [TS 23.502 clause 4.3.2](https://itecspec.com/spec/3gpp-23-502-4-3-2-pdu-session-establishment) allows | v0.5.0 or later |

## Shape

```mermaid
flowchart LR
  UE[Phone] -. N1 .-> gNB
  gNB -- "N2: NGAP / SCTP" --> AMF
  gNB -- "N3: GTP-U / UDP" --> DP
  subgraph control [rusty-core, control plane process]
    AMF <--> AUSF
    AMF <--> SMF
    AUSF <--> UDM
    AMF <--> UDM
    SMF <--> UDM
    UDM <--> UDR[(UDR: SQLite)]
  end
  subgraph user [rusty-core-upf, user plane process]
    PFCP[PFCP agent] --> DP[Datapath]
  end
  SMF -- "N4: PFCP / UDP" --> PFCP
  DP -- N6 --> DN[Data network]
```

There are two processes. The control plane needs no special privileges. The user plane needs network
administration rights, so it is isolated and speaks standard PFCP from the start.

## Rules

1. **Protocol logic does no I/O.** Each function is a state machine that takes an event (a message, or a
   timer that fired) and returns effects (send this, start that timer). Sockets, clocks, randomness and
   storage are supplied from outside, so any call flow can be replayed in a fast, repeatable unit test.
2. **Functions talk through service traits.** The traits follow the operations of the 3GPP service
   specifications (TS 29.5xx). The first implementation is a direct call in the same process. The HTTP/2
   implementation comes in v0.4.0 without changes to the logic.
3. **Codecs stay behind our own boundary.** Types from third-party codec crates do not leak into the
   functions, so a codec can be replaced.
4. **All network input is hostile.** Decoders never panic and never allocate from an unchecked length.
   Every decoder has a fuzz target before it is used. `unsafe` is denied except in the crates that
   talk to the kernel.
5. **Secrets are typed.** Long-term keys, session keys and permanent subscriber identities cannot be
   logged by accident, and long-term keys are encrypted at rest.
6. **Every procedure names its clause.** Code and tests cite the specification number and clause that
   they implement, and the pinned specification version is recorded in the repository.

## Testing

| Level | What | When |
|---|---|---|
| Unit | State machines, published cryptographic test vectors | Every pull request |
| Fuzzing | Every decoder that reads from the network | Short run on every pull request, long run on a schedule |
| End to end | [UERANSIM](https://github.com/aligungr/UERANSIM), then [PacketRusher](https://github.com/HewlettPackard/PacketRusher), run as separate unmodified programs | Every pull request, if CI runners allow it |
| Real stack | [OCUDU](https://docs.ocudu.org/pdf/ocudu-tutorials.pdf) gNB, first without radio hardware, then with a phone | From v0.3.0 |

## Open questions

- Do CI runners allow kernel SCTP? End-to-end tests depend on it.
- Adopt existing Rust codecs for NAS and NGAP, or generate our own?
- May 3GPP's ASN.1 and OpenAPI files be redistributed here? Until that is confirmed, none of them are
  committed.
