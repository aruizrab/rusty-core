# 8. Adopt a PFCP codec, write the GTP-U codec

Date: 2026-12-23. Status: accepted.

## Context

PFCP (TS 29.244) carries the rules that the SMF installs in the UPF, and GTP-U (TS 29.281) carries user
packets. Both decoders read hostile input. Function crates and the codec crate they use must build for
wasm without the standard library, as ADR 6 proposes
([#62](https://github.com/aruizrab/rusty-core/pull/62), not merged when this was written).

Two published PFCP crates exist, `rs-pfcp` 0.5.0 and `oxirush-pfcp` 0.1.0, and one GTP-U codec,
`oxirush-gtp-u` 0.3.0. Others only dissect, or are empty. All three are Apache-2.0 with one owner each,
and no crate on crates.io depends on them. We ran them on 213 PFCP messages captured from Open5GS and
free5GC, which `oxirush-pfcp` ships with its tests, and on 41 test vectors of
[go-pfcp](https://github.com/wmnsk/go-pfcp).

| | `rs-pfcp` | `oxirush-pfcp` |
|---|---|---|
| Captured messages decoded | 213 of 213 | 213 of 213 |
| Same bytes after decode and encode | 194; the other 19 come back with their elements reordered | 213 |
| Same bytes, go-pfcp vectors | 21 of 41; 3 more are rejected as incomplete | 41 |
| Elements it does not know, inside typed groups | Dropped silently | Kept |
| Builds for wasm | No, a dependency it does not use fails | Yes, also without the standard library |
| One minute of fuzzing | No crash | No crash |
| Age | 15 months, 13 releases | 5 weeks, 1 release |

The dropped elements matter. All 13 Update FARs in the captures that carry PFCPSMReq-Flags lose it when
read through the typed API of `rs-pfcp`, and six of them ask the UPF to send end markers, as a handover
needs (TS 29.244 §8.2.31). `rs-pfcp` also writes a spare octet into Header Enrichment that §8.2.67 does
not have.

`oxirush-gtp-u` agreed with `scapy` and `tshark` on every packet we tried, but it needs the standard
library, so ADR 6 rules it out of the codec crate.

## Decision

- **PFCP:** use `oxirush-pfcp`, for encoding and decoding only. Pin its exact version and that of
  `oxirush-utils`, which holds part of the codec. Keep their types inside our codec crate. Do not use the
  `node` feature of `oxirush-pfcp`: its state cannot be serialized, which snapshots need, and retransmission
  belongs to our own state machines.
- **GTP-U:** write our own codec for the header, extension headers and the PDU Session Container.
  `oxirush-gtp-u` is a test dependency that ours is compared with, without its default features, which
  bring in an async runtime. This choice rests on ADR 6: if the codec crate may use the standard library
  after all, adopting `oxirush-gtp-u` is the better option.

A throwaway GTP-U prototype took 76 lines. On three million mutated packets, wherever both it and
`oxirush-gtp-u` accepted the input, they read the same type, tunnel, QoS flow and payload. It was laxer
about wrong lengths, which the real one must reject.

### Fuzz targets

| Target | Must hold for any input |
|---|---|
| `pfcp_decode` | No panic; what decodes encodes to the same bytes; decoded size stays under a set limit |
| `pfcp_wrapper` | Converting to our types and back loses nothing, or returns an error |
| `gtpu_decode` | No panic; decoding our own encoding gives the same packet |
| `gtpu_differential` | Our codec and `oxirush-gtp-u` read the same fields when both accept |

The first corpus is captures and vectors that we may redistribute.

## Consequences

- We depend on two very young crates, `oxirush-pfcp` and `oxirush-utils`, from the same author as the NAS
  and NGAP candidates in [#8](https://github.com/aruizrab/rusty-core/issues/8). If they are abandoned we
  fork them, which their license allows. Our own types keep the change in one crate.
- `oxirush-pfcp` covers Release 19 and does not record which release introduced an element. The check that
  keeps output within a node's release profile is ours to write.
- Its authors measured that a decoded message can take 242 times its size in memory, so the wrapper needs
  a limit on message size.
- It adds about 1.4 MB to the wasm file, 310 KB compressed, when built with `opt-level = "s"` and
  link-time optimization. That build takes over a minute from clean.
- GTP-U does not keep spare bits, because receivers ignore them. A capture must therefore store the bytes
  received, never a re-encoding.
- Upgrading either crate can change the bytes of a run, so it is a deliberate change with its own pull
  request.

## Changes while building it

Added 2026-12-24 with [#89](https://github.com/aruizrab/rusty-core/issues/89), which built the codecs.

- `oxirush-pfcp` reads and writes single values and the lengths around them, but not whole messages. Which
  elements a message has comes from our own Release 17 tables. That bounds the memory of a decoded message:
  a test holds it to 90 times its size, which is under 1 MiB for the longest message we accept. It also
  names every element that was ignored, and gives us the check of the release profile. The full messages
  of `oxirush-pfcp`, and its check of them, are now an independent second opinion in tests and fuzzing.
- There is one fuzz target per protocol, `pfcp` and `gtpu`, instead of two. Each checks all properties of
  its two rows above. What a decoded PFCP message encodes to has the same elements, but not always the
  same bytes, because their order is free and we write the order of the tables.
- `gtpu` also fails if only one of the two decoders accepts a packet, unless the reason is on the list of
  known differences in `crates/pure/codec/tests/common/gtpu_oracle.rs`.

## Alternatives

- **`rs-pfcp`.** Older and more used, but it would need a fork to build for wasm and further changes to
  stop losing elements.
- **Our own PFCP subset.** No dependency and a smaller wasm file. But sessions, usage reports and later
  releases need dozens of nested elements, and we would test our reading of the specification only against
  itself. It remains the fallback behind the same types.
- **`oxirush-gtp-u` in a crate that may use the standard library.** Works, but the UPF is a function crate
  and would need a second path to reach it. Worth another look if it stops needing the standard library.
