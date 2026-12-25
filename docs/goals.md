# Goals

What the maintainer wants Rusty Core to be, close to their own words of 2026-12-23. This file exists so that
nothing in them is lost or drifts.

**Only the maintainer changes a goal.** Narrowing, postponing, rewording or dropping one waits for them, and so
does adding to the [deviations](#where-the-plan-deviates) below. Anyone can propose it in an issue.

Each goal is also a GitHub issue. It lists the requirements of the goal, which issues implement each one, and
which are met. Goals are not tied to a [milestone](../ROADMAP.md#milestones): one goal can be reached over several.

| Name | Goal | Issue |
|---|---|---|
| [`core-functions`](#core-functions) | Run the core network functions of a 5G system | [#217](https://github.com/aruizrab/rusty-core/issues/217) |
| [`sans-io`](#sans-io) | Keep every function a pure, deterministic state machine | [#218](https://github.com/aruizrab/rusty-core/issues/218) |
| [`modes`](#modes) | Run one codebase in three modes | [#219](https://github.com/aruizrab/rusty-core/issues/219) |
| [`real-bytes`](#real-bytes) | Put real bytes on every interface | [#220](https://github.com/aruizrab/rusty-core/issues/220) |
| [`simulated-ran`](#simulated-ran) | Simulate the radio network in the same tree | [#221](https://github.com/aruizrab/rusty-core/issues/221) |
| [`dataset`](#dataset) | Make every run a dataset | [#222](https://github.com/aruizrab/rusty-core/issues/222) |
| [`pause-and-fork`](#pause-and-fork) | Pause, step, snapshot and fork a core | [#223](https://github.com/aruizrab/rusty-core/issues/223) |
| [`control-plane`](#control-plane) | Give agents and operators one control plane | [#224](https://github.com/aruizrab/rusty-core/issues/224) |
| [`agents-and-learning`](#agents-and-learning) | Serve LLM agents and machine learning | [#225](https://github.com/aruizrab/rusty-core/issues/225) |
| [`scenarios`](#scenarios) | Describe an experiment in one YAML file | [#226](https://github.com/aruizrab/rusty-core/issues/226) |
| [`releases`](#releases) | Offer 3GPP releases as runtime profiles | [#227](https://github.com/aruizrab/rusty-core/issues/227) |
| [`hardened`](#hardened) | Harden it by default | [#228](https://github.com/aruizrab/rusty-core/issues/228) |
| [`scale`](#scale) | Reach the scale targets | [#229](https://github.com/aruizrab/rusty-core/issues/229) |
| [`packaging`](#packaging) | Ship one binary, a small image and a chart | [#230](https://github.com/aruizrab/rusty-core/issues/230) |
| [`interop`](#interop) | Let external RAN simulators attach | [#231](https://github.com/aruizrab/rusty-core/issues/231) |
| [`kernel-independence`](#kernel-independence) | Never depend on the kernel of the host | [#232](https://github.com/aruizrab/rusty-core/issues/232) |
| [`browser`](#browser) | Run a live core in the browser | [#233](https://github.com/aruizrab/rusty-core/issues/233) |
| [`console`](#console) | Offer a usable, good-looking web console | [#234](https://github.com/aruizrab/rusty-core/issues/234) |

The names are stable. Issues, pull requests and reviews can refer to them.

## The goals in full

Rusty Core is for telecom R&D, for machine learning and data work, for LLM agents, and for interoperability testing.
UE means a phone or other device, RAN the radio network, and NF or function one part of the core.

### core-functions

**Run the core network functions of a 5G system** ([#217](https://github.com/aruizrab/rusty-core/issues/217)). The core network functions of a 5G system run alongside a simulated RAN: AMF, SMF, UPF, AUSF, UDM/UDR, NRF, PCF and NSSF, with an NWDAF subset once those are there.

### sans-io

**Keep every function a pure, deterministic state machine** ([#218](https://github.com/aruizrab/rusty-core/issues/218)). Every network function and simulated node is a pure, deterministic state machine: `handle(input, &mut Ctx)`. Clock, timers, randomness, outbound messages and events come through `Ctx`. There is no I/O, async runtime, wall clock or global state inside their crates. All state is serializable for snapshot, fork and restore.

### modes

**Run one codebase in three modes** ([#219](https://github.com/aruizrab/rusty-core/issues/219)). `sim`: all functions and the RAN in one process on virtual time, faster than real time, bit for bit reproducible, with many isolated scenarios per process. `run`: real time, all in one, on the wall clock with real N2 (SCTP 38412) and N3 (GTP-U UDP 2152). `distributed`: one container per function, SBI over HTTP/2 with 3GPP OpenAPI JSON, NRF discovery, PFCP over UDP 8805.

### real-bytes

**Put real bytes on every interface** ([#220](https://github.com/aruizrab/rusty-core/issues/220)). Genuine NAS (TS 24.501), NGAP with ASN.1 APER (TS 38.413), PFCP (TS 29.244), GTP-U (TS 29.281) and 5G security (TS 33.501, TS 35.206), checked by independent oracles: `tshark` decodes with no malformed packets, re-encoding gives equal bytes, and a differential codec agrees.

### simulated-ran

**Simulate the radio network in the same tree** ([#221](https://github.com/aruizrab/rusty-core/issues/221)). Lightweight gNB and UE state machines with UE profiles (device class, slice, mobility, traffic, misbehaviour), a TR 38.901-style radio model (path loss, RSRP/SINR, A3 events) driving Xn and N2 handover, and real GTP-U for a sampled subset of UEs.

### dataset

**Make every run a dataset** ([#222](https://github.com/aruizrab/rusty-core/issues/222)). Every run gives a pcapng per interface that Wireshark decodes, event tables in JSONL and Parquet, KPIs named after TS 28.552, Prometheus metrics, ground-truth label tables for faults and misbehaving UEs, and a manifest with scenario hash, seed, commit and checksums. The same scenario, seed and version give the same bytes, every time. One event bus per scenario carries every message on N1, N2, N3, N4 and SBI, every state transition, timer, KPI tick, fault and agent action as a typed event with causal links, to the dataset and to whoever is watching. Hooks can observe, mutate, delay or drop.

### pause-and-fork

**Pause, step, snapshot and fork a core** ([#223](https://github.com/aruizrab/rusty-core/issues/223)). Procedures, mobility and faults are exercised on a core you can pause, step, snapshot and fork. Our own phones and gNBs can also play in real time, as in Cisco Packet Tracer: watch everything run, then pause and step message by message.

### control-plane

**Give agents and operators one control plane** ([#224](https://github.com/aruizrab/rusty-core/issues/224)). gRPC, REST and MCP expose read state, operator actions (config, policy, handover, scale or restart) and scenario actions (inject fault, spawn UEs, pause, step, snapshot, fork) on a live core, separated by role, policy-checked and written to a hash-chained audit log.

### agents-and-learning

**Serve LLM agents and machine learning** ([#225](https://github.com/aruizrab/rusty-core/issues/225)). LLM agents get MCP tools. Reinforcement learning gets a Gym-style reset/step wrapper. Language models get a corpus exporter for next-message, masked-IE, cause-prediction and RCA Q&A tasks.

### scenarios

**Describe an experiment in one YAML file** ([#226](https://github.com/aruizrab/rusty-core/issues/226)). A schema-validated YAML document describes topology, UE populations, a timeline of events, faults and config changes, capture settings, a stop condition and the seed. Scenario plus seed plus version is the whole experiment.

### releases

**Offer 3GPP releases as runtime profiles** ([#227](https://github.com/aruizrab/rusty-core/issues/227)). Release 17 is the baseline. Release 18 and Release 19 are profiles in the same codebase, set per network function, gNB and UE, so one scenario can mix releases. Encoders never emit IEs outside the configured release, and the run manifest records each one.

### hardened

**Harden it by default** ([#228](https://github.com/aruizrab/rusty-core/issues/228)). No unsafe, every parser fuzzed, dependency and advisory checks, constant-time MAC and RES compares, zeroized keys, and secrets redacted from datasets and logs. Malformed input is a dataset feature, never a crash.

### scale

**Reach the scale targets** ([#229](https://github.com/aruizrab/rusty-core/issues/229)). Design targets, not yet measured: 100k UEs and 50 gNBs register and set up a PDU session in at most 60 s on one core, with at most 1 GiB of resident memory, at least 50k messages per second per core and at least 2M scheduler events per second.

### packaging

**Ship one binary, a small image and a chart** ([#230](https://github.com/aruizrab/rusty-core/issues/230)). A single binary (`sim`, `run`, `nf`, `serve`, `validate`), a multi-stage distroless Docker image of at most 60 MB, Compose profiles and a Helm chart, and a Kubernetes operator after them.

### interop

**Let external RAN simulators attach** ([#231](https://github.com/aruizrab/rusty-core/issues/231)). A real-time mode with real N2 and N3 lets UERANSIM, PacketRusher and srsRAN attach. One day, real radio hardware and phones do too.

### kernel-independence

**Never depend on the kernel of the host** ([#232](https://github.com/aruizrab/rusty-core/issues/232)). In a container, the core is independent of the kernel that runs it. It never needs a custom kernel module on the machine, even if that machine is a Kubernetes node, as free5GC does. Avoid that at all costs.

### browser

**Run a live core in the browser** ([#233](https://github.com/aruizrab/rusty-core/issues/233)). The core runs in a browser through WebAssembly. A landing page with high aesthetics, hosted on GitHub Pages, introduces the project and lets visitors run a live core.

### console

**Offer a usable, good-looking web console** ([#234](https://github.com/aruizrab/rusty-core/issues/234)). A usable and aesthetic web console monitors runs, interacts with a live core and visualizes it. It works the same with a core on a user's machine, in the browser as in the demo, or on a deployed cluster.

## Where the plan deviates

The plan does not deliver every goal as written. These are all the differences known today. The maintainer went
through them one by one and accepted them on 2026-12-25. A new one is only a proposal until the maintainer accepts
it.

### Narrower than the goal

| Goal | Difference | Reason |
|---|---|---|
| `dataset`, `modes` | The same bytes every time only in `sim` | Outside programs and networks decide the timing in the other modes |
| `dataset` | A run that a person or agent steers repeats only by replaying the recorded actions | People and language models do not repeat themselves |
| `pause-and-fork`, `control-plane`, `console` | Pause, step, snapshot and fork only in `sim`, for now. `sim` can also play in real time ([#51](https://github.com/aruizrab/rusty-core/issues/51), [#64](https://github.com/aruizrab/rusty-core/issues/64)) | A peer outside the process keeps its own state, which cannot be saved or rewound |
| `kernel-independence` | No module of ours is ever needed. But where a node's kernel has no SCTP **and** the cluster forbids `NET_RAW`, outside radios cannot attach ([ADR 7](adr/0007-sctp-backends.md)) | SCTP needs the kernel or a raw socket. A relay is planned in [#189](https://github.com/aruizrab/rusty-core/issues/189) |
| `kernel-independence` | On nodes where the kernel's own SCTP module is loaded, that module has to be used | It aborts every association that is not its own |
| `real-bytes`, `dataset` | By default, calls between functions (SBI) are real bytes only in `distributed`. In `sim` and `run`, functions pass each other typed messages, and the capture renders them as HTTP/2. A setting chooses real HTTP/2 there too ([#285](https://github.com/aruizrab/rusty-core/issues/285)), but the TCP and TLS connection exists only in `distributed` | Writing and parsing them inside one process costs time in every run. A test compares the rendering with what `distributed` sends ([#185](https://github.com/aruizrab/rusty-core/issues/185)) |
| `browser` | One thread, `sim` only, small scenarios | GitHub Pages cannot enable threads, browsers have no raw sockets, and memory is limited ([ADR 5](adr/0005-browser-build.md)) |
| `dataset` | `host.json`, with the time and machine of a run, is not part of the same bytes | It is there to differ. The manifest leaves it out |
| `dataset` | A new version can change the bytes, so the promise is per version | The goal says "same scenario, seed and version" |
| `hardened` | A scenario can export keys into the dataset, but only keys that the simulation generated itself, never configured ones | Encrypted signaling cannot be read without them. [#290](https://github.com/aruizrab/rusty-core/issues/290) adds a decrypted copy that needs no keys |
| `core-functions` | Not every procedure and option of the 3GPP specifications will be there. Every gap gets an issue with a milestone when it is found | The specifications are too large for this project |
| `hardened`, `real-bytes` | Security algorithms based on SNOW 3G and ZUC are missing, and the documentation says so | Both need a signed undertaking and a fee, and ZUC a patent license too. [#41](https://github.com/aruizrab/rusty-core/issues/41) stays open for when that changes |
| `scale` | With everything recorded and `profile_b` concealment, which is not the default, a run misses the target for time | It takes about twice as long as a recorded run with the default. The target stays, and [#313](https://github.com/aruizrab/rusty-core/issues/313) plans it. [performance.md](performance.md) has the numbers for the other cases |

`unsafe` is not a deviation: it is forbidden in every crate, and only the maintainer can grant an exception.

### Changed

| Goal | Difference | Reason |
|---|---|---|
| `interop` | OCUDU instead of srsRAN | It is the successor of srsRAN. [#192](https://github.com/aruizrab/rusty-core/issues/192) also writes down whether srsRAN works |
| `control-plane` | The MCP server comes with the milestone "AI agents operate the core", not with M3 as the maintainer's original text planned | An agent first needs a live core that it can pause and change |
| `real-bytes` | Independent oracles are weaker for NAS and PFCP today: captured messages and vectors, no second encoder | None was at hand. [#186](https://github.com/aruizrab/rusty-core/issues/186) adds one |

### Later than the rest

| Goal | Difference |
|---|---|
| `core-functions` | PCF and NSSF come with the milestone "Slices and policies change during a run". Until then policy and slices come from the scenario. The NRF comes with "The core runs on a Kubernetes cluster", when functions first have to find each other |
| `core-functions`, `packaging` | The NWDAF subset ([#187](https://github.com/aruizrab/rusty-core/issues/187)) and the Kubernetes operator ([#188](https://github.com/aruizrab/rusty-core/issues/188)) come after all other functions |
| `core-functions` | Roaming ([#286](https://github.com/aruizrab/rusty-core/issues/286)), 4G ([#288](https://github.com/aruizrab/rusty-core/issues/288)) and voice ([#287](https://github.com/aruizrab/rusty-core/issues/287)) come after that, each as a milestone of its own |
| `interop` | Real radio hardware ([#289](https://github.com/aruizrab/rusty-core/issues/289)) has an open issue but no milestone, because it needs equipment and perhaps a license to transmit |
| `real-bytes`, `dataset` | The capture of calls between functions comes with the milestone "The core runs on a Kubernetes cluster" ([#185](https://github.com/aruizrab/rusty-core/issues/185)). Before that they are typed messages, recorded as events |
| `releases` | Everything follows Release 17 until the milestone "One scenario mixes 3GPP releases" |
