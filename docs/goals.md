# Goals

What the maintainer wants Rusty Core to be, close to their own words of 2026-12-23. This file exists so that
nothing in them is lost or drifts.

**Only the maintainer changes a goal.** Narrowing, postponing, rewording or dropping one waits for them, and so
does adding to the [deviations](#where-the-plan-deviates) below. Anyone can propose it in an issue.

There are two kinds:

- **Goals that we reach.** [Milestones](../ROADMAP.md#milestones) are the steps, and GitHub shows how far each one is.
  A large goal takes several.
- **Standing rules.** They are never finished. Every change keeps to them, and an issue that serves one belongs to the
  milestone that needs it.

Below each goal are its requirements, with the issues that cover them. An open issue means that the requirement is not
met yet. Adding an issue to a requirement is routine. Changing a requirement is not.

| Name | Goal | Milestones |
|---|---|---|
| [`core-functions`](#core-functions) | Run the core network functions of a 5G system | One phone registers, and every run repeats exactly; Every run is a complete dataset; Phones move between cells; Slices and policies change during a run; The core runs on a Kubernetes cluster; The core analyses its own data; Phones roam into other networks; Phones move between 5G and 4G; Phones call each other |
| [`modes`](#modes) | Run one codebase in three modes | One phone registers, and every run repeats exactly; Outside simulators connect to the core; The core runs on a Kubernetes cluster |
| [`simulated-ran`](#simulated-ran) | Simulate the radio network in the same tree | One phone registers, and every run repeats exactly; Every run is a complete dataset; Phones move between cells |
| [`dataset`](#dataset) | Make every run a dataset | Every run is a complete dataset; Labs can rely on speed and formats |
| [`pause-and-fork`](#pause-and-fork) | Pause, step, snapshot and fork a core | A live core runs in the browser |
| [`control-plane`](#control-plane) | Give agents and operators one control plane | A live core runs in the browser; AI agents operate the core |
| [`agents-and-learning`](#agents-and-learning) | Serve LLM agents and machine learning | AI agents operate the core |
| [`scenarios`](#scenarios) | Describe an experiment in one YAML file | One phone registers, and every run repeats exactly; Every run is a complete dataset; AI agents operate the core |
| [`releases`](#releases) | Offer 3GPP releases as runtime profiles | One scenario mixes 3GPP releases |
| [`scale`](#scale) | Reach the scale targets | Labs can rely on speed and formats |
| [`packaging`](#packaging) | Ship one binary, a small image and a chart | Outside simulators connect to the core; The core runs on a Kubernetes cluster |
| [`interop`](#interop) | Let external RAN simulators attach | Outside simulators connect to the core |
| [`browser`](#browser) | Run a live core in the browser | A live core runs in the browser |
| [`console`](#console) | Offer a usable, good-looking web console | A saved run opens in the browser; A live core runs in the browser; The core runs on a Kubernetes cluster |
| [`sans-io`](#sans-io) | Keep every function a pure, deterministic state machine | Standing rule |
| [`real-bytes`](#real-bytes) | Put real bytes on every interface | Standing rule |
| [`hardened`](#hardened) | Harden it by default | Standing rule |
| [`kernel-independence`](#kernel-independence) | Never depend on the kernel of the host | Standing rule |

The names are stable. Issues, pull requests and reviews can refer to them.

## Goals that we reach

Rusty Core is for telecom R&D, for machine learning and data work, for LLM agents, and for interoperability testing.
UE means a phone or other device, RAN the radio network, and NF or function one part of the core.

### core-functions

**Run the core network functions of a 5G system.** The core network functions of a 5G system run alongside a simulated RAN: AMF, SMF, UPF, AUSF, UDM/UDR, NRF, PCF and NSSF, with an NWDAF subset once those are there.

- AMF: phones register, leave, sleep and wake: [#14](https://github.com/aruizrab/rusty-core/issues/14), [#20](https://github.com/aruizrab/rusty-core/issues/20), [#80](https://github.com/aruizrab/rusty-core/issues/80), [#112](https://github.com/aruizrab/rusty-core/issues/112), [#121](https://github.com/aruizrab/rusty-core/issues/121), [#21](https://github.com/aruizrab/rusty-core/issues/21), [#81](https://github.com/aruizrab/rusty-core/issues/81), [#109](https://github.com/aruizrab/rusty-core/issues/109), [#157](https://github.com/aruizrab/rusty-core/issues/157), [#200](https://github.com/aruizrab/rusty-core/issues/200)
- AUSF and UDM/UDR, with 5G-AKA: [#18](https://github.com/aruizrab/rusty-core/issues/18), [#19](https://github.com/aruizrab/rusty-core/issues/19)
- AUSF and UDM/UDR, with EAP-AKA': [#236](https://github.com/aruizrab/rusty-core/issues/236)
- SMF and data sessions: [#27](https://github.com/aruizrab/rusty-core/issues/27), [#30](https://github.com/aruizrab/rusty-core/issues/30), [#31](https://github.com/aruizrab/rusty-core/issues/31), [#136](https://github.com/aruizrab/rusty-core/issues/136), [#32](https://github.com/aruizrab/rusty-core/issues/32)
- UPF: [#28](https://github.com/aruizrab/rusty-core/issues/28), [#161](https://github.com/aruizrab/rusty-core/issues/161)
- PCF: [#204](https://github.com/aruizrab/rusty-core/issues/204)
- NSSF: [#205](https://github.com/aruizrab/rusty-core/issues/205)
- NRF: [#208](https://github.com/aruizrab/rusty-core/issues/208)
- NWDAF subset: [#187](https://github.com/aruizrab/rusty-core/issues/187)
- Roaming: [#286](https://github.com/aruizrab/rusty-core/issues/286)
- Working with 4G: [#288](https://github.com/aruizrab/rusty-core/issues/288)
- Voice calls: [#287](https://github.com/aruizrab/rusty-core/issues/287)

### modes

**Run one codebase in three modes.** `sim`: all functions and the RAN in one process on virtual time, faster than real time, bit for bit reproducible, with many isolated scenarios per process. `run`: real time, all in one, on the wall clock with real N2 (SCTP 38412) and N3 (GTP-U UDP 2152). `distributed`: one container per function, SBI over HTTP/2 with 3GPP OpenAPI JSON, NRF discovery, PFCP over UDP 8805.

- `sim` on virtual time: [#79](https://github.com/aruizrab/rusty-core/issues/79)
- `sim` gives the same bytes every time: [#45](https://github.com/aruizrab/rusty-core/issues/45)
- `sim` runs many isolated scenarios per process: [#183](https://github.com/aruizrab/rusty-core/issues/183)
- `run`: [#191](https://github.com/aruizrab/rusty-core/issues/191)
- `distributed`: a process per function, SBI, PFCP: [#207](https://github.com/aruizrab/rusty-core/issues/207)
- `distributed`: NRF discovery: [#208](https://github.com/aruizrab/rusty-core/issues/208)
- The modes agree: [#211](https://github.com/aruizrab/rusty-core/issues/211)

### simulated-ran

**Simulate the radio network in the same tree.** Lightweight gNB and UE state machines with UE profiles (device class, slice, mobility, traffic, misbehaviour), a TR 38.901-style radio model (path loss, RSRP/SINR, A3 events) driving Xn and N2 handover, and real GTP-U for a sampled subset of UEs.

- gNB and phone that register: [#43](https://github.com/aruizrab/rusty-core/issues/43), [#78](https://github.com/aruizrab/rusty-core/issues/78)
- Phones with data sessions and user traffic: [#130](https://github.com/aruizrab/rusty-core/issues/130), [#131](https://github.com/aruizrab/rusty-core/issues/131)
- Profiles: device class, slice, traffic: [#46](https://github.com/aruizrab/rusty-core/issues/46)
- Profiles: mobility: [#202](https://github.com/aruizrab/rusty-core/issues/202)
- Profiles: misbehaviour: [#47](https://github.com/aruizrab/rusty-core/issues/47)
- Real GTP-U for a sampled subset of phones: [#46](https://github.com/aruizrab/rusty-core/issues/46)
- Radio model in the style of TR 38.901: [#201](https://github.com/aruizrab/rusty-core/issues/201)
- Handover over Xn and N2: [#203](https://github.com/aruizrab/rusty-core/issues/203)

### dataset

**Make every run a dataset.** Every run gives a pcapng per interface that Wireshark decodes, event tables in JSONL and Parquet, KPIs named after TS 28.552, Prometheus metrics, ground-truth label tables for faults and misbehaving UEs, and a manifest with scenario hash, seed, commit and checksums. The same scenario, seed and version give the same bytes, every time. One event bus per scenario carries every message on N1, N2, N3, N4 and SBI, every state transition, timer, KPI tick, fault and agent action as a typed event with causal links, to the dataset and to whoever is watching. Hooks can observe, mutate, delay or drop.

- Event bus with causal links, for messages, timers and what nodes report: [#23](https://github.com/aruizrab/rusty-core/issues/23)
- State transitions, KPI ticks, faults and agent actions as events: [#48](https://github.com/aruizrab/rusty-core/issues/48), [#49](https://github.com/aruizrab/rusty-core/issues/49), [#47](https://github.com/aruizrab/rusty-core/issues/47), [#184](https://github.com/aruizrab/rusty-core/issues/184)
- Hooks that mutate, delay and drop: [#47](https://github.com/aruizrab/rusty-core/issues/47), [#304](https://github.com/aruizrab/rusty-core/issues/304)
- Capture of N2: [#44](https://github.com/aruizrab/rusty-core/issues/44)
- Capture of N1, N3, N4 and SBI: [#180](https://github.com/aruizrab/rusty-core/issues/180), [#131](https://github.com/aruizrab/rusty-core/issues/131), [#185](https://github.com/aruizrab/rusty-core/issues/185)
- Event tables in JSONL and Parquet: [#48](https://github.com/aruizrab/rusty-core/issues/48)
- A decrypted copy of the messages of phones, next to the real capture: [#290](https://github.com/aruizrab/rusty-core/issues/290)
- KPIs named after TS 28.552, and Prometheus metrics: [#49](https://github.com/aruizrab/rusty-core/issues/49) (a page to ask in a live core: [#310](https://github.com/aruizrab/rusty-core/issues/310))
- Ground-truth labels: [#47](https://github.com/aruizrab/rusty-core/issues/47)
- Manifest with scenario hash, seed and checksums: [#44](https://github.com/aruizrab/rusty-core/issues/44)
- Commit in the manifest: [#126](https://github.com/aruizrab/rusty-core/issues/126)
- All of it together, and published for others: [#25](https://github.com/aruizrab/rusty-core/issues/25), [#214](https://github.com/aruizrab/rusty-core/issues/214), [#216](https://github.com/aruizrab/rusty-core/issues/216)

### pause-and-fork

**Pause, step, snapshot and fork a core.** Procedures, mobility and faults are exercised on a core you can pause, step, snapshot and fork. Our own phones and gNBs can also play in real time, as in Cisco Packet Tracer: watch everything run, then pause and step message by message.

- Pause, step, snapshot, fork and restore: [#51](https://github.com/aruizrab/rusty-core/issues/51)
- Play our own phones and gNBs in real time, then pause and step message by message: [#51](https://github.com/aruizrab/rusty-core/issues/51), [#64](https://github.com/aruizrab/rusty-core/issues/64)
- Compare a fork with its parent: [#66](https://github.com/aruizrab/rusty-core/issues/66)

### control-plane

**Give agents and operators one control plane.** gRPC, REST and MCP expose read state, operator actions (config, policy, handover, scale or restart) and scenario actions (inject fault, spawn UEs, pause, step, snapshot, fork) on a live core, separated by role, policy-checked and written to a hash-chained audit log.

- gRPC and REST, and reading state: [#52](https://github.com/aruizrab/rusty-core/issues/52)
- MCP server: [#194](https://github.com/aruizrab/rusty-core/issues/194)
- Operator actions: config, policy, handover, scale, restart: [#184](https://github.com/aruizrab/rusty-core/issues/184)
- Scenario actions: inject fault, spawn UEs: [#182](https://github.com/aruizrab/rusty-core/issues/182)
- Scenario actions: pause, step, snapshot, fork: [#51](https://github.com/aruizrab/rusty-core/issues/51)
- Separated by role and policy-checked: [#195](https://github.com/aruizrab/rusty-core/issues/195)
- Hash-chained audit log: [#196](https://github.com/aruizrab/rusty-core/issues/196), [#70](https://github.com/aruizrab/rusty-core/issues/70)

### agents-and-learning

**Serve LLM agents and machine learning.** LLM agents get MCP tools. Reinforcement learning gets a Gym-style reset/step wrapper. Language models get a corpus exporter for next-message, masked-IE, cause-prediction and RCA Q&A tasks.

- MCP tools: [#194](https://github.com/aruizrab/rusty-core/issues/194)
- Gym-style wrapper: [#197](https://github.com/aruizrab/rusty-core/issues/197)
- Corpus exporter with the four tasks: [#198](https://github.com/aruizrab/rusty-core/issues/198)
- A scored example of an agent at work: [#199](https://github.com/aruizrab/rusty-core/issues/199)

### scenarios

**Describe an experiment in one YAML file.** A schema-validated YAML document describes topology, UE populations, a timeline of events, faults and config changes, capture settings, a stop condition and the seed. Scenario plus seed plus version is the whole experiment.

- Schema-validated file with topology, timeline, capture, stop condition and seed: [#22](https://github.com/aruizrab/rusty-core/issues/22), [#100](https://github.com/aruizrab/rusty-core/issues/100)
- UE populations: [#46](https://github.com/aruizrab/rusty-core/issues/46)
- Faults in the timeline: [#47](https://github.com/aruizrab/rusty-core/issues/47)
- Config changes in the timeline: [#184](https://github.com/aruizrab/rusty-core/issues/184)
- A live session exports as a scenario: [#65](https://github.com/aruizrab/rusty-core/issues/65)

### releases

**Offer 3GPP releases as runtime profiles.** Release 17 is the baseline. Release 18 and Release 19 are profiles in the same codebase, set per network function, gNB and UE, so one scenario can mix releases. Encoders never emit IEs outside the configured release, and the run manifest records each one.

- Profiles per node, enforced when encoding, and recorded: [#206](https://github.com/aruizrab/rusty-core/issues/206)
- Release 19 checked independently: [#92](https://github.com/aruizrab/rusty-core/issues/92)

### scale

**Reach the scale targets.** Design targets, not yet measured: 100k UEs and 50 gNBs register and set up a PDU session in at most 60 s on one core, with at most 1 GiB of resident memory, at least 50k messages per second per core and at least 2M scheduler events per second.

- Measure the budget early: [#34](https://github.com/aruizrab/rusty-core/issues/34)
- The targets also hold with everything recorded, with the default settings: [#294](https://github.com/aruizrab/rusty-core/issues/294)
- Publish the results against each target: [#213](https://github.com/aruizrab/rusty-core/issues/213)
- Every target is met. A miss stays open here until the maintainer accepts it: [#213](https://github.com/aruizrab/rusty-core/issues/213)

### packaging

**Ship one binary, a small image and a chart.** A single binary (`sim`, `run`, `nf`, `serve`, `validate`), a multi-stage distroless Docker image of at most 60 MB, Compose profiles and a Helm chart, and a Kubernetes operator after them.

- `sim` and `validate`: [#79](https://github.com/aruizrab/rusty-core/issues/79), [#22](https://github.com/aruizrab/rusty-core/issues/22)
- `run`: [#191](https://github.com/aruizrab/rusty-core/issues/191)
- `nf`: [#207](https://github.com/aruizrab/rusty-core/issues/207)
- `serve`: [#61](https://github.com/aruizrab/rusty-core/issues/61)
- Distroless image of at most 60 MB, and Compose profiles: [#181](https://github.com/aruizrab/rusty-core/issues/181)
- Helm chart: [#210](https://github.com/aruizrab/rusty-core/issues/210)
- Kubernetes operator: [#188](https://github.com/aruizrab/rusty-core/issues/188)

### interop

**Let external RAN simulators attach.** A real-time mode with real N2 and N3 lets UERANSIM, PacketRusher and srsRAN attach. One day, real radio hardware and phones do too.

- Real N2 and N3: [#191](https://github.com/aruizrab/rusty-core/issues/191), [#85](https://github.com/aruizrab/rusty-core/issues/85)
- UERANSIM: [#24](https://github.com/aruizrab/rusty-core/issues/24), [#33](https://github.com/aruizrab/rusty-core/issues/33)
- PacketRusher: [#33](https://github.com/aruizrab/rusty-core/issues/33)
- srsRAN, through its successor OCUDU: [#192](https://github.com/aruizrab/rusty-core/issues/192)
- Real radio hardware and phones, without a planned release: [#289](https://github.com/aruizrab/rusty-core/issues/289)

### browser

**Run a live core in the browser.** The core runs in a browser through WebAssembly. A landing page with high aesthetics, hosted on GitHub Pages, introduces the project and lets visitors run a live core.

- The core packaged for a browser. CI already runs it as wasm: [#50](https://github.com/aruizrab/rusty-core/issues/50)
- Landing page with a live core: [#53](https://github.com/aruizrab/rusty-core/issues/53)

### console

**Offer a usable, good-looking web console.** A usable and aesthetic web console monitors runs, interacts with a live core and visualizes it. It works the same with a core on a user's machine, in the browser as in the demo, or on a deployed cluster.

- Open, read and visualize a saved run, also one from a stranger: [#58](https://github.com/aruizrab/rusty-core/issues/58), [#59](https://github.com/aruizrab/rusty-core/issues/59), [#60](https://github.com/aruizrab/rusty-core/issues/60), [#67](https://github.com/aruizrab/rusty-core/issues/67), [#299](https://github.com/aruizrab/rusty-core/issues/299)
- Follow and act on a live core: [#64](https://github.com/aruizrab/rusty-core/issues/64), [#65](https://github.com/aruizrab/rusty-core/issues/65), [#66](https://github.com/aruizrab/rusty-core/issues/66)
- A core on the user's machine: [#61](https://github.com/aruizrab/rusty-core/issues/61)
- A core in the browser: [#63](https://github.com/aruizrab/rusty-core/issues/63)
- A core on a cluster: [#72](https://github.com/aruizrab/rusty-core/issues/72)

## Standing rules

### sans-io

**Keep every function a pure, deterministic state machine.** Every network function and simulated node is a pure, deterministic state machine: `handle(input, &mut Ctx)`. Clock, timers, randomness, outbound messages and events come through `Ctx`. There is no I/O, async runtime, wall clock or global state inside their crates. All state is serializable for snapshot, fork and restore.

- One interface, with everything through `Ctx`: [#11](https://github.com/aruizrab/rusty-core/issues/11), [#12](https://github.com/aruizrab/rusty-core/issues/12)
- Machine checks keep I/O, async, clocks and global state out: [#10](https://github.com/aruizrab/rusty-core/issues/10), [#87](https://github.com/aruizrab/rusty-core/issues/87)
- State that cannot be serialized does not compile: [#12](https://github.com/aruizrab/rusty-core/issues/12)
- A saved run continues with the same bytes: [#51](https://github.com/aruizrab/rusty-core/issues/51)

### real-bytes

**Put real bytes on every interface.** Genuine NAS (TS 24.501), NGAP with ASN.1 APER (TS 38.413), PFCP (TS 29.244), GTP-U (TS 29.281) and 5G security (TS 33.501, TS 35.206), checked by independent oracles: `tshark` decodes with no malformed packets, re-encoding gives equal bytes, and a differential codec agrees.

- NAS and NGAP, for every procedure we have: [#8](https://github.com/aruizrab/rusty-core/issues/8), [#13](https://github.com/aruizrab/rusty-core/issues/13), [#129](https://github.com/aruizrab/rusty-core/issues/129)
- PFCP and GTP-U: [#26](https://github.com/aruizrab/rusty-core/issues/26), [#89](https://github.com/aruizrab/rusty-core/issues/89)
- 5G security: Milenage, keys down to the one of the gNB, AES algorithms for NAS: [#15](https://github.com/aruizrab/rusty-core/issues/15), [#17](https://github.com/aruizrab/rusty-core/issues/17)
- 5G security: keys for handover and the radio: [#84](https://github.com/aruizrab/rusty-core/issues/84)
- 5G security: concealed subscriber identities: [#16](https://github.com/aruizrab/rusty-core/issues/16)
- 5G security: calls between functions: [#209](https://github.com/aruizrab/rusty-core/issues/209)
- SBI: real HTTP/2 in `distributed`, and as a choice in `sim` and `run`: [#185](https://github.com/aruizrab/rusty-core/issues/185), [#285](https://github.com/aruizrab/rusty-core/issues/285)
- `tshark` finds no malformed packets on any interface: [#44](https://github.com/aruizrab/rusty-core/issues/44), [#131](https://github.com/aruizrab/rusty-core/issues/131), [#185](https://github.com/aruizrab/rusty-core/issues/185)
- Re-encoding gives equal bytes: [#13](https://github.com/aruizrab/rusty-core/issues/13), [#89](https://github.com/aruizrab/rusty-core/issues/89)
- A differential codec for NAS, NGAP, PFCP and GTP-U: [#13](https://github.com/aruizrab/rusty-core/issues/13), [#89](https://github.com/aruizrab/rusty-core/issues/89), [#186](https://github.com/aruizrab/rusty-core/issues/186), [#92](https://github.com/aruizrab/rusty-core/issues/92)

### hardened

**Harden it by default.** No unsafe, every parser fuzzed, dependency and advisory checks, constant-time MAC and RES compares, zeroized keys, and secrets redacted from datasets and logs. Malformed input is a dataset feature, never a crash.

- No unsafe, and dependency and advisory checks: [#1](https://github.com/aruizrab/rusty-core/issues/1), [#10](https://github.com/aruizrab/rusty-core/issues/10)
- Every parser fuzzed: NAS, NGAP, PFCP and GTP-U are, SCTP and scenarios are not yet. Longer fuzzing, and of the functions too: [#13](https://github.com/aruizrab/rusty-core/issues/13), [#89](https://github.com/aruizrab/rusty-core/issues/89), [#85](https://github.com/aruizrab/rusty-core/issues/85), [#83](https://github.com/aruizrab/rusty-core/issues/83), [#302](https://github.com/aruizrab/rusty-core/issues/302)
- Constant-time compares and zeroized keys: [#15](https://github.com/aruizrab/rusty-core/issues/15), [#93](https://github.com/aruizrab/rusty-core/issues/93)
- Secrets redacted from events and the N2 capture: [#95](https://github.com/aruizrab/rusty-core/issues/95), [#117](https://github.com/aruizrab/rusty-core/issues/117), [#44](https://github.com/aruizrab/rusty-core/issues/44)
- Secrets redacted from every other output: tables, captures, API responses, logs: [#48](https://github.com/aruizrab/rusty-core/issues/48), [#180](https://github.com/aruizrab/rusty-core/issues/180), [#185](https://github.com/aruizrab/rusty-core/issues/185), [#52](https://github.com/aruizrab/rusty-core/issues/52), [#191](https://github.com/aruizrab/rusty-core/issues/191), [#295](https://github.com/aruizrab/rusty-core/issues/295), [#298](https://github.com/aruizrab/rusty-core/issues/298)
- Malformed input can be injected and labelled: [#47](https://github.com/aruizrab/rusty-core/issues/47)
- Threats assessed, what the assessment found is fixed, and the public 3GPP security tests run: [#3](https://github.com/aruizrab/rusty-core/issues/3), [#215](https://github.com/aruizrab/rusty-core/issues/215), [#296](https://github.com/aruizrab/rusty-core/issues/296), [#297](https://github.com/aruizrab/rusty-core/issues/297), [#300](https://github.com/aruizrab/rusty-core/issues/300), [#301](https://github.com/aruizrab/rusty-core/issues/301), [#311](https://github.com/aruizrab/rusty-core/issues/311), [#314](https://github.com/aruizrab/rusty-core/issues/314)

### kernel-independence

**Never depend on the kernel of the host.** In a container, the core is independent of the kernel that runs it. It never needs a custom kernel module on the machine, even if that machine is a Kubernetes node, as free5GC does. Avoid that at all costs.

- N2 without a required module: [#9](https://github.com/aruizrab/rusty-core/issues/9), [#85](https://github.com/aruizrab/rusty-core/issues/85), [#86](https://github.com/aruizrab/rusty-core/issues/86)
- N3, N4 and N6 without a module, TUN device or eBPF: [#191](https://github.com/aruizrab/rusty-core/issues/191), [#29](https://github.com/aruizrab/rusty-core/issues/29)
- N2 where a cluster has no SCTP and forbids raw sockets: [#189](https://github.com/aruizrab/rusty-core/issues/189), [#190](https://github.com/aruizrab/rusty-core/issues/190)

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
