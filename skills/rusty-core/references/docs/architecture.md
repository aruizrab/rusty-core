# Architecture

Most of this design is built. The largest parts that are not are the mode `distributed` with HTTP/2 between functions, the
NRF, the NWDAF subset, the MCP server, the profiles for Release 18 and 19, the control API for `run`, and the console for a
core outside the page. The issues of the [milestones](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/goals.md#milestones) say what else is missing.
The reasons behind the main choices are in the [decision records](adr/).
[ADR 6](adr/0006-crate-layers.md) and [CONTRIBUTING.md](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/CONTRIBUTING.md#where-code-goes) say which crate and layer code
belongs in.

## Overview

```mermaid
flowchart TB
  Scenario[Scenario: one YAML file and a seed] --> Runtime
  Clients[Console, agents, scripts] --> API[Control API]
  API -- "recorded actions" --> Runtime
  subgraph Runtime [Runtime: scheduler, hooks and Ctx]
    RAN[Simulated gNBs and phones]
    NF[Core functions]
    RAN <-- "N1, N2, N3" --> NF
  end
  Runtime -- "every event" --> Bus[Event bus]
  Bus --> Data[Dataset: pcapng, Parquet, JSONL, KPIs, labels, manifest]
  Bus -- "filtered stream" --> API
```

Every core function, gNB and phone is a state machine with one entry point,
`handle(input, &mut Ctx)`. Time, timers, randomness, outgoing messages and events all go through `Ctx`.
Nothing else reaches the outside world.

## Modes

| | `sim` | `run` | `distributed` |
|---|---|---|---|
| Clock | Virtual | Wall clock | Wall clock |
| Processes | One | One | One per function |
| Outside peers | None | Radio and phone simulators over N2 and N3, and real networks over N6 | The same |
| Between functions | Direct calls, or HTTP/2 [later](#rules) | The same | HTTP/2, PFCP |
| Same bytes every time | Yes | No | No |
| Pause, step, snapshot, fork | Yes | No | No |
| In a browser | Yes | No, browsers have no raw sockets | No |

`sim` can also play at the speed of the wall clock, so our own phones and gNBs can be watched in real time, then
paused and stepped.

Snapshots stop at `sim` because a peer outside the process keeps its own state and timers, which we
cannot save or rewind.

`crates/portable/playback` owns a run that can be paused, stepped, saved and forked. It has no clock and no thread, so the
command line, the control API and a page in a browser use the same one. A snapshot is a place in a run, and restoring it
replays the run up to there ([ADR 17](adr/0017-snapshots.md)).

## Functions

| Function | State |
|---|---|
| AMF, AUSF, UDM/UDR, simulated gNB and phone | Built |
| SMF, UPF | Built. The UPF, gNB and phone drop what is above the rate of a data session or a phone, if the scenario has contracts or a step sets a rate |
| NSSF | Built. It chooses the slices of phones, also when they change during a run, if the scenario has one. Without it, the AMF does |
| 5G-EIR | Built. The AMF asks it whether the device of a phone may be used, and refuses one that may not. If it does not answer within 10 seconds, the phone gets in. A dataset records `DeviceChecked` with the answer, or `DeviceNotChecked`. A scenario adds it with `eir` in the section `network` ([scenarios](scenarios.md#devices-that-are-not-allowed)) |
| NSACF | Built. It counts the phones and the data sessions in slices that a scenario gives a limit, and lets nobody in once one is full ([scenarios](scenarios.md#slices-that-are-full)) |
| PCF | Built. It decides what data sessions may do, and how much all those of a phone may use together, also when that changes while they are open, if the scenario has one. It also keeps account of the data that contracts include, and slows down or stops phones that have used it up. Without it, the subscription does |
| Limits of cells, links and functions, off by default ([ADR 22](adr/0022-limits-and-congestion.md)) | Built in `crates/pure/limits` and `crates/portable/setup`. A scenario can set and change them |
| Radio model: path loss, shadows, signal strength and A3 events, in the style of TR 38.901 | Built in `crates/pure/radio`. Phones with a place can move by it and choose their gNB, also with a handover over N2 or Xn |
| NRF | Milestone "The core runs on a Kubernetes cluster", when functions first need to find each other |
| NWDAF subset | Milestone "The core analyses its own data", after all others |

TS 23.502 §4.3.2.2.1 (step 7a) lets the
SMF apply local policy when there is no dynamic policy.

## Rules

1. **Pure function crates.** No I/O, async runtime, wall clock, global state or unordered map iteration
   inside a function or simulated node. CI enforces it.
2. **Reproducible arithmetic.** Rust documents the precision of functions such as `ln` and `powf` as
   [varying by platform](https://doc.rust-lang.org/nightly/std/primitive.f64.html). State machines use
   integers. The radio model uses one bundled math library on every platform.
3. **Real bytes.** N1, N2, N3, N4 and Xn messages are always encoded and decoded, never passed as structures.
   Calls between functions are passed directly by default. Planned, and not waiting for `distributed`: a capture
   renders them as HTTP/2, and a setting makes `sim` and `run` exchange real HTTP/2 instead. Once `distributed`
   exists, a test keeps that rendering equal to what it sends. The signaling of the radio is not encoded, except for the
   NAS messages in it. Real RRC is planned as a setting too.
4. **State can be saved.** All state serializes, including random generators and pending timers. A run is copied to fork
   it, and hashed to check that a restored one is the same.
5. **No required kernel features.** See
   [ADR 4](adr/0004-no-kernel-dependencies.md) and, for SCTP, [ADR 7](adr/0007-sctp-backends.md). Optional accelerators may exist, but every feature works
   without them.
6. **All input is hostile.** Decoders return errors, never panic, and never allocate from an unchecked
   length. Each has a fuzz target. `unsafe` is forbidden in every crate. Only the maintainer can grant an
   exception, case by case, after an ADR shows that no well-tested library does the job.
7. **Secrets stay out of the data.** Keys are redacted from logs, events and API responses. Captures of
   encrypted signaling need keys to be readable, so a scenario can explicitly export its keys, but only
   those that the simulation generated itself. Configured keys are never exported. A decrypted copy of N1
   can be read without any.
8. **Procedures cite their clause.**

## Datasets

[datasets.md](datasets.md) describes what a run records today. In the end, a run directory holds one pcapng file per interface, event tables in Parquet, JSONL or both, KPIs named after
TS 28.552, ground-truth labels, and `manifest.json` with the scenario hash, seed, version, per-node 3GPP
release and checksums.

- Every event has an identifier, a virtual time and the identifier of the event that caused it.
- Datasets store message bytes, not decoded fields. The same codec decodes them on demand, including in
  the browser.
- Hooks may observe, change, delay or drop a message. Whatever a hook does is itself an event, and is
  where the labels come from.
- The manifest checksum covers the content. Wall-clock times and host details stay outside it.
- Parquet files are only identical with the same writer version, so that version is pinned and recorded.

## Control API

- [One protobuf definition](../crates/portable/control/proto/rusty_core/control/v1alpha1/control.proto) is the source
  for gRPC, REST and MCP. The [browser build](browser.md) exposes the same calls over messages to a Web Worker.
  [ADR 18](adr/0018-control-api.md) says how it is answered, and [control-api.md](control-api.md) how to use it.
- Only unary and server-streaming calls, because browsers cannot do bidirectional gRPC.
- A first call returns the mode and capabilities, so clients hide what a core cannot do. It still has a role, which
  goes with [#799](https://github.com/aruizrab/rusty-core/issues/799).
- Streams are filtered on the server, resume from a cursor and report what they dropped.
- Whoever has the token can do everything. There are no roles: limiting an agent is up to the program that runs it. Every
  action is an event that names who asked for it.
- Even a core on the user's own machine checks the `Host` and `Origin` headers and asks for a token.
  Otherwise any website the user visits could try to drive it.
- In `sim`, each action is recorded with its virtual time. Replaying the log reproduces the session.

## Console

A page of static files that shows saved and live runs in the same way. It has a place of its own in
the events, so its view can be paused while a core in real time runs on.
[ADR 19](adr/0019-web-console.md) says how it is built.

## Security

[threat-model.md](threat-model.md) lists everyone who can influence the system, every interface, and what protects
each from the others.

## 3GPP releases

Release 17 is the baseline. Release 18 and 19 are profiles set per node. Codecs may understand newer
information elements than a profile allows, so a check after encoding rejects anything the profile does
not permit.

## Testing

| Level | What |
|---|---|
| Unit | State machines with controlled time, published cryptographic test vectors |
| Reproducibility | Each reference scenario twice natively and once as wasm, comparing checksums |
| Independent decoding | `tshark` reports no malformed packets; decode and re-encode gives equal bytes |
| Fuzzing | Every decoder, and the AMF and the UPF within a run, briefly on each pull request and longer on a schedule |
| Interoperability | [UERANSIM](https://github.com/aligungr/UERANSIM), [PacketRusher](https://github.com/HewlettPackard/PacketRusher) and [OCUDU](https://docs.ocudu.org/pdf/ocudu-tutorials.pdf), the successor of srsRAN, as separate unmodified programs |
| Performance | A fixed scenario tracked over time |

## Open questions

- May 3GPP's OpenAPI files be redistributed here? Until confirmed, none are committed.
